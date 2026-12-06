import { createSignal, onCleanup, onMount, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { activeDialog, finishDialog, type DialogRequest } from '../lib/dialog';
import { tl } from '../lib/i18n';
import { Icon } from '../lib/icons';

function DialogBox(props: { req: DialogRequest }) {
  const req = props.req;
  const [text, setText] = createSignal(req.kind === 'prompt' ? (req.initial ?? '') : '');
  let input: HTMLInputElement | undefined;
  let confirmBtn: HTMLButtonElement | undefined;
  let cancelBtn: HTMLButtonElement | undefined;

  const cancel = () => finishDialog(req.kind === 'confirm' ? false : null);
  const submit = () => {
    if (req.kind === 'confirm') finishDialog(true);
    else finishDialog(text());
  };

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        cancel();
        return;
      }
      if (req.kind === 'confirm' && e.key === 'Enter' && document.activeElement !== cancelBtn) {
        e.preventDefault();
        e.stopImmediatePropagation();
        submit();
      }
    };
    window.addEventListener('keydown', onKey, true);
    onCleanup(() => window.removeEventListener('keydown', onKey, true));
    if (req.kind === 'prompt' && input) {
      input.focus();
      input.select();
    } else {
      confirmBtn?.focus();
    }
  });

  const title = () => req.title ?? tl(req.kind === 'confirm' ? 'Confirm' : 'Enter value');
  const confirmLabel = () => req.confirmLabel ?? tl(req.kind === 'confirm' ? 'Confirm' : 'Save');
  const cancelLabel = () => req.cancelLabel ?? tl('Cancel');
  const danger = () => req.kind === 'confirm' && Boolean(req.danger);

  return (
    <Portal>
      <div
        class="backdrop mx-dialog-backdrop"
        onPointerDown={(e) => {
          e.stopPropagation();
          cancel();
        }}
        onWheel={(e) => e.stopPropagation()}
      >
        <form
          class="dialog narrow mx-confirm-dialog"
          role={req.kind === 'confirm' ? 'alertdialog' : 'dialog'}
          aria-modal="true"
          aria-label={title()}
          onPointerDown={(e) => e.stopPropagation()}
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          <header class="mx-dialog-head">
            <span class="title">{title()}</span>
            <button type="button" class="mx-dialog-close" aria-label={cancelLabel()} onClick={cancel}>
              <Icon name="close" size={12} stroke={2.2} />
            </button>
          </header>
          <div class="mx-dialog-body">
            <Show when={req.message}>
              <p class="mx-dialog-msg">{req.message}</p>
            </Show>
            <Show when={req.kind === 'prompt'}>
              <input
                ref={(el) => (input = el)}
                class="mx-dialog-input"
                value={text()}
                placeholder={req.kind === 'prompt' ? (req.placeholder ?? '') : ''}
                maxLength={req.kind === 'prompt' ? (req.maxLength ?? 120) : undefined}
                onInput={(e) => setText(e.currentTarget.value)}
              />
            </Show>
          </div>
          <footer class="mx-dialog-foot">
            <span class="mx-dialog-hint">{tl('↵ confirm · esc cancel')}</span>
            <div class="mx-dialog-acts">
              <button ref={(el) => (cancelBtn = el)} type="button" class="mx-dialog-btn" onClick={cancel}>
                {cancelLabel()}
              </button>
              <button ref={(el) => (confirmBtn = el)} type="submit" class="mx-dialog-btn" classList={{ primary: !danger(), danger: danger() }}>
                {confirmLabel()}
              </button>
            </div>
          </footer>
        </form>
      </div>
    </Portal>
  );
}

export function ConfirmDialog() {
  return <Show when={activeDialog()} keyed>{(req) => <DialogBox req={req} />}</Show>;
}
