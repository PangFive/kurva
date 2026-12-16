import { setSettingsSection, settingsSection, setSmoothZoom, smoothZoom } from '../app/ui';
import { createSignal, For, type JSX, lazy, onCleanup, Show } from 'solid-js';
import { api, errorText, type TelegramStatus } from '../lib/api';
import { OWNER_PATTERN, ownerId, session, switchOwner } from '../lib/owner';
import { ALL_EXCHANGES, ExchangeLogo, type ExchangeDef } from '../lib/exchanges';
import { STATE_LABEL, statusBoard, type RouteState, type Status } from '../lib/exchange-status';
import { Icon, type IconName } from '../lib/icons';
import { deviceZone, LOCAL_ZONE, offsetLabel, offsetMinutes, TIME_ZONE_KEY, timeZone } from '../lib/timezone';
import { CANDLE_PARTS, CHART_THEME, FONT_BOLD, FONT_PX, TEXT_SCALE, UI_THEME } from '../lib/theme';
import { THEMES, themeOf, withTheme, type ThemePreset } from '../lib/themes';
import { LayoutsMenu } from './LayoutsMenu';
import { formatDateTime } from '../lib/timezone';
import { doc, resetWorkspace, setThemeValue, update } from '../workspace/store';
import { AccountCard, clock } from './Account';
import { forgetRecorded, KEEP_DAYS, recorderSettings, setRecorderSettings } from '../lib/fp-recorder';
import { usage } from '../lib/fp-store';
import { symbolOf, venueLabel } from '../lib/markets';
import { tl, tlf } from '../lib/i18n';
import { confirmDialog } from '../lib/dialog';
import { LANGS, useLang } from '../lib/i18n-load';
import './indicator-dialog.css';

function Swatch(props: { name: string; label: string; fallback: string }) {
  const value = () => doc.theme[props.name] ?? props.fallback;
  return (
    <label class="swatch" classList={{ changed: !!doc.theme[props.name] }}>
      <input type="color" value={value()} onInput={(e) => setThemeValue(props.name, e.currentTarget.value)} />
      <span class="name">{tl(props.label)}</span>
      <span class="num dim">{value()}</span>
      <Show when={doc.theme[props.name]}>
        <button
          class="dim"
          data-tip="Back to the default"
          aria-label={tl('Back to the default')}
          onClick={(e) => {
            e.preventDefault();
            setThemeValue(props.name, null);
          }}
        >
          ↺
        </button>
      </Show>
    </label>
  );
}

/** What a chart colour colours: Settings sets them out by it. */
type ChartGroup = 'canvas' | 'candles' | 'layers' | 'tpo' | 'drawings' | 'studies';

/** Each chart colour's name in Settings, and the group it is set out in: kept here, out of the page's first load. */
const CHART_LABELS: Record<string, [string, ChartGroup]> = {
  background: ['Background', 'canvas'],
  border: ['Grid and borders', 'canvas'],
  text: ['Axis text', 'canvas'],
  labelBackground: ['Axis labels', 'canvas'],
  crosshair: ['Crosshair', 'canvas'],
  bull: ['Up candles', 'candles'],
  bear: ['Down candles', 'candles'],
  line: ['Line chart', 'candles'],
  ribbonFast: ['Ribbon, bullish', 'layers'],
  ribbonSlow: ['Ribbon, bearish', 'layers'],
  ema200: ['EMA 200', 'layers'],
  tpo: ['Value area', 'tpo'],
  tpoOutside: ['Outside value', 'tpo'],
  tpoPoc: ['Point of control', 'tpo'],
  drawing: ['Drawings', 'drawings'],
  drawingSelected: ['Selected drawing', 'drawings'],
  study0: ['Indicator 1', 'studies'],
  study1: ['Indicator 2', 'studies'],
  study2: ['Indicator 3', 'studies'],
  study3: ['Indicator 4', 'studies'],
  study4: ['Indicator 5', 'studies'],
  study5: ['Indicator 6', 'studies'],
};
const chartColours = (group: ChartGroup) => CHART_THEME.filter((t) => CHART_LABELS[t.name]?.[1] === group).map((t) => ({ ...t, label: CHART_LABELS[t.name]![0] }));

/** The chart's colours set out by what they colour, each group with a word on where it shows. */
const CHART_GROUPS: readonly { group: ChartGroup; title: string; hint: string }[] = [
  { group: 'canvas', title: 'Chart', hint: 'Behind and around the bars' },
  { group: 'tpo', title: 'TPO', hint: 'Profiles, where the chart draws them' },
  { group: 'drawings', title: 'Drawings', hint: 'New drawings, and the one picked' },
];

/** A colour as a small square to click, `fallback` where none is set. */
function ChipSwatch(props: { name: string; fallback: () => string; tip: string }) {
  return (
    <label class="chip-swatch" classList={{ changed: !!doc.theme[props.name] }} style={{ background: doc.theme[props.name] ?? props.fallback() }} data-tip={tl(props.tip)}>
      <input type="color" value={doc.theme[props.name] ?? props.fallback()} onInput={(e) => setThemeValue(props.name, e.currentTarget.value)} />
    </label>
  );
}

/**
 * The candles: their body, borders and wicks, each on or off with an up and a down colour,
 * the borders and wicks taking the body's until set; and up against the close before, if asked.
 */
function CandleColours() {
  const theme = (name: string) => doc.theme[name] ?? CHART_THEME.find((t) => t.name === name)?.value ?? '#000000';
  const on = (key: string, fallback: string) => (doc.theme[key] ?? fallback) === '1';
  const flip = (key: string, fallback: string) => setThemeValue(key, on(key, fallback) ? '0' : '1');
  const parts = [
    { key: CANDLE_PARTS.body, fallback: '1', label: 'Body', up: 'bull', down: 'bear' },
    { key: CANDLE_PARTS.border, fallback: '0', label: 'Borders', up: 'borderUp', down: 'borderDown' },
    { key: CANDLE_PARTS.wick, fallback: '1', label: 'Wick', up: 'wickUp', down: 'wickDown' },
  ];
  const changed = () => [...parts.flatMap((p) => [p.key, p.up, p.down]), CANDLE_PARTS.previous].some((k) => doc.theme[k] !== undefined);
  return (
    <>
      <label class="check candle-check">
        <input type="checkbox" checked={on(CANDLE_PARTS.previous, '0')} onChange={() => flip(CANDLE_PARTS.previous, '0')} />
        {tl('Colour bars by the close before them')}
      </label>
      <For each={parts}>
        {(p) => (
          <div class="candle-part" classList={{ off: !on(p.key, p.fallback) }}>
            <label class="check">
              <input type="checkbox" checked={on(p.key, p.fallback)} onChange={() => flip(p.key, p.fallback)} />
              {tl(p.label)}
            </label>
            <ChipSwatch name={p.up} fallback={() => theme('bull')} tip="Up" />
            <ChipSwatch name={p.down} fallback={() => theme('bear')} tip="Down" />
          </div>
        )}
      </For>
      <Show when={changed()}>
        <button class="dim candle-reset" onClick={() => [...parts.flatMap((p) => [p.key, p.up, p.down]), CANDLE_PARTS.previous].forEach((k) => setThemeValue(k, null))}>
          ↺ {tl('Back to the defaults')}
        </button>
      </Show>
      <div class="swatches one">
        <Swatch name="line" label="Line chart" fallback={theme('line')} />
      </div>
    </>
  );
}

