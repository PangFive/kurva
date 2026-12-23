/**
 * CoinGlass Legend & Options GEX feeds for a chart slot: reads the active
 * studies string, pulls normalized payloads from the local server's native Rust
 * endpoints (`/api/feeds/*` and `/api/gex`), and hands them to the WASM engine.
 */
import { coinOf } from './open-interest';
import { activeGexSources, decodeGexSource, GEX_ASSETS } from '../lib/gex-settings';
import { parseMarket } from '../lib/markets';

export interface EngineTargets {
  /** `fallback` names the stand-in the server used when the main source had nothing; empty otherwise. */
  set_external_series(kind: string, time: Float64Array, primary: Float64Array, secondary: Float64Array, fallback: string): void;
  set_liq_heatmap(times: Float64Array, prices: Float64Array, step: number, cells: Float64Array): void;
  /** `symbol` is the market, whose coin sets the floor under its walls. */
  set_book_heatmap(step: number, cols: Float64Array, symbol: string): void;
  set_book_heatmap_mids(flat: Float64Array): void;
  set_gex(raw: string): void;
  set_options_heatmap(packed: Float64Array): void;
  set_options_dealer_pct?(pct: number): void;
}

const KLINE_MAP: Record<string, string> = {
  funding: 'funding',
  liq: 'liq',
  taker: 'taker_val',
  ls: 'ls_ratio',
  fng: 'fear_greed',
  premium: 'cb_premium',
  futspot: 'fut_spot_ratio',
  futcvd: 'agg_fut_cvd',
  spotcvd: 'agg_spot_cvd',
  obdepth: 'ob_depth',
  obdepthdelta: 'ob_depth_delta',
  obdepthratio: 'ob_depth_ratio',
  takerqty: 'taker_qty',
  takercount: 'taker_count',
  aggfuttaker: 'agg_fut_taker',
  aggspottaker: 'agg_spot_taker',
  aggfutvol: 'agg_fut_vol',
  aggspotvol: 'agg_spot_vol',
  aggspotdepth: 'agg_spot_depth',
  aggspotdepthdelta: 'agg_spot_depth_delta',
  aggspotdepthratio: 'agg_spot_depth_ratio',
  aggfutdepth: 'agg_fut_depth',
  aggfutdepthdelta: 'agg_fut_depth_delta',
  aggfutdepthratio: 'agg_fut_depth_ratio',
  whale1: 'whale_1',
  whale2: 'whale_2',
  whale3: 'whale_3',
  whale4: 'whale_4',
  oidelta: 'oi_delta',
  oium: 'oi_um',
  oicm: 'oi_cm',
  oiagg: 'oi_agg',
  cmebtcoi: 'cme_btc_oi',
  cmeethoi: 'cme_eth_oi',
  oimc: 'oi_mc_ratio',
  pfr: 'pfr',
  avgfr: 'avg_fr',
  lsacc: 'ls_acc',
  lstoppos: 'ls_top_pos',
  lstopacc: 'ls_top_acc',
  netlong: 'net_long',
  netshort: 'net_short',
  liqcoin: 'liq_coin',
  liqum: 'liq_um',
  liqcm: 'liq_cm',
  indexprice: 'index_price',
  basis: 'basis',
  marketcap: 'market_cap',
  premiumidx: 'premium_idx',
  marginrate: 'margin_rate',
  grayscaleoi: 'grayscale_oi',
};

/**
 * The kline series that are one exchange's contract's own (Binance perpetual's taker buys and sells): asked with
 * the chart's market, the server answers them for that market only. On any other venue the study is empty,
 * never another exchange's figures under its name.
 */
const VENUE_BOUND_KLINES = new Set(['taker_val', 'taker_qty', 'cvd', 'taker_count']);

/** The request for one kline study's series; the venue-bound ones name the chart's market. */
export function klineUrl(sym: string, timeframe: string, klineKind: string, market: string): string {
  const base = `/api/feeds/kline?symbol=${encodeURIComponent(sym)}&interval=${encodeURIComponent(timeframe)}&kind=${encodeURIComponent(klineKind)}`;
  return VENUE_BOUND_KLINES.has(klineKind) ? `${base}&market=${encodeURIComponent(market)}` : base;
}

