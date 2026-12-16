/**
 * Live trades into the engine (`node:test`), against the compiled WASM `ChartEngine`
 * and the real engine worker (`engine/worker.ts`) with sockets and `fetch` faked:
 * - three pushed trades move the forming bar's delta at once, with no history read;
 * - rows, then the join, then trades: a trade the rows hold is not counted again;
 * - Bybit, OKX, Gate and Binance charts' trades reach `push_trades` in coins with the right side;
 * - `clear_trades` on a symbol change and after a reconnect gap (`tapeGap` in the status).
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

const channels: BroadcastChannel[] = [];
const RealChannel = globalThis.BroadcastChannel;
globalThis.BroadcastChannel = class extends RealChannel {
  constructor(name: string) {
    super(name);
    channels.push(this);
    (this as unknown as { unref?: () => void }).unref?.();
  }
};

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
    return Promise.resolve(new Response('{}', { status: 404 }));
  },
});

const wasm = await import('../wasm/pkg/muara_wasm.js');
wasm.initSync({ module: readFileSync(new URL('../wasm/pkg/muara_wasm_bg.wasm', import.meta.url)) });
const { ChartEngine } = wasm;

/** Every call the worker makes on an engine's trade tape and rows, in order. */
const calls: { name: string; args: unknown[] }[] = [];
for (const name of ['push_trades', 'set_trade_join', 'set_bubble_join', 'set_footprint', 'set_footprint_ext', 'set_bubble_bins', 'clear_trades'] as const) {
  const real = (ChartEngine.prototype as unknown as Record<string, (...a: unknown[]) => unknown>)[name]!;
  (ChartEngine.prototype as unknown as Record<string, (...a: unknown[]) => unknown>)[name] = function (this: unknown, ...args: unknown[]) {
    calls.push({ name, args });
    return real.apply(this, args);
  };
}

const { ChartTradeTape } = await import('./orderflow.ts');

after(() => {
  for (const ch of channels) ch.close();
  // The worker keeps sockets and timers for good.
  setTimeout(() => process.exit(process.exitCode ?? 0), 50);
});

const T0 = 1_700_000_040_000; // a whole minute
const LIVE = T0 + 60_000;

/** One closed bar and a forming one of `volume` coins with no taker volume yet (no estimated delta). */
function engineWithDelta(volume: number): InstanceType<typeof ChartEngine> {
  const engine = new ChartEngine(canvas(), canvas(), canvas(), '1m', true);
  engine.resize(800, 600, 1);
  engine.set_studies('volumedelta');
  engine.set_candles(Float64Array.of(T0), Float64Array.of(100), Float64Array.of(110), Float64Array.of(90), Float64Array.of(100), Float64Array.of(5), Float64Array.of(2.5));
  engine.set_live_taker(LIVE, 100, 110, 90, 100, volume, -1);
  return engine;
}

let clock = 0;
/** The forming bar's delta text as the legend shows it. */
function deltaText(engine: InstanceType<typeof ChartEngine>): string {
  engine.draw((clock += 1_000));
  const values = (engine.legend() as { values: Record<string, string> }).values;
  const key = Object.keys(values).find((k) => k.startsWith('volumedelta') && k.endsWith(':histogram'));
  assert.ok(key, `no volume delta in the legend: ${Object.keys(values).join(', ')}`);
  return values[key]!;
}

/** The forming bar's numeric delta as the legend shows it. */
function delta(engine: InstanceType<typeof ChartEngine>): number {
  return Number(deltaText(engine).replace('−', '-'));
}

test('three pushed trades (2 bought, 1 sold, 1 coin each) move the forming bar delta by +1 at once', () => {
  const engine = engineWithDelta(3);
  const tape = new ChartTradeTape(engine);
  assert.equal(deltaText(engine), '—');
  tape.push(LIVE + 1_000, 100, 1, true);
  tape.push(LIVE + 2_000, 101, 1, true);
  tape.push(LIVE + 3_000, 99, 1, false);
  assert.equal(tape.flush(), true);
  assert.equal(delta(engine), 1);
  engine.free();
});

test('rows, then the join, then trades: a trade the rows hold is not counted again', () => {
  const engine = engineWithDelta(5);
  const tape = new ChartTradeTape(engine);
  // Heard before the history was read, still waiting to be pushed: the rows hold it.
  tape.push(LIVE + 1_000, 100, 1, true);
  calls.length = 0;
  // The forming bar as read at LIVE + 2 s: 3 coins bought, 1 sold.
  engine.set_footprint(Float64Array.of(LIVE, 1, 2, 0, 100, 3, 1), 1, false);
  tape.joinFootprint(LIVE + 2_000);
  assert.deepEqual(calls.map((c) => c.name), ['set_footprint', 'set_trade_join']);
  tape.flush();
  // One more, after the read: 3 bought and 2 sold of 5.
  tape.push(LIVE + 3_000, 100, 1, false);
  tape.flush();
  assert.equal(delta(engine), 1);
  engine.free();
});

