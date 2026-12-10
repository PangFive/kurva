/**
 * MEXC: USDT perpetuals (`BTC_USDT`, sized in contracts). Its spot socket
 * speaks only protobuf, so spot is left out.
 *
 * Here: its socket (`mexcSocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, relay, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

/**
 * MEXC: one request a market and topic. `T` is the taker's side, 1 a buy; the
 * book is its best twenty a side, whole. A socket that has not pinged in a
 * minute is closed.
 */
export function mexcSocket(): TradeSocket {
  return {
    urls: ['wss://contract.mexc.com/edge', ...relay('mexc-perp')],
    books: true,
    frames: (op, what, symbol) => [{ method: `${op === 'subscribe' ? 'sub' : 'unsub'}.${what === 'book' ? 'depth.full' : 'deal'}`, param: what === 'book' ? { symbol, limit: 20 } : { symbol } }],
    read(m) {
      const symbol = String(m.symbol);
      if (m.channel === 'push.deal' && Array.isArray(m.data)) return { symbol, fills: (m.data as Json[]).map((t) => ({ time: num(t.t), price: num(t.p), qty: num(t.v), buy: t.T === 1 })) };
      if (m.channel === 'push.depth.full' && m.data) return { symbol, book: book(true, (m.data as Json).bids, (m.data as Json).asks) };
      return null;
    },
    heartbeat: { method: 'ping' },
  };
}
