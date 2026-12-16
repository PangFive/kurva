/**
 * Exchange WebSocket streams, shared: one socket per venue however many charts
 * and watchlist rows listen, each topic subscribed once and reference counted.
 * The worker uses it for candles and trades, the page for a watchlist's days;
 * nothing here touches the DOM.
 */
import type { Venue } from '../lib/markets';
import { clearHttpHostBlock, clearWsHostBlock, openDirectFetch, openDirectWs, resolveWsRoute } from '../lib/net-proxy';
import { block, isBlocked as known, isHinted as hinted, onWake, reached, wsKey } from './reach';

export type SocketState = 'connecting' | 'live' | 'stalled' | 'retrying';

/** `symbol` is the exchange's own name for the market (see lib/native). */
export type StreamSpec =
  /// `quiet`: a market that may push nothing for hours — Bitget's stock tokens
  /// outside their trading hours — so the exchange's answer is enough to be live.
  | { kind: 'kline'; symbol: string; interval: string; quiet?: boolean }
  | { kind: 'trades'; symbol: string }
  /// Positions the exchange closed out — perpetuals only.
  | { kind: 'liquidations'; symbol: string }
  /// Every trade with the side that took it, and the order book: the DOM and
  /// tape panels' own sockets (see orderflow-streams).
  | { kind: 'prints'; symbol: string }
  | { kind: 'book'; symbol: string };

export interface KlineMsg {
  kind: 'kline';
  openTime: number;
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
  /** What market buyers took, where the exchange's stream says. */
  buy?: number;
  /** Last trade folded into the kline, comparable with a trade's id. */
  lastTradeId: number;
  closed: boolean;
}

export interface TradeMsg {
  kind: 'trade';
  time: number;
  price: number;
  qty: number;
  /** Whether the taker bought, where the exchange's stream says. */
  buy?: boolean;
  lastTradeId: number;
}

export interface LiquidationMsg {
  kind: 'liquidation';
  time: number;
  price: number;
  qty: number;
  /** A long was liquidated: the exchange sold someone out. */
  long: boolean;
}

/** A trade and its aggressor: `buy`, the taker bought. */
export interface PrintMsg {
  kind: 'print';
  time: number;
  price: number;
  qty: number;
  buy: boolean;
}

/**
 * Order book levels as `[price, size]`, a size of 0 taken away. `reset`: the
 * whole book rather than changes to it. `last` and `prev` number the changes
 * where the exchange does, so a missed one shows: `prev` is the `last` the
 * one before carried. `first` is Binance's, for matching changes to a snapshot.
 */
export interface BookMsg {
  kind: 'book';
  reset: boolean;
  bids: [number, number][];
  asks: [number, number][];
  first?: number;
  last?: number;
  prev?: number;
}

export type StreamMsg = KlineMsg | TradeMsg | LiquidationMsg | PrintMsg | BookMsg;

export type RouteKind = 'direct' | 'server';

export interface StreamLatency {
  direct?: number;
  server?: number;
}

export interface StreamListener {
  message(msg: StreamMsg): void;
  state(state: SocketState, relayed: boolean, latency?: StreamLatency): void;
}

export type Json = Record<string, unknown>;

export interface Protocol {
  /** Tried in turn when a socket opens and nothing ever arrives. */
  urls: readonly string[];
  /** The topic for a spec, or '' when this exchange does not stream it. */
  topic(spec: StreamSpec, venue: Venue): string;
  /** `on` is the socket the frames go to, for a protocol that keeps track of what each was asked for. */
  frames(op: 'subscribe' | 'unsubscribe', topics: string[], on?: object): unknown[];
  read(msg: Json, emit: (topic: string, msg: StreamMsg) => void): void;
  /** A refused frame: the topic the exchange named, and the batch it came in. */
  refused?(msg: Json): { bad: string; batch: string[] } | null;
  /** Sent every so often; a string goes as it is, anything else as JSON. */
  heartbeat?: unknown;
  /** Sent once each time the socket opens, before the subscriptions. */
  open?: unknown[];
  /** Any frame at all shows the exchange is there: its markets may push nothing for minutes. */
  quiet?: boolean;
  /** The answer to a frame of the exchange's own, such as its ping. */
  reply?(msg: Json): unknown;
  /** Text from a binary frame. */
  inflate?(data: Blob): Promise<string>;
  /** A stand-in for the socket, for an exchange read by asking over and over (`fetchFn` is unwrapped on direct trials). */
  socket?(url: string, fetchFn?: typeof fetch): WebSocket;
}

export const num = (v: unknown): number => (typeof v === 'number' ? v : typeof v === 'string' ? Number(v) : Number.NaN);

export function chunks<T>(list: T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < list.length; i += size) out.push(list.slice(i, i + size));
  return out;
}

/**
 * Binance: a bare `/ws` socket and SUBSCRIBE frames. Streams named in the URL
 * path are silently dropped on some networks — the handshake succeeds and
 * nothing is pushed — while a SUBSCRIBE on the bare path is not.
 */
function binance(urls: string[]): Protocol {
  let id = 0;
  return {
    urls,
    topic(spec) {
      const s = spec.symbol.toLowerCase();
      if (spec.kind === 'kline') return `${s}@kline_${spec.interval}`;
      return `${s}@${spec.kind === 'trades' ? 'aggTrade' : 'forceOrder'}`;
    },
    // Every frame counts against a five-a-second limit, so topics travel in batches.
    frames: (op, topics) => chunks(topics, 100).map((params) => ({ method: op.toUpperCase(), params, id: ++id })),
    read(m, emit) {
      const s = typeof m.s === 'string' ? m.s.toLowerCase() : '';
      if (m.e === 'kline' && m.k && typeof m.k === 'object') {
        const k = m.k as Json;
        emit(`${s}@kline_${k.i}`, {
          kind: 'kline',
          openTime: num(k.t),
          open: num(k.o),
          high: num(k.h),
          low: num(k.l),
          close: num(k.c),
          volume: num(k.v),
          buy: num(k.V),
          lastTradeId: typeof k.L === 'number' ? k.L : -1,
          closed: k.x === true,
        });
      } else if (m.e === 'aggTrade') {
        emit(`${s}@aggTrade`, { kind: 'trade', time: num(m.T), price: num(m.p), qty: num(m.q), ...(typeof m.m === 'boolean' ? { buy: !m.m } : {}), lastTradeId: typeof m.l === 'number' ? m.l : -1 });
      } else if (m.e === 'forceOrder' && m.o && typeof m.o === 'object') {
        const o = m.o as Json;
        // `p` is the order's limit price, set through the book so the position
        // is certain to close — a percent or more off the market. `ap` is what
        // it actually filled at, which is where the hit belongs on the chart.
        const filled = num(o.ap);
        // A forced SELL closes a long position.
        emit(`${String(o.s ?? '').toLowerCase()}@forceOrder`, {
          kind: 'liquidation',
          time: num(o.T),
          price: filled > 0 ? filled : num(o.p),
          qty: num(o.q),
          long: o.S === 'SELL',
        });
      }
    },
  };
}