/** The chart's grid, kept with the theme: on (`1`) or off, the default, and its colour. */
const GRID = { on: 'grid', color: 'gridColor' } as const;

/** The grid behind the chart: off unless ticked, in the grid and borders' colour unless given its own. */
function GridColour() {
  const on = () => doc.theme[GRID.on] === '1';
  return (
    <div class="candle-part" classList={{ off: !on() }}>
      <label class="check">
        <input type="checkbox" checked={on()} onChange={() => setThemeValue(GRID.on, on() ? null : '1')} />
        {tl('Grid lines')}
      </label>
      <ChipSwatch name={GRID.color} fallback={() => doc.theme.border ?? CHART_THEME.find((t) => t.name === 'border')!.value} tip="Grid colour" />
    </div>
  );
}

/** The indicators' own colours, taken in turn as they are added: a row of six. */
function Palette() {
  const keys = chartColours('studies');
  return (
    <div class="study-colors">
      <For each={keys}>
        {(t, i) => (
          <label class="chip-swatch" classList={{ changed: !!doc.theme[t.name] }} style={{ background: doc.theme[t.name] ?? t.value }} data-tip={tl(t.label)}>
            <input type="color" value={doc.theme[t.name] ?? t.value} onInput={(e) => setThemeValue(t.name, e.currentTarget.value)} />
            <span>{i() + 1}</span>
          </label>
        )}
      </For>
      <Show when={keys.some((t) => doc.theme[t.name])}>
        <button class="dim" data-tip="Back to the defaults" aria-label={tl('Back to the defaults')} onClick={() => keys.forEach((t) => setThemeValue(t.name, null))}>
          ↺
        </button>
      </Show>
    </div>
  );
}

/** Local first — the default — then UTC, then every named zone with its offset now. */
function zoneChoices(): { value: string; label: string }[] {
  const now = Date.now();
  const named = (typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('timeZone') : [])
    .filter((z) => z !== 'UTC')
    .map((z) => ({ zone: z, offset: offsetMinutes(z, now) }))
    .sort((a, b) => a.offset - b.offset || a.zone.localeCompare(b.zone));
  return [
    { value: LOCAL_ZONE, label: `Local — ${deviceZone()} (${offsetLabel(offsetMinutes(LOCAL_ZONE, now))})` },
    { value: 'UTC', label: 'UTC' },
    ...named.map((z) => ({ value: z.zone, label: `${z.zone.replaceAll('_', ' ')} (${offsetLabel(z.offset)})` })),
  ];
}

/** How long a message stays in the chat. Telegram refuses to take back one older than 48 hours. */
const CLEARING = [
  { value: '47', label: '2 days, then cleared' },
  { value: '24', label: '1 day, then cleared' },
  { value: '6', label: '6 hours, then cleared' },
  { value: 'keep', label: 'Keep every message' },
];

/** A labelled line of a card: what it is on the left, its control on the right. */
function Row(props: { label: string; tip?: string; children: JSX.Element }) {
  return (
    <div class="set-row">
      <span class="label" data-tip={props.tip}>
        {tl(props.label)}
      </span>
      <div class="grow">{props.children}</div>
    </div>
  );
}

function AccountSection() {
  return (
    <>
      <h2>{tl('Account')}</h2>
      <p class="lead">
        {tl('Your drawings, journal, layout, watchlists and alerts are kept on the server. Sign in with Telegram and they follow you — after clearing this browser\'s history, or on another device, sign in again to have them back.')}
      </p>
      <AccountCard />
    </>
  );
}

/**
 * Alerts on Telegram. A bot cannot open a conversation, so the reader does:
 * the link carries a one-use code that tells the server which browser the chat
 * belongs to. While it is open the status is read again, so the chat appears
 * here the moment the bot has it.
 */
function TelegramSection() {
  const [status, setStatus] = createSignal<TelegramStatus | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [waiting, setWaiting] = createSignal(false);

  const load = async () => {
    try {
      const next = await api.telegram();
      // A code is good for fifteen minutes and spent once, so keep a fresh one
      // in hand: one when this opens, another after a chat takes the last.
      const linked = status()?.chats.length ?? 0;
      if (next.enabled && next.bot && (!invite() || next.chats.length !== linked)) void mint();
      setStatus(next);
      setError(null);
      // Their zone changed, or summer time moved it: the chats follow.
      const now = clock();
      if (next.chats.some((c) => c.offsetMinutes !== now.offsetMinutes || c.zone !== now.zone)) {
        await api.telegramClock(now);
        setStatus(await api.telegram());
      }
    } catch (e) {
      setError(errorText(e));
    }
  };
  void load();
  // While a link is out, watch for the chat to arrive; otherwise keep it fresh.
  const timer = setInterval(() => void load().then(() => setWaiting((w) => w && (status()?.chats.length ?? 0) === 0)), 3_000);
  onCleanup(() => clearInterval(timer));

  const [invite, setInvite] = createSignal<{ url: string; code: string } | null>(null);
  const mint = async () => {
    try {
      const { url, code } = await api.telegramLink(clock());
      setInvite({ url, code });
    } catch {
      setInvite(null); // The bot may not have answered yet; the status line says so.
    }
  };

  const act = async (what: () => Promise<unknown>, done: string) => {
    setError(null);
    try {
      await what();
      setNote(done);
      await load();
    } catch (e) {
      setError(errorText(e));
    }
  };

  return (
    <>
      <h2>{tl('Telegram alerts')}</h2>
      <p class="lead">{tl('Price alerts and the signals you turn on fire on the server, so they reach these chats whether or not a tab is open.')}</p>
      <Show when={status()} fallback={<div class="dim">{error() ?? tl('Reading…')}</div>}>
        {(s) => (
          <Show when={s().enabled} fallback={<div class="set-card dim">{tl('This server has no Telegram bot set up. Give it one with MUARA_TELEGRAM_TOKEN.')}</div>}>
            <div class="set-card">
              <h3>{tl('Chats')}</h3>
              <For each={s().chats} fallback={<div class="dim">{tl('No chat yet. Signing in with Telegram links yours, or connect one here.')}</div>}>
                {(chat) => (
                  <div class="set-row">
                    <Icon name="send" size={13} />
                    <span class="grow">{chat.name ?? tlf('Chat {0}', chat.chatId)}</span>
                    <span class="num dim">{tl('linked')} {formatDateTime(chat.linkedAt).slice(0, 16)}</span>
                    <button class="btn" onClick={() => void act(() => api.telegramUnlink(chat.chatId), 'Disconnected.')}>
                      {tl('Disconnect')}
                    </button>
                  </div>
                )}
              </For>
              <div class="set-actions">
                <Show when={invite()} fallback={<span class="dim">{s().bot ? tl('Making a link…') : tl('The bot has not answered yet.')}</span>}>
                  {(link) => (
                    <>
                      <a class="btn" href={link().url} target="_blank" rel="noopener" onClick={() => setWaiting(true)}>
                        {s().chats.length > 0 ? tl('Connect another chat') : tl('Connect Telegram')}
                      </a>
                      <span class="dim num" data-tip="Or send the bot /start with this code">
                        /start {link().code}
                      </span>
                    </>
                  )}
                </Show>
                <Show when={s().chats.length > 0}>
                  <button class="btn" onClick={() => void act(() => api.telegramTest(), 'Test message sent.')}>
                    {tl('Send a test')}
                  </button>
                </Show>
                <Show when={waiting()}>
                  <span class="warn">{tl('waiting for Telegram…')}</span>
                </Show>
              </div>
            </div>
            <Show when={s().chats.length > 0}>
              <div class="set-card">
                <h3>{tl('Messages')}</h3>
                <Row label="Messages stay" tip="The bot takes its own messages back when their time is up, so the chat does not fill with old alerts. Telegram only allows this within 48 hours of sending.">
                  <select class="box wide" onChange={(e) => void act(() => api.telegramClearing(e.currentTarget.value === 'keep' ? null : Number(e.currentTarget.value)), 'Saved.')}>
                    <For each={CLEARING}>
                      {(c) => (
                        <option value={c.value} selected={String(s().chats[0]?.clearAfterHours ?? 'keep') === c.value}>
                          {tl(c.label)}
                        </option>
                      )}
                    </For>
                  </select>
                </Row>
                <div class="dim">{tl('Times in them are written in')} {offsetLabel(clock().offsetMinutes)}{tl(', the zone set under General.')}</div>
              </div>
            </Show>
          </Show>
        )}
      </Show>
      <Show when={error()}>{(e) => <div class="warn">▲ {e()}</div>}</Show>
      <Show when={note() && !error()}>{(n) => <div class="dim">{n()}</div>}</Show>
    </>
  );
}

