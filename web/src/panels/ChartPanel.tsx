/**
 * One chart. The canvases belong to the engine worker; this component owns
 * the DOM around them — toolbar, drawing rail, legend, menus — and forwards
 * pointer input.
 */
import { batch, createEffect, createMemo, createSignal, For, type JSX, on, onCleanup, onMount, Show, untrack } from 'solid-js';
import { lazy } from '../lib/lazy';
import { barJump, pricePick, armedTool, chartControllers, clearWallFeed, controllersChanged, covered, drawingsChanged, layersOpen, liveShapes, setLiveShapes, magnet, mobile, setArmedTool, setControllersChanged, setDrawingsChanged, setLayersOpen, setMobileMenu, setMobileView, setOverlay, setShownPattern, setShownTrades, setStudyEditing, setWallFeed, sharedRail, shownPattern, type ShownPattern, shownTrades, type ShownTrades, smoothZoom, studyEditing, wallPickReq } from '../app/ui';
import { drawFavs, DrawingRail, FavBar, favOwner, favsOnChart, setFavOwner, toneOfDrawKind, toolName, TOOLS } from './DrawingRail';
import { call, debugClient, heardAt, holdChart, lastPrice, releaseChart, send } from '../engine/client';
import { isIdxMarket, unsupportedIdxStudies } from '../engine/idx-guard';
import type { BacktestResult, BookWallsSnapshot, ChartEvent, ChartStatus, DrawingPoint, FootprintDetail, HeatmapMatrix, Legend, LiveStatus, PointerKind, ReplayState, StrategyRun, StudyMeta, TpoHover } from '../engine/protocol';
import { browserFootprintWanted, FlowHistoryFeed, MAX_HISTORY_BARS, MAX_HISTORY_LEVELS, orderflowInstrument, profileNeedBeforeMs } from '../lib/flow-history-feed';
import type { BacktestState } from '../lib/backtest-state';
import { api, catalog, errorText, type AlertStyle, type ChartKind, type Drawing, type Product } from '../lib/api';
import { workspaceScope } from '../lib/workspace-scope';
import type { DrawingPatch } from '../components/DrawingSettings';
import { defaultStyle, engineKind, rememberLook, visibleOn, type Style } from '../lib/drawing-style';
import { before, DrawingHistory, type DrawingChange, type DrawingRef, type Step } from '../lib/drawing-history';
import { CAPTURE_WIDE, captureChart, captureRawChart, compositeChartBlob, loadSharePrefs, type CaptureTitle, type RawChartShot, type SharePrefs } from '../lib/capture';
import { demoRate, forceFlatRenderer } from '../lib/demo';
import { flowMarks, watchFlowMarks } from '../lib/flow-marks';
import { watchBigTrades, type BigTradesWatch } from '../lib/big-trades-feed';
import { fetchFootprint, flatten, foldMinutes, fromHours, recordedMarkets, withFootprintUnit, type Levels } from '../lib/footprint';
import { formulaOf, formulaRuns } from '../lib/formulas';
import { replayFootprint, REPLAY_SPEEDS, REPLAY_STEPS } from '../lib/replay';
import { recordable, recorderSettings } from '../lib/fp-settings';
/** The recorder, the trade streams and the minute book: a chunk of its own, loaded when a chart needs one (lib/fp-kit). */
type FpKit = typeof import('../lib/fp-kit');
import { intervalBit, offOn } from '../lib/study-visibility';
import { useDismiss } from '../lib/dismiss';
import { confirmDialog } from '../lib/dialog';
import { decimalsOf, formatPct, formatPrice, formatTurnover, MAX_PRICE_DECIMALS } from '../lib/format';
import { formatCountdown, useDerivativesMetrics } from '../lib/derivatives-feed';
import type { LastPrice } from '../lib/last-price';
import { Icon, IconTile, type IconName } from '../lib/icons';
import { readPref, writePref } from '../lib/prefs';
import { candleStyles } from '../lib/theme';
import { ExchangeLogo, exchangeOfVenue } from '../lib/exchanges';
import { WatchlistToggle } from '../components/WatchlistToggle';
import { FootprintQuick } from '../components/FootprintQuick';
import { HeatmapQuick } from '../components/HeatmapQuick';
import { liquidationVenues } from '../lib/liquidation-venues';
import { formatAlertTime, formatClock, formatDateTime, formatFileTime, timeZone, zoneLabel } from '../lib/timezone';
import { dropOwner, numberOf, plotStyle, serializeStyles, splitList, withoutLayer, withoutStudy } from '../lib/study-style';
import { serializeTpo, tpoValue, withTpoValue } from '../lib/tpo-settings';
import { isRatio, parseMarket, symbolOf, venueLabel } from '../lib/markets';
import { alertState, createAlert, deleteAlert, digitsFor, editAlert, styleAlert, titleOf } from '../lib/alerts';
import { toast } from '../lib/toasts';
import { TIMEFRAMES, tfLabel, tfMs, tfName } from '../lib/timeframes';
import { CHART_BAR_STYLES, tabsOf, TPO_SPLITS, tpoFits, type ChartBarStyle, type ChartPanelState } from '../workspace/model';
import { canSplit, mergeLeft, mergeRight, splitProfile, toggleExpanded } from '../lib/tpo-edits';
import { behindMaximized, doc, focusedPanelId, focusPanel, marketOf, maximized, patchPanel, setPanelMarket, setPanelTimeframe, timeframeOf, toggleFavoriteTimeframe, toggleMaximized } from '../workspace/store';
import { PanelHeadEnd, PanelHeadStart } from '../workspace/panel-chrome';
import { activePanelIds } from '../workspace/panel-cache';
import { isPanelInOpenWorkspaces, onPanelClosed } from '../workspace/workspaces';
import { tl, tlf } from '../lib/i18n';

// Drawing settings load when a drawing is first selected: nobody needs them to see a chart.
const LiveEntry = lazy(() => import('../trade/LiveEntry'));
const DrawingSettings = lazy(() => import('../components/DrawingSettings').then((m) => ({ default: m.DrawingSettings })));
const StudySettings = lazy(() => import('../components/StudySettings').then((m) => ({ default: m.StudySettings })));
const AlertStyleSettings = lazy(() => import('../components/AlertStyleSettings').then((m) => ({ default: m.AlertStyleSettings })));
const ChartMark = lazy(() => import('../components/ChartMark').then((m) => ({ default: m.ChartMark })));
const DrawingToolbar = lazy(() => import('../components/DrawingToolbar').then((m) => ({ default: m.DrawingToolbar })));
const LayersPanel = lazy(() => import('../components/LayersPanel').then((m) => ({ default: m.LayersPanel })));
const DrawingSheet = lazy(() => import('../components/DrawingSheet').then((m) => ({ default: m.DrawingSheet })));
const StrategyTester = lazy(() => import('../components/StrategyTester').then((m) => ({ default: m.StrategyTester })));
const ShareModal = lazy(() => import('../components/ShareModal').then((m) => ({ default: m.ShareModal })));


/** What each click is for, in order — on a position tool the order is the meaning. */
/** `?debug`: a line of what the engine holds, for a phone with no console to read. */
const DEBUG = new URLSearchParams(location.search).has('debug');

const TOOL_STEPS: Record<string, string> = {
  path: 'Path: click each turn, then Enter or double-click to finish · right-click or esc cancels',
  brush: 'Brush: drag across the chart to draw',
  trendline: 'Trendline: click the first point, then the second · right-click or esc cancels',
  horizontal: 'Level: click the price',
  ray: 'Horizontal ray: click where the level starts',
  vertical: 'Vertical line: click the time',
  cross: 'Crossline: click the point',
  trendray: 'Ray: click the first point, then one it runs through · right-click or esc cancels',
  infoline: 'Info line: click the first point, then the second · right-click or esc cancels',
  extended: 'Extended line: click two points on it · right-click or esc cancels',
  angle: 'Trend angle: click the first point, then the second · right-click or esc cancels',
  arrow: 'Arrow: click where it starts, then where it points · right-click or esc cancels',
  marker: 'Arrow marker: click where it starts, then where it points · right-click or esc cancels',
  markup: 'Arrow mark up: click under the bar',
  markdown: 'Arrow mark down: click over the bar',
  callout: 'Callout: click what it is about, then where the note goes · right-click or esc cancels',
  pricenote: 'Price note: click the price, then where its tag goes · right-click or esc cancels',
  pricelabel: 'Price label: click the price',
  pin: 'Pin: click where it goes',
  flag: 'Flag: click where it goes',
  fibext: 'Fib extension: click where the move starts, where it ends, then where to lay it off from · right-click or esc cancels',
  fibchannel: 'Fib channel: click both ends of one line, then how wide · right-click or esc cancels',
  fibtime: 'Fib time zone: click the start, then one span on · right-click or esc cancels',
  fibfan: 'Fib fan: click the start of the move, then its end · right-click or esc cancels',
  fibcircles: 'Fib circles: click the centre, then a point · right-click or esc cancels',
  gannbox: 'Gann box: click one corner, then the opposite one · right-click or esc cancels',
  gannfan: 'Gann fan: click the start, then the end of the 1×1 line · right-click or esc cancels',
  avwap: 'Anchored VWAP: click the bar it starts from',
  forecast: 'Forecast: click where it starts, then the target · right-click or esc cancels',
  barspattern: 'Bars pattern: click the first bar, the last, then where the copy goes · right-click or esc cancels',
  vprofile: 'Volume profile: click the first time, then the last · right-click or esc cancels',
  signpost: 'Signpost: click where it stands',
  comment: 'Comment: click where it points',
  pricerange: 'Price range: click from, then to · right-click or esc cancels',
  daterange: 'Date range: click from, then to · right-click or esc cancels',
  regression: 'Regression trend: click the first time, then the last · right-click or esc cancels',
  flat: 'Flat top/bottom: click both ends of the trendline, then the level · right-click or esc cancels',
  disjoint: 'Disjoint channel: click both ends of the first line, then where the second starts · right-click or esc cancels',
  pitchfork: 'Pitchfork: click the pivot, then the two swings after it · right-click or esc cancels',
  schiff: 'Schiff pitchfork: click the pivot, then the two swings after it · right-click or esc cancels',
  mschiff: 'Modified Schiff pitchfork: click the pivot, then the two swings after it · right-click or esc cancels',
  rotrect: 'Rotated rectangle: click both ends of one side, then how far it reaches · right-click or esc cancels',
  disk: 'Circle: click the centre, then the edge · right-click or esc cancels',
  ellipse: 'Ellipse: click one corner of its box, then the opposite one · right-click or esc cancels',
  triangle: 'Triangle: click its three corners · right-click or esc cancels',
  arc: 'Arc: click both ends, then a point it passes through · right-click or esc cancels',
  curve: 'Curve: click both ends, then where it bends towards · right-click or esc cancels',
  dcurve: 'Double curve: click both ends, then its first bend and its second · right-click or esc cancels',
  highlighter: 'Highlighter: drag across the chart to mark it',
  rect: 'Zone: click one corner, then the opposite corner · right-click or esc cancels',
  fib: 'Fib: click the 100% end (where the move started), then the 0% end · right-click or esc cancels',
  text: 'Note: click where the note goes',
  measure: 'Measure: click from, then to · right-click or esc cancels',
  channel: 'Channel: click both ends of the first line, then where the parallel line runs · shift keeps it level · right-click or esc cancels',
  long: 'Long: click where the entry goes',
  short: 'Short: click where the entry goes',
};

/** Time constant (ms) for CoinGlass Legend-style frame-rate-independent exponential zoom easing. */
const ZOOM_TAU_MS = 70;
const WHEEL_PENDING_CAP = 2000;
/** A finger's way with any tool but the brush: the crosshair pinned by a tap, moved by sliding, a tap for each point. */
const TOUCH_STEPS = 'Tap for the crosshair, slide anywhere to aim it, tap to place each point';

const LAYERS = [
  { id: 'ribbon', label: 'EMA 12/25 ribbon', candles: true },
  { id: 'volume', label: 'Volume', candles: true },
  { id: 'liquidations', label: 'Liquidations', candles: false },
];

/** How far a chart's toolbar can fold before it scrolls instead (styles.css, `.fold1` on). */
const TOOLBAR_FOLDS = 6;
const RANGES: { label: string; days: number | 'ytd' | null }[] = [
  { label: '1D', days: 1 },
  { label: '5D', days: 5 },
  { label: '1M', days: 30 },
  { label: '3M', days: 90 },
  { label: '6M', days: 180 },
  { label: 'YTD', days: 'ytd' },
  { label: '1Y', days: 365 },
  { label: 'All', days: null },
];

/** How long a finger stays put before it is a hold, and how far it may drift
 *  meanwhile — as far as the engine lets a press go before it pans. */
const HOLD_MS = 400;
const HOLD_SLOP = 5;

const LIVE: Record<LiveStatus, { label: string; tone: string; title: string }> = {
  off: { label: 'CLOSED BARS', tone: 'dim', title: 'The exchange streams no candle of this length; it is folded from shorter bars and refreshed every few minutes.' },
  connecting: { label: 'CONNECTING', tone: 'dim', title: 'Opening the exchange stream.' },
  live: { label: 'LIVE', tone: 'bull', title: 'Streaming from the exchange into the forming candle.' },
  stalled: { label: 'NO TICKS', tone: 'warn', title: 'Connected and subscribed, but the exchange has pushed nothing. Closed candles are unaffected.' },
  retrying: { label: 'RECONNECTING', tone: 'warn', title: 'The stream dropped; reconnecting. Bars that close meanwhile are fetched when it returns.' },
};

/** How far a press may wander and still pick a bar, rather than pan to another. */
const REPLAY_CLICK_SLOP = 5;
const REPLAY_BADGE = { label: 'REPLAY', tone: 'warn', title: 'A bar replay: this chart stands in the past, and every bar after its cursor is hidden.' };


/** A pattern's side in the colours the chart gives a short and a long. */
const PATTERN_COLOR = { bear: '#f23645', bull: '#089981' } as const;
const FOUR_HOURS = 4 * 3_600_000;

/**
 * A pattern from the Signal panel as drawings: the line through its first two
 * drives carried a little past the third, and each drive ringed and numbered.
 */
function patternParts(p: ShownPattern): { kind: string; points: DrawingPoint[]; label: string | null; style: Style }[] {
  const [first, second, third] = p.drives;
  if (!first || !second || !third) return [];
  const color = PATTERN_COLOR[p.side];
  const slope = (second.price - first.price) / (second.at - first.at);
  const end = third.at + Math.max(2, Math.round((third.at - first.at) * 0.12 / FOUR_HOURS)) * FOUR_HOURS;
  return [
    { kind: 'trendline', points: [{ time: first.at, price: first.price }, { time: end, price: first.price + slope * (end - first.at) }], label: null, style: { color: '#d1d4dc', width: 1.5 } },
    ...p.drives.map((d, i) => ({ kind: 'circle', points: [{ time: d.at, price: d.price }], label: String(i + 1), style: { color, width: 2, textColor: color, fill: `${color}26` } })),
    // The trade, from where it was entered: take-profits green, the stop red.
    ...(p.levels && p.enteredAt
      ? [...p.levels.tp.map((price, i) => ({ price, label: `TP${i + 1}`, color: '#089981' })), { price: p.levels.sl, label: 'SL', color: '#f23645' }].map((l) => ({
          kind: 'ray',
          points: [{ time: p.enteredAt!, price: l.price }],
          label: l.label,
          style: { color: l.color, width: 1, dash: 'dashed', textColor: l.color, priceLabels: true },
        }))
      : []),
    // The limit entry, across the two days it waits.
    ...(p.limit
      ? [{ kind: 'trendline', points: [{ time: p.limit.from, price: p.limit.price }, { time: p.limit.until, price: p.limit.price }], label: 'Limit', style: { color: '#ffc247', width: 1.5, textColor: '#ffc247', priceLabels: true } }]
      : []),
  ];
}

let cachedRecorded: Map<string, number> | null = null;
let cachedKit: FpKit | null = null;
const panelSnapshots = new Map<string, { status: ChartStatus; studies: StudyMeta[]; legend: Legend | null }>();
const panelBigWatches = new Map<string, { market: string; sid: string; watch: BigTradesWatch }>();
const panelFlowFeeds = new Map<string, FlowHistoryFeed>();
const panelFpDrawn = new Map<string, string>();
const panelFpHeld = new Map<string, { drawing: string; by?: number; readAt?: number; held: Map<number, Levels>; bars: readonly Levels[] }>();
const panelBubbleState = new Map<string, { key: string; held: Map<number, Levels> }>();

export function disposePanel(panelId: string): void {
  const bw = panelBigWatches.get(panelId);
  if (bw) {
    bw.watch.stop();
    panelBigWatches.delete(panelId);
  }
  panelFlowFeeds.delete(panelId);
  panelFpDrawn.delete(panelId);
  panelFpHeld.delete(panelId);
  panelBubbleState.delete(panelId);
  panelSnapshots.delete(panelId);
  releaseChart(panelId, false);
}
onPanelClosed(disposePanel);

/**
 * The training view's chart: its markets alone, on one timeframe, candles
 * only, its drawings its own — and the account's positions laid over them,
 * shown but not picked up.
 */
export interface TrainingChart {
  /** In place of the symbol and timeframes: its own coins, and its one timeframe. */
  toolbar: JSX.Element;
  overlay: () => { kind: string; points: DrawingPoint[]; label: string | null; style: Style }[];
  /** What to say over the candle under the pointer (or a finger), if anything. */
  hover: (time: number) => JSX.Element | null;
}

