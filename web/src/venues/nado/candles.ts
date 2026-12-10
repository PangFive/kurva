/**
 * Nado: perpetuals named by product number, prices and sizes scaled by 10^18.
 * Its candles are a POST a page may not make, so they come through the
 * server's relay; its socket streams no candles here, only trades (kit-trades).
 *
 * Here: its chart socket (`CANDLES`) and candle pages (`rows`).
 */
import { sec, type Json, type Protocol, type Row, type Rows } from '../kit';
import { inRange, oldestFirst } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { nadoSocket, x18 } from './socket';

const ARCHIVE = 'https://api.prod.nado.xyz/archive/v1';

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (_venue, native, interval, range, limit) => {
  // Five hundred at most, newest first, up to `max_time`; the length in seconds.
  const query = { candlesticks: { product_id: Number(native), granularity: barMs(interval) / 1000, max_time: sec(range.end ?? Date.now()), limit: Math.min(limit, 500) } };
  const res = await fetch(`/api/relay/rest?url=${encodeURIComponent(ARCHIVE)}`, { method: 'POST', body: JSON.stringify(query) });
  const body = (await res.json()) as { candlesticks?: Json[]; error?: string };
  if (!Array.isArray(body.candlesticks)) throw new Error(body.error || 'Nado refused the candle request');
  return inRange(oldestFirst(body.candlesticks.map((k): Row => [Number(k.timestamp) * 1000, x18(k.open_x18), x18(k.high_x18), x18(k.low_x18), x18(k.close_x18), x18(k.volume)])), range);
};

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'nado-perp': () => tradeCandles(nadoSocket(), (symbol, interval) => rows('nado-perp', symbol, interval, {}, 2, () => Promise.resolve(null), barMs(interval))),
};
