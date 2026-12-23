/**
 * The workspaces along the top bar: a tab each, a menu under `+` to start a
 * new one — blank, a copy of the one in use, or from a template — and the
 * templates dialog, the reader's own over the four built in, each with a
 * picture of what it opens.
 */
import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, type JSX } from 'solid-js';
import { Portal } from 'solid-js/web';
import { useDismiss } from '../lib/dismiss';
import { confirmDialog, promptDialog } from '../lib/dialog';
import { tl, tlf } from '../lib/i18n';
import { Icon, type IconName } from '../lib/icons';
import { toast } from '../lib/toasts';
import { formatDateTime } from '../lib/timezone';
import {
  activeWorkspace,
  blankWorkspace,
  builtinTemplates,
  closeWorkspace,
  deleteTemplate,
  duplicateWorkspace,
  myTemplates,
  openTemplate,
  overwriteTemplate,
  renameTemplate,
  renameWorkspace,
  saveTemplate,
  switchWorkspace,
  templateMeta,
  templateShows,
  workspaceTabs,
  type Look,
  type Template,
} from '../workspace/workspaces';
import './workspaces.css';
import '../workspace/tab-shape.css';

const [dialog, setDialog] = createSignal<'manage' | 'save' | null>(null);

const failed = (e: unknown) => toast({ tone: 'warn', title: 'Workspace not opened', body: e instanceof Error ? e.message : String(e) });

