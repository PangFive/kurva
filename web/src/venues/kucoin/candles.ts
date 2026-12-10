/**
 * KuCoin: spot (`BTC-USDT`) and USDT perpetuals (`XBTUSDTM`, sized in
 * contracts). Its REST answers no page, so candles come through the server's
 * relay; its sockets stream no candles, only trades (kit-trades).
 *
 * Here: its chart sockets (`CANDLES`) and candle pages (`rows`).
 */
import { num, sec, type Ask, type Protocol, type Row, type Rows } from '../kit';
import { byTime, inRange, oldestFirst, relayed } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { kucoinSocket } from './socket';
import { contractSize } from './contracts';

async function data(url: string, getJson: Ask): Promise<(string | number)[][]> {
  const body = (await getJson(url)) as { code?: string; msg?: string; data?: (string | number)[][] };
  if (body.code !== '200000' || !Array.isArray(body.data)) throw new Error(body.msg || 'KuCoin refused the candle request');
  return body.data;
}

/** KuCoin's names for a bar length: spot's words, the perpetuals' minutes (what either lacks is in engine/intervals). */
const SPOT_NAMES: Record<string, string> = { '1m': '1min', '5m': '5min', '15m': '15min', '30m': '30min', '1h': '1hour', '2h': '2hour', '4h': '4hour', '6h': '6hour', '12h': '12hour', '1d': '1day' };

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) => {
  const name = venue === 'kucoin-spot' ? SPOT_NAMES[interval] : barMs(interval) / 60_000;
  if (venue === 'kucoin-spot') {
    // Fifteen hundred at most a page, newest first: `[time s, open, close, high, low, coins, turnover]`.
    return byTime(range, Math.min(limit, 1500), ms, async (from, to) => {
      const list = await data(`https://api.kucoin.com/api/v1/market/candles?type=${name}&symbol=${native}&startAt=${sec(from)}&endAt=${sec(to)}`, getJson);
      return inRange(oldestFirst(list.map((k): Row => [num(k[0]) * 1000, num(k[1]), num(k[3]), num(k[4]), num(k[2]), num(k[5])])), { start: from, end: to });
    });
  }
  // Five hundred at most a page, oldest first: `[time ms, open, high, low, close, contracts, turnover]`;
  // the turnover over the close is the coins near enough.
  return byTime(range, Math.min(limit, 500), ms, async (from, to) => {
    const list = await data(`https://api-futures.kucoin.com/api/v1/kline/query?symbol=${native}&granularity=${name}&from=${from}&to=${to}`, getJson);
    return inRange(oldestFirst(list.map((k): Row => [num(k[0]), num(k[1]), num(k[2]), num(k[3]), num(k[4]), num(k[6]) / num(k[4]) || 0])), { start: from, end: to });
  });
};

const last = (venue: string) => (symbol: string, interval: string) => rows(venue, symbol, interval, {}, 2, relayed, barMs(interval));

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'kucoin-spot': () => tradeCandles(kucoinSocket('kucoin-spot'), last('kucoin-spot')),
  'kucoin-perp': () => tradeCandles(kucoinSocket('kucoin-perp'), last('kucoin-perp'), (symbol) => relayed(contractSize.url(symbol)).then((body) => contractSize.read(body, symbol))),
};
