/**
 * One drawing's settings, in the tabs TradingView puts them under. Every change
 * shows on the chart at once; Ok saves it, Cancel puts the drawing back.
 */
import { StyleMenu } from './StyleMenu';
import { createEffect, createSignal, For, type JSX, on, onCleanup, onMount, Show } from 'solid-js';
import type { DrawingPoint } from '../engine/protocol';
import type { Drawing } from '../lib/api';
import {
  isPosition,
  KIND_NAMES,
  parseLevels,
  rememberSize,
  resetDefaultStyle,
  saveDefaultStyle,
  serializeLevels,
  VISIBILITY_UNITS,
  withHidden,
  type Dash,
  type Level,
} from '../lib/drawing-options';
import { defaultStyle, factoryStyle, visibleOn, type Style } from '../lib/drawing-style';
import { useDismiss } from '../lib/dismiss';
import { ColorField } from './ColorField';
import { PositionTicket } from './PositionTicket';
import { tl } from '../lib/i18n';

export interface DrawingPatch {
  style: Style;
  label: string | null;
  points: DrawingPoint[];
}

type Tab = 'inputs' | 'style' | 'text' | 'coordinates' | 'visibility';

const LINE_KINDS = new Set(['trendline', 'ray', 'horizontal', 'vertical', 'cross', 'path', 'brush', 'arc', 'curve', 'dcurve', 'fibtime', 'fibcircles', 'fibfan', 'gannfan', 'avwap']);
/** Closed shapes: a border and a background, as a zone has. */
/** Marks drawn in one colour. */
const MARK_KINDS = new Set(['barspattern', 'marker', 'markup', 'markdown', 'pricelabel', 'pricenote', 'pin', 'flag']);
const SHAPE_KINDS = new Set(['rotrect', 'disk', 'ellipse', 'triangle', 'regression', 'flat', 'disjoint', 'pitchfork', 'schiff', 'mschiff', 'gannbox']);

