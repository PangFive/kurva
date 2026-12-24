/**
 * The workspace: a tree of splits and tab groups, the panels in it, the link
 * groups that make panels follow one market, and theme overrides. Stored whole
 * as one JSON document, locally and on the server.
 *
 * Every operation here mutates a draft; the store clones, applies and
 * reconciles, so the tree functions stay plain and testable.
 */
import { DEFAULT_MARKET, isChartMarket, isMarket } from '../lib/markets';
import { bookHeatAsReference, liftBookOpacity, migrateIds, migrateStyleKeys, resetHeatFloors } from '../lib/legacy-ids';
import { readStyles, type StudyStyles } from '../lib/study-style';
import { FLAGS, isSection, SECTION_NAME_MAX, sectionName } from '../lib/watchlist';

const isSectionItem = (v: unknown): v is string => typeof v === 'string' && isSection(v) && v.length > 1 && v.length <= SECTION_NAME_MAX + 1;
import { FAVORITE_TIMEFRAMES, isTimeframe, TIMEFRAMES, tfLonger, tfMs } from '../lib/timeframes';

/** Saved heatmaps are brought to the reference's defaults once for each step up: see heatScale. */
const HEAT_SCALE = 5;

/** What a new panel can be. `tpo` is a preset: a chart drawn as TPO profiles. */
export type PanelType = 'chart' | 'watchlist' | 'tpo' | 'values' | 'liquidations' | 'flow' | 'signals' | 'alerts' | 'dom' | 'tape' | 'econ' | 'trade' | 'positions' | 'gex' | 'footprint';

/** How a footprint level reads, named as CoinGlass Legend + Muara name them. */
export const FOOTPRINT_MODES: readonly { value: string; label: string }[] = [
  { value: 'ba', label: 'Bid × Ask' },
  { value: 'delta', label: 'Delta' },
  { value: 'total', label: 'Volume' },
  { value: 'avg', label: 'Avg size' },
  { value: 'prof', label: 'Buy/sell profile' },
  { value: 'dprof', label: 'Delta profile' },
  { value: 'cluster', label: 'Cluster' },
  { value: 'ladder', label: 'Ladder' },
];

/** What a footprint column carries besides its cells. */
export const FOOTPRINT_EXTRAS: readonly { key: 'footprintValueArea' | 'footprintStats' | 'footprintProfile' | 'footprintSignals' | 'footprintNakedPoc'; label: string; tip: string }[] = [
  { key: 'footprintValueArea', label: 'Value area', tip: 'Outline the rows holding 70% of a bar’s volume' },
  { key: 'footprintStats', label: 'Stats', tip: 'A table under the bars: each one’s volume, delta, delta %, and the most and least its delta reached, read at each minute’s close. Drag its top edge to make it taller or shorter' },
  { key: 'footprintProfile', label: 'Profile', tip: 'Every visible bar summed by price, against the right edge' },
  { key: 'footprintSignals', label: 'Signals', tip: 'Footprint signals: Absorption, Exhaustion, Bar divergence, Trapped traders, and CVD divergence' },
  { key: 'footprintNakedPoc', label: 'Naked POC', tip: 'Extend unvisited bar points of control to the right' },
];

/**
 * How long a TPO profile runs, as MMT's Session Period names them: a UTC day,
 * Monday-to-Sunday week or calendar month, or a session of each day. The
 * chart's own candles are the brackets, so the timeframe sets how fine a
 * profile is, not how long. A session is hours long: hourly bars at most.
 */
export const TPO_SPLITS: readonly { value: string; label: string; session?: true }[] = [
  { value: '1d', label: 'Daily' },
  { value: '1w', label: 'Weekly' },
  { value: '1M', label: 'Monthly' },
  { value: 'asia', label: 'Asia', session: true },
  { value: 'london', label: 'London', session: true },
  { value: 'ny', label: 'New York', session: true },
  { value: 'intraday', label: 'Intraday', session: true },
  { value: 'custom', label: 'Custom', session: true },
];

/** Whether a chart of `timeframe` bars can stack them into `period` profiles. */
export function tpoFits(period: string, timeframe: string): boolean {
  const split = TPO_SPLITS.find((t) => t.value === period);
  return split ? (split.session ? tfMs(timeframe) <= 3_600_000 : tfLonger(period, timeframe)) : false;
}
export const LINK_COLORS = ['green', 'blue', 'red', 'yellow'] as const;
export type BuiltinLinkColor = (typeof LINK_COLORS)[number];
/** Built-in colour ids (`green`, `blue`, `red`, `yellow`) plus any user-created link group ids. */
export type LinkColor = string;

/** Muara's signature matte-electric palette for link groups. */
export const LINK_PALETTE: readonly { hex: string; name: string }[] = [
  { hex: '#00d98b', name: 'Emerald' },
  { hex: '#0077ff', name: 'Blue' },
  { hex: '#00c3ff', name: 'Cyan' },
  { hex: '#fe7235', name: 'Orange' },
  { hex: '#fea735', name: 'Amber' },
  { hex: '#fe5c47', name: 'Coral' },
  { hex: '#b388ff', name: 'Violet' },
  { hex: '#fcf5ef', name: 'Cream' },
];

