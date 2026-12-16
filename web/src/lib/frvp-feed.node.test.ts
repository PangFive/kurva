/**
 * The fixed-range profile's market feed (`node:test`), `fetch` faked:
 * - it asks the order-flow feed for the chart's own venue, named in the request;
 * - a venue the feed does not carry (Binance spot, Hyperliquid, Bitget…) asks for nothing and is handed an empty feed:
 *   no Binance data is borrowed for it;
 * - Binance's perpetual klines are asked for on a Binance perpetual chart only.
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

const { FrvpFeed, resetFrvpCache } = await import('./frvp-feed.ts');

const urls: string[] = [];
Object.assign(globalThis, {
  fetch: (input: string | URL) => {
    const url = String(input);
    urls.push(url);
    if (url.includes('/api/feeds/orderflow')) {
      const bars = [{ t: Date.now() - 600_000, levels: [[100, 101, 2, 1, 200, 100, 1, 1]] }];
      return Promise.resolve(new Response(JSON.stringify({ ok: true, bars }), { status: 200 }));
    }
    return Promise.resolve(new Response('[]', { status: 200 }));
  },
});
const settle = () => new Promise((r) => setTimeout(r, 50));

async function follow(market: string): Promise<{ packed: number; flowLen: number[] }> {
  resetFrvpCache();
  urls.length = 0;
  const seen: number[] = [];
  const feed = new FrvpFeed((p) => seen.push(p.flowFlat.length));
  feed.follow(market, Date.now() - 3_600_000);
  await settle();
  return { packed: seen.length, flowLen: seen };
}

test('a Bybit perpetual chart asks the order-flow feed for its own market, and nothing from Binance or CoinGlass', async () => {
  const r = await follow('bybit-perp:BTCUSDT');
  assert.ok(urls.length > 0, 'asked');
  for (const u of urls) {
    assert.ok(u.startsWith('/api/feeds/orderflow?'), `unexpected request ${u}`);
    assert.equal(new URL(u, 'http://local.test').searchParams.get('market'), 'bybit-perp:BTCUSDT');
  }
  assert.ok(r.flowLen.some((n) => n > 0), 'its flow reached the engine');
});

test('Binance perpetual: the order-flow feed for its market, plus its own klines', async () => {
  await follow('binance-perp:BTCUSDT');
  assert.ok(urls.some((u) => u.startsWith('/api/feeds/orderflow?') && u.includes('market=binance-perp')));
  assert.ok(urls.some((u) => u.startsWith('https://fapi.binance.com/fapi/v1/klines')));
  assert.ok(!urls.some((u) => /coinglass|data-api\.binance\.vision/.test(u)), urls.join('\n'));
});

for (const market of ['binance-spot:BTCUSDT', 'hyperliquid-perp:BTC', 'bitget-perp:BTCUSDT', 'bybit-spot:BTCUSDT']) {
  test(`${market} has no history: nothing is asked, no Binance data is borrowed, the engine's feed is emptied`, async () => {
    const r = await follow(market);
    assert.deepEqual(urls, []);
    assert.deepEqual(r.flowLen, [0]);
  });
}
