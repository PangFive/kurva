/**
 * For an exchange whose socket streams trades and a book but no candles, as
 * the newest ones here do: the exchange module describes its socket once (a
 * `TradeSocket`), and this makes both its chart socket and its DOM and tape
 * socket from it. The chart folds each trade into its bar, and the last bars
 * are asked for every few seconds to correct it (kit-bars' `barAsker`), as on
 * Coinbase and Bitstamp.
 */
import { DAY_MS, HOUR_MS, type BookMsg, type Json, type Protocol, type Row } from './kit';
import { barAsker } from './kit-bars';

const BAR_MS: Record<string, number> = { '1m': 60_000, '3m': 180_000, '5m': 300_000, '15m': 900_000, '30m': 1_800_000, '1h': HOUR_MS, '2h': 2 * HOUR_MS, '4h': 4 * HOUR_MS, '6h': 6 * HOUR_MS, '8h': 8 * HOUR_MS, '12h': 12 * HOUR_MS, '1d': DAY_MS, '1w': 7 * DAY_MS };

/** A bar's length, for the loaders here, which carry no history module: a month counts thirty days. */
export const barMs = (interval: string): number => BAR_MS[interval] ?? 30 * DAY_MS;

/** A trade as a socket reads it, in the exchange's own sizes. */
export interface Fill {
  time: number;
  price: number;
  qty: number;
  /** The taker bought. */
  buy: boolean;
}

/** What a frame carried: the market it is about, its trades, or its book. */
export interface Heard {
  symbol: string;
  fills?: Fill[];
  book?: BookMsg;
}

/** The markets a socket follows, for exchanges whose every request names all of them. */
export interface Following {
  trades: string[];
  book: string[];
}

/** An exchange's trade socket, described once. */
export interface TradeSocket {
  urls: string[];
  /**
   * Frames that start or stop a market's trades or book. `now` is what the
   * socket follows once these are sent, for an exchange whose request
   * replaces the last one.
   */
  frames(op: 'subscribe' | 'unsubscribe', what: 'trades' | 'book', symbol: string, now: Following): unknown[];
  read(msg: Json): Heard | null;
  /** Whether it sends a book the DOM can take whole. */
  books: boolean;
  heartbeat?: unknown;
  reply?(msg: Json): unknown;
  open?: unknown[];
  socket?: Protocol['socket'];
}

/** Who follows what on one socket, so a market shared by two topics is asked for once. */
function tally() {
  const counts = { trades: new Map<string, number>(), book: new Map<string, number>() };
  const now = (): Following => ({ trades: [...counts.trades.keys()], book: [...counts.book.keys()] });
  /** Whether this changes what the exchange is asked for. */
  const step = (op: 'subscribe' | 'unsubscribe', what: 'trades' | 'book', symbol: string): boolean => {
    const held = counts[what].get(symbol) ?? 0;
    const next = held + (op === 'subscribe' ? 1 : -1);
    if (next <= 0) counts[what].delete(symbol);
    else counts[what].set(symbol, next);
    return op === 'subscribe' ? held === 0 : next === 0 && held > 0;
  };
  return { now, step };
}

/**
 * A chart socket from a trade socket. `last` reads a market's last two bars
 * from REST; `coins` how many coins one of its contracts is, where sizes are
 * contracts (a trade's size counts once that is known).
 */
export function tradeCandles(socket: TradeSocket, last: (symbol: string, interval: string) => Promise<Row[]>, coins?: (symbol: string) => Promise<number>): Protocol {
  const charts = new Set<string>();
  const sizes = new Map<string, number>();
  const { now, step } = tally();
  const parts = (topic: string) => topic.split('|') as [string, string];
  const ask = barAsker(charts, (topic) => last(...parts(topic)));
  return {
    urls: socket.urls,
    quiet: true,
    topic: (spec) => (spec.kind === 'kline' ? `${spec.symbol}|${spec.interval}` : ''),
    frames: (op, topics) =>
      topics.flatMap((topic) => {
        const [symbol] = parts(topic);
        if (op === 'subscribe') charts.add(topic);
        else charts.delete(topic);
        if (op === 'subscribe' && !sizes.has(symbol)) {
          sizes.set(symbol, coins ? 0 : 1);
          coins?.(symbol).then((n) => sizes.set(symbol, n), () => sizes.delete(symbol));
        }
        return step(op, 'trades', symbol) ? socket.frames(op, 'trades', symbol, now()) : [];
      }),
    read(m, emit) {
      const heard = socket.read(m);
      for (const fill of heard?.fills ?? []) {
        const size = sizes.get(heard!.symbol) ?? 0;
        for (const topic of charts) if (parts(topic)[0] === heard!.symbol) emit(topic, { kind: 'trade', time: fill.time, price: fill.price, qty: fill.qty * size, lastTradeId: 1 });
      }
      ask(emit);
    },
    heartbeat: socket.heartbeat,
    reply: socket.reply,
    open: socket.open,
    socket: socket.socket,
  };
}

/** A DOM and tape socket from a trade socket: sizes as the exchange sends them (lib/orderflow makes contracts coins). */
export function tradeFlow(socket: TradeSocket): Protocol {
  const { now, step } = tally();
  return {
    urls: socket.urls,
    topic: (spec) => (spec.kind === 'book' ? (socket.books ? `book|${spec.symbol}` : '') : `trades|${spec.symbol}`),
    frames: (op, topics) =>
      topics.flatMap((topic) => {
        const [what, symbol] = topic.split('|') as ['trades' | 'book', string];
        return step(op, what, symbol) ? socket.frames(op, what, symbol, now()) : [];
      }),
    read(m, emit) {
      const heard = socket.read(m);
      if (!heard) return;
      for (const f of heard.fills ?? []) emit(`trades|${heard.symbol}`, { kind: 'print', time: f.time, price: f.price, qty: f.qty, buy: f.buy });
      if (heard.book) emit(`book|${heard.symbol}`, heard.book);
    },
    heartbeat: socket.heartbeat,
    reply: socket.reply,
    open: socket.open,
    socket: socket.socket,
  };
}