export function DrawingSettings(props: {
  drawing: Drawing;
  /** Where the chart has it now: dragged there while the dialog is open. */
  points(): DrawingPoint[] | undefined;
  /** The instrument's price decimals: one tick is 10^-precision. */
  precision: number;
  onPreview(patch: DrawingPatch): void;
  /** Saves the drawing; resolves once the server has it. */
  onCommit(patch: DrawingPatch): Promise<void> | void;
  onCancel(): void;
}) {
  const kind = props.drawing.kind;
  const original: DrawingPatch = { style: { ...props.drawing.style }, label: props.drawing.label, points: props.drawing.points.map((p) => ({ ...p })) };
  // A position saved with no `sizeBy` keeps to its risk: its size is not the factory's margin.
  const [style, setStyleState] = createSignal<Style>({ ...factoryStyle(kind), ...(isPosition(kind) ? { sizeBy: 'risk' } : {}), ...original.style });
  const [label, setLabelState] = createSignal<string | null>(original.label);
  const [points, setPointsState] = createSignal<DrawingPoint[]>(original.points);
  const tabs: Tab[] = isPosition(kind) ? ['inputs', 'style', 'visibility'] : kind === 'text' ? ['style', 'coordinates', 'visibility'] : ['style', 'text', 'coordinates', 'visibility'];
  const [tab, setTab] = createSignal<Tab>(tabs[0]!);
  const [templateMenu, setTemplateMenu] = createSignal<true | null>(null);
  useDismiss(templateMenu, () => setTemplateMenu(null));

  const patch = (): DrawingPatch => ({ style: style(), label: label(), points: points() });
  const preview = () => props.onPreview(patch());
  const setStyle = (next: Style) => {
    setStyleState(next);
    preview();
  };
  const set = (key: string, value: string | number | boolean) => setStyle({ ...style(), [key]: value });
  /** What is this drawing's and no template's: the study pane it stands in. */
  const own = (): Style => (style().pane ? { pane: style().pane! } : {});
  const merge = (values: Style) => setStyle({ ...style(), ...values });
  const setLabel = (value: string) => {
    setLabelState(value.trim() === '' ? null : value);
    preview();
  };
  const setPrice = (i: number, price: number) => {
    if (!Number.isFinite(price)) return;
    setPointsState((list) => list.map((p, j) => (j === i ? { ...p, price } : p)));
    preview();
  };
  const setTime = (i: number, time: number) => {
    if (!Number.isFinite(time)) return;
    setPointsState((list) => list.map((p, j) => (j === i ? { ...p, time } : p)));
    preview();
  };
  const str = (key: string, fallback = ''): string => {
    const v = style()[key];
    return v === undefined ? fallback : String(v);
  };
  const num = (key: string, fallback: number): number => {
    const v = Number(style()[key]);
    return Number.isFinite(v) ? v : fallback;
  };
  const flag = (key: string, fallback = false): boolean => {
    const v = style()[key];
    return v === undefined ? fallback : v === true || v === 1 || v === '1' || v === 'true';
  };

  // Dragged on the chart meanwhile: a change of its own, saved at once, which Cancel leaves be. The
  // dialog takes the new prices, and the chart, handed back the saved drawing, keeps what the
  // dialog has changed so far.
  createEffect(
    on(
      () => props.points(),
      (now) => {
        if (!now || now === points()) return;
        if (JSON.stringify(now) !== JSON.stringify(points())) original.points = now.map((p) => ({ ...p }));
        setPointsState(now);
        preview();
      },
      { defer: true },
    ),
  );

  const cancel = () => {
    props.onPreview(original);
    props.onCancel();
  };
  // A position's journal side, saved once the drawing is: its trade follows the drawing.
  let saveJournal: (() => Promise<void>) | undefined;
  const ok = () => {
    if (isPosition(kind)) rememberSize(style());
    const after = saveJournal;
    void Promise.resolve(props.onCommit(patch()))
      .then(() => after?.())
      .catch(() => {});
  };

  // Drag the dialog by its header, kept inside the window.
  const [pos, setPos] = createSignal<{ x: number; y: number } | null>(null);
  let panel!: HTMLDivElement;
  const startDrag = (e: PointerEvent) => {
    if ((e.target as HTMLElement).closest('button')) return;
    const r = panel.getBoundingClientRect();
    const parent = panel.offsetParent?.getBoundingClientRect() ?? { left: 0, top: 0 };
    const dx = e.clientX - r.left;
    const dy = e.clientY - r.top;
    const move = (ev: PointerEvent) => setPos({ x: ev.clientX - dx - parent.left, y: Math.max(0, ev.clientY - dy - parent.top) });
    const up = () => {
      removeEventListener('pointermove', move);
      removeEventListener('pointerup', up);
    };
    addEventListener('pointermove', move);
    addEventListener('pointerup', up);
  };

  onMount(() => {
    // The dialog keeps the keyboard: a letter typed here must not open the symbol search.
    const onKey = (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === 'Escape') cancel();
      else if (e.key === 'Enter' && !(e.target instanceof HTMLTextAreaElement)) {
        // A field's change lands as it loses focus: first, or Enter saves what was there before the typing.
        if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) e.target.blur();
        ok();
      }
    };
    panel.addEventListener('keydown', onKey);
    onCleanup(() => panel.removeEventListener('keydown', onKey));
    queueMicrotask(() => panel.focus());
  });

  return (
    <div
      ref={panel}
      classList={{ dsettings: true, wide: isPosition(kind) }}
      tabIndex={-1}
      style={pos() ? { left: `${pos()!.x}px`, top: `${pos()!.y}px`, right: 'auto' } : {}}
      onContextMenu={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <header onPointerDown={startDrag}>
        <span class="title">{KIND_NAMES[kind] ?? kind}</span>
        <span class="spacer" />
        <button class="x isd-x" data-tip="Cancel (esc)" aria-label={tl('Close')} onClick={cancel}>
          ✕
        </button>
      </header>
      <nav class="dtabs">
        <For each={tabs}>
          {(t) => (
            <button classList={{ on: tab() === t }} onClick={() => setTab(t)}>
              {t[0]!.toUpperCase() + t.slice(1)}
            </button>
          )}
        </For>
      </nav>

      <div class="dbody">
        <Show when={tab() === 'inputs'}>
          <PositionTicket
            drawingId={props.drawing.id}
            kind={kind}
            style={style()}
            points={points()}
            precision={props.precision}
            set={set}
            merge={merge}
            setPrice={setPrice}
            num={num}
            str={str}
            register={(save) => (saveJournal = save)}
          />
        </Show>

        <Show when={tab() === 'style'}>
          <Show when={isPosition(kind)}>
            <Row label="Lines">
              <ColorField value={str('color', '#9598a1')} onChange={(v) => set('color', v)} />
            </Row>
            <Row label="Stop color">
              <ColorField value={str('stopLine', '#f2364566')} onChange={(v) => set('stopLine', v)} />
              <ColorField value={str('stopFill', '#f236451a')} onChange={(v) => set('stopFill', v)} title={tl('Stop background')} />
            </Row>
            <Row label="Target color">
              <ColorField value={str('profitLine', '#d1d4dc')} onChange={(v) => set('profitLine', v)} />
              <ColorField value={str('profitFill', '#d1d4dc1a')} onChange={(v) => set('profitFill', v)} title={tl('Target background')} />
            </Row>
            <Row label="Text">
              <ColorField value={str('textColor', '#ffffff')} onChange={(v) => set('textColor', v)} />
              <SizeSelect value={num('textSize', 11)} onChange={(v) => set('textSize', v)} />
            </Row>
            <Check label="Compact stats mode" checked={flag('compact')} onChange={(v) => set('compact', v)} />
            <Check label="Always show stats" checked={flag('alwaysStats')} onChange={(v) => set('alwaysStats', v)} />
          </Show>

          <Show when={kind === 'callout' || kind === 'signpost' || kind === 'comment'}>
            <Row label="Box">
              <ColorField value={str('color', '#2962ff')} onChange={(v) => set('color', v)} />
            </Row>
          </Show>
          <Show when={kind === 'text' || kind === 'callout' || kind === 'signpost' || kind === 'comment'}>
            <Row label="Text">
              <ColorField value={str('textColor', '#2962ff')} onChange={(v) => set('textColor', v)} />
              <SizeSelect value={num('textSize', 14)} onChange={(v) => set('textSize', v)} />
            </Row>
            <textarea class="dtext" rows={4} value={label() ?? ''} onInput={(e) => setLabel(e.currentTarget.value)} />
            <Row label="Background">
              <input type="checkbox" checked={str('textBg') !== ''} onChange={(e) => set('textBg', e.currentTarget.checked ? '#2962ff33' : '')} />
              <Show when={str('textBg') !== ''}>
                <ColorField value={str('textBg')} onChange={(v) => set('textBg', v)} />
              </Show>
            </Row>
          </Show>

          <Show when={kind === 'channel' || kind === 'fib' || kind === 'fibext'}>
            <LevelsEditor
              kind={kind}
              raw={style().levels}
              mainColor={str('color', kind === 'channel' ? '#2962ff' : '#787b86')}
              onMainColor={(c) => set('color', c)}
              onChange={(levels) => set('levels', serializeLevels(levels))}
            />
            <Show when={kind === 'fib' || kind === 'fibext'}>
              <Row label="Trend line">
                <LineField color={str('color', '#787b86')} width={num('width', 1)} dash={str('dash', 'solid') as Dash} set={set} />
              </Row>
              <Check label="Labels" checked={flag('levelLabels', true)} onChange={(v) => set('levelLabels', v)} />
            </Show>
            <Show when={kind === 'channel'}>
              <Row label="Lines">
                <LineField color={str('color', '#2962ff')} width={num('width', 1)} dash={str('dash', 'solid') as Dash} set={set} />
              </Row>
            </Show>
            <ExtendRow flag={flag} set={set} />
            <Row label="Background">
              <input type="checkbox" checked={flag('fillOn', true)} onChange={(e) => set('fillOn', e.currentTarget.checked)} />
              <ColorField value={str('fill', '#2962ff1f')} onChange={(v) => set('fill', v)} />
            </Row>
          </Show>

          <Show when={kind === 'rect'}>
            <Row label="Border">
              <LineField color={str('color', '#9c27b0')} width={num('width', 1)} dash={str('dash', 'solid') as Dash} set={set} />
            </Row>
            <Row label="Background">
              <input type="checkbox" checked={flag('fillOn', true)} onChange={(e) => set('fillOn', e.currentTarget.checked)} />
              <ColorField value={str('fill', '#9c27b033')} onChange={(v) => set('fill', v)} />
            </Row>
            <Check label="Middle line" checked={flag('middle')} onChange={(v) => set('middle', v)} />
            <ExtendRow flag={flag} set={set} />
          </Show>

          <Show when={MARK_KINDS.has(kind)}>
            <Row label="Color">
              <ColorField value={str('color', kind === 'markup' ? '#26a69a' : kind === 'markdown' ? '#ef5350' : '#2962ff')} onChange={(v) => set('color', v)} />
            </Row>
          </Show>
          <Show when={kind === 'vprofile'}>
            <div class="dsection">{tl('General')}</div>
            <Row label="Profile type">
              <select class="dinput" value={str('vpType', 'delta_vol')} onChange={(e) => set('vpType', e.currentTarget.value)}>
                <option value="delta_vol">{tl('Delta and total vol')}</option>
                <option value="volume">{tl('Total volume')}</option>
                <option value="delta">{tl('Delta')}</option>
                <option value="bid_ask">{tl('Bid / Ask')}</option>
              </select>
            </Row>
            <Row label="Grouping">
              <select class="dinput" value={str('vpGrouping', 'auto')} onChange={(e) => set('vpGrouping', e.currentTarget.value)}>
                <option value="auto">{tl('Automatic')}</option>
                <option value="manual">{tl('Manual (Ticks)')}</option>
              </select>
            </Row>
            <Show
              when={str('vpGrouping', 'auto') === 'manual'}
              fallback={
                <Row label="Auto rows">
                  <input class="dinput num" type="number" min="15" max="200" step="5" value={num('vpRows', 70)} onChange={(e) => set('vpRows', Number(e.currentTarget.value) || 70)} />
                </Row>
              }
            >
              <Row label="Manual ticks">
                <input class="dinput num" type="number" min="1" max="50000" step="10" value={num('vpTicks', 100)} onChange={(e) => set('vpTicks', Math.max(1, Math.round(Number(e.currentTarget.value) || 100)))} />
              </Row>
            </Show>
            <div class="dsection">{tl('Visual appearance')}</div>
            <Row label="Volume width %">
              <input class="dinput num" type="number" min="10" max="80" step="5" value={num('vpWidth', 35)} onChange={(e) => set('vpWidth', Number(e.currentTarget.value) || 35)} />
            </Row>
            <Row label="Delta width %">
              <input class="dinput num" type="number" min="8" max="60" step="2" value={num('vpDeltaWidth', 22)} onChange={(e) => set('vpDeltaWidth', Number(e.currentTarget.value) || 22)} />
            </Row>
            <Row label="Opacity">
              <input class="dinput num" type="number" min="0.2" max="1" step="0.05" value={num('vpOpacity', 0.88)} onChange={(e) => set('vpOpacity', Number(e.currentTarget.value) || 0.88)} />
            </Row>
            <Check label="Show on the right" checked={flag('vpRight', false)} onChange={(v) => set('vpRight', v)} />
            <Check label="Range box" checked={flag('vpBox', true)} onChange={(v) => set('vpBox', v)} />
            <div class="dsection">{tl('Point of Control')}</div>
            <Check label="Enable POC" checked={flag('vpPoc', true)} onChange={(v) => set('vpPoc', v)} />
            <Check label="Highlight POC row" checked={flag('vpPocHighlight', true)} onChange={(v) => set('vpPocHighlight', v)} />
            <Check label="Show POC line" checked={flag('vpPocLine', true)} onChange={(v) => set('vpPocLine', v)} />
            <Check label="Extend POC right" checked={flag('vpPocExtend', false)} onChange={(v) => set('vpPocExtend', v)} />
            <Row label="POC color">
              <ColorField value={str('vpPocColor', '#e5484d')} onChange={(v) => set('vpPocColor', v)} />
            </Row>
            <div class="dsection">{tl('Value area')}</div>
            <Check label="Enable Value Area" checked={flag('vpVa', true)} onChange={(v) => set('vpVa', v)} />
            <Row label="% Value area">
              <input class="dinput num" type="number" min="30" max="95" step="1" value={num('vpVaPct', 70)} onChange={(e) => set('vpVaPct', Number(e.currentTarget.value) || 70)} />
            </Row>
            <Row label="VA / Outside">
              <ColorField value={str('vpVaColor', '#cf5b26')} onChange={(v) => set('vpVaColor', v)} title={tl('VA color')} />
              <ColorField value={str('vpOutColor', '#ccb638')} onChange={(v) => set('vpOutColor', v)} title={tl('Outside VA color')} />
            </Row>
            <Check label="Show VAH / VAL lines" checked={flag('vpVaLine', true)} onChange={(v) => set('vpVaLine', v)} />
            <Check label="Extend VAH / VAL right" checked={flag('vpVaExtend', false)} onChange={(v) => set('vpVaExtend', v)} />
            <Row label="VA line color">
              <ColorField value={str('vpVaLineColor', '#9f9fa8')} onChange={(v) => set('vpVaLineColor', v)} />
            </Row>
            <div class="dsection">{tl('Delta, VWAP & Summary')}</div>
            <Row label="Delta + / -">
              <ColorField value={str('vpDeltaPos', '#74ff79')} onChange={(v) => set('vpDeltaPos', v)} title={tl('Delta positive')} />
              <ColorField value={str('vpDeltaNeg', '#8f4ffe')} onChange={(v) => set('vpDeltaNeg', v)} title={tl('Delta negative')} />
            </Row>
            <Row label="Anchored VWAP">
              <input type="checkbox" checked={flag('vpVwap', true)} onChange={(e) => set('vpVwap', e.currentTarget.checked)} />
              <ColorField value={str('vpVwapColor', '#3b82f6')} onChange={(v) => set('vpVwapColor', v)} />
            </Row>
            <Check label="Summary footer" checked={flag('vpSummary', true)} onChange={(v) => set('vpSummary', v)} />
          </Show>
          <Show when={SHAPE_KINDS.has(kind)}>
            <Row label="Border">
              <LineField color={str('color', '#9c27b0')} width={num('width', 1)} dash={str('dash', 'solid') as Dash} set={set} />
            </Row>
            <Row label="Background">
              <input type="checkbox" checked={flag('fillOn', true)} onChange={(e) => set('fillOn', e.currentTarget.checked)} />
              <ColorField value={str('fill', '#9c27b033')} onChange={(v) => set('fill', v)} />
            </Row>
          </Show>

          <Show when={kind === 'measure'}>
            <Row label="Color">
              <ColorField value={str('color', '#2962ff')} onChange={(v) => set('color', v)} />
              <ColorField value={str('fill', '#2962ff33')} onChange={(v) => set('fill', v)} title={tl('Background')} />
            </Row>
          </Show>

          <Show when={LINE_KINDS.has(kind)}>
            <Row label="Line">
              <LineField color={str('color', '#2962ff')} width={num('width', 1.5)} dash={str('dash', 'solid') as Dash} set={set} />
              <Show when={kind === 'trendline'}>
                <ArrowToggle title={tl('Left end')} on={flag('leftArrow')} left onChange={(v) => set('leftArrow', v)} />
              </Show>
              <Show when={kind === 'trendline' || kind === 'path'}>
                <ArrowToggle title={tl('Right end')} on={flag('rightArrow')} onChange={(v) => set('rightArrow', v)} />
              </Show>
            </Row>
            <Show when={kind === 'trendline'}>
              <ExtendRow flag={flag} set={set} />
              <Check label="Middle point" checked={flag('middle')} onChange={(v) => set('middle', v)} />
            </Show>
            <Show when={kind === 'trendline' || kind === 'ray' || kind === 'horizontal' || kind === 'cross'}>
              <Check label="Price labels" checked={flag('priceLabels')} onChange={(v) => set('priceLabels', v)} />
            </Show>
            <Show when={kind === 'trendline'}>
              <div class="dsection">{tl('Info')}</div>
              <Check label="Stats — price change, percent and bars" checked={flag('stats')} onChange={(v) => set('stats', v)} />
              <Check label="Angle" checked={flag('angle')} onChange={(v) => set('angle', v)} />
            </Show>
          </Show>
        </Show>

        <Show when={tab() === 'text'}>
          <Row label="Text">
            <ColorField value={str('textColor', str('color', '#2962ff'))} onChange={(v) => set('textColor', v)} />
            <SizeSelect value={num('textSize', 11)} onChange={(v) => set('textSize', v)} />
          </Row>
          <textarea class="dtext" rows={3} placeholder={tl('Add text')} value={label() ?? ''} onInput={(e) => setLabel(e.currentTarget.value)} />
        </Show>

        <Show when={tab() === 'coordinates'}>
          <For each={points()}>
            {(p, i) => (
              <Row label={`#${i() + 1}`}>
                <input class="dinput num" type="number" step="any" data-tip="Price" value={Number(p.price.toFixed(props.precision))} onChange={(e) => setPrice(i(), Number(e.currentTarget.value))} />
                <input
                  class="dinput"
                  type="datetime-local"
                  data-tip="Time, UTC"
                  value={new Date(p.time).toISOString().slice(0, 16)}
                  onChange={(e) => setTime(i(), Date.parse(`${e.currentTarget.value}:00Z`))}
                />
              </Row>
            )}
          </For>
          <p class="dnote">{tl('Times are UTC.')}</p>
        </Show>

        <Show when={tab() === 'visibility'}>
          <p class="dnote">{tl('Show this drawing on timeframes in:')}</p>
          <For each={VISIBILITY_UNITS}>
            {(u) => <Check label={tl(u.label)} checked={visibleOn(style(), `1${u.unit}`)} onChange={(v) => setStyle(withHidden(style(), u.unit, !v))} />}
          </For>
        </Show>
      </div>

      <footer>
        <div class="dtemplate">
          <button class="dbtn" onClick={() => setTemplateMenu((v) => (v ? null : true))} onPointerDown={(e) => e.stopPropagation()}>
            {tl('Template ▾')}
          </button>
          <Show when={templateMenu()}>
            <div class="menu up" onPointerDown={(e) => e.stopPropagation()}>
              <button
                onClick={() => {
                  const { pane: _, ...kept } = style();
                  saveDefaultStyle(kind, kept);
                  setTemplateMenu(null);
                }}
              >
                {tl('Save as default')}
              </button>
              <button
                onClick={() => {
                  setStyle({ ...defaultStyle(kind), hideOn: style().hideOn ?? '', ...own() });
                  setTemplateMenu(null);
                }}
              >
                {tl('Apply default')}
              </button>
              <button
                onClick={() => {
                  resetDefaultStyle(kind);
                  setStyle({ ...factoryStyle(kind), ...own() });
                  setTemplateMenu(null);
                }}
              >
                {tl('Reset to factory')}
              </button>
              <hr />
              <StyleMenu kind={kind} style={style()} onApply={(s) => setStyle({ ...style(), ...s })} onDone={() => setTemplateMenu(null)} />
            </div>
          </Show>
        </div>
        <span class="spacer" />
        <button class="dbtn" onClick={cancel}>
          {tl('Cancel')}
        </button>
        <button class="dbtn primary" onClick={ok}>
          {tl('Ok')}
        </button>
      </footer>
    </div>
  );
}

