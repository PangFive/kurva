/**
 * U74 behaviour tests:
 * - Finding 1: WOOFi & Nado have no order book (`topic() === ''`). `OrderFlowHub`
 *   reports `state('stalled', false)` and returns a no-op unsubscribe without
 *   throwing in `onopen`, while trades/tape subscribe and receive prints.
 * - Finding 8: WOOFi poller sets `ws.url` from `res.url` so proxied polls report
 *   `relayed = true`, tolerates transient poll failures (closing only after
 *   consecutive failures), skips overlapping in-flight polls, and deduplicates
 *   trades by id/timestamp.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { after, test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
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
});

const OrigBC = globalThis.BroadcastChannel;
const channels: BroadcastChannel[] = [];
if (typeof OrigBC === 'function') {
  globalThis.BroadcastChannel = class extends OrigBC {
    constructor(name: string) {
      super(name);
      channels.push(this);
      (this as unknown as { unref?: () => void }).unref?.();
    }
  };
}
after(() => {
  for (const ch of channels) ch.close();
});

const { OrderFlowHub, loadMoreSockets, subscribeFrames } = await import('../engine/orderflow-streams.ts');
const { poller } = await import('./woofi/socket.ts');
const { Connection } = await import('../engine/streams.ts');
const { tradeFlow } = await import('./kit-trades.ts');
const { block, clearAll, wsKey } = await import('../engine/reach.ts');
import type { SocketState, StreamMsg } from '../engine/streams.ts';

await loadMoreSockets();

const flush = async (n = 8) => {
  for (let i = 0; i < n; i++) await Promise.resolve();
};

const row = (t: number, side: string, qty: number, price = 42_000, id?: string | number) => ({
  ...(id !== undefined ? { id } : {}),
  side,
  executed_price: price,
  executed_quantity: qty,
  executed_timestamp: t,
});

function responseWithUrl(body: unknown, url: string, status = 200): Response {
  const res = new Response(JSON.stringify(body), { status });
  Object.defineProperty(res, 'url', { value: url, configurable: true });
  return res;
}

class FakeNadoWs {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 3;
  static opened: FakeNadoWs[] = [];

  readyState = 0;
  readonly sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    FakeNadoWs.opened.push(this);
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.onopen?.();
    }, 0);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

test('OrderFlowHub: WOOFi book reports stalled without breaking tape subscription, and proxied polls report relayed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const directUrl = 'https://api.orderly.org/v1/public/market_trades?symbol=PERP_BTC_USDC&limit=100';
  const proxiedUrl = `http://localhost:5173/proxy/http?url=${encodeURIComponent(directUrl)}`;

  const queue: Array<{ rows: ReturnType<typeof row>[]; url: string }> = [
    { rows: [row(1_000, 'BUY', 0.5)], url: proxiedUrl },
    { rows: [row(2_000, 'BUY', 1.25, 42_500), row(1_500, 'SELL', 0.75, 42_400), row(1_000, 'BUY', 0.5)], url: proxiedUrl },
    { rows: [row(3_000, 'BUY', 2.0, 42_600), row(2_000, 'BUY', 1.25, 42_500)], url: directUrl },
  ];

  const realFetch = globalThis.fetch;
  globalThis.fetch = (() => {
    const next = queue.shift() ?? { rows: [], url: directUrl };
    return Promise.resolve(responseWithUrl({ success: true, data: { rows: next.rows } }, next.url));
  }) as typeof fetch;

  try {
    assert.deepEqual(subscribeFrames('woofi-perp', 'book', 'PERP_BTC_USDC'), { topic: '', frames: [] });

    const hub = new OrderFlowHub();
    const prints: StreamMsg[] = [];
    const printStates: Array<{ state: SocketState; relayed: boolean }> = [];
    const bookStates: Array<{ state: SocketState; relayed: boolean }> = [];

    // Subscribe both prints and book on the shared OrderFlowHub (mirroring Flow.open).
    const offPrints = hub.subscribe('woofi-perp', 'prints', 'PERP_BTC_USDC', {
      message: (m) => prints.push(m),
      state: (state, relayed) => printStates.push({ state, relayed }),
    });
    const offBook = hub.subscribe('woofi-perp', 'book', 'PERP_BTC_USDC', {
      message: () => assert.fail('WOOFi has no public REST book'),
      state: (state, relayed) => bookStates.push({ state, relayed }),
    });

    assert.deepEqual(bookStates, [{ state: 'stalled', relayed: false }], 'empty book topic immediately reports stalled');

    // Open poller + 1st baseline poll (via /proxy/http).
    t.mock.timers.tick(1);
    await flush();
    assert.equal(prints.length, 0, 'first poll sets baseline only');
    assert.deepEqual(printStates.at(-1), { state: 'live', relayed: true }, 'proxied poll reports relayed=true');

    // 2nd poll at +2s delivers new trades oldest-first while still proxied.
    t.mock.timers.tick(2_000);
    await flush();
    assert.deepEqual(prints, [
      { kind: 'print', time: 1_500, price: 42_400, qty: 0.75, buy: false },
      { kind: 'print', time: 2_000, price: 42_500, qty: 1.25, buy: true },
    ]);
    assert.deepEqual(printStates.at(-1), { state: 'live', relayed: true });

    // 3rd poll at +4s answers directly -> relayed flips back to false.
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(prints.length, 3);
    assert.deepEqual(prints[2], { kind: 'print', time: 3_000, price: 42_600, qty: 2.0, buy: true });
    assert.deepEqual(printStates.at(-1), { state: 'live', relayed: false }, 'direct poll reports relayed=false');

    offBook();
    offPrints();
    t.mock.timers.tick(15_000);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('OrderFlowHub: Nado book reports stalled without throwing in onopen, and tape receives x18 trades', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const realWs = globalThis.WebSocket;
  FakeNadoWs.opened = [];
  globalThis.WebSocket = FakeNadoWs as unknown as typeof WebSocket;

  try {
    assert.deepEqual(subscribeFrames('nado-perp', 'book', '2'), { topic: '', frames: [] });

    const hub = new OrderFlowHub();
    const prints: StreamMsg[] = [];
    const printStates: Array<{ state: SocketState; relayed: boolean }> = [];
    const bookStates: Array<{ state: SocketState; relayed: boolean }> = [];

    const offPrints = hub.subscribe('nado-perp', 'prints', '2', {
      message: (m) => prints.push(m),
      state: (state, relayed) => printStates.push({ state, relayed }),
    });
    const offBook = hub.subscribe('nado-perp', 'book', '2', {
      message: () => assert.fail('Nado has no book snapshot'),
      state: (state, relayed) => bookStates.push({ state, relayed }),
    });

    assert.deepEqual(bookStates, [{ state: 'stalled', relayed: false }]);

    // Trigger FakeNadoWs onopen: must NOT throw and must subscribe trade stream for product 2.
    t.mock.timers.tick(1);
    await flush();

    assert.equal(FakeNadoWs.opened.length, 1);
    const ws = FakeNadoWs.opened[0]!;
    assert.deepEqual(
      ws.sent.map((s) => JSON.parse(s)),
      [{ method: 'subscribe', stream: { type: 'trade', product_id: 2 }, id: 2 }],
    );

    ws.onmessage?.({
      data: JSON.stringify({
        type: 'trade',
        product_id: 2,
        timestamp: '1700000001234000000',
        price: '46783300000000000000000',
        taker_qty: '-250000000000000000',
        is_taker_buyer: false,
      }),
    });

    assert.deepEqual(prints, [{ kind: 'print', time: 1700000001234, price: 46783.3, qty: 0.25, buy: false }]);
    assert.deepEqual(printStates.at(-1), { state: 'live', relayed: false });

    offBook();
    offPrints();
    t.mock.timers.tick(15_000);
  } finally {
    globalThis.WebSocket = realWs;
  }
});

test('WOOFi poller: skips overlapping polls, deduplicates by trade id/time, and closes only after consecutive failures', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const realFetch = globalThis.fetch;

  let fetchCalls = 0;
  let pendingResolve: ((res: Response) => void) | null = null;
  let mode: 'baseline' | 'slow' | 'dup_and_id' | 'fail' | 'recover' = 'baseline';

  globalThis.fetch = (() => {
    fetchCalls += 1;
    if (mode === 'baseline') {
      return Promise.resolve(
        responseWithUrl({ success: true, data: { rows: [row(100, 'BUY', 1, 100, 't1')] } }, 'https://api.orderly.org/v1/public/market_trades'),
      );
    }
    if (mode === 'slow') {
      return new Promise<Response>((resolve) => {
        pendingResolve = resolve;
      });
    }
    if (mode === 'dup_and_id') {
      // Includes an older trade (t=50) not in baseline, duplicate t1, and two trades at t=200 with distinct ids.
      return Promise.resolve(
        responseWithUrl(
          {
            success: true,
            data: {
              rows: [
                row(200, 'BUY', 1, 101, 't3'),
                row(200, 'BUY', 1, 101, 't2'),
                row(100, 'BUY', 1, 100, 't1'),
                row(50, 'SELL', 9, 99, 't0-stale'),
              ],
            },
          },
          'https://api.orderly.org/v1/public/market_trades',
        ),
      );
    }
    if (mode === 'fail') {
      return Promise.reject(new TypeError('network glitch'));
    }
    return Promise.resolve(
      responseWithUrl(
        { success: true, data: { rows: [row(300, 'SELL', 2, 102, 't4'), row(200, 'BUY', 1, 101, 't3')] } },
        'https://api.orderly.org/v1/public/market_trades',
      ),
    );
  }) as typeof fetch;

  try {
    const ws = poller();
    const trades: Array<{ ts: number; size: number; side: string }> = [];
    let errors = 0;
    let closed = 0;
    ws.onopen = () => ws.send(JSON.stringify({ event: 'subscribe', symbol: 'PERP_BTC_USDC' }));
    ws.onmessage = (e) => {
      const m = JSON.parse(e.data) as { topic?: string; ts?: number; data?: { size: number; side: string } };
      if (m.topic?.endsWith('@trade') && m.data) trades.push({ ts: m.ts!, size: m.data.size, side: m.data.side });
    };
    ws.onerror = () => {
      errors += 1;
    };
    ws.onclose = () => {
      closed += 1;
    };

    // 1) Baseline poll at t=0.
    t.mock.timers.tick(1);
    await flush();
    assert.equal(fetchCalls, 1);
    assert.equal(trades.length, 0);

    // 2) Slow poll at t=2s stays in flight across t=4s and t=6s -> overlapping polls MUST be skipped.
    mode = 'slow';
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(fetchCalls, 2, 'slow poll started');

    t.mock.timers.tick(2_000);
    await flush();
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(fetchCalls, 2, 'overlapping ticks skipped while poll is in flight');

    pendingResolve!(
      responseWithUrl(
        { success: true, data: { rows: [row(150, 'SELL', 0.5, 100, 't1b'), row(100, 'BUY', 1, 100, 't1')] } },
        'https://api.orderly.org/v1/public/market_trades',
      ),
    );
    await flush();
    assert.deepEqual(trades, [{ ts: 150, size: 0.5, side: 'SELL' }]);

    // 3) Dedupe by trade id & timestamp watermark (stale t=50 ignored, t2 & t3 with same ts/price/qty/side both delivered once).
    mode = 'dup_and_id';
    t.mock.timers.tick(2_000);
    await flush();
    assert.deepEqual(trades, [
      { ts: 150, size: 0.5, side: 'SELL' },
      { ts: 200, size: 1, side: 'BUY' },
      { ts: 200, size: 1, side: 'BUY' },
    ]);

    // Repeating same response emits zero duplicates.
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(trades.length, 3);

    // 4) Transient failures: 1 and 2 failures do NOT close the socket; a recovery resets the counter.
    mode = 'fail';
    t.mock.timers.tick(2_000);
    await flush();
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(ws.readyState, 1, 'socket stays open after 2 transient poll failures');
    assert.equal(errors, 0);
    assert.equal(closed, 0);

    mode = 'recover';
    t.mock.timers.tick(2_000);
    await flush();
    assert.equal(trades.length, 4, 'recovered poll delivers new trade and resets failure streak');

    // 5) Three consecutive failures close the socket.
    mode = 'fail';
    for (let i = 0; i < 3; i++) {
      t.mock.timers.tick(2_000);
      await flush();
    }
    assert.equal(errors, 1);
    assert.equal(closed, 1);
    assert.equal(ws.readyState, 3);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('kit-trades: a reconnected socket is subscribed again (Nado)', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 5_000_000 });
  const realWs = globalThis.WebSocket;
  FakeNadoWs.opened = [];
  globalThis.WebSocket = FakeNadoWs as unknown as typeof WebSocket;

  try {
    const hub = new OrderFlowHub();
    const prints: StreamMsg[] = [];
    const off = hub.subscribe('nado-perp', 'prints', '2', { message: (m) => prints.push(m), state: () => {} });
    const frame = { method: 'subscribe', stream: { type: 'trade', product_id: 2 }, id: 2 };
    const trade = JSON.stringify({ type: 'trade', product_id: 2, timestamp: '1700000001234000000', price: '1000000000000000000', taker_qty: '1000000000000000000', is_taker_buyer: true });

    t.mock.timers.tick(1);
    await flush();
    const first = FakeNadoWs.opened[0]!;
    first.onmessage?.({ data: trade });
    first.close();

    t.mock.timers.tick(1_000);
    await flush();
    t.mock.timers.tick(1);
    await flush();
    const second = FakeNadoWs.opened[1]!;
    assert.deepEqual(second.sent.map((s) => JSON.parse(s)), [frame], 'the new socket asks for the market again');
    off();
    t.mock.timers.tick(15_000);
  } finally {
    globalThis.WebSocket = realWs;
  }
});

test('kit-trades: the direct trial socket is subscribed and takes the stream back from the server', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 6_000_000 });
  const realWs = globalThis.WebSocket;
  FakeNadoWs.opened = [];
  globalThis.WebSocket = FakeNadoWs as unknown as typeof WebSocket;
  const DIRECT = 'wss://direct.example/ws';
  const RELAY = 'ws://localhost:5173/api/relay/ws?venue=example';

  try {
    block(wsKey('direct.example'));
    const conn = new Connection(
      tradeFlow({
        urls: [DIRECT, RELAY],
        books: false,
        frames: (op, what, symbol) => [{ op, what, symbol }],
        read: (m) => (m.fill ? { symbol: 'X', fills: [{ time: 1, price: 2, qty: 3, buy: true }] } : null),
      }),
    );
    const relayed: boolean[] = [];
    const off = conn.add('trades|X', { message: () => {}, state: (_s, r) => relayed.push(r) }, true);
    const frame = { op: 'subscribe', what: 'trades', symbol: 'X' };

    t.mock.timers.tick(1);
    await flush();
    const relay = FakeNadoWs.opened[0]!;
    assert.equal(relay.url, RELAY);
    assert.deepEqual(relay.sent.map((s) => JSON.parse(s)), [frame]);
    relay.onmessage?.({ data: JSON.stringify({ fill: true }) });

    t.mock.timers.tick(15_000);
    await flush();
    t.mock.timers.tick(1);
    await flush();
    const trial = FakeNadoWs.opened[1]!;
    assert.equal(trial.url, DIRECT);
    assert.deepEqual(trial.sent.map((s) => JSON.parse(s)), [frame], 'the trial socket asks for the market itself');
    trial.onmessage?.({ data: JSON.stringify({ fill: true }) });
    assert.equal(relay.readyState, 3);
    assert.equal(relayed.at(-1), false);
    off();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    globalThis.WebSocket = realWs;
  }
});

test('WOOFi poller: identical fills in one millisecond are each passed on, once', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 7_000_000 });
  const realFetch = globalThis.fetch;
  const twin = row(20, 'BUY', 1);
  const answers = [[row(10, 'BUY', 1)], [twin, row(10, 'BUY', 1)], [twin, twin, row(10, 'BUY', 1)], [twin, twin, row(10, 'BUY', 1)]];
  globalThis.fetch = (() => Promise.resolve(responseWithUrl({ success: true, data: { rows: answers.shift() ?? [] } }, 'https://api.orderly.org/x'))) as typeof fetch;

  try {
    const ws = poller();
    let heard = 0;
    ws.onopen = () => ws.send(JSON.stringify({ event: 'subscribe', symbol: 'PERP_BTC_USDC' }));
    ws.onmessage = (e) => {
      if ((JSON.parse(e.data as string) as { topic?: string }).topic) heard += 1;
    };
    t.mock.timers.tick(1);
    await flush();
    const counts: number[] = [];
    for (let i = 0; i < 3; i++) {
      t.mock.timers.tick(2_000);
      await flush();
      counts.push(heard);
    }
    assert.deepEqual(counts, [1, 2, 2]);
    ws.close();
  } finally {
    globalThis.fetch = realFetch;
  }
});
