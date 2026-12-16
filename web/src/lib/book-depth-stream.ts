/**
 * Live full-book depth stream for order-book walls.
 *
 * Holds one shared WebSocket per symbol, refcounted across callers: inflates
 * binary gzip frames, parses and flattens levels into Float64Arrays, deduplicates
 * timestamps, and reconnects with exponential backoff on silence or drop.
 * Pure data transport — no wall, grid, or mid math happens here.
 */
import { parseMarket, ratioLegs } from './markets.ts';

/** Whose book the stream and the server's heatmap history of one market are. */
export const BOOK_SOURCE = 'Binance perp';

/** Where the heatmap's columns came from (`StudyFeeds.bookMeta().source`), in words; `aggregated`: the all-exchange sum. */
export function bookHistoryLabel(source: 'feed' | 'own' | 'own+feed', aggregated: boolean): string {
  if (source === 'own') return 'Recorded';
  if (source === 'own+feed') return 'Recorded + feed';
  return aggregated ? 'Aggregated' : BOOK_SOURCE;
}

/**
 * The label a chart of `market` needs beside its heatmap and walls: they are
 * {@link BOOK_SOURCE}'s whatever is charted. None where that is the chart's own
 * market, where the heatmap sums every exchange, or where none is shown.
 */
export function bookSourceOf(market: string, studies: string, hidden: ReadonlySet<string> = new Set()): string | undefined {
  const ref = parseMarket(market);
  if (!ref || ref.venue === 'binance-perp' || ref.venue === 'idx' || ref.venue === 'index' || ratioLegs(market)) return undefined;
  for (const token of studies.split(',')) {
    const t = token.trim();
    const [kind, ...params] = t.split(':');
    if ((kind !== 'bookheat' && kind !== 'cgbookheat') || hidden.has(t)) continue;
    // Parameter 8 set is the all-exchange sum, which has no walls either.
    const mode = Number(params[8]);
    return !Number.isFinite(mode) || Math.round(mode) === 0 ? BOOK_SOURCE : undefined;
  }
  return undefined;
}

const DEPTH_WS_URL = 'wss://wss.coinglass.com/v2/ws';
const PING_MS = 5_000;
const SILENCE_MS = 30_000;
const BACKOFF_INIT_MS = 1_000;
const BACKOFF_MAX_MS = 30_000;
const WS_OPEN = 1;

export interface DepthPush {
  ts: number;
  bids: Float64Array;
  asks: Float64Array;
}

export function depthSubscribeFrame(symbol: string): string {
  const sym = symbol.toUpperCase();
  return JSON.stringify({
    method: 'subscribe',
    params: [
      {
        symbol: `Binance_${sym}#HD#heatmapV5`,
        interval: 'm1',
        channel: 'heatmapV5',
        listenerGuid: `Binance_${sym}#obh`,
      },
    ],
  });
}

function flattenSide(raw: unknown[]): Float64Array {
  if (raw.length === 0) return new Float64Array(0);
  const out = new Float64Array(raw.length * 2);
  let n = 0;
  for (let i = 0; i < raw.length; i++) {
    const pair = raw[i];
    if (!Array.isArray(pair) || pair.length < 2) continue;
    const p = Number(pair[0]);
    const q = Number(pair[1]);
    if (p > 0 && q > 0 && Number.isFinite(p) && Number.isFinite(q)) {
      out[n++] = p;
      out[n++] = q;
    }
  }
  return n === out.length ? out : out.slice(0, n);
}

export function parseDepthFrame(json: unknown, symbol: string): DepthPush | null {
  if (typeof json !== 'object' || json === null) return null;
  const msg = json as Record<string, unknown>;
  if (msg.channel !== 'heatmapV5') return null;

  const params = msg.params;
  if (typeof params !== 'object' || params === null) return null;
  const expectedSymbol = `Binance_${symbol.toUpperCase()}#HD#heatmapV5`;
  if ((params as Record<string, unknown>).symbol !== expectedSymbol) return null;

  const data = msg.data;
  if (!Array.isArray(data) || data.length < 3) return null;
  const rawTs = Number(data[0]);
  if (!Number.isFinite(rawTs) || rawTs <= 0) return null;
  if (!Array.isArray(data[1]) || !Array.isArray(data[2])) return null;

  const ts = rawTs < 1e12 ? rawTs * 1000 : rawTs;
  return {
    ts,
    bids: flattenSide(data[1]),
    asks: flattenSide(data[2]),
  };
}

