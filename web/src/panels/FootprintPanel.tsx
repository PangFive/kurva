/**
 * The footprint's signals, stacked imbalance zones and a bar's facts, read
 * from every chart in the workspace that shows a footprint (fp_signals.rs in
 * the engine works them out; this lists them and says them in words).
 *
 * The same move gives different signals on bars of different lengths, so each
 * chart with a footprint is its own set of bars, a chip apiece. A row jumps its
 * chart to the bar: the chart is brought forward and the bar to the middle.
 */
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from 'solid-js';
import { setBarJump } from '../app/ui';
import { call, chartSlot } from '../engine/client';
import type { FootprintFacts, FootprintReport, FootprintSignal, FootprintZone } from '../engine/protocol';
import { formatPrice } from '../lib/format';
import { tl, tlf } from '../lib/i18n';
import { symbolOf } from '../lib/markets';
import { tfLabel, tfMs } from '../lib/timeframes';
import { formatDateTime } from '../lib/timezone';
import { activate, tabsOf, type ChartPanelState, type FootprintPanelState } from '../workspace/model';
import { doc, focusPanel, marketOf, patchPanel, timeframeOf, update } from '../workspace/store';
import './footprint-panel.css';
import { PanelHeadEnd, PanelHeadStart } from '../workspace/panel-chrome';

/** How often the lists are read again: a live bar's signals can change as it trades. */
const POLL_MS = 3_000;

type Kind = FootprintSignal['kind'];
const KINDS: readonly { value: Kind | 'all'; label: string }[] = [
  { value: 'all', label: 'All types' },
  { value: 'absorption', label: 'Absorption' },
  { value: 'trapped', label: 'Trapped traders' },
  { value: 'divergence', label: 'Divergence' },
  { value: 'bardiv', label: 'Bar divergence' },
  { value: 'exhaustion', label: 'Exhaustion' },
];

/** A chart with a footprint: one set of bars. */
interface BarSet {
  id: string;
  label: string;
  barMs: number;
}

/** `11-30 20:34`. */
const when = (ms: number) => formatDateTime(ms).slice(5, 16);

/** `437`, `1.24K`, `$2.5M`: a flow figure as short as it reads. */
function amount(v: number, unit: FootprintReport['unit']): string {
  const a = Math.abs(v);
  const sign = v < 0 ? '-' : '';
  const cash = unit === 'usd' ? '$' : '';
  const s = (n: number, suffix: string) => `${sign}${cash}${n < 10 ? n.toFixed(2) : n < 100 ? n.toFixed(1) : n.toFixed(0)}${suffix}`;
  if (a >= 1e9) return s(a / 1e9, 'B');
  if (a >= 1e6) return s(a / 1e6, 'M');
  if (a >= 1e3) return s(a / 1e3, 'K');
  return `${sign}${cash}${a >= 100 ? a.toFixed(0) : a >= 10 ? a.toFixed(1) : a >= 1 ? a.toFixed(2) : +a.toPrecision(2)}`;
}

const pct = (v: number) => `${Math.round(v * 100)}%`;

