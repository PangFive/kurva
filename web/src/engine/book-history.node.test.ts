/**
 * Which history the liquidity heatmap draws (`node:test`), `fetch` faked:
 * - a recorded market's columns stand in place of the feed's, the feed fills the rest;
 * - an older page the recording wholly covers asks the feed nothing;
 * - a market with no recording is read from the feed alone, and asked once.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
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
            // next extension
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
Object.assign(globalThis, { addEventListener: () => {} });

const { StudyFeeds } = await import('./feeds.ts');
type Engine = import('./feeds.ts').EngineTargets;

const HOUR = 3_600_000;
const T = Date.UTC(2026, 0, 1);

/** A page in the histories' layout: the step, then `[time, one level at `price`]` columns. */
const page = (step: number, columns: [time: number, price: number][], headers: Record<string, string> = {}) =>
  new Response(Float64Array.from([step, ...columns.flatMap(([t, price]) => [t, 1, price, price, 5])]).buffer, {
    headers: { 'content-type': 'application/octet-stream', ...headers },
  });
const multiPage = (step: number, columns: [time: number, levels: [price: number, value: number][]][], headers: Record<string, string> = {}) =>
  new Response(
    Float64Array.from([
      step,
      ...columns.flatMap(([t, lvls]) => [t, lvls.length, lvls[0]?.[0] ?? 0, ...lvls.flat()]),
    ]).buffer,
    { headers: { 'content-type': 'application/octet-stream', ...headers } },
  );
const ownHeaders = (full = false, open = T + 10 * HOUR) => ({ 'x-book-interval-ms': String(HOUR), 'x-book-full': full ? '1' : '0', 'x-book-open': String(open) });

const flush = async () => {
  for (let i = 0; i < 10; i++) await new Promise<void>((r) => setImmediate(r));
};

/** What the engine was last handed: the step and each column's level price by time. */
function fakeEngine() {
  const held = { step: 0, cols: new Map<number, number>() };
  const engine: Engine = {
    set_external_series: () => {},
    set_liq_heatmap: () => {},
    set_gex: () => {},
    set_book_heatmap_mids: () => {},
    set_book_heatmap: (step, flat) => {
      held.step = step;
      held.cols = new Map();
      for (let i = 0; i + 1 < flat.length; i += 2 + flat[i + 1]! * 2) held.cols.set(flat[i]!, flat[i + 2]!);
    },
  };
  return { held, engine };
}

async function withFetch(answer: (url: URL) => Response, run: (urls: URL[]) => Promise<void>) {
  const urls: URL[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = ((input: string | URL) => {
    const url = new URL(String(input), 'http://local.test');
    urls.push(url);
    return Promise.resolve(answer(url));
  }) as typeof fetch;
  try {
    await run(urls);
  } finally {
    globalThis.fetch = real;
  }
}

const isOwn = (u: URL) => u.pathname === '/api/book-history';

test('a recorded market draws its own columns and the feed fills the rest', async () => {
  await withFetch(
    (u) =>
      isOwn(u)
        ? page(20, [[T + HOUR, 2000], [T + 2 * HOUR, 2020]], ownHeaders())
        : page(10, [[T, 1000], [T + HOUR, 1010], [T + 3 * HOUR, 1030]]),
    async (urls) => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('bybit-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        const own = urls.find(isOwn)!;
        assert.equal(own.searchParams.get('market'), 'bybit-perp:BTCUSDT');
        assert.equal(own.searchParams.get('interval'), '1h');
        assert.deepEqual(
          [...held.cols].sort((a, b) => a[0] - b[0]),
          [[T, 1000], [T + HOUR, 2000], [T + 2 * HOUR, 2020], [T + 3 * HOUR, 1030]],
        );
        assert.equal(held.step, 20, 'the wider of the two rows');
        assert.equal(feeds.bookMeta().source, 'own+feed');
      } finally {
        feeds.stop();
      }
    },
  );
});

test('the column still filling stays the feed\'s; an older page wholly recorded asks the feed nothing', async () => {
  await withFetch(
    (u) => {
      const older = u.searchParams.has('end');
      if (!isOwn(u)) return page(20, [[T + 10 * HOUR, 1000]]);
      // Far enough back that the chart's edge is not within reach of it: one older page.
      return older ? page(20, [[T - 30 * HOUR, 2000]], ownHeaders(true)) : page(20, [[T + 9 * HOUR, 2090], [T + 10 * HOUR, 2100]], ownHeaders());
    },
    async (urls) => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('binance-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        assert.equal(held.cols.get(T + 10 * HOUR), 1000);
        assert.equal(held.cols.get(T + 9 * HOUR), 2090);
        urls.length = 0;
        feeds.visibleFrom(T + 9 * HOUR);
        await flush();
        assert.equal(held.cols.get(T - 30 * HOUR), 2000);
        assert.equal(urls.length, 1, 'the recording alone is asked');
        assert.equal(urls[0]!.searchParams.get('end'), String(T + 9 * HOUR - 1));
        // A wholly recorded page that brings nothing older ends the paging instead of asking again.
        urls.length = 0;
        feeds.visibleFrom(T - 30 * HOUR);
        await flush();
        assert.equal(urls.length, 1);
      } finally {
        feeds.stop();
      }
    },
  );
});

