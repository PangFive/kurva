/**
 * HashKey Global: spot (`BTCUSDT`) and USDT perpetuals (`BTCUSDT-PERPETUAL`,
 * sized in contracts), on one socket.
 *
 * Here: its socket (`hashkeySocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

const URLS = ['wss://stream-glb.hashkey.com/quote/ws/v1'];

/**
 * HashKey: one request a market and topic. A day of trades comes on
 * subscribing, then each one; a minute back is kept. `m` is whether the buyer
 * made the market, so the taker sold when it is true. The book comes whole.
 * A socket that has not pinged in five minutes is closed.
 */
export function hashkeySocket(relayed: string[]): TradeSocket {
  return {
    urls: [...URLS, ...relayed],
    books: true,
    frames: (op, what, symbol) => [{ symbol, topic: what === 'book' ? 'depth' : 'trade', event: op === 'subscribe' ? 'sub' : 'cancel', params: { binary: false } }],
    read(m) {
      if (!Array.isArray(m.data)) return null;
      const symbol = String(m.symbol);
      const rows = m.data as Json[];
      if (m.topic === 'trade') {
        const since = Date.now() - 60_000;
        return { symbol, fills: rows.filter((t) => num(t.t) >= since).map((t) => ({ time: num(t.t), price: num(t.p), qty: num(t.q), buy: t.m === false })) };
      }
      if (m.topic === 'depth' && rows[0]) return { symbol, book: book(true, rows[0].b, rows[0].a) };
      return null;
    },
    heartbeat: { ping: 1 },
  };
}