export function ChartPanel(props: { panel: ChartPanelState; training?: TrainingChart }) {
  const id = props.panel.id;
  const market = () => marketOf(props.panel);
  const timeframe = () => timeframeOf(props.panel);
  /** The TPO period drawn now: chosen, and longer than the candles it stacks. */
  const split = () => (!props.training && props.panel.tpo && tpoFits(props.panel.tpo, timeframe()) ? props.panel.tpo : null);
  const tpoShown = () => split() !== null;
  /** Candles and TPO profiles keep separate drawings, and the training chart its own. */
  const chartKind = (): ChartKind => (props.training ? 'training' : tpoShown() ? 'tpo' : 'candles');
  const derivs = useDerivativesMetrics(market);
  const [cdNow, setCdNow] = createSignal(Date.now());
  onCleanup(
    (() => {
      const t = setInterval(() => setCdNow(Date.now()), 1000);
      return () => clearInterval(t);
    })(),
  );

  const [legend, setLegend] = createSignal<Legend | null>(null);
  const [studies, setStudies] = createSignal<StudyMeta[]>([]);
  const [status, setStatus] = createSignal<ChartStatus>({ loading: true, error: null, bars: 0, source: null, live: 'off', relayed: false, exhausted: false });
  const [cursor, setCursor] = createSignal('crosshair');
  /** Moves when the engine dropped its live trades: what was read before no longer joins them. */
  const tapeGap = createMemo(() => status().tapeGap ?? 0);
  // The tool armed is every chart's: picked on a rail, it draws on whichever chart is clicked next.
  const tool = armedTool;
  const setTool = setArmedTool;
  const [autoScale, setAutoScale] = createSignal(true);
  const [selected, setSelected] = createSignal<number | null>(null);
  const [drawings, setDrawings] = createSignal<Drawing[]>([]);
  const [offline, setOffline] = createSignal<string | null>(null);
  const [drawError, setDrawError] = createSignal<string | null>(null);
  /** The drawing whose settings dialog is open. */
  const [editing, setEditing] = createSignal<number | null>(null);
  /** The chart's menu, the TPO profile it was opened on, if any, and the bar with no footprint it may fill. */
  /** `pin`: with the liquidity heatmap on, the time (ms) of the bar under the pointer to pin the book to; 0 where it is pinned already, to offer to unpin. */
  const [menu, setMenu] = createSignal<{ x: number; y: number; tpo?: TpoHover; fill?: number; pin?: number } | null>(null);
  /** The profile menu's prices, folded out. */
  const [tpoPrices, setTpoPrices] = createSignal(false);
  /** The alert a right-click landed on, and where its menu opens. */
  const [alertMenu, setAlertMenu] = createSignal<{ id: number; x: number; y: number } | null>(null);
  /** The alert whose line is being restyled, and the style shown meanwhile. */
  const [alertStyling, setAlertStyling] = createSignal<number | null>(null);
  const [alertDraft, setAlertDraft] = createSignal<{ id: number; style: AlertStyle } | null>(null);
  const [tfMenu, setTfMenu] = createSignal<number | null>(null);
  const [chartMenu, setChartMenu] = createSignal<{ left: number } | null>(null);
  const layoutCharts = createMemo(() => (props.training ? [] : Object.values(doc.panels).filter((p): p is ChartPanelState => p.type === 'chart')));
  const panelCount = () => Object.keys(doc.panels).length;
  const chartIndex = () => layoutCharts().findIndex((c) => c.id === id);
  // The favourites bar sits on one chart: this one when it is alone, else the chart last in use.
  createEffect(() => {
    if (focusedPanelId() === id) setFavOwner(id);
  });
  const hasFavBar = () => {
    if (mobile() || !favsOnChart() || drawFavs().length === 0) return false;
    const charts = layoutCharts();
    if (charts.length <= 1) return true;
    // Only charts really on screen can own the bar: one in a background tab is unmounted, and one
    // behind a maximized panel is hidden. The last-used chart owns it while it is shown, else the first shown.
    const open = activePanelIds(doc.root);
    const shown = charts.filter((c) => open.has(c.id) && !behindMaximized(c.id));
    if (shown.length === 0) return chartIndex() === 0;
    const last = favOwner();
    const owner = shown.some((c) => c.id === last) ? last : shown[0]!.id;
    return owner === id;
  };
  const chartLabel = (c: ChartPanelState) => {
    const label = `${symbolOf(marketOf(c))} ${tfLabel(timeframeOf(c))}`;
    return c.tpo ? `TPO · ${label}` : label;
  };
  /**
   * Under its button, or moved back inside the panel where it would run past the right edge — a phone's bar
   * scrolls. One taller than the panel has below its button (a short TPO panel's quick settings) is held to
   * that room and scrolls, rather than running out of the panel where the panel cuts it off.
   */
  const fitMenu = (el: HTMLElement) =>
    queueMicrotask(() => {
      const parent = el.offsetParent as HTMLElement | null;
      const room = parent?.clientWidth ?? 0;
      if (el.offsetLeft + el.offsetWidth > room - 4) el.style.left = `${Math.max(4, room - el.offsetWidth - 4)}px`;
      const roomY = parent?.clientHeight ?? 0;
      if (roomY && el.style.bottom === '' && el.offsetTop + el.offsetHeight > roomY - 4) {
        el.style.maxHeight = `${Math.max(96, roomY - el.offsetTop - 4)}px`;
        el.style.overflowY = 'auto';
      }
    });
  /** The TPO quick access menu, open at this x in the toolbar. */
  const [tpoMenu, setTpoMenu] = createSignal<number | null>(null);
  useDismiss(tpoMenu, () => setTpoMenu(null));
  const [typeMenu, setTypeMenu] = createSignal<number | null>(null);
  useDismiss(typeMenu, () => setTypeMenu(null));
  useDismiss(menu, () => setMenu(null));
  useDismiss(alertMenu, () => setAlertMenu(null));
  useDismiss(tfMenu, () => setTfMenu(null));
  useDismiss(chartMenu, () => setChartMenu(null));

  let box!: HTMLDivElement;
  let tpoButton!: HTMLButtonElement;
  let typeButton!: HTMLButtonElement;

  /** A bar replay, as the worker last said it stands. */
  const [replayState, setReplayState] = createSignal<ReplayState>({ at: null, ended: false, base: 0 });
  const replayAt = () => replayState().at;
  const replaying = createMemo(() => replayAt() !== null);
  /** The replay's bar of controls is up. */
  const [replayOpen, setReplayOpen] = createSignal(false);
  /** A line follows the pointer, and the next click starts the replay at its bar. */
  const [replayPicking, setReplayPicking] = createSignal(false);
  const [replayPlaying, setReplayPlaying] = createSignal(false);
  const [replaySpeed, setReplaySpeed] = createSignal(1);
  /** How far a step goes; 0 for one of the chart's own bars. */
  const [replayStepMs, setReplayStepMs] = createSignal(0);

  // The panel's canvases and engine slot outlive this mount: see holdChart.
  const chart = holdChart(id, {
    cursor: setCursor,
    legend: (value) => {
      setLegend(value);
      const cur = panelSnapshots.get(id);
      if (cur) cur.legend = value;
    },
    studies: (value) => {
      setStudies(value);
      const cur = panelSnapshots.get(id);
      if (cur) cur.studies = value;
    },
    status: (value) => {
      setStatus(value);
      const cur = panelSnapshots.get(id);
      if (cur) cur.status = value;
      else panelSnapshots.set(id, { status: value, studies: untrack(studies), legend: untrack(legend) });
    },
    event: (e) => onEvent(e),
    replay: (value) => {
      setReplayState(value);
      // Mounted afresh on a chart still in one: its controls come back with it.
      if (value.at !== null) setReplayOpen(true);
      if (value.ended) setReplayPlaying(false);
    },
    bars: (value) => live?.setBars(value),
  });
  const sid = chart.id;
  const warmSlot = chart.created;
  if (warmSlot) {
    const snap = panelSnapshots.get(id);
    if (snap) {
      setStatus(snap.status);
      setStudies(snap.studies);
      setLegend(snap.legend);
    }
  }
  const price = () => {
    const p = lastPrice(id);
    return p && p.market === market() ? p : null;
  };

  // ---------------------------------------------------------------- flow
  // Minutes whose taker flow ran hard, marked on the candles. They are the Flow
  // study's: without it nothing is asked for and nothing is drawn. The server
  // keeps two days; which minutes count is the size set in the flow panel.
  const flowOn = () => !isRatio(market()) && splitList(props.panel.studies).some((s) => s.split(':')[0] === 'flow');
  createEffect(() => {
    if (flowOn()) onCleanup(watchFlowMarks(market()));
  });
  createEffect(() => {
    const list = flowOn() ? flowMarks(market()) : [];
    const at = replayAt();
    send({ t: 'flow', id: sid, marks: list.filter((m) => at === null || m.at < at).map((m) => ({ at: m.at, price: m.price, usd: m.deltaUsd })) });
  });
  // The Big traders study's trades, taken in this browser while the study is on:
  // the market's live fills as they come, the feed's big trades before.
  const bigTradersOn = createMemo(() => !props.training && !isRatio(market()) && !isIdxMarket(market()) && splitList(props.panel.studies).some((s) => s.split(':')[0] === 'bigtraders'));
  /** How far back the study reads (History). */
  const bigTradersSpan = createMemo(() => {
    const spec = splitList(props.panel.studies).find((s) => s.split(':')[0] === 'bigtraders');
    const at = (spec ?? '').split(':');
    const num = (i: number, fallback: number) => {
      const v = Number(at[i]);
      return at[i] !== undefined && at[i] !== '' && Number.isFinite(v) ? v : fallback;
    };
    // 1 hour, 4 hours, a day, a week, two weeks, a month; or Custom bars: that many of the chart's bars, a month at the most.
    const month = 31 * 86_400_000;
    const pick = Math.round(num(22, 0));
    return pick === 6 ? Math.min(month, Math.max(1, Math.round(num(23, 500))) * tfMs(timeframe())) : ([3_600_000, 4 * 3_600_000, 86_400_000, 7 * 86_400_000, 14 * 86_400_000, month][pick] ?? 3_600_000);
  });
  /** Smallest trade the study shows, in coins (`Filter min.`). */
  const bigTradersMin = createMemo(() => {
    const spec = splitList(props.panel.studies).find((s) => s.split(':')[0] === 'bigtraders');
    const at = (spec ?? '').split(':');
    const v = Number(at[2]);
    return at[2] !== undefined && at[2] !== '' && Number.isFinite(v) ? Math.max(0, v) : 30;
  });
  createEffect(() => {
    const m = market();
    const on = bigTradersOn();
    const prev = panelBigWatches.get(id);
    if (on && prev && prev.market === m && prev.sid === sid) {
      prev.watch.setSpan(untrack(bigTradersSpan));
      prev.watch.setMin(untrack(bigTradersMin));
      return;
    }
    if (prev) {
      prev.watch.stop();
      panelBigWatches.delete(id);
    }
    // Afresh only when market or study toggle changes: changing Filter min, History, or workspace tab keeps live fills intact.
    send({ t: 'bigTrades', id: sid, flat: new Float64Array() });
    send({ t: 'bigFills', id: sid, flat: new Float64Array(), fresh: true });
    if (!on) return;
    const watch = watchBigTrades(
      m,
      {
        history: (flat) => send({ t: 'bigTrades', id: sid, flat }),
        fills: (flat, fresh) => send({ t: 'bigFills', id: sid, flat, fresh }),
      },
      { span: untrack(bigTradersSpan), min: untrack(bigTradersMin) },
    );
    panelBigWatches.set(id, { market: m, sid, watch });
  });
  createEffect(() => {
    const span = bigTradersSpan();
    panelBigWatches.get(id)?.watch.setSpan(span);
  });
  createEffect(() => {
    const min = bigTradersMin();
    panelBigWatches.get(id)?.watch.setMin(min);
  });
  /** The row under the pointer, with the numbers that made it. */
  const hoveredCell = () => {
    const c = legend()?.footprint;
    return c ? { at: c.time, price: c.price, buy: c.buy, sell: c.sell, x: c.x, y: c.y } : null;
  };

  const hoveredFlow = () => {
    const at = legend()?.flow;
    const mark = at && flowMarks(market())[at.index];
    return mark ? { mark, x: at.x, y: at.y } : null;
  };

  // ---------------------------------------------------------------- footprint
  // Volume by price, in place of the candles. The server records nine markets
  // at a minute apiece; a chart of longer bars adds those minutes together.
  const [recorded, setRecorded] = createSignal<Map<string, number>>(cachedRecorded ?? new Map());
  /** Whether the server's list is in: until it is, no market can be told for the browser to record. */
  const [recordedRead, setRecordedRead] = createSignal(cachedRecorded !== null);
  void recordedMarkets().then((m) => {
    cachedRecorded = m;
    setRecorded(m);
    setRecordedRead(true);
  });
  /** The recorder, trade streams and minute book, once this chart has needed them. */
  const [kit, setKit] = createSignal<FpKit | null>(cachedKit);
  /**
   * The footprint is built here, not read from the server: the history feed's bars where the venue has
   * them (recorder on or off), plus this browser's own recordings where it records.
   */
  const browserFootprint = () =>
    browserFootprintWanted({ market: market(), serverRecorded: recorded().has(market()), recorderOn: recorderSettings().on, recordable: recordable(market()) });
  /** Whether this market's footprint can be asked for at all. */
  const footprintable = () => recorded().has(market()) || browserFootprint();
  // Every chart's market recorded here while it is open, so its footprint is there when asked for.
  createEffect(() => {
    const k = kit();
    if (props.training || !k) return;
    onCleanup(k.want(market()));
  });
  const footprintOn = () => !props.training && props.panel.footprint === true && footprintable() && !tpoShown() && ((props.panel.footprintHideOn ?? 0) & intervalBit(timeframe())) === 0;
  const PRICE_STYLE_CODES: Record<ChartBarStyle, number> = {
    candles: 0,
    ohlc: 1,
    line: 2,
    hollow: 3,
    volumeCandle: 4,
    lineMarkers: 5,
    stepLine: 6,
    area: 7,
    hlcArea: 8,
    baseline: 9,
    columns: 10,
    highLow: 11,
    sessionVolume: 12,
    heikinAshi: 13,
    renko: 14,
    lineBreak: 15,
    kagi: 16,
    pointFigure: 17,
    rangeBars: 18,
  };
  const barStyle = (): ChartBarStyle => {
    const raw = props.panel.chartType;
    if (raw && (CHART_BAR_STYLES as readonly string[]).includes(raw)) return raw;
    return props.panel.line === true ? 'line' : 'candles';
  };
  const lineOn = () => barStyle() === 'line' && !tpoShown() && !footprintOn();
  const customStyleCode = () => {
    if (tpoShown() || footprintOn()) return 0;
    const code = PRICE_STYLE_CODES[barStyle()] ?? 0;
    return code === 0 || code === 2 ? 0 : code;
  };
  /** What the chart draws its bars as. TPO is one type: its period is picked in its quick settings. */
  const chartType = () => (tpoShown() ? 'tpo' : footprintOn() ? 'footprint' : barStyle());
  const fittingSplits = () => TPO_SPLITS.filter((s) => tpoFits(s.value, timeframe()));
  const chartTypes = (): { value: string; label: string; icon: IconName }[] => [
    { value: 'ohlc', label: 'Bars (OHLC)', icon: 'candles' },
    { value: 'candles', label: 'Candles', icon: 'candles' },
    { value: 'hollow', label: 'Hollow Candles', icon: 'candles' },
    { value: 'volumeCandle', label: 'Volume Candles', icon: 'candles' },
    { value: 'line', label: 'Line Chart', icon: 'linechart' },
    { value: 'lineMarkers', label: 'Line with Markers', icon: 'linechart' },
    { value: 'stepLine', label: 'Step Line', icon: 'linechart' },
    { value: 'area', label: 'Area Chart', icon: 'linechart' },
    { value: 'hlcArea', label: 'HLC Area', icon: 'linechart' },
    { value: 'baseline', label: 'Baseline', icon: 'linechart' },
    { value: 'columns', label: 'Columns', icon: 'candles' },
    { value: 'highLow', label: 'High-Low', icon: 'candles' },
    ...(footprintable() ? [{ value: 'footprint', label: 'Footprint', icon: 'footprint' as const }] : []),
    ...(fittingSplits().length > 0 ? [{ value: 'tpo', label: 'Time Price Opportunity', icon: 'tpo' as const }] : []),
    { value: 'sessionVolume', label: 'Session Volume Profile', icon: 'vprofile' },
    { value: 'heikinAshi', label: 'Heikin Ashi', icon: 'candles' },
    { value: 'renko', label: 'Renko', icon: 'candles' },
    { value: 'lineBreak', label: 'Line Break', icon: 'candles' },
    { value: 'kagi', label: 'Kagi', icon: 'linechart' },
    { value: 'pointFigure', label: 'Point & Figure', icon: 'candles' },
    { value: 'rangeBars', label: 'Range', icon: 'candles' },
  ];
  /** TPO in the period last picked, in this browser, where this timeframe can stack it; Daily to begin with. */
  const setChartType = (type: string) => {
    const fits = fittingSplits();
    const tpo = type === 'tpo' ? (fits.find((s) => s.value === readPref('tpoSplit')) ?? fits.find((s) => s.value === '1d') ?? fits[0])?.value ?? '' : '';
    const isFootprint = type === 'footprint';
    const nextStyle: ChartBarStyle = (CHART_BAR_STYLES as readonly string[]).includes(type) ? (type as ChartBarStyle) : barStyle();
    patchPanel(id, { tpo, footprint: isFootprint, line: nextStyle === 'line', chartType: nextStyle });
    setTypeMenu(null);
  };
  const setTpoSplit = (value: string) => {
    writePref('tpoSplit', value);
    patchPanel(id, { tpo: value });
  };
  /** The footprint is being fetched or read, and nothing of it is on the chart yet. */
  const [fpLoading, setFpLoading] = createSignal(false);
  /** A replay stands where there is no footprint at all. */
  const [fpNone, setFpNone] = createSignal(false);
  /** The oldest bar this browser's recordings reach, once read. */
  const [fpSince, setFpSince] = createSignal<number | null>(null);
  const [fpHistoryCovered, setFpHistoryCovered] = createSignal(false);
  /** The feed's older pages are being read, back to the start of what the chart draws. */
  const [fpHistoryLoading, setFpHistoryLoading] = createSignal(false);
  /** The history feed's bars hit their cap: the oldest bar it still holds, the chart before it has no per-price history. */
  const [fpHistoryFrom, setFpHistoryFrom] = createSignal<number | null>(null);
  const capTip = `The footprint history is held to ${MAX_HISTORY_BARS.toLocaleString('en-US')} bars or ${MAX_HISTORY_LEVELS.toLocaleString('en-US')} price levels per market and timeframe, whichever comes first: what lies before the time shown has no per-price history on this chart. A longer timeframe reaches further back.`;
  /**
   * What the footprint is doing, said in the legend, and how far along a thin
   * line over the chart shows: a share done, `busy` while there is no telling, or none.
   */
  const fpNote = (): { text: string; tip: string; progress: number | 'busy' | null; warn?: true } | null => {
    if (!footprintOn() && !tpoFlow()) return null;
    if (replaying() && fpNone() && !fpLoading()) return { text: 'no footprint this far back', tip: 'The server keeps footprint minutes for a month, and hours for good only where they were archived. These bars replay as candles.', progress: null };
    const venue = venueLabel(market());
    const byHand = hand()?.note(market());
    if (byHand) return byHand;
    if (!browserFootprint()) return fpLoading() ? { text: 'loading footprint…', tip: "The server's recorded footprint for these bars", progress: 'busy' } : null;
    if (fpHistoryLoading()) return { text: 'loading footprint…', tip: "The data feed's per-price history, read back to the start of the profiles drawn; the delta count on each profile says how much of it has arrived", progress: 'busy' };
    // Recording is off: the feed's history is all this footprint is, and nothing is connecting.
    if (!recorderSettings().on) {
      if (fpLoading()) return { text: 'reading footprint…', tip: "The data feed's per-price history", progress: 'busy' };
      const cut = fpHistoryFrom();
      if (fpHistoryCovered() && cut !== null) return { text: `footprint · history from ${formatDateTime(cut).slice(0, 16)}`, tip: capTip, progress: null };
      return fpHistoryCovered()
        ? { text: 'footprint · history + live (not saved)', tip: 'Recording is off in Settings: bars are the data feed\'s history, with this page\'s live trades laid over its newest bars since it opened. Those live trades are not saved: a reload starts them again. The bar under way when the page opened or reconnected holds only the trades seen since then, until its full history row arrives after it closes', progress: null }
        : { text: 'footprint: no history for these bars', tip: 'Recording is off, and the data feed has no per-price history for this market and timeframe', progress: null, warn: true };
    }
    const status = kit()?.recordStatus(market());
    const filling = status?.filling;
    if (filling && !fpHistoryCovered()) {
      return {
        text: filling.done > 0 ? `filling from Binance · back to ${formatClock(filling.back).slice(0, 5)}` : 'filling from Binance…',
        tip: "The last day's hours no tab had this market open, from Binance's trade history: the newest first, paced to keep within its limits, as far as its calls reach",
        // Done when the day is in, or the calls are spent: whichever comes first.
        progress: Math.max(filling.done / filling.of, filling.calls),
      };
    }
    if (fpLoading()) return { text: 'reading footprint…', tip: 'What this browser recorded, from its own storage', progress: 'busy' };
    if (!status?.live) return { text: `footprint: connecting to ${venue}…`, tip: 'Trades come from the exchange itself, the same socket as the DOM and tape', progress: 'busy' };
    // Binance kept its history from this network: said, or the bars it would fill look like a footprint gone wrong.
    const stopped = status.stopped;
    if (stopped) {
      const why = { refused: 'refuses its trade history to', throttled: 'is limiting calls from', unreachable: 'does not answer' }[stopped.why];
      return {
        text: `Binance ${why} this network (a VPN?) · trying again at ${formatClock(stopped.retry).slice(0, 5)}`,
        tip: 'Bars this browser did not record come from Binance\'s trade history, and none came: a VPN, a firewall or a region Binance does not serve keeps it away. Those bars stay candles until a call gets through.',
        progress: null,
        warn: true,
      };
    }
    const cut = fpHistoryFrom();
    if (fpHistoryCovered() && cut !== null) return { text: `footprint · history from ${formatDateTime(cut).slice(0, 16)}`, tip: capTip, progress: null };
    const since = fpSince();
    if (since === null) return { text: 'footprint: recording, the first cells come with the next trades', tip: 'Recorded in this browser from now on', progress: null };
    const at = Date.now() - since < 86_400_000 ? formatClock(since).slice(0, 5) : formatDateTime(since).slice(0, 16);
    const fills = /^Binance/.test(venue);
    return {
      text: `footprint · history + live (${at})`,
      tip: `Historical order flow from the data feed + live browser recordings (${recorderSettings().days}d kept). The bar under way when the page opened or reconnected holds only the trades seen since then, until its full history row arrives after it closes.${fills ? ' Binance backfill active.' : ''}`,
      progress: null,
    };
  };
  /** The line's share, held in an object: none done yet is still a line to show. */
  const fpProgress = () => {
    const share = fpNote()?.progress;
    return share === null || share === undefined ? null : { share };
  };
  /** A TPO chart's volume profiles split by who took the volume: the footprint's trades, where they are recorded. */
  const tpoFlow = () => tpoShown() && footprintable() && tpoValue(props.panel.tpoSettings, 'vp') === '1' && tpoValue(props.panel.tpoSettings, 'vpMode') !== 'total';
  /** A fixed-range profile on the chart: its buying and selling by price come
   *  from the same footprint the TPO reads, so the two say the same delta. A
   *  memo, so moving the drawing does not ask for the footprint again. */
  const frvpFlow = createMemo(() => !props.training && footprintable() && drawings().some((d) => d.kind === 'vprofile'));
  /** A Session TPO study whose volume or delta side reads the footprint (its
   *  default source): without the footprint loaded it falls back to each bar's
   *  whole volume as bought or sold, so its delta would change with whatever
   *  else on the chart happened to load the footprint. */
  const sessionTpoFlow = createMemo(() => {
    if (props.training || !footprintable()) return false;
    const off = new Set(splitList(props.panel.hidden));
    return splitList(props.panel.studies).some((s) => {
      const [kind, ...p] = s.split(':');
      if (kind !== 'sessiontpo' || off.has(s)) return false;
      const at = (i: number, d: number) => (p[i] !== undefined && p[i] !== '' && Number.isFinite(Number(p[i])) ? Number(p[i]) : d);
      return Math.round(at(9, 2)) !== 0 && Math.round(at(10, 0)) !== 1;
    });
  });
  /** Volume Bubble Delta reads each bar's bins from the footprint, shown or not. */
  const bubblesFlow = createMemo(() => !props.training && footprintable() && splitList(props.panel.studies).some((s) => s.split(':')[0] === 'volbubbles'));
  /** Visible Range Volume Profile reads real buy/sell footprint levels when enabled and source is Footprint. */
  const vpvrFlow = createMemo(() => {
    if (props.training || !footprintable()) return false;
    const off = new Set(splitList(props.panel.hidden));
    return splitList(props.panel.studies).some((s) => {
      const [kind, ...p] = s.split(':');
      if (kind !== 'vpvr' || off.has(s)) return false;
      const src = p[8] !== undefined && p[8] !== '' && Number.isFinite(Number(p[8])) ? Math.round(Number(p[8])) : 0;
      return src === 0;
    });
  });
  /** The footprint wanted for what a profile reads, shown or not. */
  const sideFlow = () => tpoFlow() || frvpFlow() || sessionTpoFlow() || bubblesFlow() || vpvrFlow();
  /** The exchange's own price step (its tick: 0.1 for BTC on Binance and Bybit), not the decimals the chart writes
   *  prices with, which are two at the least; 0 until the chart has a price. */
  const marketTick = createMemo(() => {
    const p = price();
    return p ? 10 ** -digitsFor(market(), p.price) : 0;
  });
  // The tick the Big traders study rounds an order's price to and widens a zone by, as the reference does.
  createEffect(() => send({ t: 'priceTick', id: sid, tick: marketTick() }));
  /** Volume Bubble Delta's own bin setting (0 for the reference's: 25 ticks a row). */
  const bubbleBinSetting = createMemo(() => {
    const spec = splitList(props.panel.studies).find((s) => s.split(':')[0] === 'volbubbles');
    const set = spec ? Number(spec.split(':')[10]) : 0;
    return Number.isFinite(set) && set > 0 ? set : 0;
  });
  // Volume Bubble Delta's bins at the reference's row size, from this browser's
  // trade recording, read again as the recording grows. The bars before the
  // recording keep the footprint's rows.
  createEffect(() => {
    const k = kit();
    const tick = marketTick();
    if (!bubblesFlow() || !browserFootprint() || !k || !(tick > 0)) {
      if (!bubblesFlow() || !browserFootprint()) {
        panelBubbleState.delete(id);
        send({ t: 'bubbleBins', id: sid, flat: new Float64Array(), bin: 0 });
      }
      return;
    }
    const market_ = market();
    const barMs = tfMs(timeframe());
    // 25 of the exchange's ticks a row, as the reference bins BTC at $2.5.
    const want = bubbleBinSetting() || 25 * tick;
    const bKey = `${market_}|${barMs}|${want}`;
    const cached = panelBubbleState.get(id);
    const isWarmBubble = warmSlot && cached?.key === bKey && cached.held.size > 0;
    let alive = true;
    let busy = false;
    let again: boolean | null = null;
    /** The bars read so far, by time: a warm chart reads only the newest of them and any after it again. */
    let held = isWarmBubble ? cached!.held : new Map<number, Levels>();
    panelBubbleState.set(id, { key: bKey, held });
    const load = async (full: boolean) => {
      if (busy) return void (again = (again ?? false) || full);
      busy = true;
      const { level, floorFrom } = await k.recordedLevel(market_);
      if (alive && level > 0 && Number.isFinite(floorFrom)) {
        const by = Math.max(1, Math.round(want / level));
        // Whole bars only, from when the recording put each trade in the row it falls in.
        const from = Math.ceil(Math.max(floorFrom, Date.now() - recorderSettings().days * 86_400_000) / barMs) * barMs;
        const since = full || held.size === 0 ? from : Math.max(from, ...held.keys());
        const askedAt = Date.now();
        const fp = await k.recordedFootprint(market_, barMs, since, { ticks: by, unit: 'coins' }, by).catch(() => null);
        if (alive && fp) {
          if (since === from) held = new Map();
          for (const bar of fp.bars) held.set(bar.time, bar);
          for (const t of held.keys()) if (t < from) held.delete(t);
          panelBubbleState.set(id, { key: bKey, held });
          send({ t: 'bubbleBins', id: sid, flat: flatten([...held.values()].sort((a, b) => a.time - b.time)), bin: by * level, readAt: askedAt });
        }
      }
      busy = false;
      if (again !== null && alive) {
        const next = again;
        again = null;
        void load(next);
      }
    };
    void load(!isWarmBubble);
    // Live trades go to the engine as they come (worker.ts): the recording is read again only
    // where it was backfilled, after a gap, or while it has given nothing yet.
    const off = k.onRecorded(market_, (full) => {
      if (full || held.size === 0) void load(true);
    });
    createEffect(on(tapeGap, () => void load(true), { defer: true }));
    onCleanup(() => {
      alive = false;
      off();
    });
  });
  // The kit loaded the first time this chart shows a footprint, splits a profile by side, or
  // records a market the server does not: a layout of the server's markets never loads it.
  createEffect(() => {
    const needed = !props.training && (props.panel.footprint === true || sideFlow() || (recordedRead() && browserFootprint()));
    if (needed && !kit())
      void import('../lib/fp-kit').then(
        (k) => {
          cachedKit = k;
          setKit(k);
        },
        () => undefined,
      );
  });
  /** The bars and settings the footprint on the chart is of. */
  let fpDrawn = warmSlot ? (panelFpDrawn.get(id) ?? '') : '';
  /** The footprint's bars on the chart now, oldest first: a right-click looks its bar up in them. */
  let fpBars: readonly Levels[] = warmSlot ? (panelFpHeld.get(id)?.bars ?? []) : [];
  /** Bars filled by hand from a right-click on one with no cells (lib/fp-hand). */
  const hand = createMemo(() => kit()?.handFills());
  /** The bar a right-click may offer to fill: under the pointer, with nothing of its footprint, or only part. */
  const fillable = (): number | undefined => {
    const at = legend();
    if (!footprintOn() || replaying() || fpLoading() || !at || at.index === null || at.time > Date.now()) return undefined;
    return hand()?.offers(market(), at.time, fpBars) ? at.time : undefined;
  };
  createEffect(() => {
    const flow = sideFlow();
    if (!footprintOn() && !flow) {
      panelFpDrawn.delete(id);
      panelFpHeld.delete(id);
      send({ t: 'footprint', id: sid, flat: new Float64Array(), grid: 0, fitted: true });
      setFpLoading(false);
      fpDrawn = '';
      return;
    }
    // Shown as loading until the kit is in; this runs again then.
    const k = kit();
    if (!k) {
      setFpLoading(true);
      return;
    }
    const market_ = market();
    const barMs = tfMs(timeframe());
    const settings = { ticks: flow ? 0 : props.panel.footprintTicks, unit: 'coins' as const };
    // What was drawn is another market's or timeframe's: gone until this one's
    // lands. Going in or out of a replay it is the same bars, and stays.
    const drawing = `${market_}|${barMs}|${settings.ticks}|${flow}`;
    const prevFp = panelFpHeld.get(id);
    const warmFp = warmSlot && prevFp?.drawing === drawing ? prevFp : undefined;
    const warmHistory = Boolean(warmFp && panelFlowFeeds.get(id)?.hasHistory() && warmFp.held.size > 0);
    setFpLoading(!warmHistory);
    setFpSince(warmHistory ? ([...warmFp!.held.values()].find((b) => b.levels.length > 0)?.time ?? null) : null);
    setFpNone(false);
    if (drawing !== fpDrawn) send({ t: 'footprint', id: sid, flat: new Float64Array(), grid: 0, fitted: true });
    fpDrawn = drawing;
    panelFpDrawn.set(id, drawing);
    if (replaying()) {
      // Bars either side of the cursor, asked for ahead of it: a replay's next
      // bar is drawn at once, and none past the cursor ever reach the chart.
      const browser = browserFootprint();
      const hours = fromHours(barMs);
      const days = flow ? 30 : Math.min(7, Math.max(1, Math.round((barMs * 400) / 86_400_000)));
      const feed = replayFootprint(
        {
          back: browser ? Infinity : hours ? (flow ? 1_000 : 400) * barMs : days * 86_400_000,
          ahead: browser ? Infinity : hours ? 200 * barMs : 86_400_000,
          bars: browser
            ? () => k.recordedFootprint(market_, barMs, Date.now() - recorderSettings().days * 86_400_000, settings)
            : (from, to) => fetchFootprint(market_, barMs, from, to, settings, Math.ceil((to - from) / 86_400_000) + 1),
          tick: browser ? 0 : (recorded().get(market_) ?? 0),
          minutes: (from, to) => api.footprint(market_, from, to).then((a) => a.bars.map((b) => ({ at: b.at, levels: b.levels }))),
        },
        barMs,
        settings,
        (bars, grid, fitted, any) => {
          fpBars = bars;
          send({ t: 'footprint', id: sid, flat: flatten(bars), grid, fitted });
          setFpNone(!any);
          setFpLoading(false);
          setFpSince(bars.find((b) => b.levels.length > 0)?.time ?? null);
        },
      );
      createEffect(() => {
        const at = replayAt();
        if (at !== null) feed.moveTo(at);
      });
      onCleanup(feed.stop);
      return;
    }
    if (browserFootprint()) {
      // The history feed's footprint (up to 1000 bars a page, paged back) with this
      // browser's recorded trades filling what it lacks (see FlowHistoryFeed.pack).
      const from = Date.now() - recorderSettings().days * 86_400_000;
      let flowHistory = panelFlowFeeds.get(id);
      if (!flowHistory) {
        flowHistory = new FlowHistoryFeed({ seedForming: true });
        panelFlowFeeds.set(id, flowHistory);
      }
      let dropped = false;
      let by: number | undefined = warmFp?.by;
      let held = warmFp?.held ?? new Map<number, Levels>();
      /** When the rows held were last read: the live trades join them from here. */
      let readAt = warmHistory ? warmFp?.readAt : undefined;
      let busy = false;
      let again: boolean | null = null;
      if (warmHistory) setFpHistoryCovered(true);
      const pushMerged = () => {
        const recordedBars = [...held.values()].sort((a, b) => a.time - b.time);
        const packed = flowHistory.pack(recordedBars);
        setFpHistoryCovered(flowHistory.hasHistory());
        setFpHistoryFrom(flowHistory.isCapped() ? flowHistory.oldestTime() : null);
        fpBars = recordedBars;
        // The tape owns the feed's newest bar and what follows (the pack leaves that row out), so it joins
        // at that bar's open: a trade the feed's row held after this page asked is never counted twice.
        const joinAt = flowHistory.joinAt() ?? readAt;
        panelFpHeld.set(id, { drawing, by, readAt: joinAt, held, bars: recordedBars });
        if (packed.count > 0) {
          send(
            {
              t: 'footprintExt',
              id: sid,
              flat: packed.flat,
              keep: packed.keep,
              grid: settings.ticks > 0 ? (recorded().get(market_) ?? packed.grid) * settings.ticks : packed.grid,
              fitted: settings.ticks === 0,
              ...(joinAt ? { readAt: joinAt } : {}),
            },
            [packed.flat.buffer],
          );
          setFpNone(false);
          setFpSince(recordedBars.find((b) => b.levels.length > 0)?.time ?? Date.now() - barMs * packed.count);
        } else {
          flowHistory.forgetSent();
          send({ t: 'footprint', id: sid, flat: flatten(recordedBars), grid: packed.grid, fitted: settings.ticks === 0, ...(joinAt ? { readAt: joinAt } : {}) });
          setFpNone(recordedBars.length === 0);
        }
      };
      const load = async (full: boolean) => {
        if (busy) return void (again = (again ?? false) || full);
        busy = true;
        const askedAt = Date.now();
        const last = Math.max(from, ...held.keys());
        const [fp] = await Promise.all([
          k.recordedFootprint(market_, barMs, full ? from : last, settings, full ? undefined : by),
          flowHistory.ensure(market_, timeframe()),
        ]);
        busy = false;
        if (dropped) return;
        if (fp) {
          if (full) {
            by = fp.by;
            held = new Map();
          }
          for (const bar of fp.bars) held.set(bar.time, bar);
        }
        readAt = askedAt;
        pushMerged();
        setFpLoading(false);
        if (again !== null) {
          const next = again;
          again = null;
          void load(next);
        }
      };
      void load(!warmHistory);
      // Live trades go to the engine as they come (worker.ts): the recording is read again only
      // where it was backfilled, after a gap, or while it has given nothing yet.
      const off = k.onRecorded(market_, (full) => {
        if (full || held.size === 0) void load(true);
      });
      // A gap in the live trades: the feed's cached latest page is stale, and is read again.
      createEffect(
        on(
          tapeGap,
          () => {
            flowHistory.onGap();
            void load(true);
          },
          { defer: true },
        ),
      );
      // How far back the history must reach: the screen's left edge, and the start of every
      // session, TPO period and fixed-range profile drawn.
      const need = createMemo(() =>
        profileNeedBeforeMs({
          visibleFromMs: status().visibleFromMs,
          studies: props.panel.studies,
          hidden: props.panel.hidden,
          tpoSplit: split(),
          tpoFlow: tpoFlow(),
          // Only the profiles on screen or reaching into it: one drawn months back, off to the left, waits for a scroll.
          vprofiles: drawings()
            .filter((d) => d.kind === 'vprofile')
            .map((d) => d.points.map((p) => p.time)),
        }),
      );
      let paging = false;
      const pullOlder = () => {
        const from_ = need();
        if (paging || dropped || !orderflowInstrument(market_) || !flowHistory.needsOlder(from_)) return;
        paging = true;
        setFpHistoryLoading(true);
        void flowHistory
          .ensure(market_, timeframe(), from_, () => {
            if (!dropped) pushMerged();
          })
          .then((added) => {
            if (added && !dropped) pushMerged();
          })
          .finally(() => {
            paging = false;
            if (!dropped) setFpHistoryLoading(false);
          });
      };
      const histTimer = setInterval(pullOlder, 1500);
      // The bar the page opened in (or came back to after a gap) closes: the feed's row for it is whole by
      // then, and is read again so the tape lets go of the bar and the history takes it over (a bar left
      // as the tape heard it would stay short for the rest of the visit). `latestDue` is false inside a
      // failure's wait, so this reaches the feed once per bar, not once per tick.
      const closeTimer = setInterval(() => {
        if (!dropped && flowHistory.latestDue()) void load(false);
      }, 1000);
      createEffect(() => {
        need();
        pullOlder();
      });
      onCleanup(() => {
        dropped = true;
        off();
        clearInterval(closeTimer);
        setFpHistoryCovered(false);
        setFpHistoryLoading(false);
        setFpHistoryFrom(null);
        clearInterval(histTimer);
      });
      return;
    }
    // What the chart can show of it: a screenful of bars back from now, since
    // a chart of fifteen-minute bars covers a day in one screen and a chart of
    // minutes an afternoon.
    const to = Date.now();
    // Hours and days come from the history the server keeps: four hundred bars of
    // it. Shorter bars are minutes, which it keeps a month, and a week is plenty —
    // for a footprint; TPO profiles reach back further, as far as the month goes.
    const hours = fromHours(barMs);
    const days = flow ? 30 : Math.min(7, Math.max(1, Math.round((barMs * 400) / 86_400_000)));
    const from = hours ? to - (flow ? 1_000 : 400) * barMs : to - days * 86_400_000;
    let dropped = false;
    // The month a TPO chart reads is asked for once; after that only its last
    // day, folded into what is held.
    let held = new Map<number, Levels>();
    let shown: Levels[] = [];
    let grid = 0;
    let fitted = true;
    // Server-recorded history covers finished minutes/hours; live trades since the read
    // are folded in Rust via `push_trades` and joined via `set_trade_join(readAt)`.
    const tick = recorded().get(market_) ?? 0;
    let lastReadAt = 0;
    const historyJoinAt = (asked: number, bars: readonly Levels[]) => {
      const minFloor = Math.floor(asked / 60_000) * 60_000;
      const newestBar = bars.length > 0 ? bars[bars.length - 1]!.time : -Infinity;
      return hours || newestBar >= minFloor ? asked : minFloor;
    };
    const filled = flow ? null : k.filledOver(market_, barMs, settings, tick, () => draw(lastReadAt || undefined));
    const draw = (readAt?: number) => {
      if (dropped) return;
      let bars = shown;
      if (filled) bars = filled.over(bars, grid);
      fpBars = bars;
      let same = 0;
      if (grid === sentGrid && fitted === sentFitted) while (same < bars.length && same < sent.length && bars[same] === sent[same]) same += 1;
      const flat = flatten(bars.slice(same));
      send({ t: 'footprint', id: sid, flat, grid, fitted, keep: sentAt[same] ?? 0, ...(readAt ? { readAt } : {}) }, [flat.buffer]);
      sentAt.length = same + 1;
      for (let i = same; i < bars.length; i++) sentAt[i + 1] = sentAt[i]! + 4 + 3 * bars[i]!.levels.length;
      [sent, sentGrid, sentFitted] = [bars, grid, fitted];
    };
    let sent: Levels[] = [];
    let sentGrid = 0;
    let sentFitted = true;
    /** Where each sent bar starts in what the worker holds. */
    const sentAt = [0];
    // The rows' grouping the last whole load fitted: a refresh folds its few bars onto the same grid.
    let by = 0;
    const load = (span: number, asked = Date.now()) =>
      fetchFootprint(market_, barMs, span === days ? from : asked - span * 86_400_000, asked, settings, span).then(
        (fp) => {
          if (dropped) return;
          if ('by' in fp && typeof fp.by === 'number') by = fp.by;
          let bars = fp.bars;
          if (flow) {
            held = new Map([...held, ...bars.map((b) => [b.time, b] as const)]);
            bars = [...held.values()].sort((a, b) => a.time - b.time);
          }
          shown = bars;
          grid = fp.grid;
          fitted = fp.fitted;
          lastReadAt = Math.max(lastReadAt, historyJoinAt(asked, bars));
          draw(lastReadAt);
          setFpLoading(false);
        },
        () => setFpLoading(false),
      );
    void load(days);
    // A chart of minutes is brought up to date by its last two bars alone: the
    // days of minutes refetched and refolded every twenty seconds held the page
    // up for a quarter to three quarters of a second each time. The whole is
    // read again now and then, which also fits its grid afresh.
    let refreshes = 0;
    const recent = async (asked = Date.now()) => {
      const since = Math.floor(asked / barMs) * barMs - barMs;
      const answer = await api.footprint(market_, since, asked).catch(() => null);
      if (!answer || dropped || by === 0) return;
      const fresh = foldMinutes(answer.bars.map((b) => ({ at: b.at, levels: b.levels })), answer.tick > 0 ? answer.tick : grid / by, barMs, settings, by).bars;
      const kept = new Map(shown.map((b) => [b.time, b] as const));
      for (const bar of fresh) kept.set(bar.time, bar);
      shown = [...kept.values()].sort((a, b) => a.time - b.time);
      lastReadAt = Math.max(lastReadAt, historyJoinAt(asked, fresh));
      draw(lastReadAt);
    };
    const timer = setInterval(() => {
      refreshes += 1;
      if (!flow && !hours && by > 0 && refreshes % 30 !== 0) void recent();
      else void load(flow && !hours ? 1 : days);
    }, flow || hours ? 60_000 : 20_000);
    createEffect(on(tapeGap, () => void load(days), { defer: true }));
    onCleanup(() => {
      dropped = true;
      clearInterval(timer);
      filled?.stop();
    });
  });

  // ---------------------------------------------------------------- replay
  // Each step is asked for once the last has come back: a chart too slow for
  // the speed set falls behind it rather than queueing steps up.
  createEffect(() => {
    replayState();
    if (!replayPlaying() || !replaying()) return;
    const timer = setTimeout(() => send({ t: 'replayStep', id: sid, ms: replayStepMs() }), 1_000 / replaySpeed());
    onCleanup(() => clearTimeout(timer));
  });
  /** The steps shorter than the chart's bar that its base bars can show. */
  const replaySteps = () => {
    const base = replayState().base;
    const bar = tfMs(timeframe());
    return REPLAY_STEPS.filter((s) => base > 0 && s.ms >= base && s.ms < bar && s.ms % base === 0);
  };
  createEffect(() => {
    if (replayStepMs() !== 0 && !replaySteps().some((s) => s.ms === replayStepMs())) setReplayStepMs(0);
  });
  /** Where a replay stood when its bar was picked again: esc goes back there. */
  let replayWas: number | null = null;
  const pickReplayBar = () => {
    setTool('');
    setReplayPlaying(false);
    setReplayOpen(true);
    if (replayPicking()) return;
    replayWas = replayAt();
    // Every bar back on the chart, scrolled where it was, to pick from.
    if (replayWas !== null) send({ t: 'replayAt', id: sid, at: null, keepView: true });
    setReplayPicking(true);
  };
  const replayFrom = (x: number) => {
    setReplayPicking(false);
    replayWas = null;
    send({ t: 'replayPick', id: sid, x });
  };
  const cancelReplayPick = () => {
    setReplayPicking(false);
    if (replayWas !== null) send({ t: 'replayAt', id: sid, at: replayWas, keepView: true });
    else if (!replaying()) setReplayOpen(false);
    replayWas = null;
  };
  /** To the bars forming now; the controls stay for another go, unless `close`. */
  const replayToRealTime = (close: boolean) => {
    setReplayPlaying(false);
    setReplayPicking(false);
    if (replaying() || replayWas !== null) send({ t: 'replayAt', id: sid, at: null });
    replayWas = null;
    if (close) setReplayOpen(false);
  };
  /** Where the press that may pick a bar began: moved on from there, it was a pan. */
  let replayPress: { x: number; y: number } | null = null;

  // ---------------------------------------------------------------- alerts
  // The market's active alerts, drawn by the engine as levels. The style is
  // copied out: an alert's own is a store proxy, which a worker cannot be sent.
  createEffect(() => {
    const draft = alertDraft();
    const list = alertState.alerts
      .filter((a) => a.active && a.market === market() && (a.kind ?? 'price') === 'price')
      .map((a) => ({ id: a.id, price: a.price, style: { ...(draft?.id === a.id ? draft.style : a.style) } }));
    send({ t: 'alerts', id: sid, list });
  });
  // The add-alert button and an alert's label stay while the pointer is on
  // them, though the chart below has lost it by then.
  const [overClock, setOverClock] = createSignal<{ y: number; price: number } | null>(null);
  const [overAlert, setOverAlert] = createSignal<{ id: number; y: number } | null>(null);
  const axisX = () => legend()?.axisX ?? 0;
  // Not over an alert's line: its own label is there, with its own delete.
  // A ratio is no market an alert can watch: no clock on its axis.
  const clock = () => (isRatio(market()) || replayPicking() ? null : (overClock() ?? (tool() === '' && !legend()?.alert && !overAlert() ? (legend()?.cursor ?? null) : null)));
  /** The order system's entry line under the pointer, or under the TP / SL buttons the pointer is on. */
  const [overEntry, setOverEntry] = createSignal<{ id: number; y: number } | null>(null);
  const hoveredEntry = () => {
    const h = overEntry() ?? legend()?.live ?? null;
    const s = h && (liveShapes()[market()] ?? [])[-2_000_000 - h.id]?.style;
    return h && s?.live === 'entry' ? h : null;
  };
  /** A TP or SL dragged out of the entry line: where it is, and the price there. */
  const [exitDrag, setExitDrag] = createSignal<{ side: 'tp' | 'sl'; y: number; text: string } | null>(null);
  const dragging = () => exitDrag() !== null;
  const startExitDrag = (e: PointerEvent, side: 'tp' | 'sl', h: { id: number; y: number }) => {
    e.preventDefault();
    e.stopPropagation();
    const style = (liveShapes()[market()] ?? [])[-2_000_000 - h.id]?.style;
    const top = box.getBoundingClientRect().top;
    if (style) void import('../trade/live-drag').then((m) => m.dragExit({ side, from: h.y, style, top, priceAt: (y) => call('priceAt', { id: sid, y }), show: setExitDrag, done: () => setOverEntry(null) }));
  };
  const hoveredAlert = () => {
    const h = overAlert() ?? legend()?.alert ?? null;
    const a = h && alertState.alerts.find((x) => x.id === h.id && x.active);
    return a && h ? { alert: a, y: h.y } : null;
  };
  const addAlertAt = (level: number) => {
    const digits = digitsFor(market(), level);
    const rounded = Number(level.toFixed(digits));
    // The price it was set from says which way it is reached.
    createAlert(market(), 'crossing', rounded, null, price()?.price).then(
      (a) => toast({ tone: 'info', title: 'Alert created', body: titleOf(a) }, 4_000),
      (err) => toast({ tone: 'warn', title: 'Alert not created', body: errorText(err) }),
    );
  };

  const local = (e: MouseEvent) => {
    const r = box.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  const [pointerX, setPointerX] = createSignal(0);
  const [matrixPin, setMatrixPin] = createSignal(false);
  const [matrix, setMatrix] = createSignal<{ data: HeatmapMatrix; x: number; y: number } | null>(null);
  const [fpDetail, setFpDetail] = createSignal<{ data: FootprintDetail; x: number; y: number } | null>(null);
  const hasHeatmap = () => props.panel.studies.split(',').some((s) => s.startsWith('liqheat') || s.startsWith('bookheat') || s.startsWith('optheat'));
  const activeHeatmapSpec = () => {
    const hidden = new Set(props.panel.hidden.split(',').filter(Boolean));
    const list = props.panel.studies.split(',').filter((s) => s && !hidden.has(s));
    const book = list.find((s) => s.startsWith('bookheat'));
    if (book) return { kind: 'bookheat' as const, params: book.split(':').slice(1).map(Number) };
    const liq = list.find((s) => s.startsWith('liqheat'));
    if (liq) return { kind: 'liqheat' as const, params: liq.split(':').slice(1).map(Number) };
    return null;
  };
  const activeHeatmapLayer = () => {
    const hidden = new Set(props.panel.hidden.split(',').filter(Boolean));
    const list = props.panel.studies.split(',').filter((s) => s && !hidden.has(s));
    const parse = (prefix: 'bookheat' | 'optheat' | 'liqheat') => {
      const s = list.find((item) => item.startsWith(prefix));
      if (!s) return null;
      const params = s.split(':').slice(1).map(Number);
      if (prefix !== 'optheat' && Math.round(params[7] ?? 0) === 2) return null;
      const magOn =
        prefix === 'bookheat' ? (params[13] ?? 1) === 1 : prefix === 'optheat' ? Math.round(params[7] ?? 0) !== 0 : (params[11] ?? 1) === 1;
      return { kind: prefix, rawId: s, params, magOn };
    };
    const all = [parse('bookheat'), parse('optheat'), parse('liqheat')].filter((x): x is NonNullable<typeof x> => x !== null);
    return all.find((x) => x.magOn) ?? all[0] ?? null;
  };
  const magnifierOn = () => activeHeatmapLayer()?.magOn ?? false;
  createEffect(() => {
    if (!activeHeatmapLayer()) {
      setMatrix(null);
      setMatrixPin(false);
    }
  });
  const magnifierCellValues = () => {
    const spec = activeHeatmapLayer();
    if (!spec || spec.kind === 'optheat') return true;
    const idx = spec.kind === 'bookheat' ? 12 : 10;
    return (spec.params[idx] ?? 1) === 1;
  };
  const magnifierUnit = () => {
    const spec = activeHeatmapLayer();
    if (!spec || spec.kind !== 'bookheat') return 'usd';
    return Math.round(spec.params[9] ?? 0) === 0 ? 'usd' : 'coin';
  };
  const magnifierSize = () => {
    const spec = activeHeatmapLayer();
    if (!spec) return 'md';
    const idx = spec.kind === 'bookheat' ? 14 : spec.kind === 'optheat' ? 13 : 12;
    return (['sm', 'md', 'lg', 'xl'] as const)[Math.round(spec.params[idx] ?? 1)] ?? 'md';
  };
  /** Live order book feed for the liquidity heatmap's right-edge profile (Auto or Live book) and its live tape. */
  const bookLiveWanted = createMemo(() => {
    if (props.training || isRatio(market()) || isIdxMarket(market())) return false;
    const spec = activeHeatmapSpec();
    if (!spec || spec.kind !== 'bookheat') return false;
    const at = (i: number, d: number) => (Number.isFinite(spec.params[i]) ? spec.params[i]! : d);
    const profileOn = Math.round(at(3, 1)) !== 0;
    const show = Math.round(at(7, 0));
    const source = Math.round(at(16, 0));
    const forProfile = profileOn && show !== 1 && source !== 2;
    const forTape = show !== 2 && Math.round(at(22, 1)) === 1;
    return forProfile || forTape;
  });
  let liveBookMarket = '';
  createEffect(() => {
    const m = market();
    const want = bookLiveWanted();
    if (!want || !m) {
      if (liveBookMarket) {
        liveBookMarket = '';
        send({ t: 'liveBook', id: sid, tick: 0, reach: 0, flat: new Float64Array() });
      }
      return;
    }
    if (liveBookMarket && liveBookMarket !== m) {
      send({ t: 'liveBook', id: sid, tick: 0, reach: 0, flat: new Float64Array() });
    }
    liveBookMarket = m;
    let dead = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    let release: (() => void) | undefined;
    void import('../lib/orderflow').then(({ holdFlow, releaseFlow }) => {
      if (dead) return;
      const flow = holdFlow(m);
      release = () => releaseFlow(flow);
      let lastVer = -1;
      const push = () => {
        if (dead || !flow.book.synced || flow.version === lastVer) return;
        const bids = flow.book.bids;
        const asks = flow.book.asks;
        if (bids.size === 0 && asks.size === 0) return;
        lastVer = flow.version;
        const buf = new Float64Array((bids.size + asks.size) * 2);
        let i = 0;
        for (const side of [bids, asks]) {
          for (const [p, q] of side) {
            if (!(p > 0 && q > 0)) continue;
            buf[i++] = p;
            buf[i++] = q;
          }
        }
        if (i === 0) return;
        const flat = i === buf.length ? buf : buf.slice(0, i);
        const reach = flow.book.reach();
        const tick = flow.tick() || untrack(marketTick);
        send({ t: 'liveBook', id: sid, tick, reach, flat }, [flat.buffer]);
      };
      push();
      timer = setInterval(push, 350);
    });
    onCleanup(() => {
      dead = true;
      if (timer !== undefined) clearInterval(timer);
      release?.();
    });
  });
  const onAltD = (e: KeyboardEvent) => {
    if (e.altKey && (e.key === 'd' || e.key === 'D') && props.panel.footprintCard !== false) {
      e.preventDefault();
      setMatrixPin((v) => {
        if (v) {
          setMatrix(null);
          setFpDetail(null);
        }
        return !v;
      });
    }
  };
  onMount(() => window.addEventListener('keydown', onAltD));
  onCleanup(() => window.removeEventListener('keydown', onAltD));
  const hasBookWalls = () => {
    if (props.training || isRatio(market()) || isIdxMarket(market())) return false;
    const hidden = new Set(splitList(props.panel.hidden));
    return splitList(props.panel.studies).some((s) => {
      if (hidden.has(s)) return false;
      const [kind, ...rest] = s.split(':');
      if (kind !== 'bookheat' && kind !== 'cgbookheat') return false;
      const w = Number(rest[4]);
      return !Number.isFinite(w) || Math.round(w) !== 0;
    });
  };
  const syncWalls = () => {
    if (!hasBookWalls()) {
      clearWallFeed(sid);
      return;
    }
    const m = market();
    void call('bookWalls', { id: sid })
      .then((res) => {
        if (res && m === market() && hasBookWalls()) {
          const src = status().bookSource;
          const snap: BookWallsSnapshot = src && !res.bookSource ? { ...res, bookSource: src } : res;
          setWallFeed({ panelId: sid, market: m, ...snap });
        }
      })
      .catch(() => {});
  };
  createEffect(() => {
    market();
    if (hasBookWalls()) syncWalls();
    else clearWallFeed(sid);
  });
  onMount(() => {
    const t = setInterval(syncWalls, 1000);
    onCleanup(() => {
      clearInterval(t);
      clearWallFeed(sid);
    });
  });
  createEffect(() => {
    const req = wallPickReq();
    if (!req || !hasBookWalls()) return;
    // A wall row picked on another market's DOM is not this chart's to select.
    if (symbolOf(req.market) !== symbolOf(market())) return;
    void call('selectWall', { id: sid, price: req.price, side: req.side })
      .then(() => syncWalls())
      .catch(() => {});
  });
  let matrixReq = 0;
  const pollMatrix = (x: number, y: number, show: boolean) => {
    if (!show) {
      if (matrix()) setMatrix(null);
      if (fpDetail()) setFpDetail(null);
      return;
    }
    const req = ++matrixReq;
    if (hasHeatmap()) {
      void call('heatmapMatrix', { id: sid, x, y })
        .then((res) => {
          if (req === matrixReq) setMatrix(res ? { data: res, x, y } : null);
        })
        .catch(() => {});
    }
    if (footprintOn()) {
      // Off the bar's cells the card goes: a pointer beside or past the bars reads nothing.
      void call('footprintDetail', { id: sid, x, y })
        .then((res) => {
          if (req === matrixReq) setFpDetail(res ? { data: res, x, y } : null);
        })
        .catch(() => {});
    }
  };
  const pointer = (kind: PointerKind, e: MouseEvent) => {
    const p = local(e);
    const touch = 'pointerType' in e && (e as PointerEvent).pointerType === 'touch';
    send({ t: 'pointer', id: sid, kind, x: p.x, y: p.y, button: e.button, shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, touch });
  };

  // ---- hold: one finger kept still is the crosshair, as in TradingView's app.
  // A press pans a phone's chart, so the crosshair cannot be what a press
  // gives; the engine is told when a finger has stayed put, and decides what
  // a hold means where it is (the crosshair, an alert taken, a tool aiming).
  let holdTimer: ReturnType<typeof setTimeout> | undefined;
  let holdFrom: { x: number; y: number } | null = null;
  /** The finger lifted was a hold: its crosshair stays to be read, so the
   *  pointerleave that follows a lifted finger is not passed on. */
  let keepCrosshair = false;
  /** The last press was a finger's: the long press that would open the
   *  browser's menu is a hold here instead. */
  let fingerLast = false;
  const dropHold = () => {
    clearTimeout(holdTimer);
    holdTimer = undefined;
    holdFrom = null;
  };

  // ---- pinch: two fingers zoom time about the point between them, and carry
  // the chart along with that point. The engine hears it in the wheel's own
  // language — it knows nothing of fingers, and a pinch is a zoom with a
  // middle. `exp(-dy * 0.002)` is the factor a wheel zooms by, so a spread
  // that grew by `scale` is the `dy` that would have done the same.
  const fingers = new Map<number, { x: number; y: number }>();
  /** The spread and middle as last seen, while two fingers are down. */
  let pinch: { spread: number; x: number } | null = null;
  /** Fingers left over from a pinch: they lift before one of them pans again. */
  let spent = false;
  const between = () => {
    const [a, b] = [...fingers.values()];
    return a && b ? { spread: Math.hypot(a.x - b.x, a.y - b.y), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 } : null;
  };

  // The training chart's card over a marked candle: made again when the pointer
  // reaches another candle, not with each frame's legend.
  const hoverTime = createMemo(() => (props.training && legend()?.cursor ? legend()!.time : null));
  const trainingCard = createMemo(() => {
    const t = hoverTime();
    return t === null ? null : props.training!.hover(t);
  });
  // Under the journal or training, or behind a maximized chart, a workspace chart keeps its market live and draws nothing until it is seen again.
  const paused = createMemo(() => !props.training && (covered() || behindMaximized(id)));
  createEffect(on(paused, (p) => chart.created && send({ t: 'visible', id: sid, value: !p }), { defer: true }));
  onMount(() => {
    box.prepend(chart.gl, chart.text, chart.feed);
    const rect = box.getBoundingClientRect();
    if (chart.created) {
      send({ t: 'visible', id: sid, value: !paused() });
      send({ t: 'resize', id: sid, width: rect.width, height: rect.height, dpr: devicePixelRatio });
    } else {
      try {
        const gl = chart.gl.transferControlToOffscreen();
        const text = chart.text.transferControlToOffscreen();
        const feed = chart.feed.transferControlToOffscreen();
        send({ t: 'create', id: sid, gl, text, feed, width: rect.width, height: rect.height, dpr: devicePixelRatio, flat: forceFlatRenderer() }, [gl, text, feed]);
        chart.created = true;
        if (paused()) send({ t: 'visible', id: sid, value: false });
      } catch (e) {
        setStatus((s) => ({ ...s, loading: false, error: `this browser cannot draw off the main thread (${errorText(e)})` }));
      }
    }
    const observer = new ResizeObserver((entries) => {
      // The box's layout size, not its on-screen rect: a panel gliding into its new slot after a
      // swap is scaled from the old slot's size (workspace/drag.ts), the rect says that size, and
      // nothing observes the scale ending — the canvas would stay drawn for the old slot.
      const size = entries[entries.length - 1]?.borderBoxSize?.[0];
      const r = size ? { width: size.inlineSize, height: size.blockSize } : box.getBoundingClientRect();
      send({ t: 'resize', id: sid, width: r.width, height: r.height, dpr: devicePixelRatio });
    });
    observer.observe(box);
    /**
     * CoinGlass Legend-style smooth zoom: accumulates wheel deltas into a pending buffer
     * and eases them out with a frame-rate-independent exponential decay (`tau = 70ms`),
     * anchored at the cursor. Supports `ctrlKey` pinch-to-zoom and `shiftKey` horizontal pan.
     */
    const glide = { x: 0, y: 0, dx: 0, dy: 0, lastTs: 0, frame: 0 };
    const glideStep = (now: number) => {
      const dt = glide.lastTs > 0 ? Math.min(50, Math.max(1, now - glide.lastTs)) : 16.67;
      glide.lastTs = now;
      const alpha = 1 - Math.exp(-dt / ZOOM_TAU_MS);
      const take = (v: number) => (Math.abs(v) < 0.5 ? v : v * alpha);
      const [dx, dy] = [take(glide.dx), take(glide.dy)];
      glide.dx -= dx;
      glide.dy -= dy;
      if (dx !== 0 || dy !== 0) {
        send({ t: 'wheel', id: sid, x: glide.x, y: glide.y, dx, dy });
      }
      if (glide.dx !== 0 || glide.dy !== 0) {
        glide.frame = requestAnimationFrame(glideStep);
      } else {
        glide.frame = 0;
        glide.lastTs = 0;
      }
    };
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const p = local(e);
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? box.clientHeight : 1;
      let dx = e.deltaX * unit;
      let dy = e.deltaY * unit;
      if (e.ctrlKey) {
        // Trackpad pinch-to-zoom uses Legend's faster pinchZoomSpeed (0.01 vs 0.0015).
        dy *= 0.01 / 0.0015;
        dx = 0;
      } else if (e.shiftKey && Math.abs(dx) <= Math.abs(dy)) {
        dx = dy;
        dy = 0;
      }
      if (!smoothZoom()) {
        send({ t: 'wheel', id: sid, x: p.x, y: p.y, dx, dy });
        return;
      }
      const clamp = (v: number) => Math.max(-WHEEL_PENDING_CAP, Math.min(WHEEL_PENDING_CAP, v));
      Object.assign(glide, {
        x: p.x,
        y: p.y,
        dx: clamp(glide.dx + dx),
        dy: clamp(glide.dy + dy),
      });
      if (glide.frame === 0) {
        glide.lastTs = performance.now();
        glide.frame = requestAnimationFrame(glideStep);
      }
    };
    box.addEventListener('wheel', onWheel, { passive: false });
    // `?liqdemo=30` invents thirty liquidations a minute, for judging the feed.
    if (demoRate() > 0) send({ t: 'demoLiquidations', id: sid, perMinute: demoRate() });
    chartControllers.set(id, {
      key: (key) => {
        if (key === 'Escape' && replayPicking()) {
          cancelReplayPick();
          return Promise.resolve(true);
        }
        return call('key', { id: sid, key });
      },
      tool: (kind) => {
        if (offline() === null) setTool(tool() === kind ? '' : kind);
      },
      resetView: () => send({ t: 'resetView', id: sid }),
      showRange: (days) => send({ t: 'range', id: sid, days }),
      undo,
      redo,
      capture,
      offline,
      canUndo: () => (moved(), history.canUndo),
      canRedo: () => (moved(), history.canRedo),
      selected,
      deleteSelected: () => {
        const s = selected();
        if (s !== null) void deleteDrawing(s);
      },
      drawingCount: () => drawings().length,
      clearDrawings: () => void clearDrawings(),
      id,
      drawings,
      selectDrawing: setSelected,
      restyleDrawing: (drawingId, patch) => {
        const d = drawings().find((x) => x.id === drawingId);
        if (d) void changeDrawing(drawingId, { style: { ...d.style, ...patch } });
      },
      cloneDrawing: (drawingId) => {
        const d = drawings().find((x) => x.id === drawingId);
        if (d) void saveDrawing({ kind: d.kind, points: d.points, label: d.label, style: d.style, timeframe: d.timeframe });
      },
      removeDrawing: (drawingId) => void deleteDrawing(drawingId),
    });
    setControllersChanged((n) => n + 1);
    onCleanup(() => {
      observer.disconnect();
      box.removeEventListener('wheel', onWheel);
      cancelAnimationFrame(glide.frame);
      chartControllers.delete(id);
      setControllersChanged((n) => n + 1);
      // A tab or open workspace switched away keeps its chart; a closed panel frees it.
      if (id in doc.panels || isPanelInOpenWorkspaces(id)) {
        releaseChart(id, true);
      } else {
        disposePanel(id);
      }
    });
  });

  // The candles are the TPO brackets. A weekly split of 15-minute brackets is
  // 672 a profile, so a TPO chart opens with enough for a run of profiles.
  let marketSends = 0;
  const sendMarket = () => {
    marketSends += 1;
    const s = split();
    const perProfile = s ? Math.round(tfMs(s) / tfMs(timeframe())) : 0;
    send({ t: 'market', id: sid, market: market(), timeframe: timeframe(), bars: s ? Math.min(Math.max(perProfile * 8, 1_500), 6_000) : undefined });
  };
  createEffect(sendMarket);
  // Should that run be lost — an error anywhere in the same update ends the
  // rest of it — the chart would keep the last market's bars under this one's
  // name, as an iPhone showed. The engine says which market it holds: a chart
  // that does not follow is told again.
  const follow = setInterval(() => {
    const s = status();
    if (s.market && !s.loading && (s.market !== market() || s.timeframe !== timeframe())) untrack(sendMarket);
  }, 2_000);
  onCleanup(() => clearInterval(follow));
  const [tick, setTick] = createSignal(0);
  const [ping, setPing] = createSignal('ping…');
  if (DEBUG) {
    const timer = setInterval(() => setTick((n) => n + 1), 1_000);
    // Whether the worker hears this page at all: an answer, or none within a second and a half.
    const pinger = setInterval(() => {
      let answered = false;
      const sentAt = Date.now();
      call('ping', { id: sid }).then(
        (r) => {
          answered = true;
          setPing(`ping ${Date.now() - sentAt}ms · worker ${r.worker} up ${r.up}s · got ${r.got} · asked ${r.asked ?? '–'} · slots ${r.slots} · ${debugClient()} · canvases ${document.querySelectorAll('canvas').length}`);
        },
        (e) => setPing(`ping failed: ${errorText(e)}`),
      );
      setTimeout(() => !answered && setPing(`ping LOST (${new Date().toLocaleTimeString()})`), 1_500);
    }, 2_000);
    onCleanup(() => {
      clearInterval(timer);
      clearInterval(pinger);
    });
  }
  // The liquidation feed follows this ticker on every exchange that lists it.
  createEffect(() => {
    const m = market();
    let current = true;
    onCleanup(() => {
      current = false;
    });
    const post = (products: readonly Product[] | null) => {
      // A ratio has no ticker of its own whose liquidations could be followed.
      if (current) send({ t: 'liquidationMarkets', id: sid, markets: isRatio(m) ? [] : liquidationVenues(m, products).flatMap((v) => (v.market ? [v.market] : [])) });
    };
    catalog().then(
      (c) => post(c.products),
      () => post(null),
    );
  });
  // The Liquidations layer is on: neither removed from this chart nor hidden, here or on this interval.
  const liquidationsOn = createMemo(
    () => !splitList(props.panel.removed).includes('liquidations') && ![...splitList(props.panel.hidden), ...offOn(props.panel, timeframe())].includes('liquidations'),
  );
  // Its sound, while it is on: the module decides whether sounds are wanted at all.
  createEffect(() => {
    if (props.training || !liquidationsOn()) return;
    const m = market();
    if (isRatio(m) || isIdxMarket(m)) return;
    const off = import('../lib/liquidation-sound').then((l) => l.soundIndicator(m));
    onCleanup(() => void off.then((f) => f()).catch(() => {}));
  });
  createEffect(() => send({ t: 'studies', id: sid, value: props.panel.studies }));
  // The reader's formulas on it, with their text: again when one is edited.
  createEffect(() => send({ t: 'formulas', id: sid, value: formulaRuns(props.panel.studies) }));
  // The long EMA is no longer a layer: an EMA study of 200 draws it where it is wanted, so the engine's own stays off.
  // Hidden: what the reader switched off, and what is switched off on this interval.
  createEffect(() => send({ t: 'hidden', id: sid, value: [props.panel.hidden, 'ema200', ...offOn(props.panel, timeframe())].filter(Boolean).join(',') }));
  // The line chart and custom bar styles ride with the styles: `price/line` draws the existing line chart, while `price/style` activates the 17 extended chart types.
  createEffect(() => {
    const code = customStyleCode();
    const accent = doc.theme.line ?? '#2962ff';
    send({
      t: 'studyStyles',
      id: sid,
      value: [
        serializeStyles(props.panel.studyStyles),
        lineOn() ? `price/line=${accent},2` : '',
        code > 0 ? `price/style=${code};price/accent=${accent},2` : '',
        candleStyles(doc.theme),
      ]
        .filter(Boolean)
        .join(';'),
    });
  });
  createEffect(() => send({ t: 'log', id: sid, value: props.panel.log }));
  createEffect(() => send({ t: 'tpo', id: sid, value: split() ?? '' }));
  createEffect(() => send({ t: 'tpoSettings', id: sid, value: serializeTpo(props.panel.tpoSettings) }));
  createEffect(() => send({ t: 'tpoEdits', id: sid, value: props.panel.tpoEdits ?? '' }));
  const tpoEdit = (change: (raw: string, h: TpoHover) => string, h: TpoHover) => {
    patchPanel(id, { tpoEdits: change(props.panel.tpoEdits ?? '', h) });
    setMenu(null);
  };
  const tpoSet = (key: string, value: string) => patchPanel(id, { tpoSettings: withTpoValue(props.panel.tpoSettings, key, value) });
  const tpoOn = (key: string) => tpoValue(props.panel.tpoSettings, key) === '1';
  createEffect(() => send({ t: 'paneWeights', id: sid, value: props.panel.paneWeights }));
  createEffect(() => send({ t: 'pctApart', id: sid, value: props.panel.pctApart === true }));
  createEffect(() => send({ t: 'footprintShown', id: sid, value: footprintOn() }));
  // The mode and what else a column carries, as the engine reads them.
  createEffect(() =>
    send({
      t: 'footprintOptions',
      id: sid,
      value: [
        props.panel.footprintMode,
        props.panel.footprintValueArea,
        props.panel.footprintStats,
        props.panel.footprintProfile,
        props.panel.footprintStatsRow ?? '',
        props.panel.footprintSignals !== false,
        props.panel.footprintNakedPoc ?? false,
        props.panel.footprintSignalKinds ?? 23,
      ]
        .map((v) => (v === true ? '1' : v === false ? '0' : v))
        .join(';'),
    }),
  );
  createEffect(() =>
    send({
      t: 'footprintConfig',
      id: sid,
      value: withFootprintUnit(props.panel.footprintConfig, props.panel.footprintUnit),
    }),
  );
  // A layout saved while the toolbar changed only `footprintUnit` still names the old unit in the
  // config, which the settings dialog reads: bring it to the one setting.
  createEffect(() => {
    const raw = props.panel.footprintConfig;
    if (!raw) return;
    const synced = withFootprintUnit(raw, props.panel.footprintUnit);
    if (synced !== raw) patchPanel(id, { footprintConfig: synced });
  });
  createEffect(() => send({ t: 'tool', id: sid, value: offline() === null ? engineKind(tool()) : '', style: tool() ? defaultStyle(tool()) : {} }));
  createEffect(() => send({ t: 'magnet', id: sid, value: magnet() }));
  createEffect(() => send({ t: 'selected', id: sid, value: selected() }));
  // Every timeframe shows the market's drawings, bar those hidden on this one,
  // and a pattern the Signal panel opened here, locked so the pointer passes through.
  createEffect(() => {
    const tf = timeframe();
    const p = pattern();
    send({
      t: 'drawings',
      id: sid,
      list: [
        ...drawings()
          .filter((d) => visibleOn(d.style, tf) && !d.style.hidden)
          .map((d) => ({ id: d.id, kind: d.kind, points: d.points, label: d.label, style: d.style, timeframe: d.timeframe })),
        ...(p ? patternParts(p).map((d, i) => ({ id: -1_000_000 - i, ...d, style: { ...d.style, locked: true } })) : []),
        ...(traded()?.parts ?? []).map((d, i) => ({ id: -3_000_000 - i, ...d, style: { ...d.style, locked: true } })),
        // The order system's lines that a drag acts on stay unlocked (`live`); the rest the pointer passes through.
        ...(props.training?.overlay() ?? liveShapes()[market()] ?? []).map((d, i) => ({ id: -2_000_000 - i, ...d, style: { ...d.style, locked: !d.style.live } })),
      ],
    });
  });

  // ---------------------------------------------------------------- a pattern shown

  /** The Signal panel's pattern, on this chart when it is on that market's candles. */
  const pattern = () => {
    const p = shownPattern();
    return p && p.market === market() && chartKind() === 'candles' ? p : null;
  };
  // Brought into view once its market's bars of its length are in: from a
  // little before the first drive to now.
  let framed: ShownPattern | null = null;
  createEffect(() => {
    const p = pattern();
    const s = status();
    if (!p || p === framed || s.loading || s.bars === 0 || s.market !== p.market || s.timeframe !== (p.timeframe ?? '4h')) return;
    framed = p;
    showRange((Date.now() - p.drives[0]!.at) / 86_400_000 + 2);
  });
  // Leaving its market closes it: coming back later is not asking for it again.
  createEffect(
    on(market, (m, prev) => {
      const p = untrack(shownPattern);
      if (p && prev === p.market && m !== p.market) setShownPattern(null);
    }, { defer: true }),
  );
  /** The pattern's line and circles saved as this chart's own drawings. */
  const keepPattern = (p: ShownPattern) => {
    setShownPattern(null);
    void (async () => {
      for (const part of patternParts(p)) await saveDrawing(part);
    })();
  };

  // ---------------------------------------------------------------- the strategy tester

  /** The rule builder, the settings, the report's working and the live backtest: loaded with the first tester. */
  type Kit = typeof import('../lib/backtest') & typeof import('../lib/backtest-live');
  const [btKit, setBtKit] = createSignal<Kit | null>(null);
  const loadKit = () =>
    Promise.all([import('../lib/backtest'), import('../lib/backtest-live')]).then(([a, b]) => {
      const k: Kit = { ...a, ...b };
      setBtKit(k);
      return k;
    });
  createEffect(() => {
    if (!props.training && props.panel.backtest !== undefined && !btKit()) void loadKit().catch(() => undefined);
  });
  /** The tester's state, every value checked, where it has been opened on this chart. */
  const tester = createMemo((): BacktestState | null => {
    const k = btKit();
    return k && !props.training && props.panel.backtest !== undefined ? k.readBacktest(props.panel.backtest) : null;
  });
  const [backtest, setBacktest] = createSignal<BacktestResult | null>(null);
  const patchTester = (patch: Partial<BacktestState>) => {
    const k = btKit();
    if (k) patchPanel(id, { backtest: { ...(tester() ?? k.defaultBacktest()), ...patch } });
  };
  const toggleTester = () => {
    void loadKit().then((k) => {
      const t = tester();
      patchPanel(id, { backtest: t ? { ...t, open: !t.open } : k.defaultBacktest() });
    });
  };
  // What the worker backtests: run while the tester is open, or its notices are on.
  const strategyRun = createMemo<StrategyRun | null>(
    () => {
      const t = tester();
      const k = btKit();
      return t && k && (t.open || t.alerts) ? k.runOf(t, market(), t.source === 'script' && t.script ? formulaOf(t.script) : undefined) : null;
    },
    null,
    { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) },
  );
  /** The backtest run as the chart's bars change, while there is a strategy to run. */
  let live: import('../lib/backtest-live').LiveBacktest | null = null;
  createEffect(() => {
    const run = strategyRun();
    const k = btKit();
    if (!run || !k) {
      live?.dispose();
      live = null;
      setBacktest(null);
      return;
    }
    live ??= new k.LiveBacktest(sid, (r) => {
      setBacktest(r);
      noteOrders(r);
    });
    live.set(run);
  });
  onCleanup(() => {
    live?.dispose();
    live = null;
  });
  // A stretch longer than the chart holds: older bars read in behind them.
  let depthAsked = '';
  createEffect(() => {
    const t = tester();
    const st = status();
    const { days, since } = t?.settings ?? { days: 0, since: 0 };
    if (!t || !(t.open || t.alerts) || (days === 0 && since === 0) || st.loading || st.exhausted) return;
    // The whole history: as much as there is, to a run's most.
    const span = since > 0 ? Date.now() - since : days * 86_400_000;
    const need = days < 0 && since === 0 ? 100_000 : Math.min(100_000, Math.ceil(span / tfMs(timeframe())) + 300);
    const key = `${market()}|${timeframe()}|${need}`;
    if (st.bars >= need || key === depthAsked) return;
    depthAsked = key;
    send({ t: 'depth', id: sid, bars: need });
  });
  /** The newest closed bar the last report was of: a notice for an order only as a new one closes. */
  let noticedBar = '';
  function noteOrders(v: BacktestResult | null): void {
    const k = untrack(btKit);
    if (!k || !v) return;
    // Followed with notices off too: the first bar to close once they are on says its order.
    const n = k.orderNotice(v, noticedBar);
    noticedBar = n.seen;
    if (!n.what || !untrack(tester)?.alerts) return;
    toast({ tone: 'info', title: n.title, body: n.what });
    if (typeof Notification !== 'undefined' && Notification.permission === 'granted' && document.visibilityState !== 'visible') {
      try {
        new Notification(n.title, { body: n.what, tag: `muara-bt-${id}` });
      } catch {
        // A phone's browser may take notices from a service worker alone: the toast said it.
      }
    }
  }

  /** Beside the chart where the reader put it there, and never on a phone. */
  const testerBeside = () => tester()?.dock === 'right' && !mobile();
  const testerView = () => (
          <StrategyTester
            sid={sid}
            state={tester()!}
            result={backtest()}
            run={strategyRun()}
            beside={testerBeside()}
            data={() => live?.data() ?? null}
            market={market()}
            timeframe={timeframe()}
            bars={status().bars}
            loading={status().loading}
            exhausted={status().exhausted}
            precision={price()?.precision ?? 2}
            onChange={patchTester}
            onClose={() => patchTester({ open: false })}
            onShowSpan={(from, to) => send({ t: 'span', id: sid, from, to })}
            onOpenMarket={(m) => setPanelMarket(id, m)}
          />
  );

  // ---------------------------------------------------------------- journal trades shown

  /** The journal's trades drawn where they went, on this chart when it is on their market's candles. */
  const traded = () => {
    const s = shownTrades();
    return s && !props.training && s.market === market() && chartKind() === 'candles' ? s : null;
  };
  // Brought into view once its market's bars of their length are in: from the first entry to the last close.
  let framedTrades: ShownTrades | null = null;
  // A bar the footprint panel asked for: brought to the middle, forty bars either side.
  createEffect(
    on(
      barJump,
      (j) => {
        if (!j || j.panelId !== props.panel.id) return;
        const bar = tfMs(timeframe());
        send({ t: 'span', id: sid, from: j.time - 40 * bar, to: j.time + 40 * bar });
      },
      { defer: true },
    ),
  );
  createEffect(() => {
    const s = traded();
    const st = status();
    // On the bars of the length the chart is at: the one asked for, unless the chart could not take it.
    if (!s || s === framedTrades || st.loading || st.bars === 0 || st.market !== s.market || st.timeframe !== timeframe()) return;
    framedTrades = s;
    send({ t: 'span', id: sid, from: s.from, to: s.to });
  });
  createEffect(
    on(market, (m, prev) => {
      const s = untrack(shownTrades);
      if (s && prev === s.market && m !== s.market) setShownTrades(null);
    }, { defer: true }),
  );
  // A heatmap's settings left open still hold the old symbol's amounts, and would write them back.
  createEffect(
    on(market, (m, prev) => {
      const e = untrack(studyEditing);
      if (m !== prev && e?.panelId === id && /^(bookheat|liqheat)\b/.test(e.id)) setStudyEditing(null);
    }, { defer: true }),
  );
  /** Saved as this chart's own drawings: pictures of the trades, which the journal does not take for new ones. */
  const keepTrades = (s: ShownTrades) => {
    setShownTrades(null);
    void (async () => {
      for (const part of s.parts) await saveDrawing(part);
    })();
  };

  // ---------------------------------------------------------------- drawings

  let drawingsRequest = 0;
  async function loadDrawings(): Promise<void> {
    const req = ++drawingsRequest;
    try {
      const res = await api.drawings(market(), timeframe(), chartKind());
      if (req !== drawingsRequest) return;
      batch(() => {
        // One still on its way to the server stays: read as gone, its answer would delete it.
        setDrawings((list) => [...res.drawings, ...list.filter((d) => d.id < 0)]);
        setOffline(null);
      });
    } catch (e) {
      if (req !== drawingsRequest) return;
      batch(() => {
        setDrawings([]);
        setOffline(errorText(e));
      });
    }
  }

  // A tool armed on one chart must not start drawing on the next. Drawings
  // belong to the workspace, the market and the chart — candles or TPO — so a
  // new timeframe keeps them without a refetch, and switching to TPO or to
  // another workspace reads its own.
  createEffect(
    on([market, timeframe, chartKind, workspaceScope], ([m, , kind, ws], prev) => {
      batch(() => {
        setTool('');
        setSelected(null);
        setDrawError(null);
        setEditing(null);
      });
      if (!prev || prev[0] !== m || prev[2] !== kind || prev[3] !== ws) {
        // Steps are about this chart's drawings.
        setDrawings([]);
        history.reset();
        void loadDrawings();
      }
    }),
  );
  // Changed on another chart of this market, or from the journal.
  createEffect(
    on(
      drawingsChanged,
      (c) => {
        if (!c || c.from === id || c.market !== market() || chartKind() === 'training' || (c.chart && c.chart !== chartKind())) return;
        const { saved, gone } = c;
        if (saved) setDrawings((list) => (list.some((d) => d.id === saved.id) ? list.map((d) => (d.id === saved.id ? saved : d)) : [...list, saved]));
        else if (gone !== undefined) setDrawings((list) => list.filter((d) => d.id !== gone));
        else void loadDrawings();
      },
      { defer: true },
    ),
  );
  // Deleted on another chart from under this one: nothing left to select or edit.
  createEffect(() => {
    const list = drawings();
    untrack(() => {
      const [s, e] = [selected(), editing()];
      if (s !== null && s >= 0 && !list.some((d) => d.id === s)) setSelected(null);
      if (e !== null && !list.some((d) => d.id === e)) setEditing(null);
    });
  });
  /** Tells the other charts of this market. A training chart has none. */
  const tellCharts = (m: string, kind: ChartKind, news: { saved?: Drawing; gone?: number }) => {
    if (kind !== 'training') setDrawingsChanged({ market: m, chart: kind, from: id, ...news });
  };

  /* Every change is applied here first and sent afterwards, so a drawing appears
     under the pointer the moment it is placed rather than a round trip later. A
     rejected change is rolled back and the server's list is re-read. */
  let pending = 0;
  const onSameChart = (m: string, kind: ChartKind = chartKind()) => m === market() && kind === chartKind();
  // Read again by the undo and redo buttons whenever the history moves.
  const [moved, setMoved] = createSignal(0);
  const history = new DrawingHistory(() => setMoved((n) => n + 1));

  /** Save a drawing. `ref`: one undo is bringing back, which keeps its steps. */
  async function saveDrawing(input: { kind: string; points: DrawingPoint[]; label?: string | null; style: Style; timeframe?: string }, ref?: DrawingRef): Promise<void> {
    const m = market();
    const kind = chartKind();
    const tf = input.timeframe ?? timeframe();
    const temporary: Drawing = { id: --pending, market: m, timeframe: tf, kind: input.kind, points: input.points, style: input.style, label: input.label ?? null, createdAt: Date.now() };
    const r = ref ?? history.ref(temporary.id);
    history.rekey(r, temporary.id);
    if (!ref) history.record({ kind: 'create', ref: r, drawing: temporary });
    setDrawings((list) => [...list, temporary]);
    try {
      const { drawing } = await api.createDrawing(m, tf, kind, { kind: input.kind, points: input.points, label: input.label ?? undefined, style: input.style });
      setDrawError(null);
      const kept = onSameChart(m, kind) && drawings().some((d) => d.id === temporary.id);
      if (!kept) {
        // Undone, or the chart moved on, before the server answered.
        void api.deleteDrawing(drawing.id).catch(() => {});
        return;
      }
      history.rekey(r, drawing.id);
      // Moved or restyled before the server answered: that change stands, and is sent now under its id.
      const now = drawings().find((d) => d.id === temporary.id);
      const changed = now !== undefined && (now.points !== temporary.points || now.style !== temporary.style || now.label !== temporary.label);
      const saved = changed ? { ...drawing, points: now.points, style: now.style, label: now.label } : drawing;
      setDrawings((list) => list.map((d) => (d.id === temporary.id ? saved : d)));
      if (selected() === temporary.id) setSelected(drawing.id);
      tellCharts(m, kind, { saved });
      if (changed) void changeDrawing(drawing.id, { points: now.points, style: now.style, label: now.label }, false);
    } catch (e) {
      setDrawError(errorText(e));
      history.forget(r);
      if (onSameChart(m, kind)) setDrawings((list) => list.filter((d) => d.id !== temporary.id));
    }
  }

  /** `pane`: the study pane it was drawn in, kept in its style; none for the candles. */
  const createDrawing = (kind: string, points: DrawingPoint[], label?: string, pane?: string, look = kind) => saveDrawing({ kind, points, label, style: pane ? { ...defaultStyle(look), pane } : defaultStyle(look) });

  /** `previous`: what the change replaces, when the list already shows it (a dialog's preview). */
  async function changeDrawing(drawingId: number, patch: DrawingChange, record = true, previous?: DrawingChange): Promise<void> {
    const m = market();
    const kind = chartKind();
    const current = drawings().find((d) => d.id === drawingId);
    // An undo of a step on one deleted since, on another chart.
    if (!current) return;
    if (record) history.record({ kind: 'change', ref: history.ref(drawingId), before: previous ?? before(current, patch), after: patch });
    setDrawings((list) => list.map((d) => (d.id === drawingId ? { ...d, ...patch } : d)));
    if (drawingId < 0) return; // still being created; its own request carries the points
    try {
      const { drawing } = await api.updateDrawing(drawingId, patch);
      setDrawError(null);
      if (onSameChart(m, kind)) setDrawings((list) => list.map((d) => (d.id === drawingId ? drawing : d)));
      tellCharts(m, kind, { saved: drawing });
    } catch (e) {
      setDrawError(errorText(e));
      if (onSameChart(m, kind)) void loadDrawings();
    }
  }

  async function deleteDrawing(drawingId: number, record = true): Promise<void> {
    const current = drawings().find((d) => d.id === drawingId);
    if (!current) return;
    if (record) history.record({ kind: 'delete', ref: history.ref(drawingId), drawing: current });
    setDrawings((list) => list.filter((d) => d.id !== drawingId));
    if (selected() === drawingId) setSelected(null);
    if (editing() === drawingId) setEditing(null);
    if (drawingId < 0) return;
    // Off the other charts with it, at once; should the server refuse, they read it back.
    const [m, kind] = [market(), chartKind()];
    tellCharts(m, kind, { gone: drawingId });
    try {
      await api.deleteDrawing(drawingId);
      setDrawError(null);
    } catch (e) {
      setDrawError(errorText(e));
      void loadDrawings();
      tellCharts(m, kind, {});
    }
  }

  /** Put a removed drawing back as it was, under the ref its steps know it by. */
  const restore = (ref: DrawingRef, d: Drawing) => saveDrawing({ kind: d.kind, points: d.points, label: d.label, style: d.style, timeframe: d.timeframe }, ref);

  function replay(step: Step, back: boolean): void {
    switch (step.kind) {
      case 'create':
        if (back) void deleteDrawing(step.ref.id, false);
        else void restore(step.ref, step.drawing);
        break;
      case 'delete':
        if (back) void restore(step.ref, step.drawing);
        else void deleteDrawing(step.ref.id, false);
        break;
      case 'change':
        void changeDrawing(step.ref.id, back ? step.before : step.after, false);
        break;
      case 'clear':
        if (back) for (const item of step.items) void restore(item.ref, item.drawing);
        else void clearDrawings(false);
        break;
    }
  }

  type ShareSession = {
    market: string;
    symbol: string;
    timeframe: string;
    tfLabel: string;
    fileName: string;
    render: (prefs: SharePrefs) => Promise<Blob>;
    dispose: () => void;
  };

  const [shareSession, setShareSession] = createSignal<ShareSession | null>(null);

  const closeShare = () => {
    const prev = untrack(shareSession);
    if (prev) prev.dispose();
    setShareSession(null);
  };
  onCleanup(closeShare);

  const captureTitle = (watermark = true): CaptureTitle => {
    const l = legend();
    const at = replayAt();
    const tpo = split() ? ` · TPO ${tl(TPO_SPLITS.find((t) => t.value === split())?.label)}` : '';
    return {
      symbol: symbolOf(market()),
      timeframe: tfLabel(timeframe()),
      venue: venueLabel(market()),
      detail: `${tfLabel(timeframe())}${tpo} · ${venueLabel(market())}`,
      ohlc: l?.ohlc ?? '',
      change: l?.change ?? '',
      up: l?.up !== false,
      time: `${at === null ? '' : 'Replay · '}${formatAlertTime(at ?? Date.now())} ${zoneLabel(timeZone())}`,
      mark: l?.mark ? { x: l.mark.x, y: l.mark.y } : undefined,
      watermark,
    };
  };

  const captureFileName = () => `Muara ${symbolOf(market())} ${tfLabel(timeframe())} ${formatFileTime(Date.now())}.png`;

  /**
   * Freeze the exact chart frame, price, OHLC, and timestamp at click time and open the Share modal,
   * or quick-save directly to a 4K PNG when `quick` (Shift+click / Shift+Alt+K).
   */
  const capture = (quick: boolean) => {
    if (quick) {
      captureChart(sid, captureFileName(), captureTitle(true), false);
      return;
    }
    closeShare();

    // Snapshot all metadata synchronously at click instant so nothing drifts while previewing or exporting.
    const frozenMarket = market();
    const frozenSymbol = symbolOf(frozenMarket);
    const frozenTf = timeframe();
    const frozenTfLabel = tfLabel(frozenTf);
    const frozenFileName = captureFileName();
    const frozenTitleBase = captureTitle(true);

    // Detect which overlay categories actually exist on this chart right now so toggling absent
    // categories reuses the exact same frozen 4K bitmap with zero worker calls.
    const overlays = [
      ...(traded()?.parts ?? []),
      ...(props.training?.overlay() ?? liveShapes()[frozenMarket] ?? []),
    ];
    let hasFills = false;
    let hasPositions = false;
    let hasOrders = false;
    for (const d of overlays) {
      const sk = d.style?.shareKind;
      const liveTag = d.style?.live;
      if (sk === 'fill' || d.kind === 'markup' || d.kind === 'markdown') hasFills = true;
      if (sk === 'position' || liveTag === 'entry') hasPositions = true;
      if (sk === 'order' || liveTag === 'order' || liveTag === 'draft') hasOrders = true;
    }

    let disposed = false;
    const rawCache = new Map<string, Promise<RawChartShot>>();
    const blobCache = new Map<string, Promise<Blob>>();
    const settledShots: RawChartShot[] = [];

    const maskFor = (p: SharePrefs) => {
      const fills = hasFills && !p.fills;
      const positions = hasPositions && !p.positions;
      const orders = hasOrders && !p.orders;
      return { key: `${fills ? 1 : 0}${positions ? 1 : 0}${orders ? 1 : 0}`, hide: { fills, positions, orders } };
    };

    const getRaw = (p: SharePrefs): Promise<RawChartShot> => {
      const { key, hide } = maskFor(p);
      let pending = rawCache.get(key);
      if (!pending) {
        pending = captureRawChart(sid, CAPTURE_WIDE, hide).then(
          (shot) => {
            if (disposed) {
              shot.picture.close();
              throw new Error('share session closed');
            }
            settledShots.push(shot);
            return shot;
          },
          (err) => {
            rawCache.delete(key);
            throw err;
          },
        );
        rawCache.set(key, pending);
      }
      return pending;
    };

    const render = (p: SharePrefs): Promise<Blob> => {
      const { key } = maskFor(p);
      const blobKey = `${p.watermark ? 1 : 0}:${key}`;
      let pending = blobCache.get(blobKey);
      if (!pending) {
        pending = getRaw(p)
          .then((shot) => {
            if (disposed) throw new Error('share session closed');
            return compositeChartBlob(shot, { ...frozenTitleBase, watermark: p.watermark }, false);
          })
          .catch((err) => {
            blobCache.delete(blobKey);
            throw err;
          });
        blobCache.set(blobKey, pending);
      }
      return pending;
    };

    // Start capturing immediately at click time (before ShareModal even finishes lazy-loading).
    const initPrefs = loadSharePrefs();
    void render(initPrefs).catch(() => {});
    // If the chart has active trade overlays, also freeze the clean (overlays-hidden) variant at click time.
    if (hasFills || hasPositions || hasOrders) {
      const cleanPrefs: SharePrefs = { watermark: initPrefs.watermark, fills: false, positions: false, orders: false };
      if (maskFor(cleanPrefs).key !== maskFor(initPrefs).key) void getRaw(cleanPrefs).catch(() => {});
    }

    setShareSession({
      market: frozenMarket,
      symbol: frozenSymbol,
      timeframe: frozenTf,
      tfLabel: frozenTfLabel,
      fileName: frozenFileName,
      render,
      dispose: () => {
        if (disposed) return;
        disposed = true;
        for (const shot of settledShots) shot.picture.close();
        settledShots.length = 0;
        rawCache.clear();
        blobCache.clear();
      },
    });
  };

  const undo = () => {
    const step = history.takeUndo();
    if (step) replay(step, true);
    return step !== undefined;
  };
  const redo = () => {
    const step = history.takeRedo();
    if (step) replay(step, false);
    return step !== undefined;
  };

  const selectedDrawing = () => {
    const s = selected();
    const d = s === null ? undefined : drawings().find((x) => x.id === s);
    return d ?? null;
  };
  /** Restyled, a drawing sets how the next of its kind looks. */
  const restyle = (d: Drawing, patch: Style) => {
    const style = { ...d.style, ...patch };
    rememberLook(d.kind, style);
    void changeDrawing(d.id, { style });
  };

  /** The settings dialog shows each change on the chart before it is saved. */
  const previewDrawing = (drawingId: number, patch: DrawingPatch) =>
    setDrawings((list) => list.map((d) => (d.id === drawingId ? { ...d, style: patch.style, label: patch.label, points: patch.points } : d)));

  function commitDrawing(d: Drawing, patch: DrawingPatch): Promise<void> {
    setEditing(null);
    // A note cannot lose its text: an emptied one keeps what it had.
    const label = d.kind === 'text' && patch.label === null ? d.label : patch.label;
    if (patch.style) rememberLook(d.kind, patch.style);
    // `d` is the drawing as the dialog opened on it: what undo goes back to.
    return changeDrawing(d.id, { style: patch.style, points: patch.points, label }, true, { style: d.style, points: d.points, label: d.label });
  }

  async function clearDrawings(record = true): Promise<void> {
    const list = drawings();
    const n = list.length;
    if (n === 0) return;
    if (record) {
      const ok = await confirmDialog({
        title: tl('Remove drawings'),
        message: `Remove all ${n} drawings on ${symbolOf(market())}, on every timeframe? Ctrl+Z brings them back.`,
        confirmLabel: tl('Remove'),
        danger: true,
      });
      if (!ok) return;
    }
    if (record) history.record({ kind: 'clear', items: list.map((d) => ({ ref: history.ref(d.id), drawing: d })) });
    setDrawings([]);
    setSelected(null);
    const [m, kind] = [market(), chartKind()];
    try {
      await api.clearDrawings(m, timeframe(), kind);
      setDrawError(null);
      tellCharts(m, kind, {});
    } catch (e) {
      setDrawError(errorText(e));
      void loadDrawings();
    }
  }

  /**
   * An order system line let go somewhere: the entry dragged sets a take profit
   * on the side the position gains and a stop on the side it loses, from the
   * mark; an order dragged is moved. The lines are drawn afresh after, so a
   * refusal leaves them where they were.
   */
  async function liveDrag(drawingId: number, at: number | undefined): Promise<void> {
    const style = (liveShapes()[market()] ?? [])[-2_000_000 - drawingId]?.style;
    await (await import('../trade/live-drag')).dropLine(style, at);
    setLiveShapes({ ...liveShapes() });
  }

  function onEvent(e: ChartEvent): void {
    switch (e.type) {
      case 'drawingCreated': {
        const { points, pane } = e;
        // A note and a callout ask for their words first.
        if (e.kind === 'text' || e.kind === 'callout' || e.kind === 'signpost' || e.kind === 'comment') setOverlay({ kind: 'note', save: (label) => void createDrawing(e.kind, points, label, pane) });
        // A preset (a ray, an extended line) is saved as its kind with the preset's look.
        else void createDrawing(e.kind, points, undefined, pane, engineKind(tool()) === e.kind ? tool() : e.kind);
        break;
      }
      case 'selection':
        setSelected(e.id);
        break;
      case 'drawingChanged':
        if (e.id <= -2_000_000 && e.id > -3_000_000 && !props.training) void liveDrag(e.id, e.points[0]?.price);
        else void changeDrawing(e.id, { points: e.points });
        break;
      case 'editRequested':
        if (e.id >= 0) setEditing(e.id);
        break;
      case 'delete':
        if (editing() === e.id) setEditing(null);
        void deleteDrawing(e.id);
        break;
      case 'toolFinished':
        setTool('');
        break;
      case 'paneWeights':
        patchPanel(id, { paneWeights: e.value });
        break;
      case 'footprintTable':
        patchPanel(id, { footprintStatsRow: e.value });
        break;
      case 'autoScale':
        setAutoScale(e.value);
        break;
      case 'alertMoved':
        editAlert(e.id, { price: e.price, atPrice: price()?.price }).catch((err) => toast({ tone: 'warn', title: 'Alert not moved', body: errorText(err) }));
        break;
      case 'needHistory':
        break;
    }
  }

  // ---------------------------------------------------------------- layers

  const hidden = () => new Set(splitList(props.panel.hidden));
  const studyCount = () => splitList(props.panel.studies).length;

  const toggleLayer = (layer: string) => {
    const next = hidden();
    if (next.has(layer)) next.delete(layer);
    else next.add(layer);
    patchPanel(id, { hidden: [...next].join(',') });
  };

  const removeStudy = (study: string) => {
    patchPanel(id, {
      // Found as the engine names it, or as written shorter (a template's `bookheat`).
      studies: withoutStudy(props.panel.studies, study),
      // A removed study must not stay hidden, or adding it back would draw nothing.
      hidden: splitList(props.panel.hidden)
        .filter((h) => h !== study)
        .join(','),
      studyStyles: dropOwner(props.panel.studyStyles, study),
    });
    if (studyEditing()?.id === study) setStudyEditing(null);
  };

  const removeLayer = (layer: string) => {
    patchPanel(id, withoutLayer(props.panel, layer));
    if (studyEditing()?.id === layer) setStudyEditing(null);
  };

  const editStudy = (study: string) => setStudyEditing({ panelId: id, id: study });

  /** The built-in layers with a row in the legend. */
  const layers = () => {
    const removed = splitList(props.panel.removed);
    return LAYERS.filter((layer) => !removed.includes(layer.id) && !(tpoShown() && layer.candles));
  };

  /** A built-in layer's name, with the lengths the reader gave it. */
  const layerLabel = (layer: string, label: string) => {
    const styles = props.panel.studyStyles;
    if (layer === 'ribbon') return `EMA ${numberOf(styles, layer, 'fast', 12)}/${numberOf(styles, layer, 'slow', 25)} ribbon`;
    return layer === 'ema200' ? `EMA ${numberOf(styles, layer, 'length', 200)}` : label;
  };

  const showRange = (days: number | 'ytd' | null) => {
    const year = new Date().getUTCFullYear();
    send({ t: 'range', id: sid, days: days === 'ytd' ? (Date.now() - Date.UTC(year, 0, 1)) / 86_400_000 : days });
  };

  /** The panes below the price pane, by group, and where each one's top stands: kept as they were until one moves. */
  const paneTops = createMemo(() => new Map((legend()?.panes ?? []).map((p) => [p.group, Math.round(p.top)] as const)), new Map<string, number>(), {
    equals: (a, b) => a.size === b.size && [...a].every(([k, v]) => b.get(k) === v),
  });
  const paneGroups = createMemo(() => [...paneTops().keys()], [], { equals: (a, b) => a.join() === b.join() });
  /** The studies listed under the symbol: the price pane's, and those whose pane is not drawn. A pane's own are listed at its top. */
  const topStudies = () => studies().filter((s) => !paneTops().has(s.group));
  const idxUnavailableStudies = createMemo(() => (isIdxMarket(market()) ? unsupportedIdxStudies(props.panel.studies) : []));
  const paneStudies = (group: string) => studies().filter((s) => s.group === group);
  /** RSI and Stoch RSI both shown: only then do they share a pane, or part. */
  const kindShown = (kind: string) => studies().some((s) => !s.hidden && s.id.split(':')[0] === kind);
  /** A pane's move, at its top right as TradingView has it: Stoch RSI down into a pane of its own, or up into RSI's. */
  const paneMove = (group: string): { tip: string; icon: IconName; move(): void } | undefined => {
    if (!kindShown('rsi') || !kindShown('stochrsi')) return undefined;
    const apart = props.panel.pctApart === true;
    if (group === 'pct' && !apart) return { tip: 'Stoch RSI down, in a pane of its own', icon: 'down', move: () => patchPanel(id, { pctApart: true }) };
    if (group === 'stoch' && apart) return { tip: "Stoch RSI up, into RSI's pane", icon: 'up', move: () => patchPanel(id, { pctApart: false }) };
    return undefined;
  };
  const removePane = (group: string) => batch(() => paneStudies(group).forEach((s) => removeStudy(s.id)));

  /** What the legend holds under its arrow: every row, the lower panes' too, as one handle folds them all. */
  const folded = () => layers().length + studies().length;

  /** A study's row in a legend: its name, its figures, and its buttons. */
  const studyRow = (s: StudyMeta) => (
    <LayerRow
      label={tl(s.label)}
      off={s.hidden}
      onToggle={() => toggleLayer(s.id)}
      // The strategy tester's rows: taken off by the tester, set in it.
      onRemove={() => (s.id === 'bt' ? patchTester({ open: false, alerts: false }) : s.id === 'bt-trades' ? patchTester({ draw: false }) : removeStudy(s.id))}
      onSettings={() => (s.id.startsWith('bt') ? patchTester({ open: true, tab: 'strategy' }) : editStudy(s.id))}
      // VWAP levels are read off their labels: two dozen figures would fill the row.
      values={s.hidden || s.id.startsWith('vwaplevels') ? [] : s.lines.filter((line) => !plotStyle(props.panel.studyStyles, s.id, line.id.slice(s.id.length + 1)).off).map((line) => ({ color: line.color, text: () => legend()?.values[line.id] ?? '—' }))}
      stats={s.hidden || plotStyle(props.panel.studyStyles, s.id, 'stats').off ? [] : s.stats}
    />
  );

  /** A finger off the glass; true when the chart should hear nothing of it. */
  const lift = (e: PointerEvent) => {
    fingers.delete(e.pointerId);
    if (fingers.size < 2) pinch = null;
    if (!spent) return false;
    if (fingers.size === 0) spent = false;
    return true;
  };

  /** The timeframe menu, under the button that asked for it. */
  /** A phone's drawing tools, open in a sheet from the bottom. */
  const [drawSheet, setDrawSheet] = createSignal(false);
  const openTfMenu = (b: HTMLElement) => {
    setChartMenu(null);
    setTfMenu((v) => (v === null ? b.offsetLeft - (b.closest('.toolbar, .rangebar')?.scrollLeft ?? 0) : null));
  };
  const openChartMenu = (b: HTMLElement) => {
    setTfMenu(null);
    setChartMenu((v) => (v === null ? { left: Math.max(4, b.offsetLeft - (b.closest('.rangebar')?.scrollLeft ?? 0)) } : null));
  };
  let mbarSwipe: { id: number; x: number; y: number } | null = null;
  const onMbarDown = (e: PointerEvent) => {
    if (!mobile() || props.training || e.pointerType !== 'touch') return;
    const el = e.currentTarget as HTMLElement;
    if (layoutCharts().length <= 1 || el.scrollWidth > el.clientWidth) return;
    mbarSwipe = { id: e.pointerId, x: e.clientX, y: e.clientY };
  };
  const onMbarUp = (e: PointerEvent) => {
    if (!mbarSwipe || mbarSwipe.id !== e.pointerId) return;
    const dx = e.clientX - mbarSwipe.x;
    const dy = e.clientY - mbarSwipe.y;
    mbarSwipe = null;
    if (Math.abs(dx) < 48 || Math.abs(dx) < Math.abs(dy) * 1.5) return;
    const list = layoutCharts();
    const cur = list.findIndex((c) => c.id === id);
    if (list.length <= 1 || cur < 0) return;
    const next = list[(cur + (dx < 0 ? 1 : -1) + list.length) % list.length]!;
    setChartMenu(null);
    setTfMenu(null);
    focusPanel(next.id);
  };

  /**
   * The toolbar folds as far as it has to and no further, however wide its
   * chart and however much it holds this minute: the exchange to its mark, the
   * timeframes into the one shown, a footprint's options into a menu, the
   * labels to their icons (styles.css). Past that it scrolls, under the wheel
   * or a finger, so nothing on it is ever out of reach.
   */
  let bar!: HTMLDivElement;
  const fitToolbar = () => {
    let folds = 0;
    for (let n = 0; n <= TOOLBAR_FOLDS; n += 1) {
      folds = n;
      for (let i = 1; i <= TOOLBAR_FOLDS; i += 1) bar.classList.toggle(`fold${i}`, i <= n);
      if (bar.scrollWidth <= bar.clientWidth) break;
    }
    fitKey = toolbarKey();
  };
  // What the last fit saw: the bar's width, how wide its content ran, and how much it holds. Observers and
  // the queue below skip a refit when none of it moved, so a burst of DOM changes costs one pass per frame.
  let fitKey = '';
  let fitFrame = 0;
  let fitForced = false;
  const toolbarKey = () => `${bar.clientWidth}|${bar.scrollWidth}|${bar.getElementsByTagName('*').length}|${bar.textContent?.length ?? 0}`;
  /** Refit once, before the next paint. `force`: what the bar holds changed, so refit even at the same widths. */
  const queueFit = (force = false) => {
    fitForced ||= force;
    if (fitFrame !== 0) return;
    fitFrame = requestAnimationFrame(() => {
      fitFrame = 0;
      const forced = fitForced;
      fitForced = false;
      if (!forced && toolbarKey() === fitKey) return;
      fitToolbar();
    });
  };
  onMount(() => {
    const observer = new ResizeObserver(() => queueFit());
    observer.observe(bar);
    // The panel head's slots (grip, link chip, maximize/pop out/⋯) come and go with the group's tab count:
    // refit when they do. fitToolbar only toggles classes, so it never changes the child list it watches.
    const slotWatch = new MutationObserver(() => queueFit());
    slotWatch.observe(bar, { childList: true, subtree: true });
    onCleanup(() => {
      observer.disconnect();
      slotWatch.disconnect();
      if (fitFrame !== 0) cancelAnimationFrame(fitFrame);
      fitFrame = 0;
    });
  });
  // What it holds changed, with the width it had.
  createEffect(
    on(
      [() => doc.timeframes.length, timeframe, market, footprintOn, tpoShown, studyCount, () => status().live, () => status().relayed, () => price() !== null, () => !!derivs(), replaying, mobile],
      () => queueFit(true),
      { defer: true },
    ),
  );
  const isMaximized = () => tabsOf(doc.root, id)?.panels.includes(maximized() ?? '') === true;
  const symbolPill = () => (
    <button class="mx-sym-pill" data-tip="Change symbol, or just start typing" onClick={() => setOverlay({ kind: 'symbol', panelId: id, initial: '' })}>
      <ExchangeLogo exchange={exchangeOfVenue(parseMarket(market())?.venue ?? 'binance')} size={mobile() ? 16 : 18} />
      <span class="mx-sym-meta">
        <span class="mx-sym-venue">
          {(() => {
            if (isRatio(market())) return 'Ratio';
            const m = parseMarket(market());
            if (!m) return '';
            if (m.venue === 'index') return 'Index';
            if (m.venue === 'idx') return 'IDX · BEI';
            return `${exchangeOfVenue(m.venue).name} · ${m.venue.endsWith('perp') ? 'Perpetual' : 'Spot'}`;
          })()}
        </span>
        <span class="mx-sym-name">{symbolOf(market())}</span>
      </span>
    </button>
  );

  return (
    <div class="panelcol chartcol" style={{ position: 'relative' }}>
      <div
        class="toolbar"
        ref={bar}
        onWheel={(e) => {
          bar.scrollLeft += e.deltaY;
        }}
      >
        {/* A chart alone in its group: grip and link chip lead this row, its actions end it. */}
        <PanelHeadStart panelId={id} />
        {/* On a phone this row is the whole top of the app, so it carries the
            menu the rest of the workspace waits behind. */}
        <Show when={mobile()}>
          <button class="iconbtn burger" aria-label={tl('Menu')} onClick={() => setMobileMenu(true)}>
            <IconTile name="menu" tone="blue" size={14} />
          </button>
        </Show>
        {/* Desktop keeps the symbol pill and timeframe in the top bar; phones move both to the bottom bar. */}
        <Show when={!props.training} fallback={props.training?.toolbar}>
        <Show when={!mobile()}>
          {symbolPill()}
          <button class="tb" data-tip="Compare or add ratio symbol" aria-label="Compare symbol" onClick={() => setOverlay({ kind: 'symbol', panelId: id, initial: '' })}>
            <IconTile name="plus" tone="cyan" size={11} compact />
          </button>
          <WatchlistToggle market={market()} />
        </Show>
        <Show when={price() !== null || derivs()}>
          {(() => {
            const val = price()?.price ?? derivs()!.lastPrice;
            return (
              <div class="mx-hdr-quote num">
                <span class="mx-hdr-price">{formatPrice(val, digitsFor(market(), val))}</span>
                <Show when={derivs()}>
                  {(m) => (
                    <span class="mx-chg-pill mx-hdr-chg" classList={{ bull: m().changePct >= 0, bear: m().changePct < 0 }}>
                      {formatPct(m().changePct)}
                    </span>
                  )}
                </Show>
              </div>
            );
          })()}
        </Show>
        <Show when={mobile()}>
          <WatchlistToggle market={market()} />
          <button class="tb" data-tip="Compare or add ratio symbol" aria-label="Compare symbol" onClick={() => setOverlay({ kind: 'symbol', panelId: id, initial: '' })}>
            <IconTile name="plus" tone="cyan" size={11} compact />
          </button>
        </Show>
        <Show when={!mobile()}>
          <div class="mx-tf-group">
            <For each={doc.timeframes}>
              {(tf) => (
                <button class="mx-tf-btn num tf-fav" classList={{ on: timeframe() === tf }} data-tip={tfName(tf)} onClick={() => setPanelTimeframe(id, tf)}>
                  {tfLabel(tf)}
                </button>
              )}
            </For>
            <Show when={!doc.timeframes.includes(timeframe())}>
              <button class="mx-tf-btn num on tf-fav" data-tip={tfName(timeframe())}>
                {tfLabel(timeframe())}
              </button>
            </Show>
            {/* A narrow chart folds the buttons into the timeframe shown, which opens them all (styles.css). */}
            <button class="mx-tf-btn num on tf-now" data-tip={tlf('{0} · every timeframe', tfName(timeframe()))} onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openTfMenu(e.currentTarget)}>
              {tfLabel(timeframe())}
              <Icon name="chevron" size={10} />
            </button>
            <button class="mx-tf-btn mx-tf-more tf-more" data-tip="Every timeframe (star one to keep it here)" onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openTfMenu(e.currentTarget)}>
              <Icon name="chevron" size={10} />
            </button>
          </div>
        </Show>
        </Show>
        <Show when={!props.training}>
        <button
          ref={typeButton}
          class="tb chart-type"
          data-tip="How the bars are drawn: candles, a line through the closes, the footprint's volume by price, or TPO profiles"
          aria-haspopup="menu"
          onPointerDown={(e) => e.stopPropagation()}
          onClick={() => setTypeMenu((v) => (v === null ? typeButton.offsetLeft - bar.scrollLeft : null))}
        >
          <IconTile name={chartTypes().find((t) => t.value === chartType())?.icon ?? 'candles'} size={12} compact />
          <span class="tb-word">{tl(chartTypes().find((t) => t.value === chartType())?.label ?? 'Candles')}</span>
          <Icon name="chevron" size={10} />
        </button>
        </Show>
        <Show when={footprintOn()}>
          <FootprintQuick
            panel={props.panel}
            tickSize={recorded().get(market()) ?? 1}
            onOpenSettings={() => setOverlay({ kind: 'footprintSettings', panelId: id })}
          />
        </Show>
        <Show when={tpoShown()}>
          <button
            ref={tpoButton}
            class="tb"
            data-tip="TPO quick settings"
            onPointerDown={(e) => e.stopPropagation()}
            onClick={() => setTpoMenu((v) => (v === null ? tpoButton.offsetLeft - bar.scrollLeft : null))}
          >
            <Icon name="chevron" size={11} />
          </button>
        </Show>
        <button class="tb" aria-label={tl('Add an indicator')} data-tip="Add an indicator" onClick={() => setOverlay({ kind: 'indicators', panelId: id })}>
          <IconTile name="indicators" size={12} compact />
          <span class="tb-word">{tl('Indicators')}</span>
          <Show when={studyCount() > 0}>
            <span class="mx-ind-badge">{studyCount()}</span>
          </Show>
        </button>
        <Show when={!props.training}>
          <HeatmapQuick panel={props.panel} legendIds={() => studies().map((s) => s.id)} onToggleLayer={toggleLayer} />
        </Show>
        <Show when={!props.training}>
          <button
            class="tb replay-btn"
            classList={{ on: replayOpen() }}
            aria-label={tl('Bar replay')}
            data-tip="Bar replay: pick a bar, hide what came after it, and play the market forward from there"
            onClick={() => (replayOpen() ? replayToRealTime(true) : pickReplayBar())}
          >
            <IconTile name="replay" size={11} compact />
            <span>{tl('Replay')}</span>
          </button>
          <button class="tb" classList={{ on: !!tester()?.open }} aria-label={tl('Strategy tester')} data-tip="Strategy tester: backtest a strategy on this chart’s bars, worked out in your browser" onClick={toggleTester}>
            <IconTile name="flask" size={12} compact />
            <span class="tb-word">{tl('Backtest')}</span>
          </button>
        </Show>
        <Show when={!props.training && !mobile() && derivs()}>
          {(m) => (
            <div class="mx-deriv-strip num">
              <span class="mx-stat" data-tip="24h futures turnover">
                <i class="dim">24h volume</i>
                <b>${formatTurnover(m().turnover24hUsd)}</b>
              </span>
              <Show when={m().openInterestUsd > 0}>
                <span class="mx-stat" data-tip="Binance Perp open interest">
                  <i class="dim">Open interest</i>
                  <b>${formatTurnover(m().openInterestUsd)}</b>
                </span>
              </Show>
              <Show when={m().nextFundingTime > 0}>
                <span class="mx-stat" data-tip="Funding rate and countdown to next settlement">
                  <i class="dim">Funding / Countdown</i>
                  <b>
                    <span class={m().fundingRate >= 0 ? 'bull' : 'bear'}>
                      {m().fundingRate >= 0 ? '+' : ''}{(m().fundingRate * 100).toFixed(4)}%
                    </span>
                    <span class="dim"> {formatCountdown(m().nextFundingTime, cdNow())}</span>
                  </b>
                </span>
              </Show>
            </div>
          )}
        </Show>
        <span class="spacer" />
        <button
          class="tb"
          data-tip="Share this view · Alt+K (Shift+click for quick 4K PNG)"
          aria-label={tl('Share this view')}
          onClick={(e) => capture(e.shiftKey)}
        >
          <IconTile name="camera" size={12} compact />
        </button>
        <LiveBadge market={market()} live={status().live} relayed={status().relayed} latency={status().latency} historyRelayed={status().historyRelayed} price={price()} replay={replaying()} />
        <PanelHeadEnd panelId={id} />
      </div>

      <Show when={typeMenu()} keyed>
        {(left) => (
          <div class="menu type-menu" role="menu" ref={fitMenu} style={{ left: `${Math.max(0, Math.min(left, box.clientWidth - 200))}px`, top: 'var(--bar-chart)' }} onPointerDown={(e) => e.stopPropagation()}>
            <For each={chartTypes()}>
              {(t) => (
                <button role="menuitemradio" aria-checked={chartType() === t.value} classList={{ cur: chartType() === t.value }} onClick={() => setChartType(t.value)}>
                  <IconTile name={t.icon} size={13} compact />
                  <span>{tl(t.label)}</span>
                  <Show when={chartType() === t.value}>
                    <Icon name="check" size={13} stroke={2.2} />
                  </Show>
                </button>
              )}
            </For>
          </div>
        )}
      </Show>

      <Show when={tpoMenu()} keyed>
        {(left) => (
          <div class="menu" ref={fitMenu} style={{ left: `${Math.max(0, Math.min(left - 170, box.clientWidth - 250))}px`, top: 'var(--bar-chart)', width: '240px' }} onPointerDown={(e) => e.stopPropagation()}>
            {/* How long a profile runs: the one picked is remembered for the next TPO chart. */}
            <div class="menu-head">{tl('Period')}</div>
            <div class="group tpo-periods">
              <For each={fittingSplits()}>
                {(sp) => (
                  <button classList={{ cur: split() === sp.value }} onClick={() => setTpoSplit(sp.value)}>
                    {tl(sp.label)}
                  </button>
                )}
              </For>
            </div>
            <hr />
            {/* The options read most often, a click away; kept inside the panel. */}
            <For
              each={[
                { value: 'brightness', label: 'Brightness' },
                { value: 'solid', label: 'Solid colour' },
                { value: 'heatmap', label: 'Heat map' },
                { value: 'candle', label: 'Candle up/down' },
              ]}
            >
              {(mode) => (
                <button classList={{ cur: tpoValue(props.panel.tpoSettings, 'blockMode') === mode.value }} onClick={() => tpoSet('blockMode', mode.value)}>
                  {tl(mode.label)}
                </button>
              )}
            </For>
            <hr />
            <For
              each={[
                { key: 'poc', label: 'Point of control' },
                { key: 'vaRays', label: 'Value area rays' },
                { key: 'singlePrints', label: 'Single prints' },
                { key: 'poor', label: 'Poor high low' },
                { key: 'ib', label: 'Initial balance' },
                { key: 'vp', label: 'Volume profile' },
                { key: 'nakedPoc', label: 'Naked POC' },
                { key: 'highlight', label: 'Highlight start end' },
                { key: 'sessionHeader', label: 'Session header' },
              ]}
            >
              {(item) => (
                <button onClick={() => tpoSet(item.key, tpoOn(item.key) ? '0' : '1')}>
                  {tl(item.label)}
                  <span class={tpoOn(item.key) ? 'bull' : 'dim'}>{tpoOn(item.key) ? 'on' : tl('off')}</span>
                </button>
              )}
            </For>
            <hr />
            <button
              onClick={() => {
                setTpoMenu(null);
                setOverlay({ kind: 'tpoSettings', panelId: id });
              }}
            >
              {tl('TPO settings…')}
            </button>
          </div>
        )}
      </Show>

      <Show when={tfMenu()} keyed>
        {(left) => (
          <div class="menu tf-menu" classList={{ up: mobile() }} ref={fitMenu} style={mobile() ? { left: `${left}px`, bottom: 'var(--bar-bottom)' } : { left: `${left}px`, top: 'var(--bar-chart)' }} onPointerDown={(e) => e.stopPropagation()}>
            <For each={[0, 1, 2, 3, 4]}>
              {(group) => (
                <div class="group">
                  <For each={TIMEFRAMES.filter((t) => t.group === group)}>
                    {(t) => {
                      const favorite = () => doc.timeframes.includes(t.value);
                      return (
                        <span class="tf-pick">
                          <button
                            class="num"
                            classList={{ cur: t.value === timeframe() }}
                            data-tip={t.live ? t.name : tlf('{0}: folded from shorter bars, closed bars only', t.name)}
                            onClick={() => {
                              setPanelTimeframe(id, t.value);
                              setTfMenu(null);
                            }}
                          >
                            {tl(t.label)}
                          </button>
                          {/* A favourite is a button in the chart's bar; the menu stays open to star more. */}
                          <button
                            class="fav"
                            classList={{ on: favorite() }}
                            aria-pressed={favorite()}
                            aria-label={tlf('Favourite: {0}', t.name)}
                            data-tip={favorite() ? 'In the bar. Click to take it out' : 'Add to the bar'}
                            onClick={() => toggleFavoriteTimeframe(t.value)}
                          >
                            <Icon name="star" size={9} stroke={2} fill={favorite()} />
                          </button>
                        </span>
                      );
                    }}
                  </For>
                </div>
              )}
            </For>
          </div>
        )}
      </Show>

      <Show when={mobile() && layoutCharts().length > 1 ? chartMenu() : null} keyed>
        {(pos) => (
          <div
            class="menu type-menu mchart-menu"
            role="menu"
            aria-label={tl('Charts')}
            ref={fitMenu}
            style={{ left: `${pos.left}px`, bottom: 'var(--bar-bottom)' }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <For each={layoutCharts()}>
              {(c) => (
                <button
                  role="menuitemradio"
                  aria-checked={c.id === id}
                  classList={{ cur: c.id === id }}
                  onClick={() => {
                    setChartMenu(null);
                    if (c.id !== id) focusPanel(c.id);
                  }}
                >
                  <Icon name={c.tpo ? 'tpo' : 'candles'} size={14} />
                  <span class="mchart-label">{chartLabel(c)}</span>
                  <Show when={c.id === id}>
                    <Icon name="check" size={13} stroke={2.2} />
                  </Show>
                </button>
              )}
            </For>
          </div>
        )}
      </Show>

      <div class="chartwrap">
        {/* Its own rail when it is the only chart; several share one at the workspace's left. */}
        <Show when={(props.training || !sharedRail()) && !mobile()}>
          <DrawingRail target={() => (controllersChanged(), chartControllers.get(id))} />
        </Show>

        <div
          ref={box}
          class="canvasbox"
          classList={{ 'replay-picking': replayPicking(), 'price-picking': !!pricePick() }}
          style={{ cursor: pricePick() ? 'crosshair' : cursor() }}
          onPointerDown={(e) => {
            if (e.button === 2) return;
            replayPress = local(e);
            box.setPointerCapture(e.pointerId);
            fingerLast = e.pointerType === 'touch';
            dropHold();
            keepCrosshair = false;
            if (e.pointerType === 'touch') {
              fingers.set(e.pointerId, local(e));
              if (fingers.size === 1) {
                const at = local(e);
                holdFrom = at;
                holdTimer = setTimeout(() => {
                  holdTimer = undefined;
                  send({ t: 'pointer', id: sid, kind: 'hold', x: at.x, y: at.y, button: 0, touch: true });
                  keepCrosshair = true;
                  navigator.vibrate?.(8);
                }, HOLD_MS);
              }
              if (fingers.size >= 2) {
                // The first finger was panning or drawing: it is let go where
                // it stands rather than finishing whatever it began.
                if (!spent) pointer('leave', e);
                spent = true;
                const now = between();
                pinch = now && { spread: now.spread, x: now.x };
                return;
              }
              if (spent) return;
            }
            pointer('down', e);
          }}
          onPointerMove={(e) => {
            const pt = local(e);
            setPointerX(pt.x);
            pollMatrix(pt.x, pt.y, magnifierOn() || e.altKey || matrixPin());
            if (e.pointerType === 'touch') {
              if (!fingers.has(e.pointerId)) return;
              fingers.set(e.pointerId, local(e));
              // Moved before the hold came due: a pan, not a hold.
              const p = local(e);
              if (holdFrom && Math.hypot(p.x - holdFrom.x, p.y - holdFrom.y) > HOLD_SLOP) dropHold();
              const now = between();
              if (now && pinch) {
                if (pinch.spread > 0 && now.spread > 0) {
                  const dy = -Math.log(now.spread / pinch.spread) / 0.002;
                  if (Math.abs(dy) > 0.5) send({ t: 'wheel', id: sid, x: now.x, y: now.y, dx: 0, dy });
                }
                // A wheel carries one or the other: the engine pans when dx
                // leads and zooms when dy does, so the slide goes on its own.
                const slide = now.x - pinch.x;
                if (Math.abs(slide) >= 1) send({ t: 'wheel', id: sid, x: now.x, y: now.y, dx: -slide, dy: 0 });
                pinch = { spread: now.spread, x: now.x };
                return;
              }
              if (spent) return;
            }
            pointer('move', e);
          }}
          onPointerUp={(e) => {
            if (box.hasPointerCapture(e.pointerId)) box.releasePointerCapture(e.pointerId);
            dropHold();
            if (e.pointerType === 'touch' && lift(e)) return;
            if (e.button !== 2) {
              pointer('up', e);
              syncWalls();
            }
            const p = local(e);
            // A price field waiting for one: a click (not a drag, which still pans) fills it.
            const pick = pricePick();
            const at = legend()?.cursor?.price;
            if (pick && e.button === 0 && at && at > 0 && replayPress && Math.hypot(p.x - replayPress.x, p.y - replayPress.y) <= REPLAY_CLICK_SLOP) pick.set(at);
            if (replayPicking() && e.button === 0 && replayPress && Math.hypot(p.x - replayPress.x, p.y - replayPress.y) <= REPLAY_CLICK_SLOP && p.x < axisX()) replayFrom(p.x);
          }}
          onPointerCancel={(e) => {
            dropHold();
            keepCrosshair = false;
            if (e.pointerType !== 'touch' || !lift(e)) pointer('leave', e);
          }}
          onPointerLeave={(e) => {
            if (!matrixPin()) pollMatrix(0, 0, false);
            if (e.pointerType === 'touch' && keepCrosshair) {
              keepCrosshair = false;
              return;
            }
            pointer('leave', e);
          }}
          onDblClick={(e) => pointer('dblclick', e)}
          onContextMenu={(e) => {
            e.preventDefault();
            if (fingerLast) return;
            // While drawing, a right-click cancels it, and puts the tool down.
            if (tool() !== '') {
              setTool('');
              return;
            }
            const p = local(e);
            // On an alert's line or badge: that alert's own menu, not the chart's.
            const over = hoveredAlert();
            if (over) {
              setMenu(null);
              setAlertMenu({ id: over.alert.id, x: Math.max(0, Math.min(p.x, box.clientWidth - 200)), y: Math.max(0, Math.min(p.y, box.clientHeight - 80)) });
              return;
            }
            // On a TPO profile: MMT's menu for that profile, over the chart's own.
            const profile = tpoShown() ? (legend()?.tpo ?? undefined) : undefined;
            const fill = fillable();
            // The liquidity heatmap's edge profile may be pinned to the book of the bar under the pointer, or let go.
            const at = legend();
            const pin = activeHeatmapSpec()?.kind !== 'bookheat' ? undefined : status().bookPin ? 0 : at && at.barX !== null ? at.time : undefined;
            setMenu({ x: Math.max(0, Math.min(p.x, box.clientWidth - 220)), y: Math.max(0, Math.min(p.y, box.clientHeight - (profile ? 300 : fill === undefined ? 120 : 150) - (pin === undefined ? 0 : 30))), tpo: profile, fill, pin });
          }}
        >
          <Show when={hasFavBar()}>
            <FavBar />
          </Show>
          {/* A hairline over the chart while the footprint is fetched or filled: how far, or that something is under way. */}
          <Show when={hand()?.error()} keyed>
            {(e) => <div class="fp-error" role="status">{e.text}</div>}
          </Show>
          <Show when={fpProgress()}>
            {(p) => <div class="fp-progress" classList={{ busy: p().share === 'busy' }} style={{ width: p().share === 'busy' ? undefined : `${Math.max(2, Math.round((p().share as number) * 100))}%` }} />}
          </Show>
          {/* The heatmap's history and the walls are one exchange's book, whatever market is charted. */}
          <Show when={status().bookSource}>
            {(source) => (
              <div class="dim" style={{ position: 'absolute', left: '8px', bottom: '24px', 'font-size': '.625rem', 'pointer-events': 'none' }}>
                {status().heatmapSource && status().heatmapSource !== source()
                  ? `${tl('Walls')}: ${source()} · ${tl('Heatmap')}: ${tl(status().heatmapSource!)}`
                  : tlf('Walls · heatmap: {0}', source())}
              </div>
            )}
          </Show>
          <Show when={DEBUG}>
            <div class="debug-line">
              {(tick(), `${sid} · panel ${market()} ${timeframe()} · engine ${status().market ?? '–'} ${status().timeframe ?? ''} ${status().loading ? 'loading' : 'ready'} ${status().bars} bars${status().error ? ` · ${status().error}` : ''} · sent ${marketSends} · worker ${((Date.now() - heardAt) / 1000).toFixed(1)}s ago · ${ping()}`)}
            </div>
          </Show>
          <Show when={fpDetail()}>
            {(d) => {
              const fmt = (v: number) => (v >= 1e6 ? `${(v / 1e6).toFixed(2)}M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)}K` : v.toFixed(2));
              return (
                <div
                  class="mx-matrix-card"
                  style={{
                    left: `${Math.min(Math.max(8, d().x + 16), Math.max(8, (box?.clientWidth ?? 400) - 270))}px`,
                    top: `${Math.min(Math.max(8, d().y + 12), Math.max(8, (box?.clientHeight ?? 300) - 180))}px`,
                  }}
                >
                  <div class="mx-matrix-head">
                    <span>Footprint Bar</span>
                    <span>{formatDateTime(d().data.time).slice(0, 16)}</span>
                  </div>
                  <div class="mx-fp-detail-rows num">
                    <div><span>Volume</span><b>{fmt(d().data.volume)}</b></div>
                    <div><span>Delta</span><b classList={{ bull: d().data.delta >= 0, bear: d().data.delta < 0 }}>{fmt(d().data.delta)} ({d().data.deltaPct.toFixed(1)}%)</b></div>
                    <div><span>Taker Buy / Sell</span><b>{fmt(d().data.buy)} / {fmt(d().data.sell)}</b></div>
                    <div><span>Trades · Avg</span><b>{d().data.trades} · {fmt(d().data.avgSize)}</b></div>
                    <div><span>POC / VA</span><b>{formatPrice(d().data.poc, 1)} ({formatPrice(d().data.vaLow, 1)}–{formatPrice(d().data.vaHigh, 1)})</b></div>
                    <div><span>Imbalance B:S</span><b>{d().data.imbBuy} : {d().data.imbSell}</b></div>
                    <div><span>Unfinished</span><b>{d().data.unfinTop ? 'Top ' : ''}{d().data.unfinBot ? 'Bot' : (!d().data.unfinTop ? '—' : '')}</b></div>
                  </div>
                </div>
              );
            }}
          </Show>
          {/* Over a footprint candle its own card is the one read: the heatmap's waits until the pointer leaves the cells. */}
          <Show when={fpDetail() ? null : matrix()}>
            {(m) => {
              const cols = () => m().data.times.length;
              const rows = () => m().data.values.length;
              const isOptions = () => m().data.layer === 'options';
              const unit = () => (m().data.layer === 'liquidity' ? magnifierUnit() : 'usd');
              const showVals = () => (isOptions() ? true : magnifierCellValues());
              const fmtCell = (v: number, ri: number, ci: number) => {
                const pre = m().data.labels?.[ri]?.[ci];
                if (pre !== undefined) return pre;
                if (!showVals()) return '—';
                if (v <= 0) return '—';
                if (v >= 1e6) return `${(v / 1e6).toFixed(1)}M`;
                if (v >= 1e3) return `${(v / 1e3).toFixed(1)}K`;
                return v >= 10 ? v.toFixed(1) : v.toFixed(2);
              };
              const fmtSum = (v: number) => {
                if (v <= 0) return '0';
                if (v >= 1e6) return `${(v / 1e6).toFixed(1)}M`;
                if (v >= 1e3) return `${(v / 1e3).toFixed(1)}K`;
                return v >= 10 ? v.toFixed(1) : v.toFixed(2);
              };
              const fmtTime = (ms: number, full = false) => {
                const d = new Date(ms);
                const hh = String(d.getHours()).padStart(2, '0');
                const mm = String(d.getMinutes()).padStart(2, '0');
                if (!full) return `${hh}:${mm}`;
                const mo = String(d.getMonth() + 1).padStart(2, '0');
                const dd = String(d.getDate()).padStart(2, '0');
                return `${mo}-${dd} ${hh}:${mm}`;
              };
              const fmtAgo = (curMs: number, latestMs?: number) => {
                if (!latestMs || latestMs <= curMs) return 'latest';
                const mins = Math.round((latestMs - curMs) / 60000);
                const d = Math.floor(mins / 1440);
                const h = Math.floor((mins % 1440) / 60);
                const mnt = mins % 60;
                if (d > 0) return `${d}d ${h}h ago`;
                if (h > 0) return `${h}h ${mnt}m ago`;
                return `${mnt}m ago`;
              };
              const isBrightHex = (hex?: string) => {
                if (!hex || hex.length < 7) return false;
                const r = parseInt(hex.slice(1, 3), 16);
                const g = parseInt(hex.slice(3, 5), 16);
                const b = parseInt(hex.slice(5, 7), 16);
                return r * 0.299 + g * 0.587 + b * 0.114 > 140;
              };
              const curTime = () => m().data.times[m().data.col] ?? 0;
              const barClose = () => m().data.barClose ?? 0;
              const barPct = () => m().data.barPct ?? 0;
              const curPrice = () => m().data.curPrice ?? 0;
              const radiusR = () => Math.floor(rows() / 2);
              // What the engine adds beside the typed matrix: each row's distance from the price, and a cell off the live tape.
              const extra = () => m().data as { pctFromPrice?: number[]; source?: string };
              const fromPrice = () => extra().pctFromPrice?.[m().data.row];
              const cardPos = () => {
                const sz = magnifierSize();
                const [estW, estH] = sz === 'sm' ? [170, 118] : sz === 'lg' ? [285, 195] : sz === 'xl' ? [315, 245] : [260, 152];
                const bw = box?.clientWidth ?? 400;
                const bh = box?.clientHeight ?? 300;
                const rightX = m().x + 14;
                const leftX = m().x - estW - 14;
                const rawX = rightX + estW <= bw - 8 ? rightX : leftX >= 8 ? leftX : bw - estW - 8;
                const x = Math.min(Math.max(8, rawX), Math.max(8, bw - estW - 8));
                const y = Math.min(Math.max(8, m().y - Math.round(estH * 0.45)), Math.max(8, bh - estH - 8));
                return { left: `${x}px`, top: `${y}px` };
              };
              return (
                <div
                  class={`mx-matrix-card mx-matrix-hm mx-matrix-${magnifierSize()}`}
                  style={cardPos()}
                >
                  <div class="mx-matrix-head">
                    <div class="mx-matrix-head-col">
                      <span class="mx-matrix-time">
                        {isOptions() && m().data.metric ? `${m().data.metric} · ` : ''}
                        {fmtTime(curTime(), true)}
                      </span>
                      <Show when={extra().source === 'live'} fallback={<span class="mx-matrix-ago">{fmtAgo(curTime(), m().data.latestTime)}</span>}>
                        <span class="mx-matrix-ohlc up">● {tl('Live')}</span>
                      </Show>
                    </div>
                    <div class="mx-matrix-head-col right">
                      <Show when={barClose() > 0}>
                        <span class="mx-matrix-ohlc" classList={{ up: barPct() >= 0, down: barPct() < 0 }}>
                          {formatPrice(barClose(), 1)} {barPct() >= 0 ? '+' : ''}
                          {barPct().toFixed(2)}%
                        </span>
                      </Show>
                      <span class="mx-matrix-step">
                        ↕{formatPrice(m().data.step, 1)}
                        <Show when={fromPrice() !== undefined}>
                          {` · ${fromPrice()! >= 0 ? '+' : ''}${fromPrice()!.toFixed(2)}%`}
                        </Show>
                      </span>
                    </div>
                  </div>
                  <div class="mx-matrix-grid" style={{ 'grid-template-columns': `repeat(${cols()}, 1fr) auto` }}>
                    <For each={m().data.times}>
                      {(t, ci) => (
                        <span class="mx-matrix-colhead" classList={{ cur: ci() === m().data.col }}>
                          {fmtTime(t)}
                        </span>
                      )}
                    </For>
                    <span class="mx-matrix-colhead" />
                    <For each={m().data.values}>
                      {(rowVals, ri) => {
                        const rowPrice = () => m().data.prices[ri()] ?? 0;
                        const isBid = () => rowPrice() < curPrice();
                        return (
                          <>
                            <For each={rowVals}>
                              {(val, ci) => {
                                const bg = () => m().data.colors?.[ri()]?.[ci()] ?? '#111319';
                                const bright = () => isBrightHex(bg());
                                return (
                                  <span
                                    class="mx-matrix-cell"
                                    classList={{ cur: ri() === m().data.row && ci() === m().data.col, bright: bright() }}
                                    style={{ background: bg() }}
                                  >
                                    {fmtCell(val, ri(), ci())}
                                  </span>
                                );
                              }}
                            </For>
                            <span
                              class="mx-matrix-price"
                              classList={{ cur: ri() === m().data.row, bid: isBid(), ask: !isBid() }}
                            >
                              {formatPrice(rowPrice(), 1)}
                            </span>
                          </>
                        );
                      }}
                    </For>
                  </div>
                  <div class="mx-matrix-foot">
                    <span>Σ ±{radiusR()}</span>
                    <Show
                      when={isOptions()}
                      fallback={
                        <span class="mx-matrix-sums">
                          <span class="ask">Sell {fmtSum(m().data.sellSum ?? 0)}</span>
                          <span class="bid">
                            Buy {fmtSum(m().data.buySum ?? 0)} {unit().toUpperCase()}
                          </span>
                        </span>
                      }
                    >
                      <span class="mx-matrix-sums">
                        <Show when={m().data.signed}>
                          <span class="ask">Neg {m().data.negLabel ?? '0'}</span>
                        </Show>
                        <span class="bid">
                          {m().data.signed ? 'Pos' : m().data.metric === 'IV' ? 'Avg' : 'Total'} {m().data.posLabel ?? '0'}
                        </span>
                      </span>
                    </Show>
                  </div>
                </div>
              );
            }}
          </Show>
          <Show when={replayPicking() && legend()?.barX}>
            {(x) => (
              <>
                <div class="replay-after" style={{ left: `${x()}px`, width: `${Math.max(0, axisX() - x())}px` }} />
                <div class="replay-line" style={{ left: `${x()}px` }} />
              </>
            )}
          </Show>
          <Show when={replayOpen()}>
            <div class="replay-bar" classList={{ top: footprintOn() && props.panel.footprintStats === true }} onPointerDown={(e) => e.stopPropagation()}>
              <button class="tb" classList={{ on: replayPicking() }} data-tip="Pick the bar to replay from" onClick={pickReplayBar}>
                <Icon name="replay" size={13} />
                <span class="label">{tl('Select bar')}</span>
              </button>
              <span class="sep" />
              <button
                class="tb"
                aria-label={replayPlaying() ? tl('Pause') : tl('Play')}
                data-tip={replayPlaying() ? 'Pause' : 'Play'}
                disabled={!replaying() || replayState().ended}
                onClick={() => setReplayPlaying((v) => !v)}
              >
                <Icon name={replayPlaying() ? 'pause' : 'play'} size={13} />
              </button>
              <button class="tb" aria-label={tl('Forward one step')} data-tip="Forward one step" disabled={!replaying() || replayState().ended} onClick={() => send({ t: 'replayStep', id: sid, ms: replayStepMs() })}>
                <Icon name="stepForward" size={13} />
              </button>
              <select class="box num" aria-label={tl('Replay speed')} data-tip="Steps a second" value={String(replaySpeed())} onChange={(e) => setReplaySpeed(Number(e.currentTarget.value))}>
                <For each={REPLAY_SPEEDS}>{(speed) => <option value={String(speed)} selected={speed === replaySpeed()}>{speed}{tl('x')}</option>}</For>
              </select>
              <Show when={replaySteps().length > 0}>
                <select class="box num" aria-label={tl('Replay step')} data-tip="How far a step goes: a whole bar of the chart, or part of one" onChange={(e) => setReplayStepMs(Number(e.currentTarget.value))}>
                  <option value="0" selected={replayStepMs() === 0}>
                    {tfLabel(timeframe())}
                  </option>
                  <For each={replaySteps()}>{(step) => <option value={String(step.ms)} selected={step.ms === replayStepMs()}>{tl(step.label)}</option>}</For>
                </select>
              </Show>
              <Show when={replayAt()}>{(at) => <span class="num when">{formatDateTime(at()).slice(0, 16)}</span>}</Show>
              <span class="sep" />
              <button class="tb" data-tip="Jump to real-time" aria-label={tl('Jump to real-time')} disabled={!replaying()} onClick={() => replayToRealTime(false)}>
                <Icon name="realTime" size={13} />
              </button>
              <button class="iconbtn" aria-label={tl('Close replay')} data-tip="Close the replay and go back to real-time" onClick={() => replayToRealTime(true)}>
                <Icon name="close" size={11} />
              </button>
            </div>
          </Show>
          <Show when={tool() !== '' || selected() !== null || drawError() || replayPicking()}>
            <div class="hint" classList={{ 'over-replay': replayOpen() && !(footprintOn() && props.panel.footprintStats === true) }}>
              {replayPicking() ? tlf('{0} the bar to replay from: every bar after it is hidden{1}', mobile() ? tl('Tap') : tl('Click'), mobile() ? '' : ' · esc cancels') : tool() ? (mobile() && engineKind(tool()) !== 'brush' ? TOUCH_STEPS : TOOL_STEPS[tool()]) : selected() !== null ? tl('Drawing selected · double-click for settings · Delete removes it, esc deselects') : ''}
              <Show when={drawError()}>{(err) => <span class="warn"> ▲ {err()}</span>}</Show>
            </div>
          </Show>
          <Show when={pattern()}>
            {(p) => (
              <div class="pattern-bar" onPointerDown={(e) => e.stopPropagation()}>
                <span class={p().side === 'bear' ? 'bear' : 'bull'}>{p().side === 'bear' ? '▼' : '▲'} {tl('Three drives')}</span>
                <span class="dim">
                  {p().stage === 'line' ? tl('at the line · not confirmed yet') : tlf('score {0}{1}', p().score, p().divergence ? ' · RSI divergence' : '')}
                  {p().limit ? tlf(' · limit {0}', formatPrice(p().limit!.price, digitsFor(p().market, p().limit!.price))) : ''}
                </span>
                <button class="tb" data-tip="Save the line and the circles as drawings on this chart" onClick={() => keepPattern(p())}>
                  {tl('Keep drawings')}
                </button>
                <button class="iconbtn" aria-label={tl('Close the pattern')} data-tip="Close (nothing is saved)" onClick={() => setShownPattern(null)}>
                  <Icon name="close" size={11} />
                </button>
              </div>
            )}
          </Show>
          <Show when={traded()}>
            {(s) => (
              <div class="pattern-bar" onPointerDown={(e) => e.stopPropagation()}>
                <span>{tl(s().title)}</span>
                <span class={s().tone}>{s().summary}</span>
                <button class="tb" data-tip="Save them as drawings on this chart: pictures of these trades, not new ones" onClick={() => keepTrades(s())}>
                  {tl('Save drawings')}
                </button>
                <button class="iconbtn" aria-label={tl('Close the trades')} data-tip="Close (nothing is saved)" onClick={() => setShownTrades(null)}>
                  <Icon name="close" size={11} />
                </button>
              </div>
            )}
          </Show>
          <Show when={editing() === null && selectedDrawing()}>
            {(d) => <DrawingToolbar drawing={d()} onRestyle={(patch) => restyle(d(), patch)} onSettings={() => setEditing(d().id)} onDelete={() => void deleteDrawing(d().id)} />}
          </Show>
          <Show when={legend()?.mark}>{(m) => <ChartMark x={m().x} y={m().y} paused={paused()} />}</Show>
          <Show when={clock()}>
            {(c) => (
              <button
                class="alert-add"
                style={{ left: `${axisX() - 22}px`, top: `${c().y - 9}px` }}
                data-tip={tlf('Add alert at {0}', formatPrice(c().price, digitsFor(market(), c().price)))}
                onPointerEnter={() => setOverClock(c())}
                onPointerLeave={() => setOverClock(null)}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={(e) => {
                  e.stopPropagation();
                  addAlertAt(c().price);
                  setOverClock(null);
                }}
              >
                <Icon name="bell" size={13} />
              </button>
            )}
          </Show>
          <Show when={hoveredCell()}>
            {(h) => (
              <div class="flow-label" classList={{ bull: h().buy > h().sell, bear: h().buy < h().sell }} style={{ left: `${h().x + 14}px`, top: `${h().y - 12}px` }}>
                <span class="dim">{formatPrice(h().price, digitsFor(market(), h().price))}</span>
                <b>{formatTurnover(h().buy)}</b>
                <span class="dim">{tl('bought')}</span>
                <b>{formatTurnover(h().sell)}</b>
                <span class="dim">{tl('sold')}</span>
                <span>{h().buy >= h().sell ? '+' : '-'}{formatTurnover(Math.abs(h().buy - h().sell))}</span>
                <span class="dim">{formatClock(h().at)}</span>
              </div>
            )}
          </Show>
          <Show when={trainingCard()}>
            {(card) => (
              <div class="trade-card" style={{ left: `${Math.min(pointerX() + 14, box.clientWidth - 250)}px`, top: `${legend()!.cursor!.y + 14}px` }}>
                {card()}
              </div>
            )}
          </Show>
          <Show when={hoveredFlow()}>
            {(h) => (
              <div class="flow-label" classList={{ bull: h().mark.deltaUsd > 0, bear: h().mark.deltaUsd < 0 }} style={{ left: `${h().x + 12}px`, top: `${h().y - 30}px` }}>
                <span class="dim">{tl('Flow')}</span>
                <b>
                  {h().mark.deltaUsd > 0 ? '+' : '-'}${formatTurnover(Math.abs(h().mark.deltaUsd))}
                </b>
                <span class="dim">{h().mark.deltaUsd > 0 ? tl('net bought in a minute') : tl('net sold in a minute')}</span>
                <span>{formatClock(h().mark.at)}</span>
                <span class="dim">{formatPrice(h().mark.price, digitsFor(market(), h().mark.price))}</span>
              </div>
            )}
          </Show>
          <Show when={!props.training && hoveredEntry()}>
            {(h) => (
              <LiveEntry
                shape={(liveShapes()[market()] ?? [])[-2_000_000 - h().id]}
                market={market()}
                y={h().y}
                axisRight={(box?.clientWidth ?? 0) - axisX()}
                onEnter={() => setOverEntry(h())}
                onLeave={() => dragging() || setOverEntry(null)}
                onDrag={(e, side) => startExitDrag(e, side, h())}
              />
            )}
          </Show>
          <Show when={exitDrag()}>
            {(d) => (
              <div class="live-ghost" classList={{ tp: d().side === 'tp', sl: d().side === 'sl' }} style={{ top: `${d().y}px`, width: `${axisX()}px` }}>
                <span>{d().text}</span>
              </div>
            )}
          </Show>
          <Show when={hoveredAlert()}>
            {(h) => (
              <div
                class="alert-label"
                // In the line's own colour, whole: a faint line's label must still read.
                style={{ right: `${(box?.clientWidth ?? 0) - axisX() + 22}px`, top: `${h().y - 11}px`, '--al': h().alert.style?.color?.slice(0, 7) }}
                onPointerEnter={() => setOverAlert({ id: h().alert.id, y: h().y })}
                onPointerLeave={() => setOverAlert(null)}
                onPointerDown={(e) => e.stopPropagation()}
              >
                <span>{titleOf(h().alert)}</span>
                <button
                  data-tip="Line style: colour, opacity, thickness"
                  aria-label={tl('Style this alert\'s line')}
                  onClick={(e) => {
                    e.stopPropagation();
                    setAlertStyling(h().alert.id);
                  }}
                >
                  <Icon name="settings" size={12} />
                </button>
                <button
                  data-tip="Delete this alert"
                  aria-label={tl('Delete this alert')}
                  onClick={(e) => {
                    e.stopPropagation();
                    setOverAlert(null);
                    deleteAlert(h().alert.id).catch((err) => toast({ tone: 'warn', title: 'Alert not deleted', body: errorText(err) }));
                  }}
                >
                  <Icon name="trash" size={12} />
                </button>
              </div>
            )}
          </Show>
          <Show when={doc.theme['canvas.watermark'] !== 'none'}>
            <div
              class="mx-watermark"
              aria-hidden="true"
              style={{
                '--wm-ch': String(`${symbolOf(market())}, ${tfLabel(timeframe()).toUpperCase()}`.length),
                '--wm-sub-ch': String(venueLabel(market()).length),
              }}
            >
              <span class="sym">{symbolOf(market())}, {tfLabel(timeframe()).toUpperCase()}</span>
              <span class="sub">{venueLabel(market())}</span>
            </div>
          </Show>
          <div class="legend">
            <div class="line">
              <span class="title">{symbolOf(market())}</span>
              <span class="dim where">
                {tfLabel(timeframe())}
                {split() ? ` · TPO ${tl(TPO_SPLITS.find((t) => t.value === split())?.label)}` : ''} · {venueLabel(market())}
                <Show when={fpNote()}>
                  {(note) => (
                    <span class="dim" classList={{ warn: note().warn }} data-tip={note().tip}>
                      {` · ${note().text}`}
                    </span>
                  )}
                </Show>
              </span>
              <Show when={legend()}>
                {(l) => (
                  <>
                    {/* Each figure apart from its letter, coloured as its bar, as TradingView reads them: run together, O3.2316H… was hard to read. */}
                    <span class="num ohlc" classList={{ bull: l().up, bear: !l().up }}>
                      <For each={l().ohlc.split(/\s+/)}>
                        {(part) => (
                          <span>
                            <i>{part[0]}</i>
                            {part.slice(1)}
                          </span>
                        )}
                      </For>
                    </span>
                    <span class="num" classList={{ bull: l().up, bear: !l().up }}>
                      {l().change}
                    </span>
                    <span class="num dim vol">{l().volume}</span>
                  </>
                )}
              </Show>
            </div>
            <Show when={!props.panel.legendShut}>
              <For each={layers()}>{(layer) => <LayerRow label={layerLabel(layer.id, layer.label)} off={hidden().has(layer.id)} onToggle={() => toggleLayer(layer.id)} onRemove={() => removeLayer(layer.id)} onSettings={() => editStudy(layer.id)} />}</For>
            </Show>
            <For each={props.panel.legendShut ? [] : topStudies()}>{(s) => studyRow(s)}</For>
            <For each={props.panel.legendShut ? [] : idxUnavailableStudies()}>
              {(u) => <LayerRow label={`${u.label} · not available for IDX`} off={true} onToggle={() => {}} onRemove={() => removeStudy(u.id)} />}
            </For>
            {/* The list's own handle, under it: folded, the count is all that
                says what is down there. */}
            <Show when={folded() > 0}>
              <button
                class="fold"
                classList={{ shut: props.panel.legendShut }}
                data-tip={props.panel.legendShut ? tlf('Show the {0} layers and indicators', folded()) : 'Hide them'}
                aria-label={props.panel.legendShut ? tlf('Show the {0} layers and indicators', folded()) : tl('Hide the layers and indicators')}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => patchPanel(id, { legendShut: !props.panel.legendShut })}
              >
                <Icon name="chevron" size={11} stroke={2.2} />
                <Show when={props.panel.legendShut}>
                  <span class="count num">{folded()}</span>
                </Show>
              </button>
            </Show>
          </div>
          {/* A pane's own studies at its own top, as TradingView lists them; the one handle above folds them with the rest.
              Its buttons at its top right, by the price axis. */}
          <For each={paneGroups()}>
            {(group) => (
              <>
                <Show when={!props.panel.legendShut}>
                  <div class="legend pane-legend" style={{ top: `${(paneTops().get(group) ?? 0) + 3}px` }}>
                    <For each={paneStudies(group)}>{(s) => studyRow(s)}</For>
                  </div>
                </Show>
                <div class="pane-tools" style={{ top: `${(paneTops().get(group) ?? 0) + 3}px`, left: `${axisX() - 4}px` }} onPointerDown={(e) => e.stopPropagation()}>
                  <Show when={paneMove(group)}>
                    {(m) => (
                      <button data-tip={m().tip} aria-label={m().tip} onClick={() => m().move()}>
                        <Icon name={m().icon} size={15} />
                      </button>
                    )}
                  </Show>
                  <button data-tip="Remove this pane's indicators" aria-label={tl('Remove this pane\'s indicators')} onClick={() => removePane(group)}>
                    <Icon name="trash" size={15} />
                  </button>
                </div>
              </>
            )}
          </For>
          <Show when={alertMenu()}>
            {(m) => (
              <div class="menu" style={{ left: `${m().x}px`, top: `${m().y}px` }} onPointerDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
                <button
                  onClick={() => {
                    setAlertStyling(m().id);
                    setAlertMenu(null);
                  }}
                >
                  {tl('Line style…')}<span class="dim">{tl('colour, opacity, thickness')}</span>
                </button>
                <hr />
                <button
                  onClick={() => {
                    const id = m().id;
                    setAlertMenu(null);
                    deleteAlert(id).catch((err) => toast({ tone: 'warn', title: 'Alert not deleted', body: errorText(err) }));
                  }}
                >
                  {tl('Delete alert')}
                </button>
              </div>
            )}
          </Show>
          <Show when={menu()}>
            {(m) => (
              <div class="menu" style={{ left: `${m().x}px`, top: `${m().y}px` }} onPointerDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
                <Show when={m().tpo}>
                  {(h) => (
                    <>
                      <button onClick={() => tpoEdit(toggleExpanded, h())}>
                        {h().expanded ? tl('Collapse') : tl('Expand')}
                        <span class="dim">{h().expanded ? tl('back to its shape') : tl('a column a bracket')}</span>
                      </button>
                      <button disabled={h().next === null} onClick={() => tpoEdit(mergeRight, h())}>
                        {tl('Merge right')}<span class="dim">→|</span>
                      </button>
                      <button disabled={h().prev === null} onClick={() => tpoEdit(mergeLeft, h())}>
                        {tl('Merge left')}<span class="dim">|←</span>
                      </button>
                      <button disabled={!canSplit(h())} onClick={() => tpoEdit(splitProfile, h())}>
                        {tl('Split profile')}<span class="dim">{h().merged ? tl('into its sessions') : h().splitAt !== null ? tl('at the pointer') : tl('expand it first')}</span>
                      </button>
                      <button classList={{ cur: tpoPrices() }} onClick={() => setTpoPrices((v) => !v)}>
                        {tl('Prices')}<span class="dim">{tpoPrices() ? '▾' : '▸'}</span>
                      </button>
                      <Show when={tpoPrices()}>
                        <For each={h().prices}>
                          {([name, value]) => (
                            <button
                              class="sub"
                              data-tip="Copy it"
                              onClick={() => {
                                const text = formatPrice(value, digitsFor(market(), value));
                                void navigator.clipboard?.writeText(text).then(() => toast({ tone: 'info', title: tlf('{0} copied', name), body: text }, 2_500));
                                setMenu(null);
                              }}
                            >
                              {name}
                              <span class="num">{formatPrice(value, digitsFor(market(), value))}</span>
                            </button>
                          )}
                        </For>
                      </Show>
                      <button
                        onClick={() => {
                          patchPanel(id, { tpoEdits: '' });
                          send({ t: 'resetView', id: sid });
                          setMenu(null);
                        }}
                      >
                        {tl('Reset chart')}<span class="dim">{tl('every profile as it was')}</span>
                      </button>
                      <hr />
                    </>
                  )}
                </Show>
                <Show when={m().fill !== undefined}>
                  <button
                    onClick={() => {
                      const time = m().fill!;
                      setMenu(null);
                      void hand()?.fill(market(), time, tfMs(timeframe()), recorded().get(market()) ?? 0);
                    }}
                  >
                    {tl('Fill footprint')}<span class="dim">{formatClock(m().fill!).slice(0, 5)}</span>
                  </button>
                  <hr />
                </Show>
                <Show when={m().pin !== undefined}>
                  <button
                    onClick={() => {
                      send({ t: 'pinBook', id: sid, time: m().pin! });
                      setMenu(null);
                    }}
                  >
                    {m().pin ? tl('Pin book here') : tl('Unpin book')}
                    <span class="dim">{formatDateTime(m().pin || status().bookPin || 0).slice(0, 16)}</span>
                  </button>
                  <hr />
                </Show>
                <button
                  onClick={() => {
                    send({ t: 'resetView', id: sid });
                    setMenu(null);
                  }}
                >
                  {tl('Reset chart view')}<span class="dim">{tl('auto-scale')}</span>
                </button>
                <Show when={!autoScale()}>
                  <button
                    onClick={() => {
                      send({ t: 'autoScale', id: sid });
                      setMenu(null);
                    }}
                  >
                    {tl('Auto-scale price')}<span class="dim">{tl('follow the bars')}</span>
                  </button>
                </Show>
                <button
                  onClick={() => {
                    patchPanel(id, { log: !props.panel.log });
                    setMenu(null);
                  }}
                >
                  {props.panel.log ? tl('Linear price scale') : tl('Logarithmic price scale')}
                </button>
                <button
                  onClick={() => {
                    setMenu(null);
                    setOverlay({ kind: 'indicators', panelId: id });
                  }}
                >
                  {tl('Add indicator…')}
                </button>
                <hr />
                <button
                  disabled={offline() !== null}
                  onClick={() => {
                    setMenu(null);
                    setTool('horizontal');
                  }}
                >
                  {tl('Draw a level')}<span class="dim">{tl('tool')}</span>
                </button>
              </div>
            )}
          </Show>
        </div>
        <Show when={tester()?.open && testerBeside()}>{testerView()}</Show>
      </div>

      <Show when={studyEditing()?.panelId === id && studyEditing()!.id} keyed>
        {(target) => <StudySettings panel={props.panel} slotId={sid} target={target} meta={(study) => studies().find((s) => s.id === study)} anchor={box} onClose={() => setStudyEditing(null)} onRemove={(id) => { setStudyEditing(null); removeStudy(id); }} />}
      </Show>
      {/* Keyed on the id, not the alert: the list is reloaded now and then, and
          a fresh copy of the same alert must not start the dialog over. */}
      <Show when={alertStyling()} keyed>
        {(alertId) => (
          <Show when={untrack(() => alertState.alerts.find((x) => x.id === alertId))}>
            {(a) => (
              <AlertStyleSettings
                title={titleOf(a())}
                style={a().style}
                onPreview={(style) => setAlertDraft({ id: alertId, style })}
                onApply={(style) => {
                  setAlertStyling(null);
                  // The draft stays drawn until the saved style replaces it, so the
                  // line does not flick back to its old look for the round trip.
                  setAlertDraft({ id: alertId, style });
                  styleAlert(alertId, style)
                    .catch((err) => toast({ tone: 'warn', title: 'Alert style not saved', body: errorText(err) }))
                    .finally(() => setAlertDraft((d) => (d?.style === style ? null : d)));
                }}
                onCancel={() => {
                  setAlertStyling(null);
                  setAlertDraft(null);
                }}
              />
            )}
          </Show>
        )}
      </Show>

      {/* Keyed on the id alone: each previewed change must not remount the dialog. */}
      <Show when={editing()} keyed>
        {(editId) => {
          const d = untrack(() => drawings().find((x) => x.id === editId));
          return (
            <Show when={d}>
              {(drawing) => (
                <DrawingSettings
                  drawing={drawing()}
                  points={() => drawings().find((x) => x.id === editId)?.points}
                  precision={untrack(() => price()?.precision ?? 2)}
                  onPreview={(patch) => previewDrawing(editId, patch)}
                  onCommit={(patch) => commitDrawing(drawing(), patch)}
                  onCancel={() => setEditing(null)}
                />
              )}
            </Show>
          );
        }}
      </Show>

      <Show when={layersOpen() === id}>
        <LayersPanel target={() => (controllersChanged(), chartControllers.get(id))} onClose={() => setLayersOpen(null)} />
      </Show>
      <Show when={drawSheet()}>
        <DrawingSheet target={() => (controllersChanged(), chartControllers.get(id))} onClose={() => setDrawSheet(false)} />
      </Show>
      <Show when={shareSession()}>
        {(session) => (
          <ShareModal
            market={session().market}
            symbol={session().symbol}
            timeframe={session().timeframe}
            tfLabel={session().tfLabel}
            fileName={session().fileName}
            render={session().render}
            onClose={closeShare}
          />
        )}
      </Show>
      <div
        class="rangebar"
        classList={{ mbar: mobile(), 'has-charts': mobile() && layoutCharts().length > 1, 'has-layout': mobile() && !props.training && panelCount() > 1 }}
        onPointerDown={onMbarDown}
        onPointerUp={onMbarUp}
        onPointerCancel={() => {
          mbarSwipe = null;
        }}
      >
        <Show
          when={!mobile()}
          fallback={
            <>
              <Show when={!props.training}>
                {symbolPill()}
                <div class="mx-tf-group">
                  <button
                    class="mx-tf-btn num on tf-now"
                    aria-label={tlf('{0} · every timeframe', tfName(timeframe()))}
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={(e) => openTfMenu(e.currentTarget)}
                  >
                    <span>{tfLabel(timeframe())}</span>
                    <Icon name="chevron" size={10} />
                  </button>
                </div>
              </Show>
              <Show when={!props.training && layoutCharts().length > 1}>
                <div class="mx-tf-group mbar-charts">
                  <button
                    class="mx-tf-btn num mbar-chart-btn"
                    classList={{ on: chartMenu() !== null }}
                    aria-haspopup="menu"
                    aria-expanded={chartMenu() !== null}
                    aria-label={tl('Charts')}
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={(e) => openChartMenu(e.currentTarget)}
                  >
                    <Icon name="candles" size={12} />
                    <span>{`${Math.max(1, chartIndex() + 1)}/${layoutCharts().length}`}</span>
                    <Icon name="chevron" size={9} />
                  </button>
                </div>
              </Show>
              <div class="mx-tf-group mbar-draw">
                <button class="mx-tf-btn draw-btn" aria-label={tl('Drawing tools')} onClick={() => setDrawSheet(true)}>
                  <IconTile name="tools" tone="blue" size={12} compact />
                  <Icon name="chevron" size={10} />
                </button>
                <Show when={favsOnChart() && drawFavs().length > 0}>
                  <For each={drawFavs()}>
                    {(k) => (
                      <button class="mx-tf-btn draw-fav" classList={{ on: armedTool() === k }} aria-label={tl(toolName(k))} onClick={() => setArmedTool(armedTool() === k ? '' : k)}>
                        <IconTile name={TOOLS.find((t) => t.kind === k)!.icon} tone={toneOfDrawKind(k)} size={12} compact />
                      </button>
                    )}
                  </For>
                </Show>
              </div>
            </>
          }
        >
          <For each={RANGES}>
            {(r) => (
              <button class="tb num range" data-tip={r.days === null ? 'Every loaded bar' : tlf('Zoom to the last {0}', r.label)} onClick={() => showRange(r.days)}>
                {tl(r.label)}
              </button>
            )}
          </For>
        </Show>
        <span class="spacer" />
        <Show when={status().error}>{(err) => <span class="warn" data-tip={err()}>▲ {err()} · </span>}</Show>
        <span class="dim num bars-info" data-tip={status().source === 'archive' ? 'Stored history, with the exchange filling the newest bars' : status().source === 'ratio' ? 'One market priced in the other: each bar of the first divided by the same bar of the second' : 'Candles from the exchange; this market is not archived here'}>
          {status().loading ? 'loading… · ' : ''}
          {status().bars.toLocaleString('en-US')} {tl('bars')}{status().source ? ` · ${status().source}` : ''} · {zoneLabel()}
        </span>
        {/* With more than one thing on screen: this chart alone, and back. */}
        <Show when={!props.training && !mobile() && doc.root.kind === 'split'}>
          <button
            class="tb maxbtn"
            classList={{ on: isMaximized() }}
            aria-label={isMaximized() ? tl('Minimize, back to the layout') : tl('Maximize this chart')}
            data-tip={isMaximized() ? 'Back to the layout · alt ↵' : 'This chart alone, filling the workspace · alt ↵'}
            onClick={() => toggleMaximized(id)}
          >
            <Icon name={isMaximized() ? 'minimize' : 'maximize'} size={11} />
            <span>{isMaximized() ? tl('Minimize') : tl('Maximize')}</span>
          </button>
        </Show>
        <span class="sep" />
        <div class="mbar-scale">
          <button
            classList={{ 'mx-tf-btn': mobile(), tb: !mobile(), on: autoScale() }}
            data-tip="Auto scale: the price axis follows the bars on screen. Dragging the chart up or down, or dragging the price axis, turns it off; click to turn it back on."
            onClick={() => send({ t: 'autoScale', id: sid })}
          >
            <span>AUTO</span>
          </button>
          <button classList={{ 'mx-tf-btn': mobile(), tb: !mobile(), on: !props.panel.log }} data-tip="Linear price axis" onClick={() => patchPanel(id, { log: false })}>
            <span>LIN</span>
          </button>
          <button classList={{ 'mx-tf-btn': mobile(), tb: !mobile(), on: props.panel.log }} data-tip="Logarithmic price axis: equal percentage moves take equal space" onClick={() => patchPanel(id, { log: true })}>
            <span>LOG</span>
          </button>
          <button classList={{ 'mx-tf-btn': mobile(), 'mbar-reset': mobile(), tb: !mobile() }} data-tip="Reset view: the last bars, every axis autoscaling" onClick={() => send({ t: 'resetView', id: sid })}>
            <Icon name="reset" size={11} />
          </button>
        </div>
        <Show when={mobile() && !props.training && panelCount() > 1}>
          <button
            class="mlayout-toggle mbar-layout-btn"
            aria-label={tl('Show whole layout')}
            title={tl('Show whole layout')}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={() => setMobileView('layout')}
          >
            <Icon name="collapse" size={15} />
          </button>
        </Show>
      </div>
      <Show when={tester()?.open && !testerBeside()}>{testerView()}</Show>
    </div>
  );
}

