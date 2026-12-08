/**
 * The terminal layout: splits with draggable gutters, tab groups, and docking
 * by dragging a tab onto another group's centre or edge — or onto a tab
 * strip, between its tabs, which reorders them.
 */
import { createEffect, createSignal, For, Match, on, onCleanup, Show, Switch, type JSX } from 'solid-js';
import { lazy } from '../lib/lazy';
import { chartControllers, controllersChanged, covered, dragging, mobile, mobileMenu, mobileView, setDragging, setJournalOpen, setMobile, setMobileMenu, setMobileView, setOverlay, setSharedRail, setTrainingOpen } from '../app/ui';
import { DrawingRail } from '../panels/DrawingRail';
import { useDismiss } from '../lib/dismiss';
import { unread } from '../lib/alerts';
import { Icon, type IconName } from '../lib/icons';
import { Brand } from '../components/Brand';
import { symbolOf } from '../lib/markets';
import { tfLabel } from '../lib/timeframes';
import { ChartPanel } from '../panels/ChartPanel';
import { activate, addPanel, bareChart, LINK_COLORS, movePanel, newPanel, PANEL_TITLE, PANEL_TYPES, removePanel, setSizes, tabsOf, type DropZone, type LayoutNode, type Panel, type PanelType, type SplitNode, type TabsNode } from './model';
import { doc, focusedPanelId, focusPanel, marketOf, maximized, setMaximized, setPanelLink, targetChart, timeframeOf, update } from './store';
import { activeWorkspace, switchWorkspace, workspaceTabs } from './workspaces';
import { tl, tlf } from '../lib/i18n';
import { WorkspaceMenu } from '../components/Workspaces';

const LayoutsMenu = lazy(() => import('../components/LayoutsMenu').then((m) => ({ default: m.LayoutsMenu })));

// Side panels, fetched when a layout shows one: the chart and watchlist come first.
const EconPanel = lazy(() => import('../panels/EconPanel').then((m) => ({ default: m.EconPanel })));
const Trading = lazy(() => import('../panels/trading'));
const WatchlistPanel = lazy(() => import('../panels/WatchlistPanel').then((m) => ({ default: m.WatchlistPanel })));
const ValuesPanel = lazy(() => import('../panels/ValuesPanel').then((m) => ({ default: m.ValuesPanel })));
const AlertsPanel = lazy(() => import('../panels/AlertsPanel').then((m) => ({ default: m.AlertsPanel })));
const LiquidationsPanel = lazy(() => import('../panels/LiquidationsPanel').then((m) => ({ default: m.LiquidationsPanel })));
const FlowPanel = lazy(() => import('../panels/FlowPanel').then((m) => ({ default: m.FlowPanel })));
const SignalsPanel = lazy(() => import('../panels/SignalsPanel').then((m) => ({ default: m.SignalsPanel })));
const DomPanel = lazy(() => import('../panels/DomPanel').then((m) => ({ default: m.DomPanel })));
const TapePanel = lazy(() => import('../panels/TapePanel').then((m) => ({ default: m.TapePanel })));
const GexPanel = lazy(() => import('../panels/GexPanel').then((m) => ({ default: m.GexPanel })));
const FootprintPanel = lazy(() => import('../panels/FootprintPanel').then((m) => ({ default: m.FootprintPanel })));

/** Smallest a cell may be dragged to, in pixels. */
const MIN_CELL = 90;

/** Matches desktop's right rail (`mx-right-rail` in App.tsx) and panel affordances. */
const PANEL_ICON: Record<PanelType, IconName> = {
  chart: 'candles',
  tpo: 'tpo',
  watchlist: 'list',
  values: 'indicators',
  footprint: 'footprint',
  dom: 'levels',
  tape: 'realTime',
  gex: 'gamma',
  trade: 'long',
  positions: 'layers',
  liquidations: 'alarm',
  flow: 'vprofile',
  signals: 'forecast',
  alerts: 'alarm',
  econ: 'daterange',
};

