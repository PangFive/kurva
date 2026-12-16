/**
 * Historical footprint feed (`/api/feeds/orderflow`):
 * fetches up to 1000 bars per page for the active `(market, interval)` with
 * `endTime` backward pagination to visible bars and drawn profile/session
 * starts, refetches the latest page after a live stream gap, and packs the
 * 7-column level array `[price, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]`
 * for WASM `set_footprint_ext`.
 */
import { parseMarket, symbolOf } from './markets';
import { tfMs } from './timeframes';

const DAY_MS = 86_400_000;
const WEEK_MS = 7 * DAY_MS;
/** 1970-01-05 00:00 UTC was a Monday. */
const MONDAY_MS = 4 * DAY_MS;
/** Cap on older 1000-bar pages fetched per `ensure` call (~111 days on 5m). */
const MAX_OLDER_PAGES = 32;
/**
 * Hard cap on bars held per market and timeframe, however many pages are read over a visit
 * (25 full pages). Past it the oldest bars go and no older page is asked for: the chart's
 * coverage label shows the gap instead of the page growing (and re-packing, and being
 * copied to the worker) without end.
 */
export const MAX_HISTORY_BARS = 25_000;
/**
 * The same cap on the price levels held in all those bars (a bar of a busy, finely-ticked market holds
 * hundreds): the page's memory, and what is packed and copied to the worker, follow the levels, not the bars.
 */
export const MAX_HISTORY_LEVELS = 500_000;
/**
 * Over a cap, the oldest bars go until the bars and the levels held are this share of it: a page at the cap
 * lets go of a tenth in one go and is then a tenth of the cap from the next, so its whole history is sent to the
 * worker (and re-packed) once in that many bars, not on every bar that closes.
 */
export const CAP_EVICT_TO = 0.9;
/**
 * How long after a bar closes the feed's row for it is trusted whole: the feed lags a little behind the
 * exchange, so the row read the moment the bar closed may still miss its last trades.
 */
export const CLOSE_SETTLE_MS = 5_000;
/** A feed whose newest row is a bar already closed (it lags, or the market was quiet) is asked again this often. */
export const LAG_RECHECK_MS = 30_000;
/**
 * A re-read the server answered with a page that still predates what the read was for (a cached page, a
 * feed that lags, clocks that differ) is not asked again for this long: a `since` the page cannot meet
 * costs one read in this time, not one a tick. The server's own minimum age for a `fresh` read is the same.
 */
export const SETTLE_REREAD_GAP_MS = 3_000;
/** A failed read is tried again after this long, doubling on each failure up to `RETRY_MAX_MS`. */
export const RETRY_BASE_MS = 1_500;
export const RETRY_MAX_MS = 60_000;
/** The server's answer for a venue the history feed does not carry. */
const NO_HISTORY_REASON = 'no history for this venue';

/** When the bar opening at `t` closes: its length on, but a month's bar ends with the calendar month. */
function barCloseMs(t: number, interval: string): number {
  if (interval.endsWith('M')) {
    const d = new Date(t);
    return Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + (Number.parseInt(interval, 10) || 1), d.getUTCDate());
  }
  return t + tfMs(interval);
}

/**
 * The order-flow history feed's instrument for a market, or `null` when the
 * venue has no real per-price order-flow history (never borrows Binance perp).
 */
export function orderflowInstrument(market: string): string | null {
  const ref = parseMarket(market);
  if (!ref) return null;
  const flat = ref.symbol.toUpperCase().replace(/-SWAP$/i, '').replace(/[^A-Z0-9]/g, '');
  if (!flat) return null;
  // OKX and Gate are named by the coin and the feed carries their USDT contracts only: `BTCUSDC` or `BTCUSD`
  // is another contract, and reading it as the USDT one would show another contract's order flow as its own.
  const usdtCoin = flat.endsWith('USDT') && flat.length > 4 ? flat.slice(0, -4) : null;
  switch (ref.venue) {
    case 'binance-perp':
      return `Binance_${flat}`;
    case 'bybit-perp':
      return `Bybit_${flat}`;
    case 'okx-perp':
      return usdtCoin ? `OKX_${usdtCoin}-USDT-SWAP` : null;
    case 'gate-perp':
      return usdtCoin ? `Gate_${usdtCoin}_USDT` : null;
    default:
      return null;
  }
}