const BYBIT_INTERVAL: Record<string, string> = {
  '1m': '1', '5m': '5', '15m': '15', '30m': '30',
  '1h': '60', '2h': '120', '4h': '240', '6h': '360', '12h': '720',
  '1d': 'D', '1w': 'W', '1M': 'M',
};

/**
 * Bybit: a ping every 15 seconds against its 20-second idle timeout. Trades are
 * not folded — its trade ids are strings that cannot be compared with a kline,
 * and its kline already pushes often.
 */
function bybit(urls: string[]): Protocol {
  return {
    urls,
    topic(spec) {
      if (spec.kind === 'kline') return `kline.${BYBIT_INTERVAL[spec.interval] ?? spec.interval}.${spec.symbol}`;
      return `${spec.kind === 'liquidations' ? 'allLiquidation' : 'publicTrade'}.${spec.symbol}`;
    },
    // Spot accepts at most ten topics a frame. The id carries the batch back:
    // Bybit refuses the whole frame over one bad topic and names only that one.
    frames: (op, topics) => chunks(topics, 10).map((args) => ({ op, args, req_id: args.join(',') })),
    refused(m) {
      if (m.op !== 'subscribe' || m.success !== false) return null;
      const named = /topic:([^\s,]+)/.exec(String(m.ret_msg ?? ''));
      return { bad: named?.[1] ?? '', batch: typeof m.req_id === 'string' && m.req_id !== '' ? m.req_id.split(',') : [] };
    },
    read(m, emit) {
      const topic = m.topic;
      if (typeof topic !== 'string') return;
      if (topic.startsWith('kline.') && Array.isArray(m.data)) {
        for (const k of m.data as Json[]) {
          // No trades are folded here, so every kline is taken whole: id 0.
          emit(topic, { kind: 'kline', openTime: num(k.start), open: num(k.open), high: num(k.high), low: num(k.low), close: num(k.close), volume: num(k.volume), lastTradeId: 0, closed: k.confirm === true });
        }
      } else if (topic.startsWith('allLiquidation.') && Array.isArray(m.data)) {
        for (const l of m.data as Json[]) {
          // Bybit reports the POSITION side: Buy means a long was liquidated.
          emit(topic, { kind: 'liquidation', time: num(l.T), price: num(l.p), qty: num(l.v), long: l.S === 'Buy' });
        }
      }
    },
    heartbeat: { op: 'ping' },
  };
}

/**
 * The same stream through the Muara server, tried last: on networks that
 * block the exchanges' names the server can still reach them. A socket that
 * fails before a word moves to the next address, so the relay is only used
 * where the exchange itself is out of reach.
 */
export const relay = (socket: string): string[] =>
  typeof location === 'undefined' ? [] : [`${location.origin.replace(/^http/, 'ws')}/api/relay/ws?venue=${socket}`];

/** Sockets by name: one per venue, except where an exchange shares or splits them. */
const PROTOCOLS: Record<string, () => Protocol> = {
  'binance-spot': () => binance(['wss://stream.binance.com:9443/ws', 'wss://data-stream.binance.vision/ws', ...relay('binance-spot')]),
  'binance-perp': () => binance(['wss://fstream.binance.com/market/ws', 'wss://fstream.binance.com/ws', ...relay('binance-perp')]),
  'bybit-spot': () => bybit(['wss://stream.bybit.com/v5/public/spot', ...relay('bybit-spot')]),
  'bybit-perp': () => bybit(['wss://stream.bybit.com/v5/public/linear', ...relay('bybit-perp')]),
};

/** The other exchanges' protocols load with the first market that needs one. */
let more: Promise<typeof import('./streams-more')> | null = null;
const loadMore = () => (more ??= import('./streams-more'));

/** The other exchanges' protocols, fetched now rather than with the first
 *  market on one: a watchlist's indices and index perpetuals need them. */
export const loadOtherStreams = (): void => void loadMore();

/** The socket a venue's spec travels on. */
export function socketOf(venue: Venue, spec: StreamSpec): string {
  if (venue.startsWith('okx')) return 'okx-business';
  if (venue.startsWith('bitget')) return 'bitget';
  if (venue === 'hyperliquid-perp') return 'hyperliquid';
  if (venue === 'lighter-perp') return 'lighter';
  return venue;
}

/**
 * Addresses that answered nothing lately are skipped (see reach): a host that
 * never connected, or a URL that connected and said nothing.
 *
 * A network that blocks an exchange blocks it for every socket and every
 * market: without this, each new chart works through the same dead addresses
 * and their timeouts again before it reaches the relay, and a phone on a
 * carrier that blocks them never seems to finish reconnecting.
 */
export const isBlocked = (url: string, now = Date.now()): boolean => known(url, now) || known(wsKey(hostOf(url)), now);

/**
 * Left dead by an earlier page, not by this one: the address is still tried
 * first, but only waited on for a moment before the relay runs beside it.
 */
export const isHinted = (url: string, now = Date.now()): boolean =>
  hinted(url, now) || hinted(wsKey(hostOf(url)), now) || hinted(hostOf(url), now);

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** The address to try: the next one that is not known dead, or the next of all. */
export function nextUrl(urls: readonly string[], index: number, dead: (url: string) => boolean = isBlocked): string {
  const alive = urls.filter((url) => !dead(url));
  const list = alive.length > 0 ? alive : urls;
  return list[index % list.length]!;
}

