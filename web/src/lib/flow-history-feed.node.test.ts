/**
 * The order-flow history feed's page (`node:test`), `fetch` faked:
 * - only the four perpetual venues the feed carries have an instrument; spot and the rest get none, never Binance's;
 * - a venue the feed carries builds its footprint with the recorder off; one it lacks does not;
 * - paging reaches a session's start (the oldest page asked for until the start is covered);
 * - a reconnect gap makes the next `ensure` read the latest page again (`fresh=1`), and a read that failed is read again;
 * - a venue without history asks nothing at all;
 * - an older page that failed is not the end of history: only a real end (`ok:true`, no bars) or a venue the feed lacks stops the paging;
 * - a failure is retried after a wait that doubles to a minute, and a success clears it;
 * - the bars held are capped (`MAX_HISTORY_BARS`), the oldest let go, no older page asked for past it;
 * - the feed's newest (forming) row is left out and the tape joins at its open, so no trade counts twice;
 * - a fixed-range profile drawn wholly off the screen's left edge is not paged for;
 * - a pair the server records: whole recorded bars take the feed's place, partial ones only fill, a venue
 *   the feed lacks shows the recording alone, and a pair not recorded reads the feed as before.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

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

const {
  browserFootprintWanted,
  CAP_EVICT_TO,
  CLOSE_SETTLE_MS,
  FlowHistoryFeed,
  LAG_RECHECK_MS,
  MAX_HISTORY_BARS,
  MAX_HISTORY_LEVELS,
  orderflowInstrument,
  profileNeedBeforeMs,
  RETRY_BASE_MS,
  RETRY_MAX_MS,
  sessionPeriodStartMs,
} = await import('./flow-history-feed.ts');

const STEP = 300_000; // 5m bars
const NOW = Date.UTC(2026, 11, 15, 12, 0, 0);
const NEWEST = Math.floor(NOW / STEP) * STEP;
let PAGE_BARS = 100;
/** The price levels in each bar the fake feed holds. */
let LEVELS_PER_BAR = 1;
/** The open of the newest row the fake feed holds (the bar it is in, or one it lags behind). */
let FEED_NEWEST = NEWEST;
/** Levels in the bar opening at `t`, where a test needs bars that differ between two reads. */
let LEVELS_OF: ((t: number) => number) | null = null;
/** The `at` the server says the page was read at (ms), where a test needs the page older than the ask. */
let FEED_AT: (() => number) | null = null;

type Call = { url: URL };
const calls: Call[] = [];
let failNext = 0;
/** A scripted answer for the older pages (a request with `endTime`), else the feed holds every bar. */
let olderAnswer: (() => unknown) | null = null;

/** The server's recording, where a test has one: the day it starts, its bars, and which of them are partial. */
let REC: { day: string; bars: () => { t: number; levels: number[][] }[]; partial: number[] } | null = null;
/** The probes and recorded reads, kept apart from the feed's calls. */
const recCalls: URL[] = [];

function fakeRecording(url: URL): Response | null {
  if (url.pathname.startsWith('/data/rec/')) {
    recCalls.push(url);
    return new Response(JSON.stringify({ kinds: REC ? { trades: { days: [REC.day] } } : {} }), { status: 200 });
  }
  if (url.pathname !== '/api/recorded/orderflow') return null;
  recCalls.push(url);
  const from = Number(url.searchParams.get('from'));
  const to = Number(url.searchParams.get('to') ?? Infinity);
  const bars = (REC?.bars() ?? []).filter((b) => b.t >= from && b.t <= to);
  return new Response(JSON.stringify({ ok: true, source: 'recorded', step: 1, at: Date.now(), bars, partial: REC?.partial ?? [], next: null }), { status: 200 });
}

/** A feed holding every 5m bar back to the epoch: a page ends at `endTime` (seconds) and holds up to 100 bars. */
function fakeFeed(input: string | URL): Promise<Response> {
  const url = new URL(String(input), 'http://local.test');
  const recording = fakeRecording(url);
  if (recording) return Promise.resolve(recording);
  calls.push({ url });
  if (failNext > 0) {
    failNext -= 1;
    return Promise.resolve(new Response(JSON.stringify({ ok: false, bars: [] }), { status: 200 }));
  }
  const end = url.searchParams.get('endTime');
  if (end && olderAnswer) return Promise.resolve(new Response(JSON.stringify(olderAnswer()), { status: 200 }));
  const lastT = end ? Math.floor((Number(end) * 1000 - 1) / STEP) * STEP : FEED_NEWEST;
  const bars = [];
  for (let i = PAGE_BARS - 1; i >= 0; i--) {
    const levels = [];
    const t = lastT - i * STEP;
    const n = LEVELS_OF ? LEVELS_OF(t) : LEVELS_PER_BAR;
    for (let k = 0; k < n; k++) levels.push([100 + k, 101 + k, 1, 2, 100, 202, 1, 1]);
    bars.push({ t, levels });
  }
  const at = FEED_AT ? { at: FEED_AT() } : {};
  return Promise.resolve(new Response(JSON.stringify({ ok: true, instrument: 'Bybit_BTCUSDT', ...at, bars }), { status: 200 }));
}
Object.assign(globalThis, { fetch: fakeFeed });

const reset = () => {
  calls.length = 0;
  failNext = 0;
  olderAnswer = null;
  PAGE_BARS = 100;
  LEVELS_PER_BAR = 1;
  FEED_NEWEST = NEWEST;
  LEVELS_OF = null;
  FEED_AT = null;
  REC = null;
  recCalls.length = 0;
};
/** The count of changes the pack has been made from (private: a test reads it to see a re-read changed nothing). */
const versionOf = (feed: InstanceType<typeof FlowHistoryFeed>) => (feed as unknown as { version: number }).version;
const UPSTREAM = { ok: false, reason: 'upstream', error: 'the data feed did not answer', bars: [] };
const olderCalls = () => calls.filter((c) => c.url.searchParams.get('endTime') !== null).length;

