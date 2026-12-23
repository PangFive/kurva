import { createEffect, createResource, createSignal, onCleanup, Show } from 'solid-js';
import { call, studyCatalog } from '../engine/client';
import { tl } from '../lib/i18n';
import { studyId } from '../lib/study-schema';
import { replaceStudy, splitList } from '../lib/study-style';
import type { ChartPanelState } from '../workspace/model';
import { patchPanel } from '../workspace/store';

export function HeatmapRangeHud(props: {
  panel: ChartPanelState;
  slotId?: string;
  rawId: string;
  kind: 'bookheat' | 'liqheat';
}) {
  const [defs] = createResource(() => studyCatalog());
  const [open, setOpen] = createSignal(false);
  const [pollTick, setPollTick] = createSignal(0);

  const isBook = () => props.kind === 'bookheat';
  const def = () => defs()?.find((d) => d.kind === props.kind);

  const ceilIdx = () => (isBook() ? 6 : 5);
  const screenIdx = () => (isBook() ? 10 : 9);
  const thrAmtIdx = () => (isBook() ? 18 : 14);
  const ceilAmtIdx = () => thrAmtIdx() + 1;
  const gammaIdx = () => (isBook() ? 24 : 16);
  const ceilDef = () => (isBook() ? 20 : 70);

  const values = (): number[] => {
    const given = props.rawId.split(':').slice(1).map(Number);
    const params = def()?.params ?? [];
    return params.map((p, i) => (Number.isFinite(given[i]) ? given[i]! : p.default));
  };

  const at = (idx: number, fallback: number) => {
    const given = props.rawId.split(':').slice(1).map(Number);
    const raw = given[idx];
    if (Number.isFinite(raw)) return raw!;
    const p = def()?.params[idx];
    return p ? p.default : fallback;
  };

  const screenOn = () => at(screenIdx(), 0) !== 0;
  const wantUnit = (): 'usd' | 'coin' => (!isBook() || Math.round(at(9, 0)) === 0 ? 'usd' : 'coin');
  const wantMode = (): 'single' | 'agg' => (Math.round(at(8, 0)) === 1 ? 'agg' : 'single');
  const wantModel = () => (isBook() ? 0 : Math.round(at(4, 1)));

  const [stats] = createResource(
    () => ({
      id: props.slotId ?? props.panel.id,
      layer: isBook() ? 1 : 0,
      screenOnly: screenOn(),
      unit: wantUnit(),
      mode: wantMode(),
      model: wantModel(),
      market: props.panel.market,
      tf: props.panel.timeframe,
      tick: pollTick(),
    }),
    ({ id, layer, screenOnly }) => call('heatmapStats', { id, layer, screenOnly }).catch(() => null),
  );

  const unitMismatch = () => {
    if (!isBook()) return false;
    const s = stats();
    if (!s) return false;
    return (s.unit !== undefined && s.unit !== wantUnit()) || (s.mode !== undefined && s.mode !== wantMode());
  };
  const isLoading = () => isBook() && Boolean(stats()?.pending);
  const liveMax = () => (isLoading() || unitMismatch() ? 0 : Math.max(0, stats()?.max ?? 0));

  let retries = 0;
  createEffect(() => {
    void props.panel.market;
    void props.panel.timeframe;
    void props.rawId;
    void open();
    retries = 0;
  });
  createEffect(() => {
    const s = stats();
    const needsWait = isBook() ? (!s || s.max <= 0 || isLoading() || unitMismatch()) : (!s || s.max <= 0);
    if (!needsWait || retries >= 24) return;
    retries += 1;
    const timer = window.setTimeout(() => setPollTick((n) => n + 1), open() ? 250 : 600);
    onCleanup(() => window.clearTimeout(timer));
  });

  const thrShare = () => Math.max(0, Math.min(89.99, at(2, 0)));
  const ceilShare = () => Math.max(thrShare() + 0.01, Math.min(100, at(ceilIdx(), ceilDef())));
  const thrAmt = () => Math.max(0, at(thrAmtIdx(), 0));
  const ceilAmt = () => Math.max(0, at(ceilAmtIdx(), 0));
  const locked = () => thrAmt() > 0 || ceilAmt() > 0;
  const isUsd = () => wantUnit() === 'usd';

  const thrVal = () => (thrAmt() > 0 ? thrAmt() : liveMax() > 0 ? (liveMax() * thrShare()) / 100 : 0);
  const ceilVal = () => (ceilAmt() > 0 ? ceilAmt() : liveMax() > 0 ? (liveMax() * ceilShare()) / 100 : 0);
  const hasRange = () => locked() || liveMax() > 0;

  const thrPos = () =>
    thrAmt() > 0 && liveMax() > 0 ? Math.min(99.5, (thrAmt() / liveMax()) * 100) : thrShare();
  const ceilPos = () =>
    Math.max(
      thrPos() + 0.5,
      ceilAmt() > 0 && liveMax() > 0 ? Math.min(100, (ceilAmt() / liveMax()) * 100) : ceilShare(),
    );

  const fmtAmt = (v: number) => {
    const pre = isUsd() ? '$' : '';
    const suf = isUsd() ? '' : 'C';
    if (v <= 0) return `${pre}0${suf}`;
    if (v >= 1e9) return `${pre}${(v / 1e9).toFixed(2)}B${suf}`;
    if (v >= 1e6) return `${pre}${(v / 1e6).toFixed(2)}M${suf}`;
    if (v >= 1e3) return `${pre}${(v / 1e3).toFixed(1)}K${suf}`;
    return `${pre}${v.toFixed(0)}${suf}`;
  };
  const rangeText = () => (hasRange() ? `${fmtAmt(thrVal())}–${fmtAmt(ceilVal())}` : '—');
  const gamma = () => Math.max(0.25, Math.min(4, at(gammaIdx(), 1)));

  const apply = (pairs: readonly [number, number][]) => {
    const d = def();
    if (!d) return;
    const next = values();
    for (const [idx, v] of pairs) {
      const p = d.params[idx];
      if (!p) continue;
      const clamped = Math.max(p.min, Math.min(p.max, v));
      next[idx] = p.step >= 1 ? Math.round(clamped) : Math.round(clamped * 100) / 100;
    }
    const nextId = studyId(d, next);
    if (nextId === props.rawId || splitList(props.panel.studies).includes(nextId)) return;
    patchPanel(props.panel.id, replaceStudy(props.panel, props.rawId, nextId));
  };

  const roundAmt = (v: number, max: number) => (max >= 1000 ? Math.round(v) : Math.round(v * 100) / 100);
  const lock = (thr: number, ceil: number, edited: 'thr' | 'ceil') => {
    const max = liveMax();
    if (max <= 0) return;
    const hundredths = (v: number) => Math.round(v * 100) / 100;
    const share = (v: number, lo: number, hi: number) => hundredths(Math.max(lo, Math.min(hi, (v / max) * 100)));
    const amount = (v: number) => hundredths(Math.max(0, Math.min(1e15, v)));
    let low = amount(thr);
    let high = amount(ceil);
    if (low >= high) {
      if (edited === 'thr') low = Math.floor(high * 99) / 100;
      else high = amount(low + Math.max(0.01, max * 0.01));
    }
    const shareLow = share(low, 0, 89.99);
    const shareHigh = Math.max(hundredths(Math.min(100, shareLow + 0.01)), share(high, 1, 100));
    apply([
      [2, shareLow],
      [ceilIdx(), shareHigh],
      [thrAmtIdx(), low],
      [ceilAmtIdx(), high],
    ]);
  };

  const setMin = (pos: number) => {
    const max = liveMax();
    if (max > 0) {
      lock(roundAmt((max * pos) / 100, max), ceilVal(), 'thr');
      return;
    }
    if (locked()) return;
    const lo = Math.max(0, Math.min(pos, ceilShare() - 1, 89));
    apply([[2, lo]]);
  };

  const setMax = (pos: number) => {
    const max = liveMax();
    if (max > 0) {
      lock(thrVal(), roundAmt((max * pos) / 100, max), 'ceil');
      return;
    }
    if (locked()) return;
    const hi = Math.max(pos, thrShare() + 1, 1);
    apply([[ceilIdx(), hi]]);
  };

  const setGamma = (v: number) => apply([[gammaIdx(), v]]);

  const reset = () =>
    apply([
      [2, 0],
      [ceilIdx(), ceilDef()],
      [thrAmtIdx(), 0],
      [ceilAmtIdx(), 0],
      [gammaIdx(), 1],
    ]);

  const toggleOpen = () => {
    const next = !open();
    setOpen(next);
    if (next) setPollTick((n) => n + 1);
  };

  return (
    <div
      class="hm-hud"
      classList={{ open: open() }}
      onPointerDown={(e) => e.stopPropagation()}
      onPointerUp={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
      onDblClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.stopPropagation()}
    >
      <button
        type="button"
        class="hm-hud-toggle"
        title={tl('Adjust heatmap contrast (min / max / gamma)')}
        onClick={toggleOpen}
      >
        <span class="hm-hud-tag">{isBook() ? 'OB' : 'LIQ'}</span>
        <span class="num">
          {rangeText()} · γ{gamma().toFixed(2)}
        </span>
      </button>
      <Show when={open()}>
        <div class="hm-hud-body">
          <label class="hm-hud-row">
            <span>{tl('Min')}</span>
            <input
              type="range"
              min="0"
              max="99.5"
              step="0.5"
              value={thrPos()}
              onInput={(e) => setMin(Number(e.currentTarget.value))}
            />
            <b class="num">{hasRange() ? fmtAmt(thrVal()) : '—'}</b>
          </label>
          <label class="hm-hud-row">
            <span>{tl('Max')}</span>
            <input
              type="range"
              min="0.5"
              max="100"
              step="0.5"
              value={ceilPos()}
              onInput={(e) => setMax(Number(e.currentTarget.value))}
            />
            <b class="num">{hasRange() ? fmtAmt(ceilVal()) : '—'}</b>
          </label>
          <label class="hm-hud-row">
            <span>γ</span>
            <input
              type="range"
              min="0.25"
              max="4"
              step="0.05"
              value={gamma()}
              onInput={(e) => setGamma(Number(e.currentTarget.value))}
            />
            <b class="num">{gamma().toFixed(2)}</b>
          </label>
          <button type="button" class="hm-hud-reset" onClick={reset}>
            {tl('Reset')}
          </button>
        </div>
      </Show>
    </div>
  );
}