/**
 * Whether the page builds this market's footprint itself (the history feed's bars plus this
 * browser's recorded trades) rather than reading the server's recording. A venue the history
 * feed carries needs no recorder: with recording off its bars still come from the feed. Any
 * other venue has per-price data only from this browser's own recording, so it needs it on.
 */
export function browserFootprintWanted(opts: { market: string; serverRecorded: boolean; recorderOn: boolean; recordable: boolean }): boolean {
  if (opts.serverRecorded || !opts.recordable) return false;
  return opts.recorderOn || orderflowInstrument(opts.market) !== null;
}

/** UTC start timestamp (ms) of the earliest of `sessions` periods (including the forming one) at `nowMs`. */
export function sessionPeriodStartMs(period: 0 | 1 | 2, sessions: number, nowMs = Date.now()): number {
  const count = Math.max(1, Math.min(60, Math.round(sessions)));
  if (period === 1) {
    const curWeek = Math.floor((nowMs - MONDAY_MS) / WEEK_MS) * WEEK_MS + MONDAY_MS;
    return curWeek - (count - 1) * WEEK_MS;
  }
  if (period === 2) {
    const d = new Date(nowMs);
    return Date.UTC(d.getUTCFullYear(), d.getUTCMonth() - (count - 1), 1);
  }
  const curDay = Math.floor(nowMs / DAY_MS) * DAY_MS;
  return curDay - (count - 1) * DAY_MS;
}

/** Earliest session start (ms) needed by active footprint-backed `sessiontpo` studies, if any. */
export function sessionTpoStartMs(studies: string, hidden: string, nowMs = Date.now()): number | undefined {
  const off = new Set(
    hidden
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean),
  );
  let earliest = Infinity;
  for (const raw of studies.split(',')) {
    const s = raw.trim();
    if (!s || off.has(s)) continue;
    const [kind, ...p] = s.split(':');
    if (kind !== 'sessiontpo') continue;
    const at = (i: number, d: number) => (p[i] !== undefined && p[i] !== '' && Number.isFinite(Number(p[i])) ? Number(p[i]) : d);
    if (Math.round(at(9, 2)) === 0 || Math.round(at(10, 0)) === 1) continue;
    const pRaw = Math.round(at(0, 0));
    const period: 0 | 1 | 2 = pRaw === 1 ? 1 : pRaw === 2 ? 2 : 0;
    const sessions = Math.max(1, Math.min(60, Math.round(at(1, 10))));
    earliest = Math.min(earliest, sessionPeriodStartMs(period, sessions, nowMs));
  }
  return Number.isFinite(earliest) ? earliest : undefined;
}

