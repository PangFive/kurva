/**
 * The trades behind the Big traders study, all of them taken in this browser,
 * nothing recorded anywhere. Live, the market's own trade stream (the socket
 * the DOM and tape share) hands every fill to the engine, which joins the
 * fills of one taker order as the reference does. Before the page opened, the
 * large-trade feed (`/api/feeds/large-trades`: each an exchange aggregate trade
 * over the feed's own floor for the coin, about $1M for BTC) gives the big
 * trades back as far as the study's History asks; and where the stream drops
 * a while (the connection lost, the computer asleep), the feed fills the hole
 * once it is back.
 */
import { parseMarket } from './markets';
import { listenPrints } from './orderflow';

/** A row as the large-trade feed sends it. */
interface Row {
  id?: number;
  turnoverTime?: number | string;
  price?: number | string;
  baseVol?: number | string;
  side?: number | string;
  turnoverNumber?: number | string;
}

/** `[time, price, qty, buy (1 or 0), trades]`. */
type OrderRow = [number, number, number, number, number];

/** The feed sends at most this many a call, oldest first. */
const PAGE = 2000;
/** How many pages one stretch fetches at most. */
const MAX_PAGES = 60;
/** How often the live fills heard are handed on. */
const FLUSH_MS = 250;
/** The shortest drop of the stream filled from the feed. */
const HOLE_MS = 3_000;

export interface BigTradesWatch {
  setSpan(span: number): void;
  stop(): void;
}

export interface BigTradesOptions {
  /** How far back before the page opened the feed is read, in ms. */
  span: number;
  /** The study's minimum, in coins: no feed trade smaller is sent on. */
  min: number;
}

export interface BigTradesHands {
  /** The feed's trades, `[time, price, qty, buy (1 or 0), trades, …]`, oldest first: all of them each time. */
  history(flat: Float64Array): void;
  /** Live fills, `[time, price, coins, bought (1 or 0), …]`, oldest first; `fresh` the first of this watch. */
  fills(flat: Float64Array, fresh: boolean): void;
}

function read(r: Row): OrderRow | null {
  const t: OrderRow = [Number(r.turnoverTime), Number(r.price), Number(r.baseVol), Number(r.side) === 2 ? 1 : 0, Math.max(1, Number(r.turnoverNumber) || 1)];
  return Number.isFinite(t[0]) && t[1] > 0 && t[2] > 0 ? t : null;
}

/** The large-trade feed's trades from `startMs` to `endMs` (both in), by id, paged on. */
async function feedRows(market: string, startMs: number, endMs: number, into: Map<number, OrderRow>, alive: () => boolean): Promise<void> {
  let start = Math.floor(startMs / 1000);
  const end = Math.ceil(endMs / 1000);
  for (let page = 0; page < MAX_PAGES && start < end && alive(); page++) {
    const res = await fetch(`/api/feeds/large-trades?market=${encodeURIComponent(market)}&startTime=${start}&endTime=${end}`).catch(() => null);
    if (!res?.ok) return;
    const body = (await res.json().catch(() => null)) as { list?: Row[] } | null;
    const rows = Array.isArray(body?.list) ? body.list : [];
    let last = 0;
    for (const row of rows) {
      const t = read(row);
      if (!t || t[0] < startMs || t[0] > endMs) continue;
      into.set(Number(row.id), t);
      last = Math.max(last, t[0]);
    }
    if (rows.length < PAGE || last === 0) return;
    const next = Math.floor(last / 1000);
    if (next <= start) return;
    start = next;
  }
}

/** The rows at least `min`, oldest first, flattened for the engine. */
function flatten(rows: Iterable<OrderRow>, min: number): Float64Array {
  const kept = [...rows].filter((r) => r[2] >= min).sort((a, b) => a[0] - b[0]);
  const flat = new Float64Array(kept.length * 5);
  kept.forEach((r, i) => flat.set(r, i * 5));
  return flat;
}

/** Watches `market`'s big trades: the feed's from `span` before now, then every live fill as it comes. */
export function watchBigTrades(market: string, hands: BigTradesHands, options: BigTradesOptions): BigTradesWatch {
  const venue = parseMarket(market)?.venue;
  if (!venue || venue === 'index' || venue === 'idx') {
    return { setSpan() {}, stop() {} };
  }
  let alive = true;
  const isAlive = () => alive;
  const opened = Date.now();
  /** The feed's trades before the first live fill, and those of the stream's holes since. */
  const before = new Map<number, OrderRow>();
  const holes = new Map<number, OrderRow>();
  /** The first live fill's time: the feed's own trades after it are the stream's, already in. */
  let liveFrom: number | null = null;
  let lastFill = 0;
  /** Where the stream dropped, from its last fill; filled from the feed once a fill comes again. */
  let droppedAt: number | null = null;
  let pending: number[] = [];
  let fresh = true;

  let earliest = opened;
  const handHistory = () => {
    const cut = liveFrom ?? Infinity;
    const rows = [...[...before.values()].filter((r) => r[0] < cut), ...holes.values()];
    hands.history(flatten(rows, options.min));
  };
  const loadSpan = (span: number) => {
    const targetStart = opened - Math.max(0, span);
    if (targetStart >= earliest) return;
    const endMs = earliest;
    earliest = targetStart;
    void feedRows(market, targetStart, endMs, before, isAlive).then(() => alive && handHistory());
  };
  // Back to `span` before now: what the page had not heard.
  loadSpan(options.span);

  const flush = () => {
    if (!pending.length) return;
    hands.fills(Float64Array.from(pending), fresh);
    fresh = false;
    pending = [];
  };
  const timer = setInterval(flush, FLUSH_MS);
  const off = listenPrints(market, {
    print(time, price, qty, buy) {
      if (!alive) return;
      if (liveFrom === null) {
        liveFrom = time;
        handHistory();
      }
      if (droppedAt !== null) {
        const from = droppedAt;
        droppedAt = null;
        if (time - from >= HOLE_MS) void feedRows(market, from + 1, time - 1, holes, isAlive).then(() => alive && handHistory());
      }
      lastFill = Math.max(lastFill, time);
      pending.push(time, price, qty, buy ? 1 : 0);
    },
    state(state) {
      // Dropped: from the last fill heard to the next one is a hole.
      if (state !== 'live' && lastFill > 0 && droppedAt === null) droppedAt = lastFill;
    },
  });
  return {
    setSpan: loadSpan,
    stop() {
      alive = false;
      clearInterval(timer);
      off();
    },
  };
}
