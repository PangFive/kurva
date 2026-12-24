/**
 * OpenMarket-style "Share this view" modal for chart screenshots:
 * frozen-at-click 4K preview canvas, 4 persisted overlay/watermark switches
 * (Symbol watermark, Fills, Positions, Orders), and 3 actions
 * (Copy, Download, Copy link).
 */
import { createEffect, createSignal, onCleanup, Show, untrack } from 'solid-js';
import { Portal } from 'solid-js/web';
import { errorText } from '../lib/api';
import { copyChartBlob, downloadBlob, loadSharePrefs, saveSharePrefs, type SharePrefs } from '../lib/capture';
import { tl } from '../lib/i18n';
import { Icon } from '../lib/icons';
import { toast } from '../lib/toasts';

export type { SharePrefs };

async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to execCommand fallback.
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    ta.remove();
    return ok;
  } catch {
    return false;
  }
}

function ShareSwitch(props: { label: string; on: boolean; onToggle: () => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.on}
      class="sh-toggle"
      classList={{ on: props.on }}
      onClick={props.onToggle}
    >
      <span class="sh-toggle-label">{props.label}</span>
      <span class="sh-pill" aria-hidden="true">
        <span class="sh-pill-txt">{props.on ? 'ON' : 'OFF'}</span>
        <span class="sh-pill-dot" />
      </span>
    </button>
  );
}

