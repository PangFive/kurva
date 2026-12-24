/**
 * Workspaces as tabs along the top bar, each its own layout, charts and
 * drawings, and templates to open new ones from: the four built in, and the
 * reader's own saved from a workspace in use.
 *
 * The workspace in use lives in the store (store.ts) as it always has; the
 * others wait in this browser, each under its own key, until picked. Picking
 * one keeps the reader's watchlists, theme and favourite timeframes, as opening
 * a layout does: those are the reader's, not a workspace's.
 *
 * A drawing belongs to the workspace it was drawn in (lib/workspace-scope), so
 * a line on BTCUSDT here is not on BTCUSDT there. A template can carry its
 * drawings; opening it copies them into the new workspace.
 */
import { batch, createSignal } from 'solid-js';
import { unwrap } from 'solid-js/store';
import { api, type ChartKind } from '../lib/api';
import { dropPref, readJson, writePref } from '../lib/prefs';
import { BOOK_HEAT_FIRST } from '../lib/legacy-ids';
import { studyTitle } from '../lib/study-schema';
import { toast } from '../lib/toasts';
import { MAIN_WORKSPACE, setWorkspaceScope } from '../lib/workspace-scope';
import type { DrawingPoint } from '../engine/protocol';
import type { Style } from '../lib/drawing-style';
import { DEFAULT_MARKET } from '../lib/markets';
import { DEFAULT_TIMEFRAME, LINK_COLORS, newPanel, tabsFor, uid, validate, type ChartPanelState, type LayoutNode, type LinkColor, type LinkState, type Panel, type SyncState, type WorkspaceDoc } from './model';
import { keepWatchlists, watchlists } from './presets';
import { doc, marketOf, saveNow, targetChart, timeframeOf, update } from './store';

export interface WorkspaceTab {
  id: string;
  name: string;
}

/** What a workspace is made of, apart from what stays the reader's. */
export type Layout = Pick<WorkspaceDoc, 'root' | 'panels' | 'links' | 'sync'>;

/** A drawing as a template keeps it: where it goes, and what it is. */
export interface KeptDrawing {
  market: string;
  chart: ChartKind;
  timeframe: string;
  kind: string;
  points: DrawingPoint[];
  label: string | null;
  style: Style;
}

/** The look of a template's picture: heatmaps behind, volume, lines and panes under. */
export interface Look {
  heat?: ('liq' | 'book')[];
  volume?: boolean;
  lines?: number;
  band?: boolean;
  bubbles?: boolean;
  profile?: boolean;
  subs?: ('line' | 'hist' | 'area')[];
}

export interface Template {
  id: string;
  name: string;
  /** Built in, or the reader's own. */
  source: 'builtin' | 'mine';
  /** When it was saved; 0 for one built in. */
  time: number;
  layout: Layout;
  drawings: KeptDrawing[];
  look: Look;
}

const LIST_KEY = 'workspaces';
const TEMPLATES_KEY = 'workspaceTemplates';
const docKey = (id: string): string => `workspace:${id}`;
const NAME_MAX = 40;

// ---------------------------------------------------------------- tabs

interface TabsState {
  active: string;
  tabs: WorkspaceTab[];
}

const firstName = (): string => (doc.name && doc.name !== 'Default' ? doc.name : 'Workspace 1');

function readTabs(): TabsState {
  const raw = readJson(LIST_KEY) as { active?: unknown; tabs?: unknown } | null;
  const tabs = Array.isArray(raw?.tabs)
    ? raw.tabs.flatMap((t: unknown) => {
        const o = t as { id?: unknown; name?: unknown };
        return typeof o?.id === 'string' && typeof o.name === 'string' && /^[\w-]{1,40}$/.test(o.id) ? [{ id: o.id, name: o.name.slice(0, NAME_MAX) }] : [];
      })
    : [];
  if (tabs.length === 0) return { active: MAIN_WORKSPACE, tabs: [{ id: MAIN_WORKSPACE, name: firstName() }] };
  const active = typeof raw?.active === 'string' && tabs.some((t) => t.id === raw.active) ? raw.active : tabs[0]!.id;
  return { active, tabs };
}

const [tabsState, setTabsState] = createSignal<TabsState>(readTabs());
setWorkspaceScope(tabsState().active);

export const workspaceTabs = (): WorkspaceTab[] => tabsState().tabs;
export const activeWorkspace = (): string => tabsState().active;

