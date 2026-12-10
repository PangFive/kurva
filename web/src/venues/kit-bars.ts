/**
 * Helpers for candle loaders and chart sockets (see kit): bars, ranges, pages
 * asked by time, requests spaced out, a day folded from hours.
 */
import { DAY_MS, num, type Range, type Row, type StreamMsg, type Emit } from './kit';

/** An exchange's answer as JSON, through the relay where the exchange answers no browser or this network blocks it. */
export const relayed = (url: string): Promise<unknown> => fetch(`/api/relay/rest?url=${encodeURIComponent(url)}`).then((res) => res.json());
export const direct = (url: string): Promise<unknown> => fetch(url).then((res) => res.json(), () => relayed(url));

/** A forming bar: these exchanges' candle streams carry no comparable trade id, so each is taken whole. */
export const bar = (openTime: number, open: unknown, high: unknown, low: unknown, close: unknown, volume: number, closed = false): StreamMsg => ({ kind: 'kline', openTime, open: num(open), high: num(high), low: num(low), close: num(close), volume, lastTradeId: 0, closed });

export const inRange = (list: Row[], range: Range): Row[] => list.filter((r) => (range.start === undefined || r[0]! >= range.start) && (range.end === undefined || r[0]! <= range.end));

/** Rows from the exchange's own order, whichever it is, oldest first. */
export const oldestFirst = (list: Row[]): Row[] => list.sort((a, b) => a[0]! - b[0]!);

export const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const nextAt = new Map<string, number>();

/**
 * The least time between two requests to an exchange that counts them tightly,
 * since a chart's history asks a dozen pages at once: Coinbase takes ten public
 * requests a second, and HTX answers a few together with "request limit".
 */
export async function spaced(exchange: string, ms: number): Promise<void> {
  const at = Math.max(Date.now(), nextAt.get(exchange) ?? 0);
  nextAt.set(exchange, at + ms);
  await wait(at - Date.now());
}

/**
 * Bars from an exchange that is asked by time, a page's span at most (`read`).
 * A thin market has fewer bars than its span has minutes and a short page reads
 * as the start of its history, so asked from the end alone, this looks further
 * back before coming up short.
 */
export async function byTime(range: Range, limit: number, ms: number, read: (from: number, to: number) => Promise<Row[]>): Promise<Row[]> {
  const end = range.end ?? Date.now();
  if (range.start !== undefined) return read(Math.max(range.start, end - limit * ms, 0), end);
  const span = Math.max(limit, 200) * ms;
  let found: Row[] = [];
  let to = end;
  for (let i = 0; i < 6 && found.length < limit && to > 0; i++) {
    found = [...(await read(Math.max(to - span, 0), to)), ...found];
    to -= span + 1;
  }
  return found.slice(-limit);
}

/**
 * The UTC day, for an exchange whose own days start elsewhere: folded from its
 * hours, the ones before this asked for once and the one under way from the
 * stream. It is the page's day feed that asks, for a watchlist's change and
 * volume since 00:00 UTC; a chart folds its own. Hours are read on the first
 * frame after subscribing, which is what carries somewhere to send the day.
 */
export function folder(load: (symbol: string) => Promise<Row[]>) {
  /** Each followed market's hours by time; null until they are read. */
  const days = new Map<string, Map<number, Row> | null>();
  const send = (symbol: string, emit: Emit) => {
    const start = Math.floor(Date.now() / DAY_MS) * DAY_MS;
    const hours = [...(days.get(symbol)?.values() ?? [])].filter((r) => r[0]! >= start).sort((a, b) => a[0]! - b[0]!);
    if (hours.length === 0) return;
    emit(`day|${symbol}`, bar(start, hours[0]![1], Math.max(...hours.map((r) => r[2]!)), Math.min(...hours.map((r) => r[3]!)), hours[hours.length - 1]![4], hours.reduce((sum, r) => sum + r[5]!, 0)));
  };
  return {
    want: (symbol: string) => void days.set(symbol, null),
    drop: (symbol: string) => void days.delete(symbol),
    heard(emit: Emit) {
      for (const [symbol, hours] of days) {
        if (hours) continue;
        days.set(symbol, new Map());
        load(symbol).then(
          (rows) => {
            const held = days.get(symbol);
            if (!held) return;
            for (const r of rows) if (!held.has(r[0]!)) held.set(r[0]!, r);
            send(symbol, emit);
          },
          // Not read: tried again on a frame a little later.
          () => void setTimeout(() => days.has(symbol) && days.set(symbol, null), 10_000),
        );
      }
    },
    hour(symbol: string, row: Row, emit: Emit) {
      const held = days.get(symbol);
      if (!held) return;
      held.set(row[0]!, row);
      send(symbol, emit);
    },
  };
}

/** How often the last bars are asked for between an exchange's trades. */
const BARS_MS = 5_000;

/**
 * For an exchange that streams no candles, only every trade. The chart folds
 * those into its bar, as it does Binance's trades, but a bar starts only from a
 * candle, so a quiet market would stop for good. Its last two come from REST
 * every few seconds, and being older than any trade they correct the bar without
 * rewinding it (see LiveFeed). The socket's frames keep the time, so nothing is
 * asked for once the socket is gone.
 */
export function barAsker(charts: Set<string>, load: (topic: string) => Promise<Row[]>) {
  let asked = 0;
  let asking = false;
  const askAll = async (emit: Emit) => {
    for (const topic of [...charts]) {
      const list = await load(topic).catch((): Row[] => []);
      if (charts.has(topic)) for (const r of list) emit(topic, bar(r[0]!, r[1], r[2], r[3], r[4], r[5]!));
    }
  };
  return (emit: Emit) => {
    if (asking || Date.now() - asked < BARS_MS) return;
    asked = Date.now();
    asking = true;
    void askAll(emit).finally(() => (asking = false));
  };
}

/** Where a bar of a length holding `at` starts: on UTC boundaries, a week on Monday, a month on its first. */
export function barOpen(ms: number | undefined, interval: string, at: number): number {
  if (ms) return Math.floor(at / ms) * ms;
  if (interval === '1w') return Math.floor((at - 4 * DAY_MS) / (7 * DAY_MS)) * 7 * DAY_MS + 4 * DAY_MS;
  const d = new Date(at);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1);
}