/** Earliest timestamp (ms) that footprint/profile history should page back to for the chart's active view and profiles. */
export function profileNeedBeforeMs(opts: {
  visibleFromMs?: number;
  studies: string;
  hidden: string;
  tpoSplit?: string | null;
  tpoFlow?: boolean;
  /**
   * The point times of each fixed-range profile drawn. Only one that is on screen or reaches
   * into the screen counts (its end is not before the screen's left edge): one drawn wholly
   * off to the left, months back, is not paged for until the chart is scrolled to it.
   */
  vprofiles?: readonly (readonly number[])[];
  nowMs?: number;
}): number | undefined {
  const nowMs = opts.nowMs ?? Date.now();
  let earliest = Infinity;
  if (opts.visibleFromMs !== undefined && Number.isFinite(opts.visibleFromMs) && opts.visibleFromMs > 0) {
    earliest = Math.min(earliest, opts.visibleFromMs);
  }
  const stpo = sessionTpoStartMs(opts.studies, opts.hidden, nowMs);
  if (stpo !== undefined) earliest = Math.min(earliest, stpo);
  if (opts.tpoFlow && opts.tpoSplit) {
    const period: 0 | 1 | 2 = opts.tpoSplit === '1w' ? 1 : opts.tpoSplit === '1M' ? 2 : 0;
    earliest = Math.min(earliest, sessionPeriodStartMs(period, 8, nowMs));
  }
  const screenFrom = opts.visibleFromMs !== undefined && Number.isFinite(opts.visibleFromMs) ? opts.visibleFromMs : undefined;
  for (const times of opts.vprofiles ?? []) {
    const ts = times.filter((t) => Number.isFinite(t) && t > 0);
    if (ts.length === 0 || screenFrom === undefined) continue;
    if (Math.max(...ts) < screenFrom) continue;
    earliest = Math.min(earliest, Math.min(...ts));
  }
  return Number.isFinite(earliest) ? earliest : undefined;
}

export interface FlowHistoryBar {
  t: number;
  levels: [number, number, number, number, number, number, number, number][]; // [lo, hi, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]
}

/** Whether two reads of one bar hold the same rows, price for price. */
function sameRow(a: FlowHistoryBar, b: FlowHistoryBar): boolean {
  if (a.levels.length !== b.levels.length) return false;
  for (let i = 0; i < a.levels.length; i++) {
    const x = a.levels[i]!;
    const y = b.levels[i]!;
    if (x.length !== y.length) return false;
    for (let k = 0; k < x.length; k++) if (x[k] !== y[k]) return false;
  }
  return true;
}

export class FlowHistoryFeed {
  private pages = new Map<string, FlowHistoryBar[]>();
  private loadingKeys = new Set<string>();
  private barsByTime = new Map<number, FlowHistoryBar>();
  private key = '';
  private interval = '';
  private oldestLoaded = Infinity;
  /** The open of the newest bar held, and the price levels held in all the bars. */
  private newest = -Infinity;
  private levelTotal = 0;
  /** When the latest page held was asked for (the feed's row for a bar is whole only if this is after the bar closed). */
  private latestAt = 0;
  /** When the latest page was last asked for, answered or not: a re-read waits a little after one the server could not meet. */
  private lastAsk = -Infinity;
  private noOlder = false;
  private refreshLatest = false;
  private gapGen = 0;
  /** The cap on bars held was reached: the oldest were let go and no older page is asked for. */
  private capped = false;
  /** Failed reads in a row, and when the next one may be tried. */
  private failures = 0;
  private retryAt = 0;
  /** The time, replaceable by a test. */
  clock: () => number = () => Date.now();
  /**
   * The history packed, made again only when its bars change; `version` counts those changes.
   * Without the newest bar: that row is the feed's forming one, possibly partial, and the live tape owns it.
   */
  private hist: { flat: Float64Array; bars: { time: number; off: number; len: number; vol: number }[]; grid: number; join: number | undefined } | null = null;
  private version = 0;
  /**
   * The earliest bar whose row changed since the last pack (`Infinity` when none, `-Infinity` when the head
   * changed). The packed bars before it are the ones the worker holds already: `pack` keeps them (`keep`).
   */
  private dirtyFrom = Infinity;
  /** What the worker was last sent: the history it was packed from, where its first recorded bar went, and where the tape joined. */
  private sent: { version: number; firstOff: number; join: number } | null = null;

  hasHistory(): boolean {
    return this.barsByTime.size > 0;
  }

  /**
   * Where the history ends and the live tape begins. While the feed's newest bar is forming it is that
   * bar's open: its row is left out of the pack (it is part way through, and trades it holds after the
   * page asked would count twice against the tape), and the tape holds the bar from its start and every
   * bar after, an undercount where the page loaded mid-bar, never a double count. Once that bar has
   * closed and the latest page was read after its row had settled (`CLOSE_SETTLE_MS`), the row is whole:
   * it is kept and the tape joins at the bar's close. `undefined` with no history.
   */
  joinAt(): number | undefined {
    if (!Number.isFinite(this.newest)) return undefined;
    const close = barCloseMs(this.newest, this.interval);
    return this.latestAt >= close + CLOSE_SETTLE_MS ? close : this.newest;
  }