export function ShareModal(props: {
  market: string;
  symbol: string;
  timeframe: string;
  tfLabel: string;
  fileName: string;
  render: (prefs: SharePrefs) => Promise<Blob>;
  onClose: () => void;
}) {
  const [prefs, setPrefs] = createSignal<SharePrefs>(loadSharePrefs());
  const [previewUrl, setPreviewUrl] = createSignal<string | null>(null);
  const [rendering, setRendering] = createSignal(true);
  const [busy, setBusy] = createSignal<'copy' | 'download' | 'link' | null>(null);
  const [done, setDone] = createSignal<'copy' | 'link' | null>(null);
  const [err, setErr] = createSignal<string | null>(null);

  let renderSeq = 0;
  let currentUrl: string | null = null;
  let currentBlobPromise: Promise<Blob> | null = null;
  let doneTimer: number | undefined;

  const setUrl = (next: string | null) => {
    if (currentUrl) URL.revokeObjectURL(currentUrl);
    currentUrl = next;
    setPreviewUrl(next);
  };

  onCleanup(() => {
    renderSeq += 1;
    if (currentUrl) URL.revokeObjectURL(currentUrl);
    if (doneTimer !== undefined) clearTimeout(doneTimer);
  });

  const flashDone = (kind: 'copy' | 'link') => {
    setDone(kind);
    if (doneTimer !== undefined) clearTimeout(doneTimer);
    doneTimer = window.setTimeout(() => setDone(null), 1800);
  };

  const toggle = (key: keyof SharePrefs) => {
    setPrefs((prev) => {
      const next = { ...prev, [key]: !prev[key] };
      saveSharePrefs(next);
      return next;
    });
  };

  // Re-composite preview from the frozen click-time snapshot whenever a toggle changes.
  // Because `props.render` returns a cached 4K PNG Promise, Copy & Download reuse this
  // exact frozen blob with zero re-capture and zero live price drift.
  createEffect(() => {
    const p = prefs();
    const seq = ++renderSeq;
    setRendering(true);
    setErr(null);
    const promise = untrack(() => props.render(p));
    currentBlobPromise = promise;
    void promise
      .then((blob) => {
        if (seq !== renderSeq) return;
        setUrl(URL.createObjectURL(blob));
        setRendering(false);
      })
      .catch((e) => {
        if (seq !== renderSeq) return;
        setErr(errorText(e));
        setRendering(false);
      });
  });

  const shareLink = () => {
    const url = new URL(location.pathname || '/', location.origin);
    url.searchParams.set('market', props.market);
    url.searchParams.set('tf', props.timeframe);
    return url.toString();
  };

  const activeBlob = () => currentBlobPromise ?? props.render(prefs());

  const onCopyImage = () => {
    if (busy()) return;
    setBusy('copy');
    const promise = activeBlob();
    const copied = copyChartBlob(promise);
    void Promise.all([promise, copied]).then(
      ([, ok]) => {
        setBusy(null);
        if (ok) {
          flashDone('copy');
          toast({ tone: 'info', title: tl('Copied to clipboard'), body: tl('4K PNG chart image is ready to paste.') }, 3_500);
        } else {
          toast({ tone: 'warn', title: tl('Clipboard blocked'), body: tl('Your browser blocked image copy — use Download instead.') }, 4_500);
        }
      },
      (e) => {
        setBusy(null);
        toast({ tone: 'warn', title: tl('Picture not taken'), body: errorText(e) });
      },
    );
  };

  const onDownload = () => {
    if (busy()) return;
    setBusy('download');
    void activeBlob()
      .then((blob) => {
        downloadBlob(blob, props.fileName);
        toast({ tone: 'info', title: tl('Chart saved'), body: tl('Downloaded as 4K PNG.') }, 3_500);
      })
      .catch((e) => toast({ tone: 'warn', title: tl('Picture not taken'), body: errorText(e) }))
      .finally(() => setBusy(null));
  };

  const onCopyLink = () => {
    if (busy()) return;
    setBusy('link');
    void copyText(shareLink()).then((ok) => {
      setBusy(null);
      if (ok) {
        flashDone('link');
        toast({ tone: 'info', title: tl('Link copied'), body: `${props.symbol} ${props.tfLabel}` }, 3_000);
      } else {
        toast({ tone: 'warn', title: tl('Copy failed'), body: tl('Could not write link to clipboard.') });
      }
    });
  };

  return (
    <Portal>
      <div
        class="backdrop sh-backdrop"
        onPointerDown={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <div
          class="sh-modal"
          role="dialog"
          aria-modal="true"
          aria-label={tl('Share this view')}
          tabIndex={-1}
          ref={(el) => queueMicrotask(() => el.focus())}
          onPointerDown={(e) => e.stopPropagation()}
          onWheel={(e) => e.stopPropagation()}
          onKeyDown={(e) => {
            if (e.key !== 'Escape') return;
            e.preventDefault();
            e.stopPropagation();
            props.onClose();
          }}
        >
          <header class="sh-head">
            <div class="sh-head-copy">
              <h2>{tl('Share this view')}</h2>
              <p>{tl('Easily share your chart insights with others.')}</p>
            </div>
            <button
              type="button"
              class="sh-close"
              aria-label={tl('Close')}
              data-tip="Close · Esc"
              onClick={props.onClose}
            >
              <Icon name="close" size={16} />
            </button>
          </header>

          <div class="sh-stage" classList={{ loading: rendering() }}>
            <Show when={previewUrl()}>
              {(src) => <img class="sh-preview" src={src()} alt={`${props.symbol} ${props.tfLabel}`} draggable={false} />}
            </Show>
            <Show when={!previewUrl() && !err()}>
              <div class="sh-placeholder">{tl('Rendering preview…')}</div>
            </Show>
            <Show when={err()}>
              {(msg) => <div class="sh-err">{msg()}</div>}
            </Show>
            <Show when={rendering() && previewUrl()}>
              <span class="sh-updating">{tl('Updating…')}</span>
            </Show>
          </div>

          <div class="sh-controls">
            <div class="sh-toggles">
              <ShareSwitch label={tl('Symbol watermark')} on={prefs().watermark} onToggle={() => toggle('watermark')} />
              <ShareSwitch label={tl('Fills')} on={prefs().fills} onToggle={() => toggle('fills')} />
              <ShareSwitch label={tl('Positions')} on={prefs().positions} onToggle={() => toggle('positions')} />
              <ShareSwitch label={tl('Orders')} on={prefs().orders} onToggle={() => toggle('orders')} />
            </div>

            <div class="sh-actions">
              <button type="button" class="sh-btn" disabled={busy() !== null} onClick={onCopyImage}>
                <Icon name={done() === 'copy' ? 'check' : 'copy'} size={14} />
                <span>{done() === 'copy' ? tl('Copied') : tl('Copy')}</span>
              </button>
              <button type="button" class="sh-btn" disabled={busy() !== null} onClick={onDownload}>
                <Icon name="download" size={14} />
                <span>{busy() === 'download' ? tl('Saving…') : tl('Download')}</span>
              </button>
              <button type="button" class="sh-btn" disabled={busy() !== null} onClick={onCopyLink}>
                <Icon name={done() === 'link' ? 'check' : 'link'} size={14} />
                <span>{done() === 'link' ? tl('Copied') : tl('Copy link')}</span>
              </button>
            </div>
          </div>
        </div>
      </div>
    </Portal>
  );
}