export const DEFAULT_LINK_COLORS: Record<BuiltinLinkColor, string> = {
  green: '#00d98b',
  blue: '#0077ff',
  red: '#fe5c47',
  yellow: '#fea735',
};

export const DEFAULT_LINK_LABELS: Record<BuiltinLinkColor, string> = {
  green: 'Green',
  blue: 'Blue',
  red: 'Red',
  yellow: 'Yellow',
};

export const LINK_NAME_MAX = 32;
export const MAX_CUSTOM_LINKS = 16;

export const isBuiltinLink = (id: string): id is BuiltinLinkColor => (LINK_COLORS as readonly string[]).includes(id);
export const isHexLinkColor = (v: unknown): v is string => typeof v === 'string' && /^#[0-9a-fA-F]{6}$/.test(v);
export const isValidLinkId = (v: unknown): v is string => typeof v === 'string' && v.length > 0 && v.length <= 32 && /^[a-z0-9_-]+$/i.test(v);

/** Resolved CSS colour for a link group (custom hex override, or the built-in `--link-*` token). */
export function linkColorOf(links: Record<string, LinkState>, id: LinkColor): string {
  const custom = links[id]?.color;
  if (isHexLinkColor(custom)) return custom;
  if (isBuiltinLink(id)) return `var(--link-${id})`;
  return LINK_PALETTE[0]!.hex;
}

/** Display label for a link group (user-edited name, or the built-in default). */
export function linkLabelOf(links: Record<string, LinkState>, id: LinkColor): string {
  const custom = links[id]?.name?.trim();
  if (custom) return custom;
  if (isBuiltinLink(id)) return DEFAULT_LINK_LABELS[id];
  return id;
}
export const PANEL_TYPES: readonly PanelType[] = ['chart', 'watchlist', 'tpo', 'values', 'footprint', 'dom', 'tape', 'gex', 'trade', 'positions', 'liquidations', 'flow', 'signals', 'alerts', 'econ'];
export const PANEL_TITLE: Record<PanelType, string> = { chart: 'Chart', watchlist: 'Watchlist', tpo: 'TPO', values: 'Values', liquidations: 'Liquidations', flow: 'Flow', signals: 'Signal', alerts: 'Alerts', dom: 'DOM', tape: 'Tape', gex: 'GEX Levels', econ: 'US Economic Calendar', trade: 'Trade · Testnet', positions: 'Positions · Testnet', footprint: 'Footprint signals' };

interface PanelBase {
  id: string;
  /** Linked panels read and write their group's market and timeframe. */
  link: LinkColor | null;
  market: string;
  timeframe: string;
}

export const CHART_BAR_STYLES = [
  'candles',
  'ohlc',
  'hollow',
  'volumeCandle',
  'line',
  'lineMarkers',
  'stepLine',
  'area',
  'hlcArea',
  'baseline',
  'columns',
  'highLow',
  'sessionVolume',
  'heikinAshi',
  'renko',
  'lineBreak',
  'kagi',
  'pointFigure',
  'rangeBars',
] as const;
export type ChartBarStyle = (typeof CHART_BAR_STYLES)[number];

export interface ChartPanelState extends PanelBase {
  type: 'chart';
  /** `rsi:14,ema:50` — the spelling the engine parses. */
  studies: string;
  /** Hidden layer ids: ribbon, ema200, volume, or a study id. */
  hidden: string;
  /** Built-in layers taken off this chart: in `hidden` too, without a legend row until the picker adds them back. */
  removed: string;
  /** How its studies and layers draw, where changed; see lib/study-style. */
  studyStyles: StudyStyles;
  log: boolean;
  /** `price:3,pct:1`. */
  paneWeights: string;
  /** TPO period — see TPO_SPLITS — drawn in place of candles; empty, candles. */
  tpo: string;
  /** Volume by price in place of the candles, where the server records it. */
  footprint: boolean;
  /** How a footprint level reads: `split`, `delta` or `total`. */
  footprintMode: string;
  /** What a footprint counts in: `coins` or `usd`. */
  footprintUnit: string;
  /** Ticks a footprint row covers; 0 fits the rows to the bar. */
  footprintTicks: number;
  /** The rows holding most of a bar's volume, outlined. */
  footprintValueArea: boolean;
  /** The bar's volume and delta, written under it. */
  footprintStats: boolean;
  /** How tall a row of that table stands, once its top edge has been dragged. */
  footprintStatsRow?: number;
  /** Every visible bar summed by price, against the right edge. */
  footprintProfile: boolean;
  /** CoinGlass Legend footprint signals (Absorption, Exhaustion, Bar-Div, Trapped, Divergence). */
  footprintSignals?: boolean;
  /** Unvisited bar POCs extended horizontally. */
  footprintNakedPoc?: boolean;
  /** Extended Legend footprint settings string (`unit;shading;rowMerge;...`). */
  footprintConfig?: string;
  /** The footprint signals drawn, one bit each: absorption 1, trapped 2, divergence 4, bar divergence 8, exhaustion 16. */
  footprintSignalKinds?: number;
  /** The Alt+D detail card, on unless switched off. */
  footprintCard?: boolean;
  /** The intervals the footprint is not drawn on, as a mask of the settings' thirteen. */
  footprintHideOn?: number;
  /** HEAT_SCALE once the heatmaps are as the Operator set them: floors a share of the
   *  strongest cell (2), back at 0 after a default of 4 crept in (3), the liquidity
   *  heatmap opaque as the reference draws it (4), full colour at 20 % with the
   *  screen range off as its definition starts (5). */
  heatScale?: number;
  /** TPO options changed from MMT's defaults; see lib/tpo-settings. */
  tpoSettings: Record<string, string>;
  /** Profiles expanded, merged and split by hand, `e=t,t;m=t;s=t`; see lib/tpo-edits. */
  tpoEdits: string;
  /** The layers under the symbol are folded away. */
  legendShut: boolean;
  /** Stoch RSI in a pane of its own rather than in RSI's. */
  pctApart?: boolean;
  /** A line through the closes in place of the candles (legacy flag; superseded by `chartType`). */
  line?: boolean;
  /** Bar-level chart style (candles, ohlc, hollow, area, renko, kagi, etc.). */
  chartType?: ChartBarStyle;
  /** The strategy tester under the chart, where it has been opened: kept as stored, and read
   *  with every value checked by lib/backtest-state readBacktest before anything uses it. */
  backtest?: unknown;
}

