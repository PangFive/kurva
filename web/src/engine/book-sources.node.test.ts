/**
 * U85 behaviour tests (`node:test`):
 * - the live book's reach is what it holds whole, not its farthest change;
 * - a chart off Binance perp says whose book its heatmap and walls are;
 * - an open-interest tail summing other exchanges is dropped and the series asked for again;
 * - a liquidation heatmap answering `ok:false` keeps the levels drawn for the same chart.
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

// Channels the imported modules open would keep the process alive.
const channels: BroadcastChannel[] = [];
const Channel = globalThis.BroadcastChannel;
globalThis.BroadcastChannel = class extends Channel {
  constructor(name: string) {
    super(name);
    channels.push(this);
  }
};
after(() => {
  for (const channel of channels) channel.close();
});

// The gex settings reach the workspace store, which listens for the page going away.
globalThis.addEventListener ??= () => {};

const { Book } = await import('../lib/orderflow.ts');
const { bookSourceOf } = await import('../lib/book-depth-stream.ts');
const { OpenInterestFeed } = await import('./open-interest.ts');
const { StudyFeeds } = await import('./feeds.ts');

const flush = async () => {
  for (let i = 0; i < 5; i++) await new Promise<void>((r) => setImmediate(r));
};

test('U85: a snapshot reaching 0.6% plus one change at -5% still reaches 0.6%', () => {
  const snapshot = {
    bids: [[99_999, 1], [99_400, 1]] as [number, number][],
    asks: [[100_001, 1], [100_600, 1]] as [number, number][],
    last: 1,
  };
  const partial = new Book(undefined, true);
  partial.reset(snapshot);
  assert.ok(Math.abs(partial.reach() - 0.006) < 1e-12, `got ${partial.reach()}`);
  partial.apply({ bids: [[95_000, 3]], asks: [], last: 2 }, 1_000);
  assert.ok(Math.abs(partial.reach() - 0.006) < 1e-12, `got ${partial.reach()}`);
  // Both sides far: still the snapshot's.
  partial.apply({ bids: [], asks: [[105_000, 3]], last: 3 }, 1_001);
  assert.ok(Math.abs(partial.reach() - 0.006) < 1e-12, `got ${partial.reach()}`);
  // Levels gone from inside the snapshot shorten it.
  partial.apply({ bids: [[99_400, 0], [95_000, 0]], asks: [], last: 4 }, 1_002);
  assert.ok(partial.reach() < 0.001, `got ${partial.reach()}`);

  // A venue that keeps its whole window by changes is read as far as it now goes.
  const whole = new Book();
  whole.reset(snapshot);
  whole.apply({ bids: [[95_000, 3]], asks: [[105_000, 3]], last: 2 }, 1_000);
  assert.ok(Math.abs(whole.reach() - 0.05) < 1e-12, `got ${whole.reach()}`);
});

test('U85: a Bybit chart carries the walls source label; Binance perp and the all-exchange heatmap do not', () => {
  const studies = 'ema:50,bookheat:0:1:0:1:1';
  assert.equal(bookSourceOf('bybit-perp:BTCUSDT', studies), 'Binance perp');
  assert.equal(bookSourceOf('binance-spot:BTCUSDT', studies), 'Binance perp');
  assert.equal(bookSourceOf('okx-perp:BTCUSDT', 'cgbookheat'), 'Binance perp');
  assert.equal(bookSourceOf('binance-perp:BTCUSDT', studies), undefined);
  assert.equal(bookSourceOf('bybit-perp:BTCUSDT', 'ema:50'), undefined);
  assert.equal(bookSourceOf('bybit-perp:BTCUSDT', 'bookheat:0:1:0:1:1:0:0:0:1'), undefined, 'aggregated mode');
  assert.equal(bookSourceOf('bybit-perp:BTCUSDT', studies, new Set(['bookheat:0:1:0:1:1'])), undefined, 'hidden');
});

test('U85: an open-interest tail from other exchanges is dropped and the series refetched from its start', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval', 'Date'], now: Date.UTC(2026, 0, 2) });
  const realFetch = globalThis.fetch;
  const HOUR = 3_600_000;
  const first = Date.UTC(2026, 0, 1);
  const series = (venues: string[], times: number[], value: number) => ({
    time: times, open: times.map(() => value), high: times.map(() => value), low: times.map(() => value), close: times.map(() => value), venues,
  });
  const answers = [
    series(['binance-usdt', 'bybit-usdt'], [first, first + HOUR], 120),
    // One venue failed on the refresh: a false -17% if merged.
    series(['binance-usdt'], [first + HOUR, first + 2 * HOUR], 100),
    // The whole series asked again.
    series(['binance-usdt'], [first, first + HOUR, first + 2 * HOUR], 100),
    // No exchange reached: what is held stays.
    series([], [], 0),
  ];
  const asked: number[] = [];
  globalThis.fetch = ((input: RequestInfo | URL) => {
    asked.push(Number(new URL(String(input), 'http://x').searchParams.get('from')));
    return Promise.resolve(new Response(JSON.stringify(answers[asked.length - 1]), { status: 200 }));
  }) as typeof fetch;
  const drawn: number[][] = [];
  const feed = new OpenInterestFeed((s) => drawn.push([...s.close]));
  try {
    feed.follow('BTC', HOUR, first, 3);
    await flush();
    t.mock.timers.tick(30_000);
    await flush();
    assert.deepEqual(asked, [first, first + HOUR, first]);
    assert.deepEqual(drawn, [[120, 120], [100, 100, 100]], 'the mixed tail was never drawn');
    t.mock.timers.tick(30_000);
    await flush();
    assert.equal(drawn.length, 2, 'an empty answer changes nothing');
  } finally {
    feed.stop();
    globalThis.fetch = realFetch;
  }
});

test('U85: a liquidation heatmap answering ok:false keeps the levels of the same chart only', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const realFetch = globalThis.fetch;
  let up = true;
  globalThis.fetch = (() =>
    Promise.resolve(
      new Response(
        JSON.stringify(
          up
            ? { ok: true, times: [1], prices: [100], step: 1, cells: [[0, 0, 5]] }
            : { ok: false, times: [], prices: [], step: 0, cells: [] },
        ),
        { status: 200 },
      ),
    )) as typeof fetch;
  const drawn: number[] = [];
  const engine = {
    set_external_series() {},
    set_liq_heatmap: (times: Float64Array) => void drawn.push(times.length),
    set_book_heatmap() {},
    set_book_heatmap_mids() {},
    set_gex() {},
    set_options_heatmap() {},
  };
  const feeds = new StudyFeeds(() => engine);
  try {
    feeds.follow('binance-perp:BTCUSDT', '1h', 'liqheat');
    await flush();
    assert.deepEqual(drawn, [1]);
    up = false;
    t.mock.timers.tick(30_000);
    await flush();
    assert.deepEqual(drawn, [1], 'the drawn levels stay');
    // Another market: the old levels are not left on it.
    feeds.follow('binance-perp:ETHUSDT', '1h', 'liqheat');
    await flush();
    assert.deepEqual(drawn, [1, 0]);
  } finally {
    feeds.stop();
    globalThis.fetch = realFetch;
  }
});
