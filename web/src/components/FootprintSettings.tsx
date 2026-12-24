/**
 * Full Footprint settings dialog (Inputs, Style, Visibility) with Legend
 * defaults, instant live updates to the Rust engine, and Restore default.
 */
import { createSignal, For, Show } from 'solid-js';
import { IndicatorDialog, Row, Segmented, Switch, VisibilitySection } from './IndicatorDialog';
import { FOOTPRINT_MODES, type ChartPanelState } from '../workspace/model';
import { doc, patchPanel } from '../workspace/store';
import { CHART_THEME } from '../lib/theme';
import { tl } from '../lib/i18n';

export interface FootprintCfg {
  unit: 'coin' | 'usd' | 'trades';
  shading: 'delta' | 'vol';
  rowMerge: number; // 0=auto, 1,2,5,10,20,50,100
  labels: boolean;
  candle: boolean;
  poc: boolean;
  vaPct: number;
  imb: boolean;
  imbRatio: number; // 110..1000
  imbMin: number;
  stack: number; // 2..5
  zones: boolean;
  unfin: boolean;
  pocMig: boolean;
  large: boolean;
  cumDelta: boolean;
  trades: boolean;
  avg: boolean;
  bsRatio: boolean;
  opacity: number; // 0..100
  buyColor: string;
  sellColor: string;
  fontColor: string;
  cardSize: 'sm' | 'md' | 'lg' | 'xl';
  intervals: string; // comma-separated visible intervals, empty = all
}

export const DEFAULT_FOOTPRINT_CFG: FootprintCfg = {
  unit: 'coin',
  shading: 'delta',
  rowMerge: 0,
  labels: true,
  candle: true,
  poc: true,
  vaPct: 70,
  imb: true,
  imbRatio: 300,
  imbMin: 0,
  stack: 3,
  zones: true,
  unfin: true,
  pocMig: false,
  large: false,
  cumDelta: true,
  trades: false,
  avg: false,
  bsRatio: false,
  opacity: 100,
  buyColor: '',
  sellColor: '',
  fontColor: '#ffffff9d',
  cardSize: 'md',
  intervals: '1m,3m,5m,15m,30m,1h,2h,4h,6h,8h,12h,1d,1w',
};

const ALL_INTERVALS = ['1m', '3m', '5m', '15m', '30m', '1h', '2h', '4h', '6h', '8h', '12h', '1d', '1w'];

/** The signals and their switches, in the reference's order; bar divergence starts off. */
const SIGNAL_KINDS = [
  { bit: 1, label: 'Absorption' },
  { bit: 2, label: 'Trapped traders' },
  { bit: 4, label: 'Divergence' },
  { bit: 8, label: 'Bar divergence' },
  { bit: 16, label: 'Exhaustion' },
] as const;
export const DEFAULT_SIGNAL_KINDS = 1 | 2 | 4 | 16;

export function parseFootprintCfg(raw?: string, unitFallback?: string): FootprintCfg {
  const d = { ...DEFAULT_FOOTPRINT_CFG };
  if (unitFallback === 'usd') d.unit = 'usd';
  else if (unitFallback === 'trades') d.unit = 'trades';
  if (!raw) return d;
  const p = raw.split(';');
  const flag = (i: number, def: boolean) => (p[i] !== undefined && p[i] !== '' ? p[i] !== '0' : def);
  const num = (i: number, def: number) => {
    const n = Number(p[i]);
    return Number.isFinite(n) ? n : def;
  };
  return {
    unit: p[0] === 'usd' ? 'usd' : p[0] === 'trades' ? 'trades' : 'coin',
    shading: p[1] === 'vol' ? 'vol' : 'delta',
    rowMerge: Math.max(0, Math.round(num(2, d.rowMerge))),
    labels: flag(3, d.labels),
    candle: flag(4, d.candle),
    poc: flag(5, d.poc),
    vaPct: Math.min(95, Math.max(30, Math.round(num(6, d.vaPct)))),
    imb: flag(7, d.imb),
    imbRatio: Math.min(1000, Math.max(110, Math.round(num(8, d.imbRatio)))),
    imbMin: Math.max(0, num(9, d.imbMin)),
    stack: Math.min(5, Math.max(2, Math.round(num(10, d.stack)))),
    zones: flag(11, d.zones),
    unfin: flag(12, d.unfin),
    pocMig: flag(13, d.pocMig),
    large: flag(14, d.large),
    cumDelta: flag(15, d.cumDelta),
    trades: flag(16, d.trades),
    avg: flag(17, d.avg),
    bsRatio: flag(18, d.bsRatio),
    opacity: Math.min(100, Math.max(0, Math.round(num(19, d.opacity)))),
    buyColor: p[20] || d.buyColor,
    sellColor: p[21] || d.sellColor,
    fontColor: p[22] || d.fontColor,
    cardSize: (p[23] as FootprintCfg['cardSize']) || d.cardSize,
    intervals: p[24] !== undefined ? p[24] : d.intervals,
  };
}