function LayerRow(props: {
  label: string;
  off: boolean;
  onToggle(): void;
  onRemove?: () => void;
  onSettings?: () => void;
  values?: { color: string; text: () => string }[];
  stats?: { label: string; value: string }[];
}) {
  return (
    <div class="layer" classList={{ off: props.off }}>
      <span
        class="name"
        onDblClick={(e) => {
          // Not the chart's own double click as well.
          e.stopPropagation();
          props.onSettings?.();
        }}
      >
        {tl(props.label)}
      </span>
      {/* After the first figure the rest are extra: a narrow chart leaves them out (styles.css). */}
      <For each={props.values ?? []}>
        {(v, i) => (
          <span class="val" classList={{ extra: i() > 0 }} style={{ color: v.color }}>
            {v.text()}
          </span>
        )}
      </For>
      <For each={props.stats ?? []}>
        {(s) => (
          <span class="dim">
            {tl(s.label)} <span class="val muted">{s.value}</span>
          </span>
        )}
      </For>
      {/* Only the buttons keep the press: a drag that starts on the legend text still pans. */}
      {/* Hide first, then settings, as TradingView has them. */}
      <span class="btns" onPointerDown={(e) => e.stopPropagation()}>
        <button data-tip={props.off ? 'Show' : 'Hide'} aria-label={props.off ? tl('Show') : tl('Hide')} onClick={() => props.onToggle()}>
          <Icon name={props.off ? 'eyeOff' : 'eye'} size={15} />
        </button>
        <Show when={props.onSettings}>
          {(open) => (
            <button data-tip="Settings" aria-label={tl('Settings')} onClick={() => open()()}>
              <Icon name="settings" size={15} />
            </button>
          )}
        </Show>
        <Show when={props.onRemove}>
          {(remove) => (
            <button data-tip="Remove" aria-label={tl('Remove')} onClick={() => remove()()}>
              <Icon name="trash" size={15} />
            </button>
          )}
        </Show>
      </span>
    </div>
  );
}

