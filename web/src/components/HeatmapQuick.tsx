/**
 * Quick settings for Heatmaps from the chart panel toolbar:
 * a single tabbed popover (`Order Book` | `Options`) with an independent ON/OFF
 * switch for the active tab, plus the compact form of each heatmap's controls.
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
import { OptionsHeatmapSettings } from './OptionsHeatmapSettings';

/** Matches IndicatorPicker's chart study limit (`parse_studies`). */
const MOST_STUDIES = 12;
const POPOVER_GAP = 4;
const POPOVER_WIDTH = 340;
const POPOVER_EST_HEIGHT = 520;
const POPOVER_EDGE = 8;
/** Below this much room under the button, the popover opens upward when that has more. */
const POPOVER_MIN_ROOM = 240;

const OPT_HEAT_DEFAULT = 'optheat:0:0:0:10:16:85:0:0:1:0:7:1:0';

type HeatTab = 'book' | 'options';

const isBookheat = (id: string): boolean => id === 'bookheat' || id.startsWith('bookheat:');
const isOptheat = (id: string): boolean => id === 'optheat' || id.startsWith('optheat:');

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
  const [tab, setTab] = createSignal<HeatTab>('book');
  const [pos, setPos] = createSignal<{ left: number; top: number; maxH: number }>({ left: 0, top: 0, maxH: 0 });
  const [defs] = createResource(() => studyCatalog());
  const bookDef = () => defs()?.find((d) => d.kind === 'bookheat');
  const optDef = () => defs()?.find((d) => d.kind === 'optheat');

  const allStudies = () => splitList(props.panel.studies);
  const hiddenSet = () => new Set(splitList(props.panel.hidden));

  const firstOf = (pred: (id: string) => boolean): string | null => {
    const stored = allStudies().filter(pred);
    const legend = props.legendIds().find(pred);
    if (legend && stored.some((s) => s === legend || legend.startsWith(`${s}:`))) return legend;
    return stored[0] ?? legend ?? null;
  };

  const firstBook = () => firstOf(isBookheat);
  const firstOpt = () => firstOf(isOptheat);

  const bookOn = () => {
    const id = firstBook();
    return id !== null && !hiddenSet().has(id);
  };
  const optOn = () => {
    const id = firstOpt();
    return id !== null && !hiddenSet().has(id);
  };
  const anyOn = () => bookOn() || optOn();
  const activeOn = () => (tab() === 'book' ? bookOn() : optOn());

  const valuesOf = (kind: 'bookheat' | 'optheat', id: string | null): number[] => {
    const d = kind === 'bookheat' ? bookDef() : optDef();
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
    if (optOn() && !bookOn()) setTab('options');
    else if (bookOn() && !optOn()) setTab('book');
    window.dispatchEvent(new CustomEvent('muara:popover-open', { detail: popoverId }));
    place();
    setOpen(true);
    requestAnimationFrame(() => place());
  };

  const addStudy = (kind: 'bookheat' | 'optheat'): boolean => {
    const active = allStudies();
    if (active.length >= MOST_STUDIES) {
      warnMostStudies();
      return false;
    }
    const d = kind === 'bookheat' ? bookDef() : optDef();
    const fallback = kind === 'bookheat' ? BOOK_HEAT_FIRST : OPT_HEAT_DEFAULT;
    patchPanel(props.panel.id, { studies: [...active, d ? defaultId(d) : fallback].join(',') });
    return true;
  };

  /** ON adds the study for the active tab if absent; otherwise shows/hides only that one id. */
  const toggleActive = () => {
    if (tab() === 'book') {
      const id = firstBook();
      if (!id) {
        addStudy('bookheat');
        return;
      }
      props.onToggleLayer(id);
    } else {
      const id = firstOpt();
      if (!id) {
        addStudy('optheat');
        return;
      }
      props.onToggleLayer(id);
    }
  };

  let lastWarn = 0;
  const applyPairs = (kind: 'bookheat' | 'optheat', pairs: readonly [number, number][]) => {
    const d = kind === 'bookheat' ? bookDef() : optDef();
    const target = kind === 'bookheat' ? firstBook() : firstOpt();
    if (!d || !target) return;
    const next = valuesOf(kind, target);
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

  const selectTab = (next: HeatTab) => {
    setTab(next);
    requestAnimationFrame(() => place());
  };

  return (
    <>
      <button
        ref={triggerEl}
        type="button"
        class="tb hmq-btn"
        classList={{ active: anyOn(), on: open() }}
        aria-label={tl('Heatmap')}
        aria-haspopup="menu"
        aria-expanded={open()}
        data-tip={tl('Heatmap')}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={toggleOpen}
      >
        <IconTile name="flame" size={12} compact />
        <span class="tb-word">{tl('Heatmap')}</span>
        <Show when={anyOn()}>
          <i class="hmq-dot" />
        </Show>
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
              <QuickSwitch
                on={activeOn()}
                label={tab() === 'book' ? tl('Order Book Heatmap') : tl('Options Heatmap')}
                onChange={toggleActive}
              />
            </div>

            <div class="hmq-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={tab() === 'book'}
                class="hmq-tab"
                classList={{ on: tab() === 'book' }}
                onClick={() => selectTab('book')}
              >
                {tl('Order Book')}
                <Show when={bookOn()}>
                  <i class="hmq-dot" />
                </Show>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab() === 'options'}
                class="hmq-tab"
                classList={{ on: tab() === 'options' }}
                onClick={() => selectTab('options')}
              >
                {tl('Options')}
                <Show when={optOn()}>
                  <i class="hmq-dot" />
                </Show>
              </button>
            </div>

            <Show when={tab() === 'book'}>
              <Show
                when={firstBook() !== null && bookDef()}
                fallback={
                  <div class="hmq-empty">
                    <p>{tl('Turn ON to display resting order book liquidity walls behind candles.')}</p>
                  </div>
                }
              >
                {(d) => (
                  <div class="hmq-body" classList={{ off: !bookOn() }} inert={!bookOn()}>
                    <HeatmapSettings
                      compact
                      kind="bookheat"
                      panelId={chartSlot(props.panel.id) ?? props.panel.id}
                      params={d().params}
                      values={valuesOf('bookheat', firstBook())}
                      onSet={(i, v) => applyPairs('bookheat', [[i, v]])}
                      onSetMany={(pairs) => applyPairs('bookheat', pairs)}
                    />
                  </div>
                )}
              </Show>
            </Show>

            <Show when={tab() === 'options'}>
              <Show
                when={firstOpt() !== null && optDef()}
                fallback={
                  <div class="hmq-empty">
                    <p>{tl('Turn ON to display strike-level Options exposure (Net GEX, VEX, DEX, Charm, Vanna, OI, IV).')}</p>
                  </div>
                }
              >
                {(d) => (
                  <div class="hmq-body" classList={{ off: !optOn() }} inert={!optOn()}>
                    <OptionsHeatmapSettings
                      compact
                      params={d().params}
                      values={valuesOf('optheat', firstOpt())}
                      onSet={(i, v) => applyPairs('optheat', [[i, v]])}
                    />
                  </div>
                )}
              </Show>
            </Show>
          </div>
        </Portal>
      </Show>
    </>
  );
}
