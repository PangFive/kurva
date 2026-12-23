/**
 * Options GEX (Gamma Exposure) panel: 100% feature-parity with Muara's
 * `renderGexRailPanel` & `gex-levels.js`, sharing a single source of truth
 * with the active chart's `gex` study & `studyStyles` (`gex.<call|flip|put>.color`).
 */
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from 'solid-js';
import { formatPrice } from '../lib/format';
import { Icon } from '../lib/icons';
import {
  activeGexSources,
  GEX_ASSETS,
  GEX_DEFAULTS,
  gexSettingsFromChart,
  normalizePanelGexSettings,
  resolveGexAsset,
  syncGexToChart,
  type GexSettings,
  type GexSourceKey,
} from '../lib/gex-settings';
import type { GexPanelState } from '../workspace/model';
import { marketOf, patchPanel, targetChart } from '../workspace/store';
import { PanelHeadEnd, PanelHeadStart } from '../workspace/panel-chrome';

interface GexLevelItem {
  kind: 'call' | 'put' | 'flip';
  rank: number;
  price: number;
  gex: number;
}

interface GexResponse {
  ok: boolean;
  asset: string;
  sources: string;
  spot: number | null;
  flip: number | null;
  regime: string;
  netGex: number;
  levels: GexLevelItem[];
  fetchedAt?: number;
}

const SOURCE_META: Record<GexSourceKey, { api: string; label: string; glyph: string }> = {
  derive: { api: 'derive', label: 'Derive', glyph: '--' },
  deribit: { api: 'deribit', label: 'Deribit', glyph: '····' },
  combined: { api: 'derive,deribit', label: 'Gabungan', glyph: '—' },
};

function fmtUsd(v: number): string {
  const a = Math.abs(v);
  const s = v < 0 ? '-' : v > 0 ? '+' : '';
  if (a >= 1e9) return `${s}$${(a / 1e9).toFixed(2)}B`;
  if (a >= 1e6) return `${s}$${(a / 1e6).toFixed(2)}M`;
  if (a >= 1e3) return `${s}$${(a / 1e3).toFixed(1)}K`;
  return `${s}$${a.toFixed(0)}`;
}

function fmtAgo(ts: number | undefined, now: number): string {
  if (!ts) return '';
  const mins = Math.max(0, Math.floor((now - ts) / 60_000));
  if (mins < 1) return 'baru saja';
  return `${mins} menit lalu`;
}