function setTabs(next: TabsState): void {
  setTabsState(next);
  writePref(LIST_KEY, JSON.stringify(next));
}

/** A new name: `Workspace 3` when there are two, or the next not taken. */
export function nextWorkspaceName(): string {
  const taken = new Set(workspaceTabs().map((t) => t.name));
  let n = workspaceTabs().length + 1;
  while (taken.has(`Workspace ${n}`)) n++;
  return `Workspace ${n}`;
}

/** Into the store: the layout and the name, the reader's own lists and look kept. */
function take(layout: Layout, name: string): void {
  update((d) => {
    const lists = watchlists(d);
    Object.assign(d, { name, root: layout.root, panels: layout.panels, links: layout.links, sync: layout.sync });
    keepWatchlists(d, lists);
  });
}

const current = (): Layout => {
  const d = structuredClone(unwrap(doc));
  return { root: d.root, panels: d.panels, links: d.links, sync: d.sync };
};

/** The workspace in use put away under its key, to be picked again. */
function putAway(): void {
  saveNow();
  writePref(docKey(activeWorkspace()), JSON.stringify(unwrap(doc)));
}

const panelDisposers = new Set<(panelId: string) => void>();

/** Registers a cleanup hook run once a panel is no longer present in any open workspace. */
export function onPanelClosed(fn: (panelId: string) => void): () => void {
  panelDisposers.add(fn);
  return () => panelDisposers.delete(fn);
}

/** True while `panelId` belongs to the active workspace or any background open workspace tab. */
export function isPanelInOpenWorkspaces(panelId: string): boolean {
  if (panelId in doc.panels) return true;
  for (const tab of tabsState().tabs) {
    const saved = readJson(docKey(tab.id)) as Partial<WorkspaceDoc> | null;
    if (saved?.panels && panelId in saved.panels) return true;
  }
  return false;
}

export function switchWorkspace(id: string): void {
  const s = tabsState();
  if (id === s.active) return;
  const tab = s.tabs.find((t) => t.id === id);
  const next = validate(readJson(docKey(id)));
  if (!tab || !next) {
    toast({ tone: 'warn', title: 'Workspace not opened', body: 'This browser no longer holds it.' });
    return;
  }
  putAway();
  batch(() => {
    // The drawings the charts ask for next are this workspace's.
    setWorkspaceScope(id);
    setTabs({ ...s, active: id });
    take(next, tab.name);
    dropPref(docKey(id));
  });
}

/** Opens `layout` as a new workspace called `name`, its drawings copied in first. */
async function open(layout: Layout, name: string, drawings: readonly KeptDrawing[]): Promise<void> {
  const id = uid('ws');
  if (drawings.length > 0) await plant(drawings, id);
  const s = tabsState();
  putAway();
  batch(() => {
    setWorkspaceScope(id);
    setTabs({ active: id, tabs: [...s.tabs, { id, name: name.slice(0, NAME_MAX) }] });
    take(fresh(layout), name.slice(0, NAME_MAX));
  });
}

export function renameWorkspace(id: string, name: string): void {
  const s = tabsState();
  const clean = name.trim().slice(0, NAME_MAX);
  if (!clean) return;
  setTabs({ ...s, tabs: s.tabs.map((t) => (t.id === id ? { ...t, name: clean } : t)) });
  if (id === s.active) update((d) => void (d.name = clean));
}

/** Closes a workspace and deletes the drawings made in it. The last one stays. */
export async function closeWorkspace(id: string): Promise<void> {
  const s = tabsState();
  if (s.tabs.length <= 1) return;
  const at = s.tabs.findIndex((t) => t.id === id);
  if (at < 0) return;
  const closingActive = id === s.active;
  const gone = closingActive ? current() : validate(readJson(docKey(id)));
  if (closingActive) switchWorkspace(s.tabs[at + 1]?.id ?? s.tabs[at - 1]!.id);
  dropPref(docKey(id));
  const left = tabsState();
  setTabs({ ...left, tabs: left.tabs.filter((t) => t.id !== id) });
  if (gone) {
    for (const pid of Object.keys(gone.panels)) {
      if (!isPanelInOpenWorkspaces(pid)) {
        for (const dispose of panelDisposers) dispose(pid);
      }
    }
    for (const market of chartMarkets(gone)) {
      for (const chart of ['candles', 'tpo'] as const) await api.clearDrawings(market, '', chart, id).catch(() => undefined);
    }
  }
}