/** The tabs, the arrows that scroll them, and `+`. */
export function WorkspaceTabs() {
  const [menu, setMenu] = createSignal(false);
  const [overflow, setOverflow] = createSignal(false);
  const [fadeL, setFadeL] = createSignal(false);
  const [fadeR, setFadeR] = createSignal(false);
  useDismiss(menu, () => setMenu(false));
  let strip!: HTMLElement;
  const measure = () => {
    setOverflow(strip.scrollWidth > strip.clientWidth + 1);
    // A tab cut off at an end of the strip fades out instead of ending hard against ‹ ›.
    setFadeL(strip.scrollLeft > 1);
    setFadeR(strip.scrollLeft + strip.clientWidth < strip.scrollWidth - 1);
  };
  onMount(() => {
    measure();
    let frame = 0;
    const schedule = () => {
      if (frame === 0) frame = requestAnimationFrame(() => { frame = 0; measure(); });
    };
    const ro = new ResizeObserver(schedule);
    ro.observe(strip);
    strip.addEventListener('scroll', measure, { passive: true });
    onCleanup(() => strip.removeEventListener('scroll', measure));
    // Mouse wheel turns the strip sideways; a trackpad's own sideways swipe is left alone.
    const wheel = (e: WheelEvent) => {
      if (strip.scrollWidth <= strip.clientWidth + 1 || Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
      e.preventDefault();
      strip.scrollLeft += e.deltaY;
    };
    strip.addEventListener('wheel', wheel, { passive: false });
    onCleanup(() => {
      if (frame !== 0) cancelAnimationFrame(frame);
      ro.disconnect();
      strip.removeEventListener('wheel', wheel);
    });
  });
  createEffect(() => {
    workspaceTabs();
    queueMicrotask(measure);
  });
  createEffect(on(activeWorkspace, () => queueMicrotask(() => strip.querySelector('.mx-ws-tab.on')?.scrollIntoView({ inline: 'nearest', block: 'nearest' }))));
  const rename = async (id: string, name: string) => {
    const next = await promptDialog({ title: tl('Rename workspace'), initial: name, placeholder: tl('Workspace name'), maxLength: 40, confirmLabel: tl('Rename') });
    if (next?.trim()) renameWorkspace(id, next.trim());
  };
  const close = async (id: string, name: string) => {
    const ok = await confirmDialog({
      title: tlf('Close {0}', name),
      message: tlf('Close {0}? Its layout and the drawings made in it are deleted.', name),
      confirmLabel: tl('Close'),
      danger: true,
    });
    if (!ok) return;
    void closeWorkspace(id);
  };
  return (
    <>
      <Show when={overflow()}>
        <button class="mx-ws-add wst-scroll" data-tip="Scroll workspaces left" aria-label="Scroll left" onClick={() => strip.scrollBy({ left: -160, behavior: 'smooth' })}>
          ‹
        </button>
      </Show>
      <nav class="mx-ws-tabs" classList={{ 'fade-l': fadeL(), 'fade-r': fadeR() }} aria-label="Workspaces" ref={strip}>
        <For each={workspaceTabs()}>
          {(tab) => (
            <div
              class="mx-ws-tab wst-tab"
              classList={{ on: tab.id === activeWorkspace() }}
              onClick={(e) => {
                // The padding around the name (and the hidden × of an idle tab on touch) belongs to the tab too.
                if ((e.target as Element).closest('.wst-name, .wst-x')) return;
                switchWorkspace(tab.id);
              }}
              onDblClick={(e) => {
                if (!(e.target as Element).closest('.wst-name, .wst-x')) void rename(tab.id, tab.name);
              }}
            >
              <button
                class="wst-name"
                data-tip={tl('Double-click to rename')}
                onClick={() => switchWorkspace(tab.id)}
                onDblClick={() => void rename(tab.id, tab.name)}
                onAuxClick={(e) => e.button === 1 && workspaceTabs().length > 1 && void close(tab.id, tab.name)}
              >
                <Icon name="layout" size={14} />
                <span class="wst-label">{tab.name}</span>
              </button>
              <Show when={workspaceTabs().length > 1}>
                <button class="wst-x" aria-label={tlf('Close {0}', tab.name)} data-tip={tlf('Close {0}', tab.name)} onClick={() => void close(tab.id, tab.name)}>
                  <Icon name="close" size={9} stroke={2.4} />
                </button>
              </Show>
            </div>
          )}
        </For>
      </nav>
      <Show when={overflow()}>
        <button class="mx-ws-add wst-scroll" data-tip="Scroll workspaces right" aria-label="Scroll right" onClick={() => strip.scrollBy({ left: 160, behavior: 'smooth' })}>
          ›
        </button>
      </Show>
      <span class="wst-div" aria-hidden="true" />
      <span class="wst-at">
        <button class="mx-ws-add" classList={{ on: menu() }} data-tip={tl('New workspace')} aria-label={tl('New workspace')} onPointerDown={(e) => e.stopPropagation()} onClick={() => setMenu(!menu())}>
          <svg class="wst-plus" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" aria-hidden="true">
            <path d="M7 2.5v9M2.5 7h9" />
          </svg>
        </button>
        <Show when={menu()}>
          <WorkspaceMenu onClose={() => setMenu(false)} />
        </Show>
      </span>
      <Show when={dialog() === 'manage'}>
        <TemplatesDialog />
      </Show>
      <Show when={dialog() === 'save'}>
        <SaveTemplateDialog />
      </Show>
    </>
  );
}

/** Under `+`: a blank workspace, a copy, the reader's three latest templates, the four built in, and all of them. */
export function WorkspaceMenu(props: { onClose(): void; inSheet?: boolean }) {
  const run = (f: () => Promise<void>) => () => {
    props.onClose();
    f().catch(failed);
  };
  const latest = () => myTemplates().slice(0, 3);
  return (
    <div
      classList={{ 'wst-menu': !props.inSheet, 'wst-sheet': props.inSheet }}
      role={props.inSheet ? undefined : 'menu'}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <button role={props.inSheet ? undefined : 'menuitem'} class="wst-item" autofocus={!props.inSheet} onClick={run(blankWorkspace)}>
        <Icon name="plus" size={13} />
        <span class="wst-grow">{tl('Blank workspace')}</span>
        <Show when={!props.inSheet}>
          <span class="wst-meta">↵</span>
        </Show>
      </button>
      <button role={props.inSheet ? undefined : 'menuitem'} class="wst-item" onClick={run(duplicateWorkspace)}>
        <Icon name="copy" size={13} />
        <span class="wst-grow">{tl('Duplicate current workspace')}</span>
      </button>
      <div class="wst-sep" />
      <Show when={latest().length > 0}>
        <div class="wst-title">{tl('My templates')}</div>
        <For each={latest()}>
          {(t) => (
            <button role={props.inSheet ? undefined : 'menuitem'} class="wst-item" data-tip={templateMeta(t)} onClick={run(() => openTemplate(t))}>
              <Icon name="layout" size={13} />
              <span class="wst-grow wst-ellipsis">{t.name}</span>
            </button>
          )}
        </For>
        <div class="wst-sep" />
      </Show>
      <div class="wst-title">{tl('Built-in templates')}</div>
      <For each={builtinTemplates()}>
        {(t) => (
          <button role={props.inSheet ? undefined : 'menuitem'} class="wst-item" data-tip={templateShows(t).join(' · ')} onClick={run(() => openTemplate(t))}>
            <Icon name="layers" size={13} />
            <span class="wst-grow wst-ellipsis">{tl(t.name)}</span>
          </button>
        )}
      </For>
      <button
        role={props.inSheet ? undefined : 'menuitem'}
        class="wst-item"
        onClick={() => {
          props.onClose();
          setDialog('manage');
        }}
      >
        <span class="wst-noicon" />
        <span class="wst-grow">{tl('All templates…')}</span>
        <span class="wst-chev">
          <Icon name="chevron" size={12} />
        </span>
      </button>
    </div>
  );
}

/** A dialog over the page, closed by Escape or a press outside it. */
function Sheet(props: { title: string; narrow?: boolean; onClose(): void; children: JSX.Element }) {
  const key = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      props.onClose();
    }
  };
  return (
    <Portal>
      <div class="wst-backdrop" onPointerDown={() => props.onClose()} onKeyDown={key}>
        <div class="wst-dialog" classList={{ narrow: props.narrow }} role="dialog" aria-label={props.title} onPointerDown={(e) => e.stopPropagation()} onWheel={(e) => e.stopPropagation()}>
          <header class="wst-head">
            <span>{props.title}</span>
            <button class="wst-close" aria-label={tl('Close')} onClick={() => props.onClose()}>
              <Icon name="close" size={12} stroke={2.2} />
            </button>
          </header>
          <div class="wst-body">{props.children}</div>
        </div>
      </div>
    </Portal>
  );
}