  /**
   * The latest page held (or its row for the bar the tape joined in) is out of date and worth reading
   * again now, and the time the read must come from: a bar's row is whole `CLOSE_SETTLE_MS` after it closes, so
   * a page read before that is read again once it passes: for the bar before the newest as soon as the newest
   * bar has been open that long (a read that landed just after a close), for the newest bar after its own close;
   * or the newest row is a closed bar and the feed has not moved on for `LAG_RECHECK_MS` (no time needed).
   * Never inside a failure's wait.
   */
  private due(): { since?: number } | null {
    if (!Number.isFinite(this.newest)) return null;
    const now = this.clock();
    if (now < this.retryAt) return null;
    const priorWhole = this.newest + CLOSE_SETTLE_MS;
    const newestWhole = barCloseMs(this.newest, this.interval) + CLOSE_SETTLE_MS;
    // A page the server answered from before that time is asked again only after a short gap, not every tick.
    const askable = (whole: number) => now >= whole && this.latestAt < whole && (this.lastAsk < whole || now >= this.lastAsk + SETTLE_REREAD_GAP_MS);
    if (askable(priorWhole)) return { since: priorWhole };
    if (askable(newestWhole)) return { since: newestWhole };
    // Asked again only a recheck after the last ask too: a clock far ahead of the server's keeps `latestAt` (the
    // server's time) always old, and would be a read on every tick.
    if (now >= newestWhole && now >= this.latestAt + LAG_RECHECK_MS && now >= this.lastAsk + LAG_RECHECK_MS) return {};
    return null;
  }

  latestDue(): boolean {
    return this.due() !== null;
  }

  oldestTime(): number {
    return this.oldestLoaded;
  }

  isExhausted(): boolean {
    return this.noOlder;
  }

  /** The cap on bars was reached: older history exists but is not held (the coverage label says so). */
  isCapped(): boolean {
    return this.capped;
  }

  /** How long until a failed read may be tried again (0 when none waits). */
  retryInMs(): number {
    return Math.max(0, this.retryAt - this.clock());
  }

  /** Whether an older page is worth asking for now: not at an end or the cap, and not within a failure's wait. */
  needsOlder(needBeforeMs: number | undefined): boolean {
    return (
      needBeforeMs !== undefined &&
      Number.isFinite(needBeforeMs) &&
      !this.noOlder &&
      !this.capped &&
      this.clock() >= this.retryAt &&
      (!Number.isFinite(this.oldestLoaded) || needBeforeMs < this.oldestLoaded)
    );
  }

  private fail(): void {
    this.failures += 1;
    this.retryAt = this.clock() + Math.min(RETRY_MAX_MS, RETRY_BASE_MS * 2 ** (this.failures - 1));
  }

  private succeed(): void {
    this.failures = 0;
    this.retryAt = 0;
  }

  /** Marks the cached `latest` page stale after a live stream reconnect gap so the next `ensure` refetches it. */
  onGap(): void {
    this.refreshLatest = true;
    this.gapGen += 1;
    for (const pageKey of [...this.pages.keys()]) {
      if (pageKey.endsWith('|latest')) this.pages.delete(pageKey);
    }
  }

  invalidateLatest(): void {
    this.onGap();
  }