const send = (msg: unknown) => scope.onmessage!({ data: msg });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function until<T>(what: string, find: () => T | undefined, ms = 5_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const found = find();
    if (found !== undefined) return found;
    assert.ok(Date.now() < end, `timed out: ${what}`);
    await wait(10);
  }
}
/** The open socket that asked for `topic`. */
const asked = (topic: string) => FakeWs.opened.findLast((w) => w.readyState === 1 && w.sent.some((s) => s.includes(topic)));
const pushes = () => calls.filter((c) => c.name === 'push_trades').map((c) => Array.from(c.args[0] as Float64Array));
const tapeGap = () => posted.findLast((m) => m.t === 'status' && m.id === 'a')?.value?.tapeGap ?? 0;

test('the worker: trades of each kind of venue reach push_trades in coins; join follows rows; cleared on gap and symbol change', async () => {
  await import('../engine/worker.ts');
  await until('worker ready', () => scope.onmessage ?? undefined);
  send({ t: 'create', id: 'a', gl: canvas(), text: canvas(), feed: canvas(), width: 800, height: 600, dpr: 1, flat: true });

  // Bybit, whose chart socket carries candles only.
  send({ t: 'market', id: 'a', market: 'bybit-perp:BTCUSDT', timeframe: '1m' });
  const socket = await until('bybit trade socket', () => asked('publicTrade.BTCUSDT'));
  calls.length = 0;
  const now = Date.now();
  socket.say({ topic: 'publicTrade.BTCUSDT', data: [{ T: now, p: '50000', v: '0.5', S: 'Buy' }, { T: now + 1, p: '49999', v: '0.25', S: 'Sell' }] });
  await until('bybit push', () => pushes()[0]);
  assert.deepEqual(pushes(), [[now, 50_000, 0.5, 1, now + 1, 49_999, 0.25, 0]]);

  // Rows from the page, then at once the join, with nothing pushed between.
  calls.length = 0;
  const bar = Math.floor(now / 60_000) * 60_000;
  send({ t: 'footprint', id: 'a', flat: Float64Array.of(bar, 1, 0, 0, 50_000, 1, 1), grid: 1, fitted: false, readAt: now + 2 });
  send({ t: 'bubbleBins', id: 'a', flat: Float64Array.of(bar, 1, 0, 0, 50_000, 1, 1), bin: 1, readAt: now + 3 });
  assert.deepEqual(calls.map((c) => c.name), ['set_footprint', 'set_trade_join', 'set_bubble_bins', 'set_bubble_join']);
  assert.deepEqual(calls[1]!.args, [now + 2]);
  assert.deepEqual(calls[3]!.args, [now + 3]);

  // The trade socket drops and comes back: the tape is emptied and the page told.
  calls.length = 0;
  const gapsBefore = tapeGap();
  socket.close();
  const again = await until('bybit reconnect', () => {
    const w = asked('publicTrade.BTCUSDT');
    return w && w !== socket ? w : undefined;
  });
  again.say({ topic: 'publicTrade.BTCUSDT', data: [{ T: Date.now(), p: '50001', v: '1', S: 'Buy' }] });
  await until('gap clear', () => calls.find((c) => c.name === 'clear_trades'));
  await until('gap said', () => (tapeGap() > gapsBefore ? true : undefined));

  // Another symbol and venue: cleared, and OKX contracts come as coins (0.01 each).
  calls.length = 0;
  send({ t: 'market', id: 'a', market: 'okx-perp:BTCUSDT', timeframe: '1m' });
  assert.ok(calls.some((c) => c.name === 'clear_trades'), 'clear_trades on symbol change');
  const okx = await until('okx trade socket', () => FakeWs.opened.findLast((w) => w.readyState === 1 && w.sent.some((s) => s.includes('"trades"'))));
  calls.length = 0;
  const later = Date.now();
  okx.say({ arg: { channel: 'trades', instId: 'BTCUSDT' }, data: [{ ts: String(later), px: '50000', sz: '150', side: 'sell' }] });
  await until('okx push', () => pushes()[0]);
  assert.deepEqual(pushes(), [[later, 50_000, 1.5, 0]]);

  // A venue whose socket is in the lazily loaded file, sized in contracts.
  send({ t: 'market', id: 'a', market: 'gate-perp:BTCUSDT', timeframe: '1m' });
  const gate = await until('gate trade socket', () => asked('futures.trades'));
  calls.length = 0;
  const then = Date.now();
  gate.say({ event: 'update', channel: 'futures.trades', result: [{ contract: 'BTCUSDT', create_time_ms: then, price: '50000', size: 100 }] });
  await until('gate push', () => pushes()[0]);
  assert.deepEqual(pushes(), [[then, 50_000, 0.01, 1]]);

  // Binance: the chart's own socket carries the trades, each pushed once.
  send({ t: 'market', id: 'a', market: 'binance-spot:BTCUSDT', timeframe: '1m' });
  const binance = await until('binance trade socket', () => asked('btcusdt@aggTrade'));
  calls.length = 0;
  const last = Date.now();
  binance.say({ e: 'aggTrade', s: 'BTCUSDT', T: last, p: '50000', q: '2', m: true, l: 7 });
  await until('binance push', () => pushes()[0]);
  await wait(20);
  assert.deepEqual(pushes(), [[last, 50_000, 2, 0]]);
});
