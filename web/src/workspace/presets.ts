/**
 * Layouts to start from, in the Layouts menu: Classic, the first visit's;
 * Multi-timeframe, one ticker at four timeframes; Order flow, the footprint
 * and its profile with the flow and liquidations under them; and DOM & Tape,
 * a one-minute chart beside the order book and every trade. Picking one lays
 * out the panels; the workspace keeps its theme, favourite timeframes and
 * watchlists.
 */
import { DEFAULT_MARKET } from '../lib/markets';
import { bareChart, defaultWorkspace, LINK_COLORS, newPanel, tabsFor, uid, type ChartPanelState, type LayoutNode, type LinkColor, type LinkState, type Panel, type WatchlistPanelState, type WorkspaceDoc } from './model';

export interface LayoutPreset {
  id: string;
  name: string;
  /** What it is, for the menu. */
  note: string;
  build(): Pick<WorkspaceDoc, 'root' | 'panels' | 'links' | 'sync'>;
}

const split = (dir: 'row' | 'column', sizes: number[], children: LayoutNode[]): LayoutNode => ({ kind: 'split', id: uid('split'), dir, sizes, children });
const links = (green: LinkState): Record<LinkColor, LinkState> => Object.fromEntries(LINK_COLORS.map((c) => [c, c === 'green' ? green : { market: DEFAULT_MARKET, timeframe: '1h' }])) as Record<LinkColor, LinkState>;
const byId = (...panels: Panel[]): Record<string, Panel> => Object.fromEntries(panels.map((p) => [p.id, p]));

