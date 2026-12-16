/**
 * Price alerts: the list and log from the server, the actions on them, and the
 * watcher that fires them.
 *
 * The browser watches prices — it holds the exchanges' streams already — so an
 * alert fires the moment a chart sees it. One tab watches (the one holding the
 * `muara-alerts` lock); the others follow its changes over a BroadcastChannel,
 * so two tabs never fire one alert twice. When a price alert is due is the Rust
 * engine's to say (./rules-engine). The browser watches its own price alerts and
 * the server those marked `server`, never both; every tab reads the list again
 * now and then, and the watching one tells what the server logged meanwhile.
 */
import { createEffect, createRoot, createSignal } from 'solid-js';
import { createStore, produce } from 'solid-js/store';
import { api, catalog, errorText, type Alert, type AlertCondition, type AlertLog, type AlertStyle, type Catalog } from './api';
import { alertTitle, rose, tvName } from './alert-rules';
import { watchDay } from './day-feed';
import { formatPrice, marketPriceDecimals } from './format';
import { readJson, writePref } from './prefs';
import { loadRulesEngine, priceStep, rulesEngineReady, type PriceState, type Rule } from './rules-engine';
import { toast } from './toasts';
import { activate, addPanel, newPanel, tabsOf } from '../workspace/model';
import { doc, setPanelMarket, targetChart, update } from '../workspace/store';

interface State {
  alerts: Alert[];
  log: AlertLog[];
  loaded: boolean;
  error: string | null;
}

const [state, setState] = createStore<State>({ alerts: [], log: [], loaded: false, error: null });
export const alertState = state;

/** How often a tab reads the list again, for what fired elsewhere. */
const REFRESH_MS = 30_000;

const SEEN_KEY = 'muara:alerts-seen';
const readSeen = (): number => {
  try {
    return Number(localStorage.getItem(SEEN_KEY)) || 0;
  } catch {
    return 0;
  }
};
const [seen, setSeen] = createSignal(readSeen());

/** Log lines not looked at yet, for the badge. */
export const unread = (): number => state.log.filter((l) => l.time > seen()).length;

export function markLogSeen(): void {
  const newest = state.log.reduce((t, l) => Math.max(t, l.time), seen());
  setSeen(newest);
  try {
    localStorage.setItem(SEEN_KEY, String(newest));
  } catch {
    // A private window keeps it for the session only.
  }
}

const [products, setProducts] = createSignal<Catalog | null>(null);
/** Decimals a market's price is written with: the exchange's tick, else the price's own. */
export const digitsFor = (market: string, price: number): number => {
  const p = products()?.byMarket.get(market);
  return marketPriceDecimals(market, price, p?.priceDecimals, p?.class ?? p?.kind);
};
export const titleOf = (a: { market: string; condition: AlertCondition; price: number }): string => alertTitle(a, digitsFor(a.market, a.price));

const channel = typeof BroadcastChannel === 'function' ? new BroadcastChannel('muara-alerts') : null;
/** Tells the other tabs the list changed. */
const changed = () => channel?.postMessage('changed');

export async function loadAlerts(): Promise<void> {
  try {
    const { alerts, log } = await api.alerts();
    setState({ alerts, log, loaded: true, error: engineDown ? ENGINE_FAILED : null });
    announceServerFired(alerts, log);
  } catch (e) {
    setState({ loaded: true, error: errorText(e) });
  }
}

function upsert(alert: Alert): void {
  setState(
    produce((s) => {
      const i = s.alerts.findIndex((a) => a.id === alert.id);
      if (i === -1) s.alerts.unshift(alert);
      else s.alerts[i] = alert;
    }),
  );
}

// ------------------------------------------------------------------ actions

/**
 * The style last given to an alert's line in this browser: the next alert is
 * drawn in it too, so a reader who likes theirs red need not say so each time.
 */
const LAST_STYLE = 'alert-style';
function lastStyle(): AlertStyle | undefined {
  const s = readJson(LAST_STYLE);
  return s && typeof s === 'object' && !Array.isArray(s) ? (s as AlertStyle) : undefined;
}

export async function createAlert(market: string, condition: AlertCondition, price: number, message: string | null = null, atPrice?: number, opts: { repeat?: boolean; server?: boolean } = {}): Promise<Alert> {
  askNotifications();
  const { alert } = await api.createAlert({ market, condition, price, message, atPrice, repeat: opts.repeat ?? false, server: opts.server, style: lastStyle() });
  ensurePanel();
  upsert(alert);
  changed();
  return alert;
}

/** A rule alert, on one market or a list of them. The server weighs it; a page never does. */
export async function createRuleAlert(input: { market?: string; markets?: string[]; timeframe: string; rule: Rule; message?: string | null; repeat?: boolean; server?: boolean }): Promise<Alert> {
  askNotifications();
  const { market, markets, timeframe, rule, message = null, repeat = false, server } = input;
  const { alert } = await api.createAlert({ kind: 'rule', market, markets, timeframe, rule, message, repeat, server });
  ensurePanel();
  upsert(alert);
  changed();
  return alert;
}

