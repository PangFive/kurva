/**
 * Moving panels: press a panel's own header, drag it, drop it on another panel to swap.
 *
 * While dragging, the REAL element is lifted — never cloned, so a chart's OffscreenCanvas keeps
 * drawing — and follows the pointer with the grab offset it was pressed at:
 * - `unit: 'group'`: the whole `.tabs` group (a lone panel's header row, or the empty part of a tab
 *   strip) becomes the card; its `.cell` keeps the slot, shown as a dashed placeholder.
 * - `unit: 'tab'`: one tab torn out of a strip; the panel's `.panelhost` becomes the card and the
 *   group's `.panelbody` shows the placeholder.
 * Nothing else reflows. The panel under the pointer is highlighted; releasing swaps the two, and the
 * panels glide to their new slots (FLIP on the real hosts). A thin edge band docks beside a panel;
 * a tab strip (or a lone panel's header, for a torn-out tab) takes a tab.
 *
 * Input: a mouse press arms after a few pixels, so a plain click on a header still works. Touch
 * needs a short press-and-hold, so swiping a scrollable strip or page is left to the browser.
 */
import { createSignal } from 'solid-js';
import { setDragging } from '../app/ui';
import { findNode, type DropZone } from './model';
import { peekPanelNode } from './panel-cache';
import { doc, maximized } from './store';

const MOUSE_THRESHOLD_PX = 4;
const TOUCH_PULL_PX = 6;
const TOUCH_HOLD_MS = 220;
const TOUCH_CANCEL_PX = 8;
/** A press that never moved this far is a tap, even when held long enough to arm. */
const TAP_SLOP_PX = 6;
/** Edge docking: a thin band, at most this share of the panel and this many pixels wide. */
const EDGE_FRACTION = 0.14;
const EDGE_MAX_PX = 28;
/** The top of a panel is its header, where a card is usually grabbed and dropped: keep that a swap. */
const EDGE_TOP_MAX_PX = 10;
const EDGE_LINE_PX = 3;
const FLIP_MS = 240;
const FLIP_EASE = 'cubic-bezier(.2, .8, .2, 1)';

/** What never starts a move: controls, and anything that has its own use for a press. */
const NO_DRAG =
  'button, a, input, select, textarea, label, summary, [role="button"], [role="tab"], [contenteditable=""], [contenteditable="true"], .gutter, [data-no-drag]';

export type DragUnit = 'group' | 'tab';

export interface SlotTarget {
  kind: 'slot';
  tabsId: string;
  at: number;
  x: number;
  y: number;
  height: number;
  band?: boolean;
  width?: number;
}

export interface ZoneTarget {
  kind: 'zone';
  tabsId: string;
  zone: DropZone;
  x: number;
  y: number;
  width: number;
  height: number;
  /** The centre: the two panels swap. Otherwise a thin edge line, and the panel docks beside. */
  isSwap: boolean;
}

export type DragTarget = SlotTarget | ZoneTarget;

export interface PanelDragSpec {
  /** The `pointerdown` that may start the move. */
  e: PointerEvent;
  /** The header row, tab strip or tab that was pressed. */
  handle: HTMLElement;
  unit: DragUnit;
  /** The panel that moves (for a group: the one it shows). */
  panelId: string;
  /** The group it comes from. */
  tabsId: string;
  /** `'tab'`: a tab in a strip, which swipes the strip sideways and tears off when pulled down. */
  touch?: 'hold' | 'tab';
  /** Runs once the move starts, before anything is lifted (open the dragged tab). */
  prepare?: () => void;
  /** The layout change for a drop on `target`. */
  commit: (target: DragTarget) => void;
}

interface CachedTab {
  left: number;
  right: number;
  width: number;
}

interface CachedGroup {
  tabsId: string;
  panelIds: string[];
  /** Where the group sits: for the group being carried, the slot it left. */
  rect: DOMRect;
  stripRect: DOMRect | null;
  listRect: DOMRect | null;
  /** The first row of a lone panel. */
  headRect: DOMRect | null;
  tabs: CachedTab[];
}