export const LAYOUTS: readonly LayoutPreset[] = [
  {
    id: 'why-order-flow',
    name: 'WHY Order Flow',
    note: 'BTC 5m: Session TPO, GEX Levels, Liquidity Heatmap (7–21%), Big traders (25), Volume Bubble Delta (ready), VPVR, CVD, Watchlist & DOM',
    build: () => {
      const green = { market: 'binance-perp:BTCUSDT', timeframe: '5m' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        studies: 'sessiontpo:0:23:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,vpvr:200:70:14:0,cvd:0:0:0',
        hidden: 'ribbon,volume,liquidations,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0:0',
        removed: 'ribbon,volume,liquidations',
        studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
        paneWeights: 'price:3.209,cvd:0.791',
        legendShut: true,
        heatScale: 5,
      };
      const watchlist = newPanel('watchlist', at);
      const dom = { ...newPanel('dom', at), unit: 'usd' as const };
      const sideTabs = tabsFor(watchlist, dom);
      sideTabs.active = dom.id;
      return {
        root: split('row', [0.8, 0.2], [tabsFor(chart), sideTabs]),
        panels: byId(chart, watchlist, dom),
        links: links(green),
        sync: { symbol: false, interval: false, crosshair: false, time: false },
      };
    },
  },
  {
    id: 'why-compare',
    name: 'WHY Compare',
    note: 'Dual chart compare: Main BTC 5m (Session TPO, GEX, Liquidity Heatmap, Big traders 20, CVD) + Compare SOL 5m (Big traders 200, GEX, Order Book Profile 5×, VPVR), Watchlist & DOM',
    build: () => {
      const green = { market: 'binance-perp:BTCUSDT', timeframe: '5m' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        studies: 'sessiontpo:0:25:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:20:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,cvd:0:0:0',
        hidden: 'ribbon,volume,liquidations,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0:0',
        removed: 'ribbon,volume,liquidations',
        studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
        paneWeights: 'price:3.284,cvd:0.716',
        legendShut: true,
        heatScale: 5,
      };
      const watchlist = { ...newPanel('watchlist', at), detailOpen: false };
      const dom = { ...newPanel('dom', at), unit: 'usd' as const };
      const sideTabs = tabsFor(watchlist, dom);
      sideTabs.active = watchlist.id;
      const compareChart: ChartPanelState = {
        ...bareChart({ link: null, market: 'binance-perp:SOLUSDT', timeframe: '5m' }),
        studies: 'bigtraders:0:200:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:4:500:0:500:0,gex:3:2:3:7:0:1:0:0,bookheat:0:100:25:1:1:3:61:2:0:0:0:0:1:0:1:0:0:5,vpvr:200:70:14:0',
        hidden: 'ribbon,ema200,volume,liquidations',
        removed: 'ribbon,volume,liquidations',
        legendShut: true,
        heatScale: 5,
      };
      return {
        root: split('row', [0.76, 0.24], [tabsFor(chart), split('column', [0.5, 0.5], [sideTabs, tabsFor(compareChart)])]),
        panels: byId(chart, watchlist, dom, compareChart),
        links: links(green),
        sync: { symbol: false, interval: false, crosshair: false, time: false },
      };
    },
  },
  {
    id: 'scalping',
    name: 'Scalping',
    note: 'BTC 1m scalping: Bid × Ask footprint with signals and naked POCs, Liquidity Heatmap, Big traders, Volume Bubble Delta, VPVR and CVD; a 5m context chart, DOM, Tape and Liquidations',
    build: () => {
      const green = { market: 'binance-perp:BTCUSDT', timeframe: '1m' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        footprint: true,
        footprintMode: 'ba',
        footprintSignals: true,
        footprintNakedPoc: true,
        studies: 'bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,vpvr:200:70:14:0,cvd:0:0:0',
        hidden: 'ribbon,ema200,volume,liquidations',
        removed: 'ribbon,volume,liquidations',
        studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
        paneWeights: 'price:3.2,cvd:0.8',
        legendShut: true,
        heatScale: 5,
      };
      const contextChart: ChartPanelState = {
        ...bareChart({ link: null, market: green.market, timeframe: '5m' }),
        studies: 'vpvr:200:70:14:0',
        hidden: 'ribbon,ema200,liquidations',
        legendShut: true,
      };
      const dom = { ...newPanel('dom', at), unit: 'usd' as const };
      const tape = newPanel('tape', at);
      const liquidations = newPanel('liquidations', at);
      const watchlist = newPanel('watchlist', at);
      return {
        root: split('row', [0.62, 0.18, 0.2], [
          split('column', [0.72, 0.28], [tabsFor(chart), tabsFor(contextChart)]),
          tabsFor(dom),
          split('column', [0.62, 0.38], [tabsFor(tape), tabsFor(liquidations, watchlist)]),
        ]),
        panels: byId(chart, contextChart, dom, tape, liquidations, watchlist),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: true },
      };
    },
  },
  {
    id: 'blank',
    name: 'Blank',
    note: 'Clean chart with Visible Range Volume Profile (VPVR) beside Watchlist, DOM and Liquidations',
    build: () => {
      const d = defaultWorkspace();
      return { root: d.root, panels: d.panels, links: d.links, sync: d.sync };
    },
  },
  {
    id: 'multi-timeframe',
    name: 'Multi-timeframe',
    note: 'One ticker at 4h, 1h, 15m and 5m, kept on the same ticker; crosshairs in step',
    build: () => {
      // The first chart holds the green link, so the side panels follow the ticker the four share.
      const green = { market: DEFAULT_MARKET, timeframe: '4h' };
      const charts = ['4h', '1h', '15m', '5m'].map((timeframe, i) => ({ ...bareChart({ link: i === 0 ? 'green' : null, market: DEFAULT_MARKET, timeframe }), hidden: 'liquidations' }));
      const at = { link: 'green' as const, ...green };
      const watchlist = newPanel('watchlist', at);
      const flow = newPanel('flow', at);
      const signals = newPanel('signals', at);
      const alerts = newPanel('alerts', at);
      const liquidations = newPanel('liquidations', at);
      const [a, b, c, d] = charts as [ChartPanelState, ChartPanelState, ChartPanelState, ChartPanelState];
      return {
        root: split('row', [0.8, 0.2], [
          split('column', [0.5, 0.5], [split('row', [0.5, 0.5], [tabsFor(a), tabsFor(b)]), split('row', [0.5, 0.5], [tabsFor(c), tabsFor(d)])]),
          split('column', [0.6, 0.4], [tabsFor(watchlist, flow, signals, alerts), tabsFor(liquidations)]),
        ]),
        panels: byId(...charts, watchlist, flow, signals, alerts, liquidations),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: false },
      };
    },
  },
  {
    id: 'liquidation-hunt',
    name: 'Liquidation hunt',
    note: 'Liquidation heatmap (Model 1) behind candles, Liquidations, Open Interest, Funding Rate, and Market Watchlist',
    build: () => {
      const green = { market: DEFAULT_MARKET, timeframe: '1h' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        studies: 'liqheat:1:100:0:1:1,liq,oi,funding',
        hidden: 'ribbon,ema200',
        paneWeights: 'price:3,fd1:1,oi:1,fd0:1',
        legendShut: false,
      };
      const watchlist = newPanel('watchlist', at);
      const liquidations = newPanel('liquidations', at);
      const gex = newPanel('gex', at);
      return {
        root: split('row', [0.78, 0.22], [tabsFor(chart), tabsFor(watchlist, liquidations, gex)]),
        panels: byId(chart, watchlist, liquidations, gex),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: true },
      };
    },
  },
  {
    id: 'order-flow',
    name: 'Order flow',
    note: 'Resting liquidity heatmap and footprint signals behind candles, Taker Buy/Sell Value, Futures CVD, and DOM',
    build: () => {
      const green = { market: DEFAULT_MARKET, timeframe: '1h' };
      const at = { link: 'green' as const, ...green };
      const footprint: ChartPanelState = {
        ...bareChart(at),
        footprint: true,
        footprintMode: 'prof',
        footprintSignals: true,
        footprintNakedPoc: true,
        studies: 'bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0,taker,futcvd',
        hidden: 'ribbon,ema200,liquidations',
        paneWeights: 'price:3,fd2:1,fd7:1',
      };
      const dom = newPanel('dom', at);
      const flow = newPanel('flow', at);
      const liquidations = newPanel('liquidations', at);
      const watchlist = newPanel('watchlist', at);
      return {
        root: split('row', [0.74, 0.26], [
          split('column', [0.74, 0.26], [tabsFor(footprint), split('row', [0.5, 0.5], [tabsFor(flow), tabsFor(liquidations)])]),
          tabsFor(dom, watchlist),
        ]),
        panels: byId(footprint, dom, flow, liquidations, watchlist),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: true },
      };
    },
  },
  {
    id: 'derivatives-sentiment',
    name: 'Derivatives sentiment',
    note: 'Aggregated OI, Funding Rate, Long/Short Ratio, Crypto Fear & Greed, and GEX Key Levels',
    build: () => {
      const green = { market: DEFAULT_MARKET, timeframe: '4h' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        studies: 'oi,funding,ls,fng,gex:0:2:3',
        hidden: 'ribbon,ema200',
        paneWeights: 'price:3,oi:1,fd0:1,fd3:1,fd4:1',
      };
      const gex = newPanel('gex', at);
      const liquidations = newPanel('liquidations', at);
      const watchlist = newPanel('watchlist', at);
      return {
        root: split('row', [0.78, 0.22], [tabsFor(chart), split('column', [0.5, 0.5], [tabsFor(gex, watchlist), tabsFor(liquidations)])]),
        panels: byId(chart, gex, liquidations, watchlist),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: true },
      };
    },
  },
  {
    id: 'spot-vs-futures',
    name: 'Spot vs futures',
    note: 'Aggregated Futures CVD, Aggregated Spot CVD, Futures/Spot Volume Ratio, and Coinbase Premium Index',
    build: () => {
      const green = { market: DEFAULT_MARKET, timeframe: '1h' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = {
        ...bareChart(at),
        studies: 'futcvd,spotcvd,futspot,premium',
        hidden: 'ribbon,ema200',
        paneWeights: 'price:3,fd7:1,fd8:1,fd6:1,fd5:1',
      };
      const flow = newPanel('flow', at);
      const watchlist = newPanel('watchlist', at);
      return {
        root: split('row', [0.78, 0.22], [tabsFor(chart), split('column', [0.5, 0.5], [tabsFor(watchlist), tabsFor(flow)])]),
        panels: byId(chart, flow, watchlist),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: true, time: true },
      };
    },
  },
  {
    id: 'dom-tape',
    name: 'DOM & Tape',
    note: 'A one-minute chart beside the order book and every trade as it prints, with liquidations and flow under the chart',
    build: () => {
      // All on the green link: a new ticker in the chart is a new book and tape.
      const green = { market: DEFAULT_MARKET, timeframe: '1m' };
      const at = { link: 'green' as const, ...green };
      const chart: ChartPanelState = { ...bareChart(at), hidden: 'ribbon,ema200', legendShut: false };
      const dom = newPanel('dom', at);
      const tape = newPanel('tape', at);
      const liquidations = newPanel('liquidations', at);
      const flow = newPanel('flow', at);
      const watchlist = newPanel('watchlist', at);
      const values = newPanel('values', at);
      const signals = newPanel('signals', at);
      const alerts = newPanel('alerts', at);
      return {
        root: split('row', [0.47, 0.31, 0.22], [
          split('column', [0.7, 0.3], [tabsFor(chart), split('row', [0.5, 0.5], [tabsFor(liquidations), tabsFor(flow)])]),
          tabsFor(dom),
          split('column', [0.62, 0.38], [tabsFor(tape), tabsFor(watchlist, values, signals, alerts)]),
        ]),
        panels: byId(chart, dom, tape, liquidations, flow, watchlist, values, signals, alerts),
        links: links(green),
        sync: { symbol: true, interval: false, crosshair: false, time: false },
      };
    },
  },
];