/** A workspace with nothing on its chart but the candles, on the chart in use's market and timeframe. */
export async function blankWorkspace(): Promise<void> {
  await open(chartWorkspace(newPanel('chart', here()) as ChartPanelState), nextWorkspaceName(), []);
}

/** The workspace in use again, as a new one, its drawings with it. */
export async function duplicateWorkspace(): Promise<void> {
  const name = workspaceTabs().find((t) => t.id === activeWorkspace())?.name ?? doc.name;
  await open(current(), `${name} copy`, await gather(current(), activeWorkspace()));
}

/** Opens a template as a new workspace. */
export async function openTemplate(t: Template): Promise<void> {
  await open(t.source === 'builtin' ? builtinLayout(t.id) : t.layout, t.name, t.drawings);
}

// ---------------------------------------------------------------- layouts

/** Where a new chart opens: the chart in use's market and timeframe. */
function here(): { link: LinkColor; market: string; timeframe: string } {
  const chart = targetChart();
  return { link: 'green', market: chart ? marketOf(chart) : DEFAULT_MARKET, timeframe: chart ? timeframeOf(chart) : DEFAULT_TIMEFRAME };
}

/** One chart beside Watchlist, DOM and Liquidations in one tab group, all on the green link. */
function chartWorkspace(chart: ChartPanelState): Layout {
  const at = { link: 'green' as const, market: chart.market, timeframe: chart.timeframe };
  const watchlist = newPanel('watchlist', at);
  const dom = newPanel('dom', at);
  const liquidations = newPanel('liquidations', at);
  const links = Object.fromEntries(LINK_COLORS.map((c) => [c, c === 'green' ? { market: at.market, timeframe: at.timeframe } : { market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME }])) as Record<LinkColor, LinkState>;
  const split = (dir: 'row' | 'column', sizes: number[], children: LayoutNode[]): LayoutNode => ({ kind: 'split', id: uid('split'), dir, sizes, children });
  const sync: SyncState = { symbol: false, interval: false, crosshair: false, time: false };
  return {
    root: split('row', [0.78, 0.22], [tabsFor(chart), tabsFor(watchlist, dom, liquidations)]),
    panels: Object.fromEntries([chart, watchlist, dom, liquidations].map((p) => [p.id, p])),
    links,
    sync,
  };
}

/** A layout with every panel and node under a new id, so nothing in it is mistaken for what it was copied from. */
function fresh(layout: Layout): Layout {
  const l = structuredClone(layout);
  const ids = new Map<string, string>();
  const panels: Record<string, Panel> = {};
  for (const p of Object.values(l.panels)) {
    const id = uid(p.type);
    ids.set(p.id, id);
    panels[id] = { ...p, id };
  }
  const walk = (n: LayoutNode): LayoutNode =>
    n.kind === 'tabs'
      ? { ...n, id: uid('tabs'), panels: n.panels.map((p) => ids.get(p) ?? p), active: ids.get(n.active) ?? n.active }
      : { ...n, id: uid('split'), children: n.children.map(walk) };
  return { root: walk(l.root), panels, links: l.links, sync: l.sync };
}

/** The charts placed in a layout. */
function placedCharts(layout: Pick<Layout, 'root' | 'panels'>): ChartPanelState[] {
  const ids = (n: LayoutNode): string[] => (n.kind === 'tabs' ? n.panels : n.children.flatMap(ids));
  return ids(layout.root).flatMap((id) => {
    const p = layout.panels[id];
    return p?.type === 'chart' ? [p] : [];
  });
}

const chartMarket = (layout: Pick<Layout, 'links'>, p: ChartPanelState): string => (p.link && layout.links[p.link] ? layout.links[p.link]!.market : p.market);
const chartMarkets = (layout: Layout): string[] => [...new Set(placedCharts(layout).map((p) => chartMarket(layout, p)))];

// ---------------------------------------------------------------- drawings

/** The drawings of a layout's markets in workspace `ws`. */
async function gather(layout: Layout, ws: string): Promise<KeptDrawing[]> {
  const out: KeptDrawing[] = [];
  for (const market of chartMarkets(layout)) {
    for (const chart of ['candles', 'tpo'] as const) {
      const res = await api.drawings(market, '', chart, ws).catch(() => null);
      for (const d of res?.drawings ?? []) out.push({ market, chart, timeframe: d.timeframe, kind: d.kind, points: d.points, label: d.label, style: d.style });
    }
  }
  return out;
}

