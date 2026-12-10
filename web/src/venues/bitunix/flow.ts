/**
 * Bitunix: perpetuals, sized in coins. Its REST answers no page, so candles
 * come through the server's relay.
 *
 * Here: every trade and the order book (`FLOW`), for the DOM, the tape and
 * footprints.
 */
import { num, relay, type Json, type Protocol } from '../kit';
import { book } from '../kit-frames';

/**
 * Bitunix: sizes in coins. A trade's own time is to the second, so the frame's is
 * taken. The book is its best fifteen a side, whole, several times a second: the
 * full book is every level, tens of thousands, in each frame. Any number pinged is
 * answered, and a socket that says nothing for a minute is closed.
 */
function flowSocket(urls: string[]): Protocol {
  return {
    urls,
    topic: (spec) => `${spec.kind === 'book' ? 'depth_book15' : 'trade'}|${spec.symbol}`,
    frames: (op, topics) => [{ op, args: topics.map((t) => ({ symbol: t.split('|')[1], ch: t.split('|')[0] })) }],
    read(m, emit) {
      const topic = `${m.ch}|${m.symbol}`;
      if (m.ch === 'trade' && Array.isArray(m.data)) {
        for (const t of m.data as Json[]) emit(topic, { kind: 'print', time: num(m.ts), price: num(t.p), qty: num(t.v), buy: t.s === 'buy' });
      } else if (m.ch === 'depth_book15' && m.data && typeof m.data === 'object') {
        emit(topic, book(true, (m.data as Json).b, (m.data as Json).a));
      }
    },
    heartbeat: { op: 'ping', ping: 1 },
  };
}

/** Every trade and the book: sockets for the DOM, the tape and footprints, by name. */
export const FLOW: Record<string, () => Protocol> = {
  'bitunix-perp': () => flowSocket(['wss://fapi.bitunix.com/public/', ...relay('bitunix-perp')]),
};
