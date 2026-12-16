/**
 * Nado: perpetuals named by product number (`2`), prices and sizes integers
 * scaled by 10^18. Its socket sends compressed frames only, which the server's
 * relay cannot carry, so it is reached directly alone.
 *
 * Here: its socket (`nadoSocket`), described once for the chart and the tape
 * (kit-trades).
 */
import { num } from '../kit.ts';
import type { TradeSocket } from '../kit-trades.ts';

export const NADO_SOCKET = 'wss://api.prod.nado.xyz/gateway/v1/subscribe';

/**
 * A price or a size Nado scales by 10^18, read by moving the point in its
 * digits: dividing by 1e18 leaves a price like 46783.299999999996.
 */
export function x18(v: unknown): number {
  if (typeof v !== 'string' || !/^-?\d+$/.test(v)) return num(v) / 1e18;
  const minus = v.startsWith('-');
  const digits = (minus ? v.slice(1) : v).padStart(19, '0');
  return Number(`${minus ? '-' : ''}${digits.slice(0, -18)}.${digits.slice(-18)}`);
}

/**
 * Nado: one request a market. Times are nanoseconds; `is_taker_buyer` says the
 * side. Its book comes as changes with no snapshot a page can ask for, so the
 * DOM has none. It wants a ping every thirty seconds.
 */
const ms = (v: unknown): number => (typeof v === 'string' && /^\d+$/.test(v) ? Number(v.slice(0, -6) || '0') : Math.floor(num(v) / 1e6));

export function nadoSocket(): TradeSocket {
  return {
    urls: [NADO_SOCKET],
    books: false,
    frames: (op, _what, symbol) => [{ method: op, stream: { type: 'trade', product_id: Number(symbol) }, id: Number(symbol) }],
    read: (m) => (m.type === 'trade' ? { symbol: String(m.product_id), fills: [{ time: ms(m.timestamp), price: x18(m.price), qty: Math.abs(x18(m.taker_qty)), buy: m.is_taker_buyer === true }] } : null),
    heartbeat: { method: 'ping', id: 0 },
  };
}