test('only Binance, Bybit, OKX and Gate perpetuals have an order-flow instrument', () => {
  assert.equal(orderflowInstrument('binance-perp:BTCUSDT'), 'Binance_BTCUSDT');
  assert.equal(orderflowInstrument('bybit-perp:BTCUSDT'), 'Bybit_BTCUSDT');
  assert.equal(orderflowInstrument('okx-perp:BTCUSDT'), 'OKX_BTC-USDT-SWAP');
  assert.equal(orderflowInstrument('gate-perp:BTCUSDT'), 'Gate_BTC_USDT');
  for (const m of ['binance-spot:BTCUSDT', 'hyperliquid-perp:BTC', 'bitget-perp:BTCUSDT', 'bybit-spot:BTCUSDT', 'okx-spot:BTCUSDT', 'aster-perp:BTCUSDT']) {
    assert.equal(orderflowInstrument(m), null, `${m} must not get an instrument (never Binance's)`);
  }
});

test('OKX and Gate are read for their USDT contract only: another quote has no instrument, and asks nothing', async () => {
  reset();
  assert.equal(orderflowInstrument('okx-perp:BTCUSDT'), 'OKX_BTC-USDT-SWAP');
  assert.equal(orderflowInstrument('gate-perp:BTC_USDT'), 'Gate_BTC_USDT');
  for (const m of ['okx-perp:BTCUSDC', 'okx-perp:BTCUSD', 'okx-perp:ETHUSDC', 'gate-perp:BTC_USDC', 'gate-perp:BTC_USD', 'gate-perp:BTCUSDC', 'okx-perp:USDT']) {
    assert.equal(orderflowInstrument(m), null, `${m} must not read the USDT contract`);
  }
  // Binance and Bybit name the exact contract, whatever its quote.
  assert.equal(orderflowInstrument('binance-perp:BTCUSDC'), 'Binance_BTCUSDC');
  assert.equal(orderflowInstrument('bybit-perp:BTCPERP'), 'Bybit_BTCPERP');
  const feed = new FlowHistoryFeed();
  assert.equal(await feed.ensure('okx-perp:BTCUSDC', '5m'), false);
  assert.equal(calls.length, 0, 'nothing is asked of the server for a contract the feed lacks');
  assert.equal(feed.hasHistory(), false);
  assert.equal(browserFootprintWanted({ market: 'okx-perp:BTCUSDC', serverRecorded: false, recorderOn: false, recordable: true }), false);
});

test('with the recorder off, a venue the feed carries still builds its footprint; one it lacks does not', () => {
  const base = { serverRecorded: false, recordable: true };
  assert.equal(browserFootprintWanted({ ...base, market: 'bybit-perp:BTCUSDT', recorderOn: false }), true, 'history without a recorder');
  assert.equal(browserFootprintWanted({ ...base, market: 'binance-spot:BTCUSDT', recorderOn: false }), false, 'no history, nothing recorded');
  assert.equal(browserFootprintWanted({ ...base, market: 'binance-spot:BTCUSDT', recorderOn: true }), true, 'recorded live from page load');
  assert.equal(browserFootprintWanted({ ...base, market: 'bybit-perp:BTCUSDT', recorderOn: true, serverRecorded: true }), false, "the server's recording is read instead");
  assert.equal(browserFootprintWanted({ ...base, market: 'bybit-perp:BTCUSDT', recorderOn: true, recordable: false }), false);
});

test('paging goes back until the start of the session asked for is covered', async () => {
  reset();
  const feed = new FlowHistoryFeed();
  const market = 'bybit-perp:BTCUSDT';
  const sessionStart = sessionPeriodStartMs(0, 3, NOW); // the start of the day before yesterday
  assert.ok(sessionStart < NEWEST - 2 * PAGE_BARS * STEP, 'the session reaches back over several pages');
  const added = await feed.ensure(market, '5m', sessionStart);
  assert.equal(added, true);
  assert.ok(feed.oldestTime() <= sessionStart, `oldest ${new Date(feed.oldestTime()).toISOString()} reaches ${new Date(sessionStart).toISOString()}`);
  // The latest page, then one older page each, until covered.
  const pages = Math.ceil((NEWEST - sessionStart) / (PAGE_BARS * STEP));
  assert.ok(calls.length >= 2 && calls.length <= pages + 2, `${calls.length} calls for ~${pages} pages`);
  assert.equal(calls[0]!.url.searchParams.get('market'), market, 'the chart\'s own market is asked for');
  assert.equal(calls[0]!.url.searchParams.get('endTime'), null, 'the first page is the latest');
  for (const c of calls.slice(1)) assert.ok(Number(c.url.searchParams.get('endTime')) > 0, 'older pages carry endTime');
  // Covered: asking again for the same start reads nothing.
  const before = calls.length;
  await feed.ensure(market, '5m', sessionStart);
  assert.equal(calls.length, before);
});

test('a venue without history asks nothing and has nothing older', async () => {
  reset();
  const feed = new FlowHistoryFeed();
  assert.equal(await feed.ensure('binance-spot:BTCUSDT', '5m', NEWEST - 10 * 86_400_000), false);
  assert.equal(await feed.ensure('hyperliquid-perp:BTC', '5m'), false);
  assert.equal(calls.length, 0);
  assert.equal(feed.hasHistory(), false);
});