export interface WatchlistPanelState extends PanelBase {
  type: 'watchlist';
  /** Markets and section headers (`#Name`) in order; see lib/watchlist. */
  markets: string[];
  /** Sections folded shut, by name. */
  collapsed: string[];
  /** Colour flags by market. */
  flags: Record<string, string>;
  /** Whether the symbol details drawer at the foot of the watchlist is expanded (default true). */
  detailOpen?: boolean;
}

export interface ValuesPanelState extends PanelBase {
  type: 'values';
  basis: 'volume' | 'tpo';
}

export interface LiquidationsPanelState extends PanelBase {
  type: 'liquidations';
  /** Hits smaller than this are left out of the tape. */
  minUsd: number;
}

/** What the DOM and tape count trades in. */
export type SizeUnit = 'usd' | 'coins';

/** The order book by price, with what traded at each level; see panels/DomPanel. */
export interface DomPanelState extends PanelBase {
  type: 'dom';
  /** Ticks a row spans; 0 picks a size from the price. */
  ticks: number;
  /** Orders smaller than this, in dollars, are left out of what traded. */
  minUsd: number;
  unit: SizeUnit;
  /** Columns left out: `profile`, `pulls`. */
  hidden: string;
  /** Minutes after which Bought and Sold start again, on the clock; 0, never. */
  resetTrades: number;
  /** Minutes after which the volume profile starts again, on the clock — 1440, each UTC day; 0, never. */
  resetProfile: number;
}

/** Every trade as it prints; see panels/TapePanel. */
export interface TapePanelState extends PanelBase {
  type: 'tape';
  /** Orders smaller than this, in dollars, are left out. */
  minUsd: number;
  unit: SizeUnit;
}

export interface FlowPanelState extends PanelBase {
  type: 'flow';
  /** The coin shown, of those the server follows. */
  coin: string;
  /** The coins' order along the toolbar, as dragged; the rest follow in the server's. */
  order: string[];
}

/** Patterns the server's screener found; see panels/SignalsPanel. */
export interface SignalsPanelState extends PanelBase {
  type: 'signals';
  /** Which way: both, or bearish or bullish only. */
  side: 'all' | 'bear' | 'bull';
  /** The patterns now, or the record of how they went. */
  view: 'list' | 'record';
}

/** The footprint's signals, imbalance zones and a bar's facts, for the charts that show one; see panels/FootprintPanel. */
export interface FootprintPanelState extends PanelBase {
  type: 'footprint';
  tab: 'bar' | 'signals' | 'imbalances';
}

export type AlertSort = 'newest' | 'symbol' | 'state';

export interface AlertsPanelState extends PanelBase {
  type: 'alerts';
  tab: 'alerts' | 'log';
  sort: AlertSort;
}

export interface EconPanelState extends PanelBase {
  type: 'econ';
  /** Every release followed, or only CPI, PPI and the FOMC. */
  scope: 'all' | 'core';
}

/** The order ticket for its market, on Hyperliquid; see panels/TradePanel. */
/** The order ticket; its kind and account are kept in the browser (trade/), not here. */
export interface TradePanelState extends PanelBase {
  type: 'trade';
}


/** The account's positions, orders, fills and what was done; see panels/PositionsPanel. */
/** Positions, orders and the rest; its tab is kept in the browser (panels/PositionsPanel), not here. */
export interface PositionsPanelState extends PanelBase {
  type: 'positions';
}

export interface GexPanelState extends PanelBase {
  type: 'gex';
  asset?: string;
  sources: string | { derive: boolean; deribit: boolean; combined: boolean };
  show?: { call: boolean; flip: boolean; put: boolean };
  callCount: number;
  putCount: number;
  labelStyle?: 'full' | 'short';
  lineWidth?: number;
  colors?: { call: string; flip: string; put: string };
  maxDistPct?: number;
}

export type Panel = ChartPanelState | WatchlistPanelState | ValuesPanelState | LiquidationsPanelState | FlowPanelState | SignalsPanelState | AlertsPanelState | DomPanelState | TapePanelState | GexPanelState | EconPanelState | TradePanelState | PositionsPanelState | FootprintPanelState;

