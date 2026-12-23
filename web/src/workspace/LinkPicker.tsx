/**
 * Link-group colour picker for tabs and single-tab corner controls.
 * Renders its popover into document.body via Portal so overflow-clipping tab
 * lists never cut it off. Supports creating custom link groups and editing
 * any group's name and palette colour inline.
 */
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { useDismiss } from '../lib/dismiss';
import { tl, tlf } from '../lib/i18n';
import { Icon } from '../lib/icons';
import { symbolOf } from '../lib/markets';
import {
  DEFAULT_LINK_COLORS,
  isBuiltinLink,
  LINK_NAME_MAX,
  LINK_PALETTE,
  linkColorOf,
  linkLabelOf,
  MAX_CUSTOM_LINKS,
  type BuiltinLinkColor,
  type LinkColor,
  type Panel,
} from './model';
import { addLinkGroup, doc, marketOf, removeLinkGroup, setPanelLink, timeframeOf, updateLinkGroup } from './store';

const POPOVER_GAP = 4;
const POPOVER_EST_WIDTH = 228;
const POPOVER_EST_HEIGHT = 210;

const [openPickerId, setOpenPickerId] = createSignal<symbol | null>(null);

type FormMode = { kind: 'add' } | { kind: 'edit'; id: LinkColor };

function resolvedHex(id: LinkColor): string {
  const saved = doc.links[id]?.color;
  if (saved) return saved.toLowerCase();
  if (isBuiltinLink(id)) return DEFAULT_LINK_COLORS[id as BuiltinLinkColor];
  return LINK_PALETTE[0]!.hex;
}

function nextUnusedColor(): string {
  const used = new Set(Object.keys(doc.links).map(resolvedHex));
  const free = LINK_PALETTE.find((p) => !used.has(p.hex.toLowerCase()));
  if (free) return free.hex;
  return LINK_PALETTE[Object.keys(doc.links).length % LINK_PALETTE.length]!.hex;
}

