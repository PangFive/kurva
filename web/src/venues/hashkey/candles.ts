/**
 * HashKey Global: spot (`BTCUSDT`) and USDT perpetuals (`BTCUSDT-PERPETUAL`,
 * sized in contracts). Its socket streams no candles here, only trades
 * (kit-trades).
 *
 * Here: its chart sockets (`CANDLES`) and candle pages (`rows`).
 */
import { num, relay, type Protocol, type Row, type Rows } from '../kit';
import { direct, inRange } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { hashkeySocket } from './socket';
import { contractSize } from './contracts';

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson) => {
  // A thousand at most, oldest first, up to the end: `[time, open, high, low, close, size, _, turnover, …]`.
  // A perpetual's size is contracts, so the coins are the turnover over the close.
  let url = `https://api-glb.hashkey.com/quote/v1/klines?symbol=${native}&interval=${interval}&limit=${Math.min(limit, 1000)}`;
  if (range.end !== undefined) url += `&endTime=${range.end}`;
  const list = (await getJson(url)) as (string | number)[][];
  if (!Array.isArray(list)) throw new Error('HashKey refused the candle request');
  const perp = venue === 'hashkey-perp';
  return inRange(list.map((k): Row => [num(k[0]), num(k[1]), num(k[2]), num(k[3]), num(k[4]), perp ? num(k[7]) / num(k[4]) || 0 : num(k[5])]), range);
};

const socket = (venue: string, coins?: (symbol: string) => Promise<number>) => tradeCandles(hashkeySocket(relay(venue)), (symbol, interval) => rows(venue, symbol, interval, {}, 2, direct, barMs(interval)), coins);

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'hashkey-spot': () => socket('hashkey-spot'),
  'hashkey-perp': () => socket('hashkey-perp', (symbol) => direct(contractSize.url(symbol)).then((body) => contractSize.read(body, symbol))),
};