interface RectCache {
  rootRect: DOMRect;
  groups: CachedGroup[];
}

interface HitContext {
  unit: DragUnit;
  panelId: string;
  tabsId: string;
  /** A whole group of several tabs only swaps. */
  swapOnly: boolean;
}

const [dragTarget, setDragTarget] = createSignal<DragTarget | null>(null);
export { dragTarget };

let rootEl: HTMLElement | null = null;

export function registerDragRoot(el: HTMLElement | null): void {
  // The layout was torn down or rebuilt (another view, a phone/desktop switch): a drag in flight
  // holds elements and rectangles of the old one, so it ends here and commits nothing.
  if (el !== rootEl) cancelPanelDrag();
  rootEl = el;
}

/** Ends a move in progress without committing it (the layout is going away, or was rebuilt). */
export function cancelPanelDrag(): void {
  activeSessionCleanup?.();
}

/** True for a press that may start a move: not on a control. */
export function isHandleTarget(target: EventTarget | null): boolean {
  return target instanceof Element && !target.closest(NO_DRAG);
}

function sameTarget(a: DragTarget | null, b: DragTarget | null): boolean {
  if (a === b) return true;
  if (!a || !b || a.kind !== b.kind || a.tabsId !== b.tabsId) return false;
  if (a.kind === 'slot' && b.kind === 'slot') {
    return (
      a.at === b.at &&
      Boolean(a.band) === Boolean(b.band) &&
      Math.abs((a.width ?? 0) - (b.width ?? 0)) < 0.5 &&
      Math.abs(a.x - b.x) < 0.5 &&
      Math.abs(a.y - b.y) < 0.5 &&
      Math.abs(a.height - b.height) < 0.5
    );
  }
  if (a.kind === 'zone' && b.kind === 'zone') {
    return (
      a.zone === b.zone &&
      a.isSwap === b.isSwap &&
      Math.abs(a.x - b.x) < 0.5 &&
      Math.abs(a.y - b.y) < 0.5 &&
      Math.abs(a.width - b.width) < 0.5 &&
      Math.abs(a.height - b.height) < 0.5
    );
  }
  return false;
}

function inside(rect: DOMRect, x: number, y: number): boolean {
  return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
}

/** The edge band the pointer is in, or the centre (a swap). */
function zoneAtRect(x: number, y: number, r: DOMRect): DropZone {
  const bandX = Math.max(1, Math.min(r.width * EDGE_FRACTION, EDGE_MAX_PX));
  const bandY = Math.max(1, Math.min(r.height * EDGE_FRACTION, EDGE_MAX_PX));
  const bandTop = Math.min(bandY, EDGE_TOP_MAX_PX);
  const left = (x - r.left) / bandX;
  const right = (r.right - x) / bandX;
  const top = (y - r.top) / bandTop;
  const bottom = (r.bottom - y) / bandY;
  const nearest = Math.min(left, right, top, bottom);
  if (nearest >= 1) return 'center';
  if (nearest === left) return 'left';
  if (nearest === right) return 'right';
  return nearest === top ? 'top' : 'bottom';
}

function groupEl(tabsId: string): HTMLElement | null {
  if (!rootEl) return null;
  for (const el of rootEl.querySelectorAll<HTMLElement>('[data-tabs-id]')) {
    if (el.dataset.tabsId === tabsId) return el;
  }
  return null;
}