test('a market with no recording is read from the feed alone, and asked for one once', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  await withFetch(
    (u) =>
      isOwn(u)
        ? new Response(JSON.stringify({ ok: false, reason: 'not recorded' }), { status: 404 })
        : page(10, [[T + 1, 1000]]),
    async (urls) => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('bybit-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        assert.deepEqual([...held.cols], [[T + 1, 1000]], 'the feed\'s own times, untouched');
        assert.equal(held.step, 10);
        assert.equal(feeds.bookMeta().source, 'feed');
        t.mock.timers.tick(5_000);
        await flush();
        assert.equal(urls.filter(isOwn).length, 1);
        assert.equal(urls.filter((u) => !isOwn(u)).length, 2);
      } finally {
        feeds.stop();
      }
    },
  );
});

test('the aggregated heatmap and a venue the server cannot record ask for no recording', async () => {
  await withFetch(
    () => page(10, [[T, 1000]]),
    async (urls) => {
      for (const [market, studies] of [
        ['okx-perp:BTCUSDT', 'bookheat'],
        ['bybit-perp:BTCUSDT', 'bookheat:0:1:0:1:1:0:0:0:1'],
      ] as const) {
        const feeds = new StudyFeeds(() => null);
        feeds.follow(market, '1h', studies);
        await flush();
        feeds.stop();
      }
      assert.equal(urls.length, 2);
      assert.equal(urls.filter(isOwn).length, 0);
    },
  );
});

test('stop() forgets which source the columns came from', async () => {
  await withFetch(
    () => page(10, [[T, 1000]]),
    async () => {
      const { engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('okx-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        assert.equal(feeds.bookMeta().source, 'feed');
        feeds.stop();
        assert.equal(feeds.bookMeta().source, undefined);
      } finally {
        feeds.stop();
      }
    },
  );
});

test('a narrow recording does not overwrite a wide feed column, and falls back when feed is absent', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let feedDown = false;
  await withFetch(
    (u) => {
      if (isOwn(u)) {
        // Narrow ±$125 recording around mid, while feed spans $42,500.
        return multiPage(
          2,
          [
            [T + HOUR, [[42_500, 10], [42_750, 10]]],
            [T + 2 * HOUR, [[42_520, 10], [42_770, 10]]],
          ],
          ownHeaders(true, T + 10 * HOUR),
        );
      }
      if (feedDown) return new Response('unavailable', { status: 503 });
      return multiPage(10, [
        [T, [[21_500, 5], [64_000, 5]]],
        [T + HOUR, [[21_500, 5], [64_000, 5]]],
      ]);
    },
    async () => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('binance-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        // T + HOUR has wide feed: narrow recording does NOT overwrite it.
        assert.equal(held.cols.get(T + HOUR), 21_500);
        // T + 2*HOUR has no feed column: narrow recording fills it as fallback.
        assert.equal(held.cols.get(T + 2 * HOUR), 42_520);
        assert.equal(feeds.bookMeta().source, 'own+feed');

        // On an older page where own claims full=1, narrow own still lets the feed be fetched.
        feeds.visibleFrom(T);
        await flush();
        assert.equal(held.cols.get(T), 21_500);
      } finally {
        feeds.stop();
      }
    },
  );
});

test('a wide feed column arriving later replaces an earlier narrow recording', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let feedAvailable = false;
  await withFetch(
    (u) => {
      if (isOwn(u)) {
        return multiPage(2, [[T + HOUR, [[42_500, 10], [42_750, 10]]]], ownHeaders(false, T + 10 * HOUR));
      }
      if (!feedAvailable) return new Response('unavailable', { status: 503 });
      return multiPage(10, [[T + HOUR, [[21_500, 5], [64_000, 5]]]]);
    },
    async () => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('binance-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        assert.equal(held.cols.get(T + HOUR), 42_500);
        assert.equal(feeds.bookMeta().source, 'own');

        feedAvailable = true;
        t.mock.timers.tick(5_000);
        await flush();
        assert.equal(held.cols.get(T + HOUR), 21_500);
        assert.equal(feeds.bookMeta().source, 'feed');
      } finally {
        feeds.stop();
      }
    },
  );
});

