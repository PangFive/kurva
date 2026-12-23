/**
 * Keep-alive cache of rendered panel DOM nodes.
 * Moving or swapping an active panel between tab groups reparents the exact
 * same `.panelhost` node without disposing its Solid root, so charts keep
 * their OffscreenCanvas worker and data without flashing or refetching.
 *
 * Panels that are no longer active in any tab group (or no longer in
 * `doc.panels`) are disposed on the next microtask after layout updates settle.
 */
import { createComponent, createRoot, Show, untrack, type Accessor, type Component, type JSX } from 'solid-js';
import { insert } from 'solid-js/web';
import type { LayoutNode, Panel } from './model';
import { doc } from './store';

interface CachedPanel {
  node: HTMLDivElement;
  dispose: () => void;
}

const cache = new Map<string, CachedPanel>();
let pruneQueued = false;

const ShowPanel = Show as unknown as Component<{
  when: Panel | undefined;
  children: (item: Accessor<Panel>) => JSX.Element;
}>;

/** Collect the active panel id of every tabs group in the layout tree. */
export function activePanelIds(node: LayoutNode, out = new Set<string>()): Set<string> {
  if (node.kind === 'tabs') {
    if (node.active) out.add(node.active);
    return out;
  }
  for (const child of node.children) activePanelIds(child, out);
  return out;
}

/** Return the existing `.panelhost` for `id`, or create it inside a detached Solid root.
 *  When `host` is supplied, the wrapper node is attached before the root runs so
 *  initial `onMount` hooks measure real layout bounds instead of 0×0. */
export function panelNode(id: string, PanelComp: Component<{ panel: Panel }>, host?: HTMLElement): HTMLDivElement {
  const existing = cache.get(id);
  if (existing) {
    if (host && (host.firstChild !== existing.node || host.childNodes.length !== 1)) {
      host.replaceChildren(existing.node);
    }
    return existing.node;
  }

  const node = document.createElement('div');
  node.className = 'panelhost';
  node.dataset.panelId = id;
  if (host) host.replaceChildren(node);

  const dispose = createRoot((d) => {
    insert(
      node,
      createComponent(ShowPanel, {
        get when() {
          return doc.panels[id];
        },
        children: (p) =>
          createComponent(PanelComp, {
            get panel() {
              return p();
            },
          }),
      }),
    );
    return d;
  }, null);

  cache.set(id, { node, dispose });
  return node;
}

/** Read a cached panel host node without creating one (used for FLIP measurements). */
export function peekPanelNode(id: string): HTMLDivElement | undefined {
  return cache.get(id)?.node;
}

/** Dispose a single cached panel root and drop it from the cache. */
export function disposePanelNode(id: string): void {
  const entry = cache.get(id);
  if (!entry) return;
  cache.delete(id);
  entry.dispose();
  entry.node.remove();
}

/** Dispose cached panels that are no longer in `doc.panels` or not active in any tab group. */
export function prunePanelCache(): void {
  const active = activePanelIds(doc.root);
  for (const id of [...cache.keys()]) {
    if (!(id in doc.panels) || !active.has(id)) {
      disposePanelNode(id);
    }
  }
}

/** Schedule pruning after synchronous layout effects have finished reparenting hosts. */
export function schedulePrunePanelCache(): void {
  if (pruneQueued) return;
  pruneQueued = true;
  queueMicrotask(() => {
    pruneQueued = false;
    untrack(prunePanelCache);
  });
}

/** Dispose every cached panel root (e.g. when leaving the split layout). */
export function clearPanelCache(): void {
  for (const entry of cache.values()) {
    entry.dispose();
    entry.node.remove();
  }
  cache.clear();
}