// ---------------------------------------------------------------- pieces

function Row(props: { label: string; children: JSX.Element }) {
  return (
    <div class="drow">
      <span class="dlabel">{tl(props.label)}</span>
      <div class="dctl">{props.children}</div>
    </div>
  );
}

function Check(props: { label: string; checked: boolean; onChange(v: boolean): void }) {
  return (
    <label class="dcheck">
      <input type="checkbox" checked={props.checked} onChange={(e) => props.onChange(e.currentTarget.checked)} />
      {tl(props.label)}
    </label>
  );
}

function SizeSelect(props: { value: number; onChange(v: number): void }) {
  return (
    <select class="dinput narrow" value={String(props.value)} onChange={(e) => props.onChange(Number(e.currentTarget.value))}>
      <For each={[8, 10, 11, 12, 14, 16, 20, 24, 28, 32, 40]}>{(s) => <option value={s}>{s}</option>}</For>
    </select>
  );
}

function ExtendRow(props: { flag(key: string, fallback?: boolean): boolean; set(key: string, v: boolean): void }) {
  const value = () => (props.flag('extendLeft') ? (props.flag('extendRight') ? 'both' : 'left') : props.flag('extendRight') ? 'right' : 'none');
  return (
    <Row label="Extend">
      <select
        class="dinput"
        value={value()}
        onChange={(e) => {
          const v = e.currentTarget.value;
          props.set('extendLeft', v === 'left' || v === 'both');
          props.set('extendRight', v === 'right' || v === 'both');
        }}
      >
        <option value="none">{tl('Don\'t extend')}</option>
        <option value="left">{tl('Extend left')}</option>
        <option value="right">{tl('Extend right')}</option>
        <option value="both">{tl('Extend both')}</option>
      </select>
    </Row>
  );
}

