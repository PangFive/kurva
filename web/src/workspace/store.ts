/**
 * The live workspace. Kept in localStorage so the page opens instantly and
 * offline, and on the server so it follows the reader to another browser.
 * Whichever copy changed last wins; writes carry the server version they were
 * based on, so two tabs cannot silently overwrite each other.
 */
import { batch, createSignal } from 'solid-js';
import { createStore, reconcile, unwrap } from 'solid-js/store';
import { api, ApiError } from '../lib/api';
import { withoutHeatmapAmounts } from '../lib/heatmap-amounts';
import { identity } from '../lib/owner';
import { readJson, readPref, writePref } from '../lib/prefs';
import { DEFAULT_TIMEFRAME, defaultWorkspace, isBuiltinLink, isHexLinkColor, LINK_NAME_MAX, LINK_PALETTE, MAX_CUSTOM_LINKS, panelTimeframe, tabsOf, uid, validate, type ChartPanelState, type LinkColor, type Panel, type SyncState, type WorkspaceDoc } from './model';
import { DEFAULT_MARKET } from '../lib/markets';
import { TIMEFRAMES } from '../lib/timeframes';

const LOCAL_KEY = 'workspace';
/** Prefixed key actually written to localStorage by lib/prefs. */
const LOCAL_STORAGE_KEY = `muara:${LOCAL_KEY}`;
/** Whose the local copy is, written beside it. */
const LOCAL_OWNER_KEY = 'workspace-owner';
const SERVER_ID = 'default';

/** Standalone `?widget=<panelId>` windows only display a panel and must never overwrite the workspace. */
let widgetMode = typeof location !== 'undefined' && new URLSearchParams(location.search).has('widget');

export function setWidgetMode(on: boolean): void {
  widgetMode = on;
}

export const isWidgetMode = (): boolean => widgetMode;

/**
 * Whether the copy in this browser is this browser's own to open with. Taking
 * another browser's id means asking for their layout, and theirs is on the
 * server: this one is a stranger's now, and opening with it would not only
 * show the wrong workspace but save it over the one that was asked for, since
 * whichever copy changed last wins. A copy from before the stamp existed has
 * no owner written beside it and is this browser's own.
 */
export const localIsOurs = (stamped: string | null, owner: string): boolean => stamped === null || stamped === owner;

const [doc, setDoc] = createStore<WorkspaceDoc>(
  (localIsOurs(readPref(LOCAL_OWNER_KEY), identity()) ? validate(readJson(LOCAL_KEY)) : null) ?? defaultWorkspace(),
);
export { doc };

/**
 * Charts outside the layout — the training view's — kept beside the workspace
 * rather than in it, which drops any panel its tree does not place. The panel
 * setters below reach them by id all the same; whoever holds one saves it.
 */
const [detached, setDetached] = createStore<Record<string, ChartPanelState>>({});
export { detached };

export function holdDetached(panel: ChartPanelState): void {
  setDetached(panel.id, panel);
}

export type SaveState = 'saved' | 'pending' | 'saving' | 'local' | 'conflict';
const [saveState, setSaveState] = createSignal<SaveState>('saved');
export { saveState };

const [focused, setFocused] = createSignal<string | null>(null);
const [lastChart, setLastChart] = createSignal<string | null>(null);
export const focusedPanelId = focused;

export function focusPanel(id: string): void {
  if (focused() !== id) setFocused(id);
  if (doc.panels[id]?.type === 'chart' && lastChart() !== id) setLastChart(id);
}

export function focusedPanel(): Panel | null {
  const id = focused();
  return (id && doc.panels[id]) || null;
}

/**
 * The panel whose tab group fills the workspace, the layout kept as it is behind
 * it: where this browser is looking for now, and no part of the layout saved.
 */
export const [maximized, setMaximized] = createSignal<string | null>(null);

/** One chart at full size, and the same again back to the layout. */
export function toggleMaximized(id: string): void {
  focusPanel(id);
  setMaximized((m) => (m !== null && tabsOf(doc.root, m)?.panels.includes(id) ? null : id));
}

/** Out of sight behind a maximized group. */
export function behindMaximized(id: string): boolean {
  const m = maximized();
  return m !== null && !tabsOf(doc.root, m)?.panels.includes(id);
}

/** The chart a watchlist that is not linked should drive: the last one used. */
export function targetChart(): ChartPanelState | null {
  const id = lastChart();
  const last = id ? doc.panels[id] : undefined;
  if (last?.type === 'chart') return last;
  const charts = Object.values(doc.panels).filter((p): p is ChartPanelState => p.type === 'chart');
  // Before one is used, the first on screen: a chart behind another tab has drawn nothing, not even a price.
  return charts.find((p) => tabsOf(doc.root, p.id)?.active === p.id) ?? charts[0] ?? null;
}

export const marketOf = (p: Panel): string => (p.link && doc.links[p.link] ? doc.links[p.link]!.market : p.market);
export const timeframeOf = (p: Panel): string => panelTimeframe(doc.links, p);