export interface SplitNode {
  kind: 'split';
  id: string;
  dir: 'row' | 'column';
  /** Fractions of the split, summing to one. */
  sizes: number[];
  children: LayoutNode[];
}

export interface TabsNode {
  kind: 'tabs';
  id: string;
  panels: string[];
  active: string;
}

export type LayoutNode = SplitNode | TabsNode;

export interface LinkState {
  market: string;
  timeframe: string;
  /** Optional custom name shown in the link picker. */
  name?: string;
  /** Optional `#rrggbb` colour override (always set on user-created groups). */
  color?: string;
}

/** What every chart keeps in step, whatever its link — TradingView's sync in layout. */
export interface SyncState {
  /** One ticker on every chart: change one and they all change. */
  symbol: boolean;
  /** One timeframe on every chart. */
  interval: boolean;
  /** The crosshair on one chart drawn on all of them, at its time. */
  crosshair: boolean;
  /** Every chart scrolled to the time the one moved ends at, each at its own zoom. */
  time: boolean;
}

export interface WorkspaceDoc {
  v: 1;
  name: string;
  /** When this copy last changed, so a browser and the server can tell which is newer. */
  savedAt: number;
  root: LayoutNode;
  panels: Record<string, Panel>;
  links: Record<LinkColor, LinkState>;
  /** Chart theme keys, and `ui.*` for the page's own colours. */
  theme: Record<string, string>;
  /** The timeframes a chart's bar shows as buttons, shortest first; the rest are in its menu. */
  timeframes: string[];
  sync: SyncState;
  /** Each chart's timeframe is its own, link or no link; stored documents from before read their group's once. */
  ownTimeframes: true;
  /** By indicator kind, the inputs and styles one starts with when added; read through lib/study-defaults. */
  studyDefaults: Record<string, unknown>;
}

export type DropZone = 'center' | 'left' | 'right' | 'top' | 'bottom';

export const DEFAULT_STUDIES = 'vpvr:200:70:14:0';
export const DEFAULT_TIMEFRAME = '1h';
/** The coins, then the market around them: the index perpetuals, the VIX, and the crypto market's own measures. */
export const DEFAULT_WATCHLIST = [
  'binance-perp:BTCUSDT',
  'binance-perp:ETHUSDT',
  'binance-perp:SOLUSDT',
  'binance-spot:BTCUSDT',
  'bybit-perp:BTCUSDT',
  '#Macro',
  'hyperliquid-perp:SP500USD',
  'hyperliquid-perp:XYZ100USD',
  'index:VIX',
  'index:TOTAL',
  'index:TOTAL2',
  'index:TOTAL3',
  'index:TOTALES',
  'index:OTHERS',
  'index:BTC_D',
  'index:ETH_D',
  'index:USDT_D',
  'index:OTHERS_D',
];

export const uid = (prefix: string): string => `${prefix}-${Math.random().toString(36).slice(2, 9)}`;

export function newPanel(type: PanelType, from?: Partial<Pick<PanelBase, 'link' | 'market' | 'timeframe'>>): Panel {
  const base = { id: uid(type), link: from?.link ?? null, market: from?.market ?? DEFAULT_MARKET, timeframe: from?.timeframe ?? DEFAULT_TIMEFRAME };
  switch (type) {
    case 'chart':
      return { ...base, type, studies: DEFAULT_STUDIES, hidden: 'ribbon,volume,liquidations', removed: 'ribbon,volume,liquidations', studyStyles: {}, log: false, paneWeights: '', tpo: '', footprint: false, footprintMode: 'ba', footprintUnit: 'coins', footprintTicks: 0, footprintValueArea: false, footprintStats: true, footprintProfile: false, footprintSignals: true, tpoSettings: {}, tpoEdits: '', legendShut: false, heatScale: HEAT_SCALE };
    case 'watchlist':
      return { ...base, type, markets: [...DEFAULT_WATCHLIST], collapsed: [], flags: {} };
    case 'tpo':
      // Profiles read cleanest bare, as MMT draws them: no studies under them,
      // and daily profiles of 30-minute brackets, the usual daily TPO.
      return { ...base, timeframe: from?.timeframe ?? '30m', id: uid('chart'), type: 'chart', studies: '', hidden: '', removed: '', studyStyles: {}, log: false, paneWeights: '', tpo: '1d', footprint: false, footprintMode: 'delta', footprintUnit: 'coins', footprintTicks: 0, footprintValueArea: false, footprintStats: true, footprintProfile: false, footprintSignals: true, tpoSettings: {}, tpoEdits: '', legendShut: false, heatScale: HEAT_SCALE };
    case 'values':
      return { ...base, type, basis: 'volume' };
    case 'liquidations':
      return { ...base, type, minUsd: 0 };
    case 'flow':
      return { ...base, type, coin: 'BTC', order: [] };
    case 'signals':
      return { ...base, type, side: 'all', view: 'list' };
    case 'footprint':
      return { ...base, type, tab: 'signals' };
    case 'alerts':
      return { ...base, type, tab: 'alerts', sort: 'newest' };
    case 'dom':
      return { ...base, type, ticks: 0, minUsd: 0, unit: 'usd', hidden: '', resetTrades: 0, resetProfile: 0 };
    case 'tape':
      return { ...base, type, minUsd: 0, unit: 'usd' };
    case 'gex':
      return {
        ...base,
        type,
        asset: 'auto',
        sources: { derive: true, deribit: true, combined: false },
        show: { call: true, flip: true, put: true },
        callCount: 2,
        putCount: 3,
        labelStyle: 'full',
        lineWidth: 1,
        colors: { call: '#f97316', flip: '#14b8a6', put: '#2dd4bf' },
        maxDistPct: 0,
      };
    case 'econ':
      return { ...base, type, scope: 'all' };
    case 'trade':
      return { ...base, type };
    case 'positions':
      return { ...base, type };
  }
}

