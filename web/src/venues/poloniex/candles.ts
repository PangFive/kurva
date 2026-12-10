/**
 * Poloniex: spot and USDT perpetuals (sized in contracts). Its REST answers no
 * page, so candles come through the server's relay; its sockets stream no
 * candles here, only trades (kit-trades).
 *
 * Here: its chart sockets (`CANDLES`) and candle pages (`rows`).
 */
import { num, type Json, type Protocol, type Row, type Rows } from '../kit';
import { byTime, inRange, relayed } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { contractSize } from './contracts';
import { poloniexSocket } from './socket';

/** Poloniex's names for a bar length, spot and perpetuals alike (what it lacks is in engine/intervals). */
const NAMES: Record<string, string> = { '1m': 'MINUTE_1', '5m': 'MINUTE_5', '15m': 'MINUTE_15', '30m': 'MINUTE_30', '1h': 'HOUR_1', '2h': 'HOUR_2', '4h': 'HOUR_4', '6h': 'HOUR_6', '12h': 'HOUR_12', '1d': 'DAY_1' };

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) =>
  // Five hundred at most a page, oldest first, asked by time in milliseconds.
  byTime(range, Math.min(limit, 500), ms, async (from, to) => {
    const name = NAMES[interval] ?? 'DAY_1';
    if (venue === 'poloniex-spot') {
      // `[low, high, open, close, turnover, coins, …, start]`.
      const list = await getJson(`https://api.poloniex.com/markets/${native}/candles?interval=${name}&limit=500&startTime=${from}&endTime=${to}`);
      if (!Array.isArray(list)) throw new Error(String((list as Json)?.message ?? 'Poloniex refused the candle request'));
      return inRange((list as unknown[][]).map((k): Row => [num(k[12]), num(k[2]), num(k[1]), num(k[0]), num(k[3]), num(k[5])]), { start: from, end: to });
    }
    // `[low, high, open, close, turnover, contracts, trades, start, end]`: the coins are the turnover over the close.
    const body = (await getJson(`https://api.poloniex.com/v3/market/candles?symbol=${native}&interval=${name}&limit=500&sTime=${from}&eTime=${to}`)) as { code?: number; msg?: string; data?: unknown[][] };
    if (body.code !== 200 || !Array.isArray(body.data)) throw new Error(body.msg || 'Poloniex refused the candle request');
    return inRange(body.data.map((k): Row => [num(k[7]), num(k[2]), num(k[1]), num(k[0]), num(k[3]), num(k[4]) / num(k[3]) || 0]), { start: from, end: to });
  });

const last = (venue: string) => (symbol: string, interval: string) => rows(venue, symbol, interval, {}, 2, relayed, barMs(interval));

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'poloniex-spot': () => tradeCandles(poloniexSocket('poloniex-spot'), last('poloniex-spot')),
  'poloniex-perp': () => tradeCandles(poloniexSocket('poloniex-perp'), last('poloniex-perp'), (symbol) => relayed(contractSize.url(symbol)).then((body) => contractSize.read(body, symbol))),
};