// ---------------------------------------------------------------- changes

let serverVersion = 0;
let localTimer: ReturnType<typeof setTimeout> | undefined;
let serverTimer: ReturnType<typeof setTimeout> | undefined;

function saveLocal(): void {
  clearTimeout(localTimer);
  if (widgetMode) return;
  writePref(LOCAL_KEY, JSON.stringify(unwrap(doc)));
  writePref(LOCAL_OWNER_KEY, identity());
}

function touched(): void {
  if (widgetMode) return;
  setDoc('savedAt', Date.now());
  clearTimeout(localTimer);
  localTimer = setTimeout(saveLocal, 300);
  clearTimeout(serverTimer);
  if (saveState() !== 'local') setSaveState('pending');
  serverTimer = setTimeout(() => void saveServer(), 1500);
}

/** Write the workspace this instant. It saves itself a second or so after every
 *  change; this only brings that forward, for a reader who reached for Ctrl+S. */
export function saveNow(): void {
  clearTimeout(localTimer);
  clearTimeout(serverTimer);
  if (widgetMode) return;
  saveLocal();
  void saveServer();
}

/** Structural changes: clone, mutate, reconcile. */
export function update(mutate: (draft: WorkspaceDoc) => void): void {
  const draft = structuredClone(unwrap(doc));
  mutate(draft);
  setDoc(reconcile(draft));
  touched();
}

export function patchPanel(id: string, patch: Partial<Omit<ChartPanelState, 'id' | 'type'>> | Record<string, unknown>): void {
  if (!doc.panels[id]) {
    if (detached[id]) (setDetached as (...args: unknown[]) => void)(id, patch);
    return;
  }
  (setDoc as (...args: unknown[]) => void)('panels', id, patch);
  touched();
}

/** Every chart on one ticker or one timeframe: a linked chart moves its group, the rest themselves. */
function stepCharts(key: 'market' | 'timeframe', value: string): void {
  batch(() => {
    for (const p of Object.values(doc.panels)) {
      if (p.type !== 'chart') continue;
      if (p.link) setDoc('links', p.link, key, value);
      setDoc('panels', p.id, key, value);
    }
  });
}

/**
 * Every change of a chart's symbol goes through here, a chart behind another tab
 * included: each one `change` moves loses its heatmaps' locked amounts.
 */
function movingMarkets(change: () => void): void {
  batch(() => {
    const charts = Object.values(doc.panels).filter((p): p is ChartPanelState => p.type === 'chart');
    const before = charts.map(marketOf);
    change();
    charts.forEach((p, i) => {
      const cleared = marketOf(p) !== before[i] && withoutHeatmapAmounts(p);
      if (cleared) (setDoc as (...args: unknown[]) => void)('panels', p.id, cleared);
    });
  });
}

export function setPanelMarket(id: string, market: string): void {
  const p = doc.panels[id];
  if (!p && detached[id]) {
    if (detached[id].market !== market) {
      batch(() => {
        setDetached(id, 'market', market);
        const cleared = withoutHeatmapAmounts(detached[id]!);
        if (cleared) setDetached(id, cleared);
      });
    }
    return;
  }
  if (!p || marketOf(p) === market) return;
  movingMarkets(() => {
    if (doc.sync.symbol && p.type === 'chart') {
      stepCharts('market', market);
      return;
    }
    if (p.link) setDoc('links', p.link, 'market', market);
    setDoc('panels', id, 'market', market);
  });
  touched();
}

export function setPanelTimeframe(id: string, timeframe: string): void {
  const p = doc.panels[id];
  if (!p && detached[id]) {
    if (detached[id].timeframe !== timeframe) setDetached(id, 'timeframe', timeframe);
    return;
  }
  if (!p || timeframeOf(p) === timeframe) return;
  if (doc.sync.interval && p.type === 'chart') {
    stepCharts('timeframe', timeframe);
    touched();
    return;
  }
  batch(() => {
    if (p.link) setDoc('links', p.link, 'timeframe', timeframe);
    setDoc('panels', id, 'timeframe', timeframe);
  });
  touched();
}

/** A timeframe into the charts' bar of buttons, or back to their menu alone. */
export function toggleFavoriteTimeframe(timeframe: string): void {
  update((d) => {
    const on = d.timeframes.includes(timeframe);
    d.timeframes = TIMEFRAMES.map((t) => t.value).filter((tf) => (tf === timeframe ? !on : d.timeframes.includes(tf)));
  });
}

/** Joining a group adopts its market, and leaving keeps it; a chart keeps its timeframe, any other panel goes by the group's. */
export function setPanelLink(id: string, color: LinkColor | null): void {
  const p = doc.panels[id];
  if (!p) return;
  if (color !== null && !doc.links[color]) return;
  const held = color ?? p.link;
  movingMarkets(() => {
    if (held && doc.links[held]) {
      setDoc('panels', id, 'market', doc.links[held]!.market);
      if (p.type !== 'chart') setDoc('panels', id, 'timeframe', doc.links[held]!.timeframe);
    }
    setDoc('panels', id, 'link', color);
  });
  touched();
}

