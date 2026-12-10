/**
 * Upbit: spot, in won, bitcoin and USDT, named quote first (`KRW-BTC`).
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import { relay, type Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { upbitSocket } from './socket';

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'upbit-spot': () => tradeFlow(upbitSocket(['wss://api.upbit.com/websocket/v1', ...relay('upbit-spot')])),
};