/** `carriedId`: the group lifted out of its slot — its slot is what counts, not where the card is. */
function buildCache(carriedId: string | null): RectCache | null {
  if (!rootEl) return null;
  const rootRect = rootEl.getBoundingClientRect();
  const groups: CachedGroup[] = [];
  for (const el of rootEl.querySelectorAll<HTMLElement>('[data-tabs-id]')) {
    const tabsId = el.dataset.tabsId;
    if (!tabsId) continue;
    if (getComputedStyle(el).visibility === 'hidden') continue;
    const carried = tabsId === carriedId;
    const rect = (carried ? (el.parentElement ?? el) : el).getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) continue;
    const modelNode = findNode(doc.root, tabsId);
    const panelIds = modelNode?.kind === 'tabs' ? modelNode.panels : [];
    if (carried) {
      groups.push({ tabsId, panelIds, rect, stripRect: null, listRect: null, headRect: null, tabs: [] });
      continue;
    }
    const stripEl = el.querySelector<HTMLElement>(':scope > .tabstrip');
    const listEl = stripEl?.querySelector<HTMLElement>(':scope > .tablist') ?? null;
    const headEl = stripEl ? null : el.querySelector<HTMLElement>('.ph-row');
    const tabs: CachedTab[] = [];
    if (listEl) {
      for (const tabEl of listEl.querySelectorAll<HTMLElement>(':scope > .tab')) {
        const tr = tabEl.getBoundingClientRect();
        tabs.push({ left: tr.left, right: tr.right, width: tr.width });
      }
    }
    groups.push({
      tabsId,
      panelIds,
      rect,
      stripRect: stripEl ? stripEl.getBoundingClientRect() : null,
      listRect: listEl ? listEl.getBoundingClientRect() : null,
      headRect: headEl ? headEl.getBoundingClientRect() : null,
      tabs,
    });
  }
  return { rootRect, groups };
}

function hitTest(cache: RectCache, ctx: HitContext, x: number, y: number): DragTarget | null {
  const { rootRect, groups } = cache;
  for (let i = groups.length - 1; i >= 0; i -= 1) {
    const g = groups[i]!;
    if (!inside(g.rect, x, y)) continue;
    const own = g.tabsId === ctx.tabsId;
    // A group never swaps with, or docks beside, itself.
    if (ctx.unit === 'group' && own) return null;

    // A tab strip takes a tab: dropped between its tabs, or reordered within its own group.
    if (!ctx.swapOnly && g.stripRect && inside(g.stripRect, x, y)) {
      const listLeft = g.listRect ? g.listRect.left : g.stripRect.left;
      const listRight = g.listRect ? g.listRect.right : g.stripRect.right;
      const idx = g.tabs.findIndex((t) => x < t.left + t.width / 2);
      const at = idx === -1 ? g.tabs.length : idx;
      const selfIdx = g.panelIds.indexOf(ctx.panelId);
      if (selfIdx !== -1 && (at === selfIdx || at === selfIdx + 1)) return null;
      const rawEdge = idx === -1 ? (g.tabs.at(-1)?.right ?? listLeft) : g.tabs[idx]!.left;
      const clampedEdge = Math.max(listLeft, Math.min(listRight, rawEdge));
      const pad = 3;
      return {
        kind: 'slot',
        tabsId: g.tabsId,
        at,
        x: clampedEdge - rootRect.left - 1,
        y: g.stripRect.top - rootRect.top + pad,
        height: Math.max(0, g.stripRect.height - pad * 2),
      };
    }

    // The header of a lone panel takes a tab torn out of another group, and nothing else.
    if (ctx.unit === 'tab' && g.headRect && inside(g.headRect, x, y)) {
      if (g.panelIds.includes(ctx.panelId)) return null;
      return {
        kind: 'slot',
        tabsId: g.tabsId,
        at: 1,
        band: true,
        x: g.headRect.left - rootRect.left,
        y: g.headRect.top - rootRect.top,
        width: g.headRect.width,
        height: g.headRect.height,
      };
    }

    const zone: DropZone = ctx.swapOnly ? 'center' : zoneAtRect(x, y, g.rect);
    const gx = g.rect.left - rootRect.left;
    const gy = g.rect.top - rootRect.top;
    const gw = g.rect.width;
    const gh = g.rect.height;
    const base = { kind: 'zone' as const, tabsId: g.tabsId, zone, isSwap: false };
    switch (zone) {
      case 'center':
        // A tab over its own group's body has nowhere to go.
        if (own) return null;
        return { ...base, x: gx, y: gy, width: gw, height: gh, isSwap: true };
      case 'left':
        return { ...base, x: gx, y: gy, width: EDGE_LINE_PX, height: gh };
      case 'right':
        return { ...base, x: gx + gw - EDGE_LINE_PX, y: gy, width: EDGE_LINE_PX, height: gh };
      case 'top':
        return { ...base, x: gx, y: gy, width: gw, height: EDGE_LINE_PX };
      case 'bottom':
        return { ...base, x: gx, y: gy + gh - EDGE_LINE_PX, width: gw, height: EDGE_LINE_PX };
    }
  }
  return null;
}

