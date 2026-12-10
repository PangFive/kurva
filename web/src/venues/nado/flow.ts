/**
 * Nado: perpetuals named by product number, sized in coins (scaled by 10^18).
 *
 * Here: every trade (`FLOW`), for the tape and footprints; its book reaches no
 * page (see socket).
 */
import type { Protocol } from '../kit';
import { tradeFlow } from '../kit-trades';
import { nadoSocket } from './socket';

/** Every trade: sockets for the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'nado-perp': () => tradeFlow(nadoSocket()),
};
