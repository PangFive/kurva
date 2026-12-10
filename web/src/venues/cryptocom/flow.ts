/**
 * Crypto.com Exchange: spot and perpetuals, sized in coins, on one socket.
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import { relay, type Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { cryptocomSocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'cryptocom-spot': () => tradeFlow(cryptocomSocket(relay('cryptocom-spot'))),
  'cryptocom-perp': () => tradeFlow(cryptocomSocket(relay('cryptocom-perp'))),
};