function TemplatesDialog() {
  const done = () => setDialog(null);
  const open = (t: Template) => {
    done();
    openTemplate(t).catch(failed);
  };
  const mine = () => myTemplates();
  return (
    <Sheet title={tl('Manage templates')} onClose={done}>
      <div class="wst-section">
        <span class="wst-caption">
          {tl('My templates')}
          <Show when={mine().length > 0}>
            <span class="wst-count">{mine().length}</span>
          </Show>
        </span>
        <span class="wst-grow" />
        <button class="wst-btn inv" onClick={() => setDialog('save')}>
          <Icon name="plus" size={13} />
          {tl('Save current workspace')}
        </button>
      </div>
      <div class="wst-sub">{tl('Kept in this browser only.')}</div>
      <Show when={mine().length > 0} fallback={<div class="wst-empty">{tl('No templates yet')}</div>}>
        <div class="wst-grid">
          <For each={mine()}>{(t) => <Card template={t} onOpen={open} />}</For>
        </div>
      </Show>
      <div class="wst-section">
        <span class="wst-caption">{tl('Built-in templates')}</span>
      </div>
      <div class="wst-grid">
        <For each={builtinTemplates()}>{(t) => <Card template={t} onOpen={open} />}</For>
      </div>
    </Sheet>
  );
}