test('a gap makes the next read fetch the latest page again, past the server cache', async () => {
  reset();
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  const market = 'okx-perp:BTCUSDT';
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 1);
  assert.equal(calls[0]!.url.searchParams.get('fresh'), null);
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 1, 'the latest page is held');
  feed.onGap();
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 2, 'refetched after the gap');
  assert.equal(calls[1]!.url.searchParams.get('fresh'), '1');
  assert.equal(calls[1]!.url.searchParams.get('since'), null, 'a gap has no moment to wait for: the server\'s minimum age answers it');
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 2, 'held again');
});

test('a latest page that failed is read again once the wait is over, not before', async () => {
  reset();
  const feed = new FlowHistoryFeed();
  let now = NEWEST + 1_000;
  feed.clock = () => now;
  failNext = 1;
  assert.equal(await feed.ensure('gate-perp:BTCUSDT', '5m'), false);
  assert.equal(feed.hasHistory(), false);
  assert.equal(await feed.ensure('gate-perp:BTCUSDT', '5m'), false, 'inside the wait nothing is asked');
  assert.equal(calls.length, 1);
  now += RETRY_BASE_MS;
  assert.equal(await feed.ensure('gate-perp:BTCUSDT', '5m'), true);
  assert.equal(calls.length, 2);
  assert.equal(feed.hasHistory(), true);
});

test('with the feed down, a page ticking every second asks it about six times in a minute: the latest page and a gap re-read wait too', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  // The latest page never held: the 1 s tick of a chart whose recording has given nothing yet.
  const cold = new FlowHistoryFeed();
  let now = NEWEST + 1_000;
  cold.clock = () => now;
  failNext = 1_000;
  for (let t = 0; t < 60_000; t += 1_000) {
    await cold.ensure(market, '5m');
    now += 1_000;
  }
  assert.ok(calls.length >= 4 && calls.length <= 7, `${calls.length} requests in a minute with nothing held`);
  // A page that was read, then lost its link: `onGap` clears the latest page, the next read is `fresh=1`, and it waits as well.
  reset();
  const gapped = new FlowHistoryFeed();
  now = NEWEST + 1_000;
  gapped.clock = () => now;
  await gapped.ensure(market, '5m');
  assert.equal(calls.length, 1);
  failNext = 1_000;
  gapped.onGap();
  for (let t = 0; t < 60_000; t += 1_000) {
    await gapped.ensure(market, '5m');
    now += 1_000;
  }
  assert.ok(calls.length - 1 >= 4 && calls.length - 1 <= 7, `${calls.length - 1} requests in a minute after a gap`);
  assert.ok(calls.slice(1).every((c) => c.url.searchParams.get('fresh') === '1'), 'every re-read after the gap is fresh');
  // The feed back: the next read after the wait lands.
  failNext = 0;
  now += RETRY_MAX_MS;
  const before = calls.length;
  await gapped.ensure(market, '5m');
  assert.equal(calls.length, before + 1, 'the read after the wait is made');
  assert.equal(gapped.retryInMs(), 0, 'and lands (the same rows as held: no change, so no new bars)');
});

test('the history needed reaches the earliest of the screen, session studies, TPO split and fixed-range profiles', () => {
  const day = 86_400_000;
  const today = Math.floor(NOW / day) * day;
  const need = (o: Partial<Parameters<typeof profileNeedBeforeMs>[0]>) => profileNeedBeforeMs({ studies: '', hidden: '', nowMs: NOW, ...o });
  assert.equal(need({}), undefined);
  assert.equal(need({ visibleFromMs: today - 2 * day }), today - 2 * day);
  // Three daily sessions: today and the two before.
  assert.equal(need({ studies: 'sessiontpo:0:3' }), today - 2 * day);
  assert.equal(need({ studies: 'sessiontpo:0:3', hidden: 'sessiontpo:0:3' }), undefined, 'a hidden study needs nothing');
  assert.equal(need({ studies: 'sessiontpo:0:3', visibleFromMs: today - 5 * day }), today - 5 * day, 'the screen reaches further');
  const screen = today - 2 * day;
  assert.equal(need({ visibleFromMs: screen, vprofiles: [[today - 9 * day, today - 1 * day]] }), today - 9 * day, 'a profile reaching into the screen');
  assert.equal(need({ visibleFromMs: screen, vprofiles: [[today - 9 * day, today - 3 * day]] }), screen, 'a profile wholly off to the left waits for a scroll');
  assert.equal(need({ visibleFromMs: screen, vprofiles: [[today - 90 * day, today - 80 * day], [today - 6 * day, today]] }), today - 6 * day, 'only the one on screen counts');
  assert.equal(need({ vprofiles: [[today - 9 * day, today - 1 * day]] }), undefined, 'with the screen unknown none is known to be on it');
});