/** Whether a stream arrives through the Muara server rather than the exchange. */
export const isRelayed = (url: string): boolean => url.includes('/api/relay/ws');

/** Whether a socket or stand-in poller's effective URL was routed via the local proxy or server relay. */
const isProxiedSocketUrl = (url: string | undefined): boolean =>
  Boolean(url && (url.includes('/proxy/ws') || url.includes('/proxy/http') || url.includes('/api/relay/')));

/**
 * Which route a socket belongs on. The exchange itself, whenever it answers:
 * the server carries a stream only while the exchange does not, and is never
 * chosen because it measures faster. On the server, the way back to direct
 * needs no faster reading, only an exchange that has answered with data.
 * Latency stays measured, for display.
 */
export function fasterRoute(
  current: RouteKind,
  directMs: number | undefined,
  _serverMs: number | undefined,
): RouteKind {
  if (current === 'direct') return 'direct';
  return directMs === undefined ? 'server' : 'direct';
}

/**
 * A socket that has said nothing this long is dead whatever it claims: iOS
 * hands a page back after a lock with sockets that are open and carry nothing,
 * and the price simply stops. Every exchange either pushes a candle every
 * couple of seconds or answers the heartbeat every fifteen, so half a minute of
 * silence is not a quiet market — it is a socket to throw away.
 */
const SILENT_MS = 30_000;
const WATCH_MS = 5_000;

/**
 * A socket not yet open by now never will be: a network that swallows an
 * address leaves it connecting until the phone gives up, a minute or more.
 * Past the five seconds a system waits on a name server that does not answer
 * before asking its next: at five, one slow lookup closed sockets about to
 * open and put the exchanges behind the relay for minutes.
 */
const OPEN_MS = 8_000;
/**
 * Except the relay, which is where a blocked exchange leads and so has nothing
 * after it to hurry on to; its handshake crosses Cloudflare and the server,
 * and on a slow line takes a few seconds on its own.
 */
const RELAY_OPEN_MS = 20_000;
/** Back from a lock, a socket that says nothing this long is replaced. */
const WAKE_MS = 6_000;
const STALL_MS = 12_000;
const RETRY_MS = [1_000, 3_000, 5_000, 10_000];
/** Onto another address after one failed: nothing to back off from yet. */
const MOVE_MS = 250;
const HEARTBEAT_MS = 15_000;
/** An unused socket stays open this long, so switching timeframe does not reconnect. */
const LINGER_MS = 10_000;
/**
 * Where a socket on the server looks for the way back to the exchange: a real
 * socket to it, after 15, 30 and 60 seconds, then every two minutes.
 */
const DIRECT_RETRY_MS = [15_000, 30_000, 60_000, 120_000] as const;
/** After the page comes back into view the way back is tried this soon. */
const DIRECT_SOON_MS = 1_000;
/** An address an earlier page found dead is waited on this long before the relay is raced against it. */
const RACE_AFTER_MS = 1_500;
/** How often a direct socket runs a trial on the Muara relay, to show its latency (never to move there). */
const SERVER_PROBE_MS = 5 * 60_000;
const SERVER_PROBE_MAX_MS = 20 * 60_000;
const PROBE_JITTER_MS = 1_000;
/** EWMA smoothing factor for end-to-end WebSocket time-to-first-data measurements. */
const LATENCY_EWMA_ALPHA = 0.3;
/** Max wait for a direct trial socket to open and deliver real data. */
const SWITCH_TIMEOUT_MS = 10_000;
/** Max wait for a server-route trial/race socket (matches RELAY_OPEN_MS). */
const SERVER_SWITCH_TIMEOUT_MS = RELAY_OPEN_MS;
/** If a promoted server socket drops or stalls within this window, the next latency trial waits twice as long. */
const PROMOTE_COOLDOWN_MS = 60_000;

function updateEwma(prev: number | undefined, sample: number): number {
  const clamped = Math.max(0, sample);
  return prev === undefined ? clamped : prev * (1 - LATENCY_EWMA_ALPHA) + clamped * LATENCY_EWMA_ALPHA;
}

type Timer = ReturnType<typeof setTimeout>;

/** An exchange's error answer, in any of the shapes the exchanges use. */
function isErrorFrame(m: Json): boolean {
  return (m.error ?? null) !== null || m.success === false || m.event === 'error' || m.type === 'error' || m.channel === 'error';
}

export class Connection {
  private ws: WebSocket | null = null;
  private current: SocketState = 'connecting';
  private lastRelayed = false;
  private readonly topics = new Map<string, Set<StreamListener>>();
  /**
   * Topics that push only when something happens — liquidations. A socket that
   * carries nothing else is rightly silent for minutes, so for it any frame at
   * all, a subscribe answer or a pong, proves the exchange is there.
   */
  private readonly quiet = new Set<string>();
  /** Liquidation topics: only a liquidation-only socket may promote back to direct on a subscribe ack. */
  private readonly liquidations = new Set<string>();
  /** Topics the exchange has refused; re-sending them would refuse the frame again. */
  private readonly dead = new Set<string>();
  private readonly pending = { subscribe: new Set<string>(), unsubscribe: new Set<string>() };
  private flushQueued = false;
  private urlIndex = 0;
  private directProbeCursor = 0;
  /** The address this attempt is on, for what it says about the network. */
  private url = '';
  private attempt = 0;
  private heard = false;
  private retryTimer: Timer | undefined;
  private stallTimer: Timer | undefined;
  private watchTimer: ReturnType<typeof setInterval> | undefined;
  /** When this socket last carried anything at all. */
  private lastHeard = 0;
  private lingerTimer: Timer | undefined;
  private beatTimer: ReturnType<typeof setInterval> | undefined;
  private openTimer: Timer | undefined;
  private wakeTimer: Timer | undefined;
  private probeTimer: Timer | undefined;
  private probeFails = 0;
  private serverProbeBaseMs = SERVER_PROBE_MS;
  private connectStartedAt: number | null = null;
  private promotedAt = 0;
  private promotedRoute: RouteKind | null = null;
  private raceTimer: Timer | undefined;
  /** A relay socket is open beside a direct one an earlier page found dead. */
  private racing = false;
  private readonly latency: StreamLatency = {};
  private readonly inflateChains = new WeakMap<WebSocket, Promise<void>>();
  private probeGen = 0;
  private switchWs: WebSocket | null = null;
  private switchSubscribed: Set<string> | null = null;
  private switchFail: (() => void) | null = null;
  private switchTimer: Timer | undefined;

