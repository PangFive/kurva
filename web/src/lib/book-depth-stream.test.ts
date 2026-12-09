import test from 'node:test';
import assert from 'node:assert/strict';
import {
  depthSubscribeFrame,
  holdDepth,
  inflateFrame,
  parseDepthFrame,
  type DepthPush,
} from './book-depth-stream.ts';

// Trimmed inline sample based on a live BTC frame (a few levels plus a zero-qty entry).
const SAMPLE_FRAME = {
  channel: 'heatmapV5',
  data: [
    1796829521,
    [
      [50320, 24.187],
      [50330, 0],
      [50340, 7.676],
    ],
    [
      [50350, 18.457],
      [50355, 0],
      [50360, 35.09],
    ],
  ],
  params: {
    symbol: 'Binance_BTCUSDT#HD#heatmapV5',
    channel: 'heatmapV5',
    listenerGuid: 'Binance_BTCUSDT#obh',
    interval: 'm1',
  },
};

async function gzipText(text: string): Promise<ArrayBuffer> {
  const bytes = new TextEncoder().encode(text);
  const cs = new CompressionStream('gzip');
  const writer = cs.writable.getWriter();
  const readPromise = new Response(cs.readable).arrayBuffer();
  const writePromise = writer.write(bytes).then(() => writer.close());
  const [buf] = await Promise.all([readPromise, writePromise]);
  return buf;
}

class FakeWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: FakeWebSocket[] = [];

  readonly url: string;
  binaryType = 'blob';
  readyState = FakeWebSocket.CONNECTING;
  sent: string[] = [];
  closedCount = 0;
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  onclose: ((ev: Event) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    FakeWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    if (this.readyState === FakeWebSocket.CLOSED) return;
    this.readyState = FakeWebSocket.CLOSED;
    this.closedCount += 1;
    this.onclose?.(new Event('close'));
  }

  emitOpen(): void {
    this.readyState = FakeWebSocket.OPEN;
    this.onopen?.(new Event('open'));
  }

  emitMessage(data: unknown): void {
    this.onmessage?.({ data } as MessageEvent);
  }
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await new Promise((r) => setTimeout(r, 5));
  }
}

test('depthSubscribeFrame emits exact subscribe payload', () => {
  assert.equal(
    depthSubscribeFrame('BTCUSDT'),
    '{"method":"subscribe","params":[{"symbol":"Binance_BTCUSDT#HD#heatmapV5","interval":"m1","channel":"heatmapV5","listenerGuid":"Binance_BTCUSDT#obh"}]}',
  );
  assert.equal(depthSubscribeFrame('btcusdt'), depthSubscribeFrame('BTCUSDT'));
});

test('parseDepthFrame converts ts to ms, flattens sides, drops zero-qty, and filters mismatches', () => {
  const push = parseDepthFrame(SAMPLE_FRAME, 'BTCUSDT');
  assert.ok(push);
  assert.equal(push.ts, 1796829521000);
  assert.deepEqual(Array.from(push.bids), [50320, 24.187, 50340, 7.676]);
  assert.deepEqual(Array.from(push.asks), [50350, 18.457, 50360, 35.09]);

  // Wrong symbol or wrong channel returns null.
  assert.equal(parseDepthFrame(SAMPLE_FRAME, 'ETHUSDT'), null);
  assert.equal(parseDepthFrame({ ...SAMPLE_FRAME, channel: 'other' }, 'BTCUSDT'), null);
  assert.equal(parseDepthFrame(null, 'BTCUSDT'), null);
  assert.equal(parseDepthFrame('pong', 'BTCUSDT'), null);
});

test('inflateFrame round-trips gzip payloads and passes plain text through', async () => {
  const json = JSON.stringify(SAMPLE_FRAME);
  const gz = await gzipText(json);
  const bytes = new Uint8Array(gz);
  assert.equal(bytes[0], 0x1f);
  assert.equal(bytes[1], 0x8b);
  assert.equal(await inflateFrame(gz), json);
  assert.equal(await inflateFrame(bytes), json);

  const plain = new TextEncoder().encode('{"hello":"plain"}');
  assert.equal(await inflateFrame(plain), '{"hello":"plain"}');
  assert.equal(await inflateFrame(plain.buffer), '{"hello":"plain"}');
});