test('an older page that failed is not the end of history: only a real end or a venue the feed lacks stops the paging', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const old = NEWEST - 30 * 86_400_000;
  const feed = new FlowHistoryFeed();
  let now = 1_000_000;
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  olderAnswer = () => UPSTREAM;
  assert.equal(await feed.ensure(market, '5m', old), false);
  assert.equal(feed.isExhausted(), false, 'a failure is not an end');
  assert.equal(feed.needsOlder(old), false, 'but it waits before trying again');
  now += RETRY_BASE_MS;
  assert.equal(feed.needsOlder(old), true, 'and asks again once the wait is over');
  olderAnswer = null;
  assert.equal(await feed.ensure(market, '5m', old), true, 'the next try reads the older pages');
  // The feed answering with nothing is its real start.
  const end = new FlowHistoryFeed();
  await end.ensure(market, '5m');
  olderAnswer = () => ({ ok: true, end: true, bars: [] });
  await end.ensure(market, '5m', old);
  assert.equal(end.isExhausted(), true);
  assert.equal(end.needsOlder(old), false);
  // A venue the feed lacks, said by the server, is final too.
  const lacks = new FlowHistoryFeed();
  await lacks.ensure(market, '5m');
  olderAnswer = () => ({ ok: false, reason: 'no history for this venue', bars: [] });
  await lacks.ensure(market, '5m', old);
  assert.equal(lacks.isExhausted(), true);
  // A plain HTTP failure is a failure, not an end.
  const http = new FlowHistoryFeed();
  http.clock = () => now;
  await http.ensure(market, '5m');
  const real = globalThis.fetch;
  Object.assign(globalThis, { fetch: () => Promise.resolve(new Response('bad gateway', { status: 502 })) });
  await http.ensure(market, '5m', old);
  Object.assign(globalThis, { fetch: real });
  assert.equal(http.isExhausted(), false);
  assert.ok(http.retryInMs() > 0);
});

test('a failing read is retried after a wait doubling from 1.5 s to a minute, and a success clears it', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const old = NEWEST - 30 * 86_400_000;
  const feed = new FlowHistoryFeed();
  let now = 5_000_000;
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  olderAnswer = () => UPSTREAM;
  const waits: number[] = [];
  for (let i = 0; i < 9; i++) {
    now += feed.retryInMs();
    assert.equal(feed.needsOlder(old), true);
    await feed.ensure(market, '5m', old);
    waits.push(feed.retryInMs());
  }
  assert.deepEqual(waits, [1500, 3000, 6000, 12000, 24000, 48000, RETRY_MAX_MS, RETRY_MAX_MS, RETRY_MAX_MS]);
  // Inside the wait an ensure asks for nothing older.
  const before = calls.length;
  await feed.ensure(market, '5m', old);
  assert.equal(calls.length, before);
  // A success clears the count.
  olderAnswer = null;
  now += feed.retryInMs();
  await feed.ensure(market, '5m', old);
  assert.equal(feed.retryInMs(), 0);
});

test('the page polling every 1.5 s while the feed fails reaches the server a dozen times in ten minutes, not four hundred', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const old = NEWEST - 30 * 86_400_000;
  const feed = new FlowHistoryFeed();
  let now = 9_000_000;
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  olderAnswer = () => UPSTREAM;
  const start = calls.length;
  for (let t = 0; t < 600_000; t += 1500) {
    now += 1500;
    if (feed.needsOlder(old)) await feed.ensure(market, '5m', old);
  }
  const asked = calls.length - start;
  assert.ok(asked >= 8 && asked <= 20, `${asked} requests`);
});

test('the bars held are capped: the oldest go and no older page is asked for past it', async () => {
  reset();
  PAGE_BARS = 900; // not a divisor of the cap: the last page overshoots it
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  const old = NEWEST - 120 * 86_400_000; // 34 560 five-minute bars: more than the cap
  for (let i = 0; i < 12 && feed.needsOlder(old); i++) await feed.ensure(market, '5m', old);
  assert.equal(feed.isCapped(), true);
  assert.equal(feed.needsOlder(old), false, 'the cap ends the paging');
  const packed = feed.pack();
  // Over the cap the oldest go down to CAP_EVICT_TO of it, so the next bars have room before the head moves again.
  const kept = Math.floor(MAX_HISTORY_BARS * CAP_EVICT_TO);
  assert.ok(packed.count <= MAX_HISTORY_BARS && packed.count >= kept - 1, `${packed.count} bars held`);
  assert.ok(feed.oldestTime() > old, 'the oldest bars were let go, not the newest');
  assert.ok(olderCalls() <= Math.ceil(MAX_HISTORY_BARS / PAGE_BARS) + 1, `${olderCalls()} older pages`);
  const before = calls.length;
  await feed.ensure(market, '5m', old);
  assert.equal(calls.length, before, 'nothing more is asked for');
  // Time passes: new bars come in at the newest end and the oldest keep going.
  assert.equal(feed.joinAt(), NEWEST);
});

/** The bars' open times in a pack's flat. */
function packedTimes(flat: Float64Array): number[] {
  const out: number[] = [];
  for (let p = 0; p < flat.length; ) {
    out.push(flat[p]!);
    p += 5 + flat[p + 1]! * 7;
  }
  return out;
}

test("the feed's newest, forming row is left out and the tape joins at its open: no trade counts twice", async () => {
  reset();
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  await feed.ensure('bybit-perp:BTCUSDT', '5m');
  assert.equal(feed.joinAt(), NEWEST, 'the tape joins at the newest bar the feed has');
  const packed = feed.pack();
  const times = packedTimes(packed.flat);
  assert.equal(times.length, PAGE_BARS - 1);
  assert.equal(packed.count, PAGE_BARS - 1);
  assert.ok(!times.includes(NEWEST), 'the forming bar is the tape\'s, whatever the feed held of it');
  assert.equal(times[times.length - 1], NEWEST - STEP);
  // A recording of the bars from the join on would count against the tape: it is not merged. An older one fills a gap.
  const levels: [number, number, number][] = [[100, 3, 4]];
  const merged = new FlowHistoryFeed();
  merged.clock = () => NEWEST + 1_000;
  await merged.ensure('bybit-perp:BTCUSDT', '5m');
  const withRec = merged.pack([
    { time: NEWEST, levels },
    { time: NEWEST + STEP, levels },
    { time: NEWEST - PAGE_BARS * STEP - STEP, levels },
  ]);
  assert.equal(withRec.count, PAGE_BARS, 'only the recorded bar before the feed starts is added');
  assert.ok(!packedTimes(withRec.flat).includes(NEWEST));
  assert.equal(new FlowHistoryFeed().joinAt(), undefined, 'no history, no join of its own');
});

