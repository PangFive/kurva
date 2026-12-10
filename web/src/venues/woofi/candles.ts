/**
 * WOOFi Pro: perpetuals on Orderly's order book (`PERP_BTC_USDC`, sized in
 * coins). Its socket streams no candles here, only trades (kit-trades).
 *
 * Here: its chart socket (`CANDLES`) and candle pages (`rows`).
 */
import { num, sec, type Protocol, type Row, type Rows } from '../kit';
import { byTime, direct, inRange } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { woofiSocket } from './socket';

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) =>
  // Asked by time in seconds; columns, oldest first. Its own candle page wants an account, its chart feed does not.
  byTime(range, Math.min(limit, 1000), ms, async (from, to) => {
    const d = (await getJson(`https://api.orderly.org/v1/tv/history?symbol=${native}&resolution=${interval === '1d' ? '1D' : barMs(interval) / 60_000}&from=${sec(from)}&to=${sec(to)}`)) as { s?: string; t?: number[]; o: number[]; h: number[]; l: number[]; c: number[]; v: number[] };
    if (d.s === 'no_data') return [];
    if (d.s !== 'ok' || !Array.isArray(d.t)) throw new Error('Orderly refused the candle request');
    return inRange(d.t.map((t, i): Row => [t * 1000, num(d.o[i]), num(d.h[i]), num(d.l[i]), num(d.c[i]), num(d.v[i])]), { start: from, end: to });
  });

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'woofi-perp': () => tradeCandles(woofiSocket(), (symbol, interval) => rows('woofi-perp', symbol, interval, {}, 2, direct, barMs(interval))),
};
