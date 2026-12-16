/// <reference lib="deno.ns" />
/**
 * The exchange payloads, as they actually arrive, read through the real hub.
 * The socket is faked so the test needs neither network nor a busy market: a
 * quiet hour on Binance is no reason for a parser to go unchecked.
 *
 * Run with `deno task test`; tsc skips this file (see tsconfig exclude).
 */
import { assert, assertEquals } from 'jsr:@std/assert@1';
import { FakeTime } from 'jsr:@std/testing@1/time';
import { Connection, fasterRoute, isBlocked, isHinted, isRelayed, nextUrl, StreamHub, type Protocol, type SocketState, type StreamLatency, type StreamMsg, type StreamSpec } from './streams.ts';
import { block, reached, restore, wake } from './reach.ts';
import { clearHostBlock } from '../lib/net-proxy.ts';
import type { Venue } from '../lib/markets.ts';

class FakeSocket {
  static opened: FakeSocket[] = [];
  readyState = 1;
  readonly sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    FakeSocket.opened.push(this);
    queueMicrotask(() => this.onopen?.());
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

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/** Subscribes through a real hub on a fake socket, and reports what it saw. */
async function listen(venue: Venue, spec: StreamSpec) {
  FakeSocket.opened = [];
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
  const seen: StreamMsg[] = [];
  const stop = new StreamHub().subscribe(venue, spec, { message: (m) => seen.push(m), state: () => {} });
  await tick();
  const socket = FakeSocket.opened.at(-1);
  assert(socket, 'the hub opened no socket');
  return {
    url: socket.url,
    frames: socket.sent.join(' '),
    seen,
    deliver: (payload: unknown) => socket.onmessage?.({ data: JSON.stringify(payload) }),
    stop,
  };
}

/** The hub keeps heartbeat and linger timers of its own; they outlive the test. */
const test = (name: string, fn: () => Promise<void>) => Deno.test({ name, fn, sanitizeOps: false, sanitizeResources: false });

// Captured from fstream.binance.com, 2026-09-16.
const FORCE_ORDER = {
  e: 'forceOrder',
  E: 1789531696996,
  o: { s: 'ONUSDT', S: 'BUY', o: 'LIMIT', f: 'IOC', q: '706', p: '0.1781000', ap: '0.1753635', X: 'FILLED', l: '193', z: '706', T: 1789531695983, ps: 'ONUSDT' },
};

test('a Binance forced BUY is a short being liquidated', async () => {
  const s = await listen('binance-perp', { kind: 'liquidations', symbol: 'ONUSDT' });
  assert(s.url.startsWith('wss://fstream.binance.com/'), s.url);
  assert(s.frames.includes('onusdt@forceOrder'), s.frames);

  // 0.1753635 is where it filled; 0.1781 is only the limit it was pushed through.
  s.deliver(FORCE_ORDER);
  assertEquals(s.seen, [{ kind: 'liquidation', time: 1789531695983, price: 0.1753635, qty: 706, long: false }]);

  // An order that has not filled yet has no average price to report.
  s.deliver({ ...FORCE_ORDER, o: { ...FORCE_ORDER.o, ap: '0', X: 'NEW' } });
  assertEquals((s.seen[1] as { price: number }).price, 0.1781, 'the limit price stands in until it fills');

  s.deliver({ ...FORCE_ORDER, o: { ...FORCE_ORDER.o, S: 'SELL' } });
  assertEquals((s.seen[2] as { long: boolean }).long, true, 'a forced SELL closes a long');
  s.stop();
});

test('a Bybit allLiquidation batch reports the position side', async () => {
  const s = await listen('bybit-perp', { kind: 'liquidations', symbol: 'BTCUSDT' });
  assert(s.frames.includes('allLiquidation.BTCUSDT'), s.frames);

  s.deliver({
    topic: 'allLiquidation.BTCUSDT',
    type: 'snapshot',
    ts: 1789531696000,
    data: [
      { T: 1789531695000, s: 'BTCUSDT', S: 'Buy', v: '0.4', p: '75900.5' },
      { T: 1789531695500, s: 'BTCUSDT', S: 'Sell', v: '0.1', p: '75880' },
    ],
  });
  assertEquals(s.seen, [
    { kind: 'liquidation', time: 1789531695000, price: 75900.5, qty: 0.4, long: true },
    { kind: 'liquidation', time: 1789531695500, price: 75880, qty: 0.1, long: false },
  ]);
  s.stop();
});

test('a liquidation topic is not confused with the candle stream', async () => {
  const s = await listen('binance-perp', { kind: 'kline', symbol: 'BTCUSDT', interval: '15m' });
  s.deliver(FORCE_ORDER);
  assertEquals(s.seen, [], 'nobody subscribed to ONUSDT liquidations');

  s.deliver({ e: 'kline', s: 'BTCUSDT', k: { t: 1789531680000, i: '15m', o: '75800', h: '75950', l: '75790', c: '75900', v: '12.5', V: '7.5', L: 42, x: false } });
  assertEquals(s.seen, [{ kind: 'kline', openTime: 1789531680000, open: 75800, high: 75950, low: 75790, close: 75900, volume: 12.5, buy: 7.5, lastTradeId: 42, closed: false }]);
  s.stop();
});

test('one unknown Bybit symbol does not take the rest of the frame with it', async () => {
  FakeSocket.opened = [];
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
  const seen: StreamMsg[] = [];
  const hub = new StreamHub();
  const listener = { message: (m: StreamMsg) => seen.push(m), state: () => {} };
  hub.subscribe('bybit-perp', { kind: 'liquidations', symbol: 'NOPEUSDT' }, listener);
  hub.subscribe('bybit-perp', { kind: 'liquidations', symbol: 'BTCUSDT' }, listener);
  await tick();
  const socket = FakeSocket.opened.at(-1);
  assert(socket, 'the hub opened no socket');
  assertEquals(socket.sent.length, 1, 'both topics travel in one frame');

  // Bybit's own words, verbatim: the frame is refused, one topic is named.
  socket.onmessage?.({
    data: JSON.stringify({
      success: false,
      ret_msg: 'error:handler not found,topic:allLiquidation.NOPEUSDT',
      conn_id: 'da7to24d40ndveq8rdsg-66uqh',
      req_id: 'allLiquidation.NOPEUSDT,allLiquidation.BTCUSDT',
      op: 'subscribe',
    }),
  });
  assertEquals(JSON.parse(socket.sent[1] ?? '{}').args, ['allLiquidation.BTCUSDT'], 'the good topic is re-sent alone');

  socket.onmessage?.({ data: JSON.stringify({ topic: 'allLiquidation.BTCUSDT', data: [{ T: 1789531695000, s: 'BTCUSDT', S: 'Buy', v: '0.4', p: '75900.5' }] }) });
  assertEquals(seen.length, 1, 'BTCUSDT still streams');

  // The refused topic is never sent again, alone or in a batch.
  socket.onmessage?.({ data: JSON.stringify({ success: false, ret_msg: 'error:handler not found,topic:allLiquidation.BTCUSDT', req_id: 'allLiquidation.BTCUSDT', op: 'subscribe' }) });
  assertEquals(socket.sent.length, 2, 'a frame of one is not retried');
});

test('a socket of liquidations only is live on the exchange\'s answer, not on a hit', async () => {
  const states: string[] = [];
  FakeSocket.opened = [];
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
  const stop = new StreamHub().subscribe('binance-perp', { kind: 'liquidations', symbol: 'BTCUSDT' }, { message: () => {}, state: (st) => states.push(st) });
  await tick();
  const socket = FakeSocket.opened.at(-1);
  assert(socket, 'the hub opened no socket');

  // BTCUSDT may go minutes without a liquidation; the subscribe answer is enough.
  socket.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
  assertEquals(states.at(-1), 'live', 'answered, so connected');
  stop();
});

test('a quiet market\'s candles are live on the exchange\'s answer', async () => {
  const states: string[] = [];
  FakeSocket.opened = [];
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
  // A stock token outside its hours pushes no candle at all.
  const stop = new StreamHub().subscribe('binance-perp', { kind: 'kline', symbol: 'BTCUSDT', interval: '4h', quiet: true }, { message: () => {}, state: (st) => states.push(st) });
  await tick();
  const socket = FakeSocket.opened.at(-1);
  assert(socket, 'the hub opened no socket');
  socket.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
  assertEquals(states.at(-1), 'live', 'answered, so connected, though nothing trades');
  stop();
});

test('a candle socket still needs data before it counts as live', async () => {
  const states: string[] = [];
  FakeSocket.opened = [];
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
  const stop = new StreamHub().subscribe('binance-perp', { kind: 'kline', symbol: 'BTCUSDT', interval: '1m' }, { message: () => {}, state: (st) => states.push(st) });
  await tick();
  const socket = FakeSocket.opened.at(-1);
  assert(socket, 'the hub opened no socket');

  // Some networks answer the handshake and the subscribe, then push nothing.
  socket.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
  assert(!states.includes('live'), 'an answer alone does not make candles live');
  socket.onmessage?.({ data: JSON.stringify({ e: 'kline', s: 'BTCUSDT', k: { t: 1, i: '1m', o: '1', h: '1', l: '1', c: '1', v: '1', L: 1, x: false } }) });
  assertEquals(states.at(-1), 'live', 'the first candle does');
  stop();
});

Deno.test('a blocked address is stepped over, so the relay is reached at once', () => {
  const urls = ['wss://exchange.example/ws', 'wss://exchange2.example/ws', 'wss://muara.example/api/relay/ws?venue=binance-perp'];
  const dead = (url: string) => url.includes('exchange');
  assertEquals(nextUrl(urls, 0, () => false), urls[0], 'nothing known dead: the exchange first, as always');
  assertEquals(nextUrl(urls, 0, dead), urls[2], 'both exchange addresses dead on this network: straight to the relay');
  assertEquals(nextUrl(urls, 1, dead), urls[2], 'and it stays there while they are');
  assertEquals(nextUrl(urls, 1, () => true), urls[1], 'everything dead: work through them all again rather than stop');
  assert(isRelayed(urls[2]!) && !isRelayed(urls[0]!), 'and the page can say which way it came');
});

test('a socket that has gone quiet is thrown away, whatever it claims', async () => {
  const time = new FakeTime();
  try {
    FakeSocket.opened = [];
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = FakeSocket;
    const states: string[] = [];
    const stop = new StreamHub().subscribe(
      'binance-perp',
      { kind: 'kline', symbol: 'BTCUSDT', interval: '1m' },
      { message: () => {}, state: (state) => states.push(state) },
    );
    await time.tickAsync(1);
    const first = FakeSocket.opened.at(-1)!;
    first.onmessage?.({ data: JSON.stringify({ e: 'kline', s: 'BTCUSDT', k: { t: 0, o: '1', h: '1', l: '1', c: '1', v: '1', L: 1, x: false } }) });
    assertEquals(states.at(-1), 'live', 'it carried a candle');

    // Half a minute of silence: on iOS that is a socket handed back dead after a lock.
    await time.tickAsync(36_000);
    assertEquals(first.readyState, 3, 'the quiet socket was closed');
    assertEquals(states.at(-1), 'retrying', 'and the chart says so rather than showing a frozen price as live');
    await time.tickAsync(2_000);
    assert(FakeSocket.opened.length > 1, 'and another was opened in its place');
    stop();
  } finally {
    time.restore();
  }
});

/** A socket the network swallows: never open, never refused. */
class HangingSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static opened: HangingSocket[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    HangingSocket.opened.push(this);
  }