/** The levels in a pack's flat, all bars. */
function packedLevels(flat: Float64Array): number {
  let n = 0;
  for (let p = 0; p < flat.length; ) {
    n += flat[p + 1]!;
    p += 5 + flat[p + 1]! * 7;
  }
  return n;
}

test('the bar forming at load is read again once it closes: the join moves forward and the closed bar is packed whole', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  let now = NEWEST + 60_000; // a minute into the bar the page opened in
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  assert.equal(feed.joinAt(), NEWEST, 'the bar forming at load is the tape\'s');
  assert.ok(!packedTimes(feed.pack().flat).includes(NEWEST));
  assert.equal(calls.length, 1);
  // Inside the bar, and past its close but inside the feed's delay: the held page is not read again.
  for (const at of [NEWEST + STEP - 1_000, NEWEST + STEP + CLOSE_SETTLE_MS - 1]) {
    now = at;
    assert.equal(feed.latestDue(), false, `not due at +${at - NEWEST}`);
    await feed.ensure(market, '5m');
    assert.equal(calls.length, 1);
    assert.equal(feed.joinAt(), NEWEST);
  }
  // The delay is over, and the feed has moved on to the next bar: the latest page is read again, past the server's cache.
  FEED_NEWEST = NEWEST + STEP;
  now = NEWEST + STEP + CLOSE_SETTLE_MS;
  assert.equal(feed.latestDue(), true);
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(calls.length, 2);
  assert.equal(calls[1]!.url.searchParams.get('fresh'), '1');
  assert.equal(Number(calls[1]!.url.searchParams.get('since')), NEWEST + STEP + CLOSE_SETTLE_MS, 'the read says which moment its data must be from');
  assert.equal(feed.joinAt(), NEWEST + STEP, 'the join moved forward to the bar now forming');
  const packed = feed.pack();
  assert.ok(packedTimes(packed.flat).includes(NEWEST), 'the bar that closed is packed, its row whole');
  assert.ok(!packedTimes(packed.flat).includes(NEWEST + STEP), 'the new forming bar is the tape\'s');
  assert.equal(feed.latestDue(), false);
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 2, 'held again');
});

test('a closed bar whose row the read is late for waits for the feed; a failed re-read waits as the others do', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  let now = NEWEST + 60_000;
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  now = NEWEST + STEP + CLOSE_SETTLE_MS + 1;
  failNext = 1_000;
  assert.equal(feed.latestDue(), true);
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 2);
  assert.equal(feed.joinAt(), NEWEST, 'the join stays where it was while the re-read fails');
  assert.equal(feed.latestDue(), false, 'and it waits before trying again');
  for (let i = 0; i < 59; i++) {
    now += 1_000;
    await feed.ensure(market, '5m');
  }
  assert.ok(calls.length <= 8, `${calls.length} requests`);
  failNext = 0;
  FEED_NEWEST = NEWEST + STEP;
  now += RETRY_MAX_MS;
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(feed.joinAt(), NEWEST + STEP);
});

test('the feed\'s newest row, already closed when read, is kept and the tape joins at its close', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  const now = NEWEST + 3 * STEP; // the feed lags: its newest row is a bar that closed two bars ago
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  assert.equal(feed.joinAt(), NEWEST + STEP, 'joined at the close of that row');
  const packed = feed.pack();
  assert.equal(packed.count, PAGE_BARS, 'the closed row is kept');
  assert.equal(packedTimes(packed.flat).at(-1), NEWEST);
  // A recording from the join on counts against the tape: not merged; one before it is the history's to fill.
  const levels: [number, number, number][] = [[100, 3, 4]];
  const withRec = feed.pack([{ time: NEWEST + STEP, levels }, { time: NEWEST + 2 * STEP, levels }]);
  assert.equal(withRec.count, PAGE_BARS);
  // Still lagging later: the feed is asked again now and then, not every tick.
  assert.equal(feed.latestDue(), false);
  let later = now + LAG_RECHECK_MS;
  feed.clock = () => later;
  assert.equal(feed.latestDue(), true);
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 2);
  later += 1_000;
  assert.equal(feed.latestDue(), false);
  // And a month's bar closes with the month, not after thirty days.
  const monthly = new FlowHistoryFeed();
  const march = Date.UTC(2026, 2, 1);
  monthly.clock = () => march + 30 * 86_400_000 + 1_000; // March 31st, thirty days on, the month still has a day to run
  Object.assign(globalThis, {
    fetch: () => Promise.resolve(new Response(JSON.stringify({ ok: true, bars: [{ t: march, levels: [[100, 101, 1, 2, 100, 202, 1, 1]] }] }), { status: 200 })),
  });
  await monthly.ensure('bybit-perp:BTCUSDT', '1M');
  Object.assign(globalThis, { fetch: fakeFeed });
  assert.equal(monthly.joinAt(), march, 'March is still forming on March 31st');
});

test('the levels held are capped too: the oldest bars go and no older page is asked for past it', async () => {
  reset();
  PAGE_BARS = 100;
  LEVELS_PER_BAR = 100; // 10 000 levels a page: fifty pages reach the cap, long before the bars' own
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  const old = NEWEST - 120 * 86_400_000;
  for (let i = 0; i < 12 && feed.needsOlder(old); i++) await feed.ensure(market, '5m', old);
  assert.equal(feed.isCapped(), true);
  assert.equal(feed.needsOlder(old), false, 'the cap ends the paging');
  const packed = feed.pack();
  const levels = packedLevels(packed.flat);
  const keptLevels = Math.floor(MAX_HISTORY_LEVELS * CAP_EVICT_TO);
  assert.ok(levels <= MAX_HISTORY_LEVELS && levels >= keptLevels - 2 * PAGE_BARS * LEVELS_PER_BAR, `${levels} levels held`);
  assert.ok(packed.count < MAX_HISTORY_BARS / 2, `${packed.count} bars: the levels capped it, not the bars`);
  assert.ok(feed.oldestTime() > old, 'the oldest bars were let go');
  const before = calls.length;
  await feed.ensure(market, '5m', old);
  assert.equal(calls.length, before, 'nothing more is asked for');
});

