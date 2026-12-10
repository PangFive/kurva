/**
 * HashKey Global: spot and USDT perpetuals (sized in contracts), on one socket.
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import { relay, type Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { hashkeySocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'hashkey-spot': () => tradeFlow(hashkeySocket(relay('hashkey-spot'))),
  'hashkey-perp': () => tradeFlow(hashkeySocket(relay('hashkey-perp'))),
};
