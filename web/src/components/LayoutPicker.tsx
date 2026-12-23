/**
 * The workspace's layout menu, opened from its name in the top bar: templates
 * of one chart to twenty, as TradingView has them, and what every chart keeps
 * in step. The side panels keep their place at the right; see
 * workspace/templates.
 */
import { For } from 'solid-js';
import type { SyncState } from '../workspace/model';
import { doc, setSync, update } from '../workspace/store';
import { applyTemplate, cellRects, surplus, TEMPLATES, type Template } from '../workspace/templates';
import { tl, tlf } from '../lib/i18n';
import { confirmDialog } from '../lib/dialog';

/** The template's cells, drawn small. */
function TemplateIcon(props: { template: Template }) {
  return (
    <svg class="ic" viewBox="0 0 26 18" width="26" height="18" aria-hidden="true">
      <For each={cellRects(props.template.shape)}>
        {([x, y, w, h]) => <rect x={1 + x * 24} y={1 + y * 16} width={w * 24} height={h * 16} rx="2" fill="currentColor" fill-opacity="0.14" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round" />}
      </For>
    </svg>
  );
}

const SYNCS: { key: keyof SyncState; label: string; tip: string }[] = [
  { key: 'symbol', label: 'Symbol', tip: 'Every chart on one ticker: change it on one and they all change' },
  { key: 'interval', label: 'Interval', tip: 'Every chart on one timeframe' },
  { key: 'crosshair', label: 'Crosshair', tip: 'Point at one chart and every chart shows that moment' },
  { key: 'time', label: 'Time', tip: 'Scroll one chart and every chart scrolls to the same moment, each at its own zoom' },
];

export function LayoutPicker(props: { onClose(): void }) {
  const counts = [...new Set(TEMPLATES.map((t) => t.count))];
  const pick = async (t: Template) => {
    const n = surplus(doc, t);
    if (n > 0) {
      const ok = await confirmDialog({
        title: tl('Change layout'),
        message: `This layout has room for ${t.count} chart${t.count > 1 ? 's' : ''}: the last ${n} will be closed. Their drawings stay with their tickers.`,
        confirmLabel: tl('Apply'),
      });
      if (!ok) return;
    }
    update((d) => void applyTemplate(d, t));
    props.onClose();
  };
  return (
    <div class="menu layout-menu" onPointerDown={(e) => e.stopPropagation()}>
      <div class="cap">{tl('Charts on screen')}</div>
      <For each={counts}>
        {(count) => (
          <div class="lm-row">
            <span class="lm-count num">{count}</span>
            <For each={TEMPLATES.filter((t) => t.count === count)}>
              {(t) => (
                <button class="lm-tpl" data-tip={tl(t.label)} aria-label={tlf('{0}: {1} chart{2}', t.label, t.count, t.count > 1 ? 's' : '')} onClick={() => void pick(t)}>
                  <TemplateIcon template={t} />
                </button>
              )}
            </For>
          </div>
        )}
      </For>
      <div class="cap lm-sync-cap">{tl('Keep in step')}</div>
      <For each={SYNCS}>
        {(s) => (
          <button class="lm-sync" role="switch" aria-checked={doc.sync[s.key]} data-tip={s.tip} onClick={() => setSync(s.key, !doc.sync[s.key])}>
            <span>{tl(s.label)}</span>
            <span class="switch" classList={{ on: doc.sync[s.key] }} />
          </button>
        )}
      </For>
    </div>
  );
}
