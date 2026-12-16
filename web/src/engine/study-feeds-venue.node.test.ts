/**
 * The kline studies that are one exchange's contract's own (the taker buy/sell ones) (`node:test`), `fetch` faked:
 * - their request names the chart's market, so the server answers them for the Binance perpetual only; a study
 *   that belongs to no one contract (funding...) asks as before, with no market;
 * - the same symbol on another exchange is another chart for them: following it asks again.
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

const urls: string[] = [];
Object.assign(globalThis, {
  // The workspace store the studies' module reaches registers page listeners; there is no page here.
  addEventListener: () => {},
  fetch: (input: string | URL) => {
    urls.push(String(input));
    return Promise.resolve(new Response(JSON.stringify({ ok: false, time: [], primary: [], secondary: [] }), { status: 200 }));
  },
});

const { klineUrl, StudyFeeds } = await import('./feeds.ts');

const klineCalls = () => urls.filter((u) => u.startsWith('/api/feeds/kline'));
const param = (u: string, k: string) => new URL(u, 'http://local.test').searchParams.get(k);

test('the taker series are asked for with the chart\'s market; the others are not', () => {
  for (const kind of ['taker_val', 'taker_qty', 'cvd', 'taker_count']) {
    const u = klineUrl('BTCUSDT', '5m', kind, 'bybit-perp:BTCUSDT');
    assert.equal(param(u, 'market'), 'bybit-perp:BTCUSDT', kind);
    assert.equal(param(u, 'kind'), kind);
    assert.equal(param(u, 'symbol'), 'BTCUSDT');
  }
  for (const kind of ['funding', 'agg_fut_taker', 'liq']) {
    assert.equal(param(klineUrl('BTCUSDT', '5m', kind, 'bybit-perp:BTCUSDT'), 'market'), null, `${kind} belongs to no one contract`);
  }
});

test('following the same symbol on another exchange asks the taker series again; for funding it does not', async () => {
  urls.length = 0;
  const feeds = new StudyFeeds(() => null);
  const funding = new StudyFeeds(() => null);
  // Stopped whatever the assertions say: a failing one must not leave a live interval to hold the run open.
  try {
    feeds.follow('bybit-perp:BTCUSDT', '5m', 'taker');
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(klineCalls().length, 1);
    assert.equal(param(klineCalls()[0]!, 'market'), 'bybit-perp:BTCUSDT');
    feeds.follow('binance-perp:BTCUSDT', '5m', 'taker');
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(klineCalls().length, 2, 'the Binance perpetual\'s chart asks for its own');
    assert.equal(param(klineCalls()[1]!, 'market'), 'binance-perp:BTCUSDT');
    feeds.follow('binance-perp:BTCUSDT', '5m', 'taker');
    assert.equal(klineCalls().length, 2, 'the same chart again asks nothing');
    feeds.stop();
    // A study of no one contract keeps its old behaviour: the venue does not change what it reads.
    urls.length = 0;
    funding.follow('bybit-perp:BTCUSDT', '5m', 'funding');
    funding.follow('okx-perp:BTCUSDT', '5m', 'funding');
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(klineCalls().length, 1);
    assert.equal(param(klineCalls()[0]!, 'market'), null);
  } finally {
    feeds.stop();
    funding.stop();
  }
});