/**
 * The click a drag leaves behind belongs to the element it ended on (the handle, or a common ancestor of it):
 * only that one is swallowed. It lapses at the next press or after a moment, so a later, unrelated
 * click is never lost.
 */
function suppressNextClick(handle: HTMLElement): void {
  let timer = 0;
  const lapse = () => {
    window.removeEventListener('click', swallow, true);
    window.removeEventListener('pointerdown', lapse, true);
    clearTimeout(timer);
  };
  const swallow = (ev: MouseEvent) => {
    const t = ev.target;
    if (!(t instanceof Node) || !(handle.contains(t) || t.contains(handle))) return;
    ev.preventDefault();
    ev.stopPropagation();
    lapse();
  };
  window.addEventListener('click', swallow, true);
  window.addEventListener('pointerdown', lapse, true);
  timer = window.setTimeout(lapse, 160);
}

// ------------------------------------------------------------------ gliding to the new slots

function reducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** Settle any glide still running, so a new move starts from where things really are. */
function settleFlips(): void {
  if (!rootEl) return;
  for (const el of rootEl.querySelectorAll<HTMLElement>('.flip-fly')) {
    for (const anim of el.getAnimations()) anim.cancel();
    el.classList.remove('flip-fly', 'lead');
  }
}

/**
 * FLIP: each element was at `before`; the layout has since changed. Measure where it is now, then play
 * it from the old rectangle to the new one — the real element, so a canvas is never re-created.
 */
function playFlip(before: Map<HTMLElement, DOMRect>, lead: HTMLElement | null): void {
  if (before.size === 0) return;
  if (reducedMotion()) return;
  requestAnimationFrame(() => {
    const plan: { el: HTMLElement; dx: number; dy: number; sx: number; sy: number }[] = [];
    for (const [el, from] of before) {
      if (!el.isConnected || typeof el.animate !== 'function') continue;
      const to = el.getBoundingClientRect();
      if (to.width <= 0 || to.height <= 0) continue;
      const dx = from.left - to.left;
      const dy = from.top - to.top;
      const sx = from.width / to.width;
      const sy = from.height / to.height;
      if (Math.abs(dx) <= 0.5 && Math.abs(dy) <= 0.5 && Math.abs(sx - 1) < 0.004 && Math.abs(sy - 1) < 0.004) continue;
      plan.push({ el, dx, dy, sx, sy });
    }
    for (const { el, dx, dy, sx, sy } of plan) {
      el.classList.add('flip-fly');
      if (el === lead) el.classList.add('lead');
      const anim = el.animate(
        [
          { transformOrigin: '0 0', transform: `translate3d(${dx}px, ${dy}px, 0) scale(${sx}, ${sy})` },
          { transformOrigin: '0 0', transform: 'translate3d(0px, 0px, 0) scale(1, 1)' },
        ],
        { duration: FLIP_MS, easing: FLIP_EASE },
      );
      const done = () => el.classList.remove('flip-fly', 'lead');
      anim.addEventListener('finish', done);
      anim.addEventListener('cancel', done);
    }
  });
}

// ------------------------------------------------------------------ the move itself

let activeSessionCleanup: (() => void) | null = null;

