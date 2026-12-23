/**
 * Chrome of a single-tab panel group, folded into the panel's own first row.
 *
 * A group with one panel has no tab strip, so its link chip and panel actions
 * (maximize, pop out, ⋯ menu) live in the panel's first toolbar row instead of
 * a row of their own: the link chip at the start, the actions at the end. Each
 * panel places `<PanelHeadStart/>` and `<PanelHeadEnd/>` in that row.
 *
 * That row is also the handle for moving the panel: `<PanelHeadStart/>` marks
 * its parent row `ph-row`, and a press on any part of it that is not a control
 * starts a drag (Layout.tsx, drag.ts). There is no grip button.
 *
 * Panels render in detached Solid roots (panel-cache.ts), so no context
 * reaches them from the group. The group registers its controls here by
 * panel id instead, and the slots read them. While the group has more than
 * one tab it registers nothing, so the slots are empty and the tab strip
 * carries the same controls.
 */
import { createSignal, onCleanup, onMount, Show, type Accessor, type JSX, type Setter } from 'solid-js';
import { mobile } from '../app/ui';
import { tl } from '../lib/i18n';
import { Icon, type IconName } from '../lib/icons';
import { AnchoredMenu, PanelTypeItems } from './GroupTools';
import { LinkPicker } from './LinkPicker';
import type { DropZone, Panel, PanelType } from './model';

export interface PanelChromeControls {
  readonly panel: Panel;
  readonly icons: Record<PanelType, IconName>;
  readonly isMax: boolean;
  onAdd(type: PanelType, where: DropZone): void;
  onToggleMax(): void;
  onPopOut(): void;
  onClose(): void;
}

type Slot = [Accessor<PanelChromeControls | undefined>, Setter<PanelChromeControls | undefined>];
const slots = new Map<string, Slot>();

function slotOf(panelId: string): Slot {
  let s = slots.get(panelId);
  if (!s) {
    s = createSignal<PanelChromeControls | undefined>(undefined);
    slots.set(panelId, s);
  }
  return s;
}

/** A single-tab group hands its controls to the panel it holds. Returns the undo. */
export function registerPanelChrome(panelId: string, controls: PanelChromeControls): () => void {
  const [, set] = slotOf(panelId);
  set(() => controls);
  return () => {
    const [get, setSlot] = slotOf(panelId);
    // A panel moved to another group may already be registered there.
    if (get() === controls) setSlot(undefined);
  };
}

/** The panel's first row — the one holding `<PanelHeadStart/>` — if `target` is inside it. */
export function panelHeadRow(target: Element): HTMLElement | null {
  return target.closest<HTMLElement>('.ph-row');
}

/** The link chip, for the start of a panel's first row; it also makes that row the move handle. */
export function PanelHeadStart(props: { panelId: string }): JSX.Element {
  const controls = () => slotOf(props.panelId)[0]();
  return <Show when={controls()}>{(c) => <HeadStart panel={c().panel} />}</Show>;
}

function HeadStart(props: { panel: Panel }) {
  let root!: HTMLSpanElement;
  onMount(() => {
    const row = root.parentElement;
    if (!row) return;
    row.classList.add('ph-row');
    // The row's own gap comes on top of the chip's margin: the chip's margin makes up the difference.
    const gap = Number.parseFloat(getComputedStyle(row).columnGap);
    root.style.setProperty('--ph-gap', `${Number.isFinite(gap) ? gap : 0}px`);
    onCleanup(() => row.classList.remove('ph-row'));
  });
  return (
    <span class="ph-start" ref={root}>
      <span class="ph-link">
        <LinkPicker panel={props.panel} />
      </span>
    </span>
  );
}

/** Maximize, pop out and the ⋯ menu, for the end of a panel's first row. */
export function PanelHeadEnd(props: { panelId: string }): JSX.Element {
  const controls = () => slotOf(props.panelId)[0]();
  return <Show when={controls()}>{(c) => <HeadEnd controls={c()} />}</Show>;
}

/** Below this row width, maximize and pop out leave the row and stay in the ⋯ menu. */
const NARROW_ROW_PX = 360;

