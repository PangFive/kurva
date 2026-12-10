/**
 * WOOFi Pro: perpetuals on Orderly's order book, sized in coins.
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import type { Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { woofiSocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'woofi-perp': () => tradeFlow(woofiSocket()),
};
