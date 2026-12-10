/**
 * Bithumb: spot in won, on Upbit's API to the letter (see upbit) from its own
 * hosts. Its socket streams no candles, only trades (kit-trades).
 *
 * Here: its chart socket (`CANDLES`) and candle pages (`rows`).
 */
import { relay, type Protocol, type Rows } from '../kit';
import { direct } from '../kit-bars';
import { barMs, tradeCandles } from '../kit-trades';
import { KRW_NAMES, upbitRows } from '../upbit/candles';
import { upbitSocket } from '../upbit/socket';

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = (venue, native, interval, range, limit, getJson) => upbitRows('api.bithumb.com', true, native, KRW_NAMES[interval] ?? 'days', range, limit, getJson);

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'bithumb-spot': () => tradeCandles(upbitSocket(['wss://ws-api.bithumb.com/websocket/v1', ...relay('bithumb-spot')]), (symbol, interval) => rows('bithumb-spot', symbol, interval, {}, 2, direct, barMs(interval))),
};