function Card(props: { template: Template; onOpen(t: Template): void }) {
  const t = () => props.template;
  const own = () => t().source === 'mine';
  const shows = () => templateShows(t()).map((s) => tl(s)).join(' · ');
  const meta = () => [templateMeta(t()), own() && t().time ? formatDateTime(t().time).slice(0, 10) : ''].filter(Boolean).join(' · ');
  const act = (icon: IconName, label: string, f: () => void) => (
    <button
      class="wst-act"
      aria-label={label}
      data-tip={label}
      onClick={(e) => {
        e.stopPropagation();
        f();
      }}
    >
      <Icon name={icon} size={13} />
    </button>
  );
  return (
    <div class="wst-card" role="button" tabindex="0" title={shows()} onClick={() => props.onOpen(t())} onKeyDown={(e) => e.key === 'Enter' && e.target === e.currentTarget && props.onOpen(t())}>
      <Thumb seed={t().id} look={t().look} />
      <span class="wst-card-name">
        <Show when={!own()}>
          <span class="wst-preset">
            <Icon name="layers" size={14} />
          </span>
        </Show>
        <b class="wst-ellipsis">{own() ? t().name : tl(t().name)}</b>
      </span>
      <Show when={shows()}>
        <span class="wst-card-list">{shows()}</span>
      </Show>
      <Show when={meta()}>
        <span class="wst-card-meta">{meta()}</span>
      </Show>
      <Show when={own()}>
        <span class="wst-card-acts">
          {act('pencil', tl('Rename'), () => {
            const cur = t();
            void promptDialog({ title: tl('Rename template'), initial: cur.name, placeholder: tl('Template name'), maxLength: 40, confirmLabel: tl('Rename') }).then((next) => {
              if (next?.trim()) renameTemplate(cur.id, next.trim());
            });
          })}
          {act('reset', tl('Overwrite with current workspace'), () => {
            const cur = t();
            void confirmDialog({
              title: tl('Overwrite template'),
              message: tlf('Overwrite template "{0}" with the current workspace?', cur.name),
              confirmLabel: tl('Overwrite'),
              danger: true,
            }).then((ok) => {
              if (!ok) return;
              void overwriteTemplate(cur.id).then(() => toast({ tone: 'info', title: tlf('"{0}" updated', cur.name) }));
            });
          })}
          {act('trash', tl('Delete'), () => {
            const cur = t();
            void confirmDialog({
              title: tl('Delete template'),
              message: tlf('Delete template "{0}"?', cur.name),
              confirmLabel: tl('Delete'),
              danger: true,
            }).then((ok) => ok && deleteTemplate(cur.id));
          })}
        </span>
      </Show>
    </div>
  );
}

function SaveTemplateDialog() {
  const [name, setName] = createSignal(workspaceTabs().find((w) => w.id === activeWorkspace())?.name ?? '');
  const [drawings, setDrawings] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const back = () => setDialog('manage');
  const save = async () => {
    if (busy()) return;
    setBusy(true);
    try {
      await saveTemplate(name(), drawings());
      toast({ tone: 'info', title: tl('Template saved') });
      back();
    } catch (e) {
      setBusy(false);
      toast({ tone: 'warn', title: 'Template not saved', body: e instanceof Error ? e.message : String(e) });
    }
  };
  return (
    <Sheet title={tl('Save as template')} narrow onClose={back}>
      <input class="wst-input" placeholder={tl('Template name')} aria-label={tl('Template name')} value={name()} maxLength={40} autofocus onInput={(e) => setName(e.currentTarget.value)} onKeyDown={(e) => e.key === 'Enter' && void save()} />
      <div class="wst-sub">{tl("The split layout and each chart's symbol, interval, indicators and chart type.")}</div>
      <label class="wst-row">
        <span>{tl('Include drawings')}</span>
        <input type="checkbox" class="wst-switch" checked={drawings()} onChange={(e) => setDrawings(e.currentTarget.checked)} />
      </label>
      <div class="wst-sub">{tl('Kept in this browser only.')}</div>
      <div class="wst-actions">
        <button class="wst-btn" onClick={back}>
          {tl('Cancel')}
        </button>
        <button class="wst-btn inv" disabled={busy()} onClick={() => void save()}>
          {busy() ? tl('Saving…') : tl('Save')}
        </button>
      </div>
    </Sheet>
  );
}

// ---------------------------------------------------------------- the picture