export function setLinkMarket(color: LinkColor, market: string): void {
  if (!doc.links[color] || doc.links[color]!.market === market) return;
  movingMarkets(() => {
    setDoc('links', color, 'market', market);
    if (doc.sync.symbol) stepCharts('market', market);
  });
  touched();
}

/** Create a new custom link group and return its id (null if the custom limit is reached). */
export function addLinkGroup(opts: { name: string; color: string; market?: string; timeframe?: string }): LinkColor | null {
  const customCount = Object.keys(doc.links).filter((k) => !isBuiltinLink(k)).length;
  if (customCount >= MAX_CUSTOM_LINKS) return null;
  let id = uid('link');
  while (doc.links[id]) id = uid('link');
  const trimmed = opts.name.trim().slice(0, LINK_NAME_MAX);
  const color = isHexLinkColor(opts.color) ? opts.color.toLowerCase() : LINK_PALETTE[0]!.hex;
  setDoc('links', id, {
    market: opts.market ?? DEFAULT_MARKET,
    timeframe: opts.timeframe ?? DEFAULT_TIMEFRAME,
    name: trimmed || `Link ${Object.keys(doc.links).length + 1}`,
    color,
  });
  touched();
  return id;
}

/** Rename and/or recolour any link group (built-in or custom). */
export function updateLinkGroup(id: LinkColor, patch: { name?: string; color?: string }): void {
  if (!doc.links[id]) return;
  batch(() => {
    if (patch.name !== undefined) {
      const trimmed = patch.name.trim().slice(0, LINK_NAME_MAX);
      if (trimmed) setDoc('links', id, 'name', trimmed);
      else if (isBuiltinLink(id)) setDoc('links', id, 'name', undefined);
    }
    if (patch.color !== undefined && isHexLinkColor(patch.color)) {
      setDoc('links', id, 'color', patch.color.toLowerCase());
    }
  });
  touched();
}

/** Delete a custom link group, unlinking any panels attached to it (they keep its market). */
export function removeLinkGroup(id: LinkColor): void {
  if (isBuiltinLink(id) || !doc.links[id]) return;
  const held = doc.links[id]!;
  update((draft) => {
    for (const p of Object.values(draft.panels)) {
      if (p.link === id) {
        p.market = held.market;
        if (p.type !== 'chart') p.timeframe = held.timeframe;
        p.link = null;
      }
    }
    delete draft.links[id];
  });
}

/** A sync switch: Symbol or Interval turned on brings every chart to the one in use's ticker or timeframe at once. */
export function setSync(key: keyof SyncState, on: boolean): void {
  movingMarkets(() => {
    setDoc('sync', key, on);
    const chart = targetChart();
    if (on && chart && key === 'symbol') stepCharts('market', marketOf(chart));
    if (on && chart && key === 'interval') stepCharts('timeframe', timeframeOf(chart));
  });
  touched();
}

export function setThemeValue(key: string, value: string | null): void {
  (setDoc as (...args: unknown[]) => void)('theme', key, value ?? undefined);
  touched();
}

export function resetWorkspace(): void {
  update((d) => Object.assign(d, defaultWorkspace()));
}

// ---------------------------------------------------------------- server

let saving = false;
let saveAgain = false;

function adopt(server: WorkspaceDoc): void {
  setDoc(reconcile(server));
  saveLocal();
  setSaveState('saved');
}

async function saveServer(): Promise<void> {
  if (widgetMode) return;
  if (saving) {
    saveAgain = true;
    return;
  }
  saving = true;
  setSaveState('saving');
  try {
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const res = await api.saveWorkspace(SERVER_ID, { name: doc.name, doc: unwrap(doc), version: serverVersion });
      serverVersion = res.version;
      if (!res.conflict) {
        setSaveState('saved');
        break;
      }
      // Another tab saved first. The newer copy wins; ours is retried on top of its version.
      const server = validate(res.doc);
      if (server && server.savedAt > doc.savedAt) {
        adopt(server);
        break;
      }
      if (attempt === 1) setSaveState('conflict');
    }
  } catch {
    setSaveState('local');
  } finally {
    saving = false;
    if (saveAgain) {
      saveAgain = false;
      void saveServer();
    }
  }
}

export async function syncWithServer(): Promise<void> {
  if (widgetMode) return;
  try {
    const res = await api.workspace(SERVER_ID);
    serverVersion = res.version;
    const server = validate(res.doc);
    if (server && server.savedAt > doc.savedAt) adopt(server);
    else if (!server || server.savedAt < doc.savedAt) void saveServer();
    else setSaveState('saved');
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) {
      serverVersion = 0;
      void saveServer();
    } else {
      setSaveState('local');
    }
  }
}

addEventListener('pagehide', saveLocal);
addEventListener('storage', (e) => {
  if (!widgetMode || (e as StorageEvent).key !== LOCAL_STORAGE_KEY) return;
  const next = validate(readJson(LOCAL_KEY));
  if (next) setDoc(reconcile(next));
});