  constructor(private readonly proto: Protocol) {
    onWake(() => this.wake());
  }

  topic(spec: StreamSpec, venue: Venue): string {
    return this.proto.topic(spec, venue);
  }

  add(topic: string, listener: StreamListener, quiet = false, liquidation = false): () => void {
    clearTimeout(this.lingerTimer);
    let set = this.topics.get(topic);
    if (!set) {
      set = new Set();
      this.topics.set(topic, set);
      if (quiet) this.quiet.add(topic);
      if (liquidation) this.liquidations.add(topic);
      this.queue('subscribe', topic);
    }
    set.add(listener);
    listener.state(this.current, this.relayed(), this.latencySnapshot());
    if (!this.ws && this.retryTimer === undefined) this.connect();
    else if (this.ws?.readyState === WebSocket.OPEN) this.scheduleProbe();
    return () => this.remove(topic, listener);
  }

  private remove(topic: string, listener: StreamListener): void {
    const set = this.topics.get(topic);
    if (!set || !set.delete(listener) || set.size > 0) return;
    this.topics.delete(topic);
    this.quiet.delete(topic);
    this.liquidations.delete(topic);
    this.queue('unsubscribe', topic);
    if (this.topics.size === 0) {
      this.stopProbe();
      this.lingerTimer = setTimeout(() => this.shutdown(), LINGER_MS);
    }
  }

  /** Coalesces the changes made in one task into as few frames as possible. */
  private queue(op: 'subscribe' | 'unsubscribe', topic: string): void {
    const opposite = op === 'subscribe' ? this.pending.unsubscribe : this.pending.subscribe;
    if (opposite.delete(topic)) return;
    this.pending[op].add(topic);
    if (this.flushQueued) return;
    this.flushQueued = true;
    queueMicrotask(() => {
      this.flushQueued = false;
      this.syncSwitchTopics();
      const ws = this.ws;
      // Not open yet: onopen subscribes everything wanted at that moment.
      if (!ws || ws.readyState !== WebSocket.OPEN) return;
      for (const kind of ['unsubscribe', 'subscribe'] as const) {
        const list = [...this.pending[kind]];
        this.pending[kind].clear();
        if (list.length > 0) this.sendFrames(ws, kind, list);
      }
    });
  }

  private syncSwitchTopics(): void {
    const sw = this.switchWs;
    const sub = this.switchSubscribed;
    if (!sw || sw.readyState !== WebSocket.OPEN || !sub) return;
    const toUnsub = [...sub].filter((t) => !this.topics.has(t));
    for (const t of toUnsub) sub.delete(t);
    const toSub = [...this.topics.keys()].filter((t) => !sub.has(t));
    for (const t of toSub) sub.add(t);
    if (toUnsub.length > 0) this.sendFrames(sw, 'unsubscribe', toUnsub);
    if (toSub.length > 0) this.sendFrames(sw, 'subscribe', toSub);
    if ((!this.allQuiet() || this.allLiquidations()) && this.switchTimer === undefined && this.switchFail) {
      this.switchTimer = setTimeout(this.switchFail, SWITCH_TIMEOUT_MS);
    }
  }

  private sendFrames(ws: WebSocket, op: 'subscribe' | 'unsubscribe', topics: string[]): void {
    const wanted = op === 'subscribe' ? topics.filter((t) => !this.dead.has(t)) : topics;
    if (wanted.length === 0) return;
    for (const frame of this.proto.frames(op, wanted, ws)) ws.send(JSON.stringify(frame));
  }

  /**
   * One unknown symbol must not take nine good topics down with it: drop the
   * one the exchange named and re-send the rest a topic at a time. A frame of
   * one is already as narrow as it gets, so it is never retried.
   */
  private retryWithout(ws: WebSocket, bad: string, batch: string[]): void {
    if (bad !== '') this.dead.add(bad);
    if (batch.length <= 1) return;
    for (const topic of batch) if (topic !== bad && this.topics.has(topic)) this.sendFrames(ws, 'subscribe', [topic]);
  }

  private allQuiet(): boolean {
    return this.topics.size > 0 && (Boolean(this.proto.quiet) || this.quiet.size === this.topics.size);
  }

  private allLiquidations(): boolean {
    return this.topics.size > 0 && this.liquidations.size === this.topics.size;
  }