export function panelTitle(p: Panel): string {
  if (p.type === 'watchlist') return 'Watchlist';
  if (p.type === 'alerts') return 'Alerts';
  // Flow and Signal list what the server follows, whatever chart they drive.
  if (p.type === 'flow') return 'Flow';
  if (p.type === 'signals') return 'Signal';
  if (p.type === 'footprint') return tl('Footprint signals');
  if (p.type === 'econ' || p.type === 'positions') return tl(PANEL_TITLE[p.type]);
  // Every trade and the book now: no timeframe to them.
  if (p.type === 'dom' || p.type === 'tape' || p.type === 'trade') return `${tl(PANEL_TITLE[p.type])} · ${symbolOf(marketOf(p))}`;
  const label = `${symbolOf(marketOf(p))} ${tfLabel(timeframeOf(p))}`;
  if (p.type === 'chart') return p.tpo ? `TPO · ${label}` : label;
  return `${tl(PANEL_TITLE[p.type])} · ${label}`;
}

/** Phones and narrow windows: one chart and a menu, not splits. A phone on its
 *  side is wider than that but short, and touch: still one chart, not twenty
 *  too small to read. The same query is in styles.css. */
const MOBILE_QUERY = '(max-width: 760px), (max-height: 500px) and (pointer: coarse)';

function useMedia(query: string): () => boolean {
  const media = matchMedia(query);
  const [matches, setMatches] = createSignal(media.matches);
  const change = () => setMatches(media.matches);
  media.addEventListener('change', change);
  onCleanup(() => media.removeEventListener('change', change));
  return matches;
}

/** Charts on screen: a tab group shows the one panel it has open. */
const shownCharts = (node: LayoutNode): number =>
  node.kind === 'tabs' ? (doc.panels[node.active]?.type === 'chart' ? 1 : 0) : node.children.reduce((n, child) => n + shownCharts(child), 0);

export function Layout() {
  const narrow = useMedia(MOBILE_QUERY);
  createEffect(() => setMobile(narrow()));
  onCleanup(() => setMobile(false));
  createEffect(() => {
    if (!narrow() && mobileView() !== 'single') setMobileView('single');
  });
  onCleanup(() => setMobileView('single'));
  // Several charts share one rail at the left, acting on the chart in use.
  const shared = () => !narrow() && shownCharts(doc.root) > 1;
  createEffect(() => setSharedRail(shared()));
  onCleanup(() => setSharedRail(false));
  // Nothing left to fill the workspace over: its panel closed, another layout opened, or a phone.
  createEffect(() => {
    const m = maximized();
    if (m !== null && (narrow() || doc.root.kind !== 'split' || !tabsOf(doc.root, m))) setMaximized(null);
  });
  return (
    <div class="workspace" classList={{ mobile: narrow(), covered: covered(), 'has-max': maximized() !== null }}>
      <Show when={shared()}>
        <DrawingRail target={() => (controllersChanged(), chartControllers.get(targetChart()?.id ?? ''))} />
      </Show>
      <Show
        when={narrow()}
        fallback={
          <div class="wsroot">
            <NodeView node={doc.root} />
          </div>
        }
      >
        <MobileShell />
      </Show>
    </div>
  );
}

/**
 * A phone shows one chart and nothing else. The panels a wide screen keeps
 * beside it wait behind the menu button in the chart's toolbar, and open over
 * the chart until they are closed — the shape every phone charting app has,
 * for the reason all of them have it: splits and tab strips want a mouse and
 * a wide screen, and on a phone they leave no chart to read.
 *
 * The saved layout is untouched: turn the phone or widen the window and the
 * splits are back as they were. A panel the layout never had is added as a tab
 * beside the chart the first time it is asked for, which is where it belongs
 * when that window is wide again.
 */