export async function inflateFrame(data: ArrayBuffer | Uint8Array): Promise<string> {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  if (bytes.byteLength < 2 || bytes[0] !== 0x1f || bytes[1] !== 0x8b) {
    return new TextDecoder().decode(bytes);
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const ds = new DecompressionStream('gzip');
  const writer = ds.writable.getWriter();
  const readPromise = new Response(ds.readable).text();
  const writePromise = writer.write(copy).then(() => writer.close());
  const [text] = await Promise.all([readPromise, writePromise]);
  return text;
}

interface ListenerEntry {
  fn: (p: DepthPush) => void;
}

class DepthChannel {
  readonly symbol: string;
  readonly listeners = new Set<ListenerEntry>();
  private ws: WebSocket | null = null;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private silenceTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private backoffMs = BACKOFF_INIT_MS;
  private lastTs = 0;
  private warned = false;
  private closed = false;

  constructor(symbol: string) {
    this.symbol = symbol;
    this.connect();
  }

  private connect(): void {
    if (this.closed) return;
    this.clearReconnectTimer();
    let ws: WebSocket;
    try {
      ws = new WebSocket(DEPTH_WS_URL);
    } catch {
      this.warnOnce();
      this.scheduleReconnect();
      return;
    }
    this.ws = ws;
    ws.binaryType = 'arraybuffer';

    ws.onopen = () => {
      if (this.closed || this.ws !== ws) return;
      try {
        ws.send(depthSubscribeFrame(this.symbol));
      } catch {
        this.dropAndReconnect(ws);
        return;
      }
      this.startPing(ws);
      this.resetSilence(ws);
    };

    ws.onmessage = (ev: MessageEvent) => {
      if (this.closed || this.ws !== ws) return;
      this.resetSilence(ws);
      void this.handleMessage(ws, ev.data);
    };

    ws.onerror = () => {
      if (this.closed || this.ws !== ws) return;
      this.dropAndReconnect(ws);
    };

    ws.onclose = () => {
      if (this.closed || this.ws !== ws) return;
      this.dropAndReconnect(ws);
    };
  }

  private async handleMessage(ws: WebSocket, raw: unknown): Promise<void> {
    let text: string;
    try {
      if (typeof raw === 'string') {
        if (raw === 'pong' || raw.length === 0) return;
        text = raw;
      } else if (raw instanceof ArrayBuffer) {
        text = await inflateFrame(raw);
      } else if (ArrayBuffer.isView(raw)) {
        text = await inflateFrame(new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength));
      } else if (typeof Blob !== 'undefined' && raw instanceof Blob) {
        text = await inflateFrame(await raw.arrayBuffer());
      } else {
        return;
      }
    } catch {
      return;
    }

    if (this.closed || this.ws !== ws) return;
    if (text === 'pong' || text.length === 0) return;

    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      return;
    }

    const push = parseDepthFrame(parsed, this.symbol);
    if (!push) return;

    this.backoffMs = BACKOFF_INIT_MS;
    this.warned = false;

    if (push.ts <= this.lastTs) return;
    this.lastTs = push.ts;

    for (const entry of [...this.listeners]) {
      try {
        entry.fn(push);
      } catch {
        // A failing listener must not disrupt the shared socket or other listeners.
      }
    }
  }

  private startPing(ws: WebSocket): void {
    this.clearPingTimer();
    this.pingTimer = setInterval(() => {
      if (this.closed || this.ws !== ws) return;
      if (ws.readyState === WS_OPEN) {
        try {
          ws.send('ping');
        } catch {
          this.dropAndReconnect(ws);
        }
      }
    }, PING_MS);
  }

  private resetSilence(ws: WebSocket): void {
    this.clearSilenceTimer();
    this.silenceTimer = setTimeout(() => {
      if (this.closed || this.ws !== ws) return;
      this.dropAndReconnect(ws);
    }, SILENCE_MS);
  }

  private dropAndReconnect(ws: WebSocket): void {
    if (this.ws !== ws) return;
    this.ws = null;
    this.clearPingTimer();
    this.clearSilenceTimer();
    try {
      ws.close();
    } catch {
      // Ignore errors from closing an already-closed socket.
    }
    if (this.closed) return;
    this.warnOnce();
    this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    if (this.closed || this.reconnectTimer !== null) return;
    const delay = this.backoffMs;
    this.backoffMs = Math.min(BACKOFF_MAX_MS, this.backoffMs * 2);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  private warnOnce(): void {
    if (this.warned) return;
    this.warned = true;
    console.warn(`[book-depth-stream] reconnecting ${this.symbol}`);
  }

  private clearPingTimer(): void {
    if (this.pingTimer !== null) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
  }

  private clearSilenceTimer(): void {
    if (this.silenceTimer !== null) {
      clearTimeout(this.silenceTimer);
      this.silenceTimer = null;
    }
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  close(): void {
    this.closed = true;
    this.clearPingTimer();
    this.clearSilenceTimer();
    this.clearReconnectTimer();
    const ws = this.ws;
    this.ws = null;
    if (ws) {
      try {
        ws.close();
      } catch {
        // Ignore close errors during shutdown.
      }
    }
  }
}

const channels = new Map<string, DepthChannel>();

export function holdDepth(symbol: string, listener: (p: DepthPush) => void): () => void {
  const key = symbol.toUpperCase();
  let channel = channels.get(key);
  if (!channel) {
    channel = new DepthChannel(key);
    channels.set(key, channel);
  }
  const entry: ListenerEntry = { fn: listener };
  channel.listeners.add(entry);

  let released = false;
  return () => {
    if (released) return;
    released = true;
    channel.listeners.delete(entry);
    if (channel.listeners.size === 0) {
      if (channels.get(key) === channel) {
        channels.delete(key);
      }
      channel.close();
    }
  };
}
