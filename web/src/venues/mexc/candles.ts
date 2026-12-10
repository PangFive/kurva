/**
 * MEXC: USDT perpetuals (`BTC_USDT`, sized in contracts). Its REST answers no
 * page, so candles come through the server's relay; its socket streams no
 * candles here, only trades (kit-trades).
 *
 * Here: its chart socket (`CANDLES`) and candle pages (`rows`).
 */
import { num, relay, sec, type Protocol, type Row, type Rows } from '../kit';
import { byTime, inRange, relayed } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { mexcSocket } from './socket';
import { contractSize } from './contracts';

/** Columns, oldest first: `vol` is contracts and `amount` the turnover, so the coins are the turnover over the close. */
interface Columns {
  time: number[];
  open: number[];
  high: number[];
  low: number[];
  close: number[];
  amount: number[];
}

/** MEXC's names for a bar length (the lengths it lacks are in engine/intervals). */
const NAMES: Record<string, string> = { '1m': 'Min1', '5m': 'Min5', '15m': 'Min15', '30m': 'Min30', '1h': 'Min60', '4h': 'Hour4', '1d': 'Day1' };

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) =>
  // Two thousand at most a page, asked by time in seconds.
  byTime(range, Math.min(limit, 2000), ms, async (from, to) => {
    const body = (await getJson(`https://contract.mexc.com/api/v1/contract/kline/${native}?interval=${NAMES[interval]}&start=${sec(from)}&end=${sec(to)}`)) as { success?: boolean; message?: string; data?: Columns };
    const d = body.data;
    if (!body.success || !d || !Array.isArray(d.time)) throw new Error(body.message || 'MEXC refused the candle request');
    return inRange(d.time.map((t, i): Row => [t * 1000, num(d.open[i]), num(d.high[i]), num(d.low[i]), num(d.close[i]), num(d.amount[i]) / num(d.close[i]) || 0]), { start: from, end: to });
  });

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'mexc-perp': () => tradeCandles(mexcSocket(), (symbol, interval) => rows('mexc-perp', symbol, interval, {}, 2, relayed, barMs(interval)), (symbol) => relayed(contractSize.url(symbol)).then((body) => contractSize.read(body, symbol))),
};