/** The page's text sizes to pick from, as a share of the usual. */
const TEXT_SCALES: readonly { value: string; label: string }[] = [
  { value: '0.9', label: 'Smaller (90%)' },
  { value: '1', label: 'Normal' },
  { value: '1.1', label: 'Larger (110%)' },
  { value: '1.2', label: 'Large (120%)' },
  { value: '1.35', label: 'Largest (135%)' },
];

/** Text: how big the page's and the charts' are, and bold. Kept with the workspace, apart from the theme: picking a theme leaves it. */
function TextCard() {
  const scale = () => doc.theme[TEXT_SCALE.name] ?? TEXT_SCALE.value;
  return (
    <>
      <h3 class="set-sub">{tl('Text')}</h3>
      <p class="lead">{tl('How big the writing is on the page and on the charts, and whether it is bold. It follows the workspace; a theme picked later leaves it as it is.')}</p>
      <div class="set-card">
        <Row label="Page text" tip="Every panel's writing — legends, tables, menus — larger or smaller, the layout around it unchanged">
          <select class="box wide" onChange={(e) => setThemeValue(TEXT_SCALE.name, e.currentTarget.value === TEXT_SCALE.value ? null : e.currentTarget.value)}>
            <For each={TEXT_SCALES}>
              {(s) => (
                <option value={s.value} selected={scale() === s.value}>
                  {tl(s.label)}
                </option>
              )}
            </For>
          </select>
        </Row>
        <Row label="Chart text (px)" tip="The charts' own writing: the price and time axes, their labels, footprint numbers">
          <input
            class="box num"
            type="number"
            min={8}
            max={20}
            value={doc.theme[FONT_PX.name] ?? FONT_PX.value}
            onChange={(e) => {
              const px = Number(e.currentTarget.value);
              setThemeValue(FONT_PX.name, px >= 8 && px <= 20 && String(px) !== FONT_PX.value ? String(px) : null);
            }}
          />
        </Row>
        <Row label="Bold" tip="Heavier writing on the page and on the charts, easier to read on a bright or distant screen">
          <label class="set-check">
            <input type="checkbox" checked={doc.theme[FONT_BOLD.name] === '1'} onChange={(e) => setThemeValue(FONT_BOLD.name, e.currentTarget.checked ? '1' : null)} />
            <span>{doc.theme[FONT_BOLD.name] === '1' ? tl('Bold text on the page and the charts') : tl('Regular text')}</span>
          </label>
        </Row>
      </div>
    </>
  );
}

/** The page's language: English, or one of the translations, kept in this browser. */
function LanguageRow() {
  const [code, setCode] = createSignal(document.documentElement.lang.slice(0, 2) || 'en');
  return (
    <Row label="Language" tip="The page's language. Prices and numbers keep their usual form; a phrase not translated yet shows in English">
      <select
        class="box wide"
        onChange={(e) => {
          const next = e.currentTarget.value;
          setCode(next);
          void useLang(next, true);
        }}
      >
        <For each={LANGS}>
          {(l) => (
            <option value={l.code} selected={code() === l.code}>
              {l.name}
            </option>
          )}
        </For>
      </select>
    </Row>
  );
}

function GeneralSection() {
  return (
    <>
      <h2>{tl('General')}</h2>
      <p class="lead">{tl('The workspace\'s name, the clock every time on the page is written in, and the size of its text.')}</p>
      <div class="set-card">
        <LanguageRow />
        <Row label="Workspace name">
          <input
            class="box wide"
            value={doc.name}
            maxLength={120}
            onChange={(e) => {
              const name = e.currentTarget.value.trim();
              if (name) update((d) => void (d.name = name));
            }}
          />
        </Row>
        <Row label="Time zone" tip="Every time on the page — axis, crosshair, tape, clock — and in Telegram messages. Daily and longer candles keep their exchange (UTC) dates.">
          <select class="box wide" onChange={(e) => setThemeValue(TIME_ZONE_KEY, e.currentTarget.value === LOCAL_ZONE ? null : e.currentTarget.value)}>
            <For each={zoneChoices()}>
              {(z) => (
                <option value={z.value} selected={timeZone() === z.value}>
                  {tl(z.label)}
                </option>
              )}
            </For>
          </select>
        </Row>
        <Row label="Mouse wheel zoom" tip="How a notch of a mouse wheel zooms a chart: at once, a step a notch, or eased out over a fifth of a second. A trackpad and a pinch are smooth either way.">
          <select class="box wide" onChange={(e) => setSmoothZoom(e.currentTarget.value === 'smooth')}>
            <option value="step" selected={!smoothZoom()}>
              {tl('In steps (default)')}
            </option>
            <option value="smooth" selected={smoothZoom()}>
              {tl('Smooth')}
            </option>
          </select>
        </Row>
      </div>
      <TextCard />
      <BrowserFootprints />
    </>
  );
}

const megabytes = (bytes: number) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : bytes >= 1e6 ? `${(bytes / 1e6).toFixed(1)} MB` : bytes > 0 ? `${Math.max(1, Math.round(bytes / 1e3))} KB` : 'nothing');

