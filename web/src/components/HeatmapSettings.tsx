import { createEffect, createResource, createSignal, For, onCleanup, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { call } from '../engine/client';
import type { BookSource } from '../engine/feeds';
import type { HeatmapStats, StudyParam } from '../engine/protocol';
import { bookHistoryLabel } from '../lib/book-depth-stream';
import { Icon } from '../lib/icons';
import { tl, tlf } from '../lib/i18n';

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

/** A word the catalog holds under a longer key, where the short one means something else there. */
const level = (key: string, english: string): string => {
  const said = tl(key);
  return said === key ? english : said;
};

export function HeatmapSettings(props: {
  kind: 'bookheat' | 'liqheat';
  panelId: string;
  params: readonly StudyParam[];
  values: number[];
  onSet(index: number, value: number): void;
  onSetMany?(pairs: readonly [number, number][]): void;
  /** Quick-panel layout: the very same controls and order, tighter, notes hidden. */
  compact?: boolean;
}) {
  const isBook = () => props.kind === 'bookheat';
  const val = (idx: number, def = 0) => props.values[idx] ?? props.params[idx]?.default ?? def;
  const set = (idx: number, v: number) => props.onSet(idx, v);
  const setMany = (pairs: readonly [number, number][]) => {
    if (props.onSetMany) props.onSetMany(pairs);
    else for (const [i, v] of pairs) props.onSet(i, v);
  };

  const screenIdx = () => (isBook() ? 10 : 9);
  const gammaIdx = () => (isBook() ? 24 : 16);
  const gammaVal = () => Math.max(0.25, Math.min(4.0, val(gammaIdx(), 1.0)));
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
  const bookSourceText = () => {
    // The worker adds `source` to the liquidity heatmap's stats.
    const source = (stats() as (HeatmapStats & { source?: BookSource }) | null | undefined)?.source;
    return isBook() && source && !isLoading() && !unitMismatch() ? tl(bookHistoryLabel(source, wantMode() === 'agg')) : '';
  };
  createEffect(() => {
    const s = stats();
    const needsWait = isBook() ? (!s || s.max <= 0 || isLoading() || unitMismatch()) : (!s || s.max <= 0);
    // The quick panel stays open beside a moving chart: once settled it keeps following the data, slowly.
    if (!needsWait && !props.compact) return;
    const timer = window.setTimeout(() => setPollTick((n) => n + 1), needsWait ? 220 : 2500);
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

  // A handle is locked to the amount it was set at (0 = none, go by the share of the maximum).
  const thrAmtIdx = () => (isBook() ? 18 : 14);
  const ceilAmtIdx = () => thrAmtIdx() + 1;
  const ceilDefault = () => (isBook() ? 20 : 70);
  const thrAmt = () => val(thrAmtIdx(), 0);
  const ceilAmt = () => val(ceilAmtIdx(), 0);
  const locked = () => thrAmt() > 0 || ceilAmt() > 0;
  const thrShare = () => Math.min(89.99, Math.max(0, val(2, 0)));
  const ceilShare = () => Math.min(100, Math.max(thrShare() + 0.01, val(ceilingIdx(), ceilDefault())));
  /** The maximum the chart reports; 0 where `dataMax` is only a stand-in, which no amount may be taken from. */
  const liveMax = () => (isLoading() || unitMismatch() ? 0 : Math.max(0, stats()?.max ?? 0));
  /** Where a handle stands: its amount against today's maximum, else its share. */
  const place = (amount: number, share: number) => (amount > 0 && liveMax() > 0 ? Math.min(100, (amount / liveMax()) * 100) : share);
  const thrPct = () => place(thrAmt(), thrShare());
  const ceilPct = () => Math.max(thrPct(), place(ceilAmt(), ceilShare()));
  const thrAbs = () => (thrAmt() > 0 ? thrAmt() : Math.round((dataMax() * thrShare()) / 100));
  const ceilAbs = () => (ceilAmt() > 0 ? ceilAmt() : Math.round((dataMax() * ceilShare()) / 100));
  const thrText = () => (isLoading() ? tl('Loading…') : fmtMetric(thrAbs()));
  const ceilText = () => (isLoading() ? tl('Loading…') : fmtMetric(ceilAbs()));
  const maxText = () => (isLoading() ? tl('Loading…') : fmtMetric(dataMax()));
  const thrNow = () => (thrAmt() > 0 ? thrAmt() : (liveMax() * thrShare()) / 100);
  const ceilNow = () => (ceilAmt() > 0 ? ceilAmt() : (liveMax() * ceilShare()) / 100);
  /**
   * Writes both amounts, and beside them their shares of today's maximum. The threshold is always stored under the
   * ceiling: the side being edited is the one that gives way. Returns what was stored.
   */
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
    setMany([
      [2, shareLow],
      [ceilingIdx(), shareHigh],
      [thrAmtIdx(), low],
      [ceilAmtIdx(), high],
    ]);
    return { thr: low, ceil: high };
  };
  // While typing, a number on the wrong side of the other handle is left unwritten; on commit it is clamped.
  const setAbsThreshold = (raw: string, commit = false) => {
    const v = Number(raw);
    if (raw.trim() === '' || !Number.isFinite(v) || liveMax() <= 0) return;
    const ceil = ceilNow();
    if (!commit && v >= ceil) return;
    return lock(v, ceil, 'thr')?.thr;
  };
  const setAbsCeiling = (raw: string, commit = false) => {
    const v = Number(raw);
    if (!(v > 0) || !Number.isFinite(v) || liveMax() <= 0) return;
    const thr = thrNow();
    if (!commit && v <= thr) return;
    return lock(thr, v, 'ceil')?.ceil;
  };
  const roundAmt = (v: number, max: number) => (max >= 1000 ? Math.round(v) : Math.round(v * 100) / 100);
  const preset = (thr: number, ceil: number) => {
    const max = liveMax();
    if (max > 0) lock(roundAmt((max * thr) / 100, max), roundAmt((max * ceil) / 100, max), 'ceil');
    else if (!locked()) setMany([[2, thr], [ceilingIdx(), ceil]]);
  };
  /** Another unit or set of venues: an amount taken from the old data means nothing there, so both go and the shares stay. */
  const setSource = (idx: number, v: number) => {
    if (Math.round(val(idx, 0)) !== v) setMany([[idx, v], [thrAmtIdx(), 0], [ceilAmtIdx(), 0]]);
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

  const [dragging, setDragging] = createSignal<'thr' | 'ceil' | null>(null);
  let trackEl: HTMLDivElement | undefined;
  let endActiveDrag: (() => void) | undefined;
  onCleanup(() => endActiveDrag?.());

  const startDrag = (e: PointerEvent) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    const track = trackEl;
    if (!track) return;
    endActiveDrag?.();
    e.preventDefault();
    e.stopPropagation();
    const captureEl = e.currentTarget as HTMLElement;
    try {
      captureEl.setPointerCapture(e.pointerId);
    } catch {
      // synthetic pointer event
    }
    const rect = track.getBoundingClientRect();
    const posAt = (clientX: number) =>
      Math.max(0, Math.min(100, ((clientX - rect.left) / Math.max(1, rect.width)) * 100));
    const startPos = posAt(e.clientX);
    const tp0 = thrPct();
    const cp0 = ceilPct();
    const dt = Math.abs(startPos - tp0);
    const dc = Math.abs(startPos - cp0);
    const touchSlop = e.pointerType === 'touch' ? 9 : 5;
    const ambiguous = Math.abs(cp0 - tp0) <= touchSlop && dt <= touchSlop && dc <= touchSlop;
    let which: 'thr' | 'ceil' = dt < dc ? 'thr' : dc < dt ? 'ceil' : startPos <= tp0 ? 'thr' : 'ceil';
    let resolved = !ambiguous;
    const max0 = liveMax();
    let anchorThr = thrNow();
    let anchorCeil = ceilNow();
    let baseThr = Math.max(0, Math.min(89, Math.round(tp0)));
    let baseCeil = Math.max(baseThr + 1, Math.min(100, Math.round(cp0)));
    setDragging(which);

    const apply = (clientX: number) => {
      const pos = posAt(clientX);
      if (max0 > 0) {
        const amt = roundAmt((max0 * pos) / 100, max0);
        const stored = which === 'thr'
          ? lock(amt, anchorCeil, 'thr')
          : lock(anchorThr, amt, 'ceil');
        if (stored) {
          anchorThr = stored.thr;
          anchorCeil = stored.ceil;
        }
        return;
      }
      if (locked()) return;
      const pct = Math.round(pos);
      if (which === 'thr') {
        const nextThr = Math.max(0, Math.min(pct, baseCeil - 1, 89));
        baseThr = nextThr;
        set(2, nextThr);
      } else {
        const nextCeil = Math.max(baseThr + 1, Math.min(100, Math.max(pct, 1)));
        baseCeil = nextCeil;
        set(ceilingIdx(), nextCeil);
      }
    };

    // Tapping away from both handles jumps the nearest handle; touching near a handle moves smoothly on drag.
    const nearHandle = Math.min(dt, dc) <= touchSlop;
    let moved = !nearHandle;
    if (moved) apply(e.clientX);

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== e.pointerId) return;
      ev.preventDefault();
      const dx = ev.clientX - e.clientX;
      if (!resolved && Math.abs(dx) >= 2) {
        which = dx > 0 ? 'ceil' : 'thr';
        resolved = true;
        setDragging(which);
      }
      if (!moved && Math.abs(dx) >= 2) moved = true;
      if (moved) apply(ev.clientX);
    };
    const detach = () => {
      endActiveDrag = undefined;
      setDragging(null);
      try {
        if (captureEl.hasPointerCapture(e.pointerId)) captureEl.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', cleanup);
      window.removeEventListener('pointercancel', cleanup);
      captureEl.removeEventListener('lostpointercapture', cleanup);
    };
    const cleanup = (ev: PointerEvent) => {
      if (ev.pointerId !== e.pointerId) return;
      detach();
    };
    endActiveDrag = detach;
    window.addEventListener('pointermove', onMove, { passive: false });
    window.addEventListener('pointerup', cleanup);
    window.addEventListener('pointercancel', cleanup);
    captureEl.addEventListener('lostpointercapture', cleanup);
  };

  const heatmapOn = () => Math.round(val(7, 0)) !== 2;
  /** The edge profile is drawn: its pane on, and Show not on Heatmap alone. */
  const profileShown = () => val(3, 1) !== 0 && Math.round(val(7, 0)) !== 1;
  const [palOpen, setPalOpen] = createSignal(false);
  const [palPos, setPalPos] = createSignal<{ left: number; top: number; width: number; maxH: number }>({ left: 0, top: 0, width: 210, maxH: 320 });
  let palBtnEl: HTMLButtonElement | undefined;
  let palMenuEl: HTMLDivElement | undefined;
  const paletteInfo = () => PALETTE_DOTS[Math.round(val(0, 0))] ?? PALETTE_DOTS[0]!;

  const placePal = () => {
    if (!palBtnEl) return;
    const r = palBtnEl.getBoundingClientRect();
    const w = Math.max(210, r.width);
    const left = Math.max(8, Math.min(r.left, window.innerWidth - w - 8));
    const below = window.innerHeight - r.bottom - 12;
    const above = r.top - 12;
    const estH = 320;
    if (below >= Math.min(estH, 200) || below >= above) {
      setPalPos({ left, top: r.bottom + 4, width: w, maxH: Math.max(120, Math.min(340, below)) });
    } else {
      const maxH = Math.max(120, Math.min(340, above));
      setPalPos({ left, top: r.top - 4 - maxH, width: w, maxH });
    }
  };

  createEffect(() => {
    if (!palOpen()) return;
    placePal();
    const onDown = (e: PointerEvent) => {
      const t = e.target as Node | null;
      if (t && (palBtnEl?.contains(t) || palMenuEl?.contains(t))) return;
      setPalOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        setPalOpen(false);
      }
    };
    const onScrollOrResize = () => placePal();
    window.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('resize', onScrollOrResize);
    window.addEventListener('scroll', onScrollOrResize, true);
    onCleanup(() => {
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('resize', onScrollOrResize);
      window.removeEventListener('scroll', onScrollOrResize, true);
    });
  });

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
        out.push({ ticks: m, label: tlf('{0} ticks', m) });
      }
    }
    return out;
  };

  const profileStatus = () => {
    const s = stats();
    if (!s) return '';
    if (s.profileLive) {
      const pct = s.liveReach && s.liveReach > 0 ? ` · ±${(s.liveReach * 100).toFixed(1)}%` : '';
      return `${tl('Live book')}${pct}`;
    }
    return s.feedStep && s.feedStep > 0 ? `${tl('Heatmap')} · ${fmtStep(s.feedStep)}` : tl('Heatmap');
  };

  return (
    <div class="hm-set" classList={{ 'hm-compact': props.compact }}>
      <Show when={isBook()}>
        <div class="hm-row">
          <span class="hm-lbl">{tl('Exchanges')}</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(8, 0)) === 0 }} onClick={() => setSource(8, 0)}>{tl('Single')}</button>
            <button type="button" classList={{ active: Math.round(val(8, 0)) === 1 }} onClick={() => setSource(8, 1)}>{tl('Aggregated')}</button>
          </div>
        </div>
        <div class="hm-row">
          <span class="hm-lbl">{tl('Unit')}</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(9, 0)) === 0 }} onClick={() => setSource(9, 0)}>USD</button>
            <button type="button" classList={{ active: Math.round(val(9, 0)) === 1 }} onClick={() => setSource(9, 1)}>COIN</button>
          </div>
        </div>
        <Show when={bookSourceText()}>
          {(txt) => (
            <div class="hm-row">
              <span class="hm-lbl">{tl('Book source')}</span>
              <span class="hm-meta">{txt()}</span>
            </div>
          )}
        </Show>
      </Show>

      <Show when={!isBook()}>
        <div class="hm-row">
          <span class="hm-lbl">{tl('Model')}</span>
          <div class="hm-seg">
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 1 }} onClick={() => set(4, 1)}>{tl('Model 1')}</button>
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 2 }} onClick={() => set(4, 2)}>{tl('Model 2')}</button>
            <button type="button" classList={{ active: Math.round(val(4, 1)) === 3 }} onClick={() => set(4, 3)}>{tl('Model 3')}</button>
          </div>
        </div>
      </Show>

      <div class="hm-row">
        <span class="hm-lbl">{tl('Appearance')}</span>
        <div class="hm-pal-box">
          <button
            ref={palBtnEl}
            type="button"
            class="hm-pal-wrap"
            aria-label={tl('Appearance')}
            aria-expanded={palOpen()}
            onClick={() => {
              if (!palOpen()) placePal();
              setPalOpen((v) => !v);
            }}
          >
            <span class="hm-dots">
              <i style={{ background: paletteInfo().dots[0] }} />
              <i style={{ background: paletteInfo().dots[1] }} />
              <i style={{ background: paletteInfo().dots[2] }} />
            </span>
            <span class="hm-pal-name">{paletteInfo().name}</span>
            <span class="hm-pal-chev"><Icon name={palOpen() ? 'up' : 'down'} size={13} /></span>
          </button>
          <Show when={palOpen()}>
            <Portal>
              <div
                ref={palMenuEl}
                class="hm-pal-menu hm-pal-float"
                role="listbox"
                aria-label={tl('Appearance')}
                style={{ left: `${palPos().left}px`, top: `${palPos().top}px`, width: `${palPos().width}px`, 'max-height': `${palPos().maxH}px` }}
                onPointerDown={(e) => e.stopPropagation()}
              >
                <div class="hm-pal-sec">{tl('One colour')}</div>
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
                <div class="hm-pal-sec">{tl('Two colours (bids / asks)')}</div>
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
            </Portal>
          </Show>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head">
          <span>{tl('Sensitivity')}</span>
          <button type="button" class="hm-link" onClick={() => setMany([[2, 0], [ceilingIdx(), ceilDefault()], [thrAmtIdx(), 0], [ceilAmtIdx(), 0], [gammaIdx(), 1]])}>{tl('Reset')}</button>
        </div>
        <div class="hm-hist-wrap">
          <div class="hm-hist-slider" on:pointerdown={startDrag} role="group" aria-label={tl('Sensitivity')}>
            <div class="hm-hist-bars">
              <For each={bins()}>{(h) => <span class="hm-hist-bar" style={{ height: `${h}%` }} />}</For>
            </div>
            <div class="hm-hist-track" ref={trackEl} style={{ background: paletteInfo().grad }}>
              <div class="hm-thumb" classList={{ dragging: dragging() === 'thr' }} style={{ left: `${thrPct()}%` }} title="Threshold" />
              <div class="hm-thumb" classList={{ dragging: dragging() === 'ceil' }} style={{ left: `${ceilPct()}%` }} title="Ceiling" />
            </div>
          </div>
          <div class="hm-hist-vals" ref={valsEl}>
            <span ref={thrLblEl} style={{ left: lblPos().thr }}>{thrText()}</span>
            <span ref={ceilLblEl} style={{ left: lblPos().ceil }}>{ceilText()}</span>
          </div>
          <div class="hm-hist-hint">{tl('Threshold · drag to adjust · Ceiling')}</div>
        </div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: thrPct() <= 0.5 && ceilPct() <= 22 }} onClick={() => preset(0, 20)}>{level('High sensitivity', 'High')}</button>
          <button type="button" classList={{ active: thrPct() >= 2 && thrPct() <= 6 && ceilPct() >= 30 && ceilPct() <= 45 }} onClick={() => preset(4, 38)}>{level('Medium sensitivity', 'Medium')}</button>
          <button type="button" classList={{ active: thrPct() >= 10 && ceilPct() >= 60 }} onClick={() => preset(12, 70)}>{level('Low sensitivity', 'Low')}</button>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>{tl('Intensity')}</span></div>
        <div class="hm-grid2">
          <label class="hm-field">
            <span>{tl('Threshold')}</span>
            <input
              type="number"
              value={isLoading() ? '' : thrAbs()}
              placeholder={isLoading() ? tl('Loading…') : undefined}
              disabled={isLoading()}
              onInput={(e) => setAbsThreshold(e.currentTarget.value)}
              onChange={(e) => {
                // A clamp that lands on the amount already stored changes no signal, so the box is rewritten here.
                const stored = setAbsThreshold(e.currentTarget.value, true);
                if (stored !== undefined) e.currentTarget.value = String(stored);
              }}
            />
          </label>
          <label class="hm-field">
            <span>{tl('Ceiling')}</span>
            <input
              type="number"
              value={isLoading() ? '' : ceilAbs()}
              placeholder={isLoading() ? tl('Loading…') : undefined}
              disabled={isLoading()}
              onInput={(e) => setAbsCeiling(e.currentTarget.value)}
              onChange={(e) => {
                const stored = setAbsCeiling(e.currentTarget.value, true);
                if (stored !== undefined) e.currentTarget.value = String(stored);
              }}
            />
          </label>
          <div class="hm-field ro">
            <span>{tl('Data minimum')}</span>
            <div class="hm-ro">{fmtMetric(0)}</div>
          </div>
          <div class="hm-field ro">
            <span>{tl('Data maximum')}</span>
            <div class="hm-ro">{maxText()}</div>
          </div>
        </div>

        <div class="hm-gamma-row">
          <span class="hm-lbl">{tl('Gamma')}</span>
          <input
            type="range"
            class="hm-gamma-slider"
            min="0.25"
            max="4"
            step="0.05"
            value={gammaVal()}
            onInput={(e) => set(gammaIdx(), Number(e.currentTarget.value))}
          />
          <span class="hm-meta">{gammaVal().toFixed(2)}</span>
        </div>
        <div class="hm-toggle-row">
          <div>
            <div class="hm-toggle-title">{tl('Screen range only')}</div>
            <div class="hm-toggle-sub">{tl('The data maximum is the largest value on screen and follows panning and zooming')}</div>
          </div>
          <input type="checkbox" class="hm-switch" checked={val(screenIdx(), 0) !== 0} onChange={(e) => set(screenIdx(), e.currentTarget.checked ? 1 : 0)} />
        </div>
        <p class="hm-note">{tl('Orders below the threshold are hidden; orders at the ceiling get the brightest colour. Changing either switches to custom.')}</p>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>{tl('Show')}</span></div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 1 }} onClick={() => set(7, 1)}>{tl('Heatmap')}</button>
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 2 }} onClick={() => setMany([[7, 2], [magIdx(), 0]])}>{isBook() ? tl('Profile') : tl('Map')}</button>
          <button type="button" classList={{ active: Math.round(val(7, 0)) === 0 }} onClick={() => set(7, 0)}>{tl('Both')}</button>
        </div>
        <button type="button" class="hm-full-btn" classList={{ active: val(3, 1) !== 0 }} onClick={() => set(3, val(3, 1) !== 0 ? 0 : 1)}>
          {tl('Profile pane')}
        </button>
      </div>

      <Show when={isBook()}>
        <div class="hm-sec">
          <div class="hm-sec-head"><span>{tl('Book side')}</span></div>
          <div class="hm-seg four">
            <button type="button" classList={{ active: Math.round(val(20, 0)) === 0 }} onClick={() => set(20, 0)}>{tl('Both')}</button>
            <button type="button" classList={{ active: Math.round(val(20, 0)) === 1 }} onClick={() => set(20, 1)}>{tl('Split')}</button>
            <button type="button" classList={{ active: Math.round(val(20, 0)) === 2 }} onClick={() => set(20, 2)}>{tl('Bids only')}</button>
            <button type="button" classList={{ active: Math.round(val(20, 0)) === 3 }} onClick={() => set(20, 3)}>{tl('Asks only')}</button>
          </div>
        </div>
      </Show>

      <Show when={isBook()}>
        <div class="hm-sec">
          <div class="hm-sec-head">
            <span>{tl('Profile price grid')}</span>
            <Show when={profileStatus()}>{(txt) => <span class="hm-meta">{txt()}</span>}</Show>
          </div>
          <div class="hm-row">
            <span class="hm-lbl">{tl('Source')}</span>
            <div class="hm-seg three hm-src-seg">
              <button type="button" classList={{ active: wantProfileSrc() === 0 }} onClick={() => set(16, 0)}>{tl('Auto')}</button>
              <button type="button" classList={{ active: wantProfileSrc() === 1 }} onClick={() => set(16, 1)}>{tl('Live book')}</button>
              <button type="button" classList={{ active: wantProfileSrc() === 2 }} onClick={() => set(16, 2)}>{tl('Heatmap')}</button>
            </div>
          </div>
          <div class="hm-row">
            <span class="hm-lbl">{tl('Price grid')}</span>
            <select
              class="hm-select"
              aria-label={tl('Profile price grid')}
              value={String(wantProfileGrid())}
              onChange={(e) => set(17, Number(e.currentTarget.value) || 0)}
            >
              <option value="0">
                {stats()?.profileStep ? tlf('Auto ({0})', fmtStep(stats()!.profileStep!)) : tl('Auto')}
              </option>
              <For each={gridOptions()}>{(opt) => <option value={String(opt.ticks)}>{opt.label}</option>}</For>
            </select>
          </div>
          <p class="hm-note">{tl('Auto uses the live order book when it covers ≥3% of price for finer bars on altcoins, and falls back to the heatmap feed otherwise.')}</p>
        </div>
      </Show>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>{tl('Display options')}</span></div>
        <div class="hm-seg three">
          <button type="button" classList={{ active: val(valuesIdx(), 0) !== 0 }} onClick={() => set(valuesIdx(), val(valuesIdx(), 0) !== 0 ? 0 : 1)}>{isBook() ? tl('Sizes in cells') : tl('Values')}</button>
          <button type="button" classList={{ active: val(cellValsIdx(), 1) !== 0 }} onClick={() => set(cellValsIdx(), val(cellValsIdx(), 1) !== 0 ? 0 : 1)}>{tl('Cell values')}</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && val(magIdx(), 1) !== 0 }} onClick={() => heatmapOn() && set(magIdx(), val(magIdx(), 1) !== 0 ? 0 : 1)}>{tl('Magnifier')}</button>
        </div>
        <Show when={isBook()}>
          <div class="hm-seg three">
            <button type="button" disabled={!profileShown()} classList={{ active: profileShown() && val(21, 0) !== 0 }} onClick={() => set(21, val(21, 0) !== 0 ? 0 : 1)}>{tl('Depth curve')}</button>
            <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && val(22, 1) !== 0 }} onClick={() => set(22, val(22, 1) !== 0 ? 0 : 1)}>{tl('Live tape')}</button>
            <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && val(23, 0) !== 0 }} onClick={() => set(23, val(23, 0) !== 0 ? 0 : 1)}>{tl('Extend right')}</button>
          </div>
        </Show>
      </div>

      <div class="hm-sec">
        <div class="hm-sec-head"><span>{tl('Magnifier size')}</span></div>
        <div class="hm-seg four">
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 0 }} onClick={() => set(magSizeIdx(), 0)}>{tl('Small')}</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 1 }} onClick={() => set(magSizeIdx(), 1)}>{tl('Medium')}</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 2 }} onClick={() => set(magSizeIdx(), 2)}>{tl('Large')}</button>
          <button type="button" disabled={!heatmapOn()} classList={{ active: heatmapOn() && Math.round(val(magSizeIdx(), 1)) === 3 }} onClick={() => set(magSizeIdx(), 3)}>{tl('Extra large')}</button>
        </div>
      </div>

      <div class="hm-sec">
        <div class="hm-row">
          <span class="hm-lbl">{tl('Opacity (%)')}</span>
          <input class="hm-num" type="number" min={10} max={100} value={Math.round(val(1, 80))} onChange={(e) => set(1, Math.max(10, Math.min(100, Number(e.currentTarget.value) || 80)))} />
        </div>
        <Show when={isBook()}>
          <div class="hm-row">
            <span class="hm-lbl">{tl('Wall tags')}</span>
            <div class="hm-seg">
              <button type="button" classList={{ active: Math.round(val(4, 0)) === 0 }} onClick={() => set(4, 0)}>{tl('Off')}</button>
              <button type="button" classList={{ active: Math.round(val(4, 0)) === 1 }} onClick={() => set(4, 1)}>{tl('On')}</button>
            </div>
          </div>
        </Show>
      </div>
    </div>
  );
}