/** Lays the workspace out as `preset`, keeping its theme, favourite timeframes and watchlists. */
export function applyLayout(doc: WorkspaceDoc, preset: LayoutPreset): void {
  const lists = watchlists(doc);
  Object.assign(doc, preset.build(), { name: preset.name });
  keepWatchlists(doc, lists);
}

type List = Pick<WatchlistPanelState, 'markets' | 'collapsed' | 'flags'>;

/** The watchlist panels, in the order the layout shows them. */
function placedWatchlists(doc: WorkspaceDoc): WatchlistPanelState[] {
  const ids = (node: LayoutNode): string[] => (node.kind === 'tabs' ? node.panels : node.children.flatMap(ids));
  return ids(doc.root).flatMap((id) => {
    const p = doc.panels[id];
    return p?.type === 'watchlist' ? [p] : [];
  });
}

/** The watchlists' markets, sections, folds and flags, copied. */
export const watchlists = (doc: WorkspaceDoc): List[] => placedWatchlists(doc).map((p) => ({ markets: [...p.markets], collapsed: [...p.collapsed], flags: { ...p.flags } }));

/**
 * A reader's lists are theirs, not the layout's: whatever layout comes in —
 * a recommended one, a saved one, a file — its watchlists take the lists the
 * one before had, first to first. One it has more of keeps its own.
 */
export function keepWatchlists(doc: WorkspaceDoc, lists: readonly List[]): void {
  placedWatchlists(doc).forEach((p, i) => {
    const list = lists[i];
    if (list) Object.assign(p, { markets: [...list.markets], collapsed: [...list.collapsed], flags: { ...list.flags } });
  });
}