/** Drawings made again in workspace `ws`. */
async function plant(drawings: readonly KeptDrawing[], ws: string): Promise<void> {
  for (const d of drawings) {
    await api.createDrawing(d.market, d.timeframe, d.chart, { kind: d.kind, points: d.points, label: d.label, style: d.style }, ws).catch(() => undefined);
  }
}

// ---------------------------------------------------------------- built in

interface BuiltIn {
  id: string;
  name: string;
  /** What the chart shows, as the card lists it. */
  shows: string[];
  studies: string;
  hidden?: string;
  removed?: string;
  studyStyles?: Record<string, string>;
  paneWeights?: string;
  timeframe?: string;
  heatScale?: number;
  legendShut?: boolean;
  footprint?: boolean;
  footprintMode?: string;
  footprintSignals?: boolean;
  footprintNakedPoc?: boolean;
  volume?: boolean;
  /** Optional custom panel arrangement instead of the default watchlist+flow+liquidations sidebar. */
  sidebar?: 'dom-watchlist' | 'why-compare' | 'scalping';
  look: Look;
}

/**
 * Built-in workspace templates: each starts on the market and timeframe in use,
 * with its indicators and panel layout preconfigured.
 */
const BUILT_IN: readonly BuiltIn[] = [
  {
    id: 'why_order_flow',
    name: 'WHY Order Flow',
    shows: ['Session TPO Profile', 'GEX Levels', 'Liquidity Heatmap', 'Big traders', 'Volume Bubble Delta', 'VPVR', 'CVD'],
    studies: 'sessiontpo:0:23:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,vpvr:200:70:14:0,cvd:0:0:0',
    hidden: 'ribbon,volume,liquidations,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0:0',
    removed: 'ribbon,volume,liquidations',
    studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
    paneWeights: 'price:3.209,cvd:0.791',
    timeframe: '5m',
    heatScale: 5,
    legendShut: true,
    sidebar: 'dom-watchlist',
    look: { heat: ['book'], bubbles: true, profile: true, subs: ['line'] },
  },
  {
    id: 'why_compare',
    name: 'WHY Compare',
    shows: ['Session TPO Profile', 'GEX Levels', 'Liquidity Heatmap', 'Big traders', 'CVD', 'Compare Chart (SOL: Book Profile 5× + VPVR)'],
    studies: 'sessiontpo:0:25:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:20:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,cvd:0:0:0',
    hidden: 'ribbon,volume,liquidations,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0:0',
    removed: 'ribbon,volume,liquidations',
    studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
    paneWeights: 'price:3.284,cvd:0.716',
    timeframe: '5m',
    heatScale: 5,
    legendShut: true,
    sidebar: 'why-compare',
    look: { heat: ['book'], bubbles: true, profile: true, subs: ['line'] },
  },
  {
    id: 'scalping',
    name: 'Scalping',
    shows: ['Footprint (Bid × Ask)', 'Liquidity Heatmap', 'Big traders', 'Volume Bubble Delta', 'VPVR', 'CVD', '5m context chart', 'DOM', 'Tape', 'Liquidations'],
    studies: 'bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,vpvr:200:70:14:0,cvd:0:0:0',
    hidden: 'ribbon,ema200,volume,liquidations',
    removed: 'ribbon,volume,liquidations',
    studyStyles: { 'cvd:0:0:0/cvd': '#ff9800,,' },
    paneWeights: 'price:3.2,cvd:0.8',
    timeframe: '1m',
    heatScale: 5,
    legendShut: true,
    footprint: true,
    footprintMode: 'ba',
    footprintSignals: true,
    footprintNakedPoc: true,
    sidebar: 'scalping',
    look: { heat: ['book'], bubbles: true, profile: true, subs: ['line'] },
  },
  { id: 'order_flow', name: 'Order flow', shows: ['Liquidity Heatmap', 'Footprint', 'Volume', 'CVD', 'Taker Buy/Sell Volume (USD)'], studies: `${BOOK_HEAT_FIRST},cvd,taker`, footprint: true, volume: true, look: { heat: ['book'], volume: true, subs: ['line', 'hist'] } },
  { id: 'liquidation', name: 'Liquidation hunt', shows: ['Liquidation Heatmap', 'Pair Liquidations', 'Open Interest', 'Funding Rate'], studies: 'liqheat,liq,oi,funding', look: { heat: ['liq'], subs: ['hist', 'area', 'line'] } },
  { id: 'sentiment', name: 'Derivatives sentiment', shows: ['Open Interest', 'Funding Rate', 'Aggregated Long/Short Ratio', 'Fear & Greed'], studies: 'oi,funding,ls,fng', look: { subs: ['area', 'hist', 'line', 'line'] } },
  { id: 'spot_futures', name: 'Spot vs futures', shows: ['Volume', 'Aggregated Futures CVD', 'Aggregated Spot CVD', 'Aggregated Futures/Spot Volume Ratio', 'Coinbase Premium Index'], studies: 'futcvd,spotcvd,futspot,premium', volume: true, look: { volume: true, subs: ['line', 'line', 'hist'] } },
];