test('at the cap, a recorded bar older than the history held is not merged in: the label says where it starts', async () => {
  reset();
  PAGE_BARS = 900;
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  const old = NEWEST - 120 * 86_400_000;
  for (let i = 0; i < 12 && feed.needsOlder(old); i++) await feed.ensure(market, '5m', old);
  assert.equal(feed.isCapped(), true);
  const base = feed.pack().count;
  const levels: [number, number, number][] = [[100, 3, 4]];
  const withOld = feed.pack([{ time: feed.oldestTime() - STEP, levels }, { time: feed.oldestTime() - 2 * STEP, levels }]);
  assert.equal(withOld.count, base, 'older than the oldest held');
  // Not at the cap, one before the oldest is the recording filling what the history lacks.
  const open = new FlowHistoryFeed();
  open.clock = () => NEWEST + 1_000;
  await open.ensure(market, '5m');
  assert.equal(open.isCapped(), false);
  assert.equal(open.pack([{ time: open.oldestTime() - STEP, levels }]).count, open.pack().count + 1);
});

test('a read that landed inside the settle window after a close is read again, and the bar before the newest is packed whole', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  const B = NEWEST - STEP; // closed at NEWEST; the feed's row for it, read 2 s after, is not whole yet
  let whole = false;
  LEVELS_OF = (t) => (t === B && whole ? 3 : 1);
  let now = NEWEST + 2_000;
  feed.clock = () => now;
  await feed.ensure(market, '5m');
  assert.equal(feed.joinAt(), NEWEST, 'the newest bar is forming: the tape\'s');
  const first = feed.pack();
  assert.equal(first.keep, 0);
  assert.equal(packedTimes(first.flat).at(-1), B, 'B is the history\'s last bar, as the feed had it so far');
  assert.equal(packedLevels(first.flat.subarray(first.flat.length - 12)), 1);
  // The settle window is not over: nothing to read again. Once it is, B's row is read again.
  now = NEWEST + CLOSE_SETTLE_MS - 1;
  assert.equal(feed.latestDue(), false);
  now = NEWEST + CLOSE_SETTLE_MS;
  assert.equal(feed.latestDue(), true, 'a read made 2 s after the close predates the settle');
  whole = true;
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(calls.length, 2);
  assert.equal(calls[1]!.url.searchParams.get('fresh'), '1');
  assert.equal(Number(calls[1]!.url.searchParams.get('since')), NEWEST + CLOSE_SETTLE_MS, 'the data must be from after B settled');
  assert.equal(feed.latestDue(), false, 'and it is read once');
  const second = feed.pack();
  assert.equal(packedTimes(second.flat).join(), String(B), 'only B went again');
  assert.equal(packedLevels(second.flat), 3, 'B is packed in full');
  assert.equal(second.keep, first.flat.length - 12, 'everything before B is the worker\'s already: keep stops where B starts');
  assert.equal(feed.joinAt(), NEWEST, 'the newest bar is still the tape\'s');
});

test('a latest page read again with the same rows changes nothing: nothing is packed again', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 20_000;
  await feed.ensure(market, '5m');
  const first = feed.pack();
  assert.equal(first.keep, 0);
  const version = versionOf(feed);
  feed.onGap();
  assert.equal(await feed.ensure(market, '5m'), false, 'new objects, the same rows: no bar added or changed');
  assert.equal(calls.length, 2);
  assert.equal(versionOf(feed), version, 'the packed history stands');
  const second = feed.pack();
  assert.equal(second.flat.length, 0, 'nothing to send');
  assert.equal(second.keep, first.flat.length, 'the worker keeps all it holds');
  // The next page of older bars changes the head: every offset moves, the whole is sent.
  const old = NEWEST - 3 * PAGE_BARS * STEP;
  await feed.ensure(market, '5m', old);
  const third = feed.pack();
  assert.equal(third.keep, 0);
  assert.ok(third.flat.length > first.flat.length);
});

test('a re-read that changes only the newest packed bar sends that bar alone', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  FEED_NEWEST = NEWEST + STEP; // the feed's forming row is one further on: NEWEST is a closed bar, packed
  let grown = false;
  LEVELS_OF = (t) => (t === NEWEST && grown ? 4 : 1);
  feed.clock = () => NEWEST + STEP + 20_000;
  await feed.ensure(market, '5m');
  const first = feed.pack();
  assert.equal(packedTimes(first.flat).at(-1), NEWEST);
  grown = true;
  feed.onGap();
  assert.equal(await feed.ensure(market, '5m'), true);
  const second = feed.pack();
  assert.deepEqual(packedTimes(second.flat), [NEWEST]);
  assert.equal(packedLevels(second.flat), 4);
  assert.equal(second.keep, first.flat.length - 12, 'keep is the offset of the changed bar, not 0');
});

