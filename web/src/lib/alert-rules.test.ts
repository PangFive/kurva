/// <reference lib="deno.ns" />
import { assertEquals } from 'jsr:@std/assert@1';
import { alertTitle, rose } from './alert-rules.ts';

Deno.test('named as TradingView names it', () => {
  assertEquals(alertTitle({ market: 'bybit-perp:ETHFIUSDT', condition: 'crossing', price: 0.6223 }, 4), 'ETHFIUSDT.P Crossing 0.6223');
  assertEquals(alertTitle({ market: 'binance-spot:BTCUSDT', condition: 'greater', price: 75547.8 }, 1), 'BTCUSDT Greater Than 75,547.8');
});

Deno.test('a level set above the price rises to it, one below falls to it', () => {
  assertEquals(rose('crossing', 100, 90), true, 'set above the market');
  assertEquals(rose('crossing', 100, 110), false, 'set below it');
  assertEquals(rose('crossing', 100, null), null, 'a bare crossing with nothing to compare');
  assertEquals(rose('greater', 100, null), true, 'the condition says it without help');
  assertEquals(rose('less', 100, null), false);
  assertEquals(rose('less', 100, 90), true, 'the price it was set from wins');
});
