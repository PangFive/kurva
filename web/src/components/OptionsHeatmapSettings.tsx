/**
 * Options Heatmap settings body: shared by the quick Heatmap popover (`Options` tab)
 * and the full StudySettings dialog. Purely writes study parameters into the Rust engine.
 */
import { For, Show } from 'solid-js';
import type { StudyParam } from '../engine/protocol';
import { tl } from '../lib/i18n';

const METRICS = [
  { idx: 0, label: 'Net GEX' },
  { idx: 1, label: 'VEX' },
  { idx: 2, label: 'GEX + VEX' },
  { idx: 3, label: 'DEX' },
  { idx: 4, label: 'Charm' },
  { idx: 5, label: 'Vanna' },
  { idx: 6, label: 'OI' },
  { idx: 7, label: 'IV' },
] as const;

const EXPIRIES = [
  { idx: 0, label: 'All' },
  { idx: 1, label: '≤1M' },
  { idx: 2, label: '≤1W' },
  { idx: 3, label: 'Nearest' },
] as const;

const PALETTES = [
  { idx: 0, label: 'Classic', grad: 'linear-gradient(90deg,#e5484d,#17171c,#30a46c)' },
  { idx: 1, label: 'Ice & Fire', grad: 'linear-gradient(90deg,#7dd3fc,#1d4ed8,#131722,#b91c1c,#fbbf24)' },
  { idx: 2, label: 'Violet Gold', grad: 'linear-gradient(90deg,#d8b4fe,#7c3aed,#141320,#a16207,#fde047)' },
  { idx: 3, label: 'Magma', grad: 'linear-gradient(90deg,#8b5cf6,#4c1d95,#0e0b16,#b73779,#fcfdbf)' },
  { idx: 4, label: 'Ocean', grad: 'linear-gradient(90deg,#f0abfc,#a21caf,#101318,#0f766e,#5eead4)' },
  { idx: 5, label: 'Viridis', grad: 'linear-gradient(90deg,#fde725,#21918c,#440154,#21918c,#fde725)' },
  { idx: 6, label: 'Cividis', grad: 'linear-gradient(90deg,#fee838,#666970,#00224e,#666970,#fee838)' },
  { idx: 7, label: 'Inferno', grad: 'linear-gradient(90deg,#fcffa4,#dd513a,#000004,#dd513a,#fcffa4)' },
  { idx: 8, label: 'Plasma', grad: 'linear-gradient(90deg,#f0f921,#e16462,#0d0887,#e16462,#f0f921)' },
  { idx: 9, label: 'Nodes', grad: 'linear-gradient(90deg,#fb7185,#e11d48,#0b0b10,#14b8a6,#5eead4)' },
  { idx: 10, label: 'Ember', grad: 'linear-gradient(90deg,#9366d1,#452576,#0a0a0a,#ecc404,#ec7c04)' },
] as const;

const VENUES = [
  { bit: 1, label: 'Deribit' },
  { bit: 2, label: 'Bybit' },
  { bit: 4, label: 'OKX' },
  { bit: 8, label: 'Binance' },
] as const;

const BASIS_METRICS = new Set([0, 2, 4, 5]); // Net GEX, GEX + VEX, Charm, Vanna