/**
 * A chart among several: candles and volume alone, its legend folded. A screen
 * of many charts has no room for a column of indicators down each, nor a
 * pane of RSI under it; any of them is a click away in the legend.
 */
export function bareChart(from?: Partial<Pick<PanelBase, 'link' | 'market' | 'timeframe'>>): ChartPanelState {
  return { ...(newPanel('chart', from) as ChartPanelState), studies: '', hidden: 'ribbon,ema200,volume,liquidations', removed: 'ribbon,volume,liquidations', legendShut: true };
}

/** A group of tabs, the first of them showing. */
export const tabsFor = (first: Panel, ...rest: Panel[]): TabsNode => ({ kind: 'tabs', id: uid('tabs'), panels: [first, ...rest].map((p) => p.id), active: first.id });

/** What a first visit opens: a clean chart beside Watchlist, DOM and Liquidations, all on the green link. */
export function defaultWorkspace(): WorkspaceDoc {
  const group = { link: 'green' as const, market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME };
  const chart = newPanel('chart', group);
  const watchlist = newPanel('watchlist', group);
  const dom = newPanel('dom', group);
  const liquidations = newPanel('liquidations', group);
  const links = {} as Record<LinkColor, LinkState>;
  for (const c of LINK_COLORS) links[c] = { market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME };
  return {
    v: 1,
    name: 'Default',
    savedAt: 0,
    root: {
      kind: 'split',
      id: uid('split'),
      dir: 'row',
      sizes: [0.78, 0.22],
      children: [tabsFor(chart), tabsFor(watchlist, dom, liquidations)],
    },
    panels: Object.fromEntries([chart, watchlist, dom, liquidations].map((p) => [p.id, p])),
    links,
    theme: {},
    timeframes: [...FAVORITE_TIMEFRAMES],
    sync: { symbol: false, interval: false, crosshair: false, time: false },
    ownTimeframes: true,
    studyDefaults: {},
  };
}

/**
 * A link group shares a market. A chart keeps its own timeframe, the Interval
 * switch alone putting every chart on one; a panel that reads a chart follows
 * the timeframe last set in its group.
 */
export const panelTimeframe = (links: Record<LinkColor, LinkState>, p: Panel): string => (p.link && p.type !== 'chart' && links[p.link] ? links[p.link]!.timeframe : p.timeframe);

// ---------------------------------------------------------------- reading stored documents

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const str = (v: unknown, fallback: string): string => (typeof v === 'string' ? v : fallback);

function readLinkEntry(raw: unknown, fallbackColor?: string): LinkState {
  const out: LinkState = {
    market: isObj(raw) && isChartMarket(raw.market) ? raw.market : DEFAULT_MARKET,
    timeframe: isObj(raw) && isTimeframe(raw.timeframe) ? raw.timeframe : DEFAULT_TIMEFRAME,
  };
  if (isObj(raw) && typeof raw.name === 'string') {
    const trimmed = raw.name.trim().slice(0, LINK_NAME_MAX);
    if (trimmed) out.name = trimmed;
  }
  if (isObj(raw) && isHexLinkColor(raw.color)) out.color = raw.color.toLowerCase();
  else if (fallbackColor) out.color = fallbackColor;
  return out;
}

