/**
 * Portaled, viewport-clamped panel action menus shared by the tab strip of a
 * multi-tab group and the chrome a single-tab panel carries in its own row
 * (panel-chrome.tsx).
 */
import { createEffect, createSignal, For, onCleanup, Show, type JSX } from 'solid-js';
import { Portal } from 'solid-js/web';
import { useDismiss } from '../lib/dismiss';
import { tl } from '../lib/i18n';
import { IconTile, type IconName } from '../lib/icons';
import { PANEL_TITLE, PANEL_TYPES, type PanelType } from './model';

const POPOVER_GAP = 4;
const MENU_EST_WIDTH = 196;
const MENU_EST_HEIGHT = 220;

/** Only one group popover menu may be open across the workspace at a time. */
const [openMenuId, setOpenMenuId] = createSignal<symbol | null>(null);

function computeMenuPos(anchor: HTMLElement, pop: HTMLElement | undefined): { left: number; top: number; maxHeight: number } {
  const r = anchor.getBoundingClientRect();
  const w = pop?.offsetWidth || MENU_EST_WIDTH;
  const h = pop?.offsetHeight || MENU_EST_HEIGHT;
  const pad = 6;
  const left = Math.max(pad, Math.min(r.right - w, window.innerWidth - w - pad));
  const spaceBelow = window.innerHeight - r.bottom - POPOVER_GAP - pad;
  const spaceAbove = r.top - POPOVER_GAP - pad;
  if (h <= spaceBelow || spaceBelow >= spaceAbove) {
    return {
      left,
      top: r.bottom + POPOVER_GAP,
      maxHeight: Math.max(120, spaceBelow),
    };
  }
  const actualH = Math.min(h, Math.max(120, spaceAbove));
  return {
    left,
    top: Math.max(pad, r.top - POPOVER_GAP - actualH),
    maxHeight: Math.max(120, spaceAbove),
  };
}

/** Shared list of panel types for the "Add a panel" menu. */
export function PanelTypeItems(props: {
  icons: Record<PanelType, IconName>;
  onPick: (type: PanelType) => void;
}) {
  return (
    <For each={PANEL_TYPES}>
      {(type) => (
        <button type="button" class="panel-pick" onClick={() => props.onPick(type)}>
          <IconTile name={props.icons[type]} size={13} />
          <span class="grow">{tl(PANEL_TITLE[type])}</span>
          <span class="dim">{tl('new tab')}</span>
        </button>
      )}
    </For>
  );
}

/** Portaled, viewport-clamped dropdown menu anchored to a trigger button. */
export function AnchoredMenu(props: {
  open: boolean;
  anchor: () => HTMLElement | undefined;
  onClose: () => void;
  class?: string;
  children: JSX.Element;
}) {
  const menuId = Symbol('AnchoredMenu');
  let popEl: HTMLDivElement | undefined;
  const [pos, setPos] = createSignal({ left: 0, top: 0, maxHeight: 360 });

  const place = () => {
    const a = props.anchor();
    if (!a) return;
    setPos(computeMenuPos(a, popEl));
  };

  createEffect(() => {
    if (props.open) {
      setOpenMenuId(menuId);
      window.dispatchEvent(new CustomEvent('muara:popover-open', { detail: menuId }));
      place();
      requestAnimationFrame(place);
      const onWin = () => place();
      const onOther = (ev: Event) => {
        if ((ev as CustomEvent).detail !== menuId) props.onClose();
      };
      window.addEventListener('resize', onWin);
      window.addEventListener('scroll', onWin, true);
      window.addEventListener('muara:popover-open', onOther);
      onCleanup(() => {
        window.removeEventListener('resize', onWin);
        window.removeEventListener('scroll', onWin, true);
        window.removeEventListener('muara:popover-open', onOther);
      });
    } else if (openMenuId() === menuId) {
      setOpenMenuId(null);
    }
  });

  createEffect(() => {
    if (props.open && openMenuId() !== menuId) {
      props.onClose();
    }
  });

  onCleanup(() => {
    if (openMenuId() === menuId) setOpenMenuId(null);
  });

  useDismiss(() => props.open, props.onClose);

  return (
    <Show when={props.open}>
      <Portal>
        <div
          ref={(el) => { popEl = el; }}
          class={`menu gt-menu ${props.class ?? ''}`}
          style={{
            position: 'fixed',
            left: `${pos().left}px`,
            top: `${pos().top}px`,
            'max-height': `${pos().maxHeight}px`,
            'overflow-y': 'auto',
          }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          {props.children}
        </div>
      </Portal>
    </Show>
  );
}