function MobileShell() {
  const [sheet, setSheet] = createSignal<string | null>(null);
  const [layoutsOpen, setLayoutsOpen] = createSignal(false);
  const [newWsOpen, setNewWsOpen] = createSignal(false);
  const charts = (): Panel[] => Object.values(doc.panels).filter((p) => p.type === 'chart');
  const panelCount = () => Object.keys(doc.panels).length;
  const chart = (): Panel | null => targetChart() ?? charts()[0] ?? null;
  const open = () => {
    const id = sheet();
    return id ? doc.panels[id] : undefined;
  };
  const currentWorkspaceName = () => workspaceTabs().find((t) => t.id === activeWorkspace())?.name ?? doc.name;

  // Choosing a market in the watchlist is what the sheet was opened for, so it
  // closes itself rather than leaving the chart behind it unseen.
  createEffect(on(() => { const c = chart(); return c && marketOf(c); }, () => setSheet(null), { defer: true }));
  // Switching workspaces closes any sheet belonging to the previous one and returns to single view.
  createEffect(on(activeWorkspace, () => { setSheet(null); setLayoutsOpen(false); setNewWsOpen(false); setMobileView('single'); }, { defer: true }));
  // Entering layout view closes any sheet so no panel is ever mounted in both the split tree and a sheet.
  createEffect(on(mobileView, (v) => { if (v === 'layout') { setSheet(null); setLayoutsOpen(false); setNewWsOpen(false); } }, { defer: true }));
  // A 1-panel workspace never shows layout view.
  createEffect(() => {
    if (panelCount() <= 1 && mobileView() === 'layout') setMobileView('single');
  });
  // Keep the active chart highlighted when entering layout view before any panel in this layout was tapped.
  createEffect(() => {
    if (mobileView() === 'layout') {
      const f = focusedPanelId();
      if (!f || !(f in doc.panels)) {
        const c = chart();
        if (c) focusPanel(c.id);
      }
    }
  });

  const show = (type: PanelType) => {
    setMobileMenu(false);
    setLayoutsOpen(false);
    setNewWsOpen(false);
    setMobileView('single');
    const held = Object.values(doc.panels).find((p) => p.type === type);
    if (held) {
      setSheet(held.id);
      return;
    }
    const from = chart();
    const panel = newPanel(type, from ? { link: from.link, market: marketOf(from), timeframe: timeframeOf(from) } : undefined);
    update((d) => addPanel(d, panel, from ? (tabsOf(d.root, from.id)?.id ?? null) : null, 'center'));
    setSheet(panel.id);
  };

  const selectWorkspace = (id: string) => {
    setSheet(null);
    setLayoutsOpen(false);
    setNewWsOpen(false);
    setMobileMenu(false);
    switchWorkspace(id);
  };

  const openNewWorkspace = () => {
    setSheet(null);
    setLayoutsOpen(false);
    setMobileMenu(false);
    setNewWsOpen(true);
  };

  const openLayouts = () => {
    setSheet(null);
    setNewWsOpen(false);
    setMobileMenu(false);
    setLayoutsOpen(true);
  };

  // A workspace with no chart has nowhere to put the menu button, which the
  // chart's toolbar carries: it gets a chart, and the phone its top row back.
  const addChart = () => {
    const panel = newPanel('chart');
    update((d) => addPanel(d, panel, null, 'center'));
    focusPanel(panel.id);
  };

  const overlay = (kind: 'palette' | 'settings' | 'help') => () => {
    setMobileMenu(false);
    setLayoutsOpen(false);
    setNewWsOpen(false);
    setOverlay({ kind });
  };

  return (
    <>
      <Show
        when={mobileView() === 'layout' && panelCount() > 1}
        fallback={
          /* Keyed by id: a chart chosen from the menu is that chart, mounted afresh;
             the one left keeps its bars and lets go of its pictures (engine/worker). */
          <Show
            when={chart()?.id}
            keyed
            fallback={
              <div class="mempty">
                <p>{tl('This workspace has no chart.')}</p>
                <button class="tb" onClick={addChart}>{tl('Open one')}</button>
              </div>
            }
          >
            {(id) => (
              <div class="panelbody" onPointerDown={() => focusPanel(id)}>
                <PanelView panel={doc.panels[id]!} />
              </div>
            )}
          </Show>
        }
      >
        <div class="mlayout-shell">
          <div class="wsroot mlayout-root">
            <NodeView node={doc.root} />
          </div>
          <div class="mlayout-bar">
            <button class="iconbtn burger" aria-label={tl('Menu')} onClick={() => setMobileMenu(true)}>
              <Icon name="menu" size={16} />
            </button>
            <span class="mlayout-hint">
              {(() => {
                const c = chart();
                return c ? `${symbolOf(marketOf(c))} ${tfLabel(timeframeOf(c))} · ${tl('Tap a chart to select')}` : tl('Tap a chart to select');
              })()}
            </span>
            <button
              class="mlayout-toggle"
              aria-label={tl('Open selected chart full screen')}
              title={tl('Open selected chart full screen')}
              onClick={() => setMobileView('single')}
            >
              <svg width={15} height={15} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M14 10l6-6M15 4h5v5M10 14l-6 6M4 15v5h5" />
              </svg>
            </button>
          </div>
        </div>
      </Show>

      <Show when={open()}>
        {(panel) => (
          <section class="msheet">
            <header class="mhead">
              <span class="mhead-tab">
                <Icon name={PANEL_ICON[panel().type]} size={14} />
                <span class="mhead-title">{panelTitle(panel())}</span>
              </span>
              <span class="spacer" />
              <button class="iconbtn" aria-label={tl('Close')} onClick={() => setSheet(null)}>
                <Icon name="close" size={15} />
              </button>
            </header>
            <div class="panelbody">
              <PanelView panel={panel()} />
            </div>
          </section>
        )}
      </Show>

      <Show when={newWsOpen()}>
        <section class="msheet">
          <header class="mhead">
            <span class="mhead-tab">
              <Icon name="plus" size={14} />
              <span class="mhead-title">{tl('New workspace')}</span>
            </span>
            <span class="spacer" />
            <button class="iconbtn" aria-label={tl('Close')} onClick={() => setNewWsOpen(false)}>
              <Icon name="close" size={15} />
            </button>
          </header>
          <div class="msheet-body">
            <WorkspaceMenu
              inSheet
              onClose={() => {
                setNewWsOpen(false);
                setMobileMenu(false);
              }}
            />
          </div>
        </section>
      </Show>

      <Show when={layoutsOpen()}>
        <section class="msheet">
          <header class="mhead">
            <span class="mhead-tab">
              <Icon name="layout" size={14} />
              <span class="mhead-title">{tl('Layouts')}</span>
            </span>
            <span class="spacer" />
            <button class="iconbtn" aria-label={tl('Close')} onClick={() => setLayoutsOpen(false)}>
              <Icon name="close" size={15} />
            </button>
          </header>
          <div class="msheet-body">
            <LayoutsMenu
              inSheet
              onClose={() => {
                setLayoutsOpen(false);
                setMobileMenu(false);
              }}
            />
          </div>
        </section>
      </Show>

      <Show when={mobileMenu()}>
        <div class="mscrim" onClick={() => setMobileMenu(false)} />
        <nav class="mdrawer" aria-label={tl('Menu')}>
          <div class="mdrawer-head">
            <div class="mdrawer-brand">
              <Brand />
              <span class="mdrawer-ws" title={currentWorkspaceName()}>{currentWorkspaceName()}</span>
            </div>
            <button class="iconbtn" aria-label={tl('Close')} onClick={() => setMobileMenu(false)}>
              <Icon name="close" size={15} />
            </button>
          </div>
          <div class="mdrawer-list">
            <div class="cap">{tl('Workspaces')}</div>
            <For each={workspaceTabs()}>
              {(tab) => (
                <button classList={{ cur: tab.id === activeWorkspace() }} onClick={() => selectWorkspace(tab.id)}>
                  <Icon name="layers" size={16} />
                  <span class="grow">{tab.name}</span>
                </button>
              )}
            </For>
            <button classList={{ cur: newWsOpen() }} onClick={openNewWorkspace}>
              <Icon name="plus" size={16} />
              <span class="grow">{tl('New workspace')}</span>
            </button>
            <button classList={{ cur: layoutsOpen() }} onClick={openLayouts}>
              <Icon name="layout" size={16} />
              <span class="grow">{tl('Layouts')}</span>
            </button>
            <Show when={charts().length > 1}>
              <hr />
              <div class="cap">{tl('Charts')}</div>
              <For each={charts()}>
                {(c) => (
                  <button
                    classList={{ cur: c.id === chart()?.id }}
                    onClick={() => {
                      focusPanel(c.id);
                      setSheet(null);
                      setLayoutsOpen(false);
                      setNewWsOpen(false);
                      setMobileMenu(false);
                      setMobileView('single');
                    }}
                  >
                    <Icon name={c.type === 'chart' && c.tpo ? 'tpo' : 'candles'} size={16} />
                    <span class="grow">{panelTitle(c)}</span>
                  </button>
                )}
              </For>
            </Show>
            <hr />
            <div class="cap">{tl('Panels')}</div>
            {/* Charts have their own section above: `tpo` is one of them, and
                asking for it here would make a new one every time. */}
            <For each={PANEL_TYPES.filter((t) => t !== 'chart' && t !== 'tpo')}>
              {(type) => (
                <button classList={{ cur: open()?.type === type }} onClick={() => show(type)}>
                  <Icon name={PANEL_ICON[type]} size={16} />
                  <span class="grow">{tl(PANEL_TITLE[type])}</span>
                  <Show when={type === 'alerts' && unread() > 0}>
                    <span class="al-badge">{unread()}</span>
                  </Show>
                </button>
              )}
            </For>
            <hr />
            <button
              onClick={() => {
                setTrainingOpen(false);
                setJournalOpen(true);
                setLayoutsOpen(false);
                setNewWsOpen(false);
                setMobileMenu(false);
              }}
            >
              <Icon name="pencil" size={16} />
              <span class="grow">{tl('Journal')}</span>
            </button>
            <button
              onClick={() => {
                setJournalOpen(false);
                setTrainingOpen(true);
                setLayoutsOpen(false);
                setNewWsOpen(false);
                setMobileMenu(false);
              }}
            >
              <Icon name="indicators" size={16} />
              <span class="grow">{tl('Training')}</span>
            </button>
            <button onClick={overlay('palette')}>
              <Icon name="layout" size={15} />
              <span class="grow">{tl('Commands')}</span>
            </button>
            <button onClick={overlay('settings')}>
              <Icon name="settings" size={16} />
              <span class="grow">{tl('Settings')}</span>
            </button>
            <button onClick={overlay('help')}>
              <Icon name="command" size={15} />
              <span class="grow">{tl('Shortcuts')}</span>
            </button>
          </div>
        </nav>
      </Show>
    </>
  );
}

