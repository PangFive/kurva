/**
 * The Big traders study's history (`node:test`), `fetch` faked:
 * - a recorded venue and symbol is read from the server's recording, page by page, newest first;
 * - the feed is read only outside what the recording covers, and not at all where it covers the span;
 * - a market not recorded, or a venue the recorder lacks, is read from the feed as before.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    // The live trade stream is not under test, and its sockets' timers would keep the process alive.
    if (specifier === './orderflow') {
      return { url: 'data:text/javascript,export const listenPrints = () => () => {};', shortCircuit: true };
    }
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (specifier.startsWith('.')) {
        for (const ext of ['.ts', '.tsx', '/index.ts']) {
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

const { historyRows } = await import('./big-trades-feed.ts');

const START = Date.UTC(2026, 11, 15, 0, 0, 0);
const END = START + 3_600_000;
const row = (id: number, t: number, qty: number) => ({ id, turnoverTime: t, price: 100, baseVol: qty, side: 2, turnoverNumber: 1 });
/** The feed holds a trade a minute. */
const FEED = Array.from({ length: 61 }, (_, i) => row(i + 1, START + i * 60_000, 5));

let calls: URL[] = [];
/** The days the server says it holds, per kind. */
let KINDS: Record<string, { days: string[] }> = {};
/** The recorded pages, in the order asked for. */
let PAGES: { list: unknown[]; covered: [number, number][]; next: number | null }[] = [];

const json = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status }));
Object.assign(globalThis, {
  fetch(input: string) {
    const url = new URL(String(input), 'http://local.test');
    calls.push(url);
    if (url.pathname.startsWith('/data/rec/')) return json({ kinds: KINDS });
    if (url.pathname === '/api/recorded/large-trades') {
      const page = PAGES.shift();
      return page ? json({ ok: true, source: 'recorded', ...page }) : json({ ok: false, reason: 'not recorded' }, 404);
    }
    return json({ list: FEED });
  },
});

async function load(market: string, min = 0) {
  calls = [];
  const into = new Map<number, [number, number, number, number, number]>();
  await historyRows(market, START, END, min, into, () => true);
  return into;
}
const asked = (path: string) => calls.filter((c) => c.pathname === path);

test('recorded trades are used inside what the recording covers, and the feed only outside it', async () => {
  KINDS = { orders: { days: ['2026-12-15'] } };
  const from = START + 20 * 60_000;
  const to = START + 40 * 60_000;
  PAGES = [{ list: [row(-2, from + 1_000, 1), row(-3, to - 1_000, 2)], covered: [[from, to]], next: null }];
  const rows = await load('binance-perp:BTCUSDT');
  assert.equal(calls[0]!.pathname, '/data/rec/binance-perp/BTCUSDT/index.json');
  const recorded = asked('/api/recorded/large-trades')[0]!;
  assert.equal(recorded.searchParams.get('market'), 'binance-perp:BTCUSDT', 'the very venue and symbol');
  assert.equal(recorded.searchParams.get('from'), String(START));
  assert.equal(recorded.searchParams.get('minQty'), null);
  assert.deepEqual([...rows.keys()].filter((id) => id < 0), [-2, -3]);
  const feedTimes = [...rows].filter(([id]) => id > 0).map(([, r]) => r[0]);
  assert.ok(feedTimes.every((t) => t < from || t > to), 'no feed trade where the recording covers');
  assert.equal(feedTimes.length, FEED.length - 21);
});

test('a span the recording covers whole asks the feed nothing, paging back through the recording', async () => {
  KINDS = { trades: { days: ['2026-12-14', '2026-12-15'] } };
  const mid = START + 30 * 60_000;
  PAGES = [
    { list: [row(-5, mid, 3), row(-6, END - 1_000, 3)], covered: [[mid, END]], next: mid },
    { list: [row(-4, START + 1_000, 3), row(-5, mid, 3)], covered: [[START, mid]], next: null },
  ];
  const rows = await load('bybit-spot:BTCUSDT', 2);
  assert.equal(rows.size, 3, 'the trade sent twice is held once');
  const recorded = asked('/api/recorded/large-trades');
  assert.equal(recorded.length, 2);
  assert.equal(recorded[1]!.searchParams.get('to'), String(mid));
  assert.equal(recorded[0]!.searchParams.get('minQty'), '2', "the study's own floor");
  assert.equal(asked('/api/feeds/large-trades').length, 0);
});

test('a market not recorded is read from the feed, and a venue the recorder lacks is not even asked about', async () => {
  KINDS = { book: { days: ['2026-12-15'] } };
  PAGES = [];
  assert.equal((await load('binance-perp:ETHUSDT')).size, FEED.length);
  assert.equal(asked('/api/recorded/large-trades').length, 0);
  assert.equal(asked('/api/feeds/large-trades').length, 1);
  assert.equal((await load('okx-perp:BTCUSDT')).size, FEED.length);
  assert.deepEqual(calls.map((c) => c.pathname), ['/api/feeds/large-trades']);
});

test('a recorded read that fails leaves the whole span to the feed', async () => {
  KINDS = { orders: { days: ['2026-12-15'] } };
  PAGES = [];
  assert.equal((await load('binance-perp:BTCUSDT')).size, FEED.length);
});

test('trailing recorded coverage trims the feed endTime and reports progress after each page', async () => {
  KINDS = { trades: { days: ['2026-12-15'] } };
  const mid = START + 30 * 60_000;
  PAGES = [{ list: [row(-10, mid + 1_000, 25)], covered: [[mid, END]], next: null }];
  calls = [];
  const into = new Map<number, [number, number, number, number, number]>();
  const sizes: number[] = [];
  await historyRows('binance-perp:BTCUSDT', START, END, 20, into, () => true, () => sizes.push(into.size));
  assert.equal(sizes.length, 2, 'progress fires after the recorded page and again after the feed page');
  assert.equal(sizes[0], 1, 'recorded bubbles arrive before the feed finishes');
  assert.ok(sizes[1]! > 1);
  const feed = asked('/api/feeds/large-trades')[0]!;
  assert.equal(feed.searchParams.get('endTime'), String(Math.ceil((mid - 1) / 1000)), 'feed skips the covered tail');
});