export async function editAlert(id: number, patch: { price?: number; condition?: AlertCondition; message?: string | null; atPrice?: number; repeat?: boolean; server?: boolean }): Promise<void> {
  const { alert } = await api.updateAlert(id, patch);
  upsert(alert);
  changed();
}

/** How its line is drawn; the alert itself is left as it was. */
export async function styleAlert(id: number, style: AlertStyle): Promise<void> {
  const { alert } = await api.updateAlert(id, { style });
  writePref(LAST_STYLE, JSON.stringify(alert.style ?? style));
  upsert(alert);
  changed();
}

export async function restartAlert(id: number): Promise<void> {
  const { alert } = await api.updateAlert(id, { active: true });
  upsert(alert);
  changed();
}

export async function stopAlert(id: number): Promise<void> {
  const { alert } = await api.updateAlert(id, { active: false });
  upsert(alert);
  changed();
}

export async function deleteAlert(id: number): Promise<void> {
  const before = state.alerts;
  setState('alerts', (list) => list.filter((a) => a.id !== id));
  try {
    await api.deleteAlert(id);
    changed();
  } catch (e) {
    setState('alerts', before);
    throw e;
  }
}

export async function clearAlerts(which: 'stopped' | 'active' | 'all'): Promise<void> {
  await api.clearAlerts(which);
  setState('alerts', (list) => list.filter((a) => (which === 'all' ? false : which === 'stopped' ? a.active : !a.active)));
  changed();
}

export async function restartAllAlerts(): Promise<void> {
  await api.restartAlerts();
  await loadAlerts();
  changed();
}

export async function clearAlertLog(): Promise<void> {
  await api.clearAlertLog();
  setState('log', []);
  changed();
}

/**
 * A layout made before alerts existed has nowhere to list them: the first
 * alert adds the panel, under the watchlist where there is one.
 */
function ensurePanel(): void {
  const panels = Object.values(doc.panels);
  if (panels.some((p) => p.type === 'alerts')) return;
  const beside = panels.find((p) => p.type === 'watchlist') ?? targetChart();
  update((d) => addPanel(d, newPanel('alerts'), beside ? (tabsOf(d.root, beside.id)?.id ?? null) : null, beside?.type === 'watchlist' ? 'bottom' : 'right'));
}

/** Brings the alerts panel to the front, adding it where the layout has none. */
export function showAlertsPanel(): void {
  ensurePanel();
  update((d) => {
    const panel = Object.values(d.panels).find((p) => p.type === 'alerts');
    const tabs = panel && tabsOf(d.root, panel.id);
    if (panel && tabs) activate(d, tabs.id, panel.id);
  });
}

/** Shows a market on the chart in use. */
export function openMarket(market: string): void {
  const chart = targetChart();
  if (chart) setPanelMarket(chart.id, market);
}

// ------------------------------------------------------------------ firing

let asked = false;
/** Asked once, on a click that makes an alert: the browser allows asking only then. */
function askNotifications(): void {
  if (asked || typeof Notification === 'undefined' || Notification.permission !== 'default') return;
  asked = true;
  void Notification.requestPermission().catch(() => {});
}

/** The sound picked for alerts in Settings; the synth loads the first time one fires. */
function ring(): void {
  void import('./sounds').then((m) => m.alertSound()).catch(() => {});
}

function announce(a: Alert, value: number, from: number | null): void {
  // A rule's or a script's alert has no level to be named by.
  const priced = (a.kind ?? 'price') === 'price';
  const title = priced ? titleOf(a) : `${tvName(a.market)} ${a.kind === 'rule' ? 'Rule' : 'Script'} alert`;
  // Without the price it was set from, the price it came from says the way.
  const way = priced ? rose(a.condition, a.price, a.startPrice ?? from) : null;
  const body = [a.message, Number.isFinite(value) ? `price ${formatPrice(value, digitsFor(a.market, value))}` : null].filter(Boolean).join(' · ');
  toast({ tone: 'alert', title, body, way, action: () => openMarket(a.market) }, 30_000);
  ring();
  // A notice from the system too when the page is out of sight.
  if (typeof Notification !== 'undefined' && Notification.permission === 'granted' && document.hidden) {
    try {
      const n = new Notification(title, { body, tag: `muara-alert-${a.id}` });
      n.onclick = () => {
        window.focus();
        openMarket(a.market);
        n.close();
      };
    } catch {
      // Some browsers allow notifications only from a service worker.
    }
  }
}

/** Whether this tab is the one watching: only it speaks up. */
let watching = false;

/** A log line from before the page was opened is not news. */
const openedAt = Date.now();
/** Log lines met already; null until the first list is in. */
let seenRows: Set<number> | null = null;

/** Tells what the server logged for its own alerts since the last reading. */
function announceServerFired(alerts: Alert[], log: AlertLog[]): void {
  if (!seenRows) {
    seenRows = new Set(log.map((l) => l.id));
    return;
  }
  // The log is newest first; they are told in the order they happened.
  for (const row of [...log].reverse()) {
    if (seenRows.has(row.id)) continue;
    seenRows.add(row.id);
    if (!watching || row.time <= openedAt) continue;
    const a = alerts.find((x) => x.id === row.alertId);
    if (a?.server !== true) continue;
    announce({ ...a, market: row.market, condition: row.condition, price: row.price, message: row.message, startPrice: row.startPrice }, row.value, null);
  }
}