  reset(market: string, interval: string): void {
    // The market, venue and all: the same symbol on two exchanges is two footprints.
    const k = `${market}|${interval}`;
    if (k === this.key) return;
    this.key = k;
    this.interval = interval;
    this.newest = -Infinity;
    this.levelTotal = 0;
    this.latestAt = 0;
    this.lastAsk = -Infinity;
    this.dirtyFrom = Infinity;
    // Another market's or timeframe's pages are let go: only this one's are read again.
    for (const pageKey of [...this.pages.keys()]) if (!pageKey.startsWith(`${k}|`)) this.pages.delete(pageKey);
    this.barsByTime.clear();
    this.hist = null;
    this.version += 1;
    this.oldestLoaded = Infinity;
    this.noOlder = false;
    this.refreshLatest = false;
    this.capped = false;
    this.failures = 0;
    this.retryAt = 0;
  }

  /** Ensures latest page (and older pages back to `needBeforeMs`) is fetched. */
  async ensure(market: string, interval: string, needBeforeMs?: number, onPage?: () => void): Promise<boolean> {
    this.reset(market, interval);
    if (!orderflowInstrument(market)) {
      this.noOlder = true;
      return false;
    }
    const sym = symbolOf(market).toUpperCase();
    let anyAdded = false;

    const latestKey = `${market}|${interval}|latest`;
    // The bar the tape joined in has closed: its row is read again, past the server's cache, so it is whole.
    // `since` tells the server how new the page must be: one read after it answers every panel, not one each.
    const due = this.due();
    if (due) this.onGap();
    const since = due?.since;
    const forceFresh = this.refreshLatest;
    if (forceFresh) this.pages.delete(latestKey);

    if (this.pages.has(latestKey)) {
      if (this.ingest(this.pages.get(latestKey)!)) anyAdded = true;
    } else if (!this.loadingKeys.has(latestKey) && this.clock() >= this.retryAt) {
      // A read that failed is not asked again inside its wait, whoever asks (the 1 s tick, a gap).
      const gapAtStart = this.gapGen;
      const askedAt = this.clock();
      this.lastAsk = askedAt;
      this.loadingKeys.add(latestKey);
      try {
        const qs =
          `symbol=${encodeURIComponent(sym)}&market=${encodeURIComponent(market)}&interval=${encodeURIComponent(interval)}` +
          (forceFresh ? `&fresh=1${since !== undefined ? `&since=${Math.round(since)}` : ''}` : '');
        const res = await fetch(`/api/feeds/orderflow?${qs}`);
        if (!res.ok) {
          this.fail();
          return false;
        }
        const json = (await res.json()) as { ok?: boolean; reason?: string; bars?: FlowHistoryBar[]; at?: number };
        if (`${market}|${interval}` !== this.key) return false;
        if (!json.ok || !Array.isArray(json.bars) || json.bars.length === 0) {
          // A venue the feed lacks is final; anything else (a failure, an empty latest page) is tried again after a wait.
          if (json.reason === NO_HISTORY_REASON) this.noOlder = true;
          else this.fail();
          return false;
        }
        this.succeed();
        // The page is as new as the server read it (a cached one may be older than this ask), never newer than now.
        this.latestAt = typeof json.at === 'number' && json.at > 0 ? Math.min(json.at, this.clock()) : askedAt;
        if (this.gapGen === gapAtStart) {
          this.refreshLatest = false;
          this.pages.set(latestKey, json.bars);
        }
        if (this.ingest(json.bars)) {
          anyAdded = true;
          onPage?.();
        }
      } catch {
        this.fail();
        return false;
      } finally {
        this.loadingKeys.delete(latestKey);
      }
    }

    if (needBeforeMs !== undefined && Number.isFinite(needBeforeMs) && this.clock() >= this.retryAt) {
      for (let page = 0; page < MAX_OLDER_PAGES; page++) {
        if (this.noOlder || this.capped || !Number.isFinite(this.oldestLoaded)) break;
        if (needBeforeMs >= this.oldestLoaded) break;
        if (this.barsByTime.size >= MAX_HISTORY_BARS || this.levelTotal >= MAX_HISTORY_LEVELS) {
          this.capped = true;
          break;
        }
        const endSec = Math.floor((this.oldestLoaded - 1) / 1000);
        if (!(endSec > 0)) {
          this.noOlder = true;
          break;
        }
        const pageKey = `${market}|${interval}|${endSec}`;
        if (this.pages.has(pageKey)) {
          const cached = this.pages.get(pageKey)!;
          const prevOldest = this.oldestLoaded;
          if (this.ingest(cached)) anyAdded = true;
          if (this.oldestLoaded >= prevOldest) {
            this.noOlder = true;
            break;
          }
          continue;
        }
        if (this.loadingKeys.has(pageKey)) break;
        this.loadingKeys.add(pageKey);
        try {
          const qs = `symbol=${encodeURIComponent(sym)}&market=${encodeURIComponent(market)}&interval=${encodeURIComponent(interval)}&endTime=${endSec}`;
          const res = await fetch(`/api/feeds/orderflow?${qs}`);
          if (!res.ok) {
            this.fail();
            break;
          }
          const json = (await res.json()) as { ok?: boolean; reason?: string; bars?: FlowHistoryBar[] };
          if (`${market}|${interval}` !== this.key) break;
          if (!json.ok || !Array.isArray(json.bars)) {
            // Only a venue the feed lacks ends the paging for good; a failure waits and is tried again.
            if (json.reason === NO_HISTORY_REASON) this.noOlder = true;
            else this.fail();
            break;
          }
          this.succeed();
          if (json.bars.length === 0) {
            // The feed answered, with nothing older: the real start of its history.
            this.noOlder = true;
            break;
          }
          const prevOldest = this.oldestLoaded;
          this.pages.set(pageKey, json.bars);
          const changed = this.ingest(json.bars);
          if (this.oldestLoaded >= prevOldest) {
            this.noOlder = true;
            break;
          }
          if (changed) {
            anyAdded = true;
            onPage?.();
          }
        } catch {
          this.fail();
          break;
        } finally {
          this.loadingKeys.delete(pageKey);
        }
      }
    }
    return anyAdded;
  }