test('holdDepth shares one socket per symbol, inflates gzip, dedupes ts, isolates errors, and closes on last release', async () => {
  const realWs = globalThis.WebSocket;
  FakeWebSocket.instances = [];
  (globalThis as { WebSocket: unknown }).WebSocket = FakeWebSocket;

  try {
    const gotA: DepthPush[] = [];
    const gotB: DepthPush[] = [];
    let throwOnce = true;

    const releaseA = holdDepth('BTCUSDT', (p) => {
      gotA.push(p);
      if (throwOnce) {
        throwOnce = false;
        throw new Error('listener boom');
      }
    });
    const releaseB = holdDepth('BTCUSDT', (p) => {
      gotB.push(p);
    });

    assert.equal(FakeWebSocket.instances.length, 1);
    const ws = FakeWebSocket.instances[0]!;
    assert.equal(ws.binaryType, 'arraybuffer');
    assert.equal(ws.url, 'wss://wss.coinglass.com/v2/ws');

    ws.emitOpen();
    assert.deepEqual(ws.sent, [depthSubscribeFrame('BTCUSDT')]);

    // pong and non-JSON text are ignored.
    ws.emitMessage('pong');
    ws.emitMessage('not-json');

    // Deliver a gzipped frame.
    const gz1 = await gzipText(JSON.stringify(SAMPLE_FRAME));
    ws.emitMessage(gz1);
    await flushMicrotasks();

    assert.equal(gotA.length, 1);
    assert.equal(gotB.length, 1);
    assert.equal(gotB[0]!.ts, 1796829521000);
    assert.deepEqual(Array.from(gotB[0]!.bids), [50320, 24.187, 50340, 7.676]);

    // Same timestamp again is dropped.
    ws.emitMessage(gz1);
    await flushMicrotasks();
    assert.equal(gotA.length, 1);
    assert.equal(gotB.length, 1);

    // Older timestamp is also dropped.
    const olderFrame = {
      ...SAMPLE_FRAME,
      data: [1796829520, SAMPLE_FRAME.data[1], SAMPLE_FRAME.data[2]],
    };
    ws.emitMessage(await gzipText(JSON.stringify(olderFrame)));
    await flushMicrotasks();
    assert.equal(gotB.length, 1);

    // Newer timestamp is delivered (socket survived earlier listener throw).
    const newerFrame = {
      ...SAMPLE_FRAME,
      data: [1796829524, [[50320, 8.502]], [[50330, 8.35]]],
    };
    ws.emitMessage(await gzipText(JSON.stringify(newerFrame)));
    await flushMicrotasks();
    assert.equal(gotA.length, 2);
    assert.equal(gotB.length, 2);
    assert.equal(gotB[1]!.ts, 1796829524000);

    // Releasing first hold keeps socket open; releasing second closes it.
    releaseA();
    assert.equal(ws.closedCount, 0);
    releaseB();
    assert.equal(ws.closedCount, 1);
    // Double release is a no-op.
    releaseB();
    assert.equal(ws.closedCount, 1);
  } finally {
    (globalThis as { WebSocket: unknown }).WebSocket = realWs;
  }
});

test('holdDepth pings every 5s, reconnects after 30s silence with 1s->30s backoff, and warns once per burst', async (t) => {
  const realWs = globalThis.WebSocket;
  const realWarn = console.warn;
  FakeWebSocket.instances = [];
  (globalThis as { WebSocket: unknown }).WebSocket = FakeWebSocket;
  let warns = 0;
  console.warn = () => {
    warns += 1;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });

  try {
    const pushes: DepthPush[] = [];
    const release = holdDepth('SOLUSDT', (p) => pushes.push(p));

    assert.equal(FakeWebSocket.instances.length, 1);
    const ws1 = FakeWebSocket.instances[0]!;
    ws1.emitOpen();

    // Ping every 5s.
    t.mock.timers.tick(5_000);
    assert.equal(ws1.sent.filter((m) => m === 'ping').length, 1);
    t.mock.timers.tick(5_000);
    assert.equal(ws1.sent.filter((m) => m === 'ping').length, 2);

    // 30s total silence from open -> closes socket and schedules 1s reconnect.
    t.mock.timers.tick(20_000);
    assert.equal(ws1.closedCount, 1);
    assert.equal(warns, 1);
    assert.equal(FakeWebSocket.instances.length, 1);

    t.mock.timers.tick(1_000);
    assert.equal(FakeWebSocket.instances.length, 2);

    // Drop again before a good frame -> backoff doubles to 2s, no extra warn in same burst.
    const ws2 = FakeWebSocket.instances[1]!;
    ws2.close();
    assert.equal(warns, 1);
    t.mock.timers.tick(1_500);
    assert.equal(FakeWebSocket.instances.length, 2);
    t.mock.timers.tick(500);
    assert.equal(FakeWebSocket.instances.length, 3);

    // Good frame resets backoff to 1s (plain text JSON works synchronously through microtask).
    const ws3 = FakeWebSocket.instances[2]!;
    ws3.emitOpen();
    ws3.emitMessage(
      JSON.stringify({
        channel: 'heatmapV5',
        data: [1796829521, [[150, 10]], [[151, 12]]],
        params: { symbol: 'Binance_SOLUSDT#HD#heatmapV5', channel: 'heatmapV5' },
      }),
    );
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(pushes.length, 1);

    // Next drop should reconnect after 1s again (backoff reset) and emit 1 warn for new burst.
    ws3.close();
    assert.equal(warns, 2);
    t.mock.timers.tick(1_000);
    assert.equal(FakeWebSocket.instances.length, 4);

    release();
    assert.equal(FakeWebSocket.instances[3]!.closedCount, 1);
  } finally {
    t.mock.timers.reset();
    console.warn = realWarn;
    (globalThis as { WebSocket: unknown }).WebSocket = realWs;
  }
});
