/**
 * Muara messenger: one room for everyone with Muara open, beside the GitHub
 * mark. Anyone may write; a signed-in account with a username writes as
 * @username, anyone else as a guest. What the server keeps of it, and what it
 * refuses (links in any spelling, floods, the muted), is in bins/server
 * messenger. Every message is put on the page as text, never as markup.
 *
 * Loaded the first time it is opened; while open and on screen it asks for
 * what is new every few seconds, and nothing while it is shut.
 */
import { createResource, createSignal, For, onCleanup, onMount, Show } from 'solid-js';
import { createStore } from 'solid-js/store';
import { api, catalog, errorText, type MessengerMessage, type Product } from '../lib/api';
import { dayOf, watchDay } from '../lib/day-feed';
import { formatPct, formatPrice } from '../lib/format';
import { Icon } from '../lib/icons';
import { setPanelMarket, targetChart } from '../workspace/store';
import { session } from '../lib/owner';
import { noteOnline, online } from '../lib/presence';
import { dropPref, readPref, writePref } from '../lib/prefs';
import { username } from '../lib/username';
import { tl, tlf } from '../lib/i18n';

const NAME_PREF = 'msgrName';

const EVERY_MS = 2500;
const MAX_CHARS = 300;
/** The ones a trader reaches for; any other can be typed or pasted. */
const EMOJI = ['👍', '👎', '😂', '🤣', '😅', '😊', '😎', '🤔', '😭', '😡', '🙏', '👏', '🔥', '🚀', '🌙', '💎', '🙌', '💪', '🤝', '👀', '❤️', '💯', '✅', '❌', '⚠️', '📈', '📉', '💰', '💸', '🐂', '🐻', '🐋', '🎯', '⏳', '☕', '🎉', '😴', '🤡', '💀', '🤑'];

const clock = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

// ---------------------------------------------------------------- $BTC, priced

/** `$BTC`, `$1000PEPE`: a tag, a letter first. */
const CASHTAG = /(\$[A-Za-z][A-Za-z0-9]{1,14})(?![A-Za-z0-9])/g;
/** Markets streamed at once for the chips; past this a chip shows the catalogue's price. */
const MOST_STREAMS = 12;

const [products] = createResource(() => catalog().catch(() => null));

/** The market a tag stands for: Binance's perpetual first, then its spot, another exchange's, or Muara's own index. */
function marketOfTag(tag: string): Product | null {
  const c = products();
  if (!c) return null;
  const t = tag.toUpperCase();
  for (const m of [`binance-perp:${t}USDT`, `binance-spot:${t}USDT`, `bybit-perp:${t}USDT`, `okx-perp:${t}USDT`, `hyperliquid-perp:${t}`, `index:${t}`]) {
    const p = c.byMarket.get(m);
    if (p) return p;
  }
  return null;
}

/** The last price and the day's open of each market a chip shows, one stream each however many chips. */
const [quotes, setQuotes] = createStore<Record<string, { last: number; open: number }>>({});
const streams = new Map<string, { n: number; off: () => void }>();
function hold(market: string): void {
  const s = streams.get(market);
  if (s) {
    s.n += 1;
    return;
  }
  if (streams.size >= MOST_STREAMS) return;
  const known = dayOf(market);
  if (known) setQuotes(market, { last: known.close, open: known.open });
  streams.set(market, { n: 1, off: watchDay(market, (d) => setQuotes(market, { last: d.close, open: d.open })) });
}
function release(market: string): void {
  const s = streams.get(market);
  if (!s) return;
  s.n -= 1;
  if (s.n <= 0) {
    s.off();
    streams.delete(market);
  }
}

/** A `$TAG` that names a market: its price and the day's change, a click opens it on the chart. */
function Cashtag(props: { tag: string }) {
  const product = () => marketOfTag(props.tag.slice(1));
  return (
    <Show when={product()} fallback={<>{props.tag}</>} keyed>
      {(p) => {
        hold(p.market);
        onCleanup(() => release(p.market));
        const q = () => quotes[p.market];
        const last = () => q()?.last ?? p.lastPrice;
        const change = () => {
          const v = q();
          return v && v.open ? ((v.last - v.open) / v.open) * 100 : p.changePct;
        };
        return (
          <button
            class="cashtag"
            classList={{ bull: (change() ?? 0) > 0, bear: (change() ?? 0) < 0 }}
            data-tip={tlf('{0} · open it on the chart', p.symbol)}
            onClick={() => {
              const chart = targetChart();
              if (chart) setPanelMarket(chart.id, p.market);
            }}
          >
            {props.tag.toUpperCase()}
            <span class="px">{formatPrice(last(), p.priceDecimals ?? undefined)}</span>
            <span class="pc">{formatPct(change())}</span>
          </button>
        );
      }}
    </Show>
  );
}