/** Steps from a seed: the same name draws the same picture each time. */
function seeded(seed: string): () => number {
  let h = 2166136261;
  for (let i = 0; i < seed.length; i++) h = Math.imul(h ^ seed.charCodeAt(i), 16777619);
  return () => {
    h = Math.imul(h ^ (h >>> 15), 2246822507);
    h = Math.imul(h ^ (h >>> 13), 3266489909);
    return ((h ^= h >>> 16) >>> 0) / 4294967296;
  };
}

const MAGMA = ['#2d1155', '#5b1f83', '#9c2e7f', '#d8466b', '#f7814d', '#fbd27b', '#fcfdbf'];
const VIRIDIS = ['#26456e', '#1f7a8c', '#22a884', '#7ad151', '#fde725'];
const INKS = ['#f0b90b', '#4aa3df', '#c77dff', '#2ec4b6'];
const ramp = (r: string[], t: number) => r[Math.max(0, Math.min(r.length - 1, Math.floor(t * r.length)))]!;
const ema = (v: number[], n: number) => {
  const k = 2 / (n + 1);
  const out: number[] = [];
  v.forEach((x, i) => out.push(i ? out[i - 1]! + (x - out[i - 1]!) * k : x));
  return out;
};

const W = 202;
const N = 64;

/** What a template opens, drawn small: candles over its heatmaps, its lines, volume and panes. */
function Thumb(props: { seed: string; look: Look }) {
  const parts = createMemo(() => picture(props.seed, props.look));
  return (
    <svg class="wst-thumb" viewBox="0 0 220 104" preserveAspectRatio="none" aria-hidden="true">
      {parts()}
    </svg>
  );
}