const REFRESH_MS = 30_000;
/** Lightweight refresh of the newest resting-liquidity columns so the right-side book profile tracks fast moves. */
const BOOK_REFRESH_MS = 5_000;
const BOOK_TAIL_LIMIT = 4;

/** Columns in a page of the liquidity heatmap, as the reference asks for them. */
const BOOK_PAGE = 300;
/** How near the oldest column held the chart's left edge may come before the page before it is asked for. */
const BOOK_REACH = 30;

/** The venues the server can record a book of (`recorder::recordable_venue`): only these are asked for one. */
const RECORDABLE_VENUES = new Set(['binance-spot', 'binance-perp', 'bybit-spot', 'bybit-perp']);

/** Which history the heatmap's columns came from: the feed's, the server's own recording, or both. */
export type BookSource = 'feed' | 'own' | 'own+feed';

/** One answer of either history, as read: the same bytes, the recording's with its headers. */
interface BookRead {
  /** Null: the server holds no recording of this market. */
  values: Float64Array | null;
  /** The recording covers every column asked for. */
  full: boolean;
  /** The recording's column width and the one still filling, ms; 0 for the feed's. */
  interval: number;
  open: number;
}

/** A page read; null where it failed, to be asked again. */
async function readBook(url: string, signal?: AbortSignal): Promise<BookRead | null> {
  try {
    const r = await fetch(url, { signal });
    if (r.status === 404) return { values: null, full: false, interval: 0, open: 0 };
    if (!r.ok || !(r.headers.get('content-type') ?? '').includes('application/octet-stream')) return null;
    const buf = await r.arrayBuffer();
    if (buf.byteLength < 8 || buf.byteLength % 8 !== 0) return null;
    return {
      values: new Float64Array(buf),
      full: r.headers.get('x-book-full') === '1',
      interval: Number(r.headers.get('x-book-interval-ms')) || 0,
      open: Number(r.headers.get('x-book-open')) || 0,
    };
  } catch {
    return null;
  }
}

/** A recorded column narrower than this share of the feed's price span is too thin to replace it. */
const OWN_MIN_FEED_SPAN_RATIO = 0.25;

/** Price span (`max - min`) of a column's `[price, value, …]` levels; 0 with fewer than two distinct prices. */
function columnPriceSpan(levels: Float64Array): number {
  let lo = Infinity;
  let hi = -Infinity;
  for (let i = 0; i + 1 < levels.length; i += 2) {
    const p = levels[i]!;
    if (Number.isFinite(p) && p > 0) {
      if (p < lo) lo = p;
      if (p > hi) hi = p;
    }
  }
  return hi > lo ? hi - lo : 0;
}

/** Widest price span across every column in a binary heatmap page. */
function pageMaxSpan(all: Float64Array | null | undefined): number {
  if (!all || all.length < 4) return 0;
  let maxSpan = 0;
  let i = 1;
  while (i + 2 < all.length) {
    const n = Math.max(0, all[i + 1]!);
    const levels = all.subarray(i + 3, i + 3 + n * 2);
    i += 3 + n * 2;
    const span = columnPriceSpan(levels);
    if (span > maxSpan) maxSpan = span;
  }
  return maxSpan;
}

/** The liquidity heatmap as loaded so far: its columns by time, each `[price, value, …]`. */
interface BookPages {
  key: string;
  sym: string;
  url: string;
  tailUrl: string;
  unit: 'usd' | 'coin';
  mode: 'single' | 'agg';
  step: number;
  cols: Map<number, Float64Array>;
  mids: Map<number, number>;
  oldest: number;
  interval: number;
  loading: boolean;
  /** True while the initial/full newest page (`limit=300`) is downloading. */
  fullLoading: boolean;
  /** True once a full newest feed page (`limit=300`, non-tail) has landed, so refreshes may use the 4-bar tail. */
  feedFullLoaded: boolean;
  done: boolean;
  /** Widest price span seen in the feed's columns, used to reject narrow recordings. */
  feedSpan: number;
  /** The server's recording of this market, asked until it says there is none. */
  own?: { url: string; tailUrl: string };
  /** The times whose column is the recording's. */
  ownTimes: Set<number>;
  ownInterval: number;
  ownOpen: number;
}