/** The open interest venue of a market's own exchange (bits as the study's `venues`), where the study records it. */
const OI_VENUE_BIT: Record<string, number> = { 'binance-perp': 1, 'bybit-perp': 2, 'okx-perp': 4, 'hyperliquid-perp': 16 };

function builtinLayout(id: string): Layout {
  // A template's id is `builtin-<its own>`: as the menu hands it over, or bare.
  const own = id.replace(/^builtin-/, '');
  const b = BUILT_IN.find((x) => x.id === own) ?? BUILT_IN[0]!;
  const start = here();
  const chart = newPanel('chart', b.timeframe ? { ...start, timeframe: b.timeframe } : start) as ChartPanelState;
  // The reference's Open Interest is the pair's own exchange's, not every venue's summed.
  const venue = OI_VENUE_BIT[chart.market.split(':')[0] ?? ''];
  chart.studies = b.studies
    .split(',')
    .map((s) => (s === 'oi' && venue ? `oi:${venue}` : s))
    .join(',');
  if (b.footprint) chart.footprint = true;
  if (b.footprintMode !== undefined) chart.footprintMode = b.footprintMode;
  if (b.footprintSignals !== undefined) chart.footprintSignals = b.footprintSignals;
  if (b.footprintNakedPoc !== undefined) chart.footprintNakedPoc = b.footprintNakedPoc;
  if (b.hidden !== undefined) chart.hidden = b.hidden;
  if (b.removed !== undefined) chart.removed = b.removed;
  if (b.studyStyles) chart.studyStyles = { ...b.studyStyles };
  if (b.paneWeights !== undefined) chart.paneWeights = b.paneWeights;
  if (b.heatScale !== undefined) chart.heatScale = b.heatScale;
  if (b.legendShut !== undefined) chart.legendShut = b.legendShut;
  if (b.volume) {
    const off = (list: string) => list.split(',').filter((k) => k && k !== 'volume').join(',');
    chart.hidden = off(chart.hidden);
    chart.removed = off(chart.removed);
  }
  if (b.sidebar === 'dom-watchlist') {
    const at = { link: 'green' as const, market: chart.market, timeframe: chart.timeframe };
    const watchlist = newPanel('watchlist', at);
    const dom = { ...newPanel('dom', at), unit: 'usd' as const };
    const links = Object.fromEntries(LINK_COLORS.map((c) => [c, c === 'green' ? { market: at.market, timeframe: at.timeframe } : { market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME }])) as Record<LinkColor, LinkState>;
    const sideTabs = tabsFor(watchlist, dom);
    sideTabs.active = dom.id;
    return {
      root: { kind: 'split', id: uid('split'), dir: 'row', sizes: [0.8, 0.2], children: [tabsFor(chart), sideTabs] },
      panels: Object.fromEntries([chart, watchlist, dom].map((p) => [p.id, p])),
      links,
      sync: { symbol: false, interval: false, crosshair: false, time: false },
    };
  }
  if (b.sidebar === 'why-compare') {
    const at = { link: 'green' as const, market: chart.market, timeframe: chart.timeframe };
    const watchlist = { ...newPanel('watchlist', at), detailOpen: false };
    const dom = { ...newPanel('dom', at), unit: 'usd' as const };
    const sideTabs = tabsFor(watchlist, dom);
    sideTabs.active = watchlist.id;
    const compareChart: ChartPanelState = {
      ...(newPanel('chart', { link: null, market: 'binance-perp:SOLUSDT', timeframe: '5m' }) as ChartPanelState),
      studies: 'bigtraders:0:200:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:4:500:0:500:0,gex:3:2:3:7:0:1:0:0,bookheat:0:100:25:1:1:3:61:2:0:0:0:0:1:0:1:0:0:5,vpvr:200:70:14:0',
      hidden: 'ribbon,ema200,volume,liquidations',
      removed: 'ribbon,volume,liquidations',
      legendShut: true,
      heatScale: 5,
    };
    const links = Object.fromEntries(LINK_COLORS.map((c) => [c, c === 'green' ? { market: at.market, timeframe: at.timeframe } : { market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME }])) as Record<LinkColor, LinkState>;
    const rightCol: LayoutNode = { kind: 'split', id: uid('split'), dir: 'column', sizes: [0.5, 0.5], children: [sideTabs, tabsFor(compareChart)] };
    return {
      root: { kind: 'split', id: uid('split'), dir: 'row', sizes: [0.76, 0.24], children: [tabsFor(chart), rightCol] },
      panels: Object.fromEntries([chart, watchlist, dom, compareChart].map((p) => [p.id, p])),
      links,
      sync: { symbol: false, interval: false, crosshair: false, time: false },
    };
  }
  if (b.sidebar === 'scalping') {
    const at = { link: 'green' as const, market: chart.market, timeframe: chart.timeframe };
    const contextChart: ChartPanelState = {
      ...(newPanel('chart', { link: null, market: chart.market, timeframe: '5m' }) as ChartPanelState),
      studies: 'vpvr:200:70:14:0',
      hidden: 'ribbon,ema200,liquidations',
      removed: 'ribbon,volume,liquidations',
      legendShut: true,
    };
    const dom = { ...newPanel('dom', at), unit: 'usd' as const };
    const tape = newPanel('tape', at);
    const liquidations = newPanel('liquidations', at);
    const watchlist = newPanel('watchlist', at);
    const links = Object.fromEntries(LINK_COLORS.map((c) => [c, c === 'green' ? { market: at.market, timeframe: at.timeframe } : { market: DEFAULT_MARKET, timeframe: DEFAULT_TIMEFRAME }])) as Record<LinkColor, LinkState>;
    const leftCol: LayoutNode = { kind: 'split', id: uid('split'), dir: 'column', sizes: [0.72, 0.28], children: [tabsFor(chart), tabsFor(contextChart)] };
    const rightCol: LayoutNode = { kind: 'split', id: uid('split'), dir: 'column', sizes: [0.62, 0.38], children: [tabsFor(tape), tabsFor(liquidations, watchlist)] };
    return {
      root: { kind: 'split', id: uid('split'), dir: 'row', sizes: [0.62, 0.18, 0.2], children: [leftCol, tabsFor(dom), rightCol] },
      panels: Object.fromEntries([chart, contextChart, dom, tape, liquidations, watchlist].map((p) => [p.id, p])),
      links,
      sync: { symbol: true, interval: false, crosshair: true, time: true },
    };
  }
  return chartWorkspace(chart);
}