  private hear(): void {
    this.heard = true;
    this.attempt = 0;
    clearTimeout(this.raceTimer);
    this.raceTimer = undefined;
    // It answers after all, whatever it did before — unless routed through the local proxy.
    if (!isProxiedSocketUrl(this.ws?.url)) {
      reached(this.url);
      const host = hostOf(this.url);
      reached(wsKey(host));
      if (hinted(host)) reached(host);
      if (!isRelayed(this.url)) {
        clearWsHostBlock(host);
        if (/^https?:\/\//i.test(this.url)) clearHttpHostBlock(host);
      }
    }
    // The exchange answered first: the relay that ran beside it has nothing left to do.
    if (this.racing) {
      this.racing = false;
      this.discardSwitch();
    }
    this.setState('live', true);
    if (this.relayed()) this.scheduleProbe();
  }

  /**
   * The page is back in view or on another network. A retry waiting out its
   * back-off goes now; an open socket is asked to prove itself, and one that
   * stays silent is replaced rather than left to the half-minute watch.
   */
  private wake(): void {
    this.probeFails = 0;
    this.serverProbeBaseMs = SERVER_PROBE_MS;
    if (this.topics.size === 0) return;
    const ws = this.ws;
    if (!ws) {
      if (this.retryTimer !== undefined) {
        clearTimeout(this.retryTimer);
        this.connect();
      }
      return;
    }
    if (ws.readyState !== WebSocket.OPEN) return;
    if (this.hasBothRoutes() && !this.switchWs) {
      clearTimeout(this.probeTimer);
      this.probeTimer = undefined;
      // Back in view, whatever kept the exchange out of reach may be gone: look at once.
      this.scheduleProbe(true);
    }
    const since = Date.now();
    this.beat(ws);
    if (this.switchWs?.readyState === WebSocket.OPEN) this.beat(this.switchWs);
    clearTimeout(this.wakeTimer);
    this.wakeTimer = setTimeout(() => {
      if (this.ws !== ws || this.lastHeard >= since) return;
      this.setState('stalled');
      ws.close();
    }, WAKE_MS);
  }

  private beat(ws: WebSocket): void {
    const beat = this.proto.heartbeat;
    if (beat === undefined || ws.readyState !== WebSocket.OPEN) return;
    ws.send(typeof beat === 'string' ? beat : JSON.stringify(beat));
  }

  private relayed(): boolean {
    return isRelayed(this.url) || isProxiedSocketUrl(this.ws?.url);
  }

  private latencySnapshot(): StreamLatency | undefined {
    const { direct, server } = this.latency;
    if (direct === undefined && server === undefined) return undefined;
    const snap: StreamLatency = {};
    if (direct !== undefined) snap.direct = Math.round(direct);
    if (server !== undefined) snap.server = Math.round(server);
    return snap;
  }

  private recordLatency(route: RouteKind, ms: number, emitIfLive: boolean): void {
    if (!Number.isFinite(ms) || ms < 0) return;
    if (route === 'direct') this.latency.direct = updateEwma(this.latency.direct, ms);
    else this.latency.server = updateEwma(this.latency.server, ms);
    if (emitIfLive && this.current === 'live') {
      this.setState(this.current, true);
    }
  }

  private setState(state: SocketState, always = false): void {
    const relayed = this.relayed();
    if (state === this.current && relayed === this.lastRelayed && !always) return;
    this.current = state;
    this.lastRelayed = relayed;
    const latency = this.latencySnapshot();
    for (const set of this.topics.values()) for (const listener of set) listener.state(state, relayed, latency);
  }

  private connect(): void {
    this.retryTimer = undefined;
    this.url = nextUrl(this.proto.urls, this.urlIndex);
    const { proxied } = resolveWsRoute(this.url);
    const connectStartedAt = Date.now();
    const ws = this.proto.socket?.(this.url) ?? new WebSocket(this.url);
    this.ws = ws;
    this.heard = false;
    this.connectStartedAt = connectStartedAt;
    this.promotedAt = 0;
    this.promotedRoute = null;
    this.lastHeard = connectStartedAt;
    const relayed = isRelayed(this.url) || proxied || isProxiedSocketUrl(ws.url);
    this.openTimer = setTimeout(() => {
      if (this.ws !== ws || ws.readyState !== WebSocket.CONNECTING) return;
      // Neither open nor refused: the network is swallowing this host, so
      // every path on it is stepped over, not only this one. Not this site's
      // own, though: the page came from it.
      if (!relayed) block(wsKey(hostOf(this.url)));
      ws.close();
    }, relayed ? RELAY_OPEN_MS : OPEN_MS);
    this.armRace(ws, relayed);

    ws.onopen = () => {
      if (this.ws !== ws) return;
      clearTimeout(this.openTimer);
      // End-to-end latency is measured on the first real data frame in take(),
      // never on open (relay 101 arrives before the upstream exchange handshake).
      this.pending.subscribe.clear();
      this.pending.unsubscribe.clear();
      for (const frame of this.proto.open ?? []) ws.send(JSON.stringify(frame));
      this.sendFrames(ws, 'subscribe', [...this.topics.keys()]);
      this.startStallTimer(ws);
      this.startMaintenance(ws);
      this.probeFails = 0;
      this.scheduleProbe();
    };

    this.attachHandlers(ws);
  }

  /**
   * The exchange is tried first on every page, whatever an earlier page left
   * behind. Where one found this address dead, though, the page does not wait
   * long for it: past a moment with nothing heard, the relay is opened beside
   * it, and whichever delivers data first carries the stream. A live exchange
   * answering in time ends the race, so the stream stays direct.
   */
  private armRace(ws: WebSocket, relayed: boolean): void {
    clearTimeout(this.raceTimer);
    this.raceTimer = undefined;
    if (relayed || !isHinted(this.url) || this.relayUrl() === null) return;
    const gen = this.probeGen;
    this.raceTimer = setTimeout(() => {
      this.raceTimer = undefined;
      if (this.ws !== ws || this.heard || this.switchWs !== null || gen !== this.probeGen || this.topics.size === 0) return;
      const target = this.relayUrl();
      if (target) this.openTrial(target.url, target.index, 'server', gen, this.allLiquidations(), true);
    }, RACE_AFTER_MS);
  }

  private startStallTimer(ws: WebSocket): void {
    this.stallTimer = setTimeout(() => {
      if (this.ws !== ws || this.heard) return;
      // Connected and subscribed, yet silent. Say so rather than show a
      // frozen price as live, and try the next endpoint if there is one.
      this.notePromoteFailure();
      this.setState('stalled');
      if (this.proto.urls.length > 1) ws.close();
    }, STALL_MS);
  }

  private notePromoteFailure(): void {
    if (this.promotedAt <= 0) return;
    const failedFast = Date.now() - this.promotedAt < PROMOTE_COOLDOWN_MS;
    if (this.promotedRoute === 'server') {
      this.serverProbeBaseMs = failedFast
        ? Math.min(this.serverProbeBaseMs * 2, SERVER_PROBE_MAX_MS)
        : SERVER_PROBE_MS;
    }
    this.promotedAt = 0;
    this.promotedRoute = null;
  }

  private startMaintenance(ws: WebSocket): void {
    // Open and carrying nothing is not a state a socket reports, so it is
    // watched for: gone quiet, it is closed, and closing is what reconnects.
    this.watchTimer = setInterval(() => {
      if (this.ws !== ws || Date.now() - this.lastHeard < SILENT_MS) return;
      this.notePromoteFailure();
      this.setState('stalled');
      ws.close();
    }, WATCH_MS);
    if (this.proto.heartbeat !== undefined) {
      this.beatTimer = setInterval(() => {
        if (this.ws === ws) this.beat(ws);
        if (this.switchWs?.readyState === WebSocket.OPEN) this.beat(this.switchWs);
      }, HEARTBEAT_MS);
    }
  }

  private enqueueInflate(ws: WebSocket, data: Blob, onText: (text: string) => void): void {
    const inflated = this.proto.inflate?.(data);
    if (!inflated) return;
    const prev = this.inflateChains.get(ws) ?? Promise.resolve();
    const next = prev.then(() => inflated.then(onText, () => {}));
    this.inflateChains.set(ws, next);
  }

  private attachHandlers(ws: WebSocket): void {
    ws.onmessage = (event) => {
      if (this.ws !== ws) return;
      this.lastHeard = Date.now();
      if (typeof event.data === 'string') this.take(ws, event.data);
      else this.enqueueInflate(ws, event.data as Blob, (text) => this.take(ws, text));
    };

    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.notePromoteFailure();
      this.clearTimers();
      this.ws = null;
      this.connectStartedAt = null;
      if (this.topics.size === 0) return;
      let moving = false;
      if (!this.heard) {
        // It opened nothing, or opened and said nothing: the next socket on
        // this network starts past it rather than waiting it out again.
        block(this.url);
        this.urlIndex += 1;
        // Another address still untried is gone to at once; with every one
        // failed (the phone offline, say), the back-off paces the rounds.
        moving = this.proto.urls.some((url) => !isBlocked(url));
      }
      this.attempt += 1;
      this.setState('retrying');
      this.retryTimer = setTimeout(() => this.connect(), moving ? MOVE_MS : RETRY_MS[Math.min(this.attempt, RETRY_MS.length) - 1]);
    };
    ws.onerror = () => ws.close();
  }