function feedTokenSig(t: { kind: string; params: number[] }): string {
  if (t.kind === 'bookheat') return `bookheat:${Math.round(t.params[8] ?? 0)}:${Math.round(t.params[9] ?? 0)}`;
  if (t.kind === 'liqheat') return `liqheat:${Math.round(t.params[4] ?? 1)}`;
  if (t.kind === 'optheat') return `optheat:${Math.round(t.params[0] ?? 0)}:${Math.round(t.params[1] ?? 0)}:${Math.round(t.params[2] ?? 0)}:${Math.round(t.params[10] ?? 7)}`;
  if (t.kind === 'gex') return `gex:${Math.round(t.params[0] ?? 3)}:${Math.round(t.params[1] ?? 2)}:${Math.round(t.params[2] ?? 3)}:${Math.round(t.params[6] ?? 0)}`;
  return t.kind;
}

function symbolFromMarket(market: string): string {
  const idx = market.indexOf(':');
  return (idx >= 0 ? market.slice(idx + 1) : market).toUpperCase();
}

function parseStudyTokens(studies: string): { kind: string; params: number[] }[] {
  const out: { kind: string; params: number[] }[] = [];
  for (const tok of studies.split(',')) {
    const t = tok.trim();
    if (!t) continue;
    const [kind, ...rest] = t.split(':');
    if (!kind) continue;
    out.push({ kind, params: rest.map((s) => Number(s)) });
  }
  return out;
}

export class StudyFeeds {
  private key = '';
  private timer: ReturnType<typeof setInterval> | undefined;
  private bookTimer: ReturnType<typeof setInterval> | undefined;
  private ac: AbortController | null = null;
  /** Dedicated abort controller for the active bookheat session so 30s study refreshes never abort slow heatmap loads. */
  private bookAc: AbortController | null = null;
  private req = 0;
  private book: BookPages | null = null;
  private bookLoaded: { unit: 'usd' | 'coin'; mode: 'single' | 'agg'; source: BookSource } | null = null;
  private bookPending = false;
  /** The chart's left edge as last told, ms. */
  private leftEdge = Infinity;
  /** The symbol, timeframe and model of the liquidation levels the engine holds. */
  private liqDrawn = '';

  bookMeta(): { unit?: 'usd' | 'coin'; mode?: 'single' | 'agg'; source?: BookSource; pending: boolean } {
    return { ...(this.bookLoaded ?? {}), pending: this.bookPending };
  }

  constructor(
    private readonly getEngine: () => EngineTargets | null,
    private readonly onData?: () => void,
  ) {}