/** The badge, title and sentence a signal is listed with. */
function words(s: FootprintSignal, unit: FootprintReport['unit'], barMs: number): { badge: string; title: string; text: string } {
  const amt = amount(s.amount, unit);
  const later = s.back !== null && barMs > 0 ? Math.max(1, Math.round((s.t - s.back) / barMs)) : 1;
  const bars = later === 1 ? tl('1 bar later') : tlf('{0} bars later', later);
  switch (s.kind) {
    case 'absorption':
      return s.bull
        ? { badge: tl('Absorption'), title: tl('Selling absorbed at the low'), text: tlf("{0} of taker selling at the low ({1} of the bar's selling), yet closed near the high, bullish", amt, pct(s.share)) }
        : { badge: tl('Absorption'), title: tl('Buying absorbed at the high'), text: tlf("{0} of taker buying at the high ({1} of the bar's buying), yet closed near the low, bearish", amt, pct(s.share)) };
    case 'exhaustion':
      return s.bull
        ? { badge: tl('Exhaustion'), title: tl('Selling dried up at the low'), text: tlf('A new 10-bar low on only {0} at the bottom row ({1} of an average row). Sellers ran out, bullish', amt, pct(s.share)) }
        : { badge: tl('Exhaustion'), title: tl('Buying dried up at the high'), text: tlf('A new 10-bar high on only {0} at the top row ({1} of an average row). Buyers ran out, bearish', amt, pct(s.share)) };
    case 'bardiv':
      return s.bull
        ? { badge: tl('Bar div'), title: tl('Drop without taker selling'), text: tlf('Closed down on positive Delta (+{0}), bullish', pct(s.share)) }
        : { badge: tl('Bar div'), title: tl('Rise without taker buying'), text: tlf('Closed up on negative Delta ({0}), bearish', `-${pct(-s.share)}`) };
    case 'trapped':
      return s.bull
        ? { badge: tl('Trapped shorts'), title: tl('Failed breakdown'), text: tlf("Broke the 10-bar low on {0} of taker selling at the bottom, then closed above that bar's high {1}. Breakdown sellers trapped, bullish", amt, bars) }
        : { badge: tl('Trapped longs'), title: tl('Failed breakout'), text: tlf("Broke the 10-bar high on {0} of taker buying at the top, then closed below that bar's low {1}. Breakout buyers trapped, bearish", amt, bars) };
    case 'divergence': {
      const back = s.back !== null ? when(s.back) : '';
      return s.bull
        ? { badge: tl('Bull div'), title: tl('Lower low, higher Cumulative Delta'), text: tlf("Lower low than {0}, yet Cumulative Delta rose {1} over the swing. Sellers aren't following through, bullish", back, amount(Math.abs(s.amount), unit)) }
        : { badge: tl('Bear div'), title: tl('Higher high, lower Cumulative Delta'), text: tlf("Higher high than {0}, yet Cumulative Delta fell {1} over the swing. Buyers aren't following through, bearish", back, amount(Math.abs(s.amount), unit)) };
    }
  }
}