/** Footprints recorded in this browser: whether, for how long, and what they take — each deletable. */
function BrowserFootprints() {
  const [used, setUsed] = createSignal<{ market: string; minutes: number; bytes: number }[] | null>(null);
  const [site, setSite] = createSignal<{ usage: number; quota: number } | null>(null);
  const refresh = () => {
    void usage()
      .then(setUsed)
      .catch(() => setUsed([]));
    void navigator.storage
      ?.estimate()
      .then((e) => setSite({ usage: e.usage ?? 0, quota: e.quota ?? 0 }))
      .catch(() => {});
  };
  refresh();
  const total = () => (used() ?? []).reduce((sum, m) => sum + m.bytes, 0);
  const remove = async (market?: string) => {
    const what = market ? `${symbolOf(market)} (${venueLabel(market)})'s footprint` : 'every footprint';
    const ok = await confirmDialog({
      title: tl('Delete recorded footprints'),
      message: `Delete ${what} recorded in this browser? This cannot be undone; the server's own markets are not touched.`,
      confirmLabel: tl('Delete'),
      danger: true,
    });
    if (!ok) return;
    void forgetRecorded(market).then(refresh);
  };
  return (
    <>
      <h3 class="set-sub">{tl('Footprints in this browser')}</h3>
      <p class="lead">{tl('For every market the server does not record, the footprint is recorded here, in this browser alone, while a chart shows it. Nothing is sent to the server, and another device keeps its own.')}</p>
      <div class="set-card">
        <Row label="Record" tip="Off, footprints show only for the markets the server records">
          <label class="set-check">
            <input type="checkbox" checked={recorderSettings().on} onChange={(e) => setRecorderSettings({ on: e.currentTarget.checked })} />
            <span>{recorderSettings().on ? tl('Recording the markets on your charts') : tl('Not recording')}</span>
          </label>
        </Row>
        <Row label="Keep" tip="Older minutes are deleted on their own">
          <select class="box wide" onChange={(e) => setRecorderSettings({ days: Number(e.currentTarget.value) })}>
            <For each={KEEP_DAYS}>
              {(d) => (
                <option value={d} selected={recorderSettings().days === d}>
                  {d === 1 ? tl('The last day') : tlf('The last {0} days', d)}
                </option>
              )}
            </For>
          </select>
        </Row>
        <Row label="Stored here">
          <div class="set-actions">
            <span class="num">{used() === null ? '…' : tlf('{0} · {1} market{2}', megabytes(total()), used()!.length, used()!.length === 1 ? '' : 's')}</span>
            <Show when={site()}>{(s) => <span class="dim">{tl('of')} {megabytes(s().usage)} {tl('this site uses; the browser allows')} {megabytes(s().quota)}</span>}</Show>
            <Show when={(used() ?? []).length > 0}>
              <button class="btn danger" onClick={() => remove()}>
                {tl('Delete all')}
              </button>
            </Show>
          </div>
        </Row>
        <Show when={(used() ?? []).length > 0}>
          <div class="fp-used">
            <For each={used()!}>
              {(m) => (
                <div class="fp-used-row">
                  <span class="sym">
                    {symbolOf(m.market)} <span class="dim">{venueLabel(m.market)}</span>
                  </span>
                  <span class="num dim">{Math.round(m.minutes / 60)} {tl('h')}</span>
                  <span class="num">{megabytes(m.bytes)}</span>
                  <button class="dim" data-tip={tlf('Delete {0}\'s footprint', symbolOf(m.market))} aria-label={tlf('Delete {0}\'s footprint', symbolOf(m.market))} onClick={() => remove(m.market)}>
                    ✕
                  </button>
                </div>
              )}
            </For>
          </div>
        </Show>
      </div>
    </>
  );
}

/** The chart a theme draws, small: its background, a few candles each way, and the page's accent under it. */
function ThemePreview(props: { theme: ThemePreset }) {
  const color = (name: string): string => props.theme.colors[name] ?? [...CHART_THEME, ...UI_THEME].find((t) => t.name === name)?.value ?? '#000000';
  const candles = [6, 10, 7, 13, 9, 15, 12, 18];
  return (
    <span class="theme-preview" style={{ background: color('background'), 'border-color': color('ui.border') }}>
      <For each={candles}>{(h, i) => <i style={{ height: `${h * 3}%`, background: color(i() % 3 === 2 ? 'bear' : 'bull') }} />}</For>
      <b style={{ background: color('ui.primary') }} />
    </span>
  );
}

function ThemesSection() {
  const current = () => themeOf(doc.theme);
  const pick = (t: ThemePreset) => update((d) => void (d.theme = withTheme(d.theme, t)));
  return (
    <>
      <h2>{tl('Themes')}</h2>
      <p class="lead">{tl('A theme colours the chart and the page around it, and is kept with the workspace, so it follows your account too.')}</p>
      <div class="themes">
        <For each={THEMES}>
          {(t) => (
            <button class="theme-card" classList={{ on: current() === t.id }} aria-pressed={current() === t.id} onClick={() => pick(t)}>
              <ThemePreview theme={t} />
              <span class="theme-name">{t.name}</span>
              <span class="theme-note">{tl(t.note)}</span>
            </button>
          )}
        </For>
      </div>
      <h3 class="set-sub">{current() ? tl('Fine-tune it') : tl('Your own colours')}</h3>
      <p class="lead">{tl('Any colour changed here makes the theme your own; ↺ puts one back to the default.')}</p>
      <div class="set-card">
        <div class="color-groups">
          <For each={CHART_GROUPS}>
            {(g) => (
              <section class="color-group">
                <h4>{tl(g.title)}</h4>
                <p>{tl(g.hint)}</p>
                <Show when={g.group === 'canvas'}>
                  <GridColour />
                </Show>
                <div class="swatches one">
                  <For each={chartColours(g.group)}>{(t) => <Swatch name={t.name} label={tl(t.label)} fallback={t.value} />}</For>
                </div>
              </section>
            )}
          </For>
          <section class="color-group">
            <h4>{tl('Candles and line')}</h4>
            <p>{tl('Each part on or off, up and down')}</p>
            <CandleColours />
          </section>
          <section class="color-group">
            <h4>{tl('Indicators')}</h4>
            <p>{tl('Taken in turn as indicators are added; each one\'s own colour is in its settings')}</p>
            <Palette />
          </section>
        </div>
        <p class="lead">{tl('The size of the chart\'s text, and bold, are in General → Text.')}</p>
      </div>
      <div class="set-card">
        <h3>{tl('Page')}</h3>
        <div class="swatches">
          <For each={UI_THEME}>{(t) => <Swatch name={t.name} label={tl(t.label)} fallback={t.value} />}</For>
        </div>
      </div>
      <div class="set-actions">
        <button class="btn" onClick={() => pick(THEMES[0]!)}>
          {tl('Back to Muara dark')}
        </button>
      </div>
    </>
  );
}

function LayoutsSection() {
  return (
    <>
      <h2>{tl('Layouts')}</h2>
      <p class="lead">{tl('Start from a recommended layout, keep your own by name, or carry one as a file. The same as Layouts in the top bar.')}</p>
      <div class="set-card">
        <LayoutsMenu inSettings />
      </div>
    </>
  );
}

const STATE_CLASS: Record<RouteState, string> = { direct: 'bull', server: 'warn', down: 'bear', checking: 'dim', unknown: 'dim' };

/** Why a route is as it is, for the tip over a row. */
function statusTip(x: ExchangeDef, s: Status): string {
  if (s.state === 'direct') return tl('This browser reaches the exchange itself.');
  if (s.state === 'server') {
    if (s.skipped === 'blocked') return tl('This network blocks the exchange: the Muara server reaches it for you.');
    if (s.skipped === 'relayed') return tl('Its REST answers no browser page, so candles come through the Muara server.');
    if (x.id === 'index' || x.id === 'idx') return tl('Worked out and served by the Muara server.');
    return tl('Not reachable straight from this browser: the Muara server reaches it for you.');
  }
  if (s.state === 'down') return tl('Neither this browser nor the Muara server reached it just now.');
  return '';
}

