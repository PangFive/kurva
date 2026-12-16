/**
 * The badge's "History: …" line, on the engine worker itself: a series opened
 * while the exchange's REST host is blocked reads through the Muara server, and
 * a later read that goes direct says so — also when it brings no new bar.
 * The wasm engine, the exchange and the sockets are faked.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { after, test } from 'node:test';

/** The engine as far as loading a hidden chart asks anything of it. */
const ENGINE = `
  export default () => Promise.resolve();
  const anything = (own) => new Proxy(own, { get: (t, k) => (k === 'then' ? undefined : k in t ? t[k] : () => undefined) });
  export class ChartEngine {
    constructor() {
      return anything({ renderer: () => '2d', precision: () => 2, visible_from: () => 0 });
    }
  }
  export class LiveFeedEngine {
    constructor() {
      return anything({ bar: () => null });
    }
  }
  export const timeframe_info = (timeframe) => ({ timeframe, interval: '1m', group: 1, base: '1m', live: '1m', barMs: 60000, baseMs: 60000, intervalMs: 60000 });
  export const bar_start = (_timeframe, at) => Math.floor(at / 60000) * 60000;
  export const fold_candles = (_timeframe, time, open, high, low, close, volume, buy) => ({ time, open, high, low, close, volume, buy });
  export const indicator_values = () => null;
  export const profile_spec = () => null;
  export const study_catalog = () => [];
  export const symbol_rating = () => null;
  export const symbol_returns = () => null;
  export const decode_partition = () => null;
`;

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.endsWith('/muara_wasm.js')) return { url: 'fake:engine', shortCircuit: true };
    if (specifier.endsWith('?url')) return { url: 'fake:url', shortCircuit: true };
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (specifier.startsWith('.')) {
        for (const ext of ['.ts', '.tsx']) {
          try {
            return nextResolve(specifier + ext, context);
          } catch {
            // continue
          }
        }
      }
      throw err;
    }
  },
  load(url, context, nextLoad) {
    if (url === 'fake:engine') return { format: 'module', source: ENGINE, shortCircuit: true };
    if (url === 'fake:url') return { format: 'module', source: "export default 'x';", shortCircuit: true };
    return nextLoad(url, context);
  },
});

// The worker keeps timers for as long as a chart lives; none should hold the run open.
const realSetTimeout = globalThis.setTimeout;
const realSetInterval = globalThis.setInterval;
const unref = <T>(handle: T): T => ((handle as { unref?: () => void }).unref?.(), handle);
globalThis.setTimeout = ((fn: () => void, ms?: number) => unref(realSetTimeout(fn, ms))) as typeof setTimeout;
globalThis.setInterval = ((fn: () => void, ms?: number) => unref(realSetInterval(fn, ms))) as typeof setInterval;
const sleep = (ms: number) => new Promise<void>((resolve) => void realSetTimeout(resolve, ms));

const OrigBC = globalThis.BroadcastChannel;
const channels: BroadcastChannel[] = [];
globalThis.BroadcastChannel = class extends OrigBC {
  constructor(name: string) {
    super(name);
    channels.push(this);
    (this as unknown as { unref?: () => void }).unref?.();
  }
};

/** A socket that never says a word. */
class SilentSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  readyState = 0;
  onopen = null;
  onmessage = null;
  onerror = null;
  onclose = null;
  constructor(readonly url: string) {}
  send(): void {}
  close(): void {
    this.readyState = 3;
  }
  addEventListener(): void {}
  removeEventListener(): void {}
}
globalThis.WebSocket = SilentSocket as unknown as typeof WebSocket;
// A module in the worker's imports listens for the page going away.
globalThis.addEventListener ??= (() => {}) as typeof addEventListener;
globalThis.removeEventListener ??= (() => {}) as typeof removeEventListener;

const MINUTE = 60_000;
const HOST = 'fapi.binance.com';
/** The exchange's history: an hour of minutes ending five minutes ago, and nothing newer. */
const until = Math.floor(Date.now() / MINUTE) * MINUTE - 5 * MINUTE;
const since = until - 59 * MINUTE;
const asked: string[] = [];
const answered = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status }));

globalThis.fetch = ((input: string | URL | Request) => {
  let url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
  asked.push(url);
  if (url.startsWith('/api/relay/rest?url=')) url = decodeURIComponent(url.slice('/api/relay/rest?url='.length));
  if (!url.startsWith(`https://${HOST}/`)) return answered({}, 404);
  const q = new URL(url).searchParams;
  const from = Math.max(since, Math.ceil(Number(q.get('startTime') ?? since) / MINUTE) * MINUTE);
  const to = Math.min(until, Number(q.get('endTime') ?? until));
  const rows: unknown[][] = [];
  for (let t = from; t <= to; t += MINUTE) rows.push([t, '1', '2', '0.5', '1.5', '10']);
  return answered(rows.slice(-Number(q.get('limit') ?? 500)));
}) as typeof fetch;

interface Posted {
  t: string;
  id?: string;
  value?: { historyRelayed?: boolean; bars?: number };
}
const posted: Posted[] = [];
const scope: { postMessage(msg: Posted): void; onmessage: ((e: { data: unknown }) => void) | null } = {
  postMessage: (msg) => void posted.push(msg),
  onmessage: null,
};
Object.defineProperty(globalThis, 'self', { value: scope, configurable: true, writable: true });

const { block, clearAll, restKey, wake } = await import('./reach.ts');
await import('./worker.ts');

after(() => {
  scope.onmessage?.({ data: { t: 'destroy', id: 'c1' } });
  clearAll();
  for (const channel of channels) channel.close();
});

const status = () => posted.filter((m) => m.t === 'status' && m.id === 'c1').at(-1)?.value;
const canvas = () => ({ width: 800, height: 600, addEventListener() {}, removeEventListener() {}, getContext: () => null });

test('the history line follows a later read that goes direct', async () => {
  block(restKey(HOST));
  const send = (data: unknown) => scope.onmessage!({ data });
  await sleep(0);
  send({ t: 'create', id: 'c1', gl: canvas(), text: canvas(), feed: canvas(), width: 800, height: 600, dpr: 1, flat: true });
  send({ t: 'visible', id: 'c1', value: false });
  send({ t: 'market', id: 'c1', market: 'binance-perp:BTCUSDT', timeframe: '1m' });
  await sleep(1_200);
  assert.equal(status()?.bars, 60, 'the history is in');
  assert.equal(status()?.historyRelayed, true, 'blocked: read through the Muara server');

  // The network changes: blocks are forgotten and the tail is asked for again.
  const before = asked.length;
  wake();
  await sleep(300);
  assert.ok(
    asked.slice(before).some((u) => u.startsWith(`https://${HOST}/`)),
    'the next history read went direct',
  );
  assert.equal(status()?.bars, 60, 'and brought no new bar');
  assert.equal(status()?.historyRelayed, false, 'the line says it came from the exchange');
});
