/**
 * Upbit: spot, in won, bitcoin and USDT, named quote first (`KRW-BTC`).
 * Bithumb speaks the same API.
 *
 * Here: its socket (`upbitSocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, type Json } from '../kit';
import { book } from '../kit-frames';
import type { TradeSocket } from '../kit-trades';

/**
 * Upbit and Bithumb: every request names all a socket follows and replaces the
 * one before, so each carries the whole list. Frames use the `SIMPLE` field
 * names; `ab` is the taker's side, `BID` a buy; the book is its best fifteen a
 * side, whole. A quiet socket is closed after two minutes, and `PING` is answered.
 */
export function upbitSocket(urls: string[]): TradeSocket {
  return {
    urls,
    books: true,
    frames(_op, _what, _symbol, now) {
      const types = [...(now.trades.length ? [{ type: 'trade', codes: now.trades }] : []), ...(now.book.length ? [{ type: 'orderbook', codes: now.book }] : [])];
      return types.length ? [[{ ticket: 'muara' }, ...types, { format: 'SIMPLE' }]] : [];
    },
    read(m) {
      const symbol = String(m.cd);
      if (m.ty === 'trade') return { symbol, fills: [{ time: num(m.ttms), price: num(m.tp), qty: num(m.tv), buy: m.ab === 'BID' }] };
      if (m.ty === 'orderbook' && Array.isArray(m.obu)) {
        const units = m.obu as Json[];
        return { symbol, book: book(true, units.map((u) => [u.bp, u.bs]), units.map((u) => [u.ap, u.as])) };
      }
      return null;
    },
    heartbeat: 'PING',
  };
}