/** Every exchange with how it answers from this browser right now (lib/exchange-status): read when the section opens, and again on Refresh. */
function ExchangesCard() {
  const [tick, setTick] = createSignal(0);
  const [reading, setReading] = createSignal(false);
  let board: Awaited<ReturnType<typeof statusBoard>> | undefined;
  let gone = false;
  let off: (() => void) | undefined;
  const ids = ALL_EXCHANGES.map((x) => x.id);

  const refresh = async (): Promise<void> => {
    if (!board || reading()) return;
    setReading(true);
    try {
      await board.refresh(ids);
    } finally {
      setReading(false);
    }
  };
  void statusBoard().then((b) => {
    if (gone) return;
    board = b;
    off = b.subscribe(() => setTick((n) => n + 1));
    void refresh();
  });
  onCleanup(() => {
    gone = true;
    off?.();
  });

  const status = (x: ExchangeDef): Status => (tick(), board?.get(x.id) ?? { state: 'unknown', at: 0 });
  const count = (state: RouteState): number => (tick(), ALL_EXCHANGES.filter((x) => board?.get(x.id).state === state).length);

  return (
    <div class="set-card">
      <h3>{tl('Exchanges')}</h3>
      <div class="set-row">
        <span class="grow dim">
          {tl('How each one answers from this browser right now: straight, or only through the Muara server.')}{' '}
          <span class="bull">{count('direct')}</span> {tl('Direct')} · <span class="warn">{count('server')}</span> {tl('Via server')} · <span class="bear">{count('down')}</span> {tl('Down')}
        </span>
        <button class="btn" data-tip={tl('Each exchange is checked at most once every 30 seconds.')} disabled={reading()} onClick={() => void refresh()}>
          {reading() ? tl('Checking…') : tl('Refresh')}
        </button>
      </div>
      <div class="swatches one">
        <For each={ALL_EXCHANGES}>
          {(x) => (
            <span class="swatch" data-tip={statusTip(x, status(x)) || undefined}>
              <ExchangeLogo exchange={x} size={16} />
              <span class="name">{x.name}</span>
              <span class={STATE_CLASS[status(x).state]}>
                {tl(STATE_LABEL[status(x).state])}
                {(status(x).state === 'direct' || status(x).state === 'server') && status(x).ms !== undefined ? ` · ${status(x).ms} ms` : ''}
              </span>
            </span>
          )}
        </For>
      </div>
    </div>
  );
}

function AdvancedSection(props: { onClose(): void }) {
  return (
    <>
      <h2>{tl('Advanced')}</h2>
      <p class="lead">{tl('What signing in does for you, by hand, and the switches to start over.')}</p>
      <div class="set-card">
        <h3>{tl('Browser id')}</h3>
        <OwnerRows />
      </div>
      <ExchangesCard />
      <div class="set-card danger">
        <h3>{tl('Start over')}</h3>
        <div class="set-row">
          <span class="grow dim">{tl('Replace this workspace\'s panels and layout with the default. Drawings and alerts stay.')}</span>
          <button
            class="btn danger"
            onClick={() => {
              void confirmDialog({
                title: tl('Reset workspace'),
                message: tl('Replace this workspace with the default layout?'),
                confirmLabel: tl('Reset'),
                danger: true,
              }).then((ok) => {
                if (!ok) return;
                resetWorkspace();
                props.onClose();
              });
            }}
          >
            {tl('Reset workspace')}
          </button>
        </div>
      </div>
    </>
  );
}

/** This browser's id, to copy — and another's, to take its drawings and layout over. A
 *  signed-in browser has a session instead, and nothing here to copy. */
function OwnerRows() {
  const [other, setOther] = createSignal('');
  const [copied, setCopied] = createSignal(false);
  if (session()) {
    return <p class="note">{tl('This browser is signed in: it opens the account with a session of its own, which signing out ends. There is no id to copy — sign in with Telegram on the other device instead.')}</p>;
  }
  return (
    <>
      <Row label="This browser's id">
        <div class="set-inline">
          <input class="box wide num" readOnly value={ownerId()} onFocus={(e) => e.currentTarget.select()} />
          <button class="btn" onClick={() => void navigator.clipboard?.writeText(ownerId()).then(() => setCopied(true))}>
            {copied() ? tl('Copied') : tl('Copy')}
          </button>
        </div>
      </Row>
      <Row label="Use another id">
        <div class="set-inline">
          <input class="box wide num" value={other()} placeholder={tl('paste the id from your other device')} onInput={(e) => setOther(e.currentTarget.value)} />
          <button
            class="btn"
            disabled={!OWNER_PATTERN.test(other().trim())}
            onClick={() => {
              const target = other().trim();
              void confirmDialog({
                title: tl('Switch browser id'),
                message: "Switch to that id's drawings and layout? This browser's stay under its own id.",
                confirmLabel: tl('Switch'),
              }).then((ok) => ok && switchOwner(target));
            }}
          >
            {tl('Use')}
          </button>
        </div>
      </Row>
      <p class="note">
        {tl('Everything is kept on the server under this id, and only this browser sends it. Keep it to yourself — whoever has it can change your things. An account\'s id does not open the account: sign in with Telegram for that.')}
      </p>
    </>
  );
}

const BOOL_ON = (key: string, def = true) => (doc.theme[key] === undefined ? def : doc.theme[key] === '1');
const setBool = (key: string, on: boolean, def = true) => setThemeValue(key, on === def ? null : on ? '1' : '0');

function AppearanceSection() {
  const current = () => themeOf(doc.theme);
  const pick = (t: ThemePreset) => update((d) => void (d.theme = withTheme(d.theme, t)));
  const modes: { label: string; id: string }[] = [
    { label: 'Dark', id: 'muara-dark' },
    { label: 'Grey', id: 'matte-grey' },
    { label: 'Light', id: 'matte-light' },
    { label: 'Beige', id: 'matte-beige' },
  ];
  const randomTheme = () => {
    const idx = Math.floor(Math.random() * THEMES.length);
    pick(THEMES[idx]!);
  };
  return (
    <>
      <h2>{tl('Appearance')}</h2>
      <div class="set-card">
        <Row label="Mode">
          <div class="set-inline">
            <For each={modes}>
              {(m) => {
                const preset = THEMES.find((t) => t.id === m.id);
                return (
                  <button class="btn" classList={{ primary: current() === m.id }} onClick={() => preset && pick(preset)}>
                    {tl(m.label)}
                  </button>
                );
              }}
            </For>
          </div>
        </Row>
        <Row label="Color theme">
          <div class="set-inline">
            <select
              class="box wide"
              value={current() ?? ''}
              onChange={(e) => {
                const t = THEMES.find((x) => x.id === e.currentTarget.value);
                if (t) pick(t);
              }}
            >
              <For each={THEMES}>
                {(t) => (
                  <option value={t.id} selected={current() === t.id}>
                    {t.name}
                  </option>
                )}
              </For>
            </select>
            <button class="btn" onClick={randomTheme}>
              {tl('Random')}
            </button>
          </div>
        </Row>
        <Row label="Up / down colors">
          <div class="set-inline">
            <button
              class="btn"
              classList={{ primary: (doc.theme.bull ?? '#00ff0a') !== '#e5484d' }}
              onClick={() => {
                setThemeValue('bull', null);
                setThemeValue('bear', null);
              }}
            >
              {tl('Green up red down')}
            </button>
            <button
              class="btn"
              classList={{ primary: doc.theme.bull === '#e5484d' }}
              onClick={() => {
                setThemeValue('bull', '#e5484d');
                setThemeValue('bear', '#22b07d');
              }}
            >
              {tl('Red up green down')}
            </button>
          </div>
        </Row>
        <Row label="Live data">
          <select
            class="box wide"
            value={doc.theme['live.effect'] ?? 'full'}
            onChange={(e) => setThemeValue('live.effect', e.currentTarget.value === 'full' ? null : e.currentTarget.value)}
          >
            <option value="full">{tl('Full')}</option>
            <option value="color">{tl('Colour only')}</option>
            <option value="off">{tl('Off')}</option>
          </select>
        </Row>
        <LanguageRow />
      </div>
      <div class="themes" style={{ 'margin-top': '10px' }}>
        <For each={THEMES}>
          {(t) => (
            <button class="theme-card" classList={{ on: current() === t.id }} aria-pressed={current() === t.id} onClick={() => pick(t)}>
              <ThemePreview theme={t} />
              <span class="theme-name">{t.name}</span>
              <span class="theme-note">{tl(t.note)}</span>
            </button>
          )}
        </For>
      </div>
    </>
  );
}