test('the latest page is as new as the server says it was read, not as the ask: a cached page is not whole for a bar that settled since', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  const close = NEWEST + STEP;
  let now = close + CLOSE_SETTLE_MS + 1_000; // the bar closed, and settled a second ago
  feed.clock = () => now;
  FEED_AT = () => close + 1_000; // the server answered from a page it read a second after the close
  await feed.ensure(market, '5m');
  assert.equal(feed.joinAt(), NEWEST, 'a page read before the row was whole does not give the bar to the history');
  assert.equal(feed.latestDue(), false, 'it waits a moment before asking again, whatever the page said');
  now += 3_000;
  assert.equal(feed.latestDue(), true);
  FEED_AT = () => now - 100;
  await feed.ensure(market, '5m');
  assert.equal(Number(calls[1]!.url.searchParams.get('since')), close + CLOSE_SETTLE_MS);
  assert.equal(feed.joinAt(), close, 'a page read after it settled does');
  // A server clock ahead of the page's own is no newer than now.
  const ahead = new FlowHistoryFeed();
  ahead.clock = () => close + 1_000;
  FEED_AT = () => close + 3_600_000;
  await ahead.ensure(market, '5m');
  assert.equal(ahead.joinAt(), NEWEST, 'an `at` in the future is read as now');
});

test('one latest page over the level cap alone does not churn: reading it again changes nothing', async () => {
  reset();
  PAGE_BARS = 100;
  LEVELS_PER_BAR = 5_001; // 500 100 levels in one page: over the cap
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 20_000;
  await feed.ensure(market, '5m');
  assert.equal(feed.isCapped(), true);
  const version = versionOf(feed);
  const oldest = feed.oldestTime();
  const held = feed.pack().count;
  for (let i = 0; i < 4; i++) {
    assert.equal(await feed.ensure(market, '5m'), false, 'the rows the cap let go are not taken back');
  }
  assert.equal(versionOf(feed), version, 'no change, no new pack');
  assert.equal(feed.oldestTime(), oldest);
  assert.equal(feed.pack().count, held);
});

test('a client clock far ahead of the server asks the lagging feed once in a recheck, not on every tick', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  let now = NEWEST + 3 * STEP; // the feed lags: its newest row is a bar that closed two bars ago
  feed.clock = () => now;
  // The server's own clock is a minute behind this one: its `at` is always more than a recheck old.
  FEED_AT = () => now - 60_000;
  await feed.ensure(market, '5m');
  assert.equal(calls.length, 1);
  for (let tick = 1; tick <= 120; tick++) {
    now += 1_000;
    await feed.ensure(market, '5m');
  }
  // 120 s of one-second ticks: a read at the start and one each LAG_RECHECK_MS, never one a tick.
  assert.ok(calls.length <= 1 + Math.ceil(120_000 / LAG_RECHECK_MS), `${calls.length} requests in two minutes`);
  assert.ok(calls.length >= 3, 'the lagging feed is still asked again now and then');
});

test('at the cap, new bars do not each send the whole history again: the oldest go a tenth at a time', async () => {
  reset();
  PAGE_BARS = 900;
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed();
  let now = NEWEST + 20_000;
  feed.clock = () => now;
  const old = NEWEST - 120 * 86_400_000;
  for (let i = 0; i < 12 && feed.needsOlder(old); i++) await feed.ensure(market, '5m', old);
  assert.equal(feed.isCapped(), true);
  assert.equal(feed.pack().keep, 0, 'the first pack is the whole');
  let whole = 0;
  for (let i = 1; i <= 300; i++) {
    FEED_NEWEST = NEWEST + i * STEP;
    now = FEED_NEWEST + 20_000;
    feed.onGap();
    await feed.ensure(market, '5m');
    const packed = feed.pack();
    assert.ok(packed.count <= MAX_HISTORY_BARS, `${packed.count} bars`);
    if (packed.keep === 0) whole += 1;
  }
  assert.ok(whole <= 1, `${whole} full resends in 300 new bars at the cap`);
});

/** A recorded bar of one 1-wide row: `buy` coins bought, one sold. */
const recBar = (t: number, buy: number) => ({ t, levels: [[100, 101, buy, 1, buy * 100, 100, 1, 1]] });
/** Each packed bar's time and the coins bought on its first row. */
function packedBuys(flat: Float64Array): Map<number, number> {
  const out = new Map<number, number>();
  for (let p = 0; p < flat.length; ) {
    out.set(flat[p]!, flat[p + 6]!);
    p += 5 + flat[p + 1]! * 7;
  }
  return out;
}
const recordedReads = () => recCalls.filter((u) => u.pathname === '/api/recorded/orderflow');

test('a recorded pair: its whole bars take the place of the feed\'s, a partial one does not, and the feed fills the rest', async () => {
  reset();
  const at = (i: number) => NEWEST - i * STEP;
  REC = { day: '2026-12-15', bars: () => [recBar(at(3), 7), recBar(at(2), 8), recBar(at(1), 9)], partial: [at(3)] };
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 20_000;
  assert.equal(await feed.ensure('binance-perp:BTCUSDT', '5m'), true);
  const read = recordedReads()[0]!;
  assert.equal(read.searchParams.get('market'), 'binance-perp:BTCUSDT');
  assert.equal(read.searchParams.get('step'), '1', 'folded to the feed\'s own row width');
  assert.equal(Number(read.searchParams.get('from')), Math.max(feed.oldestTime(), Date.UTC(2026, 11, 15)));
  const bought = packedBuys(feed.pack().flat);
  assert.equal(bought.get(at(1)), 9);
  assert.equal(bought.get(at(2)), 8);
  assert.equal(bought.get(at(3)), 1, 'the feed\'s row stands over part of a bar');
  assert.equal(bought.get(at(4)), 1);
  assert.equal(feed.oldestTime(), NEWEST - (PAGE_BARS - 1) * STEP, 'the feed still pages from its own oldest bar');
  // The same page held: the recording is not read again, and a feed row re-read does not take a recorded bar back.
  await feed.ensure('binance-perp:BTCUSDT', '5m');
  assert.equal(recordedReads().length, 1);
  feed.onGap();
  await feed.ensure('binance-perp:BTCUSDT', '5m');
  assert.equal(recordedReads().length, 2, 'read on with the latest page');
  assert.ok(Number(recordedReads()[1]!.searchParams.get('from')) > at(2) - STEP * 2, 'only its newest bars');
  assert.equal(packedBuys(feed.pack().flat).get(at(1)), undefined, 'unchanged: nothing sent again');
  assert.equal(recCalls.filter((u) => u.pathname.startsWith('/data/rec/')).length, 1, 'the probe is held');
});

