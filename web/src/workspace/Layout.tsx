/**
 * The terminal layout: splits with draggable gutters, tab groups, and docking
 * by dragging a tab onto another group's centre or edge — or onto a tab
 * strip, between its tabs, which reorders them.
 */
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from 'solid-js';
import { lazy } from '../lib/lazy';
import { chartControllers, controllersChanged, covered, dragging, mobile, mobileMenu, mobileView, setJournalOpen, setMobile, setMobileMenu, setMobileView, setOverlay, setSharedRail, setTrainingOpen } from '../app/ui';
import { DrawingRail } from '../panels/DrawingRail';
import { useDismiss } from '../lib/dismiss';
import { unread } from '../lib/alerts';
import { Icon, IconTile, type IconName } from '../lib/icons';
import { Brand } from '../components/Brand';
import { symbolOf } from '../lib/markets';
import { tfLabel } from '../lib/timeframes';
import { ChartPanel } from '../panels/ChartPanel';
import { activate, addPanel, bareChart, findNode, movePanel, newPanel, PANEL_TITLE, PANEL_TYPES, removePanel, setSizes, swapPanels, tabsOf, type DropZone, type LayoutNode, type Panel, type PanelType, type SplitNode, type TabsNode, type WorkspaceDoc } from './model';
import { doc, focusedPanelId, focusPanel, marketOf, maximized, saveNow, setMaximized, targetChart, timeframeOf, toggleMaximized, update } from './store';
import { dragTarget, registerDragRoot, startPanelDrag, type DragTarget, type DragUnit } from './drag';
import { activePanelIds, clearPanelCache, panelNode, schedulePrunePanelCache } from './panel-cache';
import { activeWorkspace, switchWorkspace, workspaceTabs } from './workspaces';
import { tl, tlf } from '../lib/i18n';
import { WorkspaceMenu } from '../components/Workspaces';
import { AnchoredMenu, PanelTypeItems } from './GroupTools';
import { PanelHeadEnd, PanelHeadStart, panelHeadRow, registerPanelChrome } from './panel-chrome';
import { LinkPicker } from './LinkPicker';
import './panel-chrome.css';
import './phone-layout.css';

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
  values: 'pulse',
  footprint: 'footprint',
  dom: 'book',
  tape: 'tape',
  gex: 'gamma',
  trade: 'wallet',
  positions: 'layers',
  liquidations: 'bolt',
  flow: 'swap',
  signals: 'signal',
  alerts: 'bell',
  econ: 'calendar',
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
export const MOBILE_QUERY = '(max-width: 760px), (max-height: 500px) and (pointer: coarse)';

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
  setMobile(narrow());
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
  // Keep active split-tree panels alive across moves/swaps; dispose inactive or removed ones once updates settle.
  const treeShown = () => !narrow() || (mobileView() === 'layout' && Object.keys(doc.panels).length > 1);
  createEffect(() => {
    if (!treeShown()) return;
    activePanelIds(doc.root);
    Object.keys(doc.panels).length;
    schedulePrunePanelCache();
  });
  return (
    <div class="workspace" classList={{ mobile: narrow(), covered: covered(), 'has-max': maximized() !== null }}>
      <Show when={shared()}>
        <DrawingRail target={() => (controllersChanged(), chartControllers.get(targetChart()?.id ?? ''))} />
      </Show>
      <Show
        when={narrow()}
        fallback={
          <div class="wsroot" ref={(el) => { registerDragRoot(el); onCleanup(() => registerDragRoot(null)); }}>
            <CachedLayoutTree />
            <DragOverlay />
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
          <div class="wsroot mlayout-root" ref={(el) => { registerDragRoot(el); onCleanup(() => registerDragRoot(null)); }}>
            <CachedLayoutTree />
            <DragOverlay />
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
              <Icon name="expand" size={15} />
            </button>
          </div>
        </div>
      </Show>

      <Show when={open()}>
        {(panel) => (
          <section class="msheet">
            <header class="mhead">
              <span class="mhead-tab">
                <IconTile name={PANEL_ICON[panel().type]} size={13} />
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
              <IconTile name="plus" size={13} />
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
              <IconTile name="layout" size={13} />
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
                  <IconTile name="layers" size={15} />
                  <span class="grow">{tab.name}</span>
                </button>
              )}
            </For>
            <button classList={{ cur: newWsOpen() }} onClick={openNewWorkspace}>
              <IconTile name="plus" size={15} />
              <span class="grow">{tl('New workspace')}</span>
            </button>
            <button classList={{ cur: layoutsOpen() }} onClick={openLayouts}>
              <IconTile name="layout" size={15} />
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
                    <IconTile name={c.type === 'chart' && c.tpo ? 'tpo' : 'candles'} size={15} />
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
                  <IconTile name={PANEL_ICON[type]} size={15} />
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
              <IconTile name="journal" size={15} />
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
              <IconTile name="target" size={15} />
              <span class="grow">{tl('Training')}</span>
            </button>
            <button onClick={overlay('palette')}>
              <IconTile name="command" size={15} />
              <span class="grow">{tl('Commands')}</span>
            </button>
            <button onClick={overlay('settings')}>
              <IconTile name="settings" size={15} />
              <span class="grow">{tl('Settings')}</span>
            </button>
            <button onClick={overlay('help')}>
              <IconTile name="keyboard" size={15} />
              <span class="grow">{tl('Shortcuts')}</span>
            </button>
          </div>
        </nav>
      </Show>
    </>
  );
}