function NodeView(props: { node: LayoutNode }) {
  return (
    <Switch>
      <Match when={props.node.kind === 'split' && (props.node as SplitNode)}>{(node) => <SplitView node={node()} />}</Match>
      <Match when={props.node.kind === 'tabs' && (props.node as TabsNode)}>{(node) => <TabsView node={node()} />}</Match>
    </Switch>
  );
}

function SplitView(props: { node: SplitNode }) {
  let el!: HTMLDivElement;
  /** Sizes while a gutter is being dragged; committed once, on release. */
  const [live, setLive] = createSignal<number[] | null>(null);
  const [active, setActive] = createSignal(-1);
  const sizes = () => live() ?? props.node.sizes;

  const startDrag = (index: number, e: PointerEvent) => {
    if (mobile()) return;
    e.preventDefault();
    const gutter = e.currentTarget as HTMLElement;
    gutter.setPointerCapture(e.pointerId);
    const row = props.node.dir === 'row';
    const rect = el.getBoundingClientRect();
    const total = row ? rect.width : rect.height;
    const start = row ? e.clientX : e.clientY;
    const initial = [...props.node.sizes];
    const pair = initial[index]! + initial[index + 1]!;
    const min = Math.min(pair / 2, MIN_CELL / total);
    setActive(index);
    const move = (ev: PointerEvent) => {
      const delta = ((row ? ev.clientX : ev.clientY) - start) / total;
      const a = Math.max(min, Math.min(pair - min, initial[index]! + delta));
      const next = [...initial];
      next[index] = a;
      next[index + 1] = pair - a;
      setLive(next);
    };
    const end = () => {
      gutter.removeEventListener('pointermove', move);
      gutter.removeEventListener('pointerup', end);
      gutter.removeEventListener('pointercancel', end);
      const final = live();
      setLive(null);
      setActive(-1);
      if (final) update((d) => setSizes(d, props.node.id, final));
    };
    gutter.addEventListener('pointermove', move);
    gutter.addEventListener('pointerup', end);
    gutter.addEventListener('pointercancel', end);
  };

  return (
    <div ref={el} class={`split ${props.node.dir}`}>
      <For each={props.node.children}>
        {(child, i) => (
          <>
            <Show when={i() > 0}>
              <div class="gutter" classList={{ active: active() === i() - 1 }} onPointerDown={(e) => startDrag(i() - 1, e)} />
            </Show>
            <div class="cell" style={{ flex: `${sizes()[i()] ?? 1} 1 0` }}>
              <NodeView node={child} />
            </div>
          </>
        )}
      </For>
    </div>
  );
}