export function startPanelDrag(spec: PanelDragSpec): void {
  const { e, handle, unit, panelId, tabsId } = spec;
  const isTouch = e.pointerType === 'touch';
  if (!isTouch && e.button !== 0) return;
  if (!e.isPrimary) return;
  if (!isHandleTarget(e.target)) return;
  // A maximized panel fills the workspace: nothing to swap it with.
  if (maximized() !== null) return;
  if (activeSessionCleanup) activeSessionCleanup();

  const touchMode = spec.touch ?? 'hold';
  const pointerId = e.pointerId;
  const startX = e.clientX;
  const startY = e.clientY;
  const sessionRoot = rootEl;
  const sourceNode = findNode(doc.root, tabsId);
  const ctx: HitContext = {
    unit,
    panelId,
    tabsId,
    swapOnly: unit === 'group' && sourceNode?.kind === 'tabs' && sourceNode.panels.length > 1,
  };
  let lastX = startX;
  let lastY = startY;
  let armed = false;
  let finished = false;
  let holdTimer: number | undefined;
  let rafId = 0;
  let cache: RectCache | null = null;
  let cacheDirty = false;
  let currentTarget: DragTarget | null = null;
  // The lifted element and the slot it left.
  let card: HTMLElement | null = null;
  let slot: HTMLElement | null = null;
  let savedStyle: string | null = null;
  let grabX = 0;
  let grabY = 0;
  let originX = 0;
  let originY = 0;

  const moveCard = (x: number, y: number) => {
    if (!card) return;
    card.style.transform = `translate3d(${x - grabX - originX}px, ${y - grabY - originY}px, 0)`;
  };

  const applyTarget = (next: DragTarget | null) => {
    if (sameTarget(currentTarget, next)) return;
    currentTarget = next;
    setDragTarget(next);
  };

  const carried = () => (unit === 'group' ? tabsId : null);

  const updateFrame = () => {
    rafId = 0;
    if (!armed || finished) return;
    if (!card || !card.isConnected || stale()) {
      finish(null, false);
      return;
    }
    if (cacheDirty || !cache) {
      cache = buildCache(carried());
      cacheDirty = false;
    }
    moveCard(lastX, lastY);
    if (cache) applyTarget(hitTest(cache, ctx, lastX, lastY));
  };

  const scheduleFrame = () => {
    if (rafId !== 0) return;
    rafId = requestAnimationFrame(updateFrame);
  };

  const invalidateCache = () => {
    if (!armed) return;
    cacheDirty = true;
    scheduleFrame();
  };

  const onScroll = (ev: Event) => {
    const t = ev.target;
    // Only what moves a group or its tabs matters; a list scrolling inside a panel does not.
    if (t === document || (t instanceof Element && t.classList.contains('tablist'))) invalidateCache();
  };

  const onTouchMoveLock = (ev: TouchEvent) => {
    if (armed && ev.cancelable) ev.preventDefault();
  };

  const removeListeners = () => {
    window.removeEventListener('pointermove', onPointerMove);
    window.removeEventListener('pointerup', onPointerUp);
    window.removeEventListener('pointercancel', onPointerCancel);
    window.removeEventListener('touchmove', onTouchMoveLock);
    window.removeEventListener('keydown', onKeyDown, true);
    window.removeEventListener('contextmenu', onContextMenu, true);
    window.removeEventListener('blur', onBlur);
    window.removeEventListener('resize', invalidateCache);
    window.removeEventListener('scroll', onScroll, true);
  };

  /** Rectangles to glide from, for a drop on `target` (or back into the slot, for none). */
  const flipSources = (target: DragTarget | null, before: Map<HTMLElement, DOMRect>): HTMLElement | null => {
    if (!card) return null;
    if (!target) {
      before.set(card, card.getBoundingClientRect());
      return card;
    }
    const mine = unit === 'tab' ? card : (peekPanelNode(panelId) ?? null);
    if (mine) before.set(mine, mine.getBoundingClientRect());
    if (target.kind === 'zone' && target.isSwap) {
      const dest = findNode(doc.root, target.tabsId);
      const other = dest?.kind === 'tabs' ? peekPanelNode(dest.active) : undefined;
      if (other) before.set(other, other.getBoundingClientRect());
    }
    return mine;
  };

  const restoreCard = () => {
    if (card) {
      card.classList.remove('drag-card');
      if (savedStyle === null) card.removeAttribute('style');
      else card.setAttribute('style', savedStyle);
    }
    slot?.classList.remove('drag-slot');
    document.documentElement.classList.remove('panel-dragging');
  };

  /** End the press. Armed: put the card back, apply `target` if any, and glide everything into place. */
  function finish(target: DragTarget | null, animate: boolean): void {
    if (finished) return;
    finished = true;
    if (activeSessionCleanup === abort) activeSessionCleanup = null;
    if (holdTimer !== undefined) {
      clearTimeout(holdTimer);
      holdTimer = undefined;
    }
    if (rafId !== 0) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
    removeListeners();
    handle.classList.remove('drag-pressing');
    if (!armed) return;
    const before = new Map<HTMLElement, DOMRect>();
    const lead = animate ? flipSources(target, before) : null;
    try {
      if (handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
    } catch {
      // Pointer may already be released by the browser.
    }
    restoreCard();
    armed = false;
    currentTarget = null;
    setDragTarget(null);
    setDragging(null);
    if (target) spec.commit(target);
    if (animate) playFlip(before, lead);
  }

  const abort = () => finish(null, false);

  /** The layout this move began in is gone or was rebuilt: the root was replaced, or the panel left its group. */
  const stale = () => {
    if (rootEl !== sessionRoot || !sessionRoot?.isConnected) return true;
    const node = findNode(doc.root, tabsId);
    return node?.kind !== 'tabs' || !node.panels.includes(panelId);
  };

  const activateDrag = () => {
    if (armed || finished) return;
    if (holdTimer !== undefined) {
      clearTimeout(holdTimer);
      holdTimer = undefined;
    }
    spec.prepare?.();
    const group = groupEl(tabsId);
    if (!group) {
      finish(null, false);
      return;
    }
    if (unit === 'group') {
      card = group;
      // A lone group (the workspace's root) has no cell, and nothing to swap with.
      slot = group.parentElement?.classList.contains('cell') ? group.parentElement : null;
    } else {
      card = peekPanelNode(panelId) ?? null;
      slot = card?.parentElement ?? null;
    }
    if (!card || !slot || !card.isConnected) {
      finish(null, false);
      return;
    }
    settleFlips();
    // Rectangles of every group, taken before anything moves.
    cache = buildCache(carried());
    cacheDirty = false;
    armed = true;
    handle.classList.remove('drag-pressing');
    if (isTouch && typeof navigator !== 'undefined' && typeof navigator.vibrate === 'function') {
      try {
        navigator.vibrate(10);
      } catch {
        // Ignore blocked vibration.
      }
    }
    try {
      handle.setPointerCapture(pointerId);
    } catch {
      // Fall back to window listeners if capture is rejected.
    }
    try {
      window.getSelection()?.removeAllRanges();
    } catch {
      // Nothing selected.
    }

    // Lift: the same element, the same size, out of the flow and onto the pointer.
    const r = card.getBoundingClientRect();
    savedStyle = card.getAttribute('style');
    const s = card.style;
    s.position = 'fixed';
    s.left = '0px';
    s.top = '0px';
    s.right = 'auto';
    s.bottom = 'auto';
    s.margin = '0';
    s.width = `${r.width}px`;
    s.height = `${r.height}px`;
    s.transform = 'none';
    s.pointerEvents = 'none';
    s.willChange = 'transform';
    card.classList.add('drag-card');
    slot.classList.add('drag-slot');
    document.documentElement.classList.add('panel-dragging');
    // Where (0, 0) of a fixed box really is, in case an ancestor holds its own containing block.
    const o = card.getBoundingClientRect();
    originX = o.left;
    originY = o.top;
    grabX = startX - r.left;
    grabY = startY - r.top;
    setDragging(panelId);
    moveCard(lastX, lastY);
    scheduleFrame();
  };

  function onPointerMove(ev: PointerEvent): void {
    if (ev.pointerId !== pointerId) return;
    lastX = ev.clientX;
    lastY = ev.clientY;
    if (!armed) {
      const dx = lastX - startX;
      const dy = lastY - startY;
      const dist = Math.hypot(dx, dy);
      if (!isTouch) {
        if (dist > MOUSE_THRESHOLD_PX) {
          if (ev.cancelable) ev.preventDefault();
          activateDrag();
        }
        return;
      }
      if (touchMode === 'tab') {
        const listEl = handle.closest('.tablist') as HTMLElement | null;
        const canSwipe = Boolean(listEl && listEl.scrollWidth > listEl.clientWidth + 2);
        if (!canSwipe) {
          if (dist > TOUCH_PULL_PX) {
            if (ev.cancelable) ev.preventDefault();
            activateDrag();
          }
          return;
        }
        // A scrollable strip: pulling down tears the tab off; a sideways swipe is the strip's.
        if (Math.abs(dy) >= 12 && Math.abs(dy) >= Math.abs(dx) * 0.55) {
          if (ev.cancelable) ev.preventDefault();
          activateDrag();
          return;
        }
        if (Math.abs(dx) > TOUCH_CANCEL_PX) finish(null, false);
        return;
      }
      // A header: only a held press moves it. Moving before the hold is a swipe, left to the browser.
      if (dist > TOUCH_CANCEL_PX) finish(null, false);
      return;
    }
    if (ev.cancelable) ev.preventDefault();
    scheduleFrame();
  }

  function onPointerUp(ev: PointerEvent): void {
    if (ev.pointerId !== pointerId) return;
    lastX = ev.clientX;
    lastY = ev.clientY;
    if (!armed) {
      finish(null, false);
      return;
    }
    // A held press that never moved is a tap, not a drag: let its click through.
    if (Math.hypot(lastX - startX, lastY - startY) <= TAP_SLOP_PX) {
      finish(null, false);
      return;
    }
    // A layout rebuilt under the pointer: nothing to drop on.
    if (stale()) {
      finish(null, false);
      return;
    }
    // Swallow the click that follows a drag on this handle, even one dropped on nothing.
    suppressNextClick(handle);
    if (cacheDirty || !cache) cache = buildCache(carried());
    const hit = cache ? hitTest(cache, ctx, lastX, lastY) : currentTarget;
    // A target the layout no longer has is no target.
    const live = hit && findNode(doc.root, hit.tabsId)?.kind === 'tabs' ? hit : null;
    finish(live, true);
  }

  function onPointerCancel(ev: PointerEvent): void {
    if (ev.pointerId !== pointerId) return;
    finish(null, false);
  }

  function onKeyDown(ev: KeyboardEvent): void {
    if (ev.key !== 'Escape') return;
    // Before the card is lifted there is nothing to put back: end the press and leave Escape to whoever else wants it.
    if (!armed) {
      finish(null, false);
      return;
    }
    ev.preventDefault();
    ev.stopPropagation();
    finish(null, true);
  }

  function onBlur(): void {
    finish(null, false);
  }

  function onContextMenu(ev: MouseEvent): void {
    if (isTouch || armed) ev.preventDefault();
  }

  activeSessionCleanup = abort;
  if (isTouch) handle.classList.add('drag-pressing');
  window.addEventListener('pointermove', onPointerMove, { passive: false });
  window.addEventListener('pointerup', onPointerUp);
  window.addEventListener('pointercancel', onPointerCancel);
  if (isTouch) window.addEventListener('touchmove', onTouchMoveLock, { passive: false });
  window.addEventListener('keydown', onKeyDown, true);
  window.addEventListener('contextmenu', onContextMenu, true);
  window.addEventListener('blur', onBlur);
  window.addEventListener('resize', invalidateCache);
  window.addEventListener('scroll', onScroll, true);

  if (isTouch) holdTimer = window.setTimeout(activateDrag, TOUCH_HOLD_MS);
}
