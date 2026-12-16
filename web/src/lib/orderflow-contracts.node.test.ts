/**
 * U84 behaviour tests (`node:test`):
 * - `coinsPerContract` and `venues/*\/contracts.ts` never silently default to 1 when a
 *   contract-size request fails or returns a payload without a valid positive multiplier.
 * - `Flow` (`holdFlow`), `listenPrints`, and `tradeCandles` (`kit-trades.ts`): when MEXC
 *   contract lookup fails (or returns an incomplete response), no trade or book sizes are
 *   emitted, state reports loading/retrying, and lookup retries with backoff; once `0.0001`
 *   arrives, `5,000` contracts emit `0.5` BTC (`5,000 * 0.0001`).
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

const { loadMoreSockets } = await import('../engine/orderflow-streams.ts');
const { clearAll } = await import('../engine/reach.ts');
const { clearContractSizes, coinsPerContract, holdFlow, listenPrints, releaseFlow } = await import('./orderflow.ts');
const { tradeCandles } = await import('../venues/kit-trades.ts');
const { mexcSocket } = await import('../venues/mexc/socket.ts');
const { contractSize: mexcContractSize } = await import('../venues/mexc/contracts.ts');
const { contractSize: kucoinContractSize } = await import('../venues/kucoin/contracts.ts');
const { contractSize: hashkeyContractSize } = await import('../venues/hashkey/contracts.ts');
const { contractSize: poloniexContractSize } = await import('../venues/poloniex/contracts.ts');
import type { StreamMsg } from '../engine/streams.ts';

await loadMoreSockets();

class FakeWs {
  static CONNECTING = 0;
  static OPEN = 1;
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

  close(): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

const flush = async (n = 8) => {
  for (let i = 0; i < n; i++) await Promise.resolve();
  await new Promise<void>((r) => setImmediate(r));
  for (let i = 0; i < n; i++) await Promise.resolve();
};

test('U84: coinsPerContract and venue contract readers never default missing/invalid fields to 1', () => {
  // Missing / malformed answers on contract-sized venues return NaN (never 1).
  assert.ok(Number.isNaN(mexcContractSize.read({}, 'BTC_USDT')));
  assert.ok(Number.isNaN(mexcContractSize.read({ data: {} }, 'BTC_USDT')));
  assert.ok(Number.isNaN(mexcContractSize.read(null, 'BTC_USDT')));
  assert.ok(Number.isNaN(kucoinContractSize.read({}, 'XBTUSDTM')));
  assert.ok(Number.isNaN(hashkeyContractSize.read({ contracts: [] }, 'BTCUSDT-PERPETUAL')));
  assert.ok(Number.isNaN(poloniexContractSize.read({ data: [] }, 'BTC_USDT_PERP')));

  assert.ok(Number.isNaN(coinsPerContract('mexc-perp', {})));
  assert.ok(Number.isNaN(coinsPerContract('gate-perp', {})));
  assert.ok(Number.isNaN(coinsPerContract('okx-perp', { data: [{}] })));
  assert.ok(Number.isNaN(coinsPerContract('blofin-perp', {})));
  assert.ok(Number.isNaN(coinsPerContract('htx-perp', { data: [{ amount: 0, vol: 0 }] })));

  // Valid contract answers return their exact coin multipliers.
  assert.equal(coinsPerContract('mexc-perp', { data: { contractSize: 0.0001 } }), 0.0001);
  assert.equal(coinsPerContract('gate-perp', { quanto_multiplier: '0.0001' }), 0.0001);
  assert.equal(coinsPerContract('okx-perp', { data: [{ ctVal: '0.01' }] }), 0.01);
  // Coin-denominated venues remain 1 coin per unit.
  assert.equal(coinsPerContract('binance-perp', {}), 1);
});

test('U84: MEXC contract lookup fails -> Flow emits no sizes and retries with backoff; once 0.0001 arrives, 5,000 contracts = 0.5 BTC', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_000_000 });
  const realFetch = globalThis.fetch;
  const realWs = globalThis.WebSocket;
  FakeWs.opened = [];
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  let contractLookups = 0;
  // Step 1: network error (direct + relay fail).
  // Step 2 (retry 1 at +1 s): HTTP 200 without `contractSize` field.
  // Step 3 (retry 2 at +3 s): HTTP 200 with `contractSize: 0.0001`.
  let phase: 'network_fail' | 'missing_field' | 'ready' = 'network_fail';

  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    if (u.includes('contract.mexc.com/api/v1/contract/detail') || u.includes('contract%2Fdetail')) {
      contractLookups += 1;
      if (phase === 'network_fail') {
        return Promise.reject(new TypeError('MEXC contract lookup failed'));
      }
      if (phase === 'missing_field') {
        return Promise.resolve(new Response(JSON.stringify({ success: true, data: {} }), { status: 200 }));
      }
      return Promise.resolve(
        new Response(JSON.stringify({ success: true, data: { contractSize: 0.0001 } }), { status: 200 }),
      );
    }
    // Catalogue fallback (`listing()`).
    return Promise.resolve(new Response(JSON.stringify({ products: [] }), { status: 200 }));
  }) as typeof fetch;

  try {
    clearAll();
    clearContractSizes();

    const flow = holdFlow('mexc-perp:BTC_USDT');
    await flush(20);

    // Attempt 1 failed (direct + relay = 2 calls): no sockets opened, no sizes emitted, state shows retrying.
    assert.ok(contractLookups >= 1, 'initial MEXC contract-size lookup attempted');
    assert.equal(FakeWs.opened.length, 0, 'no market stream opened while contract size is unknown');
    assert.equal(flow.prints.count, 0, 'no tape sizes emitted');
    assert.equal(flow.book.synced, false, 'DOM book stays unsynced/unavailable');
    assert.equal(flow.book.bids.size, 0);
    assert.deepEqual(flow.state, { prints: 'retrying', book: 'retrying' });

    // Retry #1 after 1 s backoff returns payload missing `contractSize` -> still unavailable, retries at +3 s!
    const afterFirst = contractLookups;
    phase = 'missing_field';
    t.mock.timers.tick(1_000);
    await flush(20);
    assert.ok(contractLookups > afterFirst, 'retried after 1 s backoff');
    assert.equal(FakeWs.opened.length, 0, 'missing contractSize field never defaults to 1');
    assert.equal(flow.prints.count, 0);
    assert.deepEqual(flow.state, { prints: 'retrying', book: 'retrying' });

    // Before 3 s 2nd backoff elapses (at +2 s), not retried yet.
    const afterSecond = contractLookups;
    t.mock.timers.tick(2_000);
    await flush(12);
    assert.equal(contractLookups, afterSecond, 'waits out 3 s backoff step');

    // Retry #2 at +3 s total delivers `contractSize: 0.0001`!
    phase = 'ready';
    t.mock.timers.tick(1_000);
    await flush(20);
    t.mock.timers.tick(10);
    await flush(12);

    assert.equal(FakeWs.opened.length, 1, 'MEXC WebSocket opened once contract size 0.0001 arrived');
    const ws = FakeWs.opened[0]!;

    // Push 5,000 contracts on tape and 5,000 contracts on DOM bid/ask.
    ws.onmessage?.({
      data: JSON.stringify({
        channel: 'push.deal',
        symbol: 'BTC_USDT',
        data: [{ t: 1_700_000_000_000, p: 46_000, v: 5_000, T: 1 }],
      }),
    });
    ws.onmessage?.({
      data: JSON.stringify({
        channel: 'push.depth.full',
        symbol: 'BTC_USDT',
        data: { bids: [[45_999, 5_000]], asks: [[46_001, 5_000]] },
      }),
    });
    await flush(12);

    assert.equal(flow.prints.count, 1);
    assert.ok(Math.abs(flow.prints.qty[0]! - 0.5) < 1e-12, `expected 0.5 BTC, got ${flow.prints.qty[0]}`);
    assert.equal(flow.book.synced, true);
    assert.ok(Math.abs((flow.book.bids.get(45_999) ?? 0) - 0.5) < 1e-12, 'DOM bid 5,000 contracts = 0.5 BTC');
    assert.ok(Math.abs((flow.book.asks.get(46_001) ?? 0) - 0.5) < 1e-12, 'DOM ask 5,000 contracts = 0.5 BTC');

    releaseFlow(flow);
    t.mock.timers.tick(320_000);
    await flush(12);
    // The shared socket lingers after its last listener: let it close while these mocked timers live,
    // or the next test inherits it and no new socket is ever opened.
    t.mock.timers.tick(20_000);
  } finally {
    clearContractSizes();
    clearAll();
    globalThis.WebSocket = realWs;
    globalThis.fetch = realFetch;
  }
});

test('U84: tradeCandles (kit-trades) and listenPrints emit nothing while MEXC contract lookup fails, retry with backoff, then scale 5,000 contracts = 0.5 BTC', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 9_000_000 });
  const realFetch = globalThis.fetch;
  const realWs = globalThis.WebSocket;
  FakeWs.opened = [];
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  // Part A: tradeCandles (`kit-trades.ts`) with MEXC contractSize.read
  let candleLookupReady = false;
  let candleLookups = 0;
  const proto = tradeCandles(
    mexcSocket(),
    async () => [],
    async (symbol) => {
      candleLookups += 1;
      if (!candleLookupReady) return mexcContractSize.read({ data: {} }, symbol);
      return mexcContractSize.read({ data: { contractSize: 0.0001 } }, symbol);
    },
  );

  const candleTrades: StreamMsg[] = [];
  proto.frames('subscribe', ['BTC_USDT|1m']);
  await flush();
  assert.equal(candleLookups, 1);

  const dealFrame = {
    channel: 'push.deal',
    symbol: 'BTC_USDT',
    data: [{ t: 1_700_000_005_000, p: 46_000, v: 5_000, T: 1 }],
  };
  proto.read(dealFrame, (_topic, msg) => candleTrades.push(msg));
  assert.equal(candleTrades.length, 0, 'tradeCandles emits zero trades while contract size is missing');

  // After 1 s backoff, tradeCandles retries `coins()` and receives 0.0001.
  candleLookupReady = true;
  t.mock.timers.tick(1_000);
  await flush();
  assert.equal(candleLookups, 2, 'tradeCandles retried contract lookup after backoff');

  proto.read(dealFrame, (_topic, msg) => candleTrades.push(msg));
  assert.equal(candleTrades.length, 1);
  assert.equal(candleTrades[0]?.kind, 'trade');
  if (candleTrades[0]?.kind === 'trade') {
    assert.ok(Math.abs(candleTrades[0].qty - 0.5) < 1e-12, 'tradeCandles scaled 5,000 contracts = 0.5 BTC');
  }
  proto.frames('unsubscribe', ['BTC_USDT|1m']);

  // Part B: listenPrints (`orderflow.ts`)
  let printReady = false;
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    if (u.includes('contract.mexc.com/api/v1/contract/detail') || u.includes('contract%2Fdetail')) {
      if (!printReady) return Promise.reject(new TypeError('down'));
      return Promise.resolve(new Response(JSON.stringify({ data: { contractSize: 0.0001 } }), { status: 200 }));
    }
    return Promise.resolve(new Response(JSON.stringify({ products: [] }), { status: 200 }));
  }) as typeof fetch;

  try {
    clearAll();
    clearContractSizes();
    const seenPrints: number[] = [];
    const states: string[] = [];
    const stop = listenPrints('mexc-perp:BTC_USDT', {
      print: (_t, _p, qty) => seenPrints.push(qty),
      state: (s) => states.push(s),
    });
    await flush(20);
    assert.deepEqual(states, ['retrying']);
    assert.equal(seenPrints.length, 0);

    printReady = true;
    t.mock.timers.tick(1_000);
    await flush(20);
    t.mock.timers.tick(10);
    await flush(12);

    assert.ok(FakeWs.opened.length > 0, `expected FakeWs to open, states=${JSON.stringify(states)}`);
    const ws = FakeWs.opened.at(-1)!;
    ws.onmessage?.({ data: JSON.stringify(dealFrame) });
    assert.equal(seenPrints.length, 1);
    assert.ok(Math.abs(seenPrints[0]! - 0.5) < 1e-12, 'listenPrints scaled 5,000 contracts = 0.5 BTC');
    stop();
    t.mock.timers.tick(15_000);
  } finally {
    clearContractSizes();
    clearAll();
    globalThis.WebSocket = realWs;
    globalThis.fetch = realFetch;
  }
});
