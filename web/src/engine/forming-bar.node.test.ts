/**
 * The forming bar on a venue whose chart socket carries candles only (Bybit, OKX, Gate, Bitget, Hyperliquid, Aster):
 * its klines carry no trade id, so the kline owns the bar's open, high, low, close and volume and the separate trade
 * socket feeds the tape only. On the real engine worker, with sockets and `fetch` faked:
 * - a trade the kline snapshot already holds is not added to the bar again: the separate print does not count twice,
 *   whether the snapshot with it comes before or after a later snapshot from before it (the bar's volume is only ever
 *   the kline's own, never the kline's plus the print);
 * - the same trade still reaches the tape (`push_trades`), where footprint and delta read it.
 *
 * Not claimed: that a stale snapshot is ignored. The engine does take a later, older snapshot as the bar's volume
 * (both klines have `last_trade_id` 0, `crates/core/src/live.rs:68`); only the double count is excluded here.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { after, test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    // Vite's asset imports: only the name is needed here.
    if (specifier.includes('?url') || specifier.includes('?worker')) {
      return { url: `data:text/javascript,export default ${JSON.stringify(JSON.stringify(specifier))}`, shortCircuit: true };
    }
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (specifier.startsWith('.')) {
        for (const ext of ['.ts', '.tsx']) {
          try {
            return nextResolve(specifier + ext, context);
          } catch {
            // try next extension
          }
        }
      }
      throw err;
    }
  },
  load(url, context, nextLoad) {
    // The catalogue and the like come as JSON modules in places.
    if (url.endsWith('.json')) return { format: 'module', source: `export default ${readFileSync(new URL(url), 'utf8')}`, shortCircuit: true };
    return nextLoad(url, context);
  },
});

// Every timer the worker sets, to be let go of at the end (see `after`).
const timers = new Set<ReturnType<typeof setTimeout>>();
let stopped = false;
for (const name of ['setTimeout', 'setInterval'] as const) {
  const real = globalThis[name] as (...a: unknown[]) => ReturnType<typeof setTimeout>;
  (globalThis as unknown as Record<string, unknown>)[name] = (...args: unknown[]) => {
    const handle = real(...args);
    timers.add(handle);
    if (stopped) handle.unref();
    return handle;
  };
}

// A channel with no handle behind it: a real one keeps the process's event loop open and, closed while the worker's
// timers still post, crashes it on exit under load (libuv `!(handle->flags & UV_HANDLE_CLOSING)`).
globalThis.BroadcastChannel = class {
  onmessage: unknown = null;
  onmessageerror: unknown = null;
  postMessage(): void {}
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
  unref(): void {}
} as unknown as typeof BroadcastChannel;

class StubCtx {
  constructor() {
    const fields: Record<string | symbol, unknown> = { font: '' };
    // The engine checks the context's class: the proxy stays an instance of it.
    return new Proxy(this, {
      get(_, prop) {
        if (prop in fields) return fields[prop];
        if (prop === 'measureText') return (text: string) => ({ width: text.length * 7 });
        if (prop === 'createImageData') return (w: number, h: number) => ({ width: w, height: h, data: new Uint8ClampedArray(w * h * 4) });
        return () => {};
      },
      set(_, prop, value) {
        fields[prop] = value;
        return true;
      },
    });
  }
}
class StubCanvas {
  width = 800;
  height = 600;
  getContext(kind: string): StubCtx | null {
    return kind === '2d' ? new StubCtx() : null;
  }
  addEventListener(): void {}
  removeEventListener(): void {}
}
const canvas = () => new StubCanvas() as unknown as OffscreenCanvas;

class FakeWs {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  static opened: FakeWs[] = [];

  readyState = 0;
  readonly sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    FakeWs.opened.push(this);
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.onopen?.();
    }, 0);
  }
  send(data: string): void {
    this.sent.push(data);
  }
  say(msg: unknown): void {
    this.onmessage?.({ data: JSON.stringify(msg) });
  }
  close(): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

type Posted = { t: string; id?: string; value?: Record<string, unknown> };
// As in a worker: no page storage to read.
Reflect.deleteProperty(globalThis, 'localStorage');

const posted: Posted[] = [];
const scope = { postMessage: (msg: Posted) => void posted.push(msg), onmessage: null as null | ((e: { data: unknown }) => void) };
Object.assign(globalThis, {
  self: scope,
  addEventListener: () => {},
  removeEventListener: () => {},
  OffscreenCanvas: StubCanvas,
  OffscreenCanvasRenderingContext2D: StubCtx,
  WebSocket: FakeWs,
  requestAnimationFrame: (fn: (t: number) => void) => setTimeout(() => fn(performance.now()), 16),
  cancelAnimationFrame: (id: ReturnType<typeof setTimeout>) => clearTimeout(id),
  fetch: (input: string | URL) => {
    const url = String(input);
    const json = (body: unknown) => Promise.resolve(new Response(JSON.stringify(body), { status: 200 }));
    if (url.includes('/public/instruments')) return json({ data: [{ ctVal: '0.01' }] });
    if (url.includes('/futures/usdt/contracts/')) return json({ quanto_multiplier: '0.0001' });
    if (url.includes('catalog')) return json({ products: [] });
    if (url.includes('api.bybit.com/v5/market/kline')) {
      // Newest first, as Bybit answers: the minutes closed before this one.
      const open = Math.floor(Date.now() / 60_000) * 60_000;
      const list = [1, 2, 3].map((k) => [String(open - k * 60_000), '100', '101', '99', '100', '5', '500']);
      return json({ retCode: 0, result: { list } });
    }
    return Promise.resolve(new Response('{}', { status: 404 }));
  },
});

const wasm = await import('../wasm/pkg/muara_wasm.js');
wasm.initSync({ module: readFileSync(new URL('../wasm/pkg/muara_wasm_bg.wasm', import.meta.url)) });
const { ChartEngine } = wasm;


/** Every call the worker makes on the engine's live bar and trade tape, in order. */
const calls: { name: string; args: unknown[] }[] = [];
for (const name of ['set_live_taker', 'push_trades', 'clear_live'] as const) {
  const real = (ChartEngine.prototype as unknown as Record<string, (...a: unknown[]) => unknown>)[name]!;
  (ChartEngine.prototype as unknown as Record<string, (...a: unknown[]) => unknown>)[name] = function (this: unknown, ...args: unknown[]) {
    calls.push({ name, args });
    return real.apply(this, args);
  };
}