function ArrowToggle(props: { title: string; on: boolean; left?: boolean; onChange(v: boolean): void }) {
  return (
    <button class="dbtn icon" classList={{ on: props.on }} data-tip={`${props.title}: ${props.on ? 'arrow' : 'normal'}`} onClick={() => props.onChange(!props.on)}>
      {props.left ? (props.on ? '←—' : '○—') : props.on ? '—→' : '—○'}
    </button>
  );
}

function LineField(props: { color: string; width: number; dash: Dash; set(key: string, v: string | number): void }) {
  return (
    <>
      <ColorField value={props.color} onChange={(v) => props.set('color', v)} />
      <select class="dinput narrow" data-tip="Thickness" value={String(props.width)} onChange={(e) => props.set('width', Number(e.currentTarget.value))}>
        <For each={[1, 1.5, 2, 3, 4, 6, 8]}>{(w) => <option value={w}>{w}{tl('px')}</option>}</For>
      </select>
      <DashSelect value={props.dash} onChange={(v) => props.set('dash', v)} />
    </>
  );
}

function DashSelect(props: { value: Dash; onChange(v: Dash): void }) {
  return (
    <select class="dinput narrow" data-tip="Line style" value={props.value} onChange={(e) => props.onChange(e.currentTarget.value as Dash)}>
      <option value="solid">───</option>
      <option value="dashed">- - -</option>
      <option value="dotted">·····</option>
    </select>
  );
}