function readPanel(id: string, raw: unknown, validLinks: Record<LinkColor, LinkState>): Panel | null {
  if (!isObj(raw) || !PANEL_TYPES.includes(raw.type as PanelType)) return null;
  const p = newPanel(raw.type as PanelType, {
    link: typeof raw.link === 'string' && Object.prototype.hasOwnProperty.call(validLinks, raw.link) ? raw.link : null,
    market: isChartMarket(raw.market) ? raw.market : DEFAULT_MARKET,
    timeframe: isTimeframe(raw.timeframe) ? raw.timeframe : DEFAULT_TIMEFRAME,
  });
  p.id = id;
  if (p.type === 'econ') p.scope = raw.scope === 'core' ? 'core' : 'all';
  if (p.type === 'chart') {
    p.studies = migrateIds(str(raw.studies, p.studies));
    const scale = typeof raw.heatScale === 'number' ? raw.heatScale : 0;
    if (scale < 3) p.studies = resetHeatFloors(p.studies);
    if (scale < 4) p.studies = liftBookOpacity(p.studies);
    if (scale < 5) p.studies = bookHeatAsReference(p.studies);
    p.heatScale = HEAT_SCALE;
    if (typeof raw.footprintSignalKinds === 'number' && Number.isFinite(raw.footprintSignalKinds)) p.footprintSignalKinds = raw.footprintSignalKinds & 31;
    if (typeof raw.footprintCard === 'boolean') p.footprintCard = raw.footprintCard;
    if (typeof raw.footprintHideOn === 'number' && Number.isFinite(raw.footprintHideOn)) p.footprintHideOn = raw.footprintHideOn & 8191;
    p.hidden = migrateIds(str(raw.hidden, ''));
    p.removed = migrateIds(str(raw.removed, ''));
    p.studyStyles = migrateStyleKeys(readStyles(raw.studyStyles));
    p.log = raw.log === true;
    p.legendShut = raw.legendShut === true;
    p.pctApart = raw.pctApart === true;
    p.line = raw.line === true;
    if (typeof raw.chartType === 'string' && (CHART_BAR_STYLES as readonly string[]).includes(raw.chartType)) {
      p.chartType = raw.chartType as ChartBarStyle;
    } else if (p.line) {
      p.chartType = 'line';
    }
    p.paneWeights = migrateIds(str(raw.paneWeights, ''));
    // A TPO panel from before TPO was a chart style keeps its weekly split, as
    // does a chart saved while TPO was an on/off switch.
    if (raw.type === 'chart') p.tpo = TPO_SPLITS.some((t) => t.value === raw.tpo) ? (raw.tpo as string) : raw.tpo === true ? '1w' : '';
    if (raw.type === 'chart') {
      p.footprint = raw.footprint === true;
      if (FOOTPRINT_MODES.some((m) => m.value === raw.footprintMode)) p.footprintMode = raw.footprintMode as string;
      if (raw.footprintUnit === 'usd' || raw.footprintUnit === 'trades') p.footprintUnit = raw.footprintUnit;
      if (typeof raw.footprintConfig === 'string' && raw.footprintConfig.length <= 400) p.footprintConfig = raw.footprintConfig;
      const ticks = Number(raw.footprintTicks);
      if (Number.isFinite(ticks) && ticks >= 0 && ticks <= 1_000) p.footprintTicks = Math.round(ticks);
      for (const extra of FOOTPRINT_EXTRAS) {
        const on = raw[extra.key];
        if (typeof on === 'boolean') p[extra.key] = on;
      }
      const row = Number(raw.footprintStatsRow);
      if (Number.isFinite(row) && row >= 12 && row <= 40) p.footprintStatsRow = row;
      if (isObj(raw.backtest) && JSON.stringify(raw.backtest).length <= 64_000) p.backtest = raw.backtest;
    }
    else p.tpo = '1w';
    if (isObj(raw.tpoSettings)) {
      for (const [k, v] of Object.entries(raw.tpoSettings).slice(0, 80)) {
        // The custom sessions are a list; every other value is short.
        if (k.length <= 40 && typeof v === 'string' && v.length <= (k === 'sessions' ? 200 : 40)) p.tpoSettings[k] = v;
      }
    }
    if (typeof raw.tpoEdits === 'string' && raw.tpoEdits.length <= 4_000 && /^[0-9es=m;,-]*$/.test(raw.tpoEdits)) p.tpoEdits = raw.tpoEdits;
  } else if (p.type === 'watchlist') {
    if (Array.isArray(raw.markets)) p.markets = [...new Set(raw.markets.filter((m: unknown) => isMarket(m) || isSectionItem(m)))].slice(0, 200);
    const names = new Set(p.markets.filter(isSection).map(sectionName));
    if (Array.isArray(raw.collapsed)) p.collapsed = raw.collapsed.filter((n: unknown): n is string => typeof n === 'string' && names.has(n));
    if (isObj(raw.flags)) {
      for (const [m, c] of Object.entries(raw.flags)) if (p.markets.includes(m) && typeof c === 'string' && FLAGS.includes(c)) p.flags[m] = c;
    }
    if (typeof raw.detailOpen === 'boolean') p.detailOpen = raw.detailOpen;
  } else if (p.type === 'alerts') {
    if (raw.tab === 'log') p.tab = 'log';
    if (raw.sort === 'symbol' || raw.sort === 'state') p.sort = raw.sort;
  } else if (p.type === 'liquidations' || p.type === 'dom' || p.type === 'tape') {
    const n = Number(raw.minUsd);
    if (Number.isFinite(n) && n >= 0) p.minUsd = n;
    if (p.type !== 'liquidations' && raw.unit === 'coins') p.unit = 'coins';
    if (p.type === 'dom') {
      const ticks = Number(raw.ticks);
      if (Number.isInteger(ticks) && ticks >= 0 && ticks <= 100_000) p.ticks = ticks;
      p.hidden = str(raw.hidden, '').slice(0, 40);
      for (const key of ['resetTrades', 'resetProfile'] as const) {
        const m = Number(raw[key]);
        if (Number.isInteger(m) && m > 0 && m <= 1440) p[key] = m;
      }
    }
  } else if (p.type === 'flow') {
    if (typeof raw.coin === 'string' && /^[A-Z0-9]{1,20}$/.test(raw.coin)) p.coin = raw.coin;
    if (Array.isArray(raw.order)) p.order = [...new Set(raw.order.filter((c: unknown): c is string => typeof c === 'string' && /^[A-Z0-9]{1,20}$/.test(c)))].slice(0, 20);
  } else if (p.type === 'footprint') {
    if (raw.tab === 'bar' || raw.tab === 'imbalances') p.tab = raw.tab;
  } else if (p.type === 'signals') {
    if (raw.side === 'bear' || raw.side === 'bull') p.side = raw.side;
    if (raw.view === 'record') p.view = 'record';
  } else if (p.type === 'values' && raw.basis === 'tpo') {
    p.basis = 'tpo';
  }
  return p;
}