  send(): void {}

  close(): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

test('an address that never opens is given up in seconds, and its host with it', async () => {
  const time = new FakeTime();
  const host = 'stream.bybit.com';
  try {
    HangingSocket.opened = [];
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = HangingSocket;
    const stop = new StreamHub().subscribe('bybit-perp', { kind: 'kline', symbol: 'BTCUSDT', interval: '1m' }, { message: () => {}, state: () => {} });
    await time.tickAsync(1);
    const first = HangingSocket.opened[0]!;

    await time.tickAsync(6_000);
    assertEquals(first.readyState, 0, 'a slow line is given its chance, a name server that did not answer among them');
    await time.tickAsync(2_500);
    assertEquals(first.readyState, 3, 'but not the minute a phone would wait');
    assert(isBlocked(`wss://${host}/v5/public/spot`), 'and every socket on that host goes past it, not only this one');
    stop();
  } finally {
    // What this test taught the list is not for the next one, or the next run.
    reached(host);
    reached(`wss://${host}/v5/public/linear`);
    time.restore();
  }
});

/** The fake socket, with the state constants the hub reads off a real one. */
class WakeSocket extends FakeSocket {
  static CONNECTING = 0;
  static OPEN = 1;
}

test('back from a lock, a silent socket is replaced in seconds and a live one kept', async () => {
  const time = new FakeTime();
  try {
    FakeSocket.opened = [];
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = WakeSocket;
    const stop = new StreamHub().subscribe('binance-perp', { kind: 'kline', symbol: 'ETHUSDT', interval: '1m' }, { message: () => {}, state: () => {} });
    await time.tickAsync(1);
    const socket = FakeSocket.opened.at(-1)!;
    const candle = { data: JSON.stringify({ e: 'kline', s: 'ETHUSDT', k: { t: 0, i: '1m', o: '1', h: '1', l: '1', c: '1', v: '1', L: 1, x: false } }) };
    socket.onmessage?.(candle);

    wake();
    await time.tickAsync(2_000);
    socket.onmessage?.(candle);
    await time.tickAsync(5_000);
    assertEquals(socket.readyState, 1, 'it spoke after the wake: kept');

    wake();
    await time.tickAsync(6_500);
    assertEquals(socket.readyState, 3, 'silent after the wake: replaced, not left to the half-minute watch');
    stop();
  } finally {
    time.restore();
  }
});

const DIRECT_URL = 'wss://direct.example/ws';
const RELAY_URL = 'wss://muara.example/api/relay/ws?venue=binance-perp';
const KLINE_TOPIC = 'btcusdt@kline_1m';

function switchTestProtocol(): Protocol {
  return {
    urls: [DIRECT_URL, RELAY_URL],
    topic(spec) {
      return spec.kind === 'kline' ? `${spec.symbol.toLowerCase()}@kline_${spec.interval}` : '';
    },
    frames: (op, topics) => [{ method: op.toUpperCase(), params: topics, id: 1 }],
    read(m, emit) {
      if (m.e === 'kline' && m.k && typeof m.k === 'object') {
        const k = m.k as Record<string, unknown>;
        const s = typeof m.s === 'string' ? m.s.toLowerCase() : '';
        emit(`${s}@kline_${String(k.i ?? '')}`, {
          kind: 'kline',
          openTime: Number(k.t),
          open: Number(k.o),
          high: Number(k.h),
          low: Number(k.l),
          close: Number(k.c),
          volume: Number(k.v),
          lastTradeId: typeof k.L === 'number' ? k.L : -1,
          closed: k.x === true,
        });
      }
    },
  };
}

const klineFrame = (openTime: number): string =>
  JSON.stringify({
    e: 'kline',
    s: 'BTCUSDT',
    k: { t: openTime, i: '1m', o: '10', h: '11', l: '9', c: '10.5', v: '5', L: openTime, x: false },
  });

/** A fake socket with configurable open and first-data latency per URL, for latency/switch tests. */
class TimedSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static opened: TimedSocket[] = [];
  static delayFor: (url: string) => number = () => 0;
  /** Optional delay (ms after subscribe send) before auto-delivering a kline frame; null = manual delivery. */
  static dataDelayFor: (url: string, socket: TimedSocket) => number | null = () => null;
  static nextKlineTime = 1000;

