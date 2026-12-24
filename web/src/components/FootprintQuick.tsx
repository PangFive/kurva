/**
 * Quick settings for Footprint from the chart panel toolbar.
 * Mirrors HeatmapQuick's exact popover geometry, header, segmented controls,
 * toggle switches, and Portal placement so toolbar quick panels feel unified.
 */
import { createEffect, createSignal, For, onCleanup, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { useDismiss } from '../lib/dismiss';
import { footprintUnitPatch } from '../lib/footprint';
import { tl, tlf } from '../lib/i18n';
import { IconTile } from '../lib/icons';
import { FOOTPRINT_EXTRAS, FOOTPRINT_MODES, type ChartPanelState } from '../workspace/model';
import { patchPanel } from '../workspace/store';

const POPOVER_GAP = 4;
const POPOVER_WIDTH = 340;
const POPOVER_EST_HEIGHT = 480;
const POPOVER_EDGE = 8;
const POPOVER_MIN_ROOM = 240;

const UNITS: readonly { value: 'coins' | 'usd' | 'trades'; label: string }[] = [
  { value: 'coins', label: 'Coins' },
  { value: 'usd', label: 'USD' },
  { value: 'trades', label: 'Trades' },
];

export function FootprintQuick(props: {
  panel: ChartPanelState;
  tickSize: number;
  onOpenSettings(): void;
}) {
  const popoverId = Symbol('FootprintQuick');
  let triggerEl!: HTMLButtonElement;
  let popEl: HTMLDivElement | undefined;

  const [open, setOpen] = createSignal(false);
  const [pos, setPos] = createSignal<{ left: number; top: number; maxH: number }>({ left: 0, top: 0, maxH: 0 });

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

  const setTicks = (raw: string) => {
    const ticks = Number(raw);
    patchPanel(props.panel.id, {
      footprintTicks: Number.isFinite(ticks) && ticks >= 0 ? Math.min(1_000, Math.round(ticks)) : 0,
    });
  };

  return (
    <>
      <button
        ref={triggerEl}
        type="button"
        class="tb hmq-btn active"
        classList={{ on: open() }}
        aria-label={tl('Footprint')}
        aria-haspopup="menu"
        aria-expanded={open()}
        data-tip={tl('Footprint quick settings')}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={toggleOpen}
      >
        <IconTile name="footprint" size={12} compact />
        <span class="tb-word">{tl('Footprint')}</span>
        <i class="hmq-dot" />
      </button>
      <Show when={open()}>
        <Portal>
          <div
            ref={popEl}
            class="hmq-pop"
            role="dialog"
            aria-label={tl('Footprint')}
            style={{ left: `${pos().left}px`, top: `${pos().top}px`, 'max-height': `${pos().maxH}px` }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div class="hmq-head">
              <span class="hmq-title">
                <IconTile name="footprint" size={12} compact />
                {tl('Footprint')}
              </span>
              <button
                type="button"
                class="hm-link"
                onClick={() => {
                  close(false);
                  props.onOpenSettings();
                }}
              >
                {tl('Settings')}
              </button>
            </div>

            <div class="hmq-body">
              <div class="hm-set hm-compact">
                <div class="hm-sec" style={{ 'border-top': 0, 'padding-top': '2px' }}>
                  <div class="hm-sec-head">
                    <span>{tl('Display')}</span>
                  </div>
                  <div class="hm-seg">
                    <For each={FOOTPRINT_MODES}>
                      {(m) => (
                        <button
                          type="button"
                          classList={{ active: props.panel.footprintMode === m.value }}
                          onClick={() => patchPanel(props.panel.id, { footprintMode: m.value })}
                        >
                          {tl(m.label)}
                        </button>
                      )}
                    </For>
                  </div>
                </div>

                <div class="hm-row">
                  <span class="hm-lbl">{tl('Unit')}</span>
                  <div class="hm-seg three">
                    <For each={UNITS}>
                      {(u) => (
                        <button
                          type="button"
                          classList={{ active: props.panel.footprintUnit === u.value }}
                          onClick={() => patchPanel(props.panel.id, footprintUnitPatch(props.panel.footprintConfig, u.value))}
                        >
                          {tl(u.label)}
                        </button>
                      )}
                    </For>
                  </div>
                </div>

                <div class="hm-row">
                  <span class="hm-lbl" data-tip={tlf('Ticks a row covers. Empty fits the rows to the zoom so every row carries its number. One tick is {0}', props.tickSize)}>
                    {tl('Row ticks')}
                  </span>
                  <div style={{ display: 'flex', 'align-items': 'center', gap: '8px' }}>
                    <Show when={props.panel.footprintTicks > 0}>
                      <button type="button" class="hm-link" onClick={() => patchPanel(props.panel.id, { footprintTicks: 0 })}>
                        {tl('Auto')}
                      </button>
                    </Show>
                    <input
                      class="hm-num"
                      type="number"
                      min="0"
                      max="1000"
                      placeholder={tl('auto')}
                      value={props.panel.footprintTicks || ''}
                      onChange={(e) => setTicks(e.currentTarget.value)}
                    />
                  </div>
                </div>

                <div class="hm-sec">
                  <div class="hm-sec-head">
                    <span>{tl('Overlays')}</span>
                  </div>
                  <For each={FOOTPRINT_EXTRAS}>
                    {(extra) => (
                      <label class="hm-row hm-toggle-row" data-tip={extra.tip} style={{ cursor: 'pointer' }}>
                        <span class="hm-toggle-title">{tl(extra.label)}</span>
                        <input
                          type="checkbox"
                          class="hm-switch"
                          checked={extra.key === 'footprintSignals' || extra.key === 'footprintStats' ? props.panel[extra.key] !== false : props.panel[extra.key] === true}
                          onChange={(e) => patchPanel(props.panel.id, { [extra.key]: e.currentTarget.checked })}
                        />
                      </label>
                    )}
                  </For>
                </div>

                <div class="hm-sec">
                  <button
                    type="button"
                    class="hm-full-btn"
                    onClick={() => {
                      close(false);
                      props.onOpenSettings();
                    }}
                  >
                    {tl('Footprint settings…')}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </Portal>
      </Show>
    </>
  );
}
