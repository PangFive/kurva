/**
 * The engine thread: WASM, history, exchange streams and every chart's
 * canvases. The page sends input and settings; this sends back only what the
 * page shows in the DOM — legend, cursor, events and status.
 */
import { lastHttpRoute, mustProxyHttp } from '../lib/net-proxy';
import init, { ChartEngine, LiveFeedEngine, bar_start, fold_candles, indicator_values, profile_spec, study_catalog, symbol_rating, symbol_returns, timeframe_info } from '../wasm/pkg/muara_wasm.js';

import wasmUrl from '../wasm/pkg/muara_wasm_bg.wasm?url';
import { decimalsOf, idxPriceDecimals, MAX_PRICE_DECIMALS } from '../lib/format';
import { demoHit } from '../lib/demo';
import { PERP_MARKS, markIndex } from '../lib/mark-order';
import { parseMarket, ratioLegs, type MarketRef, type Venue } from '../lib/markets';
import { concatCols, emptyCols, formingRows, intervalMs, lowerBound, openSeries, rangeCols, sameCols, sliceCols, type CandleSeries, type Cols, type Series } from './history';
import type { RatioSeries } from './ratio';
import { lacksUtcOf, marketInterval } from './intervals';
import { nativeOf } from '../lib/native';
import type { CallName, Calls, ChartEvent, ChartStatus, DailyBars, DrawingShape, FormulaRun, FromWorker, IndicatorValues, PointerKind, StrategyDrawing, StudyDefinition, ToWorker } from './protocol';
import { followLiquidations } from '../lib/liquidation-feed';
import { serverTicker } from '../lib/liquidation-venues';
import { coinOf, oiVenues, OpenInterestFeed } from './open-interest';
import { StudyFeeds } from './feeds';
import { readBookTape, writeBookTape } from './book-tape-store';
import { filterIdxStudies, isIdxMarket } from './idx-guard';
import { FrvpFeed } from '../lib/frvp-feed';
import { StreamHub, type KlineMsg, type SocketState, type StreamListener, type StreamMsg } from './streams';
import { isBlocked, onWake } from './reach';
import { LevelFeed } from './vwap-levels';
import { describeFormula, formulaModule, formulaReady, runFormula, type FormulaBars } from './formula';
import { labelOf, othersOf } from './formula-meta';
import { OtherMarkets } from './others';
import { BOOK_SOURCE, bookHistoryLabel, bookSourceOf, holdDepth } from '../lib/book-depth-stream';
import { ChartTradeTape, streamCarriesSidedTrades, watchChartTrades } from '../lib/orderflow';

/** Closed bars a chart opens with: enough for EMA 200 to settle, with room to scroll. */
const CHART_BARS = 1_500;
/**
 * A chart of 15 minutes or shorter keeps an open world: its engine holds only
 * the bars about the view — the newest few thousand, back to the week's open
 * at least for its levels — widened as the reader pans back and narrowed again
 * once they are back at the newest, so a minute chart with months behind it is
 * worked out and drawn as one with days. Longer charts hold every bar.
 */
const WINDOW_MAX_BAR_MS = 15 * 60_000;
const WINDOW_BARS = 6_000;
/** How far the window widens each time the reader nears its oldest bar. */
const WIDEN_BARS = 4_000;
/** How near a replay's newest bar comes to the chart's right edge before the chart moves along with it. */
const REPLAY_EDGE_BARS = 3;
const WEEK_MS = 7 * 86_400_000;
/** 1970-01-05 was a Monday: weeks open counted from it. */
const MONDAY_MS = 4 * 86_400_000;
/** Cap on the base bars behind them — 1,500 bars of 30m is 45,000 minutes. */
const MAX_BASE_BARS = 60_000;
/**
 * Fewer where the exchange's bars are folded into the chart's: a week or a
 * month of Bitget's stock tokens, read as 4h bars, would otherwise page back
 * through some three hundred answers and a phone's worth of data.
 */
const MAX_FOLDED_BARS = 12_000;
/** Timeframes the exchange does not stream (2D, 3M…) pick up new bars this often. */
const POLL_MS = 5 * 60_000;
/** How long a GPU context the browser took is waited for before the chart says so. */
const GPU_WAIT_MS = 3_000;
/**
 * Charts drawn with WebGL2 at once. Chrome keeps only four contexts a worker,
 * every chart is in this one, and past four it takes the oldest back; a chart
 * asking for its own back then takes the next one's, until a layout of twenty
 * charts had four left drawing. The rest draw on their 2D canvas, which holds
 * up at the size many charts on a screen are.
 */
const GPU_CHARTS = 4;
const GPU_GONE = 'graphics lost: reload to redraw';
/** A closed bar REST has not vouched for yet is asked for again after these,
 *  the last repeating until it answers. */
const ASK_MS = [4_000, 15_000, 30_000, 60_000];
/** How late a price may go out when no frame is drawn to carry it. */
const PRICE_UNDRAWN_MS = 250;

interface TfInfo {
  timeframe: string;
  interval: string;
  group: number;
  base: string;
  /** The kline stream the forming bar is built from: its own length, or for a 2D, 3D, 2W or 3M bar the days it groups. */
  live: string;
  barMs: number;
  baseMs: number;
  intervalMs: number;
}

interface Bar {
  time: number;
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
  buy?: number;
  closed: boolean;
}

interface ProfileSpec {
  session: string;
  from: string;
}

const scope = self as unknown as { postMessage(msg: FromWorker, transfer?: Transferable[]): void; onmessage: ((e: MessageEvent<ToWorker>) => void) | null };
const post = (msg: FromWorker): void => scope.postMessage(msg);
const message = (e: unknown): string => (e instanceof Error ? e.message : String(e));
/**
 * When a load that failed is tried again by itself: a throttled exchange once
 * it may be asked, one down or out of reach a little later. Before, the
 * chart stayed blank until the page was reloaded.
 */
const againAt = (e: unknown): number =>
  (e as { until?: number } | null)?.until || (/answered (429|5\d\d)|timed out|abort|fetch|network|load failed/i.test(message(e)) ? Date.now() + 15_000 : 0);
const EMPTY = new Float64Array(0);
/** The least time between formula runs within one forming bar. */
const FORMULA_MS = 250;

/** The closed bars' columns with the forming bar after them. */
function withBar(k: FormulaBars, b: Bar): FormulaBars {
  const add = (c: Float64Array, v: number): Float64Array => {
    const out = new Float64Array(c.length + 1);
    out.set(c);
    out[c.length] = v;
    return out;
  };
  const liveBuy = b.buy !== undefined && Number.isFinite(b.buy) && b.buy >= 0 ? b.buy : -1;
  return { time: add(k.time, b.time), open: add(k.open, b.open), high: add(k.high, b.high), low: add(k.low, b.low), close: add(k.close, b.close), volume: add(k.volume, b.volume), buy: add(k.buy ?? new Float64Array(k.time.length).fill(-1), liveBuy) };
}
/** An alert line's style as the engine reads it: see `set_alerts`. */
const DASHES: Record<string, number> = { solid: 1, dashed: 2, dotted: 3 };
const rgba = (color: string | undefined): number => {
  const hex = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(color ?? '');
  return hex ? parseInt(hex[1]! + (hex[2] ?? 'ff'), 16) : 0;
};

const hub = new StreamHub();
const theme = new Map<string, string>();
/** The reader's time zone, minutes east of UTC; charts write intraday times in it. */
let utcOffset = 0;
const slots = new Map<string, Slot>();
/** The exchanges' marks, as the page sent them. */
let marks: { index: number; box: number; spec: string }[] = [];

const info = (tf: string): TfInfo => timeframe_info(tf) as unknown as TfInfo;

function barCols(bars: readonly Bar[]): Cols {
  return {
    time: Float64Array.from(bars, (b) => b.time),
    open: Float64Array.from(bars, (b) => b.open),
    high: Float64Array.from(bars, (b) => b.high),
    low: Float64Array.from(bars, (b) => b.low),
    close: Float64Array.from(bars, (b) => b.close),
    volume: Float64Array.from(bars, (b) => b.volume),
    buy: Float64Array.from(bars, (b) => b.buy ?? -1),
  };
}

/** The decimals an instrument trades at, read off its recent prices. */
function precisionOf(c: Cols): number {
  let digits = 2;
  for (let i = Math.max(0, c.time.length - 500); i < c.time.length; i += 1) {
    digits = Math.max(digits, decimalsOf(c.open[i]!), decimalsOf(c.high[i]!), decimalsOf(c.low[i]!), decimalsOf(c.close[i]!));
    if (digits >= MAX_PRICE_DECIMALS) return MAX_PRICE_DECIMALS;
  }
  return digits;
}

/** Base bars needed for `bars` bars of `tf` from this series. */
const baseBars = (series: CandleSeries, tf: TfInfo, bars: number): number =>
  // A ratio is folded to the chart's bars already, and asks each side for its own.
  series.source === 'ratio'
    ? bars
    : series.source === 'archive'
      ? Math.min(MAX_BASE_BARS, Math.ceil((bars * tf.barMs) / tf.baseMs))
      : Math.min(intervalMs(series.interval) < tf.barMs ? MAX_FOLDED_BARS : MAX_BASE_BARS, Math.ceil((bars * tf.barMs) / intervalMs(series.interval)));

const REST_HOSTS: Partial<Record<Venue, readonly string[]>> = {
  'binance-spot': ['api.binance.com', 'data-api.binance.vision'],
  'binance-perp': ['fapi.binance.com'],
  'bybit-spot': ['api.bybit.com'],
  'bybit-perp': ['api.bybit.com'],
  'okx-spot': ['www.okx.com'],
  'okx-perp': ['www.okx.com'],
  'bitget-spot': ['api.bitget.com'],
  'bitget-perp': ['api.bitget.com'],
  'hyperliquid-perp': ['api.hyperliquid.xyz'],
  'kraken-spot': ['api.kraken.com'],
  'kraken-perp': ['futures.kraken.com'],
  'lighter-perp': ['mainnet.zklighter.elliot.ai'],
  'gate-spot': ['api.gateio.ws'],
  'gate-perp': ['api.gateio.ws'],
  'aster-spot': ['sapi.asterdex.com'],
  'aster-perp': ['fapi.asterdex.com'],
  'htx-spot': ['api.huobi.pro'],
  'htx-perp': ['api.hbdm.com'],
  'bitfinex-spot': ['api-pub.bitfinex.com'],
  'bitfinex-perp': ['api-pub.bitfinex.com'],
  'deribit-perp': ['www.deribit.com'],
  'coinbase-spot': ['api.exchange.coinbase.com'],
  'bitstamp-spot': ['www.bitstamp.net'],
  'bitstamp-perp': ['www.bitstamp.net'],
  'bingx-spot': ['open-api.bingx.com'],
  'bingx-perp': ['open-api.bingx.com'],
  'blofin-perp': ['openapi.blofin.com'],
  'bitunix-perp': ['fapi.bitunix.com'],
  'upbit-spot': ['api.upbit.com'],
  'bithumb-spot': ['api.bithumb.com'],
  'kucoin-spot': ['api.kucoin.com'],
  'kucoin-perp': ['api-futures.kucoin.com'],
  'cryptocom-spot': ['api.crypto.com'],
  'cryptocom-perp': ['api.crypto.com'],
  'hashkey-spot': ['api-glb.hashkey.com'],
  'hashkey-perp': ['api-glb.hashkey.com'],
  'mexc-perp': ['contract.mexc.com'],
  'woofi-perp': ['api.orderly.org'],
  'nado-perp': ['api.prod.nado.xyz'],
  'poloniex-spot': ['api.poloniex.com'],
  'poloniex-perp': ['api.poloniex.com'],
};