  readyState = 0;
  readonly sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  private openTimer: ReturnType<typeof setTimeout> | undefined;
  private dataTimer: ReturnType<typeof setTimeout> | undefined;
  private dataScheduled = false;

  constructor(readonly url: string) {
    TimedSocket.opened.push(this);
    const delay = TimedSocket.delayFor(url);
    this.openTimer = setTimeout(() => {
      if (this.readyState === 3) return;
      this.readyState = 1;
      this.onopen?.();
    }, delay);
  }

  send(data: string): void {
    this.sent.push(data);
    if (this.dataScheduled) return;
    if (!data.includes('SUBSCRIBE')) return;
    const dataDelay = TimedSocket.dataDelayFor(this.url, this);
    if (dataDelay === null) return;
    this.dataScheduled = true;
    this.dataTimer = setTimeout(() => {
      if (this.readyState !== 1) return;
      this.onmessage?.({ data: klineFrame(TimedSocket.nextKlineTime++) });
    }, dataDelay);
  }

  close(): void {
    clearTimeout(this.openTimer);
    clearTimeout(this.dataTimer);
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}

async function advanceUntil(
  time: FakeTime,
  stopWhen: () => boolean,
  maxMs: number,
  keepAlive: () => void,
  stepMs = 50,
): Promise<void> {
  let sinceBeat = 0;
  for (let elapsed = 0; elapsed < maxMs && !stopWhen(); elapsed += stepMs) {
    await time.tickAsync(stepMs);
    sinceBeat += stepMs;
    if (sinceBeat >= 15_000) {
      sinceBeat = 0;
      keepAlive();
    }
  }
}

async function startRelayedSwitch(time: FakeTime) {
  TimedSocket.opened = [];
  // Simulate LAN relay: fast 5 ms open (HTTP 101 before upstream), 300 ms end-to-end first data.
  // Direct: 40 ms open; the trial socket waits for the test to deliver its data.
  TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
  TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : null);
  (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
  block(DIRECT_URL);
  const states: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
  const seen: StreamMsg[] = [];
  const conn = new Connection(switchTestProtocol());
  const stop = conn.add(KLINE_TOPIC, {
    message: (m) => seen.push(m),
    state: (state, relayed, latency) => states.push({ state, relayed, latency }),
  });

  await time.tickAsync(350);
  const relayWs = TimedSocket.opened[0];
  if (!relayWs) throw new Error('expected relay socket');
  assertEquals(relayWs.url, RELAY_URL);
  assertEquals(states.at(-1)?.state, 'live');
  assertEquals(states.at(-1)?.relayed, true);
  assertEquals(states.at(-1)?.latency?.server, 300, 'server latency is end-to-end (300 ms), not 5 ms open');

  // Keep the relay socket alive until the first way-back trial opens (15 s after the relay did).
  let frameId = 2;
  await advanceUntil(
    time,
    () => TimedSocket.opened.length >= 2,
    30_000,
    () => relayWs.onmessage?.({ data: klineFrame(frameId++) }),
    50,
  );
  // Allow the trial socket to finish its 40 ms open handshake.
  await time.tickAsync(40);

  const switchWs = TimedSocket.opened[1];
  if (!switchWs) throw new Error('expected direct trial socket');
  assertEquals(switchWs.url, DIRECT_URL);
  assertEquals(switchWs.readyState, 1);
  assertEquals(relayWs.readyState, 1);

  return { relayWs, switchWs, states, seen, stop };
}

test('a relayed Connection does not promote a switch socket that sends only a subscribe ack', async () => {
  const time = new FakeTime();
  try {
    const { relayWs, switchWs, states, seen, stop } = await startRelayedSwitch(time);

    // Subscribe ack alone must not promote the candidate direct socket.
    switchWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assertEquals(relayWs.readyState, 1, 'old relayed socket stays open on ack only');
    assertEquals(switchWs.readyState, 1, 'candidate socket waits for real data');
    assert(!states.some((s) => s.state === 'live' && !s.relayed), 'ack alone must not promote to direct live');

    // Past SWITCH_TIMEOUT_MS (10 s), the ack-only switch socket is discarded and the relay stays live.
    await time.tickAsync(10_000);
    assertEquals(switchWs.readyState, 3, 'ack-only switch socket is closed on switch timeout');
    assertEquals(relayWs.readyState, 1, 'old relayed socket stays open after failed switch');
    assert(!states.some((s) => s.state === 'live' && !s.relayed), 'connection remains relayed');

    relayWs.onmessage?.({ data: klineFrame(10) });
    const last = seen.at(-1);
    assertEquals(last?.kind, 'kline');
    if (last?.kind === 'kline') assertEquals(last.openTime, 10, 'relay continues delivering data');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a real data message promotes the switch socket, emits state(live, false), and closes the old socket with no reconnect', async () => {
  const time = new FakeTime();
  try {
    const { relayWs, switchWs, states, seen, stop } = await startRelayedSwitch(time);
    const openedBefore = TimedSocket.opened.length;
    const statesBefore = states.length;

    switchWs.onmessage?.({ data: klineFrame(99) });
    assertEquals(relayWs.readyState, 3, 'old relayed socket is closed on promotion');
    assertEquals(switchWs.readyState, 1, 'promoted direct socket stays open');
    assertEquals(states.at(-1)?.state, 'live', 'listeners receive state(live, false)');
    assertEquals(states.at(-1)?.relayed, false, 'listeners receive relayed=false');
    assert(states.at(-1)?.latency?.direct !== undefined && states.at(-1)!.latency!.direct! < 200, 'listeners receive measured direct end-to-end latency');
    assertEquals(states.at(-1)?.latency?.server, 300, 'listeners receive measured server end-to-end latency');
    const last = seen.at(-1);
    assertEquals(last?.kind, 'kline');
    if (last?.kind === 'kline') assertEquals(last.openTime, 99, 'promoting data frame is delivered');

    await time.tickAsync(5_000);
    assertEquals(TimedSocket.opened.length, openedBefore, 'closing the old socket must not trigger a reconnect');
    assert(!states.slice(statesBefore).some((s) => s.state === 'retrying'), 'no retrying state on clean promotion');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a main-socket drop mid-switch closes the switch socket', async () => {
  const time = new FakeTime();
  try {
    const { relayWs, switchWs, states, stop } = await startRelayedSwitch(time);

    relayWs.close();
    assertEquals(switchWs.readyState, 3, 'main-socket drop mid-switch closes the candidate switch socket');
    assert(!states.some((s) => s.state === 'live' && !s.relayed), 'aborted switch must not promote');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('server latency is end-to-end: open alone and subscribe ack do not set it, and a LAN 5 ms relay open does not beat direct', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // Relay opens in 5 ms (LAN server 101), but first real data arrives at 320 ms.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 80);
    TimedSocket.dataDelayFor = () => null;
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);

    const states: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, {
      message: () => {},
      state: (state, relayed, latency) => states.push({ state, relayed, latency }),
    });

    // After open (5 ms), latency MUST NOT be set yet.
    await time.tickAsync(15);
    const relayWs = TimedSocket.opened[0]!;
    assertEquals(relayWs.readyState, 1, 'relay socket opened at 5 ms');
    assertEquals(states.at(-1)?.latency, undefined, 'open alone must not set server latency');

    // Subscribe ack at 25 ms MUST NOT set server latency either.
    await time.tickAsync(10);
    relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assertEquals(states.at(-1)?.latency, undefined, 'subscribe ack must not set server latency');

    // First real data frame at 320 ms sets end-to-end server latency = 320 ms.
    await time.tickAsync(295);
    relayWs.onmessage?.({ data: klineFrame(1) });
    assertEquals(states.at(-1)?.state, 'live');
    assertEquals(states.at(-1)?.latency?.server, 320, 'server latency reflects time to first real data frame');
    stop();

    // Now start on direct (120 ms end-to-end) and verify a LAN relay (5 ms open, 260 ms data) does NOT win.
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    TimedSocket.opened = [];
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 50);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 255 : 70); // server=260ms, direct=120ms

    const directStates: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const conn2 = new Connection(switchTestProtocol());
    const stop2 = conn2.add(KLINE_TOPIC, {
      message: () => {},
      state: (state, relayed, latency) => directStates.push({ state, relayed, latency }),
    });
    await time.tickAsync(150);
    const directWs = TimedSocket.opened[0]!;
    assertEquals(directStates.at(-1)?.latency?.direct, 120);

    // Advance 16 minutes across 3 trials; server measures 260 ms (not 5 ms) and direct stays active.
    let fid = 10;
    for (let elapsed = 0; elapsed < 960_000; elapsed += 20_000) {
      await time.tickAsync(20_000);
      if (directWs.readyState === 1) directWs.onmessage?.({ data: klineFrame(fid++) });
    }
    assertEquals(directWs.readyState, 1, 'direct stays open when relay end-to-end (260 ms) is slower than direct (120 ms)');
    assertEquals(directStates.at(-1)?.relayed, false);
    assertEquals(directStates.at(-1)?.latency?.server, 260, 'server trial recorded end-to-end 260 ms, not 5 ms open');
    stop2();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a quiet connection is never moved to the server, and U29 auto-return waits for an exchange frame', async () => {
  const time = new FakeTime();
  try {
    // Part A: quiet connection on direct never probes or moves to the server.
    TimedSocket.opened = [];
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 200);
    TimedSocket.dataDelayFor = () => null;
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    reached(DIRECT_URL);
    clearHostBlock('direct.example');

    const directStates: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const directConn = new Connection(switchTestProtocol());
    const stopDirect = directConn.add(
      KLINE_TOPIC,
      {
        message: () => {},
        state: (state, relayed, latency) => directStates.push({ state, relayed, latency }),
      },
      true,
    );

    await time.tickAsync(250);
    const directWs = TimedSocket.opened[0]!;
    assertEquals(directWs.url, DIRECT_URL);
    directWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assertEquals(directStates.at(-1)?.state, 'live');
    assertEquals(directStates.at(-1)?.relayed, false);
    assertEquals(directStates.at(-1)?.latency, undefined, 'quiet ack does not record latency');

    // Advance 20 minutes keeping direct quiet socket alive with pongs/acks: must NEVER open a relay socket.
    for (let elapsed = 0; elapsed < 1_200_000; elapsed += 20_000) {
      await time.tickAsync(20_000);
      directWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    }
    assertEquals(TimedSocket.opened.length, 1, 'quiet direct connection never opens a server trial');
    assertEquals(directStates.at(-1)?.relayed, false, 'quiet connection never moves to server');
    stopDirect();

    // Part B: quiet connection on server (U29 auto-return) does NOT promote on open,
    // promotes only after direct delivers a frame from the exchange, and survives past STALL_MS.
    TimedSocket.opened = [];
    block(DIRECT_URL);
    const relayStates: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const relayConn = new Connection(switchTestProtocol());
    const stopRelay = relayConn.add(
      KLINE_TOPIC,
      {
        message: () => {},
        state: (state, relayed, latency) => relayStates.push({ state, relayed, latency }),
      },
      true,
    );

    await time.tickAsync(50);
    const relayWs = TimedSocket.opened[0]!;
    assertEquals(relayWs.url, RELAY_URL);
    relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assertEquals(relayStates.at(-1)?.state, 'live');
    assertEquals(relayStates.at(-1)?.relayed, true);

    // Advance to the first direct probe (30-35 s plus up to 30 s of spread) while keeping relay alive.
    await advanceUntil(
      time,
      () => TimedSocket.opened.length >= 2,
      70_000,
      () => relayWs.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) }),
    );
    await time.tickAsync(250);
    const candidate = TimedSocket.opened[1];
    assert(candidate && candidate.url === DIRECT_URL, 'U29 direct candidate opened for quiet connection');
    assertEquals(candidate.readyState, 1, 'candidate opened');
    assertEquals(relayWs.readyState, 1, 'must NOT promote quiet connection on open alone');
    assertEquals(relayStates.at(-1)?.relayed, true, 'still relayed until exchange delivers a frame');

    // Direct candidate receives a subscribe ack from the exchange -> stays on the relay until real kline data arrives.
    candidate.onmessage?.({ data: JSON.stringify({ result: null, id: 1 }) });
    assertEquals(relayWs.readyState, 1, 'subscribe ack keeps quiet kline stream on relay');
    assertEquals(relayStates.at(-1)?.relayed, true, 'still relayed after subscribe ack');

    // First kline data frame on direct candidate -> promotes!
    candidate.onmessage?.({ data: klineFrame(1) });
    assertEquals(relayWs.readyState, 3, 'relay closed after direct candidate delivered kline data frame');
    assertEquals(candidate.readyState, 1, 'promoted direct candidate stays open');
    assertEquals(relayStates.at(-1)?.state, 'live');
    assertEquals(relayStates.at(-1)?.relayed, false);

    // Past STALL_MS (12 s) with no liquidations, promoted quiet direct socket stays live.
    await time.tickAsync(15_000);
    assertEquals(candidate.readyState, 1, 'promoted quiet direct socket survives past stall timer');
    stopRelay();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('in-flight binary inflate frames after promotion are delivered in order', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : null);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);

    const pendingInflates = new Map<Blob, (text: string) => void>();
    const binaryProto: Protocol = {
      ...switchTestProtocol(),
      inflate(blob) {
        return new Promise<string>((resolve) => {
          pendingInflates.set(blob, resolve);
        });
      },
    };

    const seen: StreamMsg[] = [];
    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(binaryProto);
    const stop = conn.add(KLINE_TOPIC, {
      message: (m) => seen.push(m),
      state: (state, relayed) => states.push({ state, relayed }),
    });

    await time.tickAsync(350);
    const relayWs = TimedSocket.opened[0]!;
    let fid = 2;
    await advanceUntil(
      time,
      () => TimedSocket.opened.length >= 2,
      30_000,
      () => relayWs.onmessage?.({ data: klineFrame(fid++) }),
      50,
    );
    await time.tickAsync(40);

    const switchWs = TimedSocket.opened[1]!;
    assertEquals(switchWs.url, DIRECT_URL);
    assertEquals(switchWs.readyState, 1);

    const seenBefore = seen.length;
    const blob1 = new Blob(['1']);
    const blob2 = new Blob(['2']);
    const blob3 = new Blob(['3']);
    // Queue two binary frames on switchWs before either finishes inflating.
    switchWs.onmessage?.({ data: blob1 });
    switchWs.onmessage?.({ data: blob2 });

    // Resolve blob2 BEFORE blob1 to verify both delivery after promotion AND FIFO order.
    pendingInflates.get(blob2)?.(klineFrame(102));
    await Promise.resolve();
    await Promise.resolve();
    assertEquals(seen.length, seenBefore, 'blob2 waits for blob1 so order is preserved');

    // Now resolve blob1: promotes switchWs and delivers 101, then in-flight blob2 delivers 102.
    pendingInflates.get(blob1)?.(klineFrame(101));
    for (let i = 0; i < 10; i++) await Promise.resolve();

    // Also deliver a 3rd binary frame post-promotion.
    switchWs.onmessage?.({ data: blob3 });
    pendingInflates.get(blob3)?.(klineFrame(103));
    for (let i = 0; i < 10; i++) await Promise.resolve();

    assertEquals(relayWs.readyState, 3, 'relay closed on binary frame 1 promotion');
    assertEquals(states.at(-1), { state: 'live', relayed: false });
    const deliveredTimes = seen
      .slice(seenBefore)
      .map((m) => (m.kind === 'kline' ? m.openTime : -1));
    assertEquals(deliveredTimes, [101, 102, 103], 'all in-flight and post-promotion binary frames delivered in order');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('server-route trial waits 20 s (matching RELAY_OPEN_MS) before timing out', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = () => 50;
    TimedSocket.dataDelayFor = (url) => (url === DIRECT_URL ? 50 : null);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    reached(DIRECT_URL);
    clearHostBlock('direct.example');

    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: () => {} });
    await time.tickAsync(150);
    const directWs = TimedSocket.opened[0]!;

    // Advance until the first server trial opens (5 min + jitter).
    let fid = 2;
    await advanceUntil(
      time,
      () => TimedSocket.opened.length >= 2,
      360_000,
      () => directWs.onmessage?.({ data: klineFrame(fid++) }),
      250,
    );
    const serverTrial = TimedSocket.opened[1];
    assert(serverTrial && serverTrial.url === RELAY_URL, 'server trial socket opened');
    await time.tickAsync(60);

    // Past 10 s (direct SWITCH_TIMEOUT_MS), server trial must STILL be open.
    await time.tickAsync(11_000);
    directWs.onmessage?.({ data: klineFrame(fid++) });
    assertEquals(serverTrial.readyState, 1, 'server trial does not time out at 10 s');

    // Past 20 s (RELAY_OPEN_MS), silent server trial times out and closes cleanly.
    await time.tickAsync(10_000);
    assertEquals(serverTrial.readyState, 3, 'server trial times out at 20 s');
    assertEquals(directWs.readyState, 1, 'direct socket stays open');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