export function serializeFootprintCfg(c: FootprintCfg): string {
  const b = (v: boolean) => (v ? '1' : '0');
  return [
    c.unit,
    c.shading,
    c.rowMerge,
    b(c.labels),
    b(c.candle),
    b(c.poc),
    c.vaPct,
    b(c.imb),
    c.imbRatio,
    c.imbMin,
    c.stack,
    b(c.zones),
    b(c.unfin),
    b(c.pocMig),
    b(c.large),
    b(c.cumDelta),
    b(c.trades),
    b(c.avg),
    b(c.bsRatio),
    c.opacity,
    c.buyColor,
    c.sellColor,
    c.fontColor,
    c.cardSize,
    c.intervals,
  ].join(';');
}

export function FootprintSettings(props: { panel: ChartPanelState; onClose(): void }) {
  const [tab, setTab] = createSignal<'inputs' | 'style' | 'visibility'>('inputs');
  const cfg = () => parseFootprintCfg(props.panel.footprintConfig, props.panel.footprintUnit);
  const candleColor = (name: 'bull' | 'bear') => doc.theme[name] ?? CHART_THEME.find((t) => t.name === name)?.value ?? '#000000';

  const update = (patch: Partial<FootprintCfg>) => {
    const next = { ...cfg(), ...patch };
    const unitStr = next.unit === 'usd' ? 'usd' : next.unit === 'trades' ? 'trades' : 'coins';
    patchPanel(props.panel.id, {
      footprintUnit: unitStr,
      footprintConfig: serializeFootprintCfg(next),
    });
  };

  const restoreDefaults = () => {
    patchPanel(props.panel.id, {
      footprintMode: 'ba',
      footprintUnit: 'coins',
      footprintTicks: 0,
      footprintValueArea: true,
      footprintStats: true,
      footprintProfile: false,
      footprintSignals: true,
      footprintNakedPoc: false,
      footprintConfig: serializeFootprintCfg(DEFAULT_FOOTPRINT_CFG),
    });
  };

  const activeIvs = () => new Set(cfg().intervals.split(',').filter(Boolean));
  const toggleIv = (iv: string) => {
    const s = activeIvs();
    if (s.has(iv)) s.delete(iv);
    else s.add(iv);
    update({ intervals: ALL_INTERVALS.filter((x) => s.has(x)).join(',') });
  };

  // The signals, one switch each: absorption, trapped traders, divergence, bar divergence, exhaustion.
  const kinds = () => props.panel.footprintSignalKinds ?? DEFAULT_SIGNAL_KINDS;
  const setKind = (bit: number, on: boolean) => patchPanel(props.panel.id, { footprintSignalKinds: on ? kinds() | bit : kinds() & ~bit });
  const restore = () => {
    restoreDefaults();
    patchPanel(props.panel.id, { footprintSignalKinds: DEFAULT_SIGNAL_KINDS, footprintCard: true, footprintHideOn: 0 });
  };
  const toggle = (label: string, on: boolean, set: (on: boolean) => void) => (
    <Row label={label}>
      <Switch on={on} onChange={set} label={tl(label)} />
    </Row>
  );

  return (
    <IndicatorDialog
      title={tl('Footprint')}
      place="Main chart"
      sections={[
        { id: 'inputs', label: 'Inputs' },
        { id: 'style', label: 'Style' },
        { id: 'visibility', label: 'Visibility' },
      ]}
      section={tab()}
      onSection={(id) => setTab(id as 'inputs' | 'style' | 'visibility')}
      shown={props.panel.footprint === true}
      onShown={(on) => patchPanel(props.panel.id, { footprint: on })}
      onRestore={restore}
      onRemove={() => {
        patchPanel(props.panel.id, { footprint: false });
        props.onClose();
      }}
      onDone={() => props.onClose()}
    >
      <Show when={tab() === 'inputs'}>
        <Row label="View">
          <select value={props.panel.footprintMode} onChange={(e) => patchPanel(props.panel.id, { footprintMode: e.currentTarget.value })}>
            <For each={FOOTPRINT_MODES}>{(m) => <option value={m.value}>{tl(m.label)}</option>}</For>
          </select>
        </Row>
        <Row label="Unit">
          <Segmented value={cfg().unit} options={[{ value: 'coin', label: 'Coin' }, { value: 'usd', label: 'USD' }, { value: 'trades', label: 'Trades' }] as const} onChange={(unit) => update({ unit })} label={tl('Unit')} />
        </Row>
        <Row label="Row merge">
          <select value={cfg().rowMerge} onChange={(e) => update({ rowMerge: Number(e.currentTarget.value) })}>
            <option value={0}>{tl('Auto')}</option>
            <For each={[1, 2, 5, 10, 20, 50, 100]}>{(n) => <option value={n}>{n}</option>}</For>
          </select>
        </Row>
        <Row label="Cell shading">
          <Segmented value={cfg().shading} options={[{ value: 'delta', label: 'By delta' }, { value: 'vol', label: 'By volume' }] as const} onChange={(shading) => update({ shading })} label={tl('Cell shading')} />
        </Row>
        <div class="isd-grid">
          {toggle('Display Labels', cfg().labels, (labels) => update({ labels }))}
          {toggle('Candle', cfg().candle, (candle) => update({ candle }))}
          {toggle('POC', cfg().poc, (poc) => update({ poc }))}
          {toggle('Value area', props.panel.footprintValueArea === true, (on) => patchPanel(props.panel.id, { footprintValueArea: on }))}
        </div>
        <Row label="Value area %">
          <select value={cfg().vaPct} onChange={(e) => update({ vaPct: Number(e.currentTarget.value) })}>
            <For each={[50, 60, 65, 68, 70, 75, 80, 85, 90]}>{(n) => <option value={n}>{n}</option>}</For>
          </select>
        </Row>
        {toggle('Imbalances', cfg().imb, (imb) => update({ imb }))}
        <Row label="Imbalance ratio %" hint="110 to 1000">
          <input class="num" type="number" min={110} max={1000} value={cfg().imbRatio} onChange={(e) => update({ imbRatio: Math.min(1000, Math.max(110, Number(e.currentTarget.value) || 300)) })} />
        </Row>
        <Row label="Imbalance minimum" hint="0 to 999999">
          <input class="num" type="number" min={0} max={999999} value={cfg().imbMin} onChange={(e) => update({ imbMin: Math.min(999999, Math.max(0, Number(e.currentTarget.value) || 0)) })} />
        </Row>
        <Row label="Stacked rows">
          <Segmented value={cfg().stack} options={[2, 3, 4, 5].map((n) => ({ value: n, label: String(n) }))} onChange={(stack) => update({ stack })} label={tl('Stacked rows')} />
        </Row>
        <div class="isd-grid">
          {toggle('Stacked imbalance zones', cfg().zones, (zones) => update({ zones }))}
          {toggle('Unfinished auction', cfg().unfin, (unfin) => update({ unfin }))}
          {toggle('POC migration', cfg().pocMig, (pocMig) => update({ pocMig }))}
          {toggle('Naked POCs', props.panel.footprintNakedPoc === true, (on) => patchPanel(props.panel.id, { footprintNakedPoc: on }))}
          {toggle('Large-trade cells', cfg().large, (large) => update({ large }))}
          {toggle('Signals', props.panel.footprintSignals !== false, (on) => patchPanel(props.panel.id, { footprintSignals: on }))}
        </div>
        <Show when={props.panel.footprintSignals !== false}>
          <div class="isd-grid">
            <For each={SIGNAL_KINDS}>{(k) => toggle(k.label, (kinds() & k.bit) !== 0, (on) => setKind(k.bit, on))}</For>
          </div>
        </Show>
        {toggle('Totals under the bars', props.panel.footprintStats !== false, (on) => patchPanel(props.panel.id, { footprintStats: on }))}
        <Show when={props.panel.footprintStats !== false}>
          <div class="isd-grid">
            {toggle('Cumulative delta', cfg().cumDelta, (cumDelta) => update({ cumDelta }))}
            {toggle('Trades', cfg().trades, (trades) => update({ trades }))}
            {toggle('Avg size', cfg().avg, (avg) => update({ avg }))}
            {toggle('Buy/sell ratio', cfg().bsRatio, (bsRatio) => update({ bsRatio }))}
          </div>
        </Show>
        <Row label="Detail card" hint="Alt+D">
          <Switch on={props.panel.footprintCard !== false} onChange={(on) => patchPanel(props.panel.id, { footprintCard: on })} label={tl('Detail card')} />
        </Row>
        <Row label="Card size">
          <Segmented value={cfg().cardSize} options={[{ value: 'sm', label: 'Small' }, { value: 'md', label: 'Medium' }, { value: 'lg', label: 'Large' }, { value: 'xl', label: 'Extra large' }] as const} onChange={(cardSize) => update({ cardSize })} label={tl('Card size')} />
        </Row>
      </Show>
      <Show when={tab() === 'style'}>
        <Row label="Opacity" hint="0 to 100">
          <input class="num" type="number" min={0} max={100} value={cfg().opacity} onChange={(e) => update({ opacity: Math.min(100, Math.max(0, Number(e.currentTarget.value) || 100)) })} />
          <span class="dim">%</span>
        </Row>
        <Row label="Font Color">
          <input type="color" value={cfg().fontColor.slice(0, 7)} onInput={(e) => update({ fontColor: e.currentTarget.value + cfg().fontColor.slice(7) })} />
        </Row>
        <Row label="Buy" hint={cfg().buyColor ? undefined : tl('Follows candle')}>
          <input type="color" value={cfg().buyColor || candleColor('bull')} onInput={(e) => update({ buyColor: e.currentTarget.value })} />
          <Show when={cfg().buyColor}>
            <button type="button" class="btn-s" onClick={() => update({ buyColor: '' })}>{tl('Reset')}</button>
          </Show>
        </Row>
        <Row label="Sell" hint={cfg().sellColor ? undefined : tl('Follows candle')}>
          <input type="color" value={cfg().sellColor || candleColor('bear')} onInput={(e) => update({ sellColor: e.currentTarget.value })} />
          <Show when={cfg().sellColor}>
            <button type="button" class="btn-s" onClick={() => update({ sellColor: '' })}>{tl('Reset')}</button>
          </Show>
        </Row>
      </Show>
      <Show when={tab() === 'visibility'}>
        <VisibilitySection
          shown={props.panel.footprint === true}
          onShown={(on) => patchPanel(props.panel.id, { footprint: on })}
          hidden={props.panel.footprintHideOn ?? 0}
          onHidden={(mask) => patchPanel(props.panel.id, { footprintHideOn: mask })}
        />
      </Show>
    </IndicatorDialog>
  );

}