  follow(market: string, timeframe: string, studies: string): void {
    const venue = parseMarket(market)?.venue;
    if (venue === 'idx' || venue === 'index') {
      this.stop();
      const engine = this.getEngine();
      if (engine) {
        engine.set_book_heatmap_mids(new Float64Array(0));
        engine.set_book_heatmap(0, new Float64Array(0), '');
        engine.set_liq_heatmap(new Float64Array(0), new Float64Array(0), 1, new Float64Array(0));
        engine.set_gex('');
        engine.set_options_heatmap(new Float64Array(0));
        engine.set_options_dealer_pct?.(0);
      }
      return;
    }
    const tokens = parseStudyTokens(studies);
    const active = tokens.filter(
      (t) => t.kind in KLINE_MAP || t.kind === 'liqheat' || t.kind === 'bookheat' || t.kind === 'optheat' || t.kind === 'gex',
    );
    if (!market || !timeframe || active.length === 0) {
      this.stop();
      return;
    }
    const sym = symbolFromMarket(market);
    // The same symbol on another exchange is another chart for the studies that belong to one exchange's contract.
    const venueBound = active.some((t) => VENUE_BOUND_KLINES.has(KLINE_MAP[t.kind] ?? ''));
    // A recorded book is one market's: another venue's chart reads its heatmap again.
    const recordable = active.some((t) => t.kind === 'bookheat') && RECORDABLE_VENUES.has(venue ?? '');
    const sig = `${sym}|${timeframe}|${active.map(feedTokenSig).join(',')}${venueBound || recordable ? `|${market}` : ''}`;
    if (sig === this.key) return;
    this.stop();
    this.key = sig;
    const load = () => void this.fetchAll(sym, timeframe, active, sig, market);
    load();
    this.timer = setInterval(load, REFRESH_MS);
    if (active.some((t) => t.kind === 'bookheat')) {
      this.bookTimer = setInterval(() => {
        const book = this.book;
        if (!book || book.key !== sig || book.fullLoading) return;
        // Until the full wide feed page lands, retry the full page instead of locking onto the 4-bar tail.
        if (!book.feedFullLoaded) {
          void this.bookPage(book, undefined, this.bookAc?.signal, undefined);
          return;
        }
        if (book.cols.size === 0 || this.bookPending) return;
        void this.bookPage(book, undefined, this.bookAc?.signal, book.tailUrl);
      }, BOOK_REFRESH_MS);
    }
  }

  /**
   * The chart's left edge moved to `ms`: within a few columns of the oldest
   * heatmap column held, the page before it is loaded, as the reference does
   * while the chart is scrolled back.
   */
  visibleFrom(ms: number): void {
    this.leftEdge = ms;
    const book = this.book;
    if (!book || book.loading || book.fullLoading || book.done || !Number.isFinite(book.oldest) || book.interval <= 0) return;
    if (ms > book.oldest + BOOK_REACH * book.interval) return;
    book.loading = true;
    void this.bookPage(book, book.oldest - 1, this.bookAc?.signal).finally(() => {
      book.loading = false;
      // Zoomed far out at once, the edge may still be past what one page brought: the next.
      if (this.book === book && !book.done) this.visibleFrom(this.leftEdge);
    });
  }

  /**
   * One page of the heatmap, merged into what is held and the whole handed to
   * the engine. A recorded market's columns stand in place of the feed's for the
   * same time; the feed fills the rest.
   */
  private async bookPage(book: BookPages, end?: number, signal?: AbortSignal, overrideUrl?: string): Promise<void> {
    const isFullNewest = end === undefined && overrideUrl === undefined;
    if (isFullNewest) {
      if (book.fullLoading) return;
      book.fullLoading = true;
    }
    let delivered = false;
    try {
      const at = end === undefined ? '' : `&end=${Math.floor(end)}`;
      const feedUrl = overrideUrl ?? `${book.url}${at}`;
      const own = book.own ? readBook(`${overrideUrl ? book.own.tailUrl : book.own.url}${at}`, signal) : null;
      const applyOwn = (mine: BookRead | null) => {
        if (this.book !== book) return;
        if (mine && !mine.values) book.own = undefined;
        if (!mine?.values) return;
        book.ownInterval = mine.interval;
        book.ownOpen = mine.open;
        this.mergeBook(book, mine.values, true);
      };
      const applyFeed = (theirs: BookRead | null) => {
        if (this.book !== book || !theirs?.values) return;
        const theirsSpan = pageMaxSpan(theirs.values);
        if (theirsSpan > book.feedSpan) book.feedSpan = theirsSpan;
        this.mergeBook(book, theirs.values, false);
        if (isFullNewest && theirs.values.length > 1) {
          book.feedFullLoaded = true;
        }
      };

      const before = book.oldest;
      let mine: BookRead | null = null;
      let theirs: BookRead | null = null;

      if (end === undefined) {
        // Newest page (full or tail): ask both concurrently, and deliver whichever lands first
        // progressively so fast local recordings are never blocked behind a slower feed download.
        const feed = readBook(feedUrl, signal);
        const onPart = () => {
          if (this.book !== book || book.cols.size === 0) return;
          this.pushBook(book);
          delivered = true;
        };
        const jobs: Promise<void>[] = [
          feed.then((res) => {
            theirs = res;
            applyFeed(res);
            if (res?.values) onPart();
          }),
        ];
        if (own) {
          jobs.push(
            own.then((res) => {
              mine = res;
              applyOwn(res);
              if (res?.values) onPart();
            }),
          );
        }
        await Promise.all(jobs);
      } else {
        // Older page: ask the feed only when the recording does not wholly cover it with comparable price depth.
        const feed = !own
          ? readBook(feedUrl, signal)
          : own.then((o) =>
              o?.full && !(book.feedSpan > 0 && pageMaxSpan(o.values) < book.feedSpan * OWN_MIN_FEED_SPAN_RATIO)
                ? null
                : readBook(feedUrl, signal),
            );
        [mine, theirs] = await Promise.all([own, feed]);
        if (this.book !== book) return;
        if (mine && !mine.values) book.own = undefined;
        if (mine?.values) {
          book.ownInterval = mine.interval;
          book.ownOpen = mine.open;
        }
        if (!mine?.values && !theirs?.values) return;
        applyFeed(theirs);
        applyOwn(mine);
        // An older page with nothing older in it: no more is held. A feed that failed says nothing of that.
        if ((theirs?.values || mine?.full) && !(book.oldest < before)) book.done = true;
        this.pushBook(book);
        delivered = book.cols.size > 0;
      }
    } catch {
      // A refresh will come.
    } finally {
      if (isFullNewest) book.fullLoading = false;
      if (!delivered && this.book === book && book.cols.size === 0 && this.bookPending) {
        this.bookPending = false;
        this.onData?.();
      }
      if (end === undefined && this.book === book && book.cols.size > 0 && !book.loading && !book.done && Number.isFinite(this.leftEdge)) {
        this.visibleFrom(this.leftEdge);
      }
    }
  }