  private ingest(bars: FlowHistoryBar[]): boolean {
    let changed = false;
    for (const b of bars) {
      // At the cap the history starts at its oldest bar held: an older row is not taken back, to be let go again.
      if (this.capped && b.t < this.oldestLoaded) continue;
      if (b.t < this.oldestLoaded) this.oldestLoaded = b.t;
      if (b.t > this.newest) this.newest = b.t;
      const held = this.barsByTime.get(b.t);
      if (held === b) continue;
      if (held && sameRow(held, b)) {
        // A page read again parses into new objects: a row that came out the same is no change, it is not packed again.
        this.barsByTime.set(b.t, b);
        continue;
      }
      this.levelTotal += b.levels.length - (held?.levels.length ?? 0);
      this.barsByTime.set(b.t, b);
      this.dirtyFrom = Math.min(this.dirtyFrom, b.t);
      changed = true;
    }
    if (this.barsByTime.size > MAX_HISTORY_BARS || this.levelTotal > MAX_HISTORY_LEVELS) {
      // Over a cap: the oldest go (never the last bar) down to `CAP_EVICT_TO` of it, and what is older is not asked for again.
      const times = [...this.barsByTime.keys()].sort((a, b) => a - b);
      const barsKept = Math.floor(MAX_HISTORY_BARS * CAP_EVICT_TO);
      const levelsKept = Math.floor(MAX_HISTORY_LEVELS * CAP_EVICT_TO);
      let drop = 0;
      while (drop < times.length - 1 && (times.length - drop > barsKept || this.levelTotal > levelsKept)) {
        const t = times[drop++]!;
        this.levelTotal -= this.barsByTime.get(t)!.levels.length;
        this.barsByTime.delete(t);
      }
      this.oldestLoaded = times[drop]!;
      this.capped = true;
      for (const [pageKey, page] of [...this.pages]) {
        if (pageKey.endsWith('|latest')) continue;
        if (page.every((b) => b.t < this.oldestLoaded)) this.pages.delete(pageKey);
      }
      // The head moved: every offset after it did too, so the worker is sent the whole.
      this.dirtyFrom = -Infinity;
      this.version += 1;
      changed = true;
    }
    if (changed) this.hist = null;
    return changed;
  }

