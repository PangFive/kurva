/**
 * The settings dialog every indicator opens, laid out as the reference lays it
 * out: its name and where it draws at the top left, the sections under them
 * (Inputs, Style, Visibility, and any of its own), "Show on the chart" at the
 * foot of that column; the section's rows to the right; and a footer with
 * Restore default, a note that changes apply at once, Remove indicator and
 * Done. Nothing waits for an Ok: every change is made as it is set.
 */
import { For, Show, type JSX, onCleanup, onMount } from 'solid-js';
import { Portal } from 'solid-js/web';
import { tl } from '../lib/i18n';
import { Icon } from '../lib/icons';
import { SHOW_INTERVALS } from '../lib/study-visibility';
import './indicator-dialog.css';

export interface DialogSection {
  id: string;
  label: string;
}

export function IndicatorDialog(props: {
  title: string;
  /** "Main chart" or "Sub-pane". */
  place: string;
  sections: DialogSection[];
  section: string;
  onSection(id: string): void;
  shown: boolean;
  onShown(on: boolean): void;
  onRestore(): void;
  onRemove?: () => void;
  onDone(): void;
  children: JSX.Element;
}) {
  const close = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      props.onDone();
    }
  };
  onMount(() => window.addEventListener('keydown', close, true));
  onCleanup(() => window.removeEventListener('keydown', close, true));
  const heading = () => props.sections.find((s) => s.id === props.section)?.label ?? '';
  return (
    <Portal>
      <div class="isd-backdrop" onPointerDown={() => props.onDone()}>
        <div class="isd" role="dialog" aria-label={props.title} onPointerDown={(e) => e.stopPropagation()} onWheel={(e) => e.stopPropagation()}>
          <aside class="isd-side">
            <div class="isd-title">{props.title}</div>
            <div class="isd-place">{tl(props.place)}</div>
            <nav class="isd-nav">
              <For each={props.sections}>
                {(s) => (
                  <button classList={{ on: s.id === props.section }} onClick={() => props.onSection(s.id)}>
                    {tl(s.label)}
                  </button>
                )}
              </For>
            </nav>
            <span class="isd-grow" />
            <label class="isd-shown">
              <span>{tl('Show on the chart')}</span>
              <Switch on={props.shown} onChange={props.onShown} label={tl('Show on the chart')} />
            </label>
          </aside>
          <section class="isd-main">
            <header>
              <span class="isd-heading">{tl(heading())}</span>
              <button class="isd-x" aria-label={tl('Close')} onClick={() => props.onDone()}>
                <Icon name="close" size={14} />
              </button>
            </header>
            <div class="isd-body">{props.children}</div>
            <footer>
              <button class="isd-restore" onClick={() => props.onRestore()}>
                {tl('Restore default')}
              </button>
              <span class="isd-note">{tl('Changes apply at once')}</span>
              <span class="isd-grow" />
              <Show when={props.onRemove}>
                {(remove) => (
                  <button class="isd-remove" onClick={() => remove()()}>
                    {tl('Remove indicator')}
                  </button>
                )}
              </Show>
              <button class="isd-done" onClick={() => props.onDone()}>
                {tl('Done')}
              </button>
            </footer>
          </section>
        </div>
      </div>
    </Portal>
  );
}

/** An on/off switch, as the reference draws them. */
export function Switch(props: { on: boolean; onChange(on: boolean): void; label?: string }) {
  return (
    <button class="isd-switch" role="switch" aria-checked={props.on} aria-label={props.label} classList={{ on: props.on }} onClick={(e) => {
      e.preventDefault();
      props.onChange(!props.on);
    }}>
      <span />
    </button>
  );
}

/** A choice of a few, side by side. */
export function Segmented<T extends string | number>(props: { value: T; options: readonly { value: T; label: string }[]; onChange(v: T): void; label?: string }) {
  return (
    <div class="isd-seg" role="radiogroup" aria-label={props.label}>
      <For each={props.options}>
        {(o) => (
          <button role="radio" aria-checked={o.value === props.value} classList={{ on: o.value === props.value }} onClick={() => props.onChange(o.value)}>
            {tl(o.label)}
          </button>
        )}
      </For>
    </div>
  );
}

/** A row: what it is (and a line saying more, where there is one) on the left, its control on the right. */
export function Row(props: { label: string; hint?: string; children: JSX.Element }) {
  return (
    <div class="isd-row">
      <div class="isd-label">
        <span>{tl(props.label)}</span>
        <Show when={props.hint}>{(h) => <small>{tl(h())}</small>}</Show>
      </div>
      <div class="isd-ctl">{props.children}</div>
    </div>
  );
}

/** The Visibility section every indicator has. hidden is the mask of SHOW_INTERVALS switched off. */
export function VisibilitySection(props: { shown: boolean; onShown(on: boolean): void; hidden: number; onHidden(mask: number): void; children?: JSX.Element }) {
  return (
    <>
      <Row label="Show on the chart" hint="Off only stops drawing it; the indicator stays in the list">
        <Switch on={props.shown} onChange={props.onShown} label={tl('Show on the chart')} />
      </Row>
      <div class="isd-row isd-col">
        <div class="isd-label">
          <span>{tl('Show by interval')}</span>
          <small>{tl('The indicator is not drawn on the intervals switched off.')}</small>
        </div>
        <div class="isd-intervals">
          <For each={SHOW_INTERVALS}>
            {(interval, i) => {
              const bit = () => 1 << i();
              return (
                <button classList={{ on: (props.hidden & bit()) === 0 }} aria-pressed={(props.hidden & bit()) === 0} onClick={() => props.onHidden(props.hidden ^ bit())}>
                  {interval}
                </button>
              );
            }}
          </For>
        </div>
      </div>
      {props.children}
    </>
  );
}