/**
 * Stream state and the last price. The decimals only ever grow, so the number
 * keeps its width as prints land on round prices, and it holds the colour of
 * the last change through unchanged prints.
 */
function LiveBadge(props: { market: string; live: LiveStatus; relayed: boolean; latency?: { direct?: number; server?: number }; historyRelayed?: boolean; price: LastPrice | null; replay: boolean }) {
  let digits = 0;
  createEffect(
    on(
      () => props.market,
      () => {
        digits = 0;
      },
    ),
  );
  // The same move the tab title's arrow shows.
  const direction = () => props.price?.direction ?? 0;
  const text = () => {
    const p = props.price;
    if (!p || !Number.isFinite(p.price)) return '';
    // The chart's own precision stands, even past the cap that keeps float noise out.
    digits = Math.max(p.precision, Math.min(MAX_PRICE_DECIMALS, Math.max(digits, decimalsOf(p.price))));
    return formatPrice(p.price, digits);
  };
  const state = () => (props.replay ? REPLAY_BADGE : LIVE[props.live]);
  const tip = () => {
    const head =
      props.live === 'off'
        ? tl(state().title)
        : tlf(
            props.relayed
              ? '{0} Live data through the Muara server, because a direct connection to the exchange failed or is blocked on this network.'
              : '{0} Live data straight from the exchange.',
            tl(state().title),
          );
    const lines = [head];
    // The route badge reads SERVER: what most often lets the browser go direct again.
    if (props.live !== 'off' && props.relayed) lines.push(tl('This network blocks a direct connection to the exchange. Turning on Secure DNS in your browser settings often fixes it.'));
    if (props.live !== 'off' && props.latency) {
      const parts: string[] = [];
      if (props.latency.direct !== undefined && Number.isFinite(props.latency.direct)) {
        parts.push(`Direct ${Math.round(props.latency.direct)} ms`);
      }
      if (props.latency.server !== undefined && Number.isFinite(props.latency.server)) {
        parts.push(`Server ${Math.round(props.latency.server)} ms`);
      }
      if (parts.length > 0) lines.push(parts.join(' · '));
    }
    if (props.historyRelayed !== undefined) {
      lines.push(tl(props.historyRelayed ? 'History: through the Muara server' : 'History: from the exchange'));
    }
    return lines.join('\n');
  };
  return (
    <span class="live" data-tip={tip()}>
      <span class={`state ${state().tone}`} classList={{ pulse: props.live === 'connecting' || props.live === 'retrying' }}>
        {tl(state().label)}
      </span>
      {/* Which way live data arrives: straight from the exchange or through the Muara server. */}
      <Show when={props.live !== 'off'}>
        <span class={`route ${props.relayed ? 'warn' : 'bull'}`}>{props.relayed ? 'SERVER' : 'DIRECT'}</span>
      </Show>
      <span class="num" classList={{ bull: direction() > 0, bear: direction() < 0, muted: direction() === 0 }}>
        {text()}
      </span>
    </span>
  );
}