const HINT: Record<DropZone, JSX.CSSProperties> = {
  center: { inset: '0' },
  left: { left: '0', top: '0', bottom: '0', width: '50%' },
  right: { right: '0', top: '0', bottom: '0', width: '50%' },
  top: { left: '0', right: '0', top: '0', height: '50%' },
  bottom: { left: '0', right: '0', bottom: '0', height: '50%' },
};

function zoneAt(e: DragEvent, el: HTMLElement): DropZone {
  const r = el.getBoundingClientRect();
  const x = (e.clientX - r.left) / r.width;
  const y = (e.clientY - r.top) / r.height;
  const edge = Math.min(x, 1 - x, y, 1 - y);
  if (edge > 0.22) return 'center';
  if (edge === x) return 'left';
  if (edge === 1 - x) return 'right';
  return edge === y ? 'top' : 'bottom';
}

function TabsView(props: { node: TabsNode }) {
  const [zone, setZone] = createSignal<DropZone | null>(null);
  /** Over the tab strip: the place among the tabs a tab let go would take, and where to mark it. */
  const [slot, setSlot] = createSignal<{ at: number; x: number } | null>(null);
  let tabsEl!: HTMLDivElement;
  let list!: HTMLDivElement;
  const slotAt = (e: DragEvent) => {
    const box = list.getBoundingClientRect();
    const tabs = [...list.querySelectorAll<HTMLElement>(':scope > .tab')].map((t) => t.getBoundingClientRect());
    const at = tabs.findIndex((r) => e.clientX < r.left + r.width / 2);
    const edge = at === -1 ? (tabs.at(-1)?.right ?? box.left) : tabs[at]!.left;
    return { at: at === -1 ? tabs.length : at, x: edge - box.left + list.scrollLeft };
  };
  const [adding, setAdding] = createSignal(false);
  useDismiss(adding, () => setAdding(false));
  const active = () => doc.panels[props.node.active];
  const focused = () => props.node.panels.includes(focusedPanelId() ?? '');

  // In phone layout view, the first tap on an unselected panel only selects it
  // (without reaching the chart/panel underneath); taps on the selected panel act normally.
  createEffect(() => {
    if (!mobile() || mobileView() !== 'layout') return;
    const swallowedPointers = new Set<number>();
    let swallowClick = false;
    let clickTimer: number | undefined;

    const resetClick = () => {
      swallowClick = false;
      if (clickTimer !== undefined) {
        clearTimeout(clickTimer);
        clickTimer = undefined;
      }
    };

    const stop = (e: Event) => {
      e.stopPropagation();
      e.preventDefault();
    };

    const onPointerDown = (e: PointerEvent) => {
      swallowedPointers.delete(e.pointerId);
      resetClick();
      if (focused()) return;
      swallowedPointers.add(e.pointerId);
      swallowClick = true;
      focusPanel(props.node.active);
      stop(e);
    };

    const onPointerMove = (e: PointerEvent) => {
      if (!swallowedPointers.has(e.pointerId)) return;
      stop(e);
    };

    const armClickReset = () => {
      if (clickTimer !== undefined) clearTimeout(clickTimer);
      clickTimer = window.setTimeout(resetClick, 400);
    };

    const onPointerUp = (e: PointerEvent) => {
      if (!swallowedPointers.has(e.pointerId)) return;
      swallowedPointers.delete(e.pointerId);
      stop(e);
      armClickReset();
    };

    const onPointerCancel = (e: PointerEvent) => {
      if (!swallowedPointers.has(e.pointerId)) return;
      swallowedPointers.delete(e.pointerId);
      resetClick();
      stop(e);
    };

    const onWindowPointerEnd = (e: PointerEvent) => {
      if (!swallowedPointers.delete(e.pointerId)) return;
      if (e.type === 'pointercancel') resetClick();
      else armClickReset();
    };

    const onClick = (e: MouseEvent) => {
      if (!swallowClick) return;
      resetClick();
      stop(e);
    };

    const onMouseOrTouch = (e: Event) => {
      if (swallowedPointers.size === 0 && !swallowClick) return;
      stop(e);
    };

    const onContextOrAux = (e: Event) => {
      if (swallowedPointers.size === 0 && !swallowClick) return;
      resetClick();
      stop(e);
    };

    tabsEl.addEventListener('pointerdown', onPointerDown, true);
    tabsEl.addEventListener('pointermove', onPointerMove, true);
    tabsEl.addEventListener('pointerup', onPointerUp, true);
    tabsEl.addEventListener('pointercancel', onPointerCancel, true);
    tabsEl.addEventListener('click', onClick, true);
    tabsEl.addEventListener('dblclick', onContextOrAux, true);
    tabsEl.addEventListener('auxclick', onContextOrAux, true);
    tabsEl.addEventListener('contextmenu', onContextOrAux, true);
    tabsEl.addEventListener('mousedown', onMouseOrTouch, true);
    tabsEl.addEventListener('mouseup', onMouseOrTouch, true);
    tabsEl.addEventListener('touchstart', onMouseOrTouch, true);
    tabsEl.addEventListener('touchmove', onMouseOrTouch, true);
    tabsEl.addEventListener('touchend', onMouseOrTouch, true);
    tabsEl.addEventListener('touchcancel', onMouseOrTouch, true);
    window.addEventListener('pointerup', onWindowPointerEnd);
    window.addEventListener('pointercancel', onWindowPointerEnd);

    onCleanup(() => {
      resetClick();
      swallowedPointers.clear();
      tabsEl.removeEventListener('pointerdown', onPointerDown, true);
      tabsEl.removeEventListener('pointermove', onPointerMove, true);
      tabsEl.removeEventListener('pointerup', onPointerUp, true);
      tabsEl.removeEventListener('pointercancel', onPointerCancel, true);
      tabsEl.removeEventListener('click', onClick, true);
      tabsEl.removeEventListener('dblclick', onContextOrAux, true);
      tabsEl.removeEventListener('auxclick', onContextOrAux, true);
      tabsEl.removeEventListener('contextmenu', onContextOrAux, true);
      tabsEl.removeEventListener('mousedown', onMouseOrTouch, true);
      tabsEl.removeEventListener('mouseup', onMouseOrTouch, true);
      tabsEl.removeEventListener('touchstart', onMouseOrTouch, true);
      tabsEl.removeEventListener('touchmove', onMouseOrTouch, true);
      tabsEl.removeEventListener('touchend', onMouseOrTouch, true);
      tabsEl.removeEventListener('touchcancel', onMouseOrTouch, true);
      window.removeEventListener('pointerup', onWindowPointerEnd);
      window.removeEventListener('pointercancel', onWindowPointerEnd);
    });
  });

  const drop = (where: DropZone, at?: number) => {
    const id = dragging();
    setZone(null);
    setSlot(null);
    setDragging(null);
    if (id) update((d) => movePanel(d, id, props.node.id, where, at));
  };

  const addHere = (type: PanelType, where: DropZone) => {
    setAdding(false);
    // A new split is the layout changing: back to it, to see where it went.
    setMaximized(null);
    const from = active();
    // A new chart starts on its own, on the ticker it came from: many charts
    // are many tickers, and a link would turn them all with the first one
    // changed. Beside another it is bare. TPO and the side panels follow the
    // chart they came from.
    const at = from ? { link: type === 'chart' ? null : from.link, market: marketOf(from), timeframe: timeframeOf(from) } : undefined;
    const panel = type === 'chart' && Object.values(doc.panels).some((p) => p.type === 'chart') ? bareChart(at) : newPanel(type, at);
    update((d) => addPanel(d, panel, props.node.id, where));
    focusPanel(panel.id);
  };

  return (
    <div ref={tabsEl} class="tabs" classList={{ focused: focused(), maximized: props.node.panels.includes(maximized() ?? '') }} onPointerDown={() => focusPanel(props.node.active)}>
      <div
        class="tabstrip"
        onDragOver={(e) => {
          if (!dragging()) return;
          e.preventDefault();
          setZone(null);
          setSlot(slotAt(e));
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setSlot(null);
        }}
        onDrop={(e) => {
          e.preventDefault();
          drop('center', slotAt(e).at);
        }}
      >
        <div class="tablist" ref={list}>
          <For each={props.node.panels}>{(id) => <Tab id={id} tabs={props.node} />}</For>
          <Show when={dragging() ? slot() : null}>{(s) => <div class="tabslot" style={{ left: `${s().x - 1}px` }} />}</Show>
        </div>
        <div class="tabtools">
          <button class="iconbtn" data-tip="Add a panel to this group" onPointerDown={(e) => e.stopPropagation()} onClick={() => setAdding((v) => !v)}>
            <Icon name="plus" size={12} />
          </button>
          <button class="iconbtn" data-tip="Split right" onClick={() => addHere(active()?.type ?? 'chart', 'right')}>
            <Icon name="splitRight" size={12} />
          </button>
          <button class="iconbtn" data-tip="Split down" onClick={() => addHere(active()?.type ?? 'chart', 'bottom')}>
            <Icon name="splitDown" size={12} />
          </button>
          <Show when={adding()}>
            <div class="menu" style={{ right: '0', top: 'var(--bar-tab)' }} onPointerDown={(e) => e.stopPropagation()}>
              <For each={PANEL_TYPES}>
                {(type) => (
                  <button onClick={() => addHere(type, 'center')}>
                    {tl(PANEL_TITLE[type])}
                    <span class="dim">{tl('new tab')}</span>
                  </button>
                )}
              </For>
            </div>
          </Show>
        </div>
      </div>
      <div class="panelbody">
        <Show when={active()} keyed>
          {(panel) => <PanelView panel={panel} />}
        </Show>
        <Show when={dragging()}>
          <div
            class="dropcover"
            onDragOver={(e) => {
              e.preventDefault();
              setZone(zoneAt(e, e.currentTarget));
            }}
            onDragLeave={() => setZone(null)}
            onDrop={(e) => {
              e.preventDefault();
              drop(zoneAt(e, e.currentTarget));
            }}
          >
            <Show when={zone()}>{(z) => <div class="drophint" style={HINT[z()]} />}</Show>
          </div>
        </Show>
      </div>
    </div>
  );
}

