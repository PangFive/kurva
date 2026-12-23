/**
 * Standalone single-panel window opened via `?widget=<panelId>`.
 * Displays one panel full-window with a thin header and no workspace chrome.
 */
import { createEffect, createSignal, onCleanup, Show } from 'solid-js';
import { setMobile } from '../app/ui';
import { Icon } from '../lib/icons';
import { tl, tlf } from '../lib/i18n';
import { MOBILE_QUERY, PanelView, panelTitle } from './Layout';
import { doc, focusPanel } from './store';

export function WidgetPage(props: { panelId: string }) {
  const media = matchMedia(MOBILE_QUERY);
  const [narrow, setNarrow] = createSignal(media.matches);
  setMobile(media.matches);
  const onMediaChange = () => setNarrow(media.matches);
  media.addEventListener('change', onMediaChange);
  onCleanup(() => {
    media.removeEventListener('change', onMediaChange);
    setMobile(false);
  });
  createEffect(() => setMobile(narrow()));

  const panel = () => doc.panels[props.panelId];
  const backHref = () => location.pathname || '/';

  createEffect(() => {
    const p = panel();
    if (p) focusPanel(p.id);
    document.title = p ? `${panelTitle(p)} — Muara` : 'Muara';
  });

  return (
    <div class="widget-page">
      <header class="widget-head">
        <Show
          when={panel()}
          fallback={<span class="widget-title muted">{tl('Widget')}</span>}
        >
          {(p) => (
            <span class="widget-title-wrap">
              <Show when={p().link}>
                {(color) => (
                  <span
                    class="widget-link"
                    style={{ color: `var(--link-${color()})` }}
                    data-tip={tlf('Linked to the {0} group', color())}
                    aria-hidden="true"
                  >
                    <Icon name="link" size={12} stroke={2.2} />
                  </span>
                )}
              </Show>
              <span class="widget-title">{panelTitle(p())}</span>
            </span>
          )}
        </Show>
        <span class="spacer" />
        <a class="widget-back" href={backHref()}>
          {tl('Back to terminal')}
        </a>
      </header>
      <main class="widget-body">
        <Show
          when={panel()}
          keyed
          fallback={
            <div class="widget-empty">
              <p>{tl('This widget is no longer in the workspace')}</p>
              <a class="widget-back" href={backHref()}>
                {tl('Back to terminal')}
              </a>
            </div>
          }
        >
          {(p) => <PanelView panel={p} />}
        </Show>
      </main>
    </div>
  );
}