  /** The history's bars packed once, oldest first, each bar's place in the flat and its volume. */
  private histPack(): { flat: Float64Array; bars: { time: number; off: number; len: number; vol: number }[]; grid: number; join: number | undefined } {
    const forming = this.joinAt();
    if (this.hist && this.hist.join === forming) return this.hist;
    let step = Infinity;
    const rows: { time: number; maxD: number; minD: number; rowHeight: number; vol: number; levels: [number, number, number, number, number, number, number][] }[] = [];
    for (const b of this.barsByTime.values()) {
      if (b.t === forming) continue;
      const levels: [number, number, number, number, number, number, number][] = [];
      let run = 0;
      let maxD = 0;
      let minD = 0;
      let vol = 0;
      // The bar's own row height, its first row's as the reference reads it: some bars come coarser.
      const head = b.levels[0];
      const rowHeight = head ? Math.max(0, head[1] - head[0]) : 0;
      for (const lv of b.levels) {
        const [lo, hi, buy, sell, bu, su, bc, sc] = lv;
        if (hi > lo && hi - lo < step) step = hi - lo;
        run += buy - sell;
        if (run > maxD) maxD = run;
        if (run < minD) minD = run;
        vol += buy + sell;
        const buyUsd = bu > 0 ? bu : buy * lo;
        const sellUsd = su > 0 ? su : sell * lo;
        levels.push([lo, buy, sell, buyUsd, sellUsd, bc ?? 0, sc ?? 0]);
      }
      levels.sort((a, b) => a[0] - b[0]);
      if (levels.length > 0) rows.push({ time: b.t, maxD, minD, rowHeight, vol, levels });
    }
    rows.sort((a, b) => a.time - b.time);
    let total = 0;
    for (const r of rows) total += 5 + r.levels.length * 7;
    const flat = new Float64Array(total);
    const bars: { time: number; off: number; len: number; vol: number }[] = [];
    let p = 0;
    for (const r of rows) {
      const off = p;
      flat[p++] = r.time;
      flat[p++] = r.levels.length;
      flat[p++] = r.maxD;
      flat[p++] = r.minD;
      flat[p++] = r.rowHeight;
      for (const lv of r.levels) for (const v of lv) flat[p++] = v;
      bars.push({ time: r.time, off, len: p - off, vol: r.vol });
    }
    this.hist = { flat, bars, grid: Number.isFinite(step) ? step : 5, join: forming };
    return this.hist;
  }

  /** What the worker was last sent of this feed is no longer what it holds: the next pack is whole. */
  forgetSent(): void {
    this.sent = null;
  }