  /** One answer's columns into what is held. */
  private mergeBook(book: BookPages, all: Float64Array, own: boolean): void {
    const step = all[0] ?? 0;
    // Where both histories are drawn, the wider rows: the engine adds the finer levels into them.
    if (step > 0) book.step = own || book.ownTimes.size > 0 ? Math.max(book.step, step) : step;
    let i = 1;
    while (i + 2 < all.length) {
      const raw = all[i]!;
      const n = Math.max(0, all[i + 1]!);
      const mid = all[i + 2]!;
      const levels = all.slice(i + 3, i + 3 + n * 2);
      i += 3 + n * 2;
      if (!(raw > 0 && n > 0)) continue;
      // Beside a recording, a column is its bucket's: the two are told apart by nothing finer.
      const t = !own && book.ownInterval > 0 ? Math.floor(raw / book.ownInterval) * book.ownInterval : raw;
      if (own) {
        // The column still filling is the feed's while it has one: the recording writes it up to a minute late.
        if (t >= book.ownOpen && book.cols.has(t) && !book.ownTimes.has(t)) continue;
        // A recording covering far less price range than the feed must not replace a full-range feed column.
        if (book.feedSpan > 0 && columnPriceSpan(levels) < book.feedSpan * OWN_MIN_FEED_SPAN_RATIO && book.cols.has(t) && !book.ownTimes.has(t)) {
          continue;
        }
        book.ownTimes.add(t);
      } else {
        if (book.ownTimes.has(t) && t < book.ownOpen) {
          const prev = book.cols.get(t);
          const colSpan = columnPriceSpan(levels);
          const prevSpan = prev !== undefined ? columnPriceSpan(prev) : 0;
          const prevNarrow = prev !== undefined && book.feedSpan > 0 && prevSpan < book.feedSpan * OWN_MIN_FEED_SPAN_RATIO && colSpan > prevSpan;
          if (!prevNarrow) continue;
        }
        book.ownTimes.delete(t);
      }
      book.cols.set(t, levels);
      if (Number.isFinite(mid) && mid > 0) book.mids.set(t, mid);
      else book.mids.delete(t);
      if (t < book.oldest) book.oldest = t;
    }
    if (!own && book.ownTimes.size === 0 && step > 0) book.step = step;
  }