const ENGINE_FAILED = 'alert engine failed to load';
const RETRY_MIN_MS = 1_500;
const RETRY_MAX_MS = 60_000;
let engineDown = false;
let engineLoading = false;
let retryMs = 0;
let retryAt = 0;

/** Loads the engine where it is not: after a failure, later and later. */
function wantEngine(): void {
  if (rulesEngineReady() || engineLoading || Date.now() < retryAt) return;
  engineLoading = true;
  loadRulesEngine()
    .then(
      () => {
        engineDown = false;
        retryMs = 0;
        if (state.error === ENGINE_FAILED) setState('error', null);
      },
      () => {
        retryMs = Math.min(retryMs ? retryMs * 2 : RETRY_MIN_MS, RETRY_MAX_MS);
        retryAt = Date.now() + retryMs;
        if (engineDown) return;
        engineDown = true;
        setState('error', ENGINE_FAILED);
        toast({ tone: 'warn', title: ENGINE_FAILED, body: 'Price alerts are not watched until it loads; trying again.' });
      },
    )
    .finally(() => {
      engineLoading = false;
    });
}

/** The browser's to watch: its own price alerts. The server has the rest. */
const watched = (a: Alert): boolean => a.active && a.server !== true && (a.kind ?? 'price') === 'price';

/** What the engine keeps for each watched alert, and what it was kept for. */
const steps = new Map<number, { sig: string; state: PriceState }>();
/**
 * A change here starts the alert afresh. `triggeredAt` tells a one-time alert
 * that was started again; one firing every time moves it on each firing, so it
 * is left out there (a stop drops the state in any case).
 */
const sigOf = (a: Alert): string => `${a.condition}|${a.price}|${a.repeat === true}|${a.repeat ? '' : (a.triggeredAt ?? '')}`;
/** With nothing kept (a reload, another tab took over), an every-time alert that has fired goes on disarmed, not fired again. */
const firstState = (a: Alert): PriceState | null =>
  a.repeat === true && a.triggeredAt != null ? { last: null, armed: false, firedAt: a.triggeredAt, done: false } : null;
const firing = new Set<number>();

function fire(a: Alert, value: number, from: number | null): void {
  firing.add(a.id);
  upsert({ ...a, active: a.repeat === true, triggeredAt: Date.now(), triggerPrice: value });
  announce(a, value, from);
  api.triggerAlert(a.id, value, from).then(
    ({ alert, log }) => {
      upsert(alert);
      if (log) setState('log', (list) => [log, ...list]);
      changed();
    },
    () => {},
  ).finally(() => firing.delete(a.id));
}

function onPrice(market: string, cur: number): void {
  if (!rulesEngineReady()) return wantEngine();
  const now = Date.now();
  for (const a of state.alerts) {
    if (a.market !== market || !watched(a) || firing.has(a.id)) continue;
    const sig = sigOf(a);
    const kept = steps.get(a.id);
    const before = !kept ? firstState(a) : kept.sig === sig ? kept.state : null;
    const step = priceStep({ condition: a.condition, level: a.price, repeat: a.repeat === true }, before, cur, now);
    if (!step.ok) continue;
    steps.set(a.id, { sig, state: step.state });
    if (step.fired) fire(a, cur, before?.last ?? null);
  }
}

/** One stream per market with an alert to watch, while this tab is the one watching. */
function watch(): void {
  watching = true;
  createRoot(() => {
    const subs = new Map<string, () => void>();
    createEffect(() => {
      const mine = state.alerts.filter(watched);
      const ids = new Set(mine.map((a) => a.id));
      for (const id of steps.keys()) if (!ids.has(id)) steps.delete(id);
      const want = new Set(mine.map((a) => a.market));
      // Ahead of the first price, so that one is not passed over.
      if (want.size) wantEngine();
      for (const [m, off] of subs) {
        if (!want.has(m)) {
          off();
          subs.delete(m);
        }
      }
      for (const m of want) if (!subs.has(m)) subs.set(m, watchDay(m, (day) => onPrice(m, day.close)));
    });
  });
}

let started = false;

export function startAlerts(): void {
  if (started) return;
  started = true;
  catalog().then(setProducts, () => {});
  void loadAlerts();
  // Another tab fired, made or deleted one: read the list again.
  if (channel) channel.onmessage = () => void loadAlerts();
  if (navigator.locks) {
    // Held until the tab closes; the next tab in line then takes over watching.
    void navigator.locks.request('muara-alerts', () => {
      watch();
      return new Promise<void>(() => {});
    });
  } else {
    watch();
  }
  // Every tab catches up now and then: the server fires the alerts no tab is
  // watching, and a message from another tab can be missed.
  setInterval(() => void loadAlerts(), REFRESH_MS);
}