function TextSection() {
  const uiPx = () => Math.round(Number(doc.theme[TEXT_SCALE.name] ?? TEXT_SCALE.value) * 15);
  return (
    <>
      <h2>{tl('Text')}</h2>
      <div class="set-card">
        <Row label="Chart text size" tip="Axes, price labels, crosshair labels (Auto = 12)">
          <div class="set-inline">
            <input
              type="number"
              class="box num"
              min={8}
              max={20}
              value={doc.theme[FONT_PX.name] ?? FONT_PX.value}
              onChange={(e) => {
                const px = Number(e.currentTarget.value);
                setThemeValue(FONT_PX.name, px >= 8 && px <= 20 && String(px) !== FONT_PX.value ? String(px) : null);
              }}
            />
            <button class="btn" onClick={() => setThemeValue(FONT_PX.name, null)}>
              {tl('Auto')}
            </button>
          </div>
        </Row>
        <Row label="Interface text size" tip="Menu, panel, dialog (Auto = 15)">
          <div class="set-inline">
            <input
              type="number"
              class="box num"
              min={11}
              max={20}
              value={uiPx()}
              onChange={(e) => {
                const px = Math.min(20, Math.max(11, Number(e.currentTarget.value) || 15));
                const scale = +(px / 15).toFixed(3);
                setThemeValue(TEXT_SCALE.name, px === 15 ? null : String(scale));
              }}
            />
            <button class="btn" onClick={() => setThemeValue(TEXT_SCALE.name, null)}>
              {tl('Auto')}
            </button>
          </div>
        </Row>
        <Row label="Bold">
          <label class="set-check">
            <input type="checkbox" checked={doc.theme[FONT_BOLD.name] === '1'} onChange={(e) => setThemeValue(FONT_BOLD.name, e.currentTarget.checked ? '1' : null)} />
            <span>{tl('Bold text on page and charts')}</span>
          </label>
        </Row>
        <Row label="Text color">
          <Swatch name="text" label="Axis labels and titles" fallback="#a3a3ad" />
        </Row>
      </div>
    </>
  );
}

function CandlesSection() {
  return (
    <>
      <h2>{tl('Candles')}</h2>
      <div class="set-card">
        <CandleColours />
        <Row label="Candles in front of indicators" tip="Not applied while a heatmap layer is active">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('candles.front', true)} onChange={(e) => setBool('candles.front', e.currentTarget.checked, true)} />
            <span>{tl('Draw candles above indicators')}</span>
          </label>
        </Row>
        <Row label="Last price line">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('price.lastLine', true)} onChange={(e) => setBool('price.lastLine', e.currentTarget.checked, true)} />
            <span>{tl('Show horizontal last price line')}</span>
          </label>
        </Row>
      </div>
    </>
  );
}

function CanvasSection() {
  return (
    <>
      <h2>{tl('Canvas')}</h2>
      <div class="set-card">
        <Row label="Background style">
          <select
            class="box wide"
            value={doc.theme['canvas.bgStyle'] ?? 'solid'}
            onChange={(e) => setThemeValue('canvas.bgStyle', e.currentTarget.value === 'solid' ? null : e.currentTarget.value)}
          >
            <option value="solid">{tl('Solid')}</option>
            <option value="gradient">{tl('Gradient')}</option>
          </select>
        </Row>
        <Row label="Background color">
          <Swatch name="background" label="Chart canvas" fallback="#0e0e10" />
        </Row>
        <Row label="Grid lines">
          <div class="set-inline">
            <GridColour />
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('grid.vert', true)} onChange={(e) => setBool('grid.vert', e.currentTarget.checked, true)} />
              <span>{tl('Vertical')}</span>
            </label>
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('grid.horiz', true)} onChange={(e) => setBool('grid.horiz', e.currentTarget.checked, true)} />
              <span>{tl('Horizontal')}</span>
            </label>
          </div>
        </Row>
        <Row label="Watermark">
          <select
            class="box wide"
            value={doc.theme['canvas.watermark'] ?? 'symbol'}
            onChange={(e) => setThemeValue('canvas.watermark', e.currentTarget.value === 'symbol' ? null : e.currentTarget.value)}
          >
            <option value="symbol">{tl('Symbol name')}</option>
            <option value="none">{tl('None')}</option>
          </select>
        </Row>
        <Row label="Margins" tip="Top %, Bottom %, Right (bars)">
          <div class="set-inline">
            <span class="dim">{tl('Top %')}</span>
            <input type="number" class="box num" style={{ width: '56px' }} min={0} max={40} value={doc.theme['margin.top'] ?? '10'} onChange={(e) => setThemeValue('margin.top', e.currentTarget.value === '10' ? null : e.currentTarget.value)} />
            <span class="dim">{tl('Bottom %')}</span>
            <input type="number" class="box num" style={{ width: '56px' }} min={0} max={40} value={doc.theme['margin.bottom'] ?? '8'} onChange={(e) => setThemeValue('margin.bottom', e.currentTarget.value === '8' ? null : e.currentTarget.value)} />
            <span class="dim">{tl('Right')}</span>
            <input type="number" class="box num" style={{ width: '56px' }} min={0} max={100} value={doc.theme['margin.right'] ?? '10'} onChange={(e) => setThemeValue('margin.right', e.currentTarget.value === '10' ? null : e.currentTarget.value)} />
          </div>
        </Row>
      </div>
    </>
  );
}