export function OptionsHeatmapSettings(props: {
  compact?: boolean;
  params: readonly StudyParam[];
  values: readonly number[];
  onSet(index: number, value: number): void;
}) {
  const val = (i: number, fallback: number) => {
    const v = props.values[i];
    return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
  };

  const metric = () => Math.round(val(0, 0));
  const expiry = () => Math.round(val(1, 0));
  const basis = () => Math.round(val(2, 0));
  const palette = () => Math.round(val(3, 10));
  const sensitivity = () => Math.round(val(4, 16));
  const opacity = () => Math.round(val(5, 85));
  const style = () => Math.round(val(6, 0));
  const magnifier = () => Math.round(val(7, 0)) !== 0;
  const nodes = () => Math.round(val(8, 1)) !== 0;
  const zeroLine = () => Math.round(val(9, 0)) !== 0;
  const venues = () => Math.round(val(10, 7));
  const nodePct = () => Math.round(val(11, 1));
  const lowNodes = () => Math.round(val(12, 0));

  const toggleVenue = (bit: number) => {
    const cur = venues();
    const next = cur ^ bit;
    if (next === 0) return; // keep at least one venue selected
    props.onSet(10, next);
  };

  return (
    <div class="opt-hm">
      <div class="opt-sec">
        <div class="opt-label">{tl('METRIC')}</div>
        <div class="opt-grid4">
          <For each={METRICS}>
            {(m) => (
              <button
                type="button"
                class="opt-pill"
                classList={{ on: metric() === m.idx }}
                onClick={() => props.onSet(0, m.idx)}
              >
                {m.label}
              </button>
            )}
          </For>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-row-head">
          <span class="opt-sublabel">{tl('Expiries')}</span>
          <div class="opt-seg opt-seg-sm">
            <For each={EXPIRIES}>
              {(e) => (
                <button
                  type="button"
                  class="opt-seg-btn"
                  classList={{ on: expiry() === e.idx }}
                  onClick={() => props.onSet(1, e.idx)}
                >
                  {e.label}
                </button>
              )}
            </For>
          </div>
        </div>
        <Show when={BASIS_METRICS.has(metric())}>
          <div class="opt-row-head">
            <span class="opt-sublabel">{tl('GEX basis')}</span>
            <div class="opt-seg opt-seg-sm">
              <button
                type="button"
                class="opt-seg-btn"
                classList={{ on: basis() === 0 }}
                onClick={() => props.onSet(2, 0)}
              >
                {tl('Open interest')}
              </button>
              <button
                type="button"
                class="opt-seg-btn"
                classList={{ on: basis() === 1 }}
                title={tl('Dealer flow falls back to Open interest when trade inventory is unavailable')}
                onClick={() => props.onSet(2, 1)}
              >
                {tl('Dealer flow')}
              </button>
            </div>
          </div>
        </Show>
      </div>

      <div class="opt-sec">
        <div class="opt-label">{tl('APPEARANCE')}</div>
        <div class="opt-swatches">
          <For each={PALETTES}>
            {(p) => (
              <button
                type="button"
                class="opt-swatch"
                classList={{ on: palette() === p.idx }}
                onClick={() => props.onSet(3, p.idx)}
              >
                <span class="opt-swatch-bar" style={{ background: p.grad }} />
                <span class="opt-swatch-name">{p.label}</span>
              </button>
            )}
          </For>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-row-head">
          <span class="opt-label">{tl('SENSITIVITY')}</span>
          <button
            type="button"
            class="opt-reset"
            onClick={() => props.onSet(4, 16)}
          >
            {tl('Reset')}
          </button>
        </div>
        <input
          type="range"
          class="opt-range"
          min={0}
          max={100}
          step={1}
          value={sensitivity()}
          onInput={(e) => props.onSet(4, Number(e.currentTarget.value))}
        />
        <div class="opt-range-ends">
          <span>{tl('Subtle')}</span>
          <span>{tl('Vivid')}</span>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-row-head">
          <span class="opt-label">{tl('OPACITY')}</span>
          <span class="opt-val">{opacity()}%</span>
        </div>
        <input
          type="range"
          class="opt-range"
          min={20}
          max={100}
          step={1}
          value={opacity()}
          onInput={(e) => props.onSet(5, Number(e.currentTarget.value))}
        />
        <div class="opt-seg">
          <button type="button" class="opt-seg-btn" classList={{ on: opacity() === 70 }} onClick={() => props.onSet(5, 70)}>
            {tl('Subtle')}
          </button>
          <button type="button" class="opt-seg-btn" classList={{ on: opacity() === 85 }} onClick={() => props.onSet(5, 85)}>
            {tl('Normal')}
          </button>
          <button type="button" class="opt-seg-btn" classList={{ on: opacity() === 100 }} onClick={() => props.onSet(5, 100)}>
            {tl('Solid')}
          </button>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-label">{tl('STYLE')}</div>
        <div class="opt-seg">
          <button type="button" class="opt-seg-btn" classList={{ on: style() === 0 }} onClick={() => props.onSet(6, 0)}>
            {tl('Volumetric')}
          </button>
          <button type="button" class="opt-seg-btn" classList={{ on: style() === 1 }} onClick={() => props.onSet(6, 1)}>
            {tl('Classic')}
          </button>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-label">{tl('VIEW OPTIONS')}</div>
        <div class="opt-seg">
          <button type="button" class="opt-seg-btn" classList={{ on: magnifier() }} onClick={() => props.onSet(7, magnifier() ? 0 : 1)}>
            {tl('Magnifier')}
          </button>
          <Show when={metric() !== 7}>
            <button type="button" class="opt-seg-btn" classList={{ on: nodes() }} onClick={() => props.onSet(8, nodes() ? 0 : 1)}>
              {tl('Nodes')}
            </button>
          </Show>
          <Show when={metric() === 0}>
            <button type="button" class="opt-seg-btn" classList={{ on: zeroLine() }} onClick={() => props.onSet(9, zeroLine() ? 0 : 1)}>
              {tl('Zero line')}
            </button>
          </Show>
        </div>
      </div>

      <div class="opt-sec">
        <div class="opt-label">{tl('EXCHANGES')}</div>
        <div class="opt-grid4">
          <For each={VENUES}>
            {(v) => (
              <button
                type="button"
                class="opt-pill"
                classList={{ on: (venues() & v.bit) !== 0 }}
                onClick={() => toggleVenue(v.bit)}
              >
                {v.label}
              </button>
            )}
          </For>
        </div>
      </div>

      <Show when={!props.compact && metric() !== 7}>
        <div class="opt-sec">
          <div class="opt-row-head">
            <span class="opt-sublabel">{tl('Node %')}</span>
            <div class="opt-seg opt-seg-sm">
              <button type="button" class="opt-seg-btn" classList={{ on: nodePct() === 0 }} onClick={() => props.onSet(11, 0)}>
                {tl('Off')}
              </button>
              <button type="button" class="opt-seg-btn" classList={{ on: nodePct() === 1 }} onClick={() => props.onSet(11, 1)}>
                {tl('Focus')}
              </button>
              <button type="button" class="opt-seg-btn" classList={{ on: nodePct() === 2 }} onClick={() => props.onSet(11, 2)}>
                {tl('Top')}
              </button>
            </div>
          </div>
          <div class="opt-row-head">
            <span class="opt-sublabel">{tl('Low nodes')}</span>
            <div class="opt-seg opt-seg-sm">
              <button type="button" class="opt-seg-btn" classList={{ on: lowNodes() === 0 }} onClick={() => props.onSet(12, 0)}>
                {tl('Show')}
              </button>
              <button type="button" class="opt-seg-btn" classList={{ on: lowNodes() === 1 }} onClick={() => props.onSet(12, 1)}>
                {tl('Dim')}
              </button>
              <button type="button" class="opt-seg-btn" classList={{ on: lowNodes() === 2 }} onClick={() => props.onSet(12, 2)}>
                {tl('Fade')}
              </button>
            </div>
          </div>
        </div>
      </Show>
    </div>
  );
}