function LevelsEditor(props: { kind: string; raw: unknown; mainColor: string; onMainColor(c: string): void; onChange(levels: Level[]): void }) {
  const levels = () => parseLevels(props.raw, props.kind);
  const update = (i: number, patch: Partial<Level>) => props.onChange(levels().map((l, j) => (j === i ? { ...l, ...patch } : l)));
  // A channel's own two lines are always drawn.
  const fixed = (l: Level) => props.kind === 'channel' && (l.value === 0 || l.value === 1);
  return (
    <div class="dlevels">
      <For each={levels()}>
        {(l, i) => (
          <div class="dlevel" classList={{ off: !l.on && !fixed(l) }}>
            <span class="cb">
              <Show when={!fixed(l)}>
                <input type="checkbox" checked={l.on} onChange={(e) => update(i(), { on: e.currentTarget.checked })} />
              </Show>
            </span>
            <input
              class="dinput num"
              type="number"
              step="any"
              value={l.value}
              disabled={fixed(l)}
              onChange={(e) => {
                const v = Number(e.currentTarget.value);
                if (Number.isFinite(v)) update(i(), { value: v });
              }}
            />
            {/* A channel's own lines take the drawing's colour. */}
            <ColorField value={fixed(l) ? props.mainColor : l.color || props.mainColor} onChange={(c) => (fixed(l) ? props.onMainColor(c) : update(i(), { color: c }))} />
            <DashSelect value={l.dash} onChange={(d) => update(i(), { dash: d })} />
          </div>
        )}
      </For>
    </div>
  );
}