export function FootprintPanel(props: { panel: FootprintPanelState }) {
  const tab = () => props.panel.tab;
  const setTab = (t: FootprintPanelState['tab']) => patchPanel(props.panel.id, { tab: t });

  // Every chart showing a footprint, in the order the layout holds them.
  const sets = createMemo<BarSet[]>(() => {
    const charts = Object.values(doc.panels).filter((p): p is ChartPanelState => p.type === 'chart' && p.footprint === true && tabsOf(doc.root, p.id) !== null);
    const markets = new Set(charts.map((p) => marketOf(p)));
    return charts.map((p) => {
      const tf = timeframeOf(p);
      return { id: p.id, label: markets.size > 1 ? `${symbolOf(marketOf(p))} ${tfLabel(tf)}` : tfLabel(tf), barMs: tfMs(tf) };
    });
  });

  const [reports, setReports] = createSignal<Record<string, FootprintReport>>({});
  const read = () => {
    for (const s of sets()) {
      const slot = chartSlot(s.id);
      if (!slot) continue;
      void call('footprintReport', { id: slot })
        .then((r) => setReports((all) => (r ? { ...all, [s.id]: r } : Object.fromEntries(Object.entries(all).filter(([k]) => k !== s.id)))))
        .catch(() => undefined);
    }
  };
  createEffect(() => {
    sets();
    read();
  });
  const timer = setInterval(read, POLL_MS);
  onCleanup(() => clearInterval(timer));

  const [set, setSet] = createSignal<string>('all');
  const [kind, setKind] = createSignal<Kind | 'all'>('all');
  const setOf = (id: string) => sets().find((s) => s.id === id);

  /** Bring a chart forward and its bar to the middle; the bar's facts are what Bar details shows next. */
  const [picked, setPicked] = createSignal<{ chart: string; time: number } | null>(null);
  let seq = 0;
  const jump = (chart: string, time: number) => {
    const group = tabsOf(doc.root, chart);
    if (group && group.active !== chart) update((d) => activate(d, group.id, chart));
    focusPanel(chart);
    setPicked({ chart, time });
    setBarJump({ panelId: chart, time, seq: ++seq });
  };

  const signalRows = createMemo(() => {
    const all = sets().flatMap((s) => (reports()[s.id]?.signals ?? []).map((sig) => ({ sig, set: s, unit: reports()[s.id]!.unit, step: reports()[s.id]!.step })));
    return all.sort((a, b) => b.sig.t - a.sig.t || a.set.barMs - b.set.barMs);
  });
  const typed = createMemo(() => signalRows().filter((r) => kind() === 'all' || r.sig.kind === kind()));
  const shownSignals = createMemo(() => typed().filter((r) => set() === 'all' || r.set.id === set()));
  const countIn = (id: string) => typed().filter((r) => r.set.id === id).length;

  const zoneRows = createMemo(() => {
    const all = sets().flatMap((s) => (reports()[s.id]?.zones ?? []).map((zone) => ({ zone, set: s, step: reports()[s.id]!.step })));
    return all.sort((a, b) => b.zone.t - a.zone.t || a.set.barMs - b.set.barMs);
  });
  const shownZones = createMemo(() => zoneRows().filter((r) => set() === 'all' || r.set.id === set()));
  const zonesIn = (id: string) => zoneRows().filter((r) => r.set.id === id).length;

  /** Digits a price is written with: the row step's, one at least. */
  const digits = (step: number) => Math.min(8, Math.max(1, Math.ceil(-Math.log10(step || 1))));

  const Chips = (p: { count(id: string): number; total: number }) => (
    <div class="fpp-chips">
      <button class="fpp-chip" classList={{ on: set() === 'all' }} onClick={() => setSet('all')}>
        {tl('All')} <span>{p.total}</span>
      </button>
      <For each={sets()}>
        {(s) => (
          <button class="fpp-chip" classList={{ on: set() === s.id }} onClick={() => setSet(s.id)}>
            {s.label} <span>{p.count(s.id)}</span>
          </button>
        )}
      </For>
    </div>
  );

  const names = () => sets().map((s) => s.label).join(', ');

  return (
    <div class="fpp">
      <div class="fpp-top">
        <PanelHeadStart panelId={props.panel.id} />
        <nav class="fpp-tabs" role="tablist">
          <button role="tab" classList={{ on: tab() === 'bar' }} onClick={() => setTab('bar')}>
            {tl('Bar details')}
          </button>
          <button role="tab" classList={{ on: tab() === 'signals' }} onClick={() => setTab('signals')}>
            {tl('Signals')}
          </button>
          <button role="tab" classList={{ on: tab() === 'imbalances' }} onClick={() => setTab('imbalances')}>
            {tl('Imbalances')}
          </button>
        </nav>
        <PanelHeadEnd panelId={props.panel.id} />
      </div>
      <Show when={sets().length > 0} fallback={<div class="fpp-empty">{tl('Turn the footprint on in a chart of this workspace, and its signals, imbalance zones and bars are listed here.')}</div>}>
        <Show when={tab() === 'signals'}>
          <div class="fpp-head">
            <Chips count={countIn} total={typed().length} />
            <select class="fpp-select" value={kind()} onChange={(e) => setKind(e.currentTarget.value as Kind | 'all')}>
              <For each={KINDS}>{(k) => <option value={k.value}>{tl(k.label)}</option>}</For>
            </select>
            <div class="fpp-sum">
              <b>{tlf('{0} signals', shownSignals().length)}</b>:{' '}
              <span class="bull">{tlf('{0} bullish', shownSignals().filter((r) => r.sig.bull).length)}</span>,{' '}
              <span class="bear">{tlf('{0} bearish', shownSignals().filter((r) => !r.sig.bull).length)}</span>
            </div>
            <div class="fpp-note">
              {sets().length > 1
                ? tlf("The same move gives different signals on different bars, so they're computed for each: {0}. Click a signal to switch to its bars and jump to it.", names())
                : tlf('Computed on the footprint bars of {0}. Click a signal to jump to its bar.', names())}
            </div>
          </div>
          <div class="fpp-list">
            <For each={shownSignals()} fallback={<div class="fpp-empty">{tl('No signals on the bars loaded.')}</div>}>
              {(r) => {
                const w = words(r.sig, r.unit, r.set.barMs);
                return (
                  <button class="fpp-row" classList={{ cur: picked()?.chart === r.set.id && picked()?.time === r.sig.t }} onClick={() => jump(r.set.id, r.sig.t)}>
                    <span class="fpp-when">
                      <b>{when(r.sig.t)}</b>
                      <span>{r.set.label}</span>
                    </span>
                    <span class="fpp-badge" classList={{ bull: r.sig.bull, bear: !r.sig.bull }}>
                      {w.badge}
                    </span>
                    <span class="fpp-what">
                      <b>{w.title}</b>
                      <span>
                        {w.text} · {formatPrice(r.sig.price, digits(r.step))}
                      </span>
                    </span>
                  </button>
                );
              }}
            </For>
          </div>
        </Show>
        <Show when={tab() === 'imbalances'}>
          <div class="fpp-head">
            <Chips count={zonesIn} total={zoneRows().length} />
            <div class="fpp-sum">
              <b>{tlf('{0} zones', shownZones().length)}</b>:{' '}
              <span class="bull">{tlf('{0} buying', shownZones().filter((r) => r.zone.buy).length)}</span>,{' '}
              <span class="bear">{tlf('{0} selling', shownZones().filter((r) => !r.zone.buy).length)}</span> · {tlf('{0} still open', shownZones().filter((r) => r.zone.filled === null).length)}
            </div>
            <div class="fpp-note">{tl('Stacked imbalances: rows in a row where one side took three times the other diagonally. A zone stays open until a later bar trades back into it.')}</div>
          </div>
          <div class="fpp-list">
            <For each={shownZones()} fallback={<div class="fpp-empty">{tl('No stacked imbalances on the bars loaded.')}</div>}>
              {(r) => {
                const z: FootprintZone = r.zone;
                const later = z.filled !== null && r.set.barMs > 0 ? Math.max(1, Math.round((z.filled - z.t) / r.set.barMs)) : 0;
                return (
                  <button class="fpp-row" classList={{ cur: picked()?.chart === r.set.id && picked()?.time === z.t }} onClick={() => jump(r.set.id, z.t)}>
                    <span class="fpp-when">
                      <b>{when(z.t)}</b>
                      <span>{r.set.label}</span>
                    </span>
                    <span class="fpp-badge" classList={{ bull: z.buy, bear: !z.buy }}>
                      {z.buy ? tl('Buy stack') : tl('Sell stack')}
                    </span>
                    <span class="fpp-what">
                      <b>{z.buy ? tlf('{0} rows of buying imbalance', z.rows) : tlf('{0} rows of selling imbalance', z.rows)}</b>
                      <span>
                        {formatPrice(z.low, digits(r.step))} – {formatPrice(z.high, digits(r.step))} ·{' '}
                        {z.filled === null ? tl('still open') : later === 1 ? tlf('filled {0}, 1 bar later', when(z.filled)) : tlf('filled {0}, {1} bars later', when(z.filled), later)}
                      </span>
                    </span>
                  </button>
                );
              }}
            </For>
          </div>
        </Show>
        <Show when={tab() === 'bar'}>
          <BarDetails sets={sets()} reports={reports()} picked={picked()} onPick={(chart, time) => setPicked({ chart, time })} digits={digits} />
        </Show>
      </Show>
    </div>
  );
}

