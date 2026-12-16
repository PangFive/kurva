/**
 * U75 WebSocket direct-first behaviour tests (Node `node:test`):
 * - Req (a) & Finding 2: stored hint tries direct first, races server relay at 1.5 s
 *   (including on quiet DOM/tape and trade-built chart connections without discarding
 *   in `onopen` or leaving `racing` stuck), keeps direct if it answers.
 * - Req (b) & Finding 5 & Finding 6: while on server, re-probes direct with a REAL
 *   WebSocket (open + first real data frame) at 15 s, 30 s, 60 s, then every 120 s;
 *   switches back immediately; ack promotion allowed ONLY for liquidation-only sockets;
 *   rotates through all non-relay direct URLs on each probe.
 * - Req (c): working direct WebSocket is never replaced by a faster server relay.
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
            // continue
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

const { Connection, StreamHub, fasterRoute, isBlocked: isWsUrlBlocked, isHinted: isWsUrlHinted } = await import('./streams.ts');
const { OrderFlowHub, loadMoreSockets } = await import('./orderflow-streams.ts');
const { block, clearAll, isBlocked, restore, restKey, wsKey } = await import('./reach.ts');
const { clearHostBlock, clearLayerBlocks, installNetProxy } = await import('../lib/net-proxy.ts');
const { woofiSocket } = await import('../venues/woofi/socket.ts');
const { tradeCandles } = await import('../venues/kit-trades.ts');
import type { Protocol, SocketState, StreamLatency, StreamMsg } from './streams.ts';

const DIRECT_1 = 'wss://stream1.binance.com:9443/ws';
const DIRECT_2 = 'wss://data-stream.binance.vision/ws';
const RELAY_URL = 'ws://localhost:5173/api/relay/ws?venue=binance-spot';
const TOPIC = 'btcusdt@kline_1m';

const klineFrame = (openTime: number) =>
  JSON.stringify({
    e: 'kline',
    s: 'BTCUSDT',
    k: { t: openTime, i: '1m', o: '100', h: '101', l: '99', c: '100.5', v: '10', L: openTime, x: false },
  });

function testProto(urls: readonly string[] = [DIRECT_1, RELAY_URL], quiet = false): Protocol {
  return {
    urls,
    quiet,
    topic: (spec) => (spec.kind === 'kline' ? `${spec.symbol.toLowerCase()}@kline_${spec.interval}` : `${spec.symbol.toLowerCase()}@forceOrder`),
    frames: (op, topics) => [{ method: op.toUpperCase(), params: topics, id: 1 }],
    read(m, emit) {
      if (m.e === 'kline' && m.k && typeof m.k === 'object') {
        const k = m.k as Record<string, unknown>;
        emit(`${String(m.s).toLowerCase()}@kline_${k.i}`, {
          kind: 'kline',
          openTime: Number(k.t),
          open: Number(k.o),
          high: Number(k.h),
          low: Number(k.l),
          close: Number(k.c),
          volume: Number(k.v),
          lastTradeId: Number(k.L ?? 0),
          closed: k.x === true,
        });
      } else if (m.e === 'forceOrder') {
        emit('btcusdt@forceOrder', { kind: 'liquidation', time: 1, price: 100, qty: 1, long: true });
      }
    },
  };
}

class FakeWs {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 3;
  static opened: FakeWs[] = [];
  static openDelay: (url: string) => number = () => 10;

  readyState = 0;
  readonly sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(readonly url: string) {
    FakeWs.opened.push(this);
    const delay = FakeWs.openDelay(url);
    if (delay < Infinity) {
      this.timer = setTimeout(() => {
        if (this.readyState !== 0) return;
        this.readyState = 1;
        this.onopen?.();
      }, delay);
    }
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    clearTimeout(this.timer);
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

const flush = async (n = 6) => {
  for (let i = 0; i < n; i++) await Promise.resolve();
};

test('Finding 2 & Req (a): stored hint on a quiet connection races relay at 1.5 s without discarding on open, and direct or data frame wins cleanly', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_000_000 });
  const realWs = globalThis.WebSocket;
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  try {
    // Part 1: Direct hangs on a quiet protocol (e.g. trade-built chart / DOM); relay rescue opens at 1.5 s,
    // is NOT discarded in onopen, ignores ack alone, and promotes on first real data frame.
    clearAll();
    FakeWs.opened = [];
    FakeWs.openDelay = (url) => (url === RELAY_URL ? 20 : Infinity);
    restore([[wsKey('stream1.binance.com:9443'), Date.now()]]);
    assert.equal(isWsUrlBlocked(DIRECT_1), false);
    assert.equal(isWsUrlHinted(DIRECT_1), true);

    const states1: Array<{ state: SocketState; relayed: boolean }> = [];
    const msgs1: StreamMsg[] = [];
    const conn1 = new Connection(testProto([DIRECT_1, RELAY_URL], true));
    const stop1 = conn1.add(
      TOPIC,
      {
        message: (m) => msgs1.push(m),
        state: (state, relayed) => states1.push({ state, relayed }),
      },
      true,
    );

    t.mock.timers.tick(1_400);
    await flush();
    assert.deepEqual(FakeWs.opened.map((w) => w.url), [DIRECT_1], 'direct tried alone for first 1.5 s');

    // At 1.5 s, rescue relay opens and subscribes (NOT discarded by targetIsServer && allQuiet()).
    t.mock.timers.tick(150);
    await flush();
    t.mock.timers.tick(50);
    await flush();
    assert.deepEqual(FakeWs.opened.map((w) => w.url), [DIRECT_1, RELAY_URL]);
    const directHanging = FakeWs.opened[0]!;
    const rescueRelay = FakeWs.opened[1]!;
    assert.equal(rescueRelay.readyState, 1, 'rescue relay stays open on quiet connection');
    assert.equal(rescueRelay.sent.length, 1, 'rescue relay sent subscribe frame');

    // Subscribe ack alone on rescue relay does not promote non-liquidation quiet socket.
    rescueRelay.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assert.notEqual(states1.at(-1)?.state, 'live');

    // Real data frame on rescue relay promotes to server and closes hanging direct socket.
    rescueRelay.onmessage?.({ data: klineFrame(500) });
    assert.deepEqual(states1.at(-1), { state: 'live', relayed: true });
    assert.equal(directHanging.readyState, 3, 'hanging direct socket closed when rescue promoted');
    assert.equal(msgs1.length, 1);
    stop1();
    t.mock.timers.tick(15_000);

    // Part 2: Direct answers during the race (at 1.8 s) -> direct wins, rescue relay is closed, hint is cleared.
    clearAll();
    FakeWs.opened = [];
    FakeWs.openDelay = () => 20;
    restore([['stream1.binance.com:9443', Date.now()]]);

    const states2: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn2 = new Connection(testProto([DIRECT_1, RELAY_URL], false));
    const stop2 = conn2.add(TOPIC, {
      message: () => {},
      state: (state, relayed) => states2.push({ state, relayed }),
    });

    t.mock.timers.tick(1_550);
    await flush();
    t.mock.timers.tick(50);
    await flush();
    assert.equal(FakeWs.opened.length, 2, 'relay race started at 1.5 s');
    const direct2 = FakeWs.opened[0]!;
    const relay2 = FakeWs.opened[1]!;

    // Direct delivers real data at 1.8 s before relay does -> direct wins and clears hint.
    t.mock.timers.tick(200);
    direct2.onmessage?.({ data: klineFrame(600) });
    assert.deepEqual(states2.at(-1), { state: 'live', relayed: false });
    assert.equal(relay2.readyState, 3, 'losing relay race socket discarded');
    assert.equal(isWsUrlHinted(DIRECT_1), false, 'hint cleared on direct success');
    stop2();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    clearHostBlock('stream1.binance.com:9443');
    globalThis.WebSocket = realWs;
  }
});

test('Req (b) & Finding 5: server re-probes direct at 15/30/60/120 s; quiet DOM/tape rejects ack-only promotion while liquidation-only allows it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 2_000_000 });
  const realWs = globalThis.WebSocket;
  const realLoc = (globalThis as { location?: unknown }).location;
  (globalThis as { location?: unknown }).location = { origin: 'http://localhost:5173' };
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  try {
    // Part A: Quiet OrderFlowHub socket (DOM/tape) on server re-probes at 15, 30, 60, 120 s
    // and DOES NOT promote on a subscribe ack — only on real trade/book data!
    clearAll();
    FakeWs.opened = [];
    FakeWs.openDelay = () => 10;
    block(wsKey('fstream.binance.com'));

    const flowHub = new OrderFlowHub();
    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const prints: StreamMsg[] = [];
    const offFlow = flowHub.subscribe('binance-perp', 'prints', 'BTCUSDT', {
      message: (m) => prints.push(m),
      state: (state, relayed) => states.push({ state, relayed }),
    });

    t.mock.timers.tick(20);
    await flush();
    const relayWs = FakeWs.opened[0]!;
    assert.ok(relayWs.url.includes('/api/relay/ws?venue=binance-perp'));
    relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assert.deepEqual(states.at(-1), { state: 'live', relayed: true });

    const t0 = Date.now();
    const probeTimes: number[] = [];
    let seenDirect = 0;

    // Step through 4 probes (15 s, +10 s error + 30 s = 55 s, +10 s + 60 s = 125 s, +10 s + 120 s = 255 s).
    // Feed each of the first 3 direct trials ONLY a subscribe ack -> MUST NOT promote, and stays open until it errors!
    for (let elapsed = 0; elapsed < 270_000 && probeTimes.length < 4; elapsed += 250) {
      t.mock.timers.tick(250);
      if (elapsed % 10_000 === 0) relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 0 }) });
      const directs = FakeWs.opened.filter((w) => !w.url.includes('/api/relay/ws'));
      if (directs.length > seenDirect) {
        seenDirect = directs.length;
        probeTimes.push(Date.now() - t0);
        t.mock.timers.tick(15);
        const cand = directs.at(-1)!;
        if (probeTimes.length < 4) {
          // Send only subscribe ack: quiet tape socket MUST NOT switch back on ack!
          cand.onmessage?.({ data: JSON.stringify({ result: null, id: 2 }) });
          assert.equal(relayWs.readyState, 1, `probe ${probeTimes.length}: ack alone must not promote quiet tape socket`);
          assert.equal(states.at(-1)?.relayed, true);
          // Stays open across 10 s unless it errors; simulate error at +10 s to test 15/30/60/120 s retry steps.
          setTimeout(() => {
            cand.onerror?.();
            cand.close();
          }, 10_000 - 15);
        }
      }
    }

    assert.equal(probeTimes.length, 4);
    const expected = [15_000, 55_015, 125_030, 255_045];
    for (let i = 0; i < 4; i++) {
      assert.ok(Math.abs(probeTimes[i]! - expected[i]!) <= 600, `probe ${i + 1} at ${probeTimes[i]} ms (expected ~${expected[i]} ms)`);
    }

    // On probe 4, deliver a real aggTrade frame -> switches back to direct immediately!
    const fourthTrial = FakeWs.opened.filter((w) => !w.url.includes('/api/relay/ws')).at(-1)!;
    fourthTrial.onmessage?.({
      data: JSON.stringify({ e: 'aggTrade', s: 'BTCUSDT', T: 9_999, p: '50000', q: '0.5', m: false }),
    });
    assert.equal(relayWs.readyState, 3, 'relay closed once direct delivered real trade');
    assert.deepEqual(states.at(-1), { state: 'live', relayed: false });
    assert.equal(prints.length, 1);
    offFlow();
    t.mock.timers.tick(15_000);

    // Part B: Liquidation-only socket on StreamHub DOES promote on a non-error subscribe ack.
    clearAll();
    FakeWs.opened = [];
    block(wsKey('fstream.binance.com'));
    const streamHub = new StreamHub();
    const liqStates: Array<{ state: SocketState; relayed: boolean }> = [];
    const offLiq = streamHub.subscribe(
      'binance-perp',
      { kind: 'liquidations', symbol: 'BTCUSDT' },
      {
        message: () => {},
        state: (state, relayed) => liqStates.push({ state, relayed }),
      },
    );
    t.mock.timers.tick(20);
    await flush();
    const liqRelay = FakeWs.opened[0]!;
    liqRelay.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assert.deepEqual(liqStates.at(-1), { state: 'live', relayed: true });

    t.mock.timers.tick(15_020);
    await flush();
    const liqDirect = FakeWs.opened[1]!;
    assert.ok(liqDirect && !liqDirect.url.includes('/api/relay/ws'));
    liqDirect.onmessage?.({ data: JSON.stringify({ result: null, id: 2 }) });
    assert.equal(liqRelay.readyState, 3, 'liquidation-only socket promotes on non-error subscribe ack');
    assert.deepEqual(liqStates.at(-1), { state: 'live', relayed: false });
    offLiq();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    clearHostBlock('fstream.binance.com');
    (globalThis as { location?: unknown }).location = realLoc;
    globalThis.WebSocket = realWs;
  }
});

test('Finding 6: direct re-probes rotate through all non-relay URLs so a working secondary mirror switches back to direct', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 3_000_000 });
  const realWs = globalThis.WebSocket;
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  try {
    clearAll();
    FakeWs.opened = [];
    // DIRECT_1 (stream1.binance.com:9443) hangs forever; DIRECT_2 (data-stream.binance.vision) opens in 15 ms.
    FakeWs.openDelay = (url) => (url === DIRECT_1 ? Infinity : 15);
    block(wsKey('stream1.binance.com:9443'));
    block(wsKey('data-stream.binance.vision'));

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const seen: StreamMsg[] = [];
    const conn = new Connection(testProto([DIRECT_1, DIRECT_2, RELAY_URL], false));
    const stop = conn.add(TOPIC, {
      message: (m) => seen.push(m),
      state: (state, relayed) => states.push({ state, relayed }),
    });

    t.mock.timers.tick(25);
    await flush();
    const relayWs = FakeWs.opened[0]!;
    assert.equal(relayWs.url, RELAY_URL);
    relayWs.onmessage?.({ data: klineFrame(1) });
    assert.deepEqual(states.at(-1), { state: 'live', relayed: true });

    // Probe 1 at 15 s tries DIRECT_1 -> hangs and times out after 10 s.
    t.mock.timers.tick(15_000);
    await flush();
    assert.equal(FakeWs.opened[1]?.url, DIRECT_1, '1st probe tries 1st direct URL');
    relayWs.onmessage?.({ data: klineFrame(2) });
    t.mock.timers.tick(10_000);
    await flush();
    assert.equal(FakeWs.opened[1]?.readyState, 3, '1st probe timed out cleanly');

    // Probe 2 at +30 s rotates to DIRECT_2 (data-stream.binance.vision) -> opens and delivers data -> promotes!
    for (let i = 0; i < 3; i++) {
      t.mock.timers.tick(10_000);
      relayWs.onmessage?.({ data: klineFrame(3 + i) });
    }
    await flush();
    const secondProbe = FakeWs.opened[2]!;
    assert.equal(secondProbe?.url, DIRECT_2, '2nd probe rotates to 2nd non-relay URL');
    t.mock.timers.tick(20);
    secondProbe.onmessage?.({ data: klineFrame(99) });

    assert.equal(relayWs.readyState, 3, 'relay closed once secondary direct mirror delivered data');
    assert.equal(secondProbe.readyState, 1);
    assert.deepEqual(states.at(-1), { state: 'live', relayed: false });
    stop();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    clearHostBlock('stream1.binance.com:9443');
    clearHostBlock('data-stream.binance.vision');
    globalThis.WebSocket = realWs;
  }
});

test('Req (c): a working direct WebSocket route is never replaced by a faster server relay', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 4_000_000 });
  const realWs = globalThis.WebSocket;
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  try {
    assert.equal(fasterRoute('direct', 450, 50), 'direct');
    assert.equal(fasterRoute('server', 450, 50), 'direct');

    clearAll();
    FakeWs.opened = [];
    FakeWs.openDelay = (url) => (url === RELAY_URL ? 5 : 60);

    const states: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const conn = new Connection(testProto([DIRECT_1, RELAY_URL], false));
    const stop = conn.add(TOPIC, {
      message: () => {},
      state: (state, relayed, latency) => states.push({ state, relayed, latency }),
    });

    // Direct opens at 60 ms and delivers first data at 400 ms.
    t.mock.timers.tick(60);
    const directWs = FakeWs.opened[0]!;
    assert.equal(directWs.url, DIRECT_1);
    t.mock.timers.tick(340);
    directWs.onmessage?.({ data: klineFrame(1) });
    assert.equal(states.at(-1)?.latency?.direct, 400);
    assert.equal(states.at(-1)?.relayed, false);

    // Run for 12 minutes; when the 5-min server latency probe opens, answer in 50 ms (8x faster than direct).
    let fid = 2;
    for (let elapsed = 0; elapsed < 720_000; elapsed += 5_000) {
      t.mock.timers.tick(5_000);
      directWs.onmessage?.({ data: klineFrame(fid++) });
      for (const ws of FakeWs.opened) {
        if (ws.url === RELAY_URL && ws.readyState === 1) {
          ws.onmessage?.({ data: klineFrame(fid++) });
        }
      }
    }

    const relayTrials = FakeWs.opened.filter((w) => w.url === RELAY_URL);
    assert.ok(relayTrials.length >= 1, 'server latency trial ran');
    assert.ok(relayTrials.every((w) => w.readyState === 3), 'server trial closed after reading latency');
    assert.equal(directWs.readyState, 1, 'working direct socket stayed open');
    assert.ok(!states.some((s) => s.relayed), 'connection never switched to server');
    assert.ok(states.at(-1)?.latency?.server !== undefined, 'server latency still recorded for display');
    stop();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    globalThis.WebSocket = realWs;
  }
});

test('U82.1: quiet non-liquidation direct trial stays open past SWITCH_TIMEOUT_MS (e.g. ~3 min illiquid market) with at most one open trial, and promotes at once on first data frame', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 5_000_000 });
  const realWs = globalThis.WebSocket;
  globalThis.WebSocket = FakeWs as unknown as typeof WebSocket;

  try {
    clearAll();
    FakeWs.opened = [];
    FakeWs.openDelay = () => 10;
    block(wsKey('stream1.binance.com:9443'));

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const seen: StreamMsg[] = [];
    const proto: Protocol = {
      ...testProto([DIRECT_1, RELAY_URL], true),
      heartbeat: { method: 'ping' },
    };
    const conn = new Connection(proto);
    const stop = conn.add(
      TOPIC,
      {
        message: (m) => seen.push(m),
        state: (state, relayed) => states.push({ state, relayed }),
      },
      true,
      false,
    );

    t.mock.timers.tick(20);
    await flush();
    const relayWs = FakeWs.opened[0]!;
    assert.equal(relayWs.url, RELAY_URL);
    relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assert.deepEqual(states.at(-1), { state: 'live', relayed: true });

    // At 15 s, the single direct trial opens and receives a subscribe ack (no trade yet).
    t.mock.timers.tick(15_000);
    await flush();
    t.mock.timers.tick(20);
    await flush();
    const directsAfter15s = FakeWs.opened.filter((w) => w.url === DIRECT_1);
    assert.equal(directsAfter15s.length, 1, 'one direct trial opened at 15 s');
    const trial = directsAfter15s[0]!;
    assert.equal(trial.readyState, 1);

    trial.onmessage?.({ data: JSON.stringify({ result: null, id: 2 }) });
    assert.equal(relayWs.readyState, 1, 'subscribe ack keeps quiet stream on relay');
    assert.equal(states.at(-1)?.relayed, true);

    // Wait 3 minutes (180 s, well past SWITCH_TIMEOUT_MS = 10 s and DIRECT_RETRY_MS = 120 s) with zero trades:
    // the direct trial MUST stay open, receive heartbeats, and no second trial may open.
    for (let elapsed = 0; elapsed < 180_000; elapsed += 10_000) {
      t.mock.timers.tick(10_000);
      relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 0 }) });
    }
    await flush();

    assert.equal(trial.readyState, 1, 'quiet direct trial kept open across 3 minutes of silence');
    assert.equal(
      FakeWs.opened.filter((w) => w.url === DIRECT_1).length,
      1,
      'at most one open direct trial per connection',
    );
    assert.ok(trial.sent.some((s) => s.includes('"ping"')), 'open quiet trial kept alive with protocol heartbeats');
    assert.equal(relayWs.readyState, 1, 'main relay socket stays open until direct delivers real data');

    // Market finally trades at ~3 min 15 s -> promotes make-before-break at once!
    trial.onmessage?.({ data: klineFrame(195_000) });
    assert.equal(relayWs.readyState, 3, 'relay closed immediately upon first direct data frame');
    assert.equal(trial.readyState, 1, 'direct trial promoted as main socket');
    assert.deepEqual(states.at(-1), { state: 'live', relayed: false });
    assert.equal(seen.length, 1);

    stop();
    t.mock.timers.tick(15_000);
  } finally {
    clearAll();
    clearHostBlock('stream1.binance.com:9443');
    globalThis.WebSocket = realWs;
  }
});

test('U82.3: WOOFi direct trial uses raw unwrapped fetch (never promotes /proxy/http or resets probeFails while Orderly REST is blocked), then promotes once direct answers', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 6_000_000 });
  await loadMoreSockets();
  const realFetch = globalThis.fetch;
  const origin = 'http://localhost:5173';

  let directReachable = false;
  let tradeSeq = 1;
  let directCalls = 0;
  let proxyCalls = 0;

  const mkResponse = (rows: Array<Record<string, unknown>>, url: string): Response => {
    const res = new Response(JSON.stringify({ success: true, data: { rows } }), { status: 200 });
    Object.defineProperty(res, 'url', { value: url, configurable: true });
    return res;
  };

  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    if (u.includes('/proxy/http')) {
      proxyCalls += 1;
      const row = { id: `p${tradeSeq}`, side: 'BUY', executed_price: 42_000, executed_quantity: 0.25, executed_timestamp: 1_000 + tradeSeq };
      tradeSeq += 1;
      return Promise.resolve(mkResponse([row], u));
    }
    directCalls += 1;
    if (!directReachable) {
      return Promise.reject(new TypeError('Orderly direct blocked'));
    }
    const row = { id: `d${tradeSeq}`, side: 'BUY', executed_price: 42_100, executed_quantity: 0.5, executed_timestamp: 5_000 + tradeSeq };
    tradeSeq += 1;
    return Promise.resolve(mkResponse([row], u));
  }) as typeof fetch;

  const uninstall = installNetProxy(origin);
  assert.ok(uninstall);

  try {
    clearAll();
    // Block api.orderly.org REST so wrapped fetch routes the main WOOFi poller through /proxy/http.
    block(restKey('api.orderly.org'));
    assert.equal(isBlocked(restKey('api.orderly.org')), true);

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const msgs: StreamMsg[] = [];
    const conn = new Connection(tradeCandles(woofiSocket(), async () => []));
    const stop = conn.add(
      'PERP_BTC_USDC|1m',
      {
        message: (m) => msgs.push(m),
        state: (state, relayed) => states.push({ state, relayed }),
      },
      true,
      false,
    );

    // Main poller opens and runs 1st poll via /proxy/http -> live & relayed=true.
    t.mock.timers.tick(10);
    await flush();
    assert.deepEqual(states.at(-1), { state: 'live', relayed: true });
    assert.equal(directCalls, 0, 'blocked main poller went via /proxy/http');
    assert.ok(proxyCalls >= 1);

    // Advance to 1st direct trial at 15 s while directReachable is STILL false:
    // direct trial MUST call raw fetch (incrementing directCalls, NOT proxyCalls), fail after 3 polls (4 s),
    // NEVER promote a proxied poller, and back off to 30 s (probeFails = 1, NOT reset to 0!).
    for (let step = 0; step < 15_000; step += 1_000) {
      t.mock.timers.tick(1_000);
      await flush();
    }
    t.mock.timers.tick(10);
    await flush();
    assert.equal(directCalls, 1, '1st direct trial at 15 s bypassed net-proxy and called raw fetch');

    // Let the trial fail 2 more times (at +2 s and +4 s) so MAX_FAILS=3 closes the trial at ~19 s.
    for (let step = 0; step < 4_500; step += 500) {
      t.mock.timers.tick(500);
      await flush();
    }
    assert.equal(directCalls, 3, 'failed direct trial polled raw fetch 3 times and closed');
    assert.equal(states.at(-1)?.relayed, true, 'stream stayed relayed when direct trial failed');

    // Verify probeFails did NOT reset to 0: after 16 s (< 30 s 2nd retry step), NO 2nd direct trial has run yet!
    for (let step = 0; step < 16_000; step += 1_000) {
      t.mock.timers.tick(1_000);
      await flush();
    }
    assert.equal(directCalls, 3, 'probeFails incremented to 30 s step instead of resetting to 15 s');

    // Now Orderly direct comes back online before the 30 s retry fires!
    directReachable = true;
    for (let step = 0; step < 15_000; step += 1_000) {
      t.mock.timers.tick(1_000);
      await flush();
    }
    // 2nd direct trial opened at +30 s (1st poll sets baseline) + 2 s (2nd poll emits real direct trade) -> promotes!
    for (let step = 0; step < 2_500; step += 500) {
      t.mock.timers.tick(500);
      await flush();
    }

    assert.ok(directCalls >= 5, '2nd direct trial polled raw fetch directly');
    assert.deepEqual(states.at(-1), { state: 'live', relayed: false }, 'promoted to direct once raw fetch delivered trade');
    assert.equal(isBlocked(restKey('api.orderly.org')), false, 'direct HTTP promotion cleared Orderly REST block');
    assert.ok(msgs.length >= 1);

    stop();
    t.mock.timers.tick(15_000);
  } finally {
    uninstall();
    clearLayerBlocks();
    clearAll();
    globalThis.fetch = realFetch;
  }
});