function Tab(props: { id: string; tabs: TabsNode }) {
  const panel = () => doc.panels[props.id];
  return (
    <Show when={panel()}>
      {(p) => (
        <div
          class="tab"
          classList={{ active: props.tabs.active === props.id }}
          draggable={true}
          data-tip={tlf('{0} — drag onto another group, or its edge, to dock it there', panelTitle(p()))}
          onDragStart={(e) => {
            e.dataTransfer?.setData('text/plain', props.id);
            if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
            // Changing the page during dragstart cancels the drag in Chromium.
            requestAnimationFrame(() => setDragging(props.id));
          }}
          onDragEnd={() => setDragging(null)}
          onClick={() => {
            if (props.tabs.active !== props.id) update((d) => activate(d, props.tabs.id, props.id));
            focusPanel(props.id);
          }}
          onAuxClick={(e) => {
            if (e.button === 1) update((d) => removePanel(d, props.id));
          }}
        >
          <LinkButton panel={p()} />
          <span class="label">{panelTitle(p())}</span>
          <Show when={p().type === 'alerts' && unread() > 0}>
            <span class="al-badge">{unread()}</span>
          </Show>
          <button
            class="close"
            data-tip="Close panel"
            onClick={(e) => {
              e.stopPropagation();
              update((d) => removePanel(d, props.id));
            }}
          >
            <Icon name="close" size={10} stroke={2.2} />
          </button>
        </div>
      )}
    </Show>
  );
}