function AxesSection() {
  return (
    <>
      <h2>{tl('Axes')}</h2>
      <div class="set-card">
        <Row label="Axis line color">
          <Swatch name="border" label="Axes and borders" fallback="#27272e" />
        </Row>
        <Row label="Price axis border">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('axes.priceBorder', true)} onChange={(e) => setBool('axes.priceBorder', e.currentTarget.checked, true)} />
            <span>{tl('Show price axis border')}</span>
          </label>
        </Row>
        <Row label="Last price label">
          <select
            class="box wide"
            value={doc.theme['axes.lastLabelText'] ?? 'auto'}
            onChange={(e) => setThemeValue('axes.lastLabelText', e.currentTarget.value === 'auto' ? null : e.currentTarget.value)}
          >
            <option value="auto">{tl('Label text: Auto')}</option>
            <option value="white">{tl('Label text: White')}</option>
            <option value="black">{tl('Label text: Black')}</option>
          </select>
        </Row>
        <Row label="High and low price labels">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('axes.highLow', false)} onChange={(e) => setBool('axes.highLow', e.currentTarget.checked, false)} />
            <span>{tl('Show visible high/low price badges')}</span>
          </label>
        </Row>
        <Row label="Bar countdown">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('axes.countdown', true)} onChange={(e) => setBool('axes.countdown', e.currentTarget.checked, true)} />
            <span>{tl('Show countdown to bar close')}</span>
          </label>
        </Row>
        <Row label="Time zone">
          <select class="box wide" onChange={(e) => setThemeValue(TIME_ZONE_KEY, e.currentTarget.value === LOCAL_ZONE ? null : e.currentTarget.value)}>
            <For each={zoneChoices()}>
              {(z) => (
                <option value={z.value} selected={timeZone() === z.value}>
                  {tl(z.label)}
                </option>
              )}
            </For>
          </select>
        </Row>
      </div>
    </>
  );
}

function CrosshairSection() {
  return (
    <>
      <h2>{tl('Crosshair')}</h2>
      <div class="set-card">
        <Row label="Line style">
          <select
            class="box wide"
            value={doc.theme['crosshair.style'] ?? 'dashed'}
            onChange={(e) => setThemeValue('crosshair.style', e.currentTarget.value === 'dashed' ? null : e.currentTarget.value)}
          >
            <option value="dashed">{tl('Dashed')}</option>
            <option value="dotted">{tl('Dotted')}</option>
            <option value="solid">{tl('Solid')}</option>
          </select>
        </Row>
        <Row label="Color">
          <Swatch name="crosshair" label="Crosshair lines" fallback="#84848d" />
        </Row>
        <Row label="Axis labels">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('crosshair.labels', true)} onChange={(e) => setBool('crosshair.labels', e.currentTarget.checked, true)} />
            <span>{tl('Show price and time axis labels')}</span>
          </label>
        </Row>
        <Row label="Show day of week">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('crosshair.dow', false)} onChange={(e) => setBool('crosshair.dow', e.currentTarget.checked, false)} />
            <span>{tl('Include weekday on crosshair time')}</span>
          </label>
        </Row>
      </div>
    </>
  );
}

function LegendSection() {
  return (
    <>
      <h2>{tl('Legend')}</h2>
      <div class="set-card">
        <Row label="Symbol">
          <div class="set-inline">
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.sym', true)} onChange={(e) => setBool('legend.sym', e.currentTarget.checked, true)} />
              <span>{tl('Symbol name')}</span>
            </label>
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.ivEx', true)} onChange={(e) => setBool('legend.ivEx', e.currentTarget.checked, true)} />
              <span>{tl('Interval and exchange')}</span>
            </label>
          </div>
        </Row>
        <Row label="Bar values">
          <div class="set-inline">
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.ohlc', true)} onChange={(e) => setBool('legend.ohlc', e.currentTarget.checked, true)} />
              <span>{tl('OHLC')}</span>
            </label>
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.chg', true)} onChange={(e) => setBool('legend.chg', e.currentTarget.checked, true)} />
              <span>{tl('Change %')}</span>
            </label>
          </div>
        </Row>
        <Row label="Indicators">
          <div class="set-inline">
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.indNames', true)} onChange={(e) => setBool('legend.indNames', e.currentTarget.checked, true)} />
              <span>{tl('Indicator names')}</span>
            </label>
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.pairTag', true)} onChange={(e) => setBool('legend.pairTag', e.currentTarget.checked, true)} />
              <span>{tl('Pair tag when synced')}</span>
            </label>
            <label class="set-check">
              <input type="checkbox" checked={BOOL_ON('legend.indValues', true)} onChange={(e) => setBool('legend.indValues', e.currentTarget.checked, true)} />
              <span>{tl('Indicator values')}</span>
            </label>
          </div>
        </Row>
        <Row label="Legend background">
          <label class="set-check">
            <input type="checkbox" checked={BOOL_ON('legend.bg', false)} onChange={(e) => setBool('legend.bg', e.currentTarget.checked, false)} />
            <span>{tl('Show translucent legend backdrop')}</span>
          </label>
        </Row>
      </div>
    </>
  );
}

function DataSection(props: { onClose(): void }) {
  return (
    <>
      <h2>{tl('Data & cache')}</h2>
      <div class="set-card">
        <Row label="Chart sync status">
          <span class="dim">{tl('Last data · History filled · Live stream active')}</span>
        </Row>
        <Row label="Actions">
          <div class="set-inline">
            <button class="btn" onClick={() => window.location.reload()}>
              {tl('Resync this chart')}
            </button>
            <button class="btn" onClick={() => window.location.reload()}>
              {tl('Rebuild chart resources')}
            </button>
          </div>
        </Row>
        <Row label="Mouse wheel zoom">
          <select class="box wide" onChange={(e) => setSmoothZoom(e.currentTarget.value === 'smooth')}>
            <option value="step" selected={!smoothZoom()}>
              {tl('In steps (default)')}
            </option>
            <option value="smooth" selected={smoothZoom()}>
              {tl('Smooth')}
            </option>
          </select>
        </Row>
        <Row label="Account & layouts">
          <div class="set-inline">
            <button class="btn" onClick={() => setSection('account')}>
              {tl('Account')}
            </button>
            <button class="btn" onClick={() => setSection('layouts')}>
              {tl('Layouts')}
            </button>
            <button
              class="btn danger"
              onClick={() => {
                void confirmDialog({
                  title: tl('Reset workspace'),
                  message: tl('Replace this workspace with the default layout?'),
                  confirmLabel: tl('Reset'),
                  danger: true,
                }).then((ok) => {
                  if (!ok) return;
                  resetWorkspace();
                  props.onClose();
                });
              }}
            >
              {tl('Reset workspace')}
            </button>
          </div>
        </Row>
      </div>
      <BrowserFootprints />
    </>
  );
}

