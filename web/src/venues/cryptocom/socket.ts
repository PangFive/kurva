/**
 * Crypto.com Exchange: spot (`BTC_USDT`) and perpetuals (`BTCUSD-PERP`),
 * sized in coins, on one socket.
 *
 * Here: its socket (`cryptocomSocket`), described once for the chart and the
 * DOM (kit-trades).
 */
import { num, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

const URLS = ['wss://stream.crypto.com/exchange/v1/market'];

/**
 * Crypto.com: updates come with id -1; the answer to subscribing carries the
 * last trades, already past, and is skipped. `s` is the taker's side. The book
 * is its best fifty a side, whole. Its heartbeat wants an answer with the same
 * id, or the socket is closed.
 */
export function cryptocomSocket(relayed: string[]): TradeSocket {
  return {
    urls: [...URLS, ...relayed],
    books: true,
    frames: (op, what, symbol) => [
      what === 'book'
        ? { id: 1, method: op, params: { channels: [`book.${symbol}.50`], book_subscription_type: 'SNAPSHOT', book_update_frequency: 500 } }
        : { id: 1, method: op, params: { channels: [`trade.${symbol}`] } },
    ],
    read(m) {
      const r = m.result as Json | undefined;
      if (m.id !== -1 || !r || !Array.isArray(r.data)) return null;
      const symbol = String(r.instrument_name);
      const rows = r.data as Json[];
      if (r.channel === 'trade') return { symbol, fills: rows.map((t) => ({ time: num(t.t), price: num(t.p), qty: num(t.q), buy: t.s === 'BUY' })) };
      if (r.channel === 'book' && rows[0]) return { symbol, book: book(true, rows[0].bids, rows[0].asks) };
      return null;
    },
    reply: (m) => (m.method === 'public/heartbeat' ? { id: m.id, method: 'public/respond-heartbeat' } : undefined),
  };
}
