/**
 * Quick settings for the first Liquidity Heatmap from the chart panel toolbar:
 * an ON/OFF pill plus the compact form of the full heatmap settings.
 * It reads the chart's engine slot (as the settings dialog does), so figures match the dialog.
 * Only that one study is controlled here; extra heatmaps are added and set
 * from the Indicators menu and do not follow this panel.
 * Renders its popover into document.body via Portal so the horizontally
 * scrollable toolbar never clips it.
 */
import { createEffect, createResource, createSignal, onCleanup, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { chartSlot, studyCatalog } from '../engine/client';
import { useDismiss } from '../lib/dismiss';
import { tl, tlf } from '../lib/i18n';
import { IconTile } from '../lib/icons';
import { BOOK_HEAT_FIRST } from '../lib/legacy-ids';
import { defaultId, studyId } from '../lib/study-schema';
import { replaceStudy, splitList } from '../lib/study-style';
import { toast } from '../lib/toasts';
import type { ChartPanelState } from '../workspace/model';
import { patchPanel } from '../workspace/store';
import { HeatmapSettings } from './HeatmapSettings';

/** Matches IndicatorPicker's chart study limit (`parse_studies`). */
const MOST_STUDIES = 12;
const POPOVER_GAP = 4;
const POPOVER_WIDTH = 340;
const POPOVER_EST_HEIGHT = 480;
const POPOVER_EDGE = 8;
/** Below this much room under the button, the popover opens upward when that has more. */
const POPOVER_MIN_ROOM = 240;

const isBookheat = (id: string): boolean => id === 'bookheat' || id.startsWith('bookheat:');

const warnMostStudies = () => {
  toast({
    tone: 'warn',
    title: tlf('A chart holds {0} indicators', MOST_STUDIES),
    body: tl('Remove one from the chart’s legend first.'),
  });
};

/** An ON/OFF pill: the word sits in the track beside the round knob. */
function QuickSwitch(props: { on: boolean; label: string; onChange(): void }) {
  return (
    <button
      type="button"
      class="hmq-switch"
      classList={{ on: props.on }}
      role="switch"
      aria-checked={props.on}
      aria-label={props.label}
      onClick={(e) => {
        e.preventDefault();
        props.onChange();
      }}
    >
      <b>{props.on ? tl('ON') : tl('OFF')}</b>
      <span />
    </button>
  );
}

export function HeatmapQuick(props: {
  panel: ChartPanelState;
  legendIds: () => string[];
  onToggleLayer(id: string): void;
}) {
  const popoverId = Symbol('HeatmapQuick');
  let triggerEl!: HTMLButtonElement;
  let popEl: HTMLDivElement | undefined;

  const [open, setOpen] = createSignal(false);
  const [pos, setPos] = createSignal<{ left: number; top: number; maxH: number }>({ left: 0, top: 0, maxH: 0 });
  const [defs] = createResource(() => studyCatalog());
  const def = () => defs()?.find((d) => d.kind === 'bookheat');

  const allStudies = () => splitList(props.panel.studies);
  const hiddenSet = () => new Set(splitList(props.panel.hidden));

  /**
   * The first Liquidity Heatmap, by its full legend id (the engine hides by exact id).
   * While a drag is still moving the panel's own list ahead of the legend, the stored id wins.
   */
  const firstBook = (): string | null => {
    const stored = allStudies().filter(isBookheat);
    const legend = props.legendIds().find(isBookheat);
    if (legend && stored.some((s) => s === legend || legend.startsWith(`${s}:`))) return legend;
    return stored[0] ?? legend ?? null;
  };

  const heatmapOn = () => {
    const id = firstBook();
    return id !== null && !hiddenSet().has(id);
  };

  const valuesOf = (id: string | null): number[] => {
    const d = def();
    if (!d) return [];
    const given = (id ?? '').split(':').slice(1).map(Number);
    return d.params.map((p, i) => (Number.isFinite(given[i]) ? given[i]! : p.default));
  };

  const close = (restoreFocus = false) => {
    if (!open()) return;
    setOpen(false);
    if (restoreFocus) triggerEl?.focus();
  };

  const place = () => {
    if (!triggerEl) return;
    const r = triggerEl.getBoundingClientRect();
    const w = popEl?.offsetWidth || Math.min(POPOVER_WIDTH, window.innerWidth - 2 * POPOVER_EDGE);
    const natural = (popEl?.scrollHeight ?? POPOVER_EST_HEIGHT) + 2;
    const left = Math.max(POPOVER_EDGE, Math.min(r.left, window.innerWidth - w - POPOVER_EDGE));
    const below = window.innerHeight - (r.bottom + POPOVER_GAP) - POPOVER_EDGE;
    const above = r.top - POPOVER_GAP - POPOVER_EDGE;
    if (below >= Math.min(natural, POPOVER_MIN_ROOM) || below >= above) {
      setPos({ left, top: r.bottom + POPOVER_GAP, maxH: Math.max(120, below) });
    } else {
      const maxH = Math.max(120, above);
      setPos({ left, top: r.top - POPOVER_GAP - Math.min(natural, maxH), maxH });
    }
  };

  useDismiss(open, () => close(popEl?.contains(document.activeElement) ?? false));

  createEffect(() => {
    if (!open()) return;
    const onOther = (ev: Event) => {
      if ((ev as CustomEvent).detail !== popoverId) close(false);
    };
    const onResize = () => place();
    window.addEventListener('muara:popover-open', onOther);
    window.addEventListener('resize', onResize);
    onCleanup(() => {
      window.removeEventListener('muara:popover-open', onOther);
      window.removeEventListener('resize', onResize);
    });
  });

  const toggleOpen = (e: MouseEvent) => {
    e.stopPropagation();
    if (open()) {
      close(false);
      return;
    }
    window.dispatchEvent(new CustomEvent('muara:popover-open', { detail: popoverId }));
    place();
    setOpen(true);
    requestAnimationFrame(() => place());
  };

  const addShortBookheat = (): boolean => {
    const active = allStudies();
    if (active.length >= MOST_STUDIES) {
      warnMostStudies();
      return false;
    }
    // The id as a new heatmap starts, as the engine names it.
    const d = def();
    patchPanel(props.panel.id, { studies: [...active, d ? defaultId(d) : BOOK_HEAT_FIRST].join(',') });
    return true;
  };

  /** ON adds the first heatmap if none exists; otherwise shows/hides only that one id. */
  const toggleHeatmap = () => {
    const id = firstBook();
    if (!id) {
      addShortBookheat();
      return;
    }
    props.onToggleLayer(id);
  };

  let lastWarn = 0;
  /**
   * Writes settings into the first heatmap's id, as the full settings dialog does:
   * out-of-range values are dropped, the rest rounded to the parameter's step.
   * Another heatmap already on the chart with that id is never overwritten.
   */
  const applyPairs = (pairs: readonly [number, number][]) => {
    const d = def();
    const target = firstBook();
    if (!d || !target) return;
    const next = valuesOf(target);
    for (const [i, value] of pairs) {
      const param = d.params[i];
      if (!param) continue;
      if (!(value >= param.min && value <= param.max)) return;
      next[i] = param.step >= 1 ? Math.round(value) : Math.round(value * 100) / 100;
    }
    const nextId = studyId(d, next);
    if (nextId === target) return;
    if (allStudies().includes(nextId)) {
      const now = Date.now();
      if (now - lastWarn > 2000) {
        lastWarn = now;
        toast({ tone: 'warn', title: tl('That heatmap setup is already on this chart') });
      }
      return;
    }
    const swapped = replaceStudy(props.panel, target, nextId);
    if (swapped.studies !== props.panel.studies || swapped.hidden !== props.panel.hidden) patchPanel(props.panel.id, swapped);
  };

  return (
    <>
      <button
        ref={triggerEl}
        type="button"
        class="tb"
        classList={{ on: heatmapOn() }}
        aria-label={tl('Heatmap')}
        aria-haspopup="menu"
        aria-expanded={open()}
        data-tip={tl('Heatmap')}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={toggleOpen}
      >
        <IconTile name="flame" size={12} compact />
      </button>
      <Show when={open()}>
        <Portal>
          <div
            ref={popEl}
            class="hmq-pop"
            role="dialog"
            aria-label={tl('Heatmap')}
            style={{ left: `${pos().left}px`, top: `${pos().top}px`, 'max-height': `${pos().maxH}px` }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div class="hmq-head">
              <span class="hmq-title">
                <IconTile name="flame" size={12} compact />
                {tl('Heatmap')}
              </span>
              <QuickSwitch on={heatmapOn()} label={tl('Heatmap')} onChange={toggleHeatmap} />
            </div>
            <Show when={firstBook() !== null && def()}>
              {(d) => (
                <div class="hmq-body" classList={{ off: !heatmapOn() }} inert={!heatmapOn()}>
                  <HeatmapSettings
                    compact
                    kind="bookheat"
                    panelId={chartSlot(props.panel.id) ?? props.panel.id}
                    params={d().params}
                    values={valuesOf(firstBook())}
                    onSet={(i, v) => applyPairs([[i, v]])}
                    onSetMany={applyPairs}
                  />
                </div>
              )}
            </Show>
          </div>
        </Portal>
      </Show>
    </>
  );
}