/** One bar's facts, as the footprint card lists them: the bar picked from a list, else the latest. */
function BarDetails(props: { sets: BarSet[]; reports: Record<string, FootprintReport>; picked: { chart: string; time: number } | null; onPick(chart: string, time: number): void; digits(step: number): number }) {
  const chart = () => (props.picked && props.sets.some((s) => s.id === props.picked!.chart) ? props.picked.chart : props.sets[0]?.id ?? '');
  const set = () => props.sets.find((s) => s.id === chart());
  const [facts, setFacts] = createSignal<FootprintFacts | null>(null);
  const [latest, setLatest] = createSignal<number | null>(null);
  const time = () => (props.picked && props.picked.chart === chart() ? props.picked.time : latest());

  // The newest bar's time, from the chart's legend-free answer: the facts of "now".
  const readLatest = () => {
    const slot = chartSlot(chart());
    const s = set();
    if (!slot || !s) return;
    const now = Math.floor(Date.now() / s.barMs) * s.barMs;
    // The live bar, else the one before it when the live one has no footprint yet.
    void call('footprintBar', { id: slot, time: now })
      .then((f) => (f ? setLatest(now) : call('footprintBar', { id: slot, time: now - s.barMs }).then((g) => setLatest(g ? now - s.barMs : null))))
      .catch(() => undefined);
  };
  const readFacts = () => {
    const slot = chartSlot(chart());
    const t = time();
    if (!slot || t === null) return setFacts(null);
    void call('footprintBar', { id: slot, time: t })
      .then(setFacts)
      .catch(() => setFacts(null));
  };
  createEffect(() => {
    chart();
    readLatest();
  });
  createEffect(() => {
    time();
    readFacts();
  });
  const timer = setInterval(() => {
    readLatest();
    readFacts();
  }, POLL_MS);
  onCleanup(() => clearInterval(timer));

  const step = (by: number) => {
    const t = time();
    const s = set();
    if (t !== null && s) props.onPick(chart(), t + by * s.barMs);
  };
  const unit = () => props.reports[chart()]?.unit ?? 'coin';
  const d = () => props.digits(props.reports[chart()]?.step ?? 1);
  const f = () => facts();
  return (
    <div class="fpp-bar">
      <Show when={props.sets.length > 1}>
        <div class="fpp-chips">
          <For each={props.sets}>
            {(s) => (
              <button class="fpp-chip" classList={{ on: chart() === s.id }} onClick={() => props.onPick(s.id, latest() ?? Date.now())}>
                {s.label}
              </button>
            )}
          </For>
        </div>
      </Show>
      <div class="fpp-bar-head">
        <button class="fpp-step" aria-label={tl('Previous bar')} onClick={() => step(-1)}>
          ‹
        </button>
        <b>
          {f()?.latest ? tl('Latest bar') : tl('Bar')} · {time() !== null ? when(time()!) : '—'}
        </b>
        <button class="fpp-step" aria-label={tl('Next bar')} onClick={() => step(1)}>
          ›
        </button>
      </div>
      <Show when={f()} fallback={<div class="fpp-empty">{tl('No footprint for this bar.')}</div>}>
        {(x) => (
          <dl class="fpp-facts num">
            <dt>{tl('Volume')}</dt>
            <dd>{amount(x().volume, unit())}</dd>
            <dt>{tl('Delta')}</dt>
            <dd classList={{ bull: x().delta > 0, bear: x().delta < 0 }}>
              {x().delta > 0 ? '+' : ''}
              {amount(x().delta, unit())} · {x().volume ? ((x().delta / x().volume) * 100).toFixed(0) : 0}%
            </dd>
            <dt>{tl('Taker buy / sell')}</dt>
            <dd>
              {amount(x().buy, unit())} / {amount(x().sell, unit())}
            </dd>
            <dt>{tl('Trades · avg')}</dt>
            <dd>{x().trades > 0 ? `${amount(x().trades, 'trades')} · ${amount(x().avg, 'coin')}` : '—'}</dd>
            <dt>{tl('POC')}</dt>
            <dd>{formatPrice(x().poc, d())}</dd>
            <dt>{tl('Value area')}</dt>
            <dd>
              {formatPrice(x().vaLow, d())} – {formatPrice(x().vaHigh, d())}
            </dd>
            <dt>{tl('Imbalance buy · sell')}</dt>
            <dd>
              {x().buyImbalances} · {x().sellImbalances}
            </dd>
            <dt>{tl('Large-trade cells')}</dt>
            <dd>{x().bigCells}</dd>
            <dt>{tl('Unfinished auction')}</dt>
            <dd>{[x().unfinishedTop ? tl('Top') : '', x().unfinishedBottom ? tl('Bottom') : ''].filter(Boolean).join(' · ') || tl('None')}</dd>
            <Show when={x().open !== null}>
              <dt>{tl('Open · close')}</dt>
              <dd>
                {formatPrice(x().open, d())} · {formatPrice(x().close, d())}
              </dd>
              <dt>{tl('High · low')}</dt>
              <dd>
                {formatPrice(x().high, d())} · {formatPrice(x().low, d())}
              </dd>
            </Show>
          </dl>
        )}
      </Show>
    </div>
  );
}