export function GexPanel(props: { panel: GexPanelState }) {
  const [tab, setTab] = createSignal<'levels' | 'settings'>('levels');
  const [results, setResults] = createSignal<Partial<Record<GexSourceKey, GexResponse>>>({});
  const [loading, setLoading] = createSignal(false);
  const [refreshTick, setRefreshTick] = createSignal(0);
  const [now, setNow] = createSignal(Date.now());

  const ageTimer = setInterval(() => setNow(Date.now()), 15_000);
  onCleanup(() => clearInterval(ageTimer));

  const chart = () => targetChart();
  const hasChartOverlay = () => {
    const c = chart();
    return c ? c.studies.split(',').some((s) => s.trim() === 'gex' || s.trim().startsWith('gex:')) : false;
  };

  /** Single source of truth: active chart's GEX study when present, else GexPanelState. */
  const settings = createMemo<GexSettings>(() => {
    const base = normalizePanelGexSettings(props.panel);
    const c = chart();
    return c && hasChartOverlay() ? gexSettingsFromChart(c, base) : base;
  });

  const updateSettings = (patch: Partial<GexSettings>) => {
    const cur = settings();
    const next: GexSettings = {
      ...cur,
      ...patch,
      sources: patch.sources ? { ...cur.sources, ...patch.sources } : cur.sources,
      show: patch.show ? { ...cur.show, ...patch.show } : cur.show,
      colors: patch.colors ? { ...cur.colors, ...patch.colors } : cur.colors,
    };
    patchPanel(props.panel.id, {
      asset: next.asset,
      sources: next.sources,
      show: next.show,
      callCount: next.callCount,
      putCount: next.putCount,
      labelStyle: next.labelStyle,
      lineWidth: next.lineWidth,
      colors: next.colors,
      maxDistPct: next.maxDistPct,
    });
    const c = chart();
    if (c && hasChartOverlay()) syncGexToChart(c, next, false);
  };

  const toggleSource = (key: GexSourceKey) => {
    const s = settings().sources;
    updateSettings({ sources: { ...s, [key]: !s[key] } });
  };

  const toggleOverlay = () => {
    const c = chart();
    if (!c) return;
    const parts = c.studies
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    if (hasChartOverlay()) {
      patchPanel(c.id, { studies: parts.filter((s) => s !== 'gex' && !s.startsWith('gex:')).join(',') });
    } else {
      syncGexToChart(c, settings(), true);
    }
  };

  const resolvedAsset = createMemo(() => resolveGexAsset(settings().asset, marketOf(props.panel)));

  createEffect(() => {
    const s = settings();
    const { api, scale } = resolvedAsset();
    const srcs = activeGexSources(s.sources);
    const cc = s.callCount;
    const pc = s.putCount;
    const _tick = refreshTick();
    if (srcs.length === 0) {
      setResults({});
      return;
    }
    let alive = true;
    const load = () => {
      setLoading(true);
      Promise.all(
        srcs.map((srcKey) =>
          fetch(
            `/api/gex?asset=${encodeURIComponent(api)}&sources=${encodeURIComponent(SOURCE_META[srcKey].api)}&callCount=${cc}&putCount=${pc}&scale=${scale}`,
          )
            .then((r) => (r.ok ? r.json() : null))
            .then((j: GexResponse | null) => [srcKey, j ? { ...j, fetchedAt: Date.now() } : null] as const)
            .catch(() => [srcKey, null] as const),
        ),
      )
        .then((entries) => {
          if (!alive) return;
          const next: Partial<Record<GexSourceKey, GexResponse>> = {};
          for (const [k, v] of entries) {
            if (v) next[k] = v;
          }
          setResults(next);
        })
        .finally(() => alive && setLoading(false));
    };
    load();
    const t = setInterval(load, 25_000);
    onCleanup(() => {
      alive = false;
      clearInterval(t);
    });
  });

  const colorOf = (kind: 'call' | 'flip' | 'put') => settings().colors[kind];

  const filterLevels = (data: GexResponse): GexLevelItem[] => {
    const s = settings();
    const sp = data.spot;
    return data.levels.filter((lv) => {
      if (lv.kind === 'call' && !s.show.call) return false;
      if (lv.kind === 'flip' && !s.show.flip) return false;
      if (lv.kind === 'put' && !s.show.put) return false;
      if (s.maxDistPct > 0 && sp && sp > 0 && Math.abs(lv.price / sp - 1) * 100 > s.maxDistPct) return false;
      return true;
    });
  };

  const distPct = (price: number, spot: number | null) => {
    if (!spot || !Number.isFinite(spot) || spot <= 0) return '';
    const d = ((price - spot) / spot) * 100;
    return `${d >= 0 ? '+' : ''}${d.toFixed(1)}%`;
  };

  const levelLabel = (lvl: GexLevelItem) => {
    if (settings().labelStyle === 'short') {
      return lvl.kind === 'flip' ? 'FLIP' : `${lvl.kind === 'call' ? 'CW' : 'PW'}${lvl.rank}`;
    }
    return lvl.kind === 'flip' ? 'GEX Flip' : `${lvl.kind === 'call' ? 'Call Wall' : 'Put Wall'} ${lvl.rank}`;
  };

  const sourcePills = () => (
    <div class="mx-gex-src-pills">
      <For each={['derive', 'deribit', 'combined'] as const}>
        {(k) => (
          <button
            type="button"
            class="tb mx-gex-src-pill"
            classList={{ on: settings().sources[k] }}
            onClick={() => toggleSource(k)}
          >
            <span>{SOURCE_META[k].label}</span>
            <span class="glyph">{SOURCE_META[k].glyph}</span>
          </button>
        )}
      </For>
    </div>
  );

  return (
    <div class="panelcol mx-gex-panel">
      <div class="mx-gex-head">
        <PanelHeadStart panelId={props.panel.id} />
        <div class="mx-gex-tabs">
          <button class="tb" classList={{ on: tab() === 'levels' }} onClick={() => setTab('levels')}>
            Key Levels
          </button>
          <button class="tb" classList={{ on: tab() === 'settings' }} onClick={() => setTab('settings')}>
            Settings
          </button>
        </div>
        <div class="mx-gex-actions">
          <button
            class="tb"
            onClick={() => setRefreshTick((n) => n + 1)}
            data-tip="Refresh sekarang"
            aria-label="Refresh sekarang"
          >
            <Icon name="reset" size={13} />
          </button>
          <button class="tb" classList={{ on: hasChartOverlay() }} onClick={toggleOverlay} data-tip="Gambar garis GEX di chart aktif">
            {hasChartOverlay() ? 'On chart' : 'Show on chart'}
          </button>
        </div>
        <PanelHeadEnd panelId={props.panel.id} />
      </div>

      <Show
        when={tab() === 'levels'}
        fallback={
          <div class="mx-gex-settings">
            <div class="mx-gex-sec">ASET</div>
            <label class="mx-gex-row">
              <span>Level untuk</span>
              <select class="tb" value={settings().asset} onChange={(e) => updateSettings({ asset: e.currentTarget.value })}>
                <option value="auto">Otomatis — ikuti simbol chart</option>
                <For each={GEX_ASSETS}>{(a) => <option value={a}>{a}</option>}</For>
              </select>
            </label>

            <div class="mx-gex-sec">SUMBER</div>
            {sourcePills()}

            <div class="mx-gex-sec">LEVEL</div>
            <div class="mx-gex-lv-row">
              <label class="mx-gex-lv-l">
                <input type="checkbox" checked={settings().show.call} onChange={(e) => updateSettings({ show: { ...settings().show, call: e.currentTarget.checked } })} />
                <input type="color" class="mx-gex-swatch" value={settings().colors.call} onInput={(e) => updateSettings({ colors: { ...settings().colors, call: e.currentTarget.value } })} />
                <span>Call Wall</span>
              </label>
              <input
                type="number"
                class="box num mx-gex-num"
                min={1}
                max={5}
                value={settings().callCount}
                onChange={(e) => updateSettings({ callCount: Math.max(1, Math.min(5, Number(e.currentTarget.value) || GEX_DEFAULTS.callCount)) })}
              />
            </div>

            <div class="mx-gex-lv-row">
              <label class="mx-gex-lv-l">
                <input type="checkbox" checked={settings().show.flip} onChange={(e) => updateSettings({ show: { ...settings().show, flip: e.currentTarget.checked } })} />
                <input type="color" class="mx-gex-swatch" value={settings().colors.flip} onInput={(e) => updateSettings({ colors: { ...settings().colors, flip: e.currentTarget.value } })} />
                <span>GEX Flip</span>
              </label>
            </div>

            <div class="mx-gex-lv-row">
              <label class="mx-gex-lv-l">
                <input type="checkbox" checked={settings().show.put} onChange={(e) => updateSettings({ show: { ...settings().show, put: e.currentTarget.checked } })} />
                <input type="color" class="mx-gex-swatch" value={settings().colors.put} onInput={(e) => updateSettings({ colors: { ...settings().colors, put: e.currentTarget.value } })} />
                <span>Put Wall</span>
              </label>
              <input
                type="number"
                class="box num mx-gex-num"
                min={1}
                max={5}
                value={settings().putCount}
                onChange={(e) => updateSettings({ putCount: Math.max(1, Math.min(5, Number(e.currentTarget.value) || GEX_DEFAULTS.putCount)) })}
              />
            </div>

            <div class="mx-gex-sec">TAMPILAN</div>
            <label class="mx-gex-row">
              <span>Label</span>
              <select class="tb" value={settings().labelStyle} onChange={(e) => updateSettings({ labelStyle: e.currentTarget.value === 'short' ? 'short' : 'full' })}>
                <option value="full">Call Wall 1 · Derive</option>
                <option value="short">CW1 · DRV (Ringkas)</option>
              </select>
            </label>
            <label class="mx-gex-row">
              <span>Tebal garis</span>
              <select class="tb" value={String(settings().lineWidth)} onChange={(e) => updateSettings({ lineWidth: Math.max(1, Math.min(4, Number(e.currentTarget.value) || 1)) })}>
                <For each={[1, 2, 3, 4]}>{(w) => <option value={String(w)}>{w}</option>}</For>
              </select>
            </label>
            <label class="mx-gex-row">
              <span>Filter jarak % (0 = mati)</span>
              <input
                type="number"
                class="box num mx-gex-num"
                min={0}
                max={100}
                value={settings().maxDistPct}
                onChange={(e) => updateSettings({ maxDistPct: Math.max(0, Math.min(100, Number(e.currentTarget.value) || 0)) })}
              />
            </label>

            <button type="button" class="tb mx-gex-refresh-btn" onClick={() => setRefreshTick((n) => n + 1)}>
              {loading() ? 'Memuat…' : 'Refresh sekarang'}
            </button>
          </div>
        }
      >
        <div class="mx-gex-body">
          <div style={{ padding: '6px 8px 2px' }}>{sourcePills()}</div>
          <Show
            when={activeGexSources(settings().sources).length > 0}
            fallback={<p class="muted" style={{ padding: '12px' }}>Semua sumber GEX dimatikan.</p>}
          >
            <For each={activeGexSources(settings().sources)}>
              {(srcKey) => {
                const data = () => results()[srcKey];
                return (
                  <div class="mx-gex-src-section">
                    <div class="mx-gex-src-hdr">
                      <b>
                        {resolvedAsset().label} · {SOURCE_META[srcKey].label}
                      </b>
                      <span class="muted">{fmtAgo(data()?.fetchedAt, now())}</span>
                    </div>
                    <Show when={data()} fallback={<p class="muted" style={{ padding: '6px 8px' }}>{loading() ? 'Memuat…' : 'Data tidak tersedia.'}</p>}>
                      {(d) => (
                        <>
                          <div class="mx-gex-kpis">
                            <div class="mx-gex-kpi">
                              <span class="k">GEX FLIP</span>
                              <span class="v num" style={{ color: colorOf('flip') }}>
                                {d().flip ? `$${formatPrice(d().flip!, 0)}` : '—'}
                              </span>
                            </div>
                            <div class="mx-gex-kpi">
                              <span class="k">NET GEX</span>
                              <span class="v num" classList={{ bull: d().netGex >= 0, bear: d().netGex < 0 }}>
                                {fmtUsd(d().netGex)}
                              </span>
                            </div>
                            <div class="mx-gex-kpi">
                              <span class="k">REGIME</span>
                              <span class="v" classList={{ bull: d().netGex >= 0, bear: d().netGex < 0 }}>
                                {d().netGex < 0 ? 'SHORT γ' : 'LONG γ'}
                              </span>
                            </div>
                          </div>
                          <div class="mx-gex-list">
                            <div class="mx-gex-list-head">
                              <span>Level</span>
                              <span>Strike</span>
                              <span>Dist</span>
                              <span>GEX</span>
                            </div>
                            <For each={filterLevels(d())}>
                              {(lvl) => (
                                <div class="mx-gex-item">
                                  <span class="tag" style={{ color: colorOf(lvl.kind) }}>
                                    {levelLabel(lvl)}
                                  </span>
                                  <span class="num">${formatPrice(lvl.price, 1)}</span>
                                  <span class="num muted">{distPct(lvl.price, d().spot)}</span>
                                  <span class="num muted">{lvl.kind === 'flip' ? 'Zero' : fmtUsd(lvl.gex)}</span>
                                </div>
                              )}
                            </For>
                          </div>
                        </>
                      )}
                    </Show>
                  </div>
                );
              }}
            </For>
          </Show>
        </div>
      </Show>
    </div>
  );
}
