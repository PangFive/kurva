/**
 * Poloniex: spot and USDT perpetuals (sized in contracts).
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import type { Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { poloniexSocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'poloniex-spot': () => tradeFlow(poloniexSocket('poloniex-spot')),
  'poloniex-perp': () => tradeFlow(poloniexSocket('poloniex-perp')),
};
