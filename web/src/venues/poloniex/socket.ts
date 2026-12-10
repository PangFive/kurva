/**
 * Poloniex: spot (`BTC_USDT`) and USDT perpetuals (`BTC_USDT_PERP`, sized in
 * contracts).
 *
 * Here: its sockets (`poloniexSocket`), described once for the chart and the
 * DOM (kit-trades).
 */
import { num, relay, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

/**
 * One request a market and channel. Spot names the taker's side `takerSide`
 * and its size `quantity`; the perpetuals `side` and `qty`. The book comes
 * whole once, then as changes. A socket quiet for a minute is closed.
 */
export function poloniexSocket(venue: 'poloniex-spot' | 'poloniex-perp'): TradeSocket {
  const perp = venue === 'poloniex-perp';
  return {
    urls: [perp ? 'wss://ws.poloniex.com/ws/v3/public' : 'wss://ws.poloniex.com/ws/public', ...relay(venue)],
    books: true,
    frames: (op, what, symbol) => [{ event: op, channel: [what === 'book' ? 'book_lv2' : 'trades'], symbols: [symbol] }],
    read(m) {
      const rows = Array.isArray(m.data) ? (m.data as Json[]) : [];
      const symbol = String(rows[0]?.symbol ?? rows[0]?.s ?? '');
      if (!symbol) return null;
      if (m.channel === 'trades') return { symbol, fills: rows.map((t) => ({ time: num(t.createTime ?? t.cT), price: num(t.price ?? t.px), qty: num(t.quantity ?? t.qty), buy: (t.takerSide ?? t.side) === 'buy' })) };
      if (m.channel === 'book_lv2') return { symbol, book: book(m.action !== 'update', rows[0]!.bids, rows[0]!.asks) };
      return null;
    },
    heartbeat: { event: 'ping' },
  };
}
