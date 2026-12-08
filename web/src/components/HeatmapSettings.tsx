import { createEffect, createResource, createSignal, For, onCleanup, Show } from 'solid-js';
import { call } from '../engine/client';
import type { StudyParam } from '../engine/protocol';

const GRID_TICKS = [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10_000] as const;

function fmtStep(v: number): string {
  if (!(v > 0 && Number.isFinite(v))) return '—';
  const clean = Number(v.toPrecision(6));
  return clean >= 1e-4 ? String(clean) : clean.toFixed(8).replace(/0+$/, '').replace(/\.$/, '');
}

const PALETTE_DOTS: readonly { name: string; group: 'one' | 'two'; dots: [string, string, string]; grad: string }[] = [
  { name: 'Aurora', group: 'one', dots: ['#453781', '#4b9980', '#ffff00'], grad: 'linear-gradient(90deg,#120a24,#2a1554,#453781,#2d6583,#4b9980,#88cd66,#ffff00)' },
  { name: 'Lava', group: 'one', dots: ['#4c1a69', '#ce5b6c', '#faf1be'], grad: 'linear-gradient(90deg,#190831,#4c1a69,#9f3e71,#ce5b6c,#ea927f,#faf1be)' },
  { name: 'Afterglow', group: 'one', dots: ['#ce5b6c', '#ea927f', '#faf1be'], grad: 'linear-gradient(90deg,#2f1055,#772d6d,#bd4e71,#e16968,#f1c4a0,#faf1be)' },
  { name: 'Classic', group: 'one', dots: ['#1f5f3a', '#b8e04a', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#1f5f3a,#b8e04a,#ffffff)' },
  { name: 'Cool', group: 'one', dots: ['#17406b', '#8fd3f4', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#17406b,#8fd3f4,#ffffff)' },
  { name: 'Flame', group: 'one', dots: ['#7a2408', '#ffd24a', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#7a2408,#ffd24a,#ffffff)' },
  { name: 'Grayscale', group: 'one', dots: ['#34343a', '#f2f2f5', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#34343a,#f2f2f5,#ffffff)' },
  { name: 'Viridis', group: 'one', dots: ['#297090', '#3bb66d', '#f2e805'], grad: 'linear-gradient(90deg,#121212,#3e1c62,#363872,#2f5381,#297090,#24888a,#1fa084,#3bb66d,#6bc94e,#afd929,#f2e805)' },
  { name: 'Deep Blue', group: 'one', dots: ['#0066f4', '#15ffea', '#ffb700'], grad: 'linear-gradient(90deg,#121212,#0000f4,#0066f4,#15ffea,#ffb700)' },
  { name: 'Ocean', group: 'one', dots: ['#1b5fc4', '#39c3e6', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#0b1d4d,#13348f,#1b5fc4,#2491de,#39c3e6,#9df0f5,#ffffff)' },
  { name: 'Spectrum', group: 'one', dots: ['#17b1a4', '#ffb000', '#e5322d'], grad: 'linear-gradient(90deg,#121212,#1b3a99,#1e7fd4,#17b1a4,#3dc24c,#d2e01c,#ffb000,#ff6a00,#e5322d)' },
  { name: 'Ink', group: 'one', dots: ['#5a606b', '#9aa1ab', '#ffffff'], grad: 'linear-gradient(90deg,#121212,#2a2e36,#5a606b,#9aa1ab,#d7dce3,#ffffff)' },
  { name: 'Heat', group: 'two', dots: ['#4aa3df', '#9ca3af', '#f08a3c'], grad: 'linear-gradient(90deg,#4aa3df,#9ca3af,#f08a3c)' },
  { name: 'Emerald', group: 'two', dots: ['#22b07d', '#9ca3af', '#e5484d'], grad: 'linear-gradient(90deg,#22b07d,#9ca3af,#e5484d)' },
  { name: 'Orchid', group: 'two', dots: ['#8b7ff0', '#9ca3af', '#e254a8'], grad: 'linear-gradient(90deg,#8b7ff0,#9ca3af,#e254a8)' },
  { name: 'Polar', group: 'two', dots: ['#3b7cf6', '#9ca3af', '#f7d31b'], grad: 'linear-gradient(90deg,#3b7cf6,#9ca3af,#f7d31b)' },
  { name: 'Coral', group: 'two', dots: ['#2ec4b6', '#9ca3af', '#ff6b9d'], grad: 'linear-gradient(90deg,#2ec4b6,#9ca3af,#ff6b9d)' },
  { name: 'Circuit', group: 'two', dots: ['#5d5fe0', '#9ca3af', '#a6e22e'], grad: 'linear-gradient(90deg,#5d5fe0,#9ca3af,#a6e22e)' },
  { name: 'High contrast', group: 'two', dots: ['#39ff14', '#9ca3af', '#ff2bd6'], grad: 'linear-gradient(90deg,#39ff14,#9ca3af,#ff2bd6)' },
];

export function HeatmapSettings(props: {
  kind: 'bookheat' | 'liqheat';
  panelId: string;
  params: readonly StudyParam[];
  values: number[];
  onSet(index: number, value: number): void;
  onSetMany?(pairs: readonly [number, number][]): void;
}) {
  const isBook = () => props.kind === 'bookheat';
  const val = (idx: number, def = 0) => props.values[idx] ?? props.params[idx]?.default ?? def;
  const set = (idx: number, v: number) => props.onSet(idx, v);
  const setMany = (pairs: readonly [number, number][]) => {
    if (props.onSetMany) props.onSetMany(pairs);
    else for (const [i, v] of pairs) props.onSet(i, v);
  };

  const screenIdx = () => (isBook() ? 10 : 9);
  const screenOn = () => val(screenIdx(), 0) !== 0;
  const wantUnit = (): 'usd' | 'coin' => (!isBook() || Math.round(val(9, 0)) === 0 ? 'usd' : 'coin');
  const wantMode = (): 'single' | 'agg' => (Math.round(val(8, 0)) === 1 ? 'agg' : 'single');
  const wantModel = () => (isBook() ? 0 : Math.round(val(4, 1)));
  const wantProfileSrc = () => (isBook() ? Math.round(val(16, 0)) : 0);
  const wantProfileGrid = () => (isBook() ? Math.round(val(17, 0)) : 0);
  const [pollTick, setPollTick] = createSignal(0);
  const [stats] = createResource(
    () => ({ id: props.panelId, layer: isBook() ? 1 : 0, screenOnly: screenOn(), unit: wantUnit(), mode: wantMode(), model: wantModel(), profileSrc: wantProfileSrc(), profileGrid: wantProfileGrid(), tick: pollTick() }),
    ({ id, layer, screenOnly }) => call('heatmapStats', { id, layer, screenOnly }).catch(() => null),
  );
  const unitMismatch = () => {
    if (!isBook()) return false;
    const s = stats();
    if (!s) return false;
    return (s.unit !== undefined && s.unit !== wantUnit()) || (s.mode !== undefined && s.mode !== wantMode());
  };
  const isLoading = () => isBook() && Boolean(stats()?.pending);
  createEffect(() => {
    const s = stats();
    const needsWait = isBook() ? (!s || s.max <= 0 || isLoading() || unitMismatch()) : (!s || s.max <= 0);
    if (!needsWait) return;
    const timer = window.setTimeout(() => setPollTick((n) => n + 1), 220);
    onCleanup(() => window.clearTimeout(timer));
  });

  const ceilingIdx = () => (isBook() ? 6 : 5);
  const valuesIdx = () => (isBook() ? 15 : 13);
  const cellValsIdx = () => (isBook() ? 12 : 10);
  const magIdx = () => (isBook() ? 13 : 11);
  const magSizeIdx = () => (isBook() ? 14 : 12);

  const isUsd = () => wantUnit() === 'usd';
  const dataMax = () => {
    if (isLoading()) return 0;
    const m = unitMismatch() ? 0 : (stats()?.max ?? 0);
    return m > 0 ? m : isUsd() ? 63_700_000 : 1080;
  };
  const fmtMetric = (v: number) => {
    const pre = isUsd() ? '$' : '';
    const suf = isUsd() ? '' : ' COIN';
    if (v <= 0) return `${pre}0${suf}`;
    if (v >= 1e9) return `${pre}${(v / 1e9).toFixed(2)}B${suf}`;
    if (v >= 1e6) return `${pre}${(v / 1e6).toFixed(2)}M${suf}`;
    if (v >= 1e3) return `${pre}${(v / 1e3).toFixed(1)}K${suf}`;
    return `${pre}${v.toFixed(0)}${suf}`;
  };

  const thrPct = () => Math.min(89.99, Math.max(0, val(2, 0)));
  const ceilPct = () => Math.min(100, Math.max(thrPct() + 0.01, val(ceilingIdx(), isBook() ? 20 : 70)));
  const thrAbs = () => Math.round((dataMax() * thrPct()) / 100);
  const ceilAbs = () => Math.round((dataMax() * ceilPct()) / 100);
  const thrText = () => (isLoading() ? 'Loading…' : fmtMetric(thrAbs()));
  const ceilText = () => (isLoading() ? 'Loading…' : fmtMetric(ceilAbs()));
  const maxText = () => (isLoading() ? 'Loading…' : fmtMetric(dataMax()));
  const setAbsThreshold = (raw: string) => {
    if (isLoading()) return;
    const v = Number(raw);
    if (Number.isFinite(v) && dataMax() > 0) {
      const pct = Math.round(Math.max(0, Math.min(89.99, ceilPct() - 0.01, (v / dataMax()) * 100)) * 100) / 100;
      set(2, pct);
    }
  };
  const setAbsCeiling = (raw: string) => {
    if (isLoading()) return;
    const v = Number(raw);
    if (Number.isFinite(v) && dataMax() > 0) {
      const pct = Math.round(Math.max(1, thrPct() + 0.01, Math.min(100, (v / dataMax()) * 100)) * 100) / 100;
      set(ceilingIdx(), pct);
    }
  };

  let valsEl: HTMLDivElement | undefined;
  let thrLblEl: HTMLSpanElement | undefined;
  let ceilLblEl: HTMLSpanElement | undefined;
  const [lblPos, setLblPos] = createSignal<{ thr: string; ceil: string }>({ thr: '0%', ceil: '20%' });
  createEffect(() => {
    const tp = thrPct();
    const cp = ceilPct();
    void thrText();
    void ceilText();
    const raf = requestAnimationFrame(() => {
      const W = valsEl?.clientWidth ?? 0;
      const w1 = thrLblEl?.offsetWidth ?? 0;
      const w2 = ceilLblEl?.offsetWidth ?? 0;
      if (W <= 0 || w1 <= 0 || w2 <= 0) {
        setLblPos({ thr: `${tp}%`, ceil: `${cp}%` });
        return;
      }
      const clampX = (x: number, w: number) => Math.max(w / 2, Math.min(W - w / 2, x));
      let x1 = clampX((tp / 100) * W, w1);
      let x2 = clampX((cp / 100) * W, w2);
      const minGap = 8;
      const overlap = (x1 + w1 / 2 + minGap) - (x2 - w2 / 2);
      if (overlap > 0) {
        // Push apart minimally around their midpoint while keeping both inside the track.
        x1 = clampX(x1 - overlap / 2, w1);
        x2 = clampX(x2 + overlap / 2, w2);
        const rem = (x1 + w1 / 2 + minGap) - (x2 - w2 / 2);
        if (rem > 0) {
          if (x2 + rem <= W - w2 / 2) x2 += rem;
          else x1 = Math.max(w1 / 2, x1 - rem);
        }
      }
      setLblPos({ thr: `${x1.toFixed(1)}px`, ceil: `${x2.toFixed(1)}px` });
    });
    onCleanup(() => cancelAnimationFrame(raf));
  });

  const bins = () => {
    const raw = stats()?.bins ?? [];
    if (raw.length === 0) return Array.from({ length: 36 }, (_, i) => Math.max(12, Math.round(90 * Math.exp(-i / 11))));
    const top = Math.max(1, ...raw);
    return raw.map((n) => Math.max(8, Math.round((Math.log1p(n) / Math.log1p(top)) * 100)));
  };

  const dragThumb = (which: 'thr' | 'ceil', e: PointerEvent) => {
    const track = (e.currentTarget as HTMLElement).parentElement!;
    const rect = track.getBoundingClientRect();
    const apply = (clientX: number) => {
      const pct = Math.round(Math.max(0, Math.min(100, ((clientX - rect.left) / Math.max(1, rect.width)) * 100)));
      if (which === 'thr') set(2, Math.min(pct, ceilPct() - 1, 90));
      else set(ceilingIdx(), Math.max(pct, thrPct() + 1, 1));
    };
    apply(e.clientX);
    const onMove = (ev: PointerEvent) => apply(ev.clientX);
    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  const heatmapOn = () => Math.round(val(7, 0)) !== 2;
  const [palOpen, setPalOpen] = createSignal(false);
  const paletteInfo = () => PALETTE_DOTS[Math.round(val(0, 0))] ?? PALETTE_DOTS[0]!;

  const gridOptions = () => {
    const s = stats();
    const tick = s?.tick ?? 0;
    const price = s?.price ?? 0;
    const feedStep = s?.feedStep ?? 0;
    const live = s?.profileLive ?? (wantProfileSrc() === 1);
    const floor = live ? tick : Math.max(tick, feedStep);
    const maxStep = price > 0 ? price * 0.1 : Infinity;
    const cur = wantProfileGrid();
    const out: { ticks: number; label: string }[] = [];
    const seen = new Set<string>();
    for (const m of GRID_TICKS) {
      if (tick > 0) {
        const raw = tick * m;
        if (raw < floor * (1 - 1e-6) && m !== cur) continue;
        if (raw > maxStep && out.length >= 4 && m !== cur) continue;
        const effective = !live && feedStep > 0 ? Math.ceil(raw / feedStep - 1e-9) * feedStep : raw;
        const key = fmtStep(effective);
        if (seen.has(key) && m !== cur) continue;
        seen.add(key);
        out.push({ ticks: m, label: `${key} (${m}×)` });
      } else {
        out.push({ ticks: m, label: `${m} ticks` });
      }
    }
    return out;
  };

  const profileStatus = () => {
    const s = stats();
    if (!s) return '';
    if (s.profileLive) {
      const pct = s.liveReach && s.liveReach > 0 ? ` · ±${(s.liveReach * 100).toFixed(1)}%` : '';
      return `Live book${pct}`;
    }
    return s.feedStep && s.feedStep > 0 ? `Heatmap · ${fmtStep(s.feedStep)}` : 'Heatmap';
  };

  return (
    <div class="hm-set">
      <Show when={isBook()}>
        <div class="hm-row">
          <span class="hm-lbl">Exchanges</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(8, 0)) === 0 }} onClick={() => set(8, 0)}>Single</button>
            <button type="button" classList={{ active: Math.round(val(8, 0)) === 1 }} onClick={() => set(8, 1)}>Aggregated</button>
          </div>
        </div>
        <div class="hm-row">
          <span class="hm-lbl">Unit</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(9, 0)) === 0 }} onClick={() => set(9, 0)}>USD</button>
            <button type="button" classList={{ active: Math.round(val(9, 0)) === 1 }} onClick={() => set(9, 1)}>COIN</button>
          </div>
        </div>
      </Show>

      <Show when={!isBook()}>
        <div class="hm-row">
          <span class="hm-lbl">Model</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 1 }} onClick={() => set(4, 1)}>Model 1</button>
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 2 }} onClick={() => set(4, 2)}>Model 2</button>
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 3 }} onClick={() => set(4, 3)}>Model 3</button>
          </div>
        </div>
      </Show>

      <div class="hm-row">
        <span class="hm-lbl">Appearance</span>
        <div class="hm-pal-box">
          <button type="button" class="hm-pal-wrap" aria-label="Appearance" onClick={() => setPalOpen((v) => !v)}>
            <span class="hm-dots">
              <i style={{ background: paletteInfo().dots[0] }} />
              <i style={{ background: paletteInfo().dots[1] }} />
              <i style={{ background: paletteInfo().dots[2] }} />
            </span>
            <span class="hm-pal-name">{paletteInfo().name}</span>
            <span class="hm-pal-chev">{palOpen() ? '▴' : '▾'}</span>
          </button>
          <Show when={palOpen()}>
            <div class="hm-pal-menu">
              <div class="hm-pal-sec">One colour</div>
              <For each={PALETTE_DOTS.map((p, i) => ({ ...p, i })).filter((p) => p.group === 'one')}>
                {(p) => (
                  <button
                    type="button"
                    class="hm-pal-opt"
                    classList={{ active: Math.round(val(0, 0)) === p.i }}
                    onClick={() => { set(0, p.i); setPalOpen(false); }}
                  >
                    <span class="hm-dots">
                      <i style={{ background: p.dots[0] }} />
                      <i style={{ background: p.dots[1] }} />
                      <i style={{ background: p.dots[2] }} />
                    </span>
                    <span class="hm-pal-name">{p.name}</span>
                    <Show when={Math.round(val(0, 0)) === p.i}><span class="hm-pal-chk">✓</span></Show>
                  </button>
                )}
              </For>
              <div class="hm-pal-sec">Two colours (bids / asks)</div>
              <For each={PALETTE_DOTS.map((p, i) => ({ ...p, i })).filter((p) => p.group === 'two')}>
                {(p) => (
                  <button
                    type="button"
                    class="hm-pal-opt"
                    classList={{ active: Math.round(val(0, 0)) === p.i }}
                    onClick={() => { set(0, p.i); setPalOpen(false); }}
                  >
                    <span class="hm-dots">
                      <i style={{ background: p.dots[0] }} />
                      <i style={{ background: p.dots[1] }} />
                      <i style={{ background: p.dots[2] }} />
                    </span>
                    <span class="hm-pal-name">{p.name}</span>
                    <Show when={Math.round(val(0, 0)) === p.i}><span class="hm-pal-chk">✓</span></Show>
                  </button>
                )}
              </For>
            </div>
          </Show>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head">
          <span>Sensitivity</span>
          <button type="button" class="hm-link" onClick={() => setMany([[2, 0], [ceilingIdx(), isBook() ? 20 : 70]])}>Reset</button>
        </div>
        <div class="hm-hist-wrap">
          <div class="hm-hist-bars">
            <For each={bins()}>{(h) => <span class="hm-hist-bar" style={{ height: `${h}%` }} />}</For>
          </div>
          <div class="hm-hist-track" style={{ background: paletteInfo().grad }}>
            <div class="hm-thumb" style={{ left: `${thrPct()}%` }} onPointerDown={(e) => dragThumb('thr', e)} title="Threshold" />
            <div class="hm-thumb" style={{ left: `${ceilPct()}%` }} onPointerDown={(e) => dragThumb('ceil', e)} title="Ceiling" />
          </div>
          <div class="hm-hist-vals" ref={valsEl}>
            <span ref={thrLblEl} style={{ left: lblPos().thr }}>{thrText()}</span>
            <span ref={ceilLblEl} style={{ left: lblPos().ceil }}>{ceilText()}</span>
          </div>
          <div class="hm-hist-hint">Threshold · drag to adjust · Ceiling</div>
        </div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: thrPct() === 0 && ceilPct() <= 22 }} onClick={() => setMany([[2, 0], [ceilingIdx(), 20]])}>High</button>
          <button type="button" classList={{ active: thrPct() >= 2 && thrPct() <= 6 && ceilPct() >= 30 && ceilPct() <= 45 }} onClick={() => setMany([[2, 4], [ceilingIdx(), 38]])}>Medium</button>
          <button type="button" classList={{ active: thrPct() >= 10 && ceilPct() >= 60 }} onClick={() => setMany([[2, 12], [ceilingIdx(), 70]])}>Low</button>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>Intensity</span></div>
        <div class="hm-grid2">
          <label class="hm-field">
            <span>Threshold</span>
            <input
              type="number"
              value={isLoading() ? '' : thrAbs()}
              placeholder={isLoading() ? 'Loading…' : undefined}
              disabled={isLoading()}
              onInput={(e) => setAbsThreshold(e.currentTarget.value)}
              onChange={(e) => setAbsThreshold(e.currentTarget.value)}
            />
          </label>
          <label class="hm-field">
            <span>Ceiling</span>
            <input
              type="number"
              value={isLoading() ? '' : ceilAbs()}
              placeholder={isLoading() ? 'Loading…' : undefined}
              disabled={isLoading()}
              onInput={(e) => setAbsCeiling(e.currentTarget.value)}
              onChange={(e) => setAbsCeiling(e.currentTarget.value)}
            />
          </label>
          <div class="hm-field ro">
            <span>Data minimum</span>
            <div class="hm-ro">{fmtMetric(0)}</div>
          </div>
          <div class="hm-field ro">
            <span>Data maximum</span>
            <div class="hm-ro">{maxText()}</div>
          </div>
        </div>

        <div class="hm-toggle-row">
          <div>
            <div class="hm-toggle-title">Screen range only</div>
            <div class="hm-toggle-sub">The data maximum is the largest value on screen and follows panning and zooming</div>
          </div>
          <input type="checkbox" class="hm-switch" checked={val(screenIdx(), 0) !== 0} onChange={(e) => set(screenIdx(), e.currentTarget.checked ? 1 : 0)} />
        </div>
        <p class="hm-note">Orders below the threshold are hidden; orders at the ceiling get the brightest colour. Changing either switches to custom.</p>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>Show</span></div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 1 }} onClick={() => set(7, 1)}>Heatmap</button>
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 2 }} onClick={() => setMany([[7, 2], [magIdx(), 0]])}>{isBook() ? 'Profile' : 'Map'}</button>
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 0 }} onClick={() => set(7, 0)}>Both</button>
        </div>
        <button type="button" class="hm-full-btn" classList={{ active: val(3, 1) !== 0 }} onClick={() => set(3, val(3, 1) !== 0 ? 0 : 1)}>
          Profile pane
        </button>
      </div>

      <Show when={isBook()}>
        <div class="hm-sec">
          <div class="hm-sec-head">
            <span>Profile price grid</span>
            <Show when={profileStatus()}>{(txt) => <span class="hm-meta">{txt()}</span>}</Show>
          </div>
          <div class="hm-row">
            <span class="hm-lbl">Source</span>
            <div class="hm-seg three hm-src-seg">
              <button type="button" classList={{ active: wantProfileSrc() === 0 }} onClick={() => set(16, 0)}>Auto</button>
              <button type="button" classList={{ active: wantProfileSrc() === 1 }} onClick={() => set(16, 1)}>Live book</button>
              <button type="button" classList={{ active: wantProfileSrc() === 2 }} onClick={() => set(16, 2)}>Heatmap</button>
            </div>
          </div>
          <div class="hm-row">
            <span class="hm-lbl">Price grid</span>
            <select
              class="hm-select"
              aria-label="Profile price grid"
              value={String(wantProfileGrid())}
              onChange={(e) => set(17, Number(e.currentTarget.value) || 0)}
            >
              <option value="0">
                {stats()?.profileStep ? `Auto (${fmtStep(stats()!.profileStep!)})` : 'Auto'}
              </option>
              <For each={gridOptions()}>{(opt) => <option value={String(opt.ticks)}>{opt.label}</option>}</For>
            </select>
          </div>
          <p class="hm-note">Auto uses the live order book when it covers ≥3% of price for finer bars on altcoins, and falls back to the heatmap feed otherwise.</p>
        </div>
      </Show>

      <Show when={isBook()}>
        <div class="hm-sec">
          <div class="hm-sec-head"><span>Style</span></div>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(11, 0)) === 1 }} onClick={() => set(11, 1)}>3D</button>
            <button type="button" classList={{ active: Math.round(val(11, 0)) === 0 }} onClick={() => set(11, 0)}>Classic</button>
          </div>
        </div>
      </Show>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>Display options</span></div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: val(valuesIdx(), 0) !== 0 }} onClick={() => set(valuesIdx(), val(valuesIdx(), 0) !== 0 ? 0 : 1)}>Values</button>
          <button type="button" classList={{ active: val(cellValsIdx(), 1) !== 0 }} onClick={() => set(cellValsIdx(), val(cellValsIdx(), 1) !== 0 ? 0 : 1)}>Cell values</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && val(magIdx(), 1) !== 0 }} onClick={() => heatmapOn() && set(magIdx(), val(magIdx(), 1) !== 0 ? 0 : 1)}>Magnifier</button>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>Magnifier size</span></div>
        <div class="hm-seg four">
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 0 }} onClick={() => set(magSizeIdx(), 0)}>Small</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 1 }} onClick={() => set(magSizeIdx(), 1)}>Medium</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 2 }} onClick={() => set(magSizeIdx(), 2)}>Large</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 3 }} onClick={() => set(magSizeIdx(), 3)}>Extra large</button>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-row">
          <span class="hm-lbl">Opacity (%)</span>
          <input class="hm-num" type="number" min={10} max={100} value={Math.round(val(1, 80))} onChange={(e) => set(1, Math.max(10, Math.min(100, Number(e.currentTarget.value) || 80)))} />
        </div>
        <Show when={isBook()}>
          <div class="hm-row">
            <span class="hm-lbl">Wall tags</span>
            <div class="hm-seg">
              <button type="button" classList={{ active: Math.round(val(4, 0)) === 0 }} onClick={() => set(4, 0)}>Off</button>
              <button type="button" classList={{ active: Math.round(val(4, 0)) === 1 }} onClick={() => set(4, 1)}>On</button>
            </div>
          </div>
        </Show>
      </div>
    </div>
  );
}