function HeadEnd(props: { controls: PanelChromeControls }) {
  let root!: HTMLSpanElement;
  let moreBtn: HTMLButtonElement | undefined;
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [addOpen, setAddOpen] = createSignal(false);
  const [narrow, setNarrow] = createSignal(false);

  onMount(() => {
    const row = root.parentElement;
    if (!row || typeof ResizeObserver === 'undefined') return;
    // The row scrolls sideways under this sticky end slot, so the slot must paint over what slides
    // beneath it: a row with no background of its own gets the panel's (`data-ph-bare`), and a row
    // whose content is wider than it is fades that content out before the ⋯ (`data-ph-over`).
    //
    // Measuring happens once per frame and writes only what changed. The observer also watches the row's
    // children, this slot among them, and a write that moves one of them from inside the observer's own
    // callback is what makes the browser report "ResizeObserver loop completed with undelivered notifications".
    let frame = 0;
    let lastPt = '';
    let lastPb = '';
    let lastBg = '';
    let lastBare: boolean | undefined;
    let lastOver: boolean | undefined;
    const apply = () => {
      frame = 0;
      const narrowNow = row.clientWidth < NARROW_ROW_PX;
      if (narrowNow !== narrow()) setNarrow(narrowNow);
      const cs = getComputedStyle(row);
      if (cs.paddingTop !== lastPt) {
        lastPt = cs.paddingTop;
        root.style.setProperty('--ph-pt', lastPt);
      }
      if (cs.paddingBottom !== lastPb) {
        lastPb = cs.paddingBottom;
        root.style.setProperty('--ph-pb', lastPb);
      }
      const bare = /[,/]\s*0\)$|^transparent$/.test(cs.backgroundColor);
      if (bare !== lastBare) {
        lastBare = bare;
        row.toggleAttribute('data-ph-bare', bare);
      }
      const bg = bare ? 'var(--bg)' : cs.backgroundColor;
      if (bg !== lastBg) {
        lastBg = bg;
        row.style.setProperty('--ph-bg', bg);
      }
      const over = row.scrollWidth > row.clientWidth + 1;
      if (over !== lastOver) {
        lastOver = over;
        row.toggleAttribute('data-ph-over', over);
      }
    };
    const measure = () => {
      if (frame === 0) frame = requestAnimationFrame(apply);
    };
    const ro = new ResizeObserver(measure);
    const watch = () => {
      ro.disconnect();
      ro.observe(row);
      for (const child of Array.from(row.children)) ro.observe(child);
    };
    watch();
    measure();
    const mo = typeof MutationObserver === 'undefined' ? undefined : new MutationObserver(watch);
    mo?.observe(row, { childList: true });
    onCleanup(() => {
      if (frame !== 0) cancelAnimationFrame(frame);
      frame = 0;
      ro.disconnect();
      mo?.disconnect();
      row.removeAttribute('data-ph-bare');
      row.removeAttribute('data-ph-over');
      row.style.removeProperty('--ph-bg');
    });
  });

  const closeMenu = () => {
    setMenuOpen(false);
    setAddOpen(false);
  };
  const pick = (type: PanelType) => {
    closeMenu();
    props.controls.onAdd(type, 'center');
  };
  const split = (where: DropZone) => {
    closeMenu();
    props.controls.onAdd(props.controls.panel.type, where);
  };

  const showWide = () => !narrow() && !mobile();

  return (
    <span class="ph-end" ref={root}>
      <Show when={showWide()}>
        <button
          type="button"
          class="iconbtn"
          classList={{ on: props.controls.isMax }}
          data-tip={props.controls.isMax ? 'Restore' : 'Maximize'}
          aria-label={tl(props.controls.isMax ? 'Restore' : 'Maximize')}
          onClick={() => props.controls.onToggleMax()}
        >
          <Icon name={props.controls.isMax ? 'collapse' : 'expand'} size={12} />
        </button>
        <button
          type="button"
          class="iconbtn"
          data-tip="Pop out widget"
          aria-label={tl('Pop out widget')}
          onClick={() => props.controls.onPopOut()}
        >
          <Icon name="external" size={12} />
        </button>
      </Show>
      <button
        ref={moreBtn}
        type="button"
        class="iconbtn"
        classList={{ on: menuOpen() }}
        data-tip={tl('More actions')}
        aria-label={tl('More actions')}
        aria-expanded={menuOpen()}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={() => {
          setMenuOpen((v) => {
            if (v) setAddOpen(false);
            return !v;
          });
        }}
      >
        <Icon name="more" size={12} />
      </button>
      <AnchoredMenu open={menuOpen()} anchor={() => moreBtn} onClose={closeMenu}>
        <button
          type="button"
          class="gt-add-toggle"
          classList={{ cur: addOpen() }}
          aria-expanded={addOpen()}
          onClick={() => setAddOpen((v) => !v)}
        >
          <span class="grow">{tl('Add a panel')}</span>
          <span class="gt-chev" classList={{ open: addOpen() }}>
            <Icon name="chevron" size={11} />
          </span>
        </button>
        <Show when={addOpen()}>
          <div class="gt-add-list">
            <PanelTypeItems icons={props.controls.icons} onPick={pick} />
          </div>
        </Show>
        <hr />
        <button
          type="button"
          onClick={() => {
            closeMenu();
            props.controls.onToggleMax();
          }}
        >
          <span class="grow">{tl(props.controls.isMax ? 'Restore' : 'Maximize')}</span>
          <Icon name={props.controls.isMax ? 'collapse' : 'expand'} size={12} />
        </button>
        <Show when={!mobile()}>
          <button
            type="button"
            onClick={() => {
              closeMenu();
              props.controls.onPopOut();
            }}
          >
            <span class="grow">{tl('Pop out widget')}</span>
            <Icon name="external" size={12} />
          </button>
        </Show>
        <hr />
        <button type="button" onClick={() => split('right')}>
          <span class="grow">{tl('Split right')}</span>
          <Icon name="splitRight" size={12} />
        </button>
        <button type="button" onClick={() => split('bottom')}>
          <span class="grow">{tl('Split down')}</span>
          <Icon name="splitDown" size={12} />
        </button>
        <hr />
        <button
          type="button"
          onClick={() => {
            closeMenu();
            props.controls.onClose();
          }}
        >
          <span class="grow">{tl('Close panel')}</span>
          <Icon name="close" size={11} />
        </button>
      </AnchoredMenu>
    </span>
  );
}
