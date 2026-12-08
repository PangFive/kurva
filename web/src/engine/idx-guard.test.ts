/// <reference lib="deno.ns" />
import { assertEquals } from 'jsr:@std/assert@1';
import { filterIdxStudies, isIdxMarket, isUnsupportedOnIdx, unsupportedIdxStudies } from './idx-guard.ts';
import { restInterval } from './intervals.ts';
import { parseMarket } from '../lib/markets.ts';

Deno.test('parses idx markets and distinguishes them from crypto venues', () => {
  assertEquals(parseMarket('idx:BBCA'), { venue: 'idx', symbol: 'BBCA' });
  assertEquals(parseMarket('idx:COMPOSITE'), { venue: 'idx', symbol: 'COMPOSITE' });
  assertEquals(parseMarket('idx:IDXSMC_COM'), { venue: 'idx', symbol: 'IDXSMC_COM' });
  assertEquals(isIdxMarket('idx:BBCA'), true);
  assertEquals(isIdxMarket('idx:COMPOSITE'), true);
  assertEquals(isIdxMarket('binance-perp:BTCUSDT'), false);
  assertEquals(isIdxMarket('index:TOTAL'), false);
});

Deno.test('idx study guard strips order-flow studies while keeping VPVR and price indicators', () => {
  const mixed = 'ema:20,vpvr,cvd,bookheat:0:1,liqheat,bigtraders,volbubbles,oi:511,rsi:14,vwap:0,macd:12:26:9,funding,gex';
  assertEquals(filterIdxStudies(mixed), 'ema:20,vpvr,rsi:14,vwap:0,macd:12:26:9');
  assertEquals(isUnsupportedOnIdx('vpvr'), false);
  assertEquals(isUnsupportedOnIdx('ema:200'), false);
  assertEquals(isUnsupportedOnIdx('cvd'), true);
  assertEquals(isUnsupportedOnIdx('bookheat:0:1'), true);
  assertEquals(isUnsupportedOnIdx('bigtraders'), true);
  assertEquals(isUnsupportedOnIdx('volbubbles'), true);
  assertEquals(isUnsupportedOnIdx('oi:511'), true);

  const notes = unsupportedIdxStudies('vpvr,cvd,bookheat:0:1,oi:511');
  assertEquals(notes, [
    { id: 'cvd', label: 'CVD' },
    { id: 'bookheat:0:1', label: 'Liquidity Heatmap' },
    { id: 'oi:511', label: 'Open Interest' },
  ]);
});

Deno.test('idx interval mapping preserves TradingView native timeframes and folds unsupported ones', () => {
  for (const tf of ['1m', '5m', '15m', '30m', '1h', '4h', '1d', '1w', '1M']) {
    assertEquals(restInterval('idx', tf), tf);
  }
  assertEquals(restInterval('idx', '2h'), '1h');
  assertEquals(restInterval('idx', '6h'), '1h');
  assertEquals(restInterval('idx', '12h'), '4h');
});