const CHART_SECTIONS: { id: string; label: string; icon: IconName; keywords: string }[] = [
  { id: 'appearance', label: 'Appearance', icon: 'droplet', keywords: 'mode dark grey light beige color theme random up down live data language' },
  { id: 'text', label: 'Text', icon: 'command', keywords: 'font size chart text interface bold color' },
  { id: 'candles', label: 'Candles', icon: 'layers', keywords: 'body border wick color front indicators last price line' },
  { id: 'canvas', label: 'Canvas', icon: 'layout', keywords: 'background solid gradient grid vertical horizontal watermark margins top bottom right' },
  { id: 'axes', label: 'Axes', icon: 'settings', keywords: 'axis line border last price label high low countdown time zone' },
  { id: 'crosshair', label: 'Crosshair', icon: 'search', keywords: 'line style dashed dotted solid color axis labels day of week' },
  { id: 'legend', label: 'Legend', icon: 'list', keywords: 'symbol interval exchange ohlc change indicators pair tag values background' },
  { id: 'sounds', label: 'Sounds', icon: 'indicators', keywords: 'sound audio alert liquidation tape order volume mute beep chime preview' },
  { id: 'data', label: 'Data & cache', icon: 'command', keywords: 'sync resync rebuild memory cache heatmap storage footprints reset' },
  { id: 'admin', label: 'Admin', icon: 'disk', keywords: 'admin recorder record recording server password pairs pair retention keep prune order book trades bubbles' },
];
const ACCOUNT_SECTIONS: { id: string; label: string; icon: IconName }[] = [
  { id: 'account', label: 'Account', icon: 'user' },
  { id: 'telegram', label: 'Telegram', icon: 'send' },
  { id: 'trading', label: 'Trading accounts', icon: 'layers' },
  { id: 'layouts', label: 'Layouts', icon: 'layout' },
  { id: 'advanced', label: 'Advanced', icon: 'command' },
];
/** The section open last, for the next time Settings opens. */
const section = settingsSection;
const setSection = setSettingsSection;
/** The trading accounts, loaded with the order system the first time they are opened. */
const TradingSettings = lazy(() => import('../trade/TradingSettings'));
/** The sound choices, loaded with the synth the first time Sounds is opened. */
const SoundsSection = lazy(() => import('./SoundSettings').then((m) => ({ default: m.SoundsSection })));
/** The recorder's dashboard, loaded the first time Admin is opened. */
const AdminSection = lazy(() => import('./Admin').then((m) => ({ default: m.AdminSection })));
/** Trading accounts are for those signed in with Telegram; a local build, with no bot to sign in through, opens them as is. */
const tradingOpen = () => import.meta.env.DEV || !!session();

export function Settings(props: { onClose(): void }) {
  const [query, setQuery] = createSignal('');
  const isAccountMode = () => ACCOUNT_SECTIONS.some((s) => s.id === section());
  const visibleChartSections = () => {
    const q = query().trim().toLowerCase();
    if (!q) return CHART_SECTIONS;
    return CHART_SECTIONS.filter((s) => s.label.toLowerCase().includes(q) || s.keywords.includes(q));
  };
  const resetAllChartSettings = () => {
    update((d) => {
      const base = withTheme(d.theme, THEMES[0]!);
      for (const k of Object.keys(base)) {
        if (k.startsWith('live.') || k.startsWith('candles.') || k.startsWith('price.') || k.startsWith('canvas.') || k.startsWith('grid.') || k.startsWith('margin.') || k.startsWith('axes.') || k.startsWith('crosshair.') || k.startsWith('legend.')) {
          delete base[k];
        }
      }
      delete base[FONT_PX.name];
      delete base[TEXT_SCALE.name];
      delete base[FONT_BOLD.name];
      delete base.grid;
      delete base.gridColor;
      d.theme = base;
    });
  };
  const activeSectionLabel = () =>
    [...CHART_SECTIONS, ...ACCOUNT_SECTIONS].find((s) => s.id === section())?.label ?? '';
  return (
    <div class="isd-backdrop" onPointerDown={() => props.onClose()}>
      <div
        class="isd isd-settings dialog settings"
        role="dialog"
        aria-label={tl(isAccountMode() ? 'Account & workspace' : 'Chart settings')}
        tabIndex={-1}
        ref={(el) => queueMicrotask(() => el.focus())}
        onPointerDown={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== 'Escape') return;
          e.stopPropagation();
          props.onClose();
        }}
      >
        <aside class="isd-side">
          <div class="isd-title">{tl(isAccountMode() ? 'Account & workspace' : 'Chart settings')}</div>
          <div class="isd-place">{tl(isAccountMode() ? 'Sync & profile' : 'Applies to all charts')}</div>
          <nav class="isd-nav set-nav">
            <Show
              when={!isAccountMode()}
              fallback={
                <>
                  <button onClick={() => setSection('appearance')}>
                    <span>← {tl('Chart settings')}</span>
                  </button>
                  <For each={ACCOUNT_SECTIONS.filter((s) => s.id !== 'trading' || tradingOpen())}>
                    {(s) => (
                      <button classList={{ on: section() === s.id }} onClick={() => setSection(s.id)}>
                        <Icon name={s.icon} size={14} />
                        <span>{tl(s.label)}</span>
                      </button>
                    )}
                  </For>
                  <button onClick={() => setSection('admin')}>
                    <Icon name="disk" size={14} />
                    <span>{tl('Admin')}</span>
                  </button>
                </>
              }
            >
              <For each={visibleChartSections()}>
                {(s) => (
                  <button classList={{ on: section() === s.id }} onClick={() => setSection(s.id)}>
                    <Icon name={s.icon} size={14} />
                    <span>{tl(s.label)}</span>
                  </button>
                )}
              </For>
            </Show>
          </nav>
        </aside>
        <section class="isd-main">
          <header>
            <span class="isd-heading">{tl(activeSectionLabel())}</span>
            <Show when={!isAccountMode()}>
              <input
                class="isd-search"
                placeholder={tl('Search settings')}
                value={query()}
                onInput={(e) => {
                  setQuery(e.currentTarget.value);
                  const first = visibleChartSections()[0];
                  if (first && !visibleChartSections().some((s) => s.id === section())) setSection(first.id);
                }}
              />
            </Show>
            <button class="isd-x" aria-label={tl('Close')} onClick={() => props.onClose()}>
              ✕
            </button>
          </header>
          <div class="isd-body set-body">
            <Show when={section() === 'appearance'}><AppearanceSection /></Show>
            <Show when={section() === 'text'}><TextSection /></Show>
            <Show when={section() === 'candles'}><CandlesSection /></Show>
            <Show when={section() === 'canvas'}><CanvasSection /></Show>
            <Show when={section() === 'axes'}><AxesSection /></Show>
            <Show when={section() === 'crosshair'}><CrosshairSection /></Show>
            <Show when={section() === 'legend'}><LegendSection /></Show>
            <Show when={section() === 'sounds'}><SoundsSection /></Show>
            <Show when={section() === 'data'}><DataSection onClose={props.onClose} /></Show>
            <Show when={section() === 'account'}><AccountSection /></Show>
            <Show when={section() === 'telegram'}><TelegramSection /></Show>
            <Show when={section() === 'trading'}>
              <Show when={tradingOpen()} fallback={<p class="dim">{tl('Sign in with Telegram (Account, above) to add trading accounts.')}</p>}>
                <TradingSettings />
              </Show>
            </Show>
            <Show when={section() === 'layouts'}><LayoutsSection /></Show>
            <Show when={section() === 'admin'}><AdminSection /></Show>
            <Show when={section() === 'advanced'}><AdvancedSection onClose={props.onClose} /></Show>
          </div>
          <footer>
            <Show when={!isAccountMode() && section() !== 'admin' && section() !== 'sounds'}>
              <button class="isd-restore" onClick={resetAllChartSettings}>
                {tl('Reset all')}
              </button>
              <span class="isd-note">{tl('Changes apply at once')}</span>
            </Show>
            <span class="isd-grow" />
            <button class="isd-done" onClick={() => props.onClose()}>
              {tl('Done')}
            </button>
          </footer>
        </section>
      </div>
    </div>
  );
}