function CachedLayoutTree() {
  onCleanup(clearPanelCache);
  return <NodeView node={doc.root} />;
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

  const resetPair = (index: number) => {
    const next = [...props.node.sizes];
    const half = (next[index]! + next[index + 1]!) / 2;
    next[index] = half;
    next[index + 1] = half;
    update((d) => setSizes(d, props.node.id, next));
  };

  const nudgePair = (index: number, dir: -1 | 1, big: boolean) => {
    const row = props.node.dir === 'row';
    const rect = el.getBoundingClientRect();
    const total = Math.max(1, row ? rect.width : rect.height);
    const initial = [...props.node.sizes];
    const pair = initial[index]! + initial[index + 1]!;
    const min = Math.min(pair / 2, MIN_CELL / total);
    const step = (big ? 0.08 : 0.025) * dir;
    const a = Math.max(min, Math.min(pair - min, initial[index]! + step));
    const next = [...initial];
    next[index] = a;
    next[index + 1] = pair - a;
    update((d) => setSizes(d, props.node.id, next));
  };

  const startDrag = (index: number, e: PointerEvent) => {
    if (e.pointerType !== 'touch' && e.button !== 0) return;
    if (e.cancelable) e.preventDefault();
    const gutter = e.currentTarget as HTMLElement;
    const pointerId = e.pointerId;
    try {
      gutter.setPointerCapture(pointerId);
    } catch {
      // Fall back to window listeners if capture is rejected.
    }
    const row = props.node.dir === 'row';
    const rect = el.getBoundingClientRect();
    const total = Math.max(1, row ? rect.width : rect.height);
    const start = row ? e.clientX : e.clientY;
    const initial = [...props.node.sizes];
    const pair = initial[index]! + initial[index + 1]!;
    const min = Math.min(pair / 2, MIN_CELL / total);
    let latestPos = start;
    let rafId = 0;
    let finished = false;
    setActive(index);

    const computeNext = (pos: number): number[] => {
      const delta = (pos - start) / total;
      const a = Math.max(min, Math.min(pair - min, initial[index]! + delta));
      const next = [...initial];
      next[index] = a;
      next[index + 1] = pair - a;
      return next;
    };

    const flush = () => {
      rafId = 0;
      if (finished) return;
      setLive(computeNext(latestPos));
    };

    const move = (ev: PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      if (ev.cancelable) ev.preventDefault();
      latestPos = row ? ev.clientX : ev.clientY;
      if (rafId === 0) rafId = requestAnimationFrame(flush);
    };

    const onTouchMove = (ev: TouchEvent) => {
      if (ev.cancelable) ev.preventDefault();
    };

    const end = (ev?: Event) => {
      if (finished) return;
      if (ev instanceof PointerEvent && ev.pointerId !== pointerId) return;
      finished = true;
      if (rafId !== 0) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      gutter.removeEventListener('pointermove', move);
      gutter.removeEventListener('pointerup', end);
      gutter.removeEventListener('pointercancel', end);
      gutter.removeEventListener('lostpointercapture', end);
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', end);
      window.removeEventListener('pointercancel', end);
      window.removeEventListener('touchmove', onTouchMove);
      try {
        if (gutter.hasPointerCapture(pointerId)) gutter.releasePointerCapture(pointerId);
      } catch {
        // Already released.
      }
      const moved = Math.abs(latestPos - start) > 0.5;
      const final = moved ? computeNext(latestPos) : live();
      setLive(null);
      setActive(-1);
      if (final) update((d) => setSizes(d, props.node.id, final));
    };

    gutter.addEventListener('pointermove', move);
    gutter.addEventListener('pointerup', end);
    gutter.addEventListener('pointercancel', end);
    gutter.addEventListener('lostpointercapture', end);
    window.addEventListener('pointermove', move, { passive: false });
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
    if (e.pointerType === 'touch') window.addEventListener('touchmove', onTouchMove, { passive: false });
  };

  return (
    <div ref={el} class={`split ${props.node.dir}`} classList={{ resizing: active() !== -1 }}>
      <For each={props.node.children}>
        {(child, i) => (
          <>
            <Show when={i() > 0}>
              <div
                class="gutter"
                classList={{ active: active() === i() - 1 }}
                role="separator"
                aria-orientation={props.node.dir === 'row' ? 'vertical' : 'horizontal'}
                aria-label={tl('Resize panels')}
                tabIndex={mobile() ? undefined : 0}
                onPointerDown={(e) => startDrag(i() - 1, e)}
                onDblClick={() => resetPair(i() - 1)}
                onKeyDown={(e) => {
                  const row = props.node.dir === 'row';
                  if (row && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
                    e.preventDefault();
                    nudgePair(i() - 1, e.key === 'ArrowLeft' ? -1 : 1, e.shiftKey);
                  } else if (!row && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
                    e.preventDefault();
                    nudgePair(i() - 1, e.key === 'ArrowUp' ? -1 : 1, e.shiftKey);
                  } else if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    resetPair(i() - 1);
                  }
                }}
              />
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

/** Two groups trade what they hold; each slot keeps its own size. */
function swapGroups(d: WorkspaceDoc, aId: string, bId: string): void {
  const a = findNode(d.root, aId);
  const b = findNode(d.root, bId);
  if (a?.kind !== 'tabs' || b?.kind !== 'tabs' || a === b) return;
  [a.panels, b.panels] = [b.panels, a.panels];
  [a.active, b.active] = [b.active, a.active];
}

/**
 * The layout change for a move that ended on `target`. The drag engine (drag.ts) has already put the
 * lifted element back; it glides every panel that changed slot once this returns.
 * - centre of another panel: swap (a whole group trades with the group under it; a tab trades with
 *   the panel that group shows);
 * - thin edge band: dock beside it;
 * - tab strip, or a lone panel's header for a torn-out tab: join its tabs.
 */
function commitDrop(unit: DragUnit, panelId: string, tabsId: string, target: DragTarget): void {
  if (target.kind === 'slot') {
    update((d) => movePanel(d, panelId, target.tabsId, 'center', target.at));
  } else if (target.zone === 'center') {
    if (unit === 'group') update((d) => swapGroups(d, tabsId, target.tabsId));
    else update((d) => swapPanels(d, panelId, target.tabsId));
  } else {
    update((d) => movePanel(d, panelId, target.tabsId, target.zone));
  }
}

/** Where a dragged panel will land: a thin line at an edge it docks beside, or the place among a strip's tabs. */
function DragOverlay() {
  const [lastEdge, setLastEdge] = createSignal<Extract<DragTarget, { kind: 'zone' }> | null>(null);
  const [lastSlot, setLastSlot] = createSignal<Extract<DragTarget, { kind: 'slot' }> | null>(null);
  const [lastBand, setLastBand] = createSignal<Extract<DragTarget, { kind: 'slot' }> | null>(null);
  const edge = () => {
    const t = dragTarget();
    return t?.kind === 'zone' && !t.isSwap ? t : null;
  };
  const slotAt = () => {
    const t = dragTarget();
    return t?.kind === 'slot' && !t.band ? t : null;
  };
  const bandAt = () => {
    const t = dragTarget();
    return t?.kind === 'slot' && t.band ? t : null;
  };

  createEffect(() => {
    if (!dragging()) {
      setLastEdge(null);
      setLastSlot(null);
      setLastBand(null);
      return;
    }
    const e = edge();
    if (e) setLastEdge(e);
    const s = slotAt();
    if (s) setLastSlot(s);
    const b = bandAt();
    if (b) setLastBand(b);
  });

  return (
    <Show when={dragging()}>
      <div class="drag-overlay">
        <div
          class="dropedge"
          classList={{ on: edge() !== null }}
          style={
            lastEdge()
              ? {
                  transform: `translate3d(${lastEdge()!.x}px, ${lastEdge()!.y}px, 0)`,
                  width: `${lastEdge()!.width}px`,
                  height: `${lastEdge()!.height}px`,
                }
              : undefined
          }
        />
        <div
          class="dropband"
          classList={{ on: bandAt() !== null }}
          style={
            lastBand()
              ? {
                  transform: `translate3d(${lastBand()!.x}px, ${lastBand()!.y}px, 0)`,
                  width: `${lastBand()!.width ?? 0}px`,
                  height: `${lastBand()!.height}px`,
                }
              : undefined
          }
        >
          <span class="dropband-label">{tl('Add as tab')}</span>
        </div>
        <div
          class="tabslot"
          classList={{ on: slotAt() !== null }}
          style={
            lastSlot()
              ? {
                  transform: `translate3d(${lastSlot()!.x}px, ${lastSlot()!.y}px, 0)`,
                  height: `${lastSlot()!.height}px`,
                }
              : undefined
          }
        />
      </div>
    </Show>
  );
}

function TabsView(props: { node: TabsNode }) {
  let tabsEl!: HTMLDivElement;
  let listEl: HTMLDivElement | undefined;
  let bodyHost!: HTMLDivElement;
  let moreBtn: HTMLButtonElement | undefined;
  const [adding, setAdding] = createSignal(false);
  const [moreOpen, setMoreOpen] = createSignal(false);
  const [ovLeft, setOvLeft] = createSignal(false);
  const [ovRight, setOvRight] = createSignal(false);
  const active = () => doc.panels[props.node.active];
  const focused = () => props.node.panels.includes(focusedPanelId() ?? '');

  const syncOverflow = () => {
    const el = listEl;
    if (!el) {
      setOvLeft(false);
      setOvRight(false);
      return;
    }
    setOvLeft(el.scrollLeft > 1);
    setOvRight(el.scrollLeft + el.clientWidth < el.scrollWidth - 1);
  };

  createEffect(() => {
    const shown = props.node.panels.length > 1;
    props.node.panels.join(',');
    if (!shown) {
      setOvLeft(false);
      setOvRight(false);
      return;
    }
    const el = listEl;
    if (!el) return;
    let frame = 0;
    const schedule = () => {
      if (frame === 0) frame = requestAnimationFrame(() => { frame = 0; syncOverflow(); });
    };
    schedule();
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    onCleanup(() => {
      if (frame !== 0) cancelAnimationFrame(frame);
      ro.disconnect();
    });
  });

  createEffect(() => {
    const shown = props.node.panels.length > 1;
    void props.node.active;
    props.node.panels.join(',');
    if (!shown) return;
    const list = listEl;
    if (!list) return;
    let raf = 0;
    const revealActive = () => {
      raf = 0;
      const el = list.querySelector<HTMLElement>('.tab.active');
      if (!el) return;
      const l = el.offsetLeft;
      const r = l + el.offsetWidth;
      if (l < list.scrollLeft + 16) list.scrollLeft = l - 16;
      else if (r > list.scrollLeft + list.clientWidth - 16) list.scrollLeft = r - list.clientWidth + 16;
    };
    const schedule = () => {
      if (raf) cancelAnimationFrame(raf);
      raf = requestAnimationFrame(revealActive);
    };
    schedule();
    const ro = new ResizeObserver(schedule);
    ro.observe(list);
    onCleanup(() => {
      if (raf) cancelAnimationFrame(raf);
      ro.disconnect();
    });
  });

  const onListWheel = (e: WheelEvent) => {
    const el = listEl;
    if (!el || el.scrollWidth <= el.clientWidth) return;
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
    const prev = el.scrollLeft;
    el.scrollLeft += e.deltaY;
    if (el.scrollLeft !== prev) e.preventDefault();
  };

  createEffect(() => {
    const id = props.node.active;
    if (!bodyHost || !id) return;
    panelNode(id, PanelView, bodyHost);
  });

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
      const target = e.target as Element | null;
      if (target && (target.closest('.ph-start, .ph-end, .tabstrip, .tab, .gutter') || panelHeadRow(target))) {
        focusPanel(props.node.active);
        return;
      }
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

  const isMax = () => props.node.panels.includes(maximized() ?? '');

  const popOut = () => {
    if (mobile()) return;
    const a = active();
    if (!a) return;
    // Flush local workspace before opening the pop-out so newly added panels exist in localStorage.
    saveNow();
    const id = a.id;
    const url = location.pathname + '?widget=' + encodeURIComponent(id);
    if (!window.open(url, 'muara-widget-' + id, 'popup,width=520,height=640')) {
      location.assign(url);
    }
  };

  const addHere = (type: PanelType, where: DropZone) => {
    setAdding(false);
    setMoreOpen(false);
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

  const isSingle = () => props.node.panels.length <= 1;

  /** Moves the whole group: a lone panel's header row, or the empty part of a tab strip, is the handle. */
  const dragGroup = (e: PointerEvent, handle: HTMLElement) => {
    const panelId = props.node.active;
    const tabsId = props.node.id;
    startPanelDrag({ e, handle, unit: 'group', panelId, tabsId, commit: (target) => commitDrop('group', panelId, tabsId, target) });
  };
  // Heard before the panel's own handlers, so no header can swallow the press; the engine itself
  // ignores presses on controls and starts only after the pointer has really moved (or a touch held).
  createEffect(() => {
    const onHeadDown = (e: PointerEvent) => {
      if (props.node.panels.length !== 1) return;
      const t = e.target as Element | null;
      const row = t ? panelHeadRow(t) : null;
      if (row) dragGroup(e, row);
    };
    tabsEl.addEventListener('pointerdown', onHeadDown, true);
    onCleanup(() => tabsEl.removeEventListener('pointerdown', onHeadDown, true));
  });

  // A lone panel has no tab strip: its link chip and actions sit in its own first row.
  const onlyId = createMemo(() => (props.node.panels.length === 1 ? props.node.panels[0] : undefined));
  const chartHeadId = createMemo(() => {
    const id = onlyId();
    return id && mobile() && mobileView() === 'layout' && doc.panels[id]?.type === 'chart' ? id : undefined;
  });
  createEffect(() => {
    const id = onlyId();
    if (!id) return;
    const off = registerPanelChrome(id, {
      get panel() {
        return doc.panels[id]!;
      },
      icons: PANEL_ICON,
      get isMax() {
        return isMax();
      },
      onAdd: addHere,
      onToggleMax: () => toggleMaximized(id),
      onPopOut: popOut,
      onClose: () => update((d) => removePanel(d, id)),
    });
    onCleanup(off);
  });
  // The panel a moving card is over: its border lights up.
  const isDropTarget = () => {
    const t = dragTarget();
    return t !== null && t.tabsId === props.node.id && (t.kind === 'slot' || t.isSwap);
  };

  return (
    <div
      ref={tabsEl}
      data-tabs-id={props.node.id}
      class="tabs"
      classList={{
        focused: focused(),
        maximized: props.node.panels.includes(maximized() ?? ''),
        single: isSingle(),
        'drop-target': isDropTarget(),
      }}
      onPointerDown={() => focusPanel(props.node.active)}
    >
      {/* Phone layout view hides a chart's own toolbar; this slim row stands in as its header: link chip, title, ⋯, and the handle for moving the chart. */}
      <Show when={chartHeadId()}>
        {(id) => (
          <div class="mlayout-chart-head">
            <PanelHeadStart panelId={id()} />
            <span class="mch-title">{panelTitle(doc.panels[id()]!)}</span>
            <PanelHeadEnd panelId={id()} />
          </div>
        )}
      </Show>
      <Show when={props.node.panels.length > 1}>
        <div
          class="tabstrip"
          onPointerDown={(e) => {
            // The strip's empty part moves the whole group; a tab moves only itself (Tab).
            if ((e.target as Element).closest('.tab')) return;
            dragGroup(e, e.currentTarget);
          }}
        >
          <div
            class="tablist"
            classList={{ 'overflow-left': ovLeft(), 'overflow-right': ovRight(), scrollable: ovLeft() || ovRight() }}
            ref={(el) => { listEl = el; }}
            onScroll={syncOverflow}
            onWheel={onListWheel}
          >
            <For each={props.node.panels}>{(id) => <Tab id={id} tabs={props.node} />}</For>
          </div>
          <div class="tabtools">
            <button
              type="button"
              class="iconbtn ts-wide-only"
              classList={{ on: isMax() }}
              data-tip={isMax() ? 'Restore' : 'Maximize'}
              aria-label={tl(isMax() ? 'Restore' : 'Maximize')}
              onClick={() => {
                const a = active();
                if (a) toggleMaximized(a.id);
              }}
            >
              <Icon name={isMax() ? 'collapse' : 'expand'} size={12} />
            </button>
            <button
              type="button"
              class="iconbtn ts-wide-only"
              data-tip="Pop out widget"
              aria-label={tl('Pop out widget')}
              onClick={popOut}
            >
              <Icon name="external" size={12} />
            </button>
            <button
              ref={moreBtn}
              type="button"
              class="iconbtn"
              classList={{ on: moreOpen() }}
              data-tip={tl('More actions')}
              aria-label={tl('More actions')}
              aria-expanded={moreOpen()}
              onPointerDown={(e) => e.stopPropagation()}
              onClick={() => {
                setMoreOpen((v) => {
                  if (v) setAdding(false);
                  return !v;
                });
              }}
            >
              <Icon name="more" size={12} />
            </button>
            <AnchoredMenu
              open={moreOpen()}
              anchor={() => moreBtn}
              onClose={() => {
                setMoreOpen(false);
                setAdding(false);
              }}
            >
              <button
                type="button"
                class="gt-add-toggle"
                classList={{ cur: adding() }}
                aria-expanded={adding()}
                onClick={() => setAdding((v) => !v)}
              >
                <span class="grow">{tl('Add a panel')}</span>
                <span class="gt-chev" classList={{ open: adding() }}>
                  <Icon name="chevron" size={11} />
                </span>
              </button>
              <Show when={adding()}>
                <div class="gt-add-list">
                  <PanelTypeItems icons={PANEL_ICON} onPick={(type) => addHere(type, 'center')} />
                </div>
              </Show>
              <hr />
              <button
                type="button"
                onClick={() => {
                  setMoreOpen(false);
                  setAdding(false);
                  const a = active();
                  if (a) toggleMaximized(a.id);
                }}
              >
                <span class="grow">{tl(isMax() ? 'Restore' : 'Maximize')}</span>
                <Icon name={isMax() ? 'collapse' : 'expand'} size={12} />
              </button>
              <Show when={!mobile()}>
                <button
                  type="button"
                  onClick={() => {
                    setMoreOpen(false);
                    setAdding(false);
                    popOut();
                  }}
                >
                  <span class="grow">{tl('Pop out widget')}</span>
                  <Icon name="external" size={12} />
                </button>
              </Show>
              <hr />
              <button type="button" onClick={() => addHere(active()?.type ?? 'chart', 'right')}>
                <span class="grow">{tl('Split right')}</span>
                <Icon name="splitRight" size={12} />
              </button>
              <button type="button" onClick={() => addHere(active()?.type ?? 'chart', 'bottom')}>
                <span class="grow">{tl('Split down')}</span>
                <Icon name="splitDown" size={12} />
              </button>
              <hr />
              <button
                type="button"
                onClick={() => {
                  setMoreOpen(false);
                  setAdding(false);
                  const a = active();
                  if (a) update((d) => removePanel(d, a.id));
                }}
              >
                <span class="grow">{tl('Close tab')}</span>
                <Icon name="close" size={11} />
              </button>
            </AnchoredMenu>
          </div>
        </div>
      </Show>
      <div class="panelbody" ref={bodyHost} />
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
          classList={{ active: props.tabs.active === props.id, dragging: dragging() === props.id }}
          data-tip={tlf('{0} — drag to swap with another panel, onto a tab strip to join it, or onto an edge to place it beside', panelTitle(p()))}
          onPointerDown={(e) => {
            // A mouse or pen press opens the tab at once, as in a browser, so the link chip
            // (which keeps its own click) never leaves a tab unreachable. Touch opens on tap,
            // because a press there may be the start of a swipe along the strip.
            if (e.pointerType !== 'touch' && e.button === 0 && props.tabs.active !== props.id && !(e.target as Element | null)?.closest('.close')) {
              update((d) => activate(d, props.tabs.id, props.id));
              focusPanel(props.id);
            }
            // One tab leaves its group; it opens first, so the panel being moved is the one on show.
            const panelId = props.id;
            const tabsId = props.tabs.id;
            startPanelDrag({
              e,
              handle: e.currentTarget,
              unit: 'tab',
              panelId,
              tabsId,
              touch: 'tab',
              prepare: () => {
                if (props.tabs.active !== panelId) update((d) => activate(d, tabsId, panelId));
              },
              commit: (target) => commitDrop('tab', panelId, tabsId, target),
            });
          }}
          onClick={() => {
            if (props.tabs.active !== props.id) update((d) => activate(d, props.tabs.id, props.id));
            focusPanel(props.id);
          }}
          onAuxClick={(e) => {
            if (e.button === 1) update((d) => removePanel(d, props.id));
          }}
        >
          <LinkPicker panel={p()} />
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

export function PanelView(props: { panel: Panel }) {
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