/** A message's text, its `$TAG`s priced and everything else as it was written. */
function Text(props: { text: string }) {
  const parts = () => props.text.split(CASHTAG);
  return (
    <For each={parts()}>{(part, i) => (i() % 2 === 1 ? <Cashtag tag={part} /> : <>{part}</>)}</For>
  );
}

export function Messenger(props: { onClose(): void }) {
  const [messages, setMessages] = createSignal<MessengerMessage[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [text, setText] = createSignal('');
  const [nick, setNick] = createSignal((readPref(NAME_PREF) ?? '').trim());
  const [editingNick, setEditingNick] = createSignal(false);
  const [nickDraft, setNickDraft] = createSignal('');
  const [error, setError] = createSignal<string | null>(null);
  const [sending, setSending] = createSignal(false);
  const [emoji, setEmoji] = createSignal(false);
  /** The moderator's brake: only accounts with a username write while it is on. */
  const [accountsOnly, setAccountsOnly] = createSignal(false);
  /** Messages this tab reported, so each says so. */
  const [reported, setReported] = createSignal<ReadonlySet<number>>(new Set());
  const report = async (id: number) => {
    try {
      await api.reportMessage(id);
      setReported((r) => new Set([...r, id]));
    } catch (e) {
      setError(errorText(e));
    }
  };
  let list!: HTMLDivElement;
  let input!: HTMLTextAreaElement;
  let last = 0;
  let timer: ReturnType<typeof setInterval> | undefined;
  let asking = false;

  /** At the foot of the list, or near it: only then does a new message carry it down. */
  const atFoot = () => list.scrollHeight - list.scrollTop - list.clientHeight < 60;
  const toFoot = () => queueMicrotask(() => (list.scrollTop = list.scrollHeight));

  const take = (got: MessengerMessage[], gone: number[]) => {
    const down = !loaded() || atFoot();
    const have = new Set(messages().map((m) => m.id));
    const fresh = got.filter((m) => !have.has(m.id));
    const cut = new Set(gone);
    if (fresh.length === 0 && !messages().some((m) => cut.has(m.id))) return;
    setMessages((ms) => [...ms.filter((m) => !cut.has(m.id)), ...fresh].slice(-200));
    for (const m of fresh) last = Math.max(last, m.id);
    if (down) toFoot();
  };

  const ask = async () => {
    if (asking || document.visibilityState !== 'visible') return;
    asking = true;
    try {
      const r = await api.messenger(last);
      take(r.messages, r.gone);
      noteOnline(r.online);
      setAccountsOnly(r.accountsOnly === true);
      setLoaded(true);
    } catch {
      // Asked again on the next turn.
    } finally {
      asking = false;
    }
  };

  const post = async () => {
    const t = text().trim();
    if (!t || sending()) return;
    setSending(true);
    setError(null);
    try {
      const m = await api.sendMessage(t, as() ? null : nick() || null);
      setText('');
      setEmoji(false);
      take([m], []);
      toFoot();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSending(false);
      input.focus();
    }
  };

  const saveNick = () => {
    const next = nickDraft().trim().replace(/^@/, '');
    if (!next) {
      setNick('');
      dropPref(NAME_PREF);
      setEditingNick(false);
      setError(null);
      return;
    }
    if (next.length < 2 || next.length > 20 || !/^[A-Za-z0-9][A-Za-z0-9_ -]*$/.test(next)) {
      setError('Nickname: 2-20 chars, start with a letter or digit');
      return;
    }
    setNick(next);
    writePref(NAME_PREF, next);
    setEditingNick(false);
    setError(null);
  };

  const insert = (e: string) => {
    const at = input.selectionStart ?? text().length;
    const end = input.selectionEnd ?? at;
    const next = text().slice(0, at) + e + text().slice(end);
    if ([...next].length > MAX_CHARS) return;
    setText(next);
    queueMicrotask(() => {
      input.focus();
      input.setSelectionRange(at + e.length, at + e.length);
    });
  };

  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') props.onClose();
  };

  onMount(() => {
    void ask();
    timer = setInterval(() => void ask(), EVERY_MS);
    document.addEventListener('visibilitychange', ask);
    document.addEventListener('keydown', onKey);
    input.focus();
  });
  onCleanup(() => {
    clearInterval(timer);
    document.removeEventListener('visibilitychange', ask);
    document.removeEventListener('keydown', onKey);
  });

  const as = () => (session() && username() ? `@${username()}` : null);
  const displayAs = () => as() ?? (nick() || null);
  /** A guest, while only accounts may write. */
  const held = () => accountsOnly() && !as();

  return (
    <section class="msgr" role="dialog" aria-label={tl('Muara messenger')} onPointerDown={(e) => e.stopPropagation()}>
      <header>
        <Icon name="chat" size={14} />
        <span class="title">{tl('Muara messenger')}</span>
        <span class="live">
          <span class="dot" aria-hidden="true" />
          {online() || '·'} {tl('online')}
        </span>
        <button class="x" aria-label={tl('Close Muara messenger')} data-tip="Close · Esc" onClick={() => props.onClose()}>
          <Icon name="close" size={14} />
        </button>
      </header>
      {/* Said always: the bait a link cannot carry is talk, and talk is answered here. */}
      <p class="msgr-safe">{tl('Muara never asks for your keys, seed phrase or login. No one here is Muara staff.')}</p>
      <div class="msgr-list" ref={list}>
        <Show when={loaded()} fallback={<p class="msgr-note">{tl('Loading…')}</p>}>
          <Show when={messages().length > 0} fallback={<p class="msgr-note">{tl('No messages yet. Say hello.')}</p>}>
            <For each={messages()}>
              {(m) => (
                <div class="msgr-row">
                  <div class="msgr-head">
                    <span class="who" classList={{ signed: m.signed }}>
                      {m.name}
                    </span>
                    <span class="at">{clock(m.at)}</span>
                    <button
                      class="msgr-report"
                      classList={{ done: reported().has(m.id) }}
                      disabled={reported().has(m.id)}
                      aria-label={reported().has(m.id) ? tl('Reported') : tlf('Report this message from {0}', m.name)}
                      data-tip={reported().has(m.id) ? 'Reported to the moderator' : 'Report to the moderator: spam, a scam or abuse'}
                      onClick={() => void report(m.id)}
                    >
                      {reported().has(m.id) ? tl('reported') : tl('report')}
                    </button>
                  </div>
                  <div class="msgr-text">
                    <Text text={m.text} />
                  </div>
                </div>
              )}
            </For>
          </Show>
        </Show>
      </div>
      <Show when={emoji()}>
        <div class="msgr-emoji" role="listbox" aria-label={tl('Emoji')}>
          <For each={EMOJI}>
            {(e) => (
              <button role="option" aria-label={e} onClick={() => insert(e)}>
                {e}
              </button>
            )}
          </For>
        </div>
      </Show>
      <Show when={error()}>{(e) => <p class="msgr-error">{e()}</p>}</Show>
      <footer>
        <button class="msgr-tool" classList={{ on: emoji() }} aria-label={tl('Emoji')} data-tip="Emoji" disabled={held()} onClick={() => setEmoji((v) => !v)}>
          <Icon name="smile" size={16} />
        </button>
        <textarea
          ref={input}
          rows={1}
          maxlength={MAX_CHARS * 2}
          disabled={held()}
          placeholder={held() ? tl('Only accounts with a username can write for now') : tlf('Write as {0}', displayAs() ?? tl('a guest'))}
          value={text()}
          onInput={(e) => {
            setText(e.currentTarget.value);
            setError(null);
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
              e.preventDefault();
              void post();
            }
          }}
        />
        <button class="msgr-send" aria-label={tl('Send')} data-tip="Send · Enter" disabled={held() || sending() || !text().trim()} onClick={() => void post()}>
          <Icon name="send" size={15} />
        </button>
      </footer>
      <div class="msgr-hint">
        <span>{tl('$BTC shows its live price · no links')}</span>
        <Show when={!as()}>
          <Show
            when={editingNick()}
            fallback={
              <button
                class="msgr-nick-btn"
                type="button"
                data-tip="Set your chat nickname"
                onClick={() => {
                  setNickDraft(nick());
                  setEditingNick(true);
                }}
              >
                {nick() ? `as ${nick()}` : 'Set name'}
              </button>
            }
          >
            <form
              class="msgr-nick-form"
              onSubmit={(e) => {
                e.preventDefault();
                saveNick();
              }}
            >
              <input
                type="text"
                maxlength={20}
                placeholder="Nickname"
                value={nickDraft()}
                autofocus
                onInput={(e) => setNickDraft(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    e.stopPropagation();
                    setEditingNick(false);
                  }
                }}
              />
              <button type="submit">OK</button>
            </form>
          </Show>
        </Show>
      </div>
    </section>
  );
}