Deno.test('fasterRoute keeps a working direct route, and takes the way back to direct without a faster reading', () => {
  // Direct stays direct whatever the server measures.
  assertEquals(fasterRoute('direct', 400, 100), 'direct', 'a far faster server does not take a working direct route');
  assertEquals(fasterRoute('direct', 400, 0), 'direct');
  assertEquals(fasterRoute('direct', undefined, 100), 'direct');
  assertEquals(fasterRoute('direct', 200, 200), 'direct');

  // From the server, a measured direct is the way back, slower or not.
  assertEquals(fasterRoute('server', 450, 400), 'direct', 'slower direct is still direct');
  assertEquals(fasterRoute('server', 400, 400), 'direct');
  assertEquals(fasterRoute('server', 81, 100), 'direct');
  assertEquals(fasterRoute('server', 0, 0), 'direct');

  // Nothing measured on direct yet: the server carries the stream.
  assertEquals(fasterRoute('server', undefined, 200), 'server');
  assertEquals(fasterRoute('server', undefined, undefined), 'server');
});

test('on server, a reachable direct that is slower than the server is still taken at once', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // Server 200 ms end-to-end, direct 400 ms end-to-end: not faster, and still the route.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 10 : 100);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 190 : 300);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);
    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, {
      message: () => {},
      state: (state, relayed) => states.push({ state, relayed }),
    });

    await time.tickAsync(250);
    const relayWs = TimedSocket.opened[0]!;
    assertEquals(states.at(-1), { state: 'live', relayed: true });

    let fid = 2;
    await advanceUntil(time, () => TimedSocket.opened.length >= 2, 30_000, () => relayWs.onmessage?.({ data: klineFrame(fid++) }));
    // Past the trial's open (100 ms) and first data (300 ms): the trial is the stream now.
    await time.tickAsync(450);
    assertEquals(relayWs.readyState, 3, 'the relay is let go: direct works');
    assertEquals(states.at(-1), { state: 'live', relayed: false });
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a working direct route is never replaced by the server, even when the server measures faster', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // Direct 400 ms end-to-end, server 100 ms end-to-end, for twenty minutes.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 50);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 95 : 350);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    reached(DIRECT_URL);
    clearHostBlock('direct.example');

    const states: Array<{ state: SocketState; relayed: boolean; latency?: StreamLatency }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, {
      message: () => {},
      state: (state, relayed, latency) => states.push({ state, relayed, latency }),
    });

    await time.tickAsync(450);
    const directWs = TimedSocket.opened[0]!;
    assertEquals(directWs.url, DIRECT_URL);
    assertEquals(states.at(-1)?.latency?.direct, 400);

    let frameId = 2;
    for (let elapsed = 0; elapsed < 1_200_000; elapsed += 5_000) {
      await time.tickAsync(5_000);
      for (const ws of TimedSocket.opened) if (ws.url === DIRECT_URL && ws.readyState === 1) ws.onmessage?.({ data: klineFrame(frameId++) });
    }
    assertEquals(directWs.readyState, 1, 'the direct socket is never closed for a faster server');
    assert(!states.some((s) => s.relayed), 'no state ever said the stream went through the server');
    assertEquals(states.at(-1)?.latency?.server, 100, 'the server is still measured, for display: end-to-end 100 ms');
    assertEquals(states.at(-1)?.latency?.direct, 400, 'and so is direct');
    assert(TimedSocket.opened.some((s) => s.url === RELAY_URL), 'a latency trial did run on the relay');
    assert(TimedSocket.opened.filter((s) => s.url === RELAY_URL).every((s) => s.readyState === 3), 'and was closed once it had its reading');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a single-route protocol without a relay URL skips probing', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = () => 50;
    TimedSocket.dataDelayFor = () => null;
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    const singleRoute: Protocol = { ...switchTestProtocol(), urls: [DIRECT_URL] };
    const conn = new Connection(singleRoute);
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: () => {} });

    await time.tickAsync(100);
    const ws = TimedSocket.opened[0]!;
    ws.onmessage?.({ data: klineFrame(1) });

    for (let elapsed = 0; elapsed < 400_000; elapsed += 20_000) {
      await time.tickAsync(20_000);
      ws.onmessage?.({ data: klineFrame(elapsed + 2) });
    }
    assertEquals(TimedSocket.opened.length, 1, 'no probe sockets opened when only one route exists');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('on the server, the way back is tried at 15, 30, 60 s then every 120 s, and taken the moment direct delivers', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // The relay delivers (300 ms end-to-end); every direct trial opens but stays silent until the test says.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : null);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);
    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const t0 = Date.now();
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: (state, relayed) => states.push({ state, relayed }) });
    await time.tickAsync(350);
    const relayWs = TimedSocket.opened[0]!;
    let fid = 2;
    const keepAlive = () => relayWs.onmessage?.({ data: klineFrame(fid++) });

    // A silent trial times out after 10 s; the next waits 30, 60, 120, 120 s after that.
    const opens: number[] = [];
    let seenDirect = 0;
    for (let elapsed = 0; elapsed < 420_000 && opens.length < 5; elapsed += 250) {
      await time.tickAsync(250);
      if (elapsed % 10_000 === 0) keepAlive();
      const count = TimedSocket.opened.filter((ws) => ws.url === DIRECT_URL).length;
      if (count > seenDirect) {
        seenDirect = count;
        opens.push(Date.now() - t0);
      }
    }
    assertEquals(opens.length, 5, 'five way-back trials in seven minutes');
    const expected = [15_005, 55_005, 125_005, 255_005, 385_005];
    for (const [i, at] of opens.entries()) {
      assert(Math.abs(at - expected[i]!) <= 500, `trial ${i + 1} at ${at} ms, expected about ${expected[i]} ms`);
    }
    assert(!states.some((s) => !s.relayed && s.state === 'live'), 'silent trials never move the stream');

    // The fifth trial delivers data, slower than the relay: it is still the route.
    await time.tickAsync(45);
    const trial = TimedSocket.opened.filter((ws) => ws.url === DIRECT_URL).at(-1)!;
    assertEquals(trial.readyState, 1);
    await time.tickAsync(400);
    trial.onmessage?.({ data: klineFrame(900) });
    assertEquals(relayWs.readyState, 3, 'the relay is closed');
    assertEquals(states.at(-1), { state: 'live', relayed: false });
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('back in view on the server, the way back to direct is tried within a second', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : null);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: () => {} });
    await time.tickAsync(350);
    const relayWs = TimedSocket.opened[0]!;
    await time.tickAsync(3_000);
    assertEquals(TimedSocket.opened.filter((ws) => ws.url === DIRECT_URL).length, 0, 'not yet: the first trial is due at 15 s');

    wake();
    relayWs.onmessage?.({ data: klineFrame(2) });
    await time.tickAsync(1_100);
    assertEquals(TimedSocket.opened.filter((ws) => ws.url === DIRECT_URL).length >= 1, true, 'the page came back: direct is tried at once');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a host an earlier page found dead still gets its direct socket first, and is not waited on past 1.5 s without data', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : 10);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    // What a previous page left in storage: a hint, not a block.
    restore([['direct.example', Date.now()]]);
    assertEquals(isBlocked(DIRECT_URL), false, 'a stored block is not this page\'s word');
    assertEquals(isHinted(DIRECT_URL), true, 'it is kept as a hint');

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: (state, relayed) => states.push({ state, relayed }) });
    await time.tickAsync(100);
    assertEquals(TimedSocket.opened[0]?.url, DIRECT_URL, 'the exchange is the first address tried, hint or not');
    assertEquals(states.at(-1), { state: 'live', relayed: false });

    await time.tickAsync(5_000);
    assertEquals(TimedSocket.opened.filter((ws) => ws.url === RELAY_URL).length, 0, 'it answered: the relay is never opened');
    assertEquals(isHinted(DIRECT_URL), false, 'and the answer wipes the hint');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a hinted host that opens nothing is raced by the relay after 1.5 s, and whichever delivers first carries the stream', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // Direct never opens in this test's time: the network swallows it. The relay delivers at 300 ms.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 3_600_000);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : null);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    restore([['direct.example', Date.now()]]);

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: (state, relayed) => states.push({ state, relayed }) });
    await time.tickAsync(1_400);
    assertEquals(TimedSocket.opened.map((ws) => ws.url), [DIRECT_URL], 'direct alone for the first 1.4 s');

    await time.tickAsync(200);
    assertEquals(TimedSocket.opened.map((ws) => ws.url), [DIRECT_URL, RELAY_URL], 'the relay runs beside it from 1.5 s');
    await time.tickAsync(400);
    assertEquals(states.at(-1), { state: 'live', relayed: true }, 'the relay delivered first: it carries the stream');
    assertEquals(TimedSocket.opened[0]!.readyState, 3, 'the silent direct socket is let go');
    assertEquals(isBlocked(DIRECT_URL), false, 'without the race writing a block of its own');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a hinted host that answers inside the race keeps the stream direct, and the relay is dropped', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    // Direct: open at 40 ms, first data at 1.7 s (after the race started). Relay: first data at 1.8 s.
    TimedSocket.delayFor = (url) => (url === RELAY_URL ? 5 : 40);
    TimedSocket.dataDelayFor = (url) => (url === RELAY_URL ? 295 : 1_660);
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    restore([['direct.example', Date.now()]]);

    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(switchTestProtocol());
    const stop = conn.add(KLINE_TOPIC, { message: () => {}, state: (state, relayed) => states.push({ state, relayed }) });
    await time.tickAsync(1_600);
    const race = TimedSocket.opened.find((ws) => ws.url === RELAY_URL);
    assert(race, 'the race started at 1.5 s');
    await time.tickAsync(200);
    assertEquals(states.at(-1), { state: 'live', relayed: false }, 'direct delivered first');
    assertEquals(race.readyState, 3, 'and the race socket is closed');
    await time.tickAsync(1_000);
    assertEquals(states.at(-1), { state: 'live', relayed: false });
    assertEquals(TimedSocket.opened[0]!.readyState, 1, 'the direct socket is the stream');
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});