  /** Everything held, oldest first, to the engine. */
  private pushBook(book: BookPages): void {
    const engine = this.getEngine();
    if (!engine || this.book !== book || book.cols.size === 0) return;
    const times = [...book.cols.keys()].sort((a, b) => a - b);
    let gap = Infinity;
    for (let k = 1; k < times.length; k++) gap = Math.min(gap, times[k]! - times[k - 1]!);
    book.interval = Number.isFinite(gap) ? gap : 0;
    let len = 0;
    for (const t of times) len += 2 + book.cols.get(t)!.length;
    const flat = new Float64Array(len);
    let p = 0;
    for (const t of times) {
      const levels = book.cols.get(t)!;
      flat[p++] = t;
      flat[p++] = levels.length / 2;
      flat.set(levels, p);
      p += levels.length;
    }
    const midsList: number[] = [];
    for (const t of times) {
      const m = book.mids.get(t);
      if (m !== undefined) midsList.push(t, m);
    }
    engine.set_book_heatmap_mids(Float64Array.from(midsList));
    engine.set_book_heatmap(book.step, flat, book.sym);
    const source: BookSource = book.ownTimes.size === 0 ? 'feed' : book.ownTimes.size === book.cols.size ? 'own' : 'own+feed';
    this.bookLoaded = { unit: book.unit, mode: book.mode, source };
    this.bookPending = false;
    this.onData?.();
  }

  stop(): void {
    this.key = '';
    this.book = null;
    this.bookLoaded = null;
    this.bookPending = false;
    clearInterval(this.timer);
    this.timer = undefined;
    clearInterval(this.bookTimer);
    this.bookTimer = undefined;
    this.ac?.abort();
    this.ac = null;
    this.bookAc?.abort();
    this.bookAc = null;
  }