  /**
   * Merges the history's bars with this browser's recorded ones. The history wins
   * wherever it has the bar: a recording may have started or stopped part way
   * through one (an earlier visit today, a tab put to sleep), and a part of a bar
   * would put its delta, and the day's running delta after it, wrong. A recorded
   * bar fills a time the history lacks, and the newest bar where it holds more.
   *
   * The history is packed once (it is days of bars), and only what follows the
   * first place a recorded bar went in, now or the last time, is packed again:
   * `recorded` levels are `[price, buyCoins, sellCoins]` (always folded in coins);
   * `putPick` populates the 7-column `set_footprint_ext` tuple once (`buy * price`,
   * `sell * price`) so Rust `level_extra` receives single-multiplied USD values.
   */
  pack(recorded?: { time: number; levels: [number, number, number][]; maxDelta?: number; minDelta?: number }[]): {
    flat: Float64Array;
    keep: number;
    grid: number;
    count: number;
  } {
    const h = this.histPack();
    const bars = h.bars;
    const at = new Map<number, number>();
    bars.forEach((b, i) => at.set(b.time, i));
    const newest = bars.length ? bars[bars.length - 1]!.time : -Infinity;
    // From the join on the tape owns the bars: a recording read for them would count against it twice.
    const join = this.joinAt() ?? Infinity;
    // The recorded bars that go in, and the history bars they take the place of.
    const picks: { time: number; levels: [number, number, number][]; maxD: number; minD: number }[] = [];
    const replaced = new Set<number>();
    for (const r of recorded ?? []) {
      if (!r.levels.length || r.time >= join) continue;
      // At the cap the history is held only from its oldest bar: a recorded bar before it would take the label's word back.
      if (this.capped && r.time < this.oldestLoaded) continue;
      const i = at.get(r.time);
      if (i !== undefined) {
        if (r.time < newest) continue;
        const ours = r.levels.reduce((s, [, buy, sell]) => s + buy + sell, 0);
        if (ours <= bars[i]!.vol) continue;
        replaced.add(i);
      }
      picks.push({ time: r.time, levels: r.levels, maxD: r.maxDelta ?? 0, minD: r.minDelta ?? 0 });
    }
    picks.sort((a, b) => a.time - b.time);
    // Up to the first recorded bar, the output is the history as packed.
    const firstAt = (time: number) => {
      let lo = 0;
      let hi = bars.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (bars[mid]!.time < time) lo = mid + 1;
        else hi = mid;
      }
      return lo;
    };
    const firstIdx = picks.length ? firstAt(picks[0]!.time) : bars.length;
    const firstOff = firstIdx < bars.length ? bars[firstIdx]!.off : h.flat.length;
    const same = this.sent !== null && this.sent.version === this.version;
    // The bars before the first row that changed since the last pack (a re-read's newest rows, or the bar the join
    // moved over) are the worker's already; so is each bar's offset, the rows before it being the same.
    let dirty = this.dirtyFrom;
    if (this.sent && this.sent.join !== join) dirty = Math.min(dirty, this.sent.join, join);
    const changedOff = dirty === Infinity ? Infinity : dirty === -Infinity ? 0 : (bars[firstAt(dirty)]?.off ?? h.flat.length);
    const keep = same ? Math.min(this.sent!.firstOff, firstOff, changedOff) : 0;
    let startIdx = firstAt(Infinity);
    for (let i = 0; i < bars.length; i++) {
      if (bars[i]!.off >= keep) {
        startIdx = i;
        break;
      }
    }
    // The part past `keep`: the history's bars from there, and the recorded ones in their places.
    let len = 0;
    for (let i = startIdx; i < bars.length; i++) if (!replaced.has(i)) len += bars[i]!.len;
    for (const r of picks) len += 5 + r.levels.length * 7;
    const flat = new Float64Array(len);
    let p = 0;
    let j = 0;
    const putPick = (r: (typeof picks)[number]) => {
      flat[p++] = r.time;
      flat[p++] = r.levels.length;
      flat[p++] = r.maxD;
      flat[p++] = r.minD;
      flat[p++] = 0;
      for (const [price, buy, sell] of r.levels) {
        flat[p++] = price;
        flat[p++] = buy;
        flat[p++] = sell;
        flat[p++] = buy * price;
        flat[p++] = sell * price;
        flat[p++] = 0;
        flat[p++] = 0;
      }
    };
    for (let i = startIdx; i < bars.length; i++) {
      const b = bars[i]!;
      while (j < picks.length && picks[j]!.time < b.time) putPick(picks[j++]!);
      if (j < picks.length && picks[j]!.time === b.time) {
        if (replaced.has(i)) {
          putPick(picks[j++]!);
          continue;
        }
      }
      flat.set(h.flat.subarray(b.off, b.off + b.len), p);
      p += b.len;
    }
    while (j < picks.length) putPick(picks[j++]!);
    this.sent = { version: this.version, firstOff, join };
    this.dirtyFrom = Infinity;
    return { flat, keep, grid: h.grid, count: bars.length - replaced.size + picks.length };
  }
}
