/**
 * Crypto.com Exchange: spot (`BTC_USDT`) and perpetuals (`BTCUSD-PERP`),
 * sized in coins. Its socket streams no candles here, only trades (kit-trades).
 *
 * Here: its chart sockets (`CANDLES`) and candle pages (`rows`).
 */
import { num, relay, type Json, type Protocol, type Row, type Rows } from '../kit';
import { byTime, direct, inRange, oldestFirst } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { cryptocomSocket } from './socket';

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) =>
  // Three hundred at most a page, oldest first, asked by time.
  byTime(range, Math.min(limit, 300), ms, async (from, to) => {
    const body = (await getJson(`https://api.crypto.com/exchange/v1/public/get-candlestick?instrument_name=${native}&timeframe=${interval === '1d' ? '1D' : interval}&start_ts=${from}&end_ts=${to}&count=300`)) as { code?: number; message?: string; result?: { data?: Json[] } };
    const list = body.result?.data;
    if (body.code !== 0 || !Array.isArray(list)) throw new Error(body.message || 'Crypto.com refused the candle request');
    return inRange(oldestFirst(list.map((k): Row => [num(k.t), num(k.o), num(k.h), num(k.l), num(k.c), num(k.v)])), { start: from, end: to });
  });

const socket = (venue: string) => tradeCandles(cryptocomSocket(relay(venue)), (symbol, interval) => rows(venue, symbol, interval, {}, 2, direct, barMs(interval)));

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'cryptocom-spot': () => socket('cryptocom-spot'),
  'cryptocom-perp': () => socket('cryptocom-perp'),
};