  private async fetchAll(
    sym: string,
    timeframe: string,
    active: { kind: string; params: number[] }[],
    sig: string,
    market: string,
  ): Promise<void> {
    this.ac?.abort();
    const ac = new AbortController();
    this.ac = ac;
    const seq = ++this.req;
    const ok = () => seq === this.req && sig === this.key && !ac.signal.aborted;

    const jobs: Promise<void>[] = [];
    for (const s of active) {
      const klineKind = KLINE_MAP[s.kind];
      if (klineKind) {
        jobs.push(
          fetch(klineUrl(sym, timeframe, klineKind, market), {
            signal: ac.signal,
          })
            .then((r) => (r.ok ? r.json() : null))
            .then((j: { time?: number[]; primary?: number[]; secondary?: number[]; fallback?: unknown } | null) => {
              const engine = this.getEngine();
              if (!engine || !ok() || !j || !Array.isArray(j.time) || !Array.isArray(j.primary)) return;
              engine.set_external_series(
                s.kind,
                Float64Array.from(j.time),
                Float64Array.from(j.primary),
                Float64Array.from(j.secondary ?? []),
                typeof j.fallback === 'string' ? j.fallback : '',
              );
              this.onData?.();
            })
            .catch(() => {}),
        );
      } else if (s.kind === 'liqheat') {
        const model = Math.min(3, Math.max(1, Math.round(s.params[4] ?? 1) || 1));
        jobs.push(
          fetch(`/api/feeds/liq-heatmap?symbol=${encodeURIComponent(sym)}&interval=${encodeURIComponent(timeframe)}&model=${model}`, {
            signal: ac.signal,
          })
            .then((r) => (r.ok ? r.json() : null))
            .then((j: { ok?: boolean; times?: number[]; prices?: number[]; step?: number; cells?: [number, number, number][] } | null) => {
              const engine = this.getEngine();
              if (!engine || !ok() || !j || !Array.isArray(j.times) || !Array.isArray(j.prices) || !Array.isArray(j.cells)) return;
              // The feed is away: levels already drawn for this same chart stay; another chart's are cleared.
              const drawn = `${sym}|${timeframe}|${model}`;
              if (j.ok === false && this.liqDrawn === drawn) return;
              this.liqDrawn = j.ok === false ? '' : drawn;
              const flat = new Float64Array(j.cells.length * 3);
              for (let i = 0; i < j.cells.length; i++) {
                const c = j.cells[i]!;
                flat[i * 3] = c[0];
                flat[i * 3 + 1] = c[1];
                flat[i * 3 + 2] = c[2];
              }
              engine.set_liq_heatmap(Float64Array.from(j.times), Float64Array.from(j.prices), j.step ?? 1, flat);
              this.onData?.();
            })
            .catch(() => {}),
        );
      } else if (s.kind === 'bookheat') {
        const mode: 'single' | 'agg' = Math.round(s.params[8] ?? 0) === 1 ? 'agg' : 'single';
        const unit: 'usd' | 'coin' = Math.round(s.params[9] ?? 0) === 0 ? 'usd' : 'coin';
        // As raw float64s, a page of 300 columns: the newest again each refresh,
        // older pages as the chart is scrolled back (visibleFrom).
        const url = `/api/feeds/liquidity-heatmap?symbol=${encodeURIComponent(sym)}&interval=${encodeURIComponent(timeframe)}&limit=${BOOK_PAGE}&unit=${unit}&mode=${mode}&format=bin&mids=1`;
        const tailUrl = `/api/feeds/liquidity-heatmap?symbol=${encodeURIComponent(sym)}&interval=${encodeURIComponent(timeframe)}&limit=${BOOK_TAIL_LIMIT}&unit=${unit}&mode=${mode}&format=bin&mids=1`;
        const fresh = !this.book || this.book.key !== sig || this.book.url !== url;
        if (fresh) {
          this.bookAc?.abort();
          this.bookAc = new AbortController();
          // The recording is one venue's book, so never the aggregated heatmap's.
          const recorded = (limit: number) =>
            `/api/book-history?market=${encodeURIComponent(market)}&interval=${encodeURIComponent(timeframe)}&limit=${limit}&unit=${unit}&mids=1`;
          const own = mode === 'single' && RECORDABLE_VENUES.has(parseMarket(market)?.venue ?? '')
            ? { url: recorded(BOOK_PAGE), tailUrl: recorded(BOOK_TAIL_LIMIT) }
            : undefined;
          this.book = { key: sig, sym, url, tailUrl, unit, mode, step: 0, cols: new Map(), mids: new Map(), oldest: Infinity, interval: 0, loading: false, fullLoading: false, feedFullLoaded: false, done: false, feedSpan: 0, own, ownTimes: new Set(), ownInterval: 0, ownOpen: 0 };
          this.bookPending = true;
        }
        const curBook = this.book!;
        // Never abort an in-flight full heatmap fetch on 30s study refreshes; retry full page until it lands.
        if (!curBook.fullLoading) {
          const wantFull = fresh || !curBook.feedFullLoaded || curBook.cols.size === 0;
          jobs.push(this.bookPage(curBook, undefined, this.bookAc?.signal, wantFull ? undefined : tailUrl));
        }
      } else if (s.kind === 'optheat') {
        const METRICS = ['netGex', 'vex', 'gexVex', 'dex', 'charm', 'vanna', 'oi', 'iv'] as const;
        const EXPIRIES = ['all', 'month', 'week', 'nearest'] as const;
        const metricKey = METRICS[Math.max(0, Math.min(METRICS.length - 1, Math.round(s.params[0] ?? 0)))] ?? 'netGex';
        const expiryKey = EXPIRIES[Math.max(0, Math.min(EXPIRIES.length - 1, Math.round(s.params[1] ?? 0)))] ?? 'all';
        const basisKey = Math.round(s.params[2] ?? 0) === 1 ? 'dealerFlow' : 'naive';
        const venuesMask = Math.max(1, Math.min(15, Math.round(s.params[10] ?? 7)));
        const assetName = coinOf(sym).toUpperCase();
        const url = `/api/options/heatmap?asset=${encodeURIComponent(assetName)}&metric=${encodeURIComponent(metricKey)}&expiry=${encodeURIComponent(expiryKey)}&basis=${encodeURIComponent(basisKey)}&venues=${venuesMask}&interval=${encodeURIComponent(timeframe)}&format=bin`;
        jobs.push(
          fetch(url, { signal: ac.signal })
            .then(async (r) => {
              if (!r.ok || !(r.headers.get('content-type') ?? '').includes('application/octet-stream')) return null;
              const dealerPct = Number(r.headers.get('x-options-dealer-pct') ?? '0');
              const buf = await r.arrayBuffer();
              return { buf, dealerPct: Number.isFinite(dealerPct) ? dealerPct : 0 };
            })
            .then((res) => {
              const eng = this.getEngine();
              if (!eng || !ok()) return;
              if (!res || res.buf.byteLength < 24 || res.buf.byteLength % 8 !== 0) {
                eng.set_options_heatmap(new Float64Array(0));
                eng.set_options_dealer_pct?.(0);
                this.onData?.();
                return;
              }
              eng.set_options_dealer_pct?.(res.dealerPct);
              eng.set_options_heatmap(new Float64Array(res.buf));
              this.onData?.();
            })
            .catch(() => {}),
        );
      } else if (s.kind === 'gex') {
        const srcCode = Math.round(s.params[0] ?? 3);
        const activeSrcs = activeGexSources(decodeGexSource(srcCode));
        const engine = this.getEngine();
        if (activeSrcs.length === 0) {
          engine?.set_gex('');
          continue;
        }
        const calls = Math.min(5, Math.max(1, Math.round(s.params[1] ?? 2)));
        const puts = Math.min(5, Math.max(1, Math.round(s.params[2] ?? 3)));
        const assetIdx = Math.round(s.params[6] ?? 0);
        const fixedAsset = assetIdx >= 1 && assetIdx <= GEX_ASSETS.length ? GEX_ASSETS[assetIdx - 1]! : null;
        const assetName = fixedAsset ?? coinOf(sym).toUpperCase();
        const scale = assetName === 'PUMP1K' ? 1000 : 1;
        const apiAsset = assetName === 'PUMP1K' ? 'pump' : assetName === 'XBT' ? 'btc' : assetName.replace(/^1000/, '').toLowerCase();

        const srcMeta: Record<'derive' | 'deribit' | 'combined', { api: string; tag: string; style: number }> = {
          derive: { api: 'derive', tag: 'Derive', style: 2 },
          deribit: { api: 'deribit', tag: 'Deribit', style: 1 },
          combined: { api: 'derive,deribit', tag: 'Gabungan', style: 0 },
        };

        jobs.push(
          Promise.all(
            activeSrcs.map((srcKey) =>
              fetch(`/api/gex?asset=${encodeURIComponent(apiAsset)}&sources=${encodeURIComponent(srcMeta[srcKey].api)}&callCount=${calls}&putCount=${puts}&scale=${scale}`, {
                signal: ac.signal,
              })
                .then((r) => (r.ok ? r.json() : null))
                .then((j: { spot?: number | null; levels?: { kind: string; rank: number; price: number }[] } | null) => ({
                  meta: srcMeta[srcKey],
                  data: j,
                }))
                .catch(() => ({ meta: srcMeta[srcKey], data: null })),
            ),
          ).then((results) => {
            const eng = this.getEngine();
            if (!eng || !ok()) return;
            let spot: number | null = null;
            const rows: string[] = [];
            for (const { meta, data } of results) {
              if (!data || !Array.isArray(data.levels)) continue;
              if (spot === null && typeof data.spot === 'number' && Number.isFinite(data.spot)) {
                spot = data.spot;
              }
              for (const l of data.levels) {
                rows.push(`${l.kind},${l.rank},${l.price},${meta.tag},${meta.style}`);
              }
            }
            const prefix = spot !== null ? `spot=${spot}|` : '';
            eng.set_gex(`${prefix}${rows.join(';')}`);
            this.onData?.();
          }),
        );
      }
    }
    await Promise.all(jobs);
  }
}
