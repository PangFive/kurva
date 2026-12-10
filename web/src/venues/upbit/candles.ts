/**
 * Upbit: spot, in won, bitcoin and USDT, named quote first (`KRW-BTC`). Its
 * socket streams no candles, only trades (kit-trades).
 *
 * Here: its chart socket (`CANDLES`) and candle pages (`rows`), which Bithumb
 * shares (`upbitRows`).
 */
import { num, relay, iso, type Ask, type Json, type Protocol, type Row, type Rows } from '../kit';
import { direct, inRange, spaced } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { upbitSocket } from './socket';

/**
 * Two hundred bars at most, newest first, ending before `to`. Upbit reads `to`
 * as UTC when it says so; Bithumb refuses the zone and reads Korean time.
 */
export async function upbitRows(host: string, korean: boolean, native: string, name: string, range: { start?: number; end?: number }, limit: number, getJson: Ask): Promise<Row[]> {
  const before = (range.end ?? Date.now()) + 1000;
  const to = korean ? iso(before + 9 * 3_600_000).slice(0, 19) : iso(before).slice(0, 19) + 'Z';
  await spaced(host, 120);
  const body = (await getJson(`https://${host}/v1/candles/${name}?market=${native}&count=${Math.min(limit, 200)}&to=${encodeURIComponent(to)}`)) as Json[];
  if (!Array.isArray(body)) throw new Error('the exchange refused the candle request');
  const list = body.map((k): Row => [Date.parse(`${k.candle_date_time_utc}Z`), num(k.opening_price), num(k.high_price), num(k.low_price), num(k.trade_price), num(k.candle_acc_trade_volume)]);
  return inRange(list.reverse(), range);
}

/** Upbit's and Bithumb's names for a bar length (the lengths they lack are in engine/intervals). */
export const KRW_NAMES: Record<string, string> = { '1m': 'minutes/1', '5m': 'minutes/5', '15m': 'minutes/15', '30m': 'minutes/30', '1h': 'minutes/60', '4h': 'minutes/240', '1d': 'days' };

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = (venue, native, interval, range, limit, getJson) => upbitRows('api.upbit.com', false, native, KRW_NAMES[interval] ?? 'days', range, limit, getJson);

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'upbit-spot': () => tradeCandles(upbitSocket(['wss://api.upbit.com/websocket/v1', ...relay('upbit-spot')]), (symbol, interval) => rows('upbit-spot', symbol, interval, {}, 2, direct, barMs(interval))),
};