/** Click to cycle through the link groups: panels in one group share a market. */
function LinkButton(props: { panel: Panel }) {
  const next = () => {
    const i = props.panel.link ? LINK_COLORS.indexOf(props.panel.link) : -1;
    return LINK_COLORS[i + 1] ?? null;
  };
  return (
    <button
      class="linkbtn"
      classList={{ linked: props.panel.link !== null }}
      style={props.panel.link ? { color: `var(--link-${props.panel.link})` } : undefined}
      data-tip={props.panel.link ? tlf('Linked to the {0} group — click for the next group', props.panel.link) : 'Not linked — click to join a group that shares one market'}
      onClick={(e) => {
        e.stopPropagation();
        setPanelLink(props.panel.id, next());
      }}
    >
      <Icon name="link" size={11} stroke={2.2} />
    </button>
  );
}

function PanelView(props: { panel: Panel }) {
  const p = props.panel;
  switch (p.type) {
    case 'chart':
      return <ChartPanel panel={p} />;
    case 'watchlist':
      return <WatchlistPanel panel={p} />;
    case 'values':
      return <ValuesPanel panel={p} />;
    case 'liquidations':
      return <LiquidationsPanel panel={p} />;
    case 'flow':
      return <FlowPanel panel={p} />;
    case 'signals':
      return <SignalsPanel panel={p} />;
    case 'alerts':
      return <AlertsPanel panel={p} />;
    case 'dom':
      return <DomPanel panel={p} />;
    case 'tape':
      return <TapePanel panel={p} />;
    case 'gex':
      return <GexPanel panel={p} />;
    case 'footprint':
      return <FootprintPanel panel={p} />;
    case 'econ':
      return <EconPanel panel={p} />;
    case 'trade':
    case 'positions':
      return <Trading panel={p} />;
  }
}