function readNode(raw: unknown, panels: Record<string, Panel>, placed: Set<string>): LayoutNode | null {
  if (!isObj(raw) || typeof raw.id !== 'string') return null;
  if (raw.kind === 'tabs') {
    const ids = Array.isArray(raw.panels) ? raw.panels.filter((p): p is string => typeof p === 'string' && p in panels && !placed.has(p)) : [];
    for (const id of ids) placed.add(id);
    if (ids.length === 0) return null;
    return { kind: 'tabs', id: raw.id, panels: ids, active: typeof raw.active === 'string' && ids.includes(raw.active) ? raw.active : ids[0]! };
  }
  if (raw.kind !== 'split' || !Array.isArray(raw.children)) return null;
  const rawSizes = Array.isArray(raw.sizes) ? raw.sizes : [];
  const children: LayoutNode[] = [];
  const sizes: number[] = [];
  raw.children.forEach((child, i) => {
    const node = readNode(child, panels, placed);
    if (!node) return;
    const size = Number(rawSizes[i]);
    children.push(node);
    sizes.push(Number.isFinite(size) && size > 0 ? size : 1);
  });
  return normalize({ kind: 'split', id: raw.id, dir: raw.dir === 'column' ? 'column' : 'row', sizes, children });
}

/** A stored document made safe to render, or null when it cannot be. */
export function validate(raw: unknown): WorkspaceDoc | null {
  if (!isObj(raw) || raw.v !== 1 || !isObj(raw.panels)) return null;
  const links: Record<LinkColor, LinkState> = {};
  for (const c of LINK_COLORS) {
    links[c] = readLinkEntry(isObj(raw.links) ? raw.links[c] : null);
  }
  if (isObj(raw.links)) {
    let customCount = 0;
    for (const [k, v] of Object.entries(raw.links)) {
      if (isBuiltinLink(k) || !isValidLinkId(k)) continue;
      if (customCount >= MAX_CUSTOM_LINKS) break;
      const fallbackHex = LINK_PALETTE[(LINK_COLORS.length + customCount) % LINK_PALETTE.length]!.hex;
      links[k] = readLinkEntry(v, fallbackHex);
      customCount++;
    }
  }
  const panels: Record<string, Panel> = {};
  for (const [id, p] of Object.entries(raw.panels)) {
    const panel = readPanel(id, p, links);
    if (panel) panels[id] = panel;
  }
  const placed = new Set<string>();
  const root = readNode(raw.root, panels, placed);
  if (!root) return null;
  for (const id of Object.keys(panels)) if (!placed.has(id)) delete panels[id];
  // A linked chart showed its group's timeframe then: it stays on it, as its own from here on.
  if (raw.ownTimeframes !== true) for (const p of Object.values(panels)) if (p.type === 'chart' && p.link && links[p.link]) p.timeframe = links[p.link]!.timeframe;
  const theme: Record<string, string> = {};
  if (isObj(raw.theme)) for (const [k, v] of Object.entries(raw.theme)) if (typeof v === 'string' && v.length <= 40) theme[k] = v;
  const savedAt = Number(raw.savedAt);
  // Kept in the list's own order; a layout from before favourites has the usual ones.
  const timeframes = Array.isArray(raw.timeframes) ? TIMEFRAMES.map((t) => t.value).filter((tf) => (raw.timeframes as unknown[]).includes(tf)) : [...FAVORITE_TIMEFRAMES];
  const on = (key: keyof SyncState): boolean => isObj(raw.sync) && raw.sync[key] === true;
  const sync = { symbol: on('symbol'), interval: on('interval'), crosshair: on('crosshair'), time: on('time') };
  return { v: 1, name: str(raw.name, '').slice(0, 120) || 'Default', savedAt: Number.isFinite(savedAt) ? savedAt : 0, root, panels, links, theme, timeframes, sync, ownTimeframes: true, studyDefaults: isObj(raw.studyDefaults) ? raw.studyDefaults : {} };
}

// ---------------------------------------------------------------- the tree

/** Drop empty tab groups, collapse one-child splits, flatten same-direction ones. */
export function normalize(node: LayoutNode): LayoutNode | null {
  if (node.kind === 'tabs') {
    if (node.panels.length === 0) return null;
    if (!node.panels.includes(node.active)) node.active = node.panels[0]!;
    return node;
  }
  const children: LayoutNode[] = [];
  const sizes: number[] = [];
  node.children.forEach((child, i) => {
    const n = normalize(child);
    if (!n) return;
    const size = node.sizes[i] ?? 1;
    if (n.kind === 'split' && n.dir === node.dir) {
      const total = n.sizes.reduce((a, b) => a + b, 0) || 1;
      n.children.forEach((c, j) => {
        children.push(c);
        sizes.push((size * (n.sizes[j] ?? 1)) / total);
      });
    } else {
      children.push(n);
      sizes.push(size);
    }
  });
  if (children.length === 0) return null;
  if (children.length === 1) return children[0]!;
  const total = sizes.reduce((a, b) => a + b, 0) || 1;
  node.children = children;
  node.sizes = sizes.map((s) => s / total);
  return node;
}