  private directUrls(): Array<{ url: string; index: number }> {
    const out: Array<{ url: string; index: number }> = [];
    for (let i = 0; i < this.proto.urls.length; i++) {
      const url = this.proto.urls[i]!;
      if (!isRelayed(url)) out.push({ url, index: i });
    }
    return out;
  }

  private nextDirectProbeUrl(): { url: string; index: number } | null {
    const list = this.directUrls();
    if (list.length === 0) return null;
    const pick = list[this.directProbeCursor % list.length]!;
    this.directProbeCursor = (this.directProbeCursor + 1) % list.length;
    return pick;
  }

  private relayUrl(): { url: string; index: number } | null {
    for (let i = 0; i < this.proto.urls.length; i++) {
      const url = this.proto.urls[i]!;
      if (isRelayed(url)) return { url, index: i };
    }
    return null;
  }

  private hasBothRoutes(): boolean {
    return this.directUrls().length > 0 && (this.relayed() || this.relayUrl() !== null);
  }

  /**
   * On the server, a real socket to the exchange is tried again and again, on
   * the 15 / 30 / 60 / 120 second steps, and the stream goes back to it the
   * moment it delivers data. On the exchange itself there is nothing to leave:
   * the relay is only tried now and then so its latency can be shown.
   */
  private scheduleProbe(soon = false): void {
    if (this.probeTimer !== undefined || this.switchWs !== null) return;
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN || this.topics.size === 0) return;
    if (!this.hasBothRoutes()) return;
    const onServer = this.relayed();
    // Quiet connections have no latency to show: nothing to measure on the server.
    if (!onServer && this.allQuiet()) return;
    const delay = onServer
      ? soon
        ? DIRECT_SOON_MS
        : DIRECT_RETRY_MS[Math.min(this.probeFails, DIRECT_RETRY_MS.length - 1)]!
      : this.serverProbeBaseMs + Math.floor(Math.random() * PROBE_JITTER_MS);
    const gen = this.probeGen;
    this.probeTimer = setTimeout(() => {
      this.probeTimer = undefined;
      if (gen !== this.probeGen) return;
      this.runTrial(gen);
    }, delay);
  }

  private noteTrialFailure(trialRoute: RouteKind): void {
    if (trialRoute === 'direct') this.probeFails += 1;
  }

  private runTrial(gen: number): void {
    if (this.switchWs !== null) return;
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN || this.topics.size === 0) return;
    if (!this.hasBothRoutes()) return;
    if (!this.heard) {
      this.scheduleProbe();
      return;
    }

    if (this.relayed()) {
      const target = this.nextDirectProbeUrl();
      if (!target) return;
      this.openTrial(target.url, target.index, 'direct', gen, this.allLiquidations(), false);
      return;
    }

    // On the exchange itself: the relay is opened only to read its latency, never to move there.
    if (this.allQuiet()) return;
    const target = this.relayUrl();
    if (!target) return;
    this.openTrial(target.url, target.index, 'server', gen, false, false);
  }

  /**
   * A second socket beside the main one. Toward the exchange (the main socket
   * is on the server) it takes over on the first real data frame it delivers,
   * with no "faster" test in the way. Toward the relay it is either a race for
   * an address an earlier page found dead (`rescue`: takes over only if the
   * main socket is still silent) or a latency reading, closed once it has one.
   */
  private openTrial(
    targetUrl: string,
    targetIndex: number,
    trialRoute: RouteKind,
    gen: number,
    quietReturn: boolean,
    rescue: boolean,
  ): void {
    const targetIsServer = trialRoute === 'server';
    if (targetIsServer && !rescue && this.allQuiet()) return;

    const trialStartedAt = Date.now();
    let next: WebSocket;
    try {
      next = targetIsServer ? openDirectWs(targetUrl) : (this.proto.socket?.(targetUrl, openDirectFetch) ?? openDirectWs(targetUrl));
    } catch {
      this.noteTrialFailure(trialRoute);
      this.scheduleProbe();
      return;
    }
    if (!targetIsServer && isProxiedSocketUrl(next.url)) {
      try {
        next.close();
      } catch {
        // ignore
      }
      this.noteTrialFailure(trialRoute);
      this.scheduleProbe();
      return;
    }

    this.switchWs = next;
    this.racing = rescue;
    const subscribed = new Set<string>();
    this.switchSubscribed = subscribed;
    const failSwitch = (): void => {
      if (this.switchWs !== next) return;
      this.racing = false;
      this.discardSwitch();
      if (gen !== this.probeGen) return;
      this.noteTrialFailure(trialRoute);
      this.scheduleProbe();
    };
    this.switchFail = failSwitch;
    const timeoutMs = targetIsServer ? SERVER_SWITCH_TIMEOUT_MS : SWITCH_TIMEOUT_MS;
    this.switchTimer = setTimeout(failSwitch, timeoutMs);

    const handleSwitchText = (text: string): void => {
      // Binary frames already inflating when frame 1 promoted are delivered in order on the promoted socket.
      if (this.ws === next) {
        if (this.topics.size === 0) return;
        this.lastHeard = Date.now();
        this.take(next, text);
        return;
      }
      if (gen !== this.probeGen || this.switchWs !== next || this.topics.size === 0) return;
      if (!targetIsServer && isProxiedSocketUrl(next.url)) {
        failSwitch();
        return;
      }

      // The exchange answered in time after all: the race is over, and it stays direct.
      if (rescue && this.heard) {
        this.discardSwitch();
        return;
      }
      if (targetIsServer && !rescue && this.allQuiet()) {
        this.discardSwitch();
        return;
      }

      const frame = this.readSwitchFrame(next, text);
      // A refusal here says nothing about the main route: drop the trial, keep the topic.
      if (frame === 'refused') {
        failSwitch();
        return;
      }
      const delivered = frame === 'error' ? null : frame;

      // Only a liquidation-only socket may promote on a non-error subscribe ack or pong
      // (other quiet sockets — DOM/tape, trade-built charts, quiet klines — wait for a real data frame).
      if (quietReturn && (!targetIsServer || rescue) && this.allLiquidations()) {
        if (frame === 'error') return;
        this.promote(next, targetUrl, targetIndex, subscribed, true);
        if (delivered) {
          for (const [topic, m] of delivered) {
            const set = this.topics.get(topic);
            if (set) for (const listener of set) listener.message(m);
          }
        }
        return;
      }

      if (!delivered) return;

      const elapsed = Math.max(0, Date.now() - trialStartedAt);
      this.recordLatency(trialRoute, elapsed, false);

      // The server is never moved to for being faster: a latency reading ends here,
      // and only a race for a dead address may carry the stream there.
      if (targetIsServer && !rescue) {
        this.discardSwitch();
        if (this.current === 'live') this.setState(this.current, true);
        this.scheduleProbe();
        return;
      }

      this.promote(next, targetUrl, targetIndex, subscribed, true);
      for (const [topic, m] of delivered) {
        const set = this.topics.get(topic);
        if (set) for (const listener of set) listener.message(m);
      }
    };

    next.onopen = () => {
      if (gen !== this.probeGen || this.switchWs !== next) return;
      if (this.topics.size === 0 || (targetIsServer && !rescue && this.allQuiet())) {
        this.discardSwitch();
        return;
      }
      // Quiet non-liquidation direct trials (illiquid DOM/tape, trade-built charts, quiet klines)
      // stay open once connected until they error/close or deliver a real data frame.
      if (!targetIsServer && this.allQuiet() && !this.allLiquidations()) {
        clearTimeout(this.switchTimer);
        this.switchTimer = undefined;
      }
      for (const frame of this.proto.open ?? []) next.send(JSON.stringify(frame));
      const list = [...this.topics.keys()];
      for (const t of list) subscribed.add(t);
      this.sendFrames(next, 'subscribe', list);
    };

    next.onmessage = (event) => {
      if (gen !== this.probeGen || this.switchWs !== next || this.topics.size === 0) return;
      if (typeof event.data === 'string') handleSwitchText(event.data);
      else this.enqueueInflate(next, event.data as Blob, handleSwitchText);
    };

    next.onerror = failSwitch;
    next.onclose = failSwitch;
  }

  /**
   * Inspects a frame on a candidate replacement socket without promoting it.
   * Returns parsed messages for currently subscribed topics, 'refused' or
   * 'error' for the exchange turning something down, or null for other
   * non-data frames (subscribe acks, pongs, unsubscribed topics).
   * Never marks a topic dead: that is for the main socket alone.
   */
  private readSwitchFrame(ws: WebSocket, text: string): Array<[string, StreamMsg]> | 'refused' | 'error' | null {
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      return null;
    }
    if (!msg || typeof msg !== 'object') return null;
    if (this.proto.refused?.(msg as Json)) return 'refused';
    const answer = this.proto.reply?.(msg as Json);
    if (answer) ws.send(JSON.stringify(answer));
    const delivered: Array<[string, StreamMsg]> = [];
    this.proto.read(msg as Json, (topic, m) => {
      if (this.topics.has(topic)) delivered.push([topic, m]);
    });
    if (delivered.length > 0) return delivered;
    return isErrorFrame(msg as Json) ? 'error' : null;
  }

  private promote(
    next: WebSocket,
    targetUrl: string,
    targetIndex: number,
    subscribed: Set<string>,
    fromData: boolean,
  ): void {
    const wasRelayed = this.relayed();
    // Clear switchWs before clearTimers so stopProbe does not close the promoted socket.
    this.switchWs = null;
    this.switchSubscribed = null;
    this.switchFail = null;
    this.clearTimers();

    const old = this.ws;
    if (old) {
      old.onopen = null;
      old.onmessage = null;
      old.onerror = null;
      old.onclose = null;
      try {
        old.close();
      } catch {
        // ignore
      }
    }

    const now = Date.now();
    this.ws = next;
    this.url = targetUrl;
    this.urlIndex = targetIndex;
    this.heard = false;
    this.connectStartedAt = null;
    this.attempt = 0;
    const nowRelayed = this.relayed();
    if (!wasRelayed || !nowRelayed) this.probeFails = 0;
    this.lastHeard = now;
    this.promotedAt = now;
    this.promotedRoute = nowRelayed ? 'server' : 'direct';

    this.attachHandlers(next);
    this.startMaintenance(next);
    this.startStallTimer(next);

    this.pending.subscribe.clear();
    this.pending.unsubscribe.clear();
    const toUnsub = [...subscribed].filter((t) => !this.topics.has(t));
    const toSub = [...this.topics.keys()].filter((t) => !subscribed.has(t));
    if (toUnsub.length > 0) this.sendFrames(next, 'unsubscribe', toUnsub);
    if (toSub.length > 0) this.sendFrames(next, 'subscribe', toSub);

    if (fromData) this.hear();
    else this.setState(this.current, true);

    this.scheduleProbe();
  }

  private discardSwitch(): void {
    this.racing = false;
    this.switchSubscribed = null;
    this.switchFail = null;
    clearTimeout(this.switchTimer);
    this.switchTimer = undefined;
    const ws = this.switchWs;
    this.switchWs = null;
    if (ws) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onerror = null;
      ws.onclose = null;
      try {
        ws.close();
      } catch {
        // ignore
      }
    }
  }

  private stopProbe(): void {
    this.probeGen += 1;
    clearTimeout(this.probeTimer);
    this.probeTimer = undefined;
    this.discardSwitch();
  }

  private take(ws: WebSocket, text: string): void {
    if (this.ws !== ws) return;
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    if (!msg || typeof msg !== 'object') return;
    const refused = this.proto.refused?.(msg as Json);
    if (refused) {
      this.retryWithout(ws, refused.bad, refused.batch);
      return;
    }
    const answer = this.proto.reply?.(msg as Json);
    if (answer) ws.send(JSON.stringify(answer));
    if (!this.heard && this.allQuiet() && !isErrorFrame(msg as Json)) {
      this.connectStartedAt = null;
      this.hear();
    } else if (this.heard && this.relayed() !== this.lastRelayed) {
      if (!this.relayed()) {
        this.stopProbe();
        this.hear();
      } else {
        this.setState(this.current, true);
        this.scheduleProbe();
      }
    }
    this.proto.read(msg as Json, (topic, m) => {
      const set = this.topics.get(topic);
      if (set && this.connectStartedAt !== null && !this.allQuiet()) {
        const route: RouteKind = this.relayed() ? 'server' : 'direct';
        const elapsed = Math.max(0, Date.now() - this.connectStartedAt);
        this.connectStartedAt = null;
        this.recordLatency(route, elapsed, this.heard);
      }
      if (!this.heard) this.hear();
      if (set) for (const listener of set) listener.message(m);
    });
  }

  private clearTimers(): void {
    clearTimeout(this.stallTimer);
    clearTimeout(this.openTimer);
    clearTimeout(this.wakeTimer);
    clearTimeout(this.raceTimer);
    clearInterval(this.beatTimer);
    clearInterval(this.watchTimer);
    this.raceTimer = undefined;
    this.stallTimer = undefined;
    this.openTimer = undefined;
    this.wakeTimer = undefined;
    this.beatTimer = undefined;
    this.watchTimer = undefined;
    this.stopProbe();
  }

  private shutdown(): void {
    if (this.topics.size > 0) return;
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    this.clearTimers();
    const ws = this.ws;
    this.ws = null;
    this.connectStartedAt = null;
    if (ws) {
      ws.onopen = null;
      ws.onclose = null;
      ws.onerror = null;
      ws.onmessage = null;
      ws.close();
    }
    this.pending.subscribe.clear();
    this.pending.unsubscribe.clear();
    this.attempt = 0;
    this.probeFails = 0;
    this.directProbeCursor = 0;
    this.serverProbeBaseMs = SERVER_PROBE_MS;
    this.promotedAt = 0;
    this.promotedRoute = null;
    this.current = 'connecting';
  }
}