export function builtinTemplates(): Template[] {
  return BUILT_IN.map((b) => ({ id: `builtin-${b.id}`, name: b.name, source: 'builtin', time: 0, layout: builtinLayout(b.id), drawings: [], look: b.look }));
}

/** What a template's chart shows, for its card. */
export function templateShows(t: Template): string[] {
  if (t.source === 'builtin') return BUILT_IN.find((b) => `builtin-${b.id}` === t.id)?.shows ?? [];
  const chart = placedCharts(t.layout)[0];
  if (!chart) return [];
  const shows = chart.studies.split(',').filter(Boolean).map(studyTitle);
  if (chart.footprint) shows.unshift('Footprint');
  if (!chart.hidden.split(',').includes('volume')) shows.unshift('Volume');
  return shows;
}

/** `2 charts · BTCUSDT, ETHUSDT`: what a template opens on. */
export function templateMeta(t: Template): string {
  const charts = placedCharts(t.layout);
  const symbols = [...new Set(charts.map((p) => chartMarket(t.layout, p).split(':')[1] ?? ''))].filter(Boolean).join(', ');
  return [charts.length > 1 ? `${charts.length} charts` : '', symbols].filter(Boolean).join(' · ');
}

// ---------------------------------------------------------------- the reader's own

function readTemplates(): Template[] {
  const raw = readJson(TEMPLATES_KEY);
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((t: unknown) => {
    const o = t as Partial<Template> & { layout?: unknown };
    if (typeof o?.id !== 'string' || typeof o.name !== 'string') return [];
    const d = validate({ ...defaultShell(), ...(o.layout as object) });
    if (!d) return [];
    return [{ id: o.id, name: o.name.slice(0, NAME_MAX), source: 'mine' as const, time: Number(o.time) || 0, layout: { root: d.root, panels: d.panels, links: d.links, sync: d.sync }, drawings: Array.isArray(o.drawings) ? o.drawings : [], look: lookOf({ root: d.root, panels: d.panels, links: d.links, sync: d.sync }) }];
  });
}