test('a recorded venue the feed lacks shows the recording alone, its partial bars included', async () => {
  reset();
  const at = (i: number) => NEWEST - i * STEP;
  REC = { day: '2026-12-15', bars: () => [recBar(at(2), 7), recBar(at(1), 9), recBar(NEWEST, 4)], partial: [at(2), NEWEST] };
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 20_000;
  assert.equal(await feed.ensure('binance-spot:BTCUSDT', '5m'), true);
  assert.equal(calls.length, 0, 'the feed is asked nothing');
  assert.equal(feed.hasHistory(), true, 'recorded bars count as real data');
  assert.equal(feed.joinAt(), NEWEST, 'the tape joins at the last whole bar\'s close');
  const bought = packedBuys(feed.pack().flat);
  assert.deepEqual([...bought], [[at(2), 7], [at(1), 9]], 'the forming bar is the tape\'s');
  // This browser's recording takes a part bar over where it holds more, not a whole one.
  feed.forgetSent();
  REC = { day: '2026-12-15', bars: () => [], partial: [] };
  const merged = packedBuys(feed.pack([{ time: at(2), levels: [[100, 20, 1]] }]).flat);
  assert.equal(merged.get(at(2)), 20);
  const whole = new FlowHistoryFeed();
  whole.clock = () => NEWEST + 20_000;
  REC = { day: '2026-12-15', bars: () => [recBar(at(2), 7), recBar(at(1), 9)], partial: [] };
  await whole.ensure('binance-spot:BTCUSDT', '5m');
  assert.equal(packedBuys(whole.pack([{ time: at(2), levels: [[100, 20, 1]] }]).flat).get(at(2)), 7);
});

test('a pair not recorded reads the feed as before', async () => {
  reset();
  const feed = new FlowHistoryFeed();
  feed.clock = () => NEWEST + 1_000;
  await feed.ensure('bybit-perp:BTCUSDT', '5m');
  await feed.ensure('bybit-perp:BTCUSDT', '5m');
  assert.equal(calls.length, 1);
  assert.equal(recCalls.length, 1, 'asked once whether it is recorded');
  assert.equal(recordedReads().length, 0);
  assert.equal(feed.pack().count, PAGE_BARS - 1);
});

test('seedForming seeds the forming bar on cold load & reconnect gap without double-counting on subsequent live bars', async () => {
  reset();
  const market = 'bybit-perp:BTCUSDT';
  const feed = new FlowHistoryFeed({ seedForming: true });
  let now = NEWEST + 120_000; // 2 minutes into the 5m bar
  feed.clock = () => now;

  // 1. Cold mid-bar load: requests fresh=1, packs the forming bar, joins live tape at `latestAt` (not bar open).
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0]!.url.searchParams.get('fresh'), '1');
  assert.equal(feed.joinAt(), now, 'live tape joins at snapshot timestamp so [open, at) is seeded with zero overlap');
  const firstPack = feed.pack([{ time: NEWEST, levels: [[100, 99, 99]] }]);
  assert.equal(firstPack.count, PAGE_BARS, 'forming bar is included in packed footprint');
  assert.ok(packedTimes(firstPack.flat).includes(NEWEST), 'forming bar is present');
  assert.notEqual(packedBuys(firstPack.flat).get(NEWEST), 99, 'browser recording never overwrites seeded forming bar');

  // 2. Paging older history while still in the same forming bar preserves the seeded bar and its join timestamp.
  const olderTarget = NEWEST - PAGE_BARS * STEP - STEP;
  assert.equal(await feed.ensure(market, '5m', olderTarget), true);
  assert.equal(feed.joinAt(), now, 'join timestamp stays pinned while paging older bars');
  assert.ok(packedTimes(feed.pack().flat).includes(NEWEST));

  // 3. Bar closes and settles: finalized bar becomes whole, next bar opened live is NOT seeded (owned by live tape).
  FEED_NEWEST = NEWEST + STEP;
  now = NEWEST + STEP + CLOSE_SETTLE_MS;
  assert.equal(feed.latestDue(), true);
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(feed.joinAt(), NEWEST + STEP, 'next bar opened live stays owned by live tape from its open');
  const afterClose = feed.pack();
  assert.ok(packedTimes(afterClose.flat).includes(NEWEST), 'closed bar is finalized whole');
  assert.ok(!packedTimes(afterClose.flat).includes(NEWEST + STEP), 'live-opened forming bar is not seeded');

  // 4. After a WebSocket gap mid-bar (e.g. phone wake/reconnect), onGap() re-arms seeding for the new forming bar.
  now = NEWEST + STEP + 150_000;
  feed.onGap();
  assert.equal(await feed.ensure(market, '5m'), true);
  assert.equal(feed.joinAt(), now, 'post-gap forming bar is re-seeded up to reconnect snapshot time');
  assert.ok(packedTimes(feed.pack().flat).includes(NEWEST + STEP), 'post-gap forming bar is packed immediately');
});