export class StreamHub {
  private readonly connections = new Map<string, Connection>();
  private extra: Awaited<ReturnType<typeof loadMore>> | null = null;
  private poller: InstanceType<Awaited<ReturnType<typeof loadMore>>['Poller']> | null = null;
  private indexPoller: InstanceType<Awaited<ReturnType<typeof loadMore>>['Poller']> | null = null;
  private idxPoller: InstanceType<Awaited<ReturnType<typeof loadMore>>['Poller']> | null = null;

  subscribe(venue: Venue, spec: StreamSpec, listener: StreamListener): () => void {
    const socket = socketOf(venue, spec);
    if (!PROTOCOLS[socket] && !this.extra) {
      // Loaded once, then this subscription goes ahead — unless dropped meanwhile.
      let off: (() => void) | null = null;
      let dropped = false;
      listener.state('connecting', false);
      void loadMore().then((m) => {
        this.extra ??= m;
        if (!dropped) off = this.subscribe(venue, spec, listener);
      });
      return () => {
        dropped = true;
        off?.();
      };
    }
    if (venue === 'lighter-perp' && spec.kind === 'kline' && this.extra) {
      this.poller ??= this.extra.lighterPoller();
      return this.poller.add(spec.symbol, this.extra.lighterResolution(spec.interval), listener);
    }
    // An index is the server's own: its bars are asked for, and it has nothing else to stream.
    if (venue === 'index' && this.extra) {
      if (spec.kind !== 'kline') {
        listener.state('stalled', false);
        return () => {};
      }
      this.indexPoller ??= this.extra.indexPoller();
      return this.indexPoller.add(spec.symbol, spec.interval, listener);
    }
    // IDX bars come from our server's shared TradingView websocket; no trades/orderbook/liquidations.
    if (venue === 'idx' && this.extra) {
      if (spec.kind !== 'kline') {
        listener.state('stalled', false);
        return () => {};
      }
      this.idxPoller ??= this.extra.idxPoller();
      return this.idxPoller.add(spec.symbol, spec.interval, listener);
    }
    let conn = this.connections.get(socket);
    if (!conn) {
      const make = PROTOCOLS[socket] ?? this.extra?.PROTOCOLS[socket];
      if (!make) return this.extra!.later(socket, () => this.subscribe(venue, spec, listener));
      conn = new Connection(make());
      this.connections.set(socket, conn);
    }
    const topic = conn.topic(spec, venue);
    // This exchange does not stream it: say so rather than wait forever.
    if (topic === '') {
      listener.state('stalled', false);
      return () => {};
    }
    const isLiq = spec.kind === 'liquidations';
    return conn.add(topic, listener, isLiq || (spec.kind === 'kline' && spec.quiet === true), isLiq);
  }
}