/** What validate needs around a layout to read it as a document. */
function defaultShell(): Omit<WorkspaceDoc, 'root' | 'panels' | 'links' | 'sync'> {
  const d = unwrap(doc);
  return { v: 1, name: '', savedAt: 0, theme: {}, timeframes: [...d.timeframes], ownTimeframes: true, studyDefaults: {} };
}

const [mine, setMine] = createSignal<Template[]>(readTemplates());
export const myTemplates = mine;

function keepMine(list: Template[]): void {
  setMine(list);
  writePref(TEMPLATES_KEY, JSON.stringify(list.map(({ id, name, time, layout, drawings }) => ({ id, name, time, layout, drawings }))));
}

/** The look of a picture for a saved workspace: what its chart shows. */
function lookOf(layout: Layout): Look {
  const chart = placedCharts(layout)[0];
  if (!chart) return {};
  const kinds = chart.studies.split(',').filter(Boolean).map((s) => s.split(':')[0]!);
  const heat = [...(kinds.includes('liqheat') ? (['liq'] as const) : []), ...(kinds.includes('bookheat') ? (['book'] as const) : [])];
  const overlays = ['ema', 'sma', 'vwap', 'avwap', 'bb', 'keltner', 'ichimoku', 'garchbands'];
  const lines = kinds.filter((k) => overlays.includes(k)).length;
  const subs = kinds.filter((k) => !overlays.includes(k) && !['liqheat', 'bookheat', 'vpvr', 'flow', 'bigtraders', 'volbubbles', 'keylevels', 'gex', 'sessions', 'moon', 'swingmap', 'vwaplevels', 'sessiontpo'].includes(k));
  return {
    ...(heat.length ? { heat: [...heat] } : {}),
    ...(!chart.hidden.split(',').includes('volume') ? { volume: true } : {}),
    ...(kinds.includes('vpvr') ? { profile: true } : {}),
    ...(kinds.includes('bigtraders') || kinds.includes('volbubbles') ? { bubbles: true } : {}),
    ...(lines ? { lines: Math.min(lines, 3) } : {}),
    ...(subs.length ? { subs: subs.slice(0, 3).map((_, i) => (['line', 'hist', 'area'] as const)[i % 3]!) } : {}),
  };
}

/** Saves the workspace in use as a template of the reader's; its drawings with it when asked. */
export async function saveTemplate(name: string, withDrawings: boolean): Promise<void> {
  const layout = current();
  const drawings = withDrawings ? await gather(layout, activeWorkspace()) : [];
  const t: Template = { id: uid('tpl'), name: (name.trim() || `Template ${mine().length + 1}`).slice(0, NAME_MAX), source: 'mine', time: Date.now(), layout, drawings, look: lookOf(layout) };
  keepMine([t, ...mine()]);
}

export function renameTemplate(id: string, name: string): void {
  const clean = name.trim().slice(0, NAME_MAX);
  if (clean) keepMine(mine().map((t) => (t.id === id ? { ...t, name: clean } : t)));
}

/** A template of the reader's made the workspace in use, drawings kept if it had them. */
export async function overwriteTemplate(id: string): Promise<void> {
  const old = mine().find((t) => t.id === id);
  if (!old) return;
  const layout = current();
  const drawings = old.drawings.length > 0 ? await gather(layout, activeWorkspace()) : [];
  keepMine(mine().map((t) => (t.id === id ? { ...t, layout, drawings, time: Date.now(), look: lookOf(layout) } : t)));
}

export function deleteTemplate(id: string): void {
  keepMine(mine().filter((t) => t.id !== id));
}

