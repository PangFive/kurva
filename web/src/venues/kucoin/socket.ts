/**
 * KuCoin: spot (`BTC-USDT`) and USDT perpetuals (`XBTUSDTM`, sized in
 * contracts). Its sockets want a token handed out by a POST no page may make,
 * so they are reached through the server's relay alone, which asks for it.
 *
 * Here: its sockets (`kucoinSocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, relay, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

/**
 * KuCoin: one topic a market. `side` is the taker's; times are nanoseconds.
 * The book is its best fifty a side, whole. A socket that has not pinged in
 * eighteen seconds is closed.
 */
export function kucoinSocket(venue: 'kucoin-spot' | 'kucoin-perp'): TradeSocket {
  const perp = venue === 'kucoin-perp';
  const topic = (what: 'trades' | 'book', symbol: string) => (what === 'book' ? `/${perp ? 'contractMarket' : 'spotMarket'}/level2Depth50:${symbol}` : `${perp ? '/contractMarket/execution' : '/market/match'}:${symbol}`);
  return {
    urls: relay(venue),
    books: true,
    frames: (op, what, symbol) => [{ id: `${op}-${what}-${symbol}`, type: op, topic: topic(what, symbol), response: true }],
    read(m) {
      if (m.type !== 'message' || !m.data) return null;
      const d = m.data as Json;
      const symbol = String(m.topic).split(':')[1] ?? '';
      if (m.subject === 'level2') return { symbol, book: book(true, d.bids, d.asks) };
      const ns = d.ts ?? d.time;
      return { symbol, fills: [{ time: Math.floor(num(ns) / 1e6), price: num(d.price), qty: num(d.size), buy: d.side === 'buy' }] };
    },
    heartbeat: { id: 'ping', type: 'ping' },
  };
}
