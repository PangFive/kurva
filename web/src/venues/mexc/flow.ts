/**
 * MEXC: USDT perpetuals (`BTC_USDT`, sized in contracts).
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import type { Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { mexcSocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'mexc-perp': () => tradeFlow(mexcSocket()),
};