const send = (msg: unknown) => scope.onmessage!({ data: msg });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

after(async () => {
  // The worker's own sockets and slot go first; its timers (a frame, a reconnect, a poll) are then let go of, so the
  // process ends by itself: `process.exit` with the engine's wasm still compiling on background threads can abort
  // the process (libuv `!(handle->flags & UV_HANDLE_CLOSING)`) under load.
  send({ t: 'destroy', id: 'a' });
  for (const ws of FakeWs.opened) ws.close();
  await wait(100);
  stopped = true;
  for (const handle of timers) handle.unref();
});

async function until<T>(what: string, find: () => T | undefined, ms = 20_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const found = find();
    if (found !== undefined) return found;
    assert.ok(Date.now() < end, `timed out: ${what}`);
    await wait(10);
  }
}
const asked = (topic: string) => FakeWs.opened.findLast((w) => w.readyState === 1 && w.sent.some((s) => s.includes(topic)));
/** The forming bar's volume and close as the engine was last given them: [time, open, high, low, close, volume, taker]. */
const lives = () => calls.filter((c) => c.name === 'set_live_taker').map((c) => c.args as number[]);

test('the kline owns the forming bar: a trade it holds is not added to it again', async () => {
  // Not across a minute's end: the bar the test follows is the one this minute opens.
  const into = Date.now() % 60_000;
  if (into > 40_000) await wait(60_000 - into + 500);
  await import('../engine/worker.ts');
  await until('worker ready', () => scope.onmessage ?? undefined);
  send({ t: 'create', id: 'a', gl: canvas(), text: canvas(), feed: canvas(), width: 800, height: 600, dpr: 1, flat: true });
  send({ t: 'market', id: 'a', market: 'bybit-perp:BTCUSDT', timeframe: '1m' });
  const socket = await until('bybit socket', () => asked('kline.1.BTCUSDT'));
  await until('trade socket', () => asked('publicTrade.BTCUSDT'));
  const start = Math.floor(Date.now() / 60_000) * 60_000;
  const kline = (close: string, volume: string) => socket.say({ topic: 'kline.1.BTCUSDT', data: [{ start, open: '100', high: '101', low: '99', close, volume, confirm: false }] });

  kline('100', '5');
  await until('first live bar', () => lives().find((l) => l[5] === 5));
  calls.length = 0;

  // A trade of 1 coin at 100.5, heard on the trade socket: it goes to the tape, and the bar waits for its kline.
  const trades = asked('publicTrade.BTCUSDT')!;
  trades.say({ topic: 'publicTrade.BTCUSDT', data: [{ T: Date.now(), p: '100.5', v: '1', S: 'Buy' }] });
  await until('tape', () => calls.find((c) => c.name === 'push_trades'));
  await wait(60);
  assert.deepEqual(lives().filter((l) => l[5] !== 5), [], `the forming bar moved on a print alone: ${JSON.stringify(lives())}`);

  // The kline snapshot that holds the trade: 6 coins, not 7.
  kline('100.5', '6');
  await until('snapshot with the trade', () => lives().find((l) => l[5] === 6));
  // A snapshot from before it arrives late: the engine takes it as it is (see the header), and it is never 7.
  kline('100', '5');
  await wait(60);
  const volumes = lives().map((l) => l[5]!);
  assert.ok(volumes.every((v) => v === 5 || v === 6), `volumes ${volumes.join(', ')}: a trade counted twice`);
  assert.ok(volumes.includes(6), 'the snapshot with the trade was given to the engine');
});