export function findNode(node: LayoutNode, id: string): LayoutNode | null {
  if (node.id === id) return node;
  if (node.kind === 'split') {
    for (const child of node.children) {
      const hit = findNode(child, id);
      if (hit) return hit;
    }
  }
  return null;
}

function findParent(node: LayoutNode, id: string): SplitNode | null {
  if (node.kind !== 'split') return null;
  for (const child of node.children) {
    if (child.id === id) return node;
    const hit = findParent(child, id);
    if (hit) return hit;
  }
  return null;
}

export function tabsOf(node: LayoutNode, panelId: string): TabsNode | null {
  if (node.kind === 'tabs') return node.panels.includes(panelId) ? node : null;
  for (const child of node.children) {
    const hit = tabsOf(child, panelId);
    if (hit) return hit;
  }
  return null;
}

export function firstTabs(node: LayoutNode): TabsNode {
  return node.kind === 'tabs' ? node : firstTabs(node.children[0]!);
}

function insert(doc: WorkspaceDoc, panelId: string, targetId: string | null, zone: DropZone, at?: number): void {
  const found = targetId ? findNode(doc.root, targetId) : null;
  const target = found?.kind === 'tabs' ? found : firstTabs(doc.root);
  if (zone === 'center') {
    target.panels.splice(at === undefined ? target.panels.length : Math.max(0, Math.min(at, target.panels.length)), 0, panelId);
    target.active = panelId;
    return;
  }
  const fresh: TabsNode = { kind: 'tabs', id: uid('tabs'), panels: [panelId], active: panelId };
  const dir = zone === 'left' || zone === 'right' ? 'row' : 'column';
  const before = zone === 'left' || zone === 'top';
  const parent = findParent(doc.root, target.id);
  if (parent && parent.dir === dir) {
    const i = parent.children.indexOf(target);
    const half = (parent.sizes[i] ?? 1) / 2;
    parent.sizes[i] = half;
    parent.children.splice(before ? i : i + 1, 0, fresh);
    parent.sizes.splice(before ? i : i + 1, 0, half);
    return;
  }
  const split: SplitNode = { kind: 'split', id: uid('split'), dir, sizes: [0.5, 0.5], children: before ? [fresh, target] : [target, fresh] };
  if (parent) parent.children[parent.children.indexOf(target)] = split;
  else doc.root = split;
}

export function addPanel(doc: WorkspaceDoc, panel: Panel, targetId: string | null, zone: DropZone): void {
  doc.panels[panel.id] = panel;
  insert(doc, panel.id, targetId, zone);
}

export function removePanel(doc: WorkspaceDoc, panelId: string): void {
  const tabs = tabsOf(doc.root, panelId);
  if (!tabs) return;
  tabs.panels = tabs.panels.filter((p) => p !== panelId);
  delete doc.panels[panelId];
  const root = normalize(doc.root);
  if (root) {
    doc.root = root;
    return;
  }
  // The last panel went: an empty workspace has nothing to click, so start a chart.
  const chart = newPanel('chart');
  doc.panels[chart.id] = chart;
  doc.root = tabsFor(chart);
}

/** `at`: onto a tab strip, the place among its tabs — which reorders a group's own. */
export function movePanel(doc: WorkspaceDoc, panelId: string, targetId: string, zone: DropZone, at?: number): void {
  const source = tabsOf(doc.root, panelId);
  const target = findNode(doc.root, targetId);
  if (!source || target?.kind !== 'tabs') return;
  if (source === target && zone === 'center' && at !== undefined) {
    const from = source.panels.indexOf(panelId);
    source.panels.splice(from, 1);
    source.panels.splice(Math.min(at > from ? at - 1 : at, source.panels.length), 0, panelId);
    source.active = panelId;
    return;
  }
  if (source === target && (zone === 'center' || source.panels.length === 1)) {
    source.active = panelId;
    return;
  }
  source.panels = source.panels.filter((p) => p !== panelId);
  const root = normalize(doc.root);
  if (!root) return;
  doc.root = root;
  insert(doc, panelId, targetId, zone, at);
}

/** Exchange a panel with the target group's active panel; sizes stay untouched. */
export function swapPanels(doc: WorkspaceDoc, panelId: string, targetTabsId: string): void {
  const source = tabsOf(doc.root, panelId);
  const target = findNode(doc.root, targetTabsId);
  if (!source || target?.kind !== 'tabs' || source === target) return;
  const otherId = target.active;
  const from = source.panels.indexOf(panelId);
  const to = target.panels.indexOf(otherId);
  if (from === -1 || to === -1) return;
  source.panels[from] = otherId;
  target.panels[to] = panelId;
  source.active = otherId;
  target.active = panelId;
}

export function activate(doc: WorkspaceDoc, tabsId: string, panelId: string): void {
  const node = findNode(doc.root, tabsId);
  if (node?.kind === 'tabs' && node.panels.includes(panelId)) node.active = panelId;
}

export function setSizes(doc: WorkspaceDoc, splitId: string, sizes: number[]): void {
  const node = findNode(doc.root, splitId);
  if (node?.kind !== 'split' || sizes.length !== node.children.length) return;
  const total = sizes.reduce((a, b) => a + b, 0) || 1;
  node.sizes = sizes.map((s) => s / total);
}