test('when initial feed fails while own succeeds, retry requests full limit=300 instead of 4-bar tail', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let feedAvailable = false;
  await withFetch(
    (u) => {
      if (isOwn(u)) {
        return multiPage(
          2,
          [
            [T + HOUR, [[42_500, 10], [42_750, 10]]],
            [T + 2 * HOUR, [[42_520, 10], [42_770, 10]]],
          ],
          ownHeaders(false, T + 10 * HOUR),
        );
      }
      if (!feedAvailable) return new Response('unavailable', { status: 503 });
      return multiPage(10, [
        [T + HOUR, [[21_500, 5], [64_000, 5]]],
        [T + 2 * HOUR, [[21_500, 5], [64_000, 5]]],
      ]);
    },
    async (urls) => {
      const { held, engine } = fakeEngine();
      const feeds = new StudyFeeds(() => engine);
      try {
        feeds.follow('binance-perp:BTCUSDT', '1h', 'bookheat');
        await flush();
        assert.equal(feeds.bookMeta().source, 'own');

        feedAvailable = true;
        urls.length = 0;
        t.mock.timers.tick(5_000);
        await flush();
        const retryFeed = urls.find((u) => !isOwn(u))!;
        assert.equal(retryFeed.searchParams.get('limit'), '300', 'retries full 300-bar page, not 4-bar tail');
        assert.equal(held.cols.get(T + HOUR), 21_500);
        assert.equal(held.cols.get(T + 2 * HOUR), 21_500);

        // Once the full page has landed, subsequent 5s refreshes use the lightweight 4-bar tail.
        urls.length = 0;
        t.mock.timers.tick(5_000);
        await flush();
        const tailFeed = urls.find((u) => !isOwn(u))!;
        assert.equal(tailFeed.searchParams.get('limit'), '4');
      } finally {
        feeds.stop();
      }
    },
  );
});

test('fast own renders progressively while slow feed downloads, and 30s refresh does not abort slow feed', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let resolveFeed!: (r: Response) => void;
  let feedAborted = false;
  const real = globalThis.fetch;
  globalThis.fetch = ((input: string | URL, init?: RequestInit) => {
    const url = new URL(String(input), 'http://local.test');
    if (isOwn(url)) {
      return Promise.resolve(
        multiPage(2, [[T + HOUR, [[42_500, 10], [42_750, 10]]]], ownHeaders(false, T + 10 * HOUR)),
      );
    }
    return new Promise<Response>((resolve, reject) => {
      init?.signal?.addEventListener('abort', () => {
        feedAborted = true;
        reject(new DOMException('aborted', 'AbortError'));
      });
      resolveFeed = resolve;
    });
  }) as typeof fetch;
  try {
    const { held, engine } = fakeEngine();
    const feeds = new StudyFeeds(() => engine);
    try {
      feeds.follow('binance-perp:BTCUSDT', '1h', 'bookheat');
      await flush();
      // Own arrived immediately without waiting for slow feed.
      assert.equal(held.cols.get(T + HOUR), 42_500);
      assert.equal(feeds.bookMeta().source, 'own');

      // 30s study refresh fires while slow feed is still downloading: must NOT abort it.
      t.mock.timers.tick(30_000);
      await flush();
      assert.equal(feedAborted, false, 'slow initial feed is not aborted by 30s study refresh');

      // Slow feed completes and upgrades narrow own column.
      resolveFeed(multiPage(10, [[T + HOUR, [[21_500, 5], [64_000, 5]]]]));
      await flush();
      assert.equal(held.cols.get(T + HOUR), 21_500);
      assert.equal(feeds.bookMeta().source, 'feed');
    } finally {
      feeds.stop();
    }
  } finally {
    globalThis.fetch = real;
  }
});

test('visibleFrom recorded before initial page finishes triggers older pagination automatically', async () => {
  let resolveInitial!: (r: Response) => void;
  const urls: URL[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = ((input: string | URL) => {
    const url = new URL(String(input), 'http://local.test');
    urls.push(url);
    if (url.searchParams.has('end')) {
      return Promise.resolve(page(10, [[T - 40 * HOUR, 900]]));
    }
    return new Promise<Response>((resolve) => {
      resolveInitial = resolve;
    });
  }) as typeof fetch;
  try {
    const { held, engine } = fakeEngine();
    const feeds = new StudyFeeds(() => engine);
    try {
      feeds.follow('okx-perp:BTCUSDT', '1h', 'bookheat');
      // Viewport left edge arrives before the initial heatmap page resolves.
      feeds.visibleFrom(T);
      await flush();
      assert.equal(urls.length, 1);

      resolveInitial(page(10, [[T + HOUR, 1000], [T + 2 * HOUR, 1020]]));
      await flush();
      assert.ok(urls.some((u) => u.searchParams.has('end')), 'older page fetched automatically once initial page lands');
      assert.equal(held.cols.get(T - 40 * HOUR), 900);
    } finally {
      feeds.stop();
    }
  } finally {
    globalThis.fetch = real;
  }
});