function picture(seed: string, look: Look): JSX.Element[] {
  const rand = seeded(seed);
  const drift = (rand() - 0.5) * 0.012;
  const walk: number[] = [];
  let pace = 0;
  let at = 0;
  for (let i = 0; i < N; i++) {
    pace = 0.72 * pace + 0.28 * (rand() - 0.5 + 20 * drift);
    if (rand() > 0.965) pace += (rand() - 0.5) * 1.6;
    walk.push((at += pace));
  }
  const lo = Math.min(...walk);
  const hi = Math.max(...walk);
  const closes = walk.map((v) => 0.12 + ((v - lo) / (hi - lo || 1)) * 0.76);
  const candles = closes.map((c, i) => {
    const o = i ? closes[i - 1]! : c - 0.01;
    const body = Math.abs(c - o);
    return { o, c, hi: Math.max(o, c) + rand() * (0.012 + 0.6 * body), lo: Math.min(o, c) - rand() * (0.012 + 0.6 * body), up: c >= o };
  });
  const vol = candles.map((k) => Math.min(1, 0.18 + 9 * Math.abs(k.c - k.o) + 0.25 * rand()));
  const subs = look.subs ?? [];
  const top = 104 - 15 * subs.length;
  const dx = W / N;
  const x = (i: number) => i * dx + dx / 2;
  const floor = top - (look.volume ? 14 : 4);
  const y = (v: number) => 4 + (1 - v) * (floor - 4);
  const path = (v: number[], to: (n: number) => number, from = 0) =>
    v
      .map((n, i) => [i, n] as const)
      .filter(([i]) => i >= from)
      .map(([i, n], k) => `${k ? 'L' : 'M'}${x(i).toFixed(1)} ${to(n).toFixed(1)}`)
      .join('');
  const tone = (up: boolean) => (up ? 'wst-up' : 'wst-down');
  const heat = look.heat ?? [];
  const out: JSX.Element[] = [];

  if (heat.includes('liq')) out.push(<rect x={0} y={0} width={W} height={top} fill="#170a2a" />);
  else if (heat.includes('book')) out.push(<rect x={0} y={0} width={W} height={top} fill="#0c1726" />);
  for (let g = 1; g <= 3; g++) {
    const gy = 4 + (g / 4) * (floor - 4);
    out.push(<line x1={0} x2={W} y1={gy} y2={gy} class="wst-grid-line" />);
  }
  if (heat.includes('liq')) {
    for (let k = 0; k < 26; k++) {
      const level = 0.08 + 0.84 * rand();
      const start = Math.floor(N * rand() * 0.75);
      let end = N;
      for (let i = start + 1; i < N; i++) {
        if (candles[i]!.lo <= level && candles[i]!.hi >= level) {
          end = i;
          break;
        }
      }
      if (end - start < 3) continue;
      const weight = Math.pow(rand(), 1.6) * (end === N ? 1 : 0.85);
      out.push(<rect x={x(start) - dx / 2} y={y(level) - 1} width={(end - start) * dx} height={1.6 + 1.6 * weight} fill={ramp(MAGMA, 0.15 + 0.85 * weight)} opacity={heat.length > 1 ? 0.8 : 1} />);
    }
  }
  if (heat.includes('book')) {
    candles.forEach((k, i) => {
      for (let s = -7; s <= 7; s++) {
        if (!s) continue;
        const level = k.c + 0.028 * s + (rand() - 0.5) * 0.01;
        if (level < 0.03 || level > 0.97) continue;
        const weight = Math.exp(-Math.abs(s) / 3.2) * rand();
        if (weight >= 0.12) out.push(<rect x={x(i) - dx / 2} y={y(level) - 1.2} width={dx + 0.2} height={2.4} fill={ramp(VIRIDIS, 1.15 * weight)} opacity={heat.length > 1 ? 0.55 : 0.9} />);
      }
    });
  }
  if (look.profile) {
    const bins = Array.from({ length: 18 }, () => 0);
    closes.forEach((c) => bins[Math.min(17, Math.floor(((c - 0.1) / 0.8) * 18))]!++);
    const most = Math.max(...bins);
    bins.forEach((b, i) => {
      const w = (b / most) * 64.64;
      out.push(<rect x={W - w} y={y(0.1 + ((i + 1) / 18) * 0.8)} width={w} height={((floor - 4) * 0.8) / 18 - 0.8} fill={b === most ? INKS[0] : INKS[1]} opacity={b === most ? 0.4 : 0.25} />);
    });
  }
  if (look.band) {
    const mid = closes.map((_, i) => {
      const w = closes.slice(Math.max(0, i - 19), i + 1);
      return w.reduce((a, b) => a + b, 0) / w.length;
    });
    const dev = closes.map((_, i) => {
      const w = closes.slice(Math.max(0, i - 19), i + 1);
      return Math.sqrt(w.reduce((a, b) => a + (b - mid[i]!) ** 2, 0) / w.length);
    });
    const up = mid.map((m, i) => m + 2 * dev[i]! + 0.02);
    const dn = mid.map((m, i) => m - 2 * dev[i]! - 0.02);
    const ring = [...up.map((v, i) => `${x(i).toFixed(1)} ${y(v).toFixed(1)}`), ...dn.map((v, i) => `${x(i).toFixed(1)} ${y(v).toFixed(1)}`).reverse()];
    out.push(<path d={`M${ring.join('L')}Z`} fill={INKS[1]} opacity={0.08} />);
    out.push(<path d={path(up, y)} fill="none" stroke={INKS[1]} stroke-width={0.8} opacity={0.7} />);
    out.push(<path d={path(dn, y)} fill="none" stroke={INKS[1]} stroke-width={0.8} opacity={0.7} />);
  }
  candles.forEach((k, i) =>
    out.push(
      <g class={tone(k.up)}>
        <line x1={x(i)} x2={x(i)} y1={y(k.hi)} y2={y(k.lo)} stroke="currentColor" stroke-width={0.7} />
        <rect x={x(i) - 0.34 * dx} y={y(Math.max(k.o, k.c))} width={0.68 * dx} height={Math.max(0.8, Math.abs(y(k.o) - y(k.c)))} fill="currentColor" />
      </g>,
    ),
  );
  [9, 21, 50].slice(0, look.lines ?? 0).forEach((n, i) => out.push(<path d={path(ema(closes, n), y, Math.min(n, 8))} fill="none" stroke={INKS[i]} stroke-width={1} />));
  if (look.bubbles) {
    const big = candles.map((k, i) => ({ i, m: Math.abs(k.c - k.o) })).sort((a, b) => b.m - a.m).slice(0, 7);
    for (const { i, m } of big) {
      const k = candles[i]!;
      out.push(<circle class={tone(k.up)} cx={x(i)} cy={y((k.o + k.c) / 2)} r={1.6 + Math.min(3, 30 * m)} fill="currentColor" fill-opacity={0.22} stroke="currentColor" stroke-width={0.6} />);
    }
  }
  if (look.volume) candles.forEach((k, i) => out.push(<rect class={tone(k.up)} x={x(i) - 0.34 * dx} y={top - 1 - 11 * vol[i]!} width={0.68 * dx} height={11 * vol[i]!} fill="currentColor" opacity={0.45} />));
  const last = candles[N - 1]!;
  out.push(<line x1={0} x2={W} y1={y(last.c)} y2={y(last.c)} class={tone(last.up)} stroke="currentColor" stroke-width={0.6} stroke-dasharray="2 2" opacity={0.8} />);
  for (let g = 1; g <= 3; g++) out.push(<rect x={206} y={4 + (g / 4) * (floor - 4) - 1} width={10} height={2} rx={1} class="wst-tick" />);
  out.push(<rect x={203} y={y(last.c) - 3.5} width={16} height={7} rx={1.5} class={tone(last.up)} fill="currentColor" />);

  // Under the plot: a histogram, a bounded line, or a filled area, one a pane.
  const slow = ema(closes, 26);
  const macd = ema(closes, 12).map((v, i) => v - slow[i]!);
  const signal = ema(macd, 9);
  const hist = macd.map((v, i) => v - signal[i]!);
  const strength = closes.map((_, i) => {
    let gain = 0;
    let loss = 0;
    for (let j = Math.max(1, i - 13); j <= i; j++) {
      const d = closes[j]! - closes[j - 1]!;
      if (d > 0) gain += d;
      else loss -= d;
    }
    return gain + loss ? gain / (gain + loss) : 0.5;
  });
  const tide = ema(
    closes.map((c, i) => 0.6 * c + (i / N) * 0.4),
    6,
  );
  subs.forEach((kind, s) => {
    const y0 = top + 15 * s;
    const fit = (v: number) => y0 + 2 + (1 - v) * 11;
    out.push(<line x1={0} x2={220} y1={y0 + 0.5} y2={y0 + 0.5} class="wst-sep-line" />);
    if (kind === 'hist') {
      const most = Math.max(...hist.map(Math.abs)) || 1;
      const mid = y0 + 7.5;
      hist.forEach((v, i) => {
        const h = (v / most) * 5.5;
        out.push(<rect class={tone(h >= 0)} x={x(i) - 0.34 * dx} y={h >= 0 ? mid - h : mid} width={0.68 * dx} height={Math.max(0.5, Math.abs(h))} fill="currentColor" opacity={0.75} />);
      });
    } else if (kind === 'line') {
      out.push(<line x1={0} x2={W} y1={fit(0.7)} y2={fit(0.7)} class="wst-grid-line" stroke-dasharray="2 2" />);
      out.push(<line x1={0} x2={W} y1={fit(0.3)} y2={fit(0.3)} class="wst-grid-line" stroke-dasharray="2 2" />);
      out.push(<path d={path(ema(strength, 2 + s), fit, 2)} fill="none" stroke={INKS[(s + 2) % INKS.length]} stroke-width={1} />);
    } else {
      const a = Math.min(...tide);
      const b = Math.max(...tide);
      const v = tide.map((t) => 0.1 + ((t - a) / (b - a || 1)) * 0.8);
      out.push(<path d={`${path(v, fit)}L${x(N - 1)} ${y0 + 15}L${x(0)} ${y0 + 15}Z`} fill={INKS[1]} opacity={0.18} />);
      out.push(<path d={path(v, fit)} fill="none" stroke={INKS[1]} stroke-width={1} />);
    }
  });
  return out;
}