export function LinkPicker(props: {
  panel: Panel;
  onOpenChange?: (open: boolean) => void;
}) {
  const pickerId = Symbol('LinkPicker');
  let triggerEl!: HTMLButtonElement;
  let popEl: HTMLDivElement | undefined;
  let nameInputEl: HTMLInputElement | undefined;
  const [open, setOpen] = createSignal(false);
  const [pos, setPos] = createSignal<{ left: number; top: number }>({ left: 0, top: 0 });
  const [cursor, setCursor] = createSignal(0);
  const [form, setForm] = createSignal<FormMode | null>(null);
  const [draftName, setDraftName] = createSignal('');
  const [draftColor, setDraftColor] = createSignal(LINK_PALETTE[0]!.hex);

  const linkIds = createMemo<LinkColor[]>(() => Object.keys(doc.links));
  const choices = createMemo<(LinkColor | null)[]>(() => [null, ...linkIds()]);
  const canAddMore = createMemo(() => linkIds().filter((id) => !isBuiltinLink(id)).length < MAX_CUSTOM_LINKS);

  const setOpenState = (next: boolean) => {
    if (open() === next) return;
    if (next) {
      setOpenPickerId(pickerId);
      window.dispatchEvent(new CustomEvent('muara:popover-open', { detail: pickerId }));
    } else if (openPickerId() === pickerId) {
      setOpenPickerId(null);
    }
    if (!next) setForm(null);
    setOpen(next);
    props.onOpenChange?.(next);
  };

  const close = (restoreFocus = false) => {
    setOpenState(false);
    if (restoreFocus) triggerEl?.focus();
  };

  useDismiss(open, () => close(popEl?.contains(document.activeElement) ?? false));

  createEffect(() => {
    if (!open()) return;
    const onOther = (ev: Event) => {
      if ((ev as CustomEvent).detail !== pickerId) close(false);
    };
    window.addEventListener('muara:popover-open', onOther);
    onCleanup(() => window.removeEventListener('muara:popover-open', onOther));
  });

  const place = () => {
    const r = triggerEl.getBoundingClientRect();
    const w = popEl?.offsetWidth || POPOVER_EST_WIDTH;
    const h = popEl?.offsetHeight || POPOVER_EST_HEIGHT;
    const maxLeft = Math.max(4, window.innerWidth - w - 4);
    const left = Math.max(4, Math.min(r.left, maxLeft));
    let top = r.bottom + POPOVER_GAP;
    if (top + h > window.innerHeight - 4 && r.top - h - POPOVER_GAP >= 4) {
      top = r.top - h - POPOVER_GAP;
    }
    setPos({ left, top });
  };

  const toggle = (e: MouseEvent) => {
    e.stopPropagation();
    if (open()) {
      close(false);
      return;
    }
    const list = choices();
    const currentIdx = list.indexOf(props.panel.link);
    setCursor(currentIdx >= 0 ? currentIdx : 0);
    setForm(null);
    place();
    setOpenState(true);
    requestAnimationFrame(() => {
      place();
      popEl?.focus();
    });
  };

  const select = (value: LinkColor | null) => {
    setPanelLink(props.panel.id, value);
    close(true);
  };

  const openAddForm = (e: MouseEvent) => {
    e.stopPropagation();
    if (!canAddMore()) return;
    setDraftName(`Link ${linkIds().length + 1}`);
    setDraftColor(nextUnusedColor());
    setForm({ kind: 'add' });
    requestAnimationFrame(() => {
      place();
      nameInputEl?.focus();
      nameInputEl?.select();
    });
  };

  const openEditForm = (id: LinkColor, e: MouseEvent) => {
    e.stopPropagation();
    setDraftName(linkLabelOf(doc.links, id));
    setDraftColor(resolvedHex(id));
    setForm({ kind: 'edit', id });
    requestAnimationFrame(() => {
      place();
      nameInputEl?.focus();
      nameInputEl?.select();
    });
  };

  const closeForm = () => {
    setForm(null);
    requestAnimationFrame(() => {
      place();
      popEl?.focus();
    });
  };

  const submitForm = (e?: Event) => {
    e?.preventDefault();
    e?.stopPropagation();
    const mode = form();
    if (!mode) return;
    if (mode.kind === 'add') {
      const id = addLinkGroup({
        name: draftName(),
        color: draftColor(),
        market: marketOf(props.panel),
        timeframe: timeframeOf(props.panel),
      });
      if (id) setPanelLink(props.panel.id, id);
      close(true);
      return;
    }
    updateLinkGroup(mode.id, { name: draftName(), color: draftColor() });
    closeForm();
  };

  const deleteEditing = (e: MouseEvent) => {
    e.stopPropagation();
    const mode = form();
    if (!mode || mode.kind !== 'edit' || isBuiltinLink(mode.id)) return;
    removeLinkGroup(mode.id);
    closeForm();
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (form()) {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeForm();
      }
      return;
    }
    const list = choices();
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        e.stopPropagation();
        setCursor((i) => (i + 1) % list.length);
        break;
      case 'ArrowUp':
        e.preventDefault();
        e.stopPropagation();
        setCursor((i) => (i - 1 + list.length) % list.length);
        break;
      case 'Home':
        e.preventDefault();
        e.stopPropagation();
        setCursor(0);
        break;
      case 'End':
        e.preventDefault();
        e.stopPropagation();
        setCursor(list.length - 1);
        break;
      case 'Enter':
      case ' ':
        e.preventDefault();
        e.stopPropagation();
        select(list[cursor()] ?? null);
        break;
      case 'Tab':
        close(false);
        break;
    }
  };

  createEffect(() => {
    if (!open()) return;
    const onScrollOrResize = () => place();
    window.addEventListener('resize', onScrollOrResize);
    window.addEventListener('scroll', onScrollOrResize, true);
    onCleanup(() => {
      window.removeEventListener('resize', onScrollOrResize);
      window.removeEventListener('scroll', onScrollOrResize, true);
    });
  });

  onCleanup(() => {
    if (openPickerId() === pickerId) setOpenPickerId(null);
    if (open()) props.onOpenChange?.(false);
  });

  const labelOf = (id: LinkColor): string => {
    const custom = doc.links[id]?.name?.trim();
    if (custom) return custom;
    return tl(linkLabelOf(doc.links, id));
  };

  const tip = () => {
    const id = props.panel.link;
    if (!id || !doc.links[id]) return tl('Not linked');
    return tlf('Link group: {0} · {1}', labelOf(id), symbolOf(doc.links[id]!.market));
  };

  const triggerColor = () => {
    const id = props.panel.link;
    return id && doc.links[id] ? linkColorOf(doc.links, id) : undefined;
  };

  return (
    <>
      <button
        ref={triggerEl}
        type="button"
        class="linkchip-btn"
        classList={{ linked: props.panel.link !== null, open: open() }}
        data-tip={tip()}
        aria-label={tip()}
        aria-haspopup="listbox"
        aria-expanded={open()}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={toggle}
      >
        <span
          class="linkchip"
          classList={{ unlinked: props.panel.link === null }}
          style={triggerColor() ? { background: triggerColor() } : undefined}
        />
      </button>

      <Show when={open()}>
        <Portal>
          <div
            ref={(el) => { popEl = el; }}
            class="linkpicker-pop"
            role={form() ? 'dialog' : 'listbox'}
            tabindex={-1}
            aria-label={tl('Link group')}
            style={{ left: `${pos().left}px`, top: `${pos().top}px` }}
            onPointerDown={(e) => e.stopPropagation()}
            onKeyDown={onKeyDown}
          >
            <Show
              when={form()}
              fallback={
                <>
                  <div class="linkpicker-list">
                    <For each={choices()}>
                      {(choice, idx) => {
                        const selected = () => props.panel.link === choice;
                        const market = () => (choice && doc.links[choice] ? symbolOf(doc.links[choice]!.market) : '');
                        const chipBg = () => (choice ? linkColorOf(doc.links, choice) : undefined);
                        return (
                          <>
                            <Show when={idx() === 1}>
                              <div class="linkpicker-sep" />
                            </Show>
                            <div
                              class="linkpicker-item"
                              classList={{ cur: cursor() === idx(), selected: selected() }}
                              onPointerEnter={() => setCursor(idx())}
                            >
                              <button
                                type="button"
                                role="option"
                                aria-selected={selected()}
                                class="linkpicker-row"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  select(choice);
                                }}
                              >
                                <span
                                  class="linkchip"
                                  classList={{ unlinked: choice === null }}
                                  style={chipBg() ? { background: chipBg() } : undefined}
                                />
                                <span class="linkpicker-name">{choice ? labelOf(choice) : tl('Not linked')}</span>
                                <Show when={choice !== null}>
                                  <span class="linkpicker-market">{market()}</span>
                                </Show>
                                <span class="linkpicker-check">
                                  <Show when={selected()}>
                                    <Icon name="check" size={12} stroke={2.4} />
                                  </Show>
                                </span>
                              </button>
                              <Show when={choice !== null}>
                                <button
                                  type="button"
                                  class="linkpicker-edit"
                                  aria-label={tlf('Edit {0}', labelOf(choice!))}
                                  data-tip={tl('Edit name & colour')}
                                  onClick={(e) => openEditForm(choice!, e)}
                                >
                                  <Icon name="pencil" size={11} />
                                </button>
                              </Show>
                            </div>
                          </>
                        );
                      }}
                    </For>
                  </div>
                  <Show when={canAddMore()}>
                    <div class="linkpicker-sep" />
                    <button type="button" class="linkpicker-add" onClick={openAddForm}>
                      <Icon name="plus" size={12} stroke={2.2} />
                      <span>{tl('Add link group')}</span>
                    </button>
                  </Show>
                </>
              }
            >
              {(mode) => (
                <form class="linkpicker-form" onSubmit={submitForm}>
                  <div class="linkpicker-form-head">
                    <span class="linkpicker-form-title">
                      {mode().kind === 'add' ? tl('New link group') : tl('Edit link group')}
                    </span>
                    <button type="button" class="linkpicker-x" aria-label={tl('Cancel')} onClick={closeForm}>
                      <Icon name="close" size={11} />
                    </button>
                  </div>
                  <div class="linkpicker-input-row">
                    <span class="linkchip" style={{ background: draftColor() }} />
                    <input
                      ref={(el) => { nameInputEl = el; }}
                      type="text"
                      class="linkpicker-input"
                      maxLength={LINK_NAME_MAX}
                      placeholder={tl('Group name')}
                      value={draftName()}
                      onInput={(e) => setDraftName(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        e.stopPropagation();
                        if (e.key === 'Escape') {
                          e.preventDefault();
                          closeForm();
                        }
                      }}
                    />
                  </div>
                  <div class="linkpicker-swatches" role="radiogroup" aria-label={tl('Colour')}>
                    <For each={LINK_PALETTE}>
                      {(sw) => {
                        const active = () => draftColor().toLowerCase() === sw.hex.toLowerCase();
                        return (
                          <button
                            type="button"
                            role="radio"
                            aria-checked={active()}
                            aria-label={tl(sw.name)}
                            data-tip={tl(sw.name)}
                            class="linkpicker-swatch"
                            classList={{ on: active() }}
                            style={{ background: sw.hex }}
                            onClick={() => setDraftColor(sw.hex)}
                          />
                        );
                      }}
                    </For>
                  </div>
                  <div class="linkpicker-actions">
                    <Show when={mode().kind === 'edit' && !isBuiltinLink((mode() as { kind: 'edit'; id: LinkColor }).id)}>
                      <button
                        type="button"
                        class="linkpicker-del"
                        aria-label={tl('Delete link group')}
                        data-tip={tl('Delete link group')}
                        onClick={deleteEditing}
                      >
                        <Icon name="trash" size={12} />
                      </button>
                    </Show>
                    <button type="button" class="linkpicker-btn" onClick={closeForm}>
                      {tl('Cancel')}
                    </button>
                    <button type="submit" class="linkpicker-btn primary">
                      {mode().kind === 'add' ? tl('Add') : tl('Save')}
                    </button>
                  </div>
                </form>
              )}
            </Show>
          </div>
        </Portal>
      </Show>
    </>
  );
}