test('a refusal or error on a trial socket neither promotes it nor marks the topic dead', async () => {
  const time = new FakeTime();
  try {
    TimedSocket.opened = [];
    TimedSocket.delayFor = () => 5;
    TimedSocket.dataDelayFor = () => null;
    (globalThis as unknown as { WebSocket: unknown }).WebSocket = TimedSocket;
    block(DIRECT_URL);
    const proto: Protocol = {
      ...switchTestProtocol(),
      refused: (m) => (m.success === false ? { bad: KLINE_TOPIC, batch: [KLINE_TOPIC] } : null),
    };
    const states: Array<{ state: SocketState; relayed: boolean }> = [];
    const conn = new Connection(proto);
    const stop = conn.add(
      KLINE_TOPIC,
      { message: () => {}, state: (state, relayed) => states.push({ state, relayed }) },
      true,
    );
    await time.tickAsync(50);
    const relayWs = TimedSocket.opened[0]!;
    const ack = JSON.stringify({ result: null, id: 1 });
    const keepAlive = () => relayWs.onmessage?.({ data: ack });
    keepAlive();

    await advanceUntil(time, () => TimedSocket.opened.length >= 2, 70_000, keepAlive);
    await time.tickAsync(10);
    const refusedTrial = TimedSocket.opened[1]!;
    refusedTrial.onmessage?.({ data: JSON.stringify({ success: false }) });
    assertEquals(refusedTrial.readyState, 3, 'refused trial is discarded');
    assertEquals(relayWs.readyState, 1, 'refusal does not promote');

    keepAlive();
    await advanceUntil(time, () => TimedSocket.opened.length >= 3, 40_000, keepAlive);
    await time.tickAsync(10);
    const next = TimedSocket.opened[2]!;
    assert(next.sent.join(' ').includes(KLINE_TOPIC), 'refused topic is still subscribed: not marked dead');
    next.onmessage?.({ data: JSON.stringify({ error: { code: 2, msg: 'bad request' }, id: 1 }) });
    assertEquals(relayWs.readyState, 1, 'error frame does not promote');
    assert(!states.some((s) => s.state === 'live' && !s.relayed));

    next.onmessage?.({ data: klineFrame(1) });
    assertEquals(relayWs.readyState, 3, 'a good data frame promotes');
    assertEquals(states.at(-1), { state: 'live', relayed: false });
    stop();
  } finally {
    reached(DIRECT_URL);
    clearHostBlock('direct.example');
    time.restore();
  }
});