function venueHistoryRelayed(venue: Venue): boolean {
  if (venue === 'index' || venue === 'idx') return true;
  const hosts = REST_HOSTS[venue];
  if (!hosts) return false;
  if (hosts.some((host) => lastHttpRoute(host) === 'direct')) return false;
  return hosts.some((host) => lastHttpRoute(host) === 'server' || mustProxyHttp(host) || isBlocked(host));
}

function seriesHistoryRelayed(series: CandleSeries, market: string): boolean | undefined {
  if (series.source === 'archive') return true;
  if (series.source === 'ratio') {
    return (series as RatioSeries).legs.some((leg) => leg.source === 'archive' || venueHistoryRelayed(leg.ref.venue));
  }
  const ref = parseMarket(market);
  return ref ? venueHistoryRelayed(ref.venue) : undefined;
}

/** A chart's candles: one market's series, or one market priced in another. */
async function openChartSeries(market: string, tf: TfInfo): Promise<CandleSeries> {
  const legs = ratioLegs(market);
  if (!legs) return openSeries(market, tf.base, tf.interval);
  const [a, b] = await Promise.all(legs.map((leg) => openSeries(leg, tf.base, tf.interval)));
  const fold = (c: Cols) => fold_candles(tf.timeframe, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols;
  // Loaded only here: a chart of one market never pays for it.
  const { RatioSeries } = await import('./ratio');
  return new RatioSeries([a!, b!], tf.timeframe, fold, (leg, bars) => baseBars(leg, tf, bars));
}

/**
 * Shorter klines combined into the chart's forming bar: the parts of it
 * already closed come from the loaded history, the rest as they stream.
 */
function combiner(timeframe: string, history: Cols): (k: KlineMsg) => KlineMsg | null {
  const parts = new Map<number, KlineMsg>();
  let open = Number.NEGATIVE_INFINITY;
  return (k) => {
    // The engine's own calendar, so a 2D, 2W or 3M bar opens where its folded history does.
    const start = bar_start(timeframe, k.openTime);
    if (start < open) return null;
    if (start > open) {
      open = start;
      parts.clear();
      for (let i = lowerBound(history.time, start); i < history.time.length; i += 1) {
        const t = history.time[i]!;
        const buy = history.buy[i]!;
        parts.set(t, { kind: 'kline', openTime: t, open: history.open[i]!, high: history.high[i]!, low: history.low[i]!, close: history.close[i]!, volume: history.volume[i]!, ...(Number.isFinite(buy) && buy >= 0 ? { buy } : {}), lastTradeId: 0, closed: true });
      }
    }
    parts.set(k.openTime, k);
    const list = [...parts.values()].sort((a, b) => a.openTime - b.openTime);
    const hasBuy = list.every((p) => typeof p.buy === 'number' && Number.isFinite(p.buy) && p.buy >= 0);
    return {
      kind: 'kline',
      openTime: open,
      open: list[0]!.open,
      high: Math.max(...list.map((p) => p.high)),
      low: Math.min(...list.map((p) => p.low)),
      close: list[list.length - 1]!.close,
      volume: list.reduce((sum, p) => sum + p.volume, 0),
      ...(hasBuy ? { buy: list.reduce((sum, p) => sum + p.buy!, 0) } : {}),
      lastTradeId: 0,
      closed: false,
    };
  };
}

class Slot {
  readonly engine: ChartEngine;
  readonly tape: ChartTradeTape;
  /** What market buyers took in the bars the stream is on, by their open. */
  private readonly takers = new Map<number, number>();
  private market = '';
  private timeframe = '';
  private bars = CHART_BARS;
  /** Bars a backtest asked to be held, past the usual: the window keeps them. */
  private depth = 0;
  private series: CandleSeries | null = null;
  /** Closed bars at the chart's timeframe, as the engine holds them. */
  private closed: Cols = emptyCols();
  /** Bars the stream closed that stored history and REST do not cover yet. */
  private extra: Bar[] = [];
  /** The newest bar stored history or REST vouches for; `extra` is the rest. */
  private foldedLast = Number.NEGATIVE_INFINITY;
  /** The newest closed bar REST is still to vouch for, and the timer that keeps asking. */
  private owed = Number.NEGATIVE_INFINITY;
  private owedTimer: ReturnType<typeof setTimeout> | undefined;
  private asks = 0;
  private live: Bar | null = null;
  /** A trade moved the forming bar since the last frame: it goes to the engine once a frame. */
  private liveDue = false;
  /** A bar replay's cursor: bars opening from here on are hidden. Null when live. */
  private replayAt: number | null = null;
  /** The bars the engine holds, newest last, and what it holds at rest (see WINDOW_BARS). */
  private window = Number.POSITIVE_INFINITY;
  private rest = Number.POSITIVE_INFINITY;
  private feed: LiveFeedEngine | null = null;
  private gen = 0;
  private cleanup: (() => void)[] = [];
  private status: ChartStatus = { loading: false, error: null, bars: 0, source: null, live: 'off', relayed: false, historyRelayed: undefined, exhausted: false };
  private legendKey = '';
  private cursor = '';
  /** The time at its right edge when last seen or given, so only a scroll of its own goes to the others. */
  edge: number | undefined;
  private studiesKey = '';
  private metaDirty = true;
  private price = Number.NaN;
  private priceDirty = false;
  private priceTimer: ReturnType<typeof setTimeout> | undefined;
  /** Waiting on the first candles of a market just chosen. */
  private fresh = false;
  /** The closed bars of the market chosen are drawn: until they are, the
   *  forming bar waits, for the chart on screen is still the last market's. */
  private candlesIn = false;
  private demo: ReturnType<typeof setInterval> | undefined;
  /** Its tab is not shown: nothing is drawn, everything else carries on. */
  hidden = false;
  /** The footprint as last handed in: a later one may keep the start of it (`keep`) and send the rest. */
  fp = new Float64Array();
  /** The history footprint last set, in a buffer kept and written over, and how many numbers of it are in use. */
  fpExt = new Float64Array();
  fpExtLen = 0;
  /** The ticker's perpetual on each exchange, whose liquidations the feed shows. */
  private liquidationMarkets: string[] = [];
  private liquidationKey = '';
  /** The studies as last set, for whether open interest is shown. */
  private studies = '';
  /** The reader's formulas on this chart, and the closed bars the engine last had, which they run over. */
  private formulas: FormulaRun[] = [];
  /** The legend's hidden layers: a formula among them is run once, for its legend, and then left alone. */
  private hiddenLayers = new Set<string>();
  /** Formulas the engine holds a run of, so a hidden one keeps its legend. */
  private formulasRan = new Set<string>();
  private formulaBars: FormulaBars | null = null;
  /** The forming bar as the engine last had it, which formulas run over too. */
  private liveBar: Bar | null = null;
  /** When formulas last ran and how long they took: a tick within a bar runs them again after the longer of FORMULA_MS and four times that. */
  private formulasAt = 0;
  private formulaCost = 0;
  private formulaTimer: ReturnType<typeof setTimeout> | undefined;
  /** Destroyed: its engine is freed, and nothing may call it again. */
  private freed = false;
  /** Markets the formulas read besides this chart's: see others.ts. Null until one asks. */
  private others: OtherMarkets | null = null;
  /** The strategy tester's: its bars are handed to the page as they change, and its trades drawn as it says. */
  private watching = false;
  /** The formula ids its drawing goes under now. */
  private strategyIds: string[] = [];
  private readonly openInterest = new OpenInterestFeed((steps) => {
    this.engine.set_open_interest(steps.time, steps.open, steps.high, steps.low, steps.close);
    this.metaDirty = true;
  });
  private readonly feeds = new StudyFeeds(
    () => (this.freed ? null : this.engine),
    () => {
      this.metaDirty = true;
      // If history arrival changed wall_symbol and cleared the live tape, re-hydrate from IndexedDB.
      if (!this.freed && this.market && this.tapeHasStored && this.tapeHydratedMarket === this.market && this.engine.export_book_tape().byteLength === 0) {
        this.hydrateBookTape(this.market, this.gen, true);
      }
      // The heatmap's source label follows the columns that arrive.
      if (!this.freed && this.status.market === this.market) this.setStatus({});
    },
  );
  bookMeta() {
    return this.feeds.bookMeta();
  }
  private readonly frvp = new FrvpFeed((p) => {
    if (this.freed) return;
    this.engine.set_frvp_feed(p.k1Time, p.k1High, p.k1Low, p.k1Close, p.k1Vol, p.k1Buy, p.k5Time, p.k5High, p.k5Low, p.k5Close, p.k5Vol, p.k5Buy, p.flowFlat);
    this.metaDirty = true;
  });
  private frvpMinMs = Infinity;
  private hasVprofile = false;
  private liquidationOff: (() => void)[] = [];
  /** VWAP levels' own bars, followed for the market while the study is on. */
  private levels: LevelFeed | null = null;
  private levelsOf = '';
  /** The shapes' GPU context: taken by the browser and not back yet, and whether that has been said. */
  /** The market and timeframe last asked for, for `?debug`. */
  asked: string | null = null;
  private gpuLost = false;
  private gpuGone = false;
  private gpuTimer: ReturnType<typeof setTimeout> | undefined;
  /** Gone with the chart: freeing the engine loses its context, and a loss heard then would reach a freed engine. */
  private gpuListening = new AbortController();
  private lastVisibleFromMs: number | undefined;
  private depthOff: (() => void) | null = null;
  private depthKey = '';
  /** Last persisted live book tape generation, and debounce timer for IndexedDB writes. */
  private tapeSavedGen = 0;
  private tapeHydratedMarket = '';
  private tapeHasStored = false;
  private tapeSaveTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    readonly id: string,
    readonly gl: OffscreenCanvas,
    private readonly textCanvas: OffscreenCanvas,
    private readonly feedCanvas: OffscreenCanvas,
    flat = false,
  ) {
    // iOS takes a page's WebGL contexts back when it is put away or short of
    // memory, and the chart then stays blank until the page is loaded again.
    // Asking for it back (preventDefault) is what makes the browser restore
    // it; the engine then makes its GPU state again and draws.
    const { signal } = this.gpuListening;
    gl.addEventListener('webglcontextlost', (e) => {
      e.preventDefault();
      this.gpuLost = true;
      clearTimeout(this.gpuTimer);
      this.gpuTimer = setTimeout(() => {
        if (!this.gpuLost) return;
        this.gpuGone = true;
        this.setStatus({ error: GPU_GONE });
        this.engine.set_message(GPU_GONE);
      }, GPU_WAIT_MS);
    }, { signal });
    gl.addEventListener('webglcontextrestored', () => {
      this.gpuLost = false;
      clearTimeout(this.gpuTimer);
      try {
        this.engine.restore_gpu();
      } catch (e) {
        this.setStatus({ error: `graphics not restored: ${message(e)}` });
        return;
      }
      if (this.gpuGone) {
        this.gpuGone = false;
        this.setStatus({ error: null });
        this.engine.set_message(this.status.loading ? 'Loading…' : '');
      }
      schedule();
    }, { signal });
    this.engine = new ChartEngine(gl, textCanvas, feedCanvas, '1h', flat);
    this.tape = new ChartTradeTape(this.engine, () => {
      if (this.freed) return;
      this.metaDirty = true;
      schedule();
    });
    // The page draws the mark, to move it (components/ChartMark); a capture paints its own.
    this.engine.set_page_mark(true);
    for (const [key, value] of theme) this.engine.set_theme_value(key, value);
    this.engine.set_utc_offset(utcOffset);
    // Every exchange's mark, once: a liquidation names the one it came from.
    for (const m of marks) this.engine.set_mark(m.index, m.box, m.spec);
  }

  /**
   * Shown again after its tab was away. The panel mounted afresh and holds
   * nothing, so what is only sent on change — legend, studies, status, price —
   * is sent again.
   */
  show(visible: boolean): void {
    this.hidden = !visible;
    if (!visible) {
      // Out of sight it keeps its bars but not its pictures: three surfaces a
      // screen in size each, past a few charts more than a phone lets a page
      // hold, and iOS then takes graphics back. Drawn again whole when shown.
      for (const c of [this.gl, this.textCanvas, this.feedCanvas]) c.width = c.height = 1;
      return;
    }
    const { width, height, dpr } = this.shown;
    this.engine.resize(width, height, dpr);
    this.legendKey = '';
    this.studiesKey = '';
    this.cursor = '';
    this.metaDirty = true;
    this.priceDirty = true;
    post({ t: 'status', id: this.id, value: this.status });
    if (this.replayAt !== null) this.postReplay();
  }

  markMeta(): void {
    this.metaDirty = true;
  }

  syncFrvp(minNeedMs: number): void {
    this.hasVprofile = true;
    if (Number.isFinite(minNeedMs)) {
      this.frvpMinMs = Math.min(this.frvpMinMs, minNeedMs);
    }
    if (!this.market) return;
    this.frvp.follow(this.market, Number.isFinite(this.frvpMinMs) ? this.frvpMinMs : Date.now() - 48 * 3_600_000);
  }

  /** The size it is drawn at, which a capture draws again larger. */
  private shown = { width: 0, height: 0, dpr: 1 };
  /** Last drawings handed to the engine, so capture can temporarily omit fills/positions/orders without flickering. */
  lastDrawings: DrawingShape[] = [];

  resize(width: number, height: number, dpr: number): void {
    this.shown = { width, height, dpr };
    this.engine.resize(width, height, dpr);
  }

  size(): { width: number; height: number; dpr: number } {
    return this.shown;
  }

  setStudies(value: string): void {
    this.studies = value;
    this.engine.set_studies(isIdxMarket(this.market) ? filterIdxStudies(value) : value);
    this.metaDirty = true;
    this.syncOpenInterest();
    this.reach();
    this.syncLevels();
    this.syncBookDepth();
  }

  /** RSI and Stoch RSI in one pane or two: the studies' panes, and so the page's legends, change with it. */
  setPctApart(apart: boolean): void {
    this.engine.set_pct_apart(apart);
    this.metaDirty = true;
  }

  setFormulas(list: FormulaRun[]): void {
    this.formulas = list;
    this.runFormulas();
  }

  /** Hidden layers: a formula hidden stops running, and the markets only it read are let go; shown, it runs at once. */
  setHidden(value: string): void {
    this.engine.set_hidden(value);
    this.hiddenLayers = new Set(value.split(','));
    this.runFormulas();
    this.syncBookDepth();
  }

  /** The formulas worth running: those shown, and a hidden one the engine has nothing of yet. */
  private running(): FormulaRun[] {
    return this.formulas.filter((f) => !this.hiddenLayers.has(f.id) || !this.formulasRan.has(f.id));
  }

  private keepFormulas(): void {
    this.engine.keep_formulas([...this.formulas.map((f) => f.id), ...this.strategyIds].join(','));
  }

  /** The chart's closed bars to the page, now and as they change, while its strategy tester runs. */
  watchBars(on: boolean): void {
    this.watching = on;
    if (on && this.formulaBars) this.postBars(this.formulaBars);
  }

  private postBars(k: FormulaBars): void {
    const c = copyBars(k);
    scope.postMessage({ t: 'bars', id: this.id, value: { market: this.market, timeframe: this.timeframe, barMs: info(this.timeframe).barMs, decimals: this.engine.precision(), ...c } }, Object.values(c).map((a) => a.buffer));
  }

  /** What the strategy tester drew: its script's own drawing, and its trades on the price. */
  drawStrategy(own: StrategyDrawing | null, trades: StrategyDrawing | null): void {
    if (own) this.engine.set_formula('bt', own.label, own.meta, own.values, false);
    if (trades) this.engine.set_formula('bt-trades', trades.label, trades.meta, trades.values, false);
    this.strategyIds = [...(own ? ['bt'] : []), ...(trades ? ['bt-trades'] : [])];
    this.keepFormulas();
    this.metaDirty = true;
  }

  /** At least `bars` closed bars held, for a backtest over a longer stretch: read behind those held, the view kept. */
  async deepen(bars: number): Promise<void> {
    const series = this.series;
    const want = Math.min(100_000, Math.max(0, Math.round(bars)));
    if (!series || want <= this.closed.time.length || want <= this.depth) return;
    const gen = this.gen;
    this.depth = want;
    const tf = info(this.timeframe);
    if (Number.isFinite(this.window)) this.window = this.rest = Math.max(this.window, this.restWindow(tf));
    this.setStatus({ loading: true });
    try {
      await series.ensure(baseBars(series, tf, want));
      if (gen !== this.gen) return;
      this.refold();
      this.setStatus({ loading: false, exhausted: series.exhausted });
    } catch (e) {
      if (gen === this.gen) this.setStatus({ loading: false, error: `older history: ${message(e)}` });
    }
  }

  /** Each formula over the closed bars the engine holds and the forming one, its lines handed to it; the module loads with the first. */
  private runFormulas(): void {
    if (this.freed) return;
    clearTimeout(this.formulaTimer);
    this.formulaTimer = undefined;
    this.keepFormulas();
    const closed = this.formulaBars;
    const run = this.running();
    if (run.length === 0 || !closed) {
      // The last shown one hidden: the markets it read are not needed now.
      this.others?.keep(new Set());
      return;
    }
    const x = formulaModule();
    if (!x) {
      void formulaReady().then(() => this.runFormulas(), () => undefined);
      return;
    }
    const n = closed.time.length;
    const b = this.liveBar;
    const live = b !== null && (n === 0 || b.time > closed.time[n - 1]!);
    const bars = live ? withBar(closed, b) : closed;
    const start = performance.now();
    const others = this.others?.held.size ? this.others.columns(bars.time) : null;
    const [wanted, read] = [new Set<string>(), new Set<string>()];
    let failed = false;
    for (const f of run) {
      const out = runFormula(x, f.source, f.inputs, bars, this.engine.precision(), others);
      this.formulasRan.add(f.id);
      if ('error' in out) {
        failed = true;
        this.engine.set_formula(f.id, f.label, out.error, EMPTY, false);
      } else {
        // A hidden one, run for its legend, asks for no market.
        if (!this.hiddenLayers.has(f.id)) othersOf(out.meta, wanted, read);
        this.engine.set_formula(f.id, labelOf(out.meta, f.label), out.meta, out.values, live);
      }
    }
    this.formulasAt = performance.now();
    this.formulaCost = this.formulasAt - start;
    this.metaDirty = true;
    if (wanted.size > 0 || this.others) this.wantOthers(wanted, failed ? null : read, n);
  }

  /** Markets the formulas asked for loaded, and the ones none read any more let go. */
  private wantOthers(wanted: Set<string>, read: Set<string> | null, bars: number): void {
    if (!this.others) {
      const [gen, tf] = [this.gen, info(this.timeframe)];
      this.others = new OtherMarkets(this.market, {
        hub,
        base: tf.base,
        interval: tf.interval,
        live: tf.live,
        group: tf.group,
        fold: (c) => fold_candles(tf.timeframe, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols,
        need: (series, n) => baseBars(series, tf, n),
        combiner: (history) => combiner(tf.timeframe, history),
        due: () => gen === this.gen && this.formulasDue(),
      });
    }
    // A script that stopped says nothing of what it reads: nothing is let go then.
    if (read) this.others.keep(new Set([...read, ...wanted]));
    if (wanted.size > 0) {
      this.others.want(wanted, bars);
      // Run again, given them: NaN until each is in.
      this.formulasDue();
    }
  }

  /** The forming bar moved: formulas run over it again, but no more often than they can afford. */
  private formulasDue(): void {
    if (this.freed || this.formulas.length === 0 || this.formulaTimer !== undefined) return;
    const wait = this.formulasAt + Math.max(FORMULA_MS, 4 * this.formulaCost) - performance.now();
    this.formulaTimer = setTimeout(() => this.runFormulas(), Math.max(0, wait));
  }

  private syncLevels(): void {
    const market = /(^|,)vwaplevels/.test(this.studies) ? this.market : '';
    if (market !== this.levelsOf) {
      this.levelsOf = market;
      this.levels?.stop();
      for (const daily of [false, true]) this.engine.set_level_bars(daily, EMPTY, EMPTY, EMPTY, EMPTY, EMPTY, EMPTY);
      this.levels = market
        ? new LevelFeed(
            (timeframe, bars) => hold(market, timeframe, bars),
            () => this.replayAt,
            (daily, c) => {
              this.engine.set_level_bars(daily, c.time, c.open, c.high, c.low, c.close, c.volume);
              this.metaDirty = true;
            },
          )
        : null;
    }
    this.levels?.push();
  }

  /** The base bars asked for so far, for a weekly VWAP. */
  private reached = 0;

  /**
   * A VWAP draws nothing for a period whose open the chart does not hold: a
   * weekly one on a short chart has its history reach back to the week's
   * open, as the window at rest already does — a minute chart loaded a day,
   * and its weekly VWAP was gone from Tuesday. Asked once the history is in,
   * so a study set while it loads is seen then.
   */
  private reach(): void {
    const series = this.series;
    if (!series || this.status.loading || !Number.isFinite(this.rest) || !/(^|,)vwap:1/.test(this.studies)) return;
    const need = baseBars(series, info(this.timeframe), this.rest);
    if (need > this.reached) void series.ensure((this.reached = need)).catch(() => undefined);
  }

  private syncBookDepth(): void {
    // The source label follows the studies. While a market loads, its own status carries it.
    if (!this.freed && this.status.market === this.market) this.setStatus({});
    let sym = '';
    if (!this.freed && this.market && !isIdxMarket(this.market) && !ratioLegs(this.market) && this.replayAt === null) {
      const raw = filterIdxStudies(this.studies);
      for (const tok of raw.split(',')) {
        const t = tok.trim();
        if (!t || this.hiddenLayers.has(t)) continue;
        const [kind, ...rest] = t.split(':');
        if (kind !== 'bookheat' && kind !== 'cgbookheat') continue;
        const params = rest.map(Number);
        const wallsOn = !Number.isFinite(params[4]) || Math.round(params[4]!) !== 0;
        const singleMode = !Number.isFinite(params[8]) || Math.round(params[8]!) === 0;
        if (wallsOn && singleMode) {
          const ref = parseMarket(this.market);
          sym = (ref?.symbol ?? this.market.slice(this.market.indexOf(':') + 1)).toUpperCase();
        }
        break;
      }
    }
    if (sym === this.depthKey) return;
    this.depthOff?.();
    this.depthOff = null;
    this.depthKey = '';
    this.engine.clear_live_depth();
    if (!sym) return;
    this.depthKey = sym;
    this.depthOff = holdDepth(sym, (push) => {
      if (this.freed || this.depthKey !== sym || this.replayAt !== null) return;
      this.engine.push_live_depth(push.ts, push.bids, push.asks);
    });
  }

  /** Open interest follows the chart's market, bars and the study's venues. */
  private syncOpenInterest(): void {
    const ref = parseMarket(this.market);
    if (ref?.venue === 'idx' || ref?.venue === 'index') {
      this.openInterest.stop();
      this.engine.set_open_interest(EMPTY, EMPTY, EMPTY, EMPTY, EMPTY);
      this.feeds.follow(this.market, this.timeframe, this.studies);
      return;
    }
    // A window's first bar moves as it widens and narrows: open interest keeps
    // to the first bar of the history behind it instead, and is not fetched again.
    const from = Number.isFinite(this.window) ? this.series?.cols.time : this.closed.time;
    const first = from && from.length > 0 ? from[0]! : Number.NaN;
    let barMs = 0;
    try {
      barMs = info(this.timeframe).barMs;
    } catch {
      barMs = 0;
    }
    this.openInterest.follow(ref ? coinOf(ref.symbol) : '', barMs, first, ref && barMs > 0 ? oiVenues(this.studies) : null);
    this.feeds.follow(this.market, this.timeframe, this.studies);
  }

  destroy(): void {
    // A formula run already asked for — a timer, the module still loading — finds the engine gone and does nothing.
    this.flushBookTape();
    this.freed = true;
    clearTimeout(this.tapeSaveTimer);
    this.tapeSaveTimer = undefined;
    clearTimeout(this.formulaTimer);
    this.gpuListening.abort();
    clearInterval(this.demo);
    clearTimeout(this.gpuTimer);
    clearTimeout(this.priceTimer);
    this.watchLiquidations([]);
    this.openInterest.stop();
    this.feeds.stop();
    this.levels?.stop();
    this.depthOff?.();
    this.depthOff = null;
    this.depthKey = '';
    this.detach();
    this.tape.setPaused(true);
    this.engine.free();
  }

  /**
   * The feed follows one ticker on every exchange that lists it. Hits carry
   * their exchange's mark; the list comes from the page, which has the catalogue.
   */
  watchLiquidations(markets: string[]): void {
    // The chart's own market decides the server's ticker: a Lighter BTCUSD chart may list no direct venue at all.
    const ref = parseMarket(this.market);
    const symbol = ref?.symbol ?? markets.map((m) => parseMarket(m)?.symbol).find(Boolean);
    const key = `${symbol}|${markets.join()}`;
    if (key === this.liquidationKey) return;
    this.liquidationKey = key;
    for (const off of this.liquidationOff.splice(0)) off();
    this.liquidationMarkets = markets;
    this.engine.clear_liquidations();
    if (!symbol || ref?.venue === 'idx' || ref?.venue === 'index') return;
    const ticker = serverTicker(symbol);
    // The server's feed carries every exchange it follows; without it, the chart's own sockets.
    let direct = false;
    this.liquidationOff.push(
      followLiquidations(ticker, {
        hit: (h) => this.liquidated(h.usd, h.long, markIndex(h.venue)),
        venues: () => {},
        unavailable: () => {
          if (direct || this.liquidationMarkets !== markets) return;
          direct = true;
          this.watchDirectly(markets);
        },
      }),
    );
  }

  /** One just now: no part of a chart in a replay, which stands in the past. */
  private liquidated(usd: number, long: boolean, mark: number): void {
    if (this.replayAt === null) this.engine.push_liquidation(usd, long, mark, Date.now());
  }

  private watchDirectly(markets: string[]): void {
    for (const market of markets) {
      const ref = parseMarket(market);
      if (!ref?.venue.endsWith('perp')) continue;
      const mark = markIndex(ref.venue);
      this.liquidationOff.push(
        hub.subscribe(
          ref.venue,
          { kind: 'liquidations', symbol: ref.symbol },
          {
            message: (m: StreamMsg) => {
              if (m.kind === 'liquidation') this.liquidated(m.price * m.qty, m.long, mark);
            },
            state: () => {},
          },
        ),
      );
    }
  }


  /**
   * Development only: liquidations that never happened, at a given rate, so the
   * pings can be looked at without waiting on the market. Sizes are drawn on a
   * log scale — mostly small hits with the occasional big one, as they arrive
   * in life — and the price wanders a little around the last trade.
   */
  demoLiquidations(perMinute: number): void {
    clearInterval(this.demo);
    this.demo = undefined;
    if (perMinute <= 0) return;
    this.demo = setInterval(
      () => {
        const price = this.price;
        if (!Number.isFinite(price)) return;
        const hit = demoHit(price);
        // Spread across the exchanges the feed follows, as the real ones are.
        const venues = this.liquidationMarkets.length > 0 ? this.liquidationMarkets : PERP_MARKS;
        const from = venues[Math.floor(Math.random() * venues.length)]!;
        this.engine.push_liquidation(hit.price * hit.qty, hit.long, markIndex(from), Date.now());
      },
      Math.max(60_000 / perMinute, 50),
    );
  }

  private detach(): void {
    this.gen += 1;
    this.others?.keep(new Set());
    this.others = null;
    // Another market's bars: a hidden formula's run is of the last one's.
    this.formulasRan.clear();
    for (const fn of this.cleanup.splice(0)) fn();
    clearTimeout(this.owedTimer);
    this.owedTimer = undefined;
    this.owed = Number.NEGATIVE_INFINITY;
    this.feed?.free();
    this.feed = null;
    this.series = null;
  }

  /** Hydrate the right-edge live book tape from IndexedDB for this market. */
  private hydrateBookTape(market: string, gen: number, force = false): void {
    if (!market || isIdxMarket(market) || ratioLegs(market) || this.replayAt !== null) return;
    if (!force && this.tapeHydratedMarket === market) return;
    this.tapeHydratedMarket = market;
    void readBookTape(market).then((bytes) => {
      if (this.freed || gen !== this.gen || this.market !== market) return;
      if (!bytes || bytes.byteLength === 0) {
        this.tapeHasStored = false;
        return;
      }
      this.tapeHasStored = true;
      if (this.engine.import_book_tape(bytes)) {
        this.tapeSavedGen = this.engine.book_tape_generation();
      }
    });
  }

  /** Persist the live book tape to IndexedDB on a throttled cadence when new columns arrive. */
  private scheduleBookTapeSave(): void {
    if (this.freed || !this.market || isIdxMarket(this.market) || ratioLegs(this.market) || this.replayAt !== null) return;
    const g = this.engine.book_tape_generation();
    if (g === this.tapeSavedGen || this.tapeSaveTimer !== undefined) return;
    this.tapeSaveTimer = setTimeout(() => {
      this.tapeSaveTimer = undefined;
      this.flushBookTape();
    }, 6_000);
  }

  private flushBookTape(): void {
    clearTimeout(this.tapeSaveTimer);
    this.tapeSaveTimer = undefined;
    if (this.freed || !this.market || isIdxMarket(this.market) || ratioLegs(this.market) || this.replayAt !== null) return;
    const g = this.engine.book_tape_generation();
    if (g === this.tapeSavedGen) return;
    const bytes = this.engine.export_book_tape();
    this.tapeSavedGen = g;
    if (bytes.byteLength > 0) {
      this.tapeHasStored = true;
      void writeBookTape(this.market, bytes);
    }
  }

  onLiveBook(hasLevels: boolean): void {
    if (!hasLevels) {
      this.tapeHydratedMarket = '';
      return;
    }
    if (this.tapeHydratedMarket !== this.market) this.hydrateBookTape(this.market, this.gen);
    this.scheduleBookTapeSave();
  }

  async load(market: string, timeframe: string, bars = CHART_BARS): Promise<void> {
    if (market === this.market && timeframe === this.timeframe && bars === this.bars && !this.status.error) return;
    if (market !== this.market) this.flushBookTape();
    this.detach();
    const gen = this.gen;
    this.reached = 0;
    const sameTape = market === this.market && timeframe === this.timeframe;
    // The pinned book belongs to the market it was set on; a timeframe or bar-count change keeps it.
    if (market !== this.market) {
      this.engine.pin_book(0);
      this.engine.set_live_book(0, 0, EMPTY);
      this.tapeHydratedMarket = '';
      this.tapeHasStored = false;
      this.tapeSavedGen = this.engine.book_tape_generation();
    }
    this.market = market;
    this.timeframe = timeframe;
    this.hydrateBookTape(market, gen);
    // Re-apply studies when switching between crypto and IDX so order-flow-only studies
    // become inert on IDX and are restored when returning to a crypto market.
    this.engine.set_studies(isIdxMarket(market) ? filterIdxStudies(this.studies) : this.studies);
    if (isIdxMarket(market)) {
      this.openInterest.stop();
      this.feeds.stop();
      this.engine.set_open_interest(EMPTY, EMPTY, EMPTY, EMPTY, EMPTY);
      this.engine.set_book_heatmap_mids(EMPTY);
      this.engine.set_book_heatmap(0, EMPTY, '');
      this.engine.clear_live_depth();
      this.engine.set_liq_heatmap(EMPTY, EMPTY, 1, EMPTY);
      this.engine.set_gex('');
      this.engine.set_options_heatmap(EMPTY);
      this.engine.set_big_trades(EMPTY);
      this.engine.set_bubble_bins(EMPTY, 0);
      this.engine.clear_liquidations();
    }
    this.bars = bars;
    this.depth = 0;
    this.closed = emptyCols();
    this.extra = [];
    this.takers.clear();
    this.live = this.liveBar = null;
    this.price = Number.NaN;
    this.markPrice();
    // Loaded again as it is (more bars, a retry), the trades heard are still lost with the socket's listener.
    if (sameTape) this.tapeGap();
    else this.tape.clear();
    this.engine.clear_live();
    this.engine.set_days(EMPTY, EMPTY, EMPTY, EMPTY, EMPTY);
    this.syncLevels();
    this.syncBookDepth();
    // What is drawn stays, dimmed, rather than blanking the chart for the
    // third of a second the next market's candles take to arrive.
    this.fresh = true;
    this.engine.set_loading(true);
    this.metaDirty = true;
    let tf: TfInfo;
    try {
      tf = info(timeframe);
      this.engine.set_timeframe(timeframe);
    } catch (e) {
      this.fail(message(e));
      return;
    }
    this.liveDue = false;
    this.window = this.rest = this.restWindow(tf);
    this.engine.set_message('Loading…');
    this.candlesIn = false;
    this.setStatus({ loading: true, error: null, bars: 0, source: null, live: 'off', relayed: false, latency: undefined, historyRelayed: undefined, exhausted: false });
    try {
      const series = await openChartSeries(market, tf);
      if (gen !== this.gen) return;
      this.series = series;
      this.cleanup.push(series.subscribe(() => this.refold()));
      // The stream is asked for beside the history, and the forming bar from
      // REST with them, so both are in hand when the closed bars are drawn.
      const early = this.liveEarly(tf);
      if (early) this.startLive(gen, tf);
      this.seed(gen, tf);
      await series.ensure(baseBars(series, tf, bars) + this.replayBack(series));
      if (gen !== this.gen) return;
      this.refold();
      this.reach();
      if (this.replayAt !== null) this.postReplay();
      if (!early) this.startLive(gen, tf);
      if (this.hasVprofile) this.syncFrvp(this.frvpMinMs);
    } catch (e) {
      if (gen === this.gen) this.fail(message(e), againAt(e));
    }
  }

  /**
   * Whether the stream can start before the history is in. A ratio's bar is
   * its two markets' bars joined, and a bar the exchange does not stream at
   * the chart's length is built from shorter ones — both read the history.
   */
  private liveEarly(tf: TfInfo): boolean {
    const ref = parseMarket(this.market);
    return !ratioLegs(this.market) && ref !== null && tf.group === 1 && marketInterval(this.market, ref.venue, tf.live) === tf.live;
  }

  /**
   * The forming bar from REST, for the moment before the stream's first word —
   * which for a quiet market can be seconds: without it the chart showed the
   * last closed bar, its close as the price, hours old on a four-hour chart,
   * and then jumped. The stream's bar takes over the moment it comes, for a
   * kline with no trade id is older than any the stream sends.
   */
  private seed(gen: number, tf: TfInfo): void {
    const ref = parseMarket(this.market);
    if (!ref || ratioLegs(this.market)) return;
    const feed = (this.feed ??= new LiveFeedEngine(this.timeframe));
    const start = bar_start(this.timeframe, Date.now());
    void formingRows(this.market, marketInterval(this.market, ref.venue, tf.live), start)
      .then((rows) => {
        if (gen !== this.gen || rows.length === 0 || feed.bar() !== null) return;
        const high = Math.max(...rows.map((r) => r[2]!));
        const low = Math.min(...rows.map((r) => r[3]!));
        const volume = rows.reduce((sum, r) => sum + r[5]!, 0);
        const takerBuy = rows.every((r) => typeof r[6] === 'number' && Number.isFinite(r[6]) && r[6] >= 0) ? rows.reduce((sum, r) => sum + r[6]!, 0) : -1;
        if (feed.apply_kline_taker(start, rows[0]![1]!, high, low, rows[rows.length - 1]![4]!, volume, -1, false, takerBuy)) this.onLive(feed.bar() as Bar | null);
      })
      .catch(() => undefined);
  }

  /** The live tape emptied with the market unchanged: said, so the page reads the history again and joins it. */
  private tapeGap(): void {
    this.tape.clear();
    this.setStatus({ tapeGap: (this.status.tapeGap ?? 0) + 1 });
  }

  loadFailed(e: unknown): void {
    this.setStatus({ loading: false, error: `not loaded: ${message(e)}` });
  }

  /** `again`: when to load once more by itself, counted down on the chart; 0 for never. */
  private fail(error: string, again = 0): void {
    this.fresh = false;
    this.engine.set_loading(false);
    this.engine.set_candles(EMPTY, EMPTY, EMPTY, EMPTY, EMPTY, EMPTY, EMPTY);
    this.engine.set_message(`Could not load candles: ${error}`);
    this.setStatus({ loading: false, error });
    if (!again) return;
    const { gen, market, timeframe, bars } = this;
    const tick = (): unknown =>
      gen === this.gen &&
      (again > Date.now() ? (this.engine.set_message(`Could not load candles: ${error} · trying again in ${Math.ceil((again - Date.now()) / 1000)} s`), setTimeout(tick, 1000)) : this.load(market, timeframe, bars));
    tick();
  }

  private lastClosedTime(): number {
    const t = this.closed.time;
    return t.length > 0 ? t[t.length - 1]! : Number.NEGATIVE_INFINITY;
  }

  private refold(): void {
    const series = this.series;
    if (!series) return;
    if (Number.isFinite(this.window)) {
      // As the week goes on, the window at rest keeps back to its open.
      const rest = this.restWindow(info(this.timeframe));
      this.window = this.window <= this.rest ? rest : Math.max(this.window, rest);
      this.rest = rest;
    }
    const c = this.tail(series);
    const folded = fold_candles(this.timeframe, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols;
    const last = folded.time.length > 0 ? folded.time[folded.time.length - 1]! : Number.NEGATIVE_INFINITY;
    this.foldedLast = last;
    // A ratio has no exchange's tick to keep to: its decimals come from its own
    // moves. Any other market's are read off its prices (-1).
    // IDX trades in whole rupiah; its indices carry two decimals.
    this.engine.set_price_decimals(series.source === 'ratio' ? (series as RatioSeries).decimals() : isIdxMarket(this.market) ? idxPriceDecimals(this.market) : -1);
    this.extra = this.extra.filter((b) => b.time > last);
    const closed = this.extra.length > 0 ? concatCols([folded, barCols(this.extra)]) : folded;
    // The exchange vouching for a bar the stream already closed changes no bar:
    // working every study out again over all of them — the slowest thing a long
    // minute chart does, and asked for again until the exchange answers — is skipped.
    const same = !this.fresh && sameCols(closed, this.closed);
    this.closed = closed;
    if (!same) this.pushCandles();
    this.syncOpenInterest();
    this.setStatus({ loading: false, error: null, bars: this.closed.time.length, source: series.source, historyRelayed: seriesHistoryRelayed(series, this.market), exhausted: series.exhausted });
  }

  /** The bars the engine holds at rest: see WINDOW_BARS. */
  private restWindow(tf: TfInfo): number {
    if (tf.barMs > WINDOW_MAX_BAR_MS) return Number.POSITIVE_INFINITY;
    const sinceMonday = Math.ceil((((this.replayAt ?? Date.now()) - MONDAY_MS) % WEEK_MS) / tf.barMs);
    return Math.max(WINDOW_BARS, this.bars, this.depth, sinceMonday + 100);
  }

  /**
   * The base bars the window's bars fold from, so a bar closing works over the
   * window's bars and not the months behind them. All of them for a longer chart.
   */
  private tail(series: CandleSeries): Cols {
    const c = series.cols;
    const n = c.time.length;
    // A replay folds every bar once: stepping then only moves where they are cut.
    if (!Number.isFinite(this.window) || this.replayAt !== null) return c;
    // Counted, not timed: across a gap in the bars a stretch of time holds
    // fewer, and widening by time could add none.
    const barMs = info(this.timeframe).barMs;
    let from = n - (this.window + 1) * Math.max(1, Math.round(barMs / intervalMs(series.interval)));
    if (from <= 0) return c;
    // From the first of a bar's base bars, so the oldest bar held is whole.
    while (from < n && Math.floor(c.time[from]! / barMs) === Math.floor(c.time[from - 1]! / barMs)) from += 1;
    return sliceCols(c, from);
  }

  /** Back about the newest bars, the window lets the older ones go again. */
  private narrow(): void {
    if (this.window <= this.rest || this.replayAt !== null) return;
    const held = Math.min(this.window, this.closed.time.length);
    if (this.engine.visible_from() < held - this.rest + WIDEN_BARS) return;
    this.window = this.rest = this.restWindow(info(this.timeframe));
    this.refold();
  }

  private pushCandles(): void {
    const all = this.replayAt === null ? this.closed : sliceCols(this.closed, 0, this.replayEnd());
    const k = all.time.length > this.window ? sliceCols(all, all.time.length - this.window) : all;
    this.engine.set_candles(k.time, k.open, k.high, k.low, k.close, k.volume, k.buy);
    if (this.fresh && k.time.length > 0) {
      // A market of its own opens at its own last bars, not where the one
      // before was scrolled to.
      this.fresh = false;
      this.engine.set_loading(false);
      this.engine.reset_view();
    }
    // A bar longer than a day opens before the week, month or year it sits in,
    // so key levels read the daily bars it was folded from where there are any.
    let days = this.series?.interval === '1d' && info(this.timeframe).barMs > intervalMs('1d') ? this.series.cols : null;
    if (days && this.replayAt !== null) days = sliceCols(days, 0, lowerBound(days.time, this.replayAt));
    this.engine.set_days(days?.time ?? EMPTY, days?.open ?? EMPTY, days?.high ?? EMPTY, days?.low ?? EMPTY, days?.close ?? EMPTY);
    this.levels?.push();
    this.formulaBars = k;
    if (this.watching) this.postBars(k);
    this.engine.set_message(k.time.length > 0 ? '' : this.replayAt === null ? 'No closed candles for this market and timeframe yet.' : 'No bars this far back on this market and timeframe.');
    this.candlesIn = true;
    this.pushLive();
    this.runFormulas();
    this.metaDirty = true;
    if (this.live) this.setPrice(this.live.close);
    else if (k.time.length > 0) this.setPrice(k.close[k.time.length - 1]!);
  }

  /**
   * The bars closed since the newest held, asked for, and the status told which
   * way they came: a read that brings no new bar changes no candle, so nothing
   * else would say that history is direct again.
   */
  private readTail(force = false): void {
    const series = this.series;
    if (!series) return;
    void series
      .refreshTail(force)
      .then(() => {
        if (!this.freed && series === this.series) this.setStatus({ historyRelayed: seriesHistoryRelayed(series, this.market) });
      })
      .catch(() => undefined);
  }

  private startLive(gen: number, tf: TfInfo): void {
    // Back from a lock: the bars that closed while the phone slept are asked
    // for at once, before the stream has even found its feet again.
    this.cleanup.push(onWake(() => this.readTail(true)));
    const legs = ratioLegs(this.market);
    if (legs && this.series?.source === 'ratio') {
      this.startRatioLive(gen, tf, legs, this.series as RatioSeries);
      return;
    }
    const ref = parseMarket(this.market);
    if (!ref) {
      this.setStatus({ live: 'off', latency: undefined });
      const timer = setInterval(() => this.readTail(), POLL_MS);
      this.cleanup.push(() => clearInterval(timer));
      return;
    }
    const feed = (this.feed ??= new LiveFeedEngine(this.timeframe));
    // A bar of several days streams them, and an exchange without this length
    // a shorter one: either is combined here into the chart's bar.
    const streamed = marketInterval(this.market, ref.venue, tf.live);
    const combine = streamed !== tf.live || tf.group > 1 ? combiner(this.timeframe, this.series?.cols ?? emptyCols()) : null;
    const listener: StreamListener = {
      message: (m: StreamMsg) => {
        if (gen !== this.gen) return;
        let changed: boolean;
        if (m.kind === 'kline') {
          const k = combine ? combine(m) : m;
          const takerBuy = k !== null && typeof k.buy === 'number' && Number.isFinite(k.buy) && k.buy >= 0 ? k.buy : -1;
          if (k !== null && takerBuy >= 0) this.takers.set(k.openTime, takerBuy);
          changed = k !== null && feed.apply_kline_taker(k.openTime, k.open, k.high, k.low, k.close, k.volume, k.lastTradeId, k.closed, takerBuy);
        } else if (m.kind === 'trade') {
          if (typeof m.buy === 'boolean') {
            this.tape.push(m.time, m.price, m.qty, m.buy);
            changed = feed.apply_trade_side(m.time, m.price, m.qty, m.buy, m.lastTradeId);
          } else {
            changed = feed.apply_trade(m.time, m.price, m.qty, m.lastTradeId);
          }
        } else {
          changed = false;
        }
        if (changed) this.onLive(feed.bar() as Bar | null);
      },
      state: (state: SocketState, relayed: boolean, latency) => {
        if (gen !== this.gen) return;
        const was = this.status.live;
        this.setStatus({ live: state, relayed, latency });
        // Back from an outage: bars that closed meanwhile come from REST, and gapped tape trades are cleared.
        if (state === 'live' && (was === 'retrying' || was === 'stalled')) {
          if (streamCarriesSidedTrades(ref.venue)) this.tapeGap();
          this.readTail();
        }
      },
    };
    if (!streamCarriesSidedTrades(ref.venue)) {
      // These venues' klines carry no trade id (`lastTradeId` 0), so a print from the separate trade socket
      // cannot be ordered against a kline snapshot: folded in, a trade the snapshot already holds is counted
      // twice, and a stale snapshot rewinds close and volume. The kline owns the forming bar's OHLCV; the
      // prints go to the tape (footprint and delta) only.
      this.cleanup.push(
        watchChartTrades(this.market, this.tape, undefined, () => {
          if (gen === this.gen) this.tapeGap();
        }),
      );
    }
    let off = false;
    this.cleanup.push(() => {
      off = true;
    });
    void nativeOf(this.market).then((symbol) => {
      if (off || gen !== this.gen) return;
      this.cleanup.push(hub.subscribe(ref.venue, { kind: 'kline', symbol, interval: streamed, quiet: lacksUtcOf(this.market) }, listener));
      // Binance's kline publishes about once a second; trades fill in between.
      if (ref.venue.startsWith('binance')) this.cleanup.push(hub.subscribe(ref.venue, { kind: 'trades', symbol }, listener));
    });
  }

  /**
   * A ratio's forming bar: each market's own stream — combined into the
   * chart's bar where its exchange streams a shorter one — and the two divided
   * whenever both stand on the same bar. It is live when both are.
   */
  private startRatioLive(gen: number, tf: TfInfo, legs: [string, string], series: RatioSeries): void {
    const feed = new LiveFeedEngine(this.timeframe);
    this.feed = feed;
    let off = false;
    this.cleanup.push(() => {
      off = true;
    });
    legs.forEach((leg, i) => {
      const ref = parseMarket(leg) as MarketRef;
      const streamed = marketInterval(leg, ref.venue, tf.live);
      const combine = streamed !== tf.live || tf.group > 1 ? combiner(this.timeframe, series.legs[i]!.cols) : null;
      const listener: StreamListener = {
        message: (m: StreamMsg) => {
          if (gen !== this.gen || m.kind !== 'kline') return;
          const k = combine ? combine(m) : m;
          const r = k && series.join(i as 0 | 1, k);
          if (r && feed.apply_kline_taker(r.openTime, r.open, r.high, r.low, r.close, 0, 0, r.closed, -1)) this.onLive(feed.bar() as Bar | null);
        },
        state: (state: SocketState, viaRelay: boolean, latency) => {
          if (gen !== this.gen) return;
          const was = this.status.live;
          const [worst, relayed] = series.stream(i as 0 | 1, state, viaRelay);
          this.setStatus({ live: worst, relayed, ...(latency ? { latency } : {}) });
          if (worst === 'live' && (was === 'retrying' || was === 'stalled')) this.readTail();
        },
      };
      void nativeOf(leg).then((symbol) => {
        if (off || gen !== this.gen) return;
        this.cleanup.push(hub.subscribe(ref.venue, { kind: 'kline', symbol, interval: streamed, quiet: lacksUtcOf(leg) }, listener));
      });
    });
  }

  private onLive(bar: Bar | null): void {
    if (!bar) return;
    const prev = this.live;
    this.live = bar;
    if (prev && bar.time > prev.time) {
      // The previous bar is final. Keep it until stored history or REST covers it.
      if (prev.time > this.lastClosedTime()) {
        const buy = prev.buy !== undefined && Number.isFinite(prev.buy) && prev.buy >= 0 ? prev.buy : this.takers.get(prev.time);
        const done = { ...prev, closed: true, buy };
        this.extra.push(done);
        if (this.candlesIn) {
          this.closed = concatCols([this.closed, barCols([done])]);
          if (this.replayAt === null) this.pushCandles();
        }
      }
      this.takers.delete(prev.time);
      if (this.candlesIn) this.confirm(prev.time);
    }
    // Before the closed bars are in, the chart drawn is the last market's: the
    // bar and its price wait, to go out with them.
    if (!this.candlesIn || this.replayAt !== null) return;
    this.liveDue = true;
    this.setPrice(bar.close);
  }

  /**
   * A bar the stream has just finished is only what the stream saw of it. A
   * socket that went quiet before the close leaves it short — its body stops
   * where the feed did, while the price went on — and nothing else would put it
   * right until the NEXT bar closed: an hour, on an hourly chart. REST has the
   * bar the exchange actually closed, so it is asked until it answers with it:
   * at once, then again and again, further apart, each time past the throttle
   * that keeps ordinary polling polite.
   *
   * Once was not enough. The bar rolls when the exchange's first trade of the
   * next one arrives, stamped by the exchange's clock; a computer whose clock
   * runs a second behind still thinks the old bar is open, asks for nothing,
   * and the throttle then turned away every other ask for half a minute.
   *
   * Three times was not enough either. A phone back from a lock rolls from the
   * bar it fell asleep in to the one forming now, and the bars between come
   * only from REST; its network may take longer than a quarter of a minute to
   * answer, and the chart then jumped from the one bar to the other, the ones
   * between missing, until the next bar closed.
   */
  private confirm(time: number): void {
    if (time > this.owed) {
      this.owed = time;
      this.asks = 0;
    }
    this.ask();
  }

  private ask(): void {
    clearTimeout(this.owedTimer);
    this.owedTimer = undefined;
    const series = this.series;
    if (!series || this.foldedLast >= this.owed) return;
    this.readTail(true);
    this.owedTimer = setTimeout(() => this.ask(), ASK_MS[Math.min(this.asks, ASK_MS.length - 1)]);
    this.asks += 1;
  }

  private pushLive(): void {
    if (this.replayAt !== null) {
      const r = this.replayBar();
      if (r) this.engine.set_live_taker(r.time, r.open, r.high, r.low, r.close, r.volume, r.buy !== undefined && Number.isFinite(r.buy) && r.buy >= 0 ? r.buy : -1);
      else this.engine.clear_live();
      this.liveBar = r;
    } else {
      const b = this.live;
      if (b && b.time > this.lastClosedTime()) {
        const buy = b.buy !== undefined && Number.isFinite(b.buy) && b.buy >= 0 ? b.buy : (this.takers.get(b.time) ?? -1);
        this.engine.set_live_taker(b.time, b.open, b.high, b.low, b.close, b.volume, buy);
      }
      this.liveBar = b && b.time > this.lastClosedTime() ? b : null;
    }
    this.formulasDue();
  }

  /** How many of the closed bars a replay has reached: those whole before its cursor. */
  private replayEnd(): number {
    return lowerBound(this.closed.time, bar_start(this.timeframe, this.replayAt!));
  }

  /** The bar a replay's cursor stands inside, as far as its base bars have come. */
  private replayBar(): Bar | null {
    const c = this.series?.cols;
    if (!c || this.replayAt === null) return null;
    const time = bar_start(this.timeframe, this.replayAt);
    const from = lowerBound(c.time, time);
    const to = lowerBound(c.time, this.replayAt);
    if (from >= to) return null;
    let [high, low, volume, buy, buyKnown] = [c.high[from]!, c.low[from]!, 0, 0, true];
    for (let i = from; i < to; i += 1) {
      high = Math.max(high, c.high[i]!);
      low = Math.min(low, c.low[i]!);
      volume += c.volume[i]!;
      const tb = c.buy[i]!;
      if (Number.isFinite(tb) && tb >= 0) buy += tb;
      else buyKnown = false;
    }
    return { time, open: c.open[from]!, high, low, close: c.close[to - 1]!, volume, buy: buyKnown ? buy : -1, closed: false };
  }

  /** The base bars a chart must also hold to reach back to a replay's cursor: a market or timeframe chosen during one. */
  private replayBack(series: CandleSeries): number {
    if (this.replayAt === null) return 0;
    const back = Math.ceil((Date.now() - this.replayAt) / intervalMs(series.interval));
    return series.source === 'archive' ? back : Math.min(MAX_BASE_BARS, back);
  }

  /** Where the next bar after `time` opens: the bar forming now, past the last closed one. */
  private nextBar(time: number): number {
    const t = this.closed.time;
    const i = lowerBound(t, time + 1);
    return i < t.length ? t[i]! : bar_start(this.timeframe, Date.now());
  }

  private postReplay(): void {
    const at = this.replayAt;
    post({
      t: 'replay',
      id: this.id,
      value: { at, ended: at !== null && at >= bar_start(this.timeframe, Date.now()), base: this.series ? intervalMs(this.series.interval) : 0 },
    });
  }

  /** The bar at `x` becomes the last one shown; where it stood on screen, it stands. */
  replayPick(x: number): void {
    const time = this.engine.bar_time_at(x);
    if (time !== undefined) this.replayTo(this.nextBar(time), true);
    else this.postReplay();
  }

  /** The newest bar shown with a replay's cursor at `at`. */
  private newestAt(at: number): number {
    const start = bar_start(this.timeframe, at);
    return start < at ? start : (this.closed.time[lowerBound(this.closed.time, start) - 1] ?? start);
  }

  /** Into a replay, out of one, or back to where one stood. Every bar is folded on the way in and let go on the way out. */
  replayTo(at: number | null, keepView: boolean): void {
    const was = this.replayAt;
    const anchor = at ?? was;
    if (keepView && anchor !== null) this.engine.pin_view(this.newestAt(anchor));
    this.replayAt = at;
    this.engine.set_replay(at !== null);
    if (this.tape.setPaused(at !== null) && at === null) this.tapeGap();
    this.syncBookDepth();
    if (at === null) {
      this.engine.clear_live();
      this.liveBar = null;
      if (was !== null && Number.isFinite(this.window)) this.window = this.rest = this.restWindow(info(this.timeframe));
    } else {
      // What came in on its own from now is not this chart's: the ones sliding up it now go too.
      this.engine.clear_liquidations();
    }
    this.closed = emptyCols();
    this.refold();
    if (at === null && !keepView) this.engine.show_newest();
    this.postReplay();
  }

  /** Forward: to where the next bar opens, or by `ms`, never past the bar forming now. */
  replayStep(ms: number): void {
    const at = this.replayAt;
    if (at !== null && this.closed.time.length > 0) {
      const next = Math.min(bar_start(this.timeframe, Date.now()), ms > 0 ? (Math.floor(at / ms) + 1) * ms : this.nextBar(at));
      if (next > at) this.replayMove(at, next);
    }
    this.postReplay();
  }

  private replayMove(at: number, next: number): void {
    // Bars come in with the chart standing still until the newest nears its edge,
    // and from there it moves along, as it does live. Scrolled back, it stays there.
    const room = this.engine.right_room();
    if (room < 0 || room > REPLAY_EDGE_BARS) this.engine.pin_view(this.newestAt(at));
    const reached = this.replayEnd();
    this.replayAt = next;
    if (this.replayEnd() !== reached) this.pushCandles();
    else this.pushLive();
  }

  private setPrice(price: number): void {
    // A replay's price is the past's: the toolbar and the tab's title say none rather than that one.
    const shown = this.replayAt === null ? price : Number.NaN;
    if (Object.is(shown, this.price)) return;
    this.price = shown;
    this.markPrice();
  }

  /**
   * The price goes out with the next frame — or, when no frame comes because
   * the page is in the background or this tab is not shown, a moment later:
   * the browser tab's title follows it there.
   */
  private markPrice(): void {
    this.priceDirty = true;
    this.priceTimer ??= setTimeout(() => {
      this.priceTimer = undefined;
      this.flushPrice();
    }, PRICE_UNDRAWN_MS);
  }

  private flushPrice(): void {
    if (!this.priceDirty) return;
    this.priceDirty = false;
    post({ t: 'price', id: this.id, market: this.market, price: this.price, precision: this.engine.precision() });
  }

  private heatmapSource(): string | undefined {
    const shown = this.studies.split(',').some((s) => /^(cg)?bookheat(:|$)/.test(s.trim()) && !this.hiddenLayers.has(s.trim()));
    const { source, mode, pending } = this.feeds.bookMeta();
    return shown && !pending && source ? bookHistoryLabel(source, mode === 'agg') : undefined;
  }

  private setStatus(patch: Partial<ChartStatus>): void {
    // A market loaded while the graphics are gone is still not drawn: the word stays.
    const next = { ...this.status, ...patch, ...(this.gpuGone && !patch.error ? { error: GPU_GONE } : {}), market: this.market, timeframe: this.timeframe, bookSource: bookSourceOf(this.market, this.studies, this.hiddenLayers), heatmapSource: this.heatmapSource() };
    const keys = Object.keys(next) as (keyof ChartStatus)[];
    if (keys.every((k) => next[k] === this.status[k])) return;
    this.status = next;
    post({ t: 'status', id: this.id, value: next });
  }

  pointer(kind: PointerKind, x: number, y: number, button: number, shift = false, ctrl = false, touch = false): void {
    const e = this.engine;
    e.set_shift(shift);
    e.set_ctrl(ctrl);
    e.set_touch(touch);
    if (kind === 'move') e.pointer_move(x, y);
    else if (kind === 'down') e.pointer_down(x, y, button);
    else if (kind === 'up') e.pointer_up(x, y);
    else if (kind === 'leave') e.pointer_leave();
    else if (kind === 'hold') e.pointer_hold(x, y);
    else e.double_click(x, y);
    this.afterInput();
  }

  afterInput(): void {
    if (syncCrosshair || syncTime) keepInStep(this);
    const cursor = this.engine.cursor();
    if (cursor !== this.cursor) {
      this.cursor = cursor;
      post({ t: 'cursor', id: this.id, value: cursor });
    }
    this.flushEvents();
  }

  private flushEvents(): void {
    for (const event of this.engine.take_events() as ChartEvent[]) {
      if (event.type === 'needHistory') void this.loadOlder();
      else post({ t: 'event', id: this.id, event });
    }
  }

  private async loadOlder(): Promise<void> {
    // A replay has every bar folded: the window is only how many of them the engine is given.
    if (this.replayAt !== null && this.replayEnd() > this.window) {
      this.window += WIDEN_BARS;
      this.pushCandles();
      return;
    }
    // Bars already held come into the window before any are fetched.
    const held = this.series?.cols.time;
    if (held && held.length > 0 && this.closed.time.length > 0 && held[0]! < this.closed.time[0]!) {
      this.window += WIDEN_BARS;
      this.refold();
      return;
    }
    const series = this.series;
    const gen = this.gen;
    if (!series || series.exhausted) return;
    if (Number.isFinite(this.window)) this.window += WIDEN_BARS;
    this.setStatus({ loading: true });
    try {
      await series.older();
      if (gen === this.gen) this.setStatus({ loading: false, exhausted: series.exhausted });
    } catch (e) {
      if (gen === this.gen) this.setStatus({ loading: false, error: `older history: ${message(e)}` });
    }
  }

  wallSource(): ChartStatus['bookSource'] {
    return this.status.bookSource ?? (this.depthKey ? BOOK_SOURCE : undefined);
  }

  /** The forming bar as trades last moved it, into the engine: once a frame, and before a picture. */
  flushLive(): void {
    this.tape.flush();
    if (!this.liveDue) return;
    this.liveDue = false;
    this.pushLive();
  }

  frame(now: number): void {
    this.flushLive();
    this.narrow();
    if (this.engine.draw(now)) {
      const legend = this.engine.legend();
      const key = JSON.stringify(legend);
      if (key !== this.legendKey) {
        this.legendKey = key;
        post({ t: 'legend', id: this.id, value: legend });
      }
      const all = this.closed.time;
      if (all.length > 0) {
        const kStart = Math.max(0, all.length - this.window);
        const visIdx = Math.max(0, Math.floor(this.engine.visible_from()));
        const visTime = all[Math.min(all.length - 1, kStart + visIdx)];
        if (visTime && visTime !== this.lastVisibleFromMs) {
          this.lastVisibleFromMs = visTime;
          this.setStatus({ visibleFromMs: visTime });
          this.feeds.visibleFrom(visTime);
        }
      }
      this.setStatus({ bookPin: this.engine.book_pinned() || undefined });
      this.flushEvents();
    }
    if (this.metaDirty) {
      this.metaDirty = false;
      const studies = this.engine.studies();
      const key = JSON.stringify(studies);
      if (key !== this.studiesKey) {
        this.studiesKey = key;
        post({ t: 'studies', id: this.id, value: studies });
      }
    }
    this.flushPrice();
  }
}

// ---------------------------------------------------------------- analysis calls

/** A series kept alive and loaded for the length of one call. */
async function hold(market: string, timeframe: string, bars: number): Promise<{ series: CandleSeries; tf: TfInfo; release: () => void }> {
  const tf = info(timeframe);
  const series = await openChartSeries(market, tf);
  const release = series.subscribe(() => {});
  try {
    await series.ensure(baseBars(series, tf, bars));
  } catch (e) {
    release();
    throw e;
  }
  return { series, tf, release };
}

const lastBars = (c: Cols, n: number): Cols => sliceCols(c, Math.max(0, c.time.length - n));
/** Bars to hand the page: copies, whose buffers can be given away. */
const copyBars = (k: FormulaBars) => ({ time: k.time.slice(), open: k.open.slice(), high: k.high.slice(), low: k.low.slice(), close: k.close.slice(), volume: k.volume.slice(), ...(k.buy ? { buy: k.buy.slice() } : {}) });

/** Source bars in one profile session. */
const SESSION_BARS: Record<string, number> = { '1d': 24, '1w': 7, '1M': 31 };

async function valuesCall({ market, timeframe, basis, profile = true, bars: wanted = CHART_BARS }: Calls['values']['args']): Promise<IndicatorValues | null> {
  const chart = await hold(market, timeframe, Math.max(50, Math.min(CHART_BARS, wanted)));
  const spec = profile ? (profile_spec(timeframe) as ProfileSpec | null) : null;
  let src: Awaited<ReturnType<typeof hold>> | null = null;
  try {
    const c = chart.series.cols;
    const bars = fold_candles(timeframe, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols;
    let s = emptyCols();
    if (spec) {
      // Enough source bars to cover the prior session of the last bar, and the view.
      const want = Math.min(20_000, Math.ceil((Math.min(bars.time.length, 300) * chart.tf.barMs) / info(spec.from).barMs) + 2 * (SESSION_BARS[spec.session] ?? 31));
      src = await hold(market, spec.from, want);
      s = lastBars(src.series.cols, want);
    }
    const k = lastBars(bars, 300);
    const out = indicator_values(timeframe, bars.time, bars.open, bars.high, bars.low, bars.close, bars.volume, s.time, s.open, s.high, s.low, s.close, s.volume, basis) as Omit<IndicatorValues, 'precision'> | null;
    return out && { ...out, precision: precisionOf(k) };
  } finally {
    chart.release();
    src?.release();
  }
}

async function dailyCall({ market, days }: Calls['daily']['args']): Promise<DailyBars> {
  const held = await hold(market, '1d', Math.max(1, Math.min(CHART_BARS, days)));
  try {
    const c = held.series.cols;
    const bars = lastBars(fold_candles('1d', c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols, days);
    return { time: [...bars.time], open: [...bars.open], high: [...bars.high], low: [...bars.low], close: [...bars.close], precision: precisionOf(bars) };
  } finally {
    held.release();
  }
}

type Handlers = { [K in CallName]: (args: Calls[K]['args']) => Calls[K]['result'] | Promise<Calls[K]['result']> };

const calls: Handlers = {
  studyCatalog: () => study_catalog() as StudyDefinition[],
  formulaDescribe: async ({ source }) => describeFormula(await formulaReady(), source),
  key: ({ id, key }) => {
    const slot = slots.get(id);
    if (!slot) return false;
    const used = slot.engine.key(key);
    slot.afterInput();
    return used;
  },
  priceAt: ({ id, y }) => {
    const p = slots.get(id)?.engine.price_at(y);
    return p !== undefined && Number.isFinite(p) ? p : null;
  },
  heatmapMatrix: ({ id, x, y }) => {
    const raw = slots.get(id)?.engine.heatmap_matrix(x, y);
    if (!raw) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  },
  heatmapStats: ({ id, layer, screenOnly }) => {
    const slot = slots.get(id);
    const raw = slot?.engine.heatmap_stats(layer, screenOnly);
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      return layer === 1 ? { ...parsed, ...slot!.bookMeta() } : parsed;
    } catch {
      return null;
    }
  },
  bookWalls: ({ id }) => {
    const slot = slots.get(id);
    const raw = slot?.engine.book_walls();
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      const bookSource = slot!.wallSource();
      return bookSource ? { ...parsed, bookSource } : parsed;
    } catch {
      return null;
    }
  },
  selectWall: ({ id, price, side }) => {
    const slot = slots.get(id);
    if (!slot) return;
    slot.engine.select_wall(price, side);
    slot.frame(performance.now());
  },
  footprintReport: ({ id }) => {
    const raw = slots.get(id)?.engine.footprint_report();
    if (!raw) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  },
  footprintBar: ({ id, time }) => {
    const raw = slots.get(id)?.engine.footprint_bar(time);
    if (!raw) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  },
  footprintDetail: ({ id, x, y }) => {
    const raw = slots.get(id)?.engine.footprint_detail(x, y);
    if (!raw) return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  },
  values: valuesCall,
  daily: dailyCall,
  capture: captureCall,
  prefetch: prefetchCall,
  lowerBars: async ({ market, interval, barMs, times }) => {
    const out = [];
    // One at a time, as a chart's own history is read: the exchange is asked gently.
    for (const t of times.slice(0, 40)) out.push(await rangeCols(market, interval, t, t + barMs).catch(() => null));
    return out;
  },
  marketBars: async ({ market, timeframe, bars }) => {
    const held = await hold(market, timeframe, bars);
    try {
      const c = held.series.cols;
      const k = lastBars(fold_candles(timeframe, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Date.now()) as unknown as Cols, bars);
      return { ...copyBars(k), barMs: held.tf.barMs, decimals: precisionOf(k) };
    } finally {
      held.release();
    }
  },
  symbolCard: async ({ market, timeframe }) => {
    // The bar still forming is kept, as the reference reads its klines: the rating and the returns run to now.
    const read = async (tf: string, n: number): Promise<Cols> => {
      const held = await hold(market, tf, n);
      try {
        const c = held.series.cols;
        return lastBars(fold_candles(tf, c.time, c.open, c.high, c.low, c.close, c.volume, c.buy, Number.MAX_SAFE_INTEGER) as unknown as Cols, n);
      } finally {
        held.release();
      }
    };
    const [bars, days] = await Promise.all([read(timeframe, 300), read('1d', 400)]);
    const raw = symbol_rating(bars.high, bars.low, bars.close);
    return { rating: raw ? JSON.parse(raw) : null, returns: Array.from(symbol_returns(days.time, days.close), (v) => (Number.isFinite(v) ? v : null)) };
  },
  ping: ({ id }) => ({ worker: WORKER, up: Math.round((Date.now() - STARTED) / 1000), got, slots: slots.size, asked: slots.get(id)?.asked ?? null }),
};

/**
 * A market the reader is about to ask for: the pointer resting on a watchlist
 * row is enough. The series lands in the registry, where the chart finds it
 * already loaded — on a market with no archive that is the third of a second
 * the exchange takes. Failures are silent: nobody asked for anything yet.
 */
async function prefetchCall({ market, timeframe }: Calls['prefetch']['args']): Promise<null> {
  try {
    const tf = info(timeframe);
    const series = await openChartSeries(market, tf);
    // Held while it loads, so it is not evicted before the chart arrives.
    const release = series.subscribe(() => {});
    try {
      await series.ensure(baseBars(series, tf, CHART_BARS));
    } finally {
      release();
    }
  } catch {
    // The chart will say what went wrong when it is really asked for.
  }
  return null;
}

/** The most a picture is blown up: past this it is pixels, not detail. */
const MAX_CAPTURE_SCALE = 6;

/**
 * The chart as it stands, drawn again into canvases of its own at `wide`
 * pixels across. Nothing on screen changes: the engine goes back to the size it
 * was at the moment it is done.
 */
async function captureCall({ id, wide, mark, hide }: Calls['capture']['args']): Promise<Calls['capture']['result']> {
  const slot = slots.get(id);
  if (!slot) throw new Error('that chart is not open');
  const { width, height, dpr } = slot.size();
  if (!(width > 0 && height > 0)) throw new Error('that chart has no size yet');
  const byWidth = wide / (width * dpr);
  const byHeight = wide / (height * dpr);
  const scale = Math.min(MAX_CAPTURE_SCALE, Math.max(1, Math.min(byWidth, byHeight)));
  const [w, h] = [Math.round(width * dpr * scale), Math.round(height * dpr * scale)];
  const shapes = new OffscreenCanvas(w, h);
  const labels = new OffscreenCanvas(w, h);
  slot.flushLive();
  const hideAny = Boolean(hide && (hide.fills || hide.positions || hide.orders) && slot.lastDrawings.length > 0);
  if (hideAny && hide) {
    const filtered = slot.lastDrawings.filter((d) => {
      const sk = d.style?.shareKind;
      const liveTag = d.style?.live;
      const isOverlay = d.id !== null && d.id <= -2_000_000;
      const isFill = sk === 'fill' || (isOverlay && (d.kind === 'markup' || d.kind === 'markdown'));
      const isPosition = sk === 'position' || liveTag === 'entry';
      const isOrder = sk === 'order' || liveTag === 'order' || liveTag === 'draft';
      if (hide.fills && isFill) return false;
      if (hide.positions && isPosition) return false;
      if (hide.orders && isOrder) return false;
      return true;
    });
    slot.engine.set_drawings(filtered);
  }
  try {
    slot.engine.draw_into(shapes, labels, scale, Date.now(), mark ?? true);
  } finally {
    if (hideAny) slot.engine.set_drawings(slot.lastDrawings);
  }
  const out = new OffscreenCanvas(w, h);
  const ctx = out.getContext('2d');
  if (!ctx) throw new Error('this browser will not draw the picture');
  ctx.drawImage(shapes, 0, 0);
  ctx.drawImage(labels, 0, 0);
  // Made a PNG on the page, once its title is on.
  return { picture: out.transferToImageBitmap(), px: dpr * scale };
}

async function answer(req: number, name: CallName, args: unknown): Promise<void> {
  try {
    const value = await (calls[name] as (a: unknown) => unknown)(args);
    post({ t: 'reply', req, value });
  } catch (e) {
    post({ t: 'reply', req, error: message(e) });
  }
}

// ---------------------------------------------------------------- loop and messages

const raf: (cb: () => void) => void =
  typeof requestAnimationFrame === 'function' ? (cb) => void requestAnimationFrame(cb) : (cb) => void setTimeout(cb, 16);
let scheduled = false;

/** Frames run while a chart is seen: with every one hidden the loop stops, and showing one starts it. */
function schedule(): void {
  if (scheduled || ![...slots.values()].some((s) => !s.hidden)) return;
  scheduled = true;
  raf(tick);
}

function tick(): void {
  scheduled = false;
  const now = Date.now();
  for (const slot of slots.values()) {
    if (slot.hidden) continue;
    try {
      slot.frame(now);
    } catch (e) {
      console.error('chart frame failed', e);
    }
  }
  schedule();
}

/** What the layout keeps in step across its charts, as the page's switches say. */
let syncCrosshair = false;
let syncTime = false;

/** Input on one chart: the others take its crosshair's time and, when it scrolled, the time at its right edge. */
function keepInStep(from: Slot): void {
  const time = syncCrosshair ? from.engine.crosshair_time() : undefined;
  const edge = syncTime ? from.engine.edge_time() : undefined;
  const moved = edge !== undefined && edge !== from.edge;
  if (moved) from.edge = edge;
  for (const slot of slots.values()) {
    if (slot === from) continue;
    if (syncCrosshair) slot.engine.set_linked_crosshair(time);
    if (moved) {
      slot.engine.set_edge_time(edge);
      slot.edge = slot.engine.edge_time();
    }
  }
  schedule();
}

function handle(msg: ToWorker): void {
  if (msg.t === 'sync') {
    syncCrosshair = msg.crosshair;
    syncTime = msg.time;
    if (!syncCrosshair) for (const slot of slots.values()) slot.engine.set_linked_crosshair(undefined);
    schedule();
    return;
  }
  if (msg.t === 'call') {
    void answer(msg.req, msg.name, msg.args);
    return;
  }
  if (msg.t === 'timeZone') {
    utcOffset = msg.offsetMinutes;
    for (const slot of slots.values()) slot.engine.set_utc_offset(utcOffset);
    return;
  }
  if (msg.t === 'marks') {
    marks = msg.list;
    for (const slot of slots.values()) for (const m of marks) slot.engine.set_mark(m.index, m.box, m.spec);
    return;
  }
  if (msg.t === 'theme') {
    theme.set(msg.key, msg.value);
    for (const slot of slots.values()) {
      slot.engine.set_theme_value(msg.key, msg.value);
      slot.markMeta();
    }
    return;
  }
  if (msg.t === 'create') {
    try {
      // Past the graphics budget a chart draws its shapes on its 2D canvas.
      const gpu = [...slots.values()].filter((s) => s.engine.renderer() === 'webgl2').length;
      const slot = new Slot(msg.id, msg.gl, msg.text, msg.feed, msg.flat === true || gpu >= GPU_CHARTS);
      slot.resize(msg.width, msg.height, msg.dpr);
      slots.set(msg.id, slot);
      schedule();
    } catch (e) {
      post({ t: 'status', id: msg.id, value: { loading: false, error: message(e), bars: 0, source: null, live: 'off', relayed: false, exhausted: false } });
    }
    return;
  }
  const slot = slots.get(msg.id);
  if (!slot) return;
  switch (msg.t) {
    case 'destroy':
      slot.destroy();
      slots.delete(msg.id);
      break;
    case 'resize':
      slot.resize(msg.width, msg.height, msg.dpr);
      break;
    case 'visible':
      slot.show(msg.value);
      schedule();
      break;
    case 'loseGpu':
      // Development only: the GPU context taken as iOS takes it, and given back after `ms` (never when negative).
      if (import.meta.env.DEV) {
        const ext = (slot.gl.getContext('webgl2') as WebGL2RenderingContext | null)?.getExtension('WEBGL_lose_context');
        ext?.loseContext();
        if (ext && msg.ms >= 0) setTimeout(() => ext.restoreContext(), msg.ms);
      }
      break;
    case 'demoLiquidations':
      slot.demoLiquidations(msg.perMinute);
      break;
    case 'liquidationMarkets':
      slot.watchLiquidations(msg.markets);
      break;
    case 'market':
      slot.asked = `${msg.market} ${msg.timeframe}`;
      // A load that throws says so on the chart: unheard, the chart kept the
      // last market under the new one's name — and a market already noted as
      // the one held, without an error, is not loaded again when asked.
      slot.load(msg.market, msg.timeframe, msg.bars).catch((e: unknown) => slot.loadFailed(e));
      break;
    case 'studies':
      slot.setStudies(msg.value);
      break;
    case 'formulas':
      slot.setFormulas(msg.value);
      break;
    case 'watchBars':
      slot.watchBars(msg.on);
      break;
    case 'strategyDrawing':
      slot.drawStrategy(msg.own, msg.trades);
      break;
    case 'depth':
      void slot.deepen(msg.bars);
      break;
    case 'hidden':
      slot.setHidden(msg.value);
      slot.markMeta();
      break;
    case 'studyStyles':
      slot.engine.set_styles(msg.value);
      slot.markMeta();
      break;
    case 'log':
      slot.engine.set_log_scale(msg.value);
      break;
    case 'tpo':
      slot.engine.set_tpo(msg.value);
      slot.markMeta();
      break;
    case 'tpoSettings':
      slot.engine.set_tpo_settings(msg.value);
      break;
    case 'tpoEdits':
      slot.engine.set_tpo_edits(msg.value);
      break;
    case 'paneWeights':
      slot.engine.set_pane_weights(msg.value);
      break;
    case 'pctApart':
      slot.setPctApart(msg.value);
      break;
    case 'tool':
      slot.engine.set_tool(msg.value, msg.style);
      if (msg.value === 'vprofile') {
        slot.syncFrvp(Infinity);
      }
      break;
    case 'magnet':
      slot.engine.set_magnet(msg.value);
      break;
    case 'drawings': {
      slot.lastDrawings = msg.list;
      slot.engine.set_drawings(msg.list);
      const vpTimes = msg.list
        .filter((d) => d.kind === 'vprofile')
        .flatMap((d) => d.points.map((p) => p.time))
        .filter((t) => Number.isFinite(t));
      if (vpTimes.length > 0) {
        slot.syncFrvp(Math.min(...vpTimes));
      }
      break;
    }
    case 'alerts':
      slot.engine.set_alerts(Float64Array.from(msg.list.flatMap((a) => [a.id, a.price, rgba(a.style?.color), DASHES[a.style?.dash ?? ''] ?? 0, a.style?.width ?? 0])));
      break;
    case 'footprint': {
      slot.tape.flush();
      const f = new Float64Array((msg.keep ??= 0) + msg.flat.length);
      f.set(slot.fp.subarray(0, msg.keep));
      f.set(msg.flat, msg.keep);
      slot.engine.set_footprint((slot.fp = f), msg.grid, msg.fitted);
      slot.tape.joinFootprint(msg.readAt);
      break;
    }
    case 'footprintExt': {
      slot.tape.flush();
      // The numbers the page says stay, then what it sent, in a buffer kept from one to the next.
      const keep = Math.min(msg.keep ?? 0, slot.fpExtLen);
      const need = keep + msg.flat.length;
      if (slot.fpExt.length < need) {
        const grown = new Float64Array(Math.ceil(need * 1.25));
        grown.set(slot.fpExt.subarray(0, keep));
        slot.fpExt = grown;
      }
      slot.fpExt.set(msg.flat, keep);
      slot.fpExtLen = need;
      slot.engine.set_footprint_ext(slot.fpExt.subarray(0, need), msg.grid, msg.fitted);
      slot.tape.joinFootprint(msg.readAt);
      break;
    }
    case 'footprintShown':
      slot.engine.set_footprint_shown(msg.value);
      break;
    case 'footprintOptions':
      slot.engine.set_footprint_options(msg.value);
      break;
    case 'footprintConfig':
      slot.engine.set_footprint_config(msg.value);
      break;
    case 'flow':
      slot.engine.set_flow(Float64Array.from(msg.marks.flatMap((m) => [m.at, m.price, m.usd])));
      break;
    case 'bigTrades':
      slot.engine.set_big_trades(msg.flat);
      break;
    case 'bigFills':
      slot.engine.push_big_fills(msg.flat, msg.fresh);
      break;
    case 'priceTick':
      slot.engine.set_price_tick(msg.tick);
      break;
    case 'liveBook':
      slot.engine.set_live_book(msg.tick, msg.reach, msg.flat);
      slot.onLiveBook(msg.flat.length > 0);
      break;
    case 'bubbleBins':
      slot.tape.flush();
      slot.engine.set_bubble_bins(msg.flat, msg.bin);
      slot.tape.joinBubbles(msg.readAt);
      break;
    case 'replayPick':
      slot.replayPick(msg.x);
      break;
    case 'replayStep':
      slot.replayStep(msg.ms);
      break;
    case 'replayAt':
      slot.replayTo(msg.at, msg.keepView ?? false);
      break;
    case 'selected':
      slot.engine.set_selected(msg.value ?? Number.NaN);
      break;
    case 'resetView':
      slot.engine.reset_view();
      break;
    case 'pinBook':
      slot.engine.pin_book(msg.time);
      slot.frame(performance.now());
      break;
    case 'autoScale':
      slot.engine.set_auto_scale();
      slot.afterInput();
      break;
    case 'range':
      slot.engine.show_range(msg.days ?? Number.NaN);
      break;
    case 'span':
      slot.engine.show_span(msg.from, msg.to);
      break;
    case 'pointer':
      slot.pointer(msg.kind, msg.x, msg.y, msg.button, msg.shift, msg.ctrl, msg.touch);
      break;
    case 'wheel':
      slot.engine.wheel(msg.x, msg.y, msg.dx, msg.dy);
      slot.afterInput();
      break;
  }
}

let ready = false;
const queued: ToWorker[] = [];

/** Messages from the page so far, and which worker this is and since when, for `?debug`. */
let got = 0;
const WORKER = Math.random().toString(36).slice(2, 6);
const STARTED = Date.now();

scope.onmessage = (e) => {
  got += 1;
  if (ready) handle(e.data);
  else queued.push(e.data);
};

init({ module_or_path: wasmUrl })
  .then(() => {
    ready = true;
    post({ t: 'ready' });
    for (const msg of queued.splice(0)) handle(msg);
  })
  .catch((e: unknown) => post({ t: 'fatal', message: `the chart engine failed to load: ${message(e)}` }));
