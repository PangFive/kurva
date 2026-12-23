/**
 * Price alerts as TradingView lists them: every alert with its state — Active,
 * or Stopped once it has triggered — and a log of what fired. An alert is made
 * from the chart's price axis (the clock by the crosshair's price) or here,
 * where a rule on indicators can be made too, for the server to watch.
 */
import { createEffect, createMemo, createSignal, For, Index, onCleanup, Show } from 'solid-js';
import { setOverlay } from '../app/ui';
import { lastPrice } from '../engine/client';
import { conditionLabel, CONDITIONS, rose } from '../lib/alert-rules';
import {
  alertState,
  clearAlertLog,
  clearAlerts,
  createAlert,
  createRuleAlert,
  deleteAlert,
  digitsFor,
  editAlert,
  markLogSeen,
  openMarket,
  restartAlert,
  restartAllAlerts,
  titleOf,
  unread,
} from '../lib/alerts';
import { api, errorText, type Alert, type AlertCondition, type AlertLog } from '../lib/api';
import { useDismiss } from '../lib/dismiss';
import { confirmDialog } from '../lib/dialog';
import { ExchangeLogo, exchangeOfVenue } from '../lib/exchanges';
import { formatPrice } from '../lib/format';
import { Icon } from '../lib/icons';
import { parseMarket, symbolOf } from '../lib/markets';
import {
  buildRule,
  isField,
  MAX_RULE_ROWS,
  newRow,
  opOf,
  pickSource,
  RULE_TIMEFRAMES,
  sourceOf,
  targetOf,
  withKind,
  withOp,
  withSource,
  type CatalogParam,
  type RowDraft,
  type RuleCatalog,
  type SourcePick,
  type TargetKind,
  type Values,
} from '../lib/rule-form';
import { describeRule, ruleCatalog, validateRule, type RuleCheck } from '../lib/rules-engine';
import { formatAlertTime } from '../lib/timezone';
import { toast } from '../lib/toasts';
import type { AlertSort, AlertsPanelState } from '../workspace/model';
import { marketOf, patchPanel, targetChart } from '../workspace/store';
import { tl, tlf } from '../lib/i18n';
import { PanelHeadEnd, PanelHeadStart } from '../workspace/panel-chrome';

const SORTS: { value: AlertSort; label: string }[] = [
  { value: 'newest', label: 'Newest first' },
  { value: 'symbol', label: 'By symbol' },
  { value: 'state', label: 'Active first' },
];

/** The alert being made or edited in the form. */
interface Form {
  id: number | null;
  market: string;
  condition: AlertCondition;
  price: string;
  message: string;
  repeat: boolean;
  server: boolean;
  /** A rule is only made here, never edited. */
  kind: 'price' | 'rule';
  timeframe: string;
  /** Any one row is enough, rather than all of them. */
  any: boolean;
  rows: RowDraft[];
}

const NO_RULE = { kind: 'price' as const, timeframe: '1h', any: false, rows: [] as RowDraft[] };

const TARGET_LABELS: Partial<Record<TargetKind, string>> = { value: 'Value', source: 'Another line', average: 'Multiple of its average' };

/** The venues the server can watch a price on with no page open. */
const SERVER_VENUES: string[] = ['binance-spot', 'binance-perp', 'bybit-spot', 'bybit-perp'];
const serverWatches = (market: string) => SERVER_VENUES.includes(parseMarket(market)?.venue ?? '');

/** What a rule or script alert carries that a price alert has not. */
type StudyAlert = Alert & {
  timeframe?: string;
  markets?: string[];
  rule?: { any?: boolean; rows?: { source: string; op: string; target?: string }[] };
};

const isPriced = (a: Alert) => (a.kind ?? 'price') === 'price';

/** A rule's or a script's alert has no level to be named by: its markets, kind and timeframe say it. */
function studyTitle(a: StudyAlert): string {
  const count = a.markets?.length ?? 0;
  return [count > 1 ? tlf('{0} markets', count) : symbolOf(a.market), a.kind === 'rule' ? tl('Rule') : tl('Script'), a.timeframe].filter(Boolean).join(' · ');
}

/** A rule's rows, led by whether one of them or all of them must hold: as the engine tells them, else its own words. */
function ruleText(a: StudyAlert, told?: string[]): string {
  const rows = a.rule?.rows ?? [];
  if (!rows.length) return '';
  return `${a.rule?.any ? tl('any of') : tl('all of')}: ${(told ?? rows.map((r) => [r.source, r.op, r.target].filter(Boolean).join(' '))).join(', ')}`;
}

/** What the engine told of each rule, kept: the list is read again every half minute. */
const toldRows = new Map<string, string[]>();

function RuleRows(props: { alert: StudyAlert }) {
  const rule = createMemo(() => JSON.stringify(props.alert.rule ?? null));
  const [told, setTold] = createSignal<string[]>();
  createEffect(() => {
    const json = rule();
    const kept = toldRows.get(json);
    setTold(kept);
    if (kept || !props.alert.rule?.rows?.length) return;
    describeRule(json).then(
      (d) => {
        if (!d.ok) return;
        toldRows.set(json, d.rows);
        if (rule() === json) setTold(d.rows);
      },
      () => {},
    );
  });
  return <span class="al-rows">{ruleText(props.alert, told())}</span>;
}

/** The inputs of a source, a condition or a third word, as the catalogue lists them. */
function ParamFields(props: { params: CatalogParam[]; values: Values; onChange: (name: string, value: string) => void }) {
  return (
    <For each={props.params}>
      {(p) => (
        <label>
          {p.label}
          <Show when={p.options} fallback={<input inputmode="decimal" value={props.values[p.name] ?? ''} onInput={(e) => props.onChange(p.name, e.currentTarget.value)} />}>
            <select onChange={(e) => props.onChange(p.name, e.currentTarget.value)}>
              <For each={p.options}>
                {(o) => (
                  <option value={String(o.value)} selected={props.values[p.name] === String(o.value)}>
                    {o.label}
                  </option>
                )}
              </For>
            </select>
          </Show>
        </label>
      )}
    </For>
  );
}

/** The catalogue's sources under their groups; `number` adds a first choice that is no source, for a channel's bound. */
function SourceSelect(props: { catalog: RuleCatalog; label: string; value: string; number?: boolean; onChange: (id: string) => void }) {
  const groups = createMemo(() => [...new Set(props.catalog.sources.map((s) => s.group))].map((group) => ({ group, sources: props.catalog.sources.filter((s) => s.group === group) })));
  return (
    <label>
      {props.label}
      <select onChange={(e) => props.onChange(e.currentTarget.value)}>
        <Show when={props.number}>
          <option value="" selected={!props.value}>
            {tl('Number')}
          </option>
        </Show>
        <For each={groups()}>
          {(g) => (
            <optgroup label={g.group}>
              <For each={g.sources}>
                {(s) => (
                  <option value={s.id} selected={s.id === props.value}>
                    {s.label}
                  </option>
                )}
              </For>
            </optgroup>
          )}
        </For>
      </select>
    </label>
  );
}

/** One row of a rule: what is read, how it is weighed, and against what. */
function RuleRow(props: { catalog: RuleCatalog; row: RowDraft; onChange: (row: RowDraft) => void }) {
  const source = () => sourceOf(props.catalog, props.row.source.id);
  const op = () => opOf(props.catalog, props.row.op);
  const target = () => targetOf(op(), props.row.kind);
  const set = (patch: Partial<RowDraft>) => props.onChange({ ...props.row, ...patch });
  const typed = (pick: SourcePick, name: string, value: string): SourcePick => ({ id: pick.id, values: { ...pick.values, [name]: value } });
  const setTarget = (name: string, value: string) => set({ targetValues: { ...props.row.targetValues, [name]: value } });
  return (
    <>
      <SourceSelect catalog={props.catalog} label={tl('Source')} value={props.row.source.id} onChange={(id) => props.onChange(withSource(props.catalog, props.row, id))} />
      <ParamFields params={source()?.params ?? []} values={props.row.source.values} onChange={(name, value) => set({ source: typed(props.row.source, name, value) })} />
      <label>
        {tl('Condition')}
        <select onChange={(e) => props.onChange(withOp(props.catalog, props.row, e.currentTarget.value))}>
          <For each={props.catalog.ops}>
            {(o) => (
              <option value={o.id} selected={o.id === props.row.op} disabled={o.needsStudy && isField(source())}>
                {o.label}
              </option>
            )}
          </For>
        </select>
      </label>
      <ParamFields params={op()?.params ?? []} values={props.row.opValues} onChange={(name, value) => set({ opValues: { ...props.row.opValues, [name]: value } })} />
      <Show when={(op()?.targets.length ?? 0) > 1}>
        <label>
          {tl('Target')}
          <select onChange={(e) => props.onChange(withKind(props.catalog, props.row, e.currentTarget.value as TargetKind))}>
            <For each={op()?.targets}>
              {(t) => (
                <option value={t.kind} selected={t.kind === props.row.kind}>
                  {tl(TARGET_LABELS[t.kind] ?? t.kind)}
                </option>
              )}
            </For>
          </select>
        </label>
      </Show>
      <Show when={props.row.kind === 'source'}>
        <SourceSelect catalog={props.catalog} label={tl('Line')} value={props.row.other.id} onChange={(id) => set({ other: pickSource(props.catalog, id) })} />
        <ParamFields params={sourceOf(props.catalog, props.row.other.id)?.params ?? []} values={props.row.other.values} onChange={(name, value) => set({ other: typed(props.row.other, name, value) })} />
      </Show>
      <Show when={props.row.kind === 'channel'} fallback={<ParamFields params={target()?.params ?? []} values={props.row.targetValues} onChange={setTarget} />}>
        <For each={['low', 'high'] as const}>
          {(bound) => {
            const param = () => target()?.params.find((p) => p.name === bound);
            const line = () => props.row[bound];
            return (
              <>
                <SourceSelect catalog={props.catalog} label={param()?.label ?? ''} value={line()?.id ?? ''} number onChange={(id) => set({ [bound]: id ? pickSource(props.catalog, id) : null })} />
                <Show
                  when={line()}
                  fallback={
                    <label>
                      {tl('Value')}
                      <input inputmode="decimal" value={props.row.targetValues[bound] ?? ''} onInput={(e) => setTarget(bound, e.currentTarget.value)} />
                    </label>
                  }
                >
                  {(pick) => <ParamFields params={sourceOf(props.catalog, pick().id)?.params ?? []} values={pick().values} onChange={(name, value) => set({ [bound]: typed(pick(), name, value) })} />}
                </Show>
              </>
            );
          }}
        </For>
      </Show>
    </>
  );
}

const failed =(what: string) => (e: unknown) => toast({ tone: 'warn', title: what, body: errorText(e) });

function MarketTag(props: { market: string }) {
  return (
    <span class="al-market">
      <ExchangeLogo exchange={exchangeOfVenue(parseMarket(props.market)?.venue ?? 'binance')} size={12} />
      {symbolOf(props.market)}
    </span>
  );
}

/** Which way the price came to the level: green up, red down, nothing unknown. */
function Way(props: { condition: AlertCondition; level: number; startPrice: number | null }) {
  const way = () => rose(props.condition, props.level, props.startPrice);
  return (
    <Show when={way() !== null}>
      <span class={way() ? 'bull' : 'bear'}>{way() ? '▲' : '▼'} </span>
    </Show>
  );
}

export function AlertsPanel(props: { panel: AlertsPanelState }) {
  const id = props.panel.id;
  const [query, setQuery] = createSignal('');
  const [searching, setSearching] = createSignal(false);
  const [menu, setMenu] = createSignal(false);
  const [form, setForm] = createSignal<Form | null>(null);
  useDismiss(menu, () => setMenu(false));

  const tab = () => props.panel.tab;
  const setTab = (t: 'alerts' | 'log') => {
    patchPanel(id, { tab: t });
    if (t === 'log') markLogSeen();
  };
  // A log shown is a log read.
  createEffect(() => {
    if (tab() === 'log' && alertState.log.length) markLogSeen();
  });

  const matches = (market: string, text: string) => {
    const q = query().trim().toUpperCase();
    return !q || market.toUpperCase().includes(q) || text.toUpperCase().includes(q);
  };

  const alerts = createMemo(() => {
    const list = alertState.alerts.filter((a) => matches(a.market, a.message ?? ''));
    const sort = props.panel.sort;
    return [...list].sort((a, b) => {
      if (sort === 'symbol') return symbolOf(a.market).localeCompare(symbolOf(b.market)) || b.id - a.id;
      if (sort === 'state') return Number(b.active) - Number(a.active) || b.id - a.id;
      return b.id - a.id;
    });
  });
  const log = createMemo(() => alertState.log.filter((l) => matches(l.market, l.message ?? '')));
  const stopped = () => alertState.alerts.filter((a) => !a.active).length;

  // The bot is set up on this server but this browser never linked a chat, so
  // everything that fires goes nowhere: the panel says so rather than keeping
  // the quiet to itself.
  const [telegramMissing, setTelegramMissing] = createSignal(false);
  const readTelegram = async () => {
    try {
      const state = await api.telegram();
      setTelegramMissing(state.enabled && state.chats.length === 0);
    } catch {
      setTelegramMissing(false);
    }
  };
  void readTelegram();
  const telegramTimer = setInterval(() => void readTelegram(), 60_000);
  onCleanup(() => clearInterval(telegramTimer));

  /** A new alert on the chart in use, at its last price. */
  const newAlert = () => {
    const chart = targetChart();
    if (!chart) return;
    const market = marketOf(chart);
    const p = lastPrice(chart.id);
    const price = p && p.market === market ? formatPrice(p.price, digitsFor(market, p.price)).replaceAll(',', '') : '';
    setForm({ id: null, market, condition: 'crossing', price, message: '', repeat: false, server: false, ...NO_RULE });
  };
  const edit = (a: Alert) =>
    setForm({ id: a.id, market: a.market, condition: a.condition, price: String(a.price), message: a.message ?? '', repeat: !!a.repeat, server: !!a.server, ...NO_RULE });

  // ---------------------------------------------------------------- rules
  // The engine lists what a row can be, and says what the rows make.
  const [catalog, setCatalog] = createSignal<RuleCatalog>();
  const [catalogError, setCatalogError] = createSignal('');
  const startRows = (c: RuleCatalog) => {
    const f = form();
    if (f?.kind === 'rule' && !f.rows.length) setForm({ ...f, rows: [newRow(c)] });
  };
  const ruleForm = () => {
    const f = form();
    if (!f) return;
    setForm({ ...f, kind: 'rule' });
    const known = catalog();
    if (known) return startRows(known);
    setCatalogError('');
    ruleCatalog().then(
      (c) => {
        setCatalog(c);
        startRows(c);
      },
      (e) => setCatalogError(errorText(e)),
    );
  };
  const patchForm = (patch: Partial<Form>) => {
    const f = form();
    if (f) setForm({ ...f, ...patch });
  };
  /** The rule as the form has it now; empty while something in it is not filled in. */
  const built = createMemo(() => {
    const f = form();
    const c = catalog();
    const rule = f?.kind === 'rule' && c ? buildRule(c, f.rows, f.any, f.timeframe) : null;
    return rule ? JSON.stringify(rule) : '';
  });
  /** What the engine answered, and for which rule. */
  const [checked, setChecked] = createSignal<{ rule: string; title: string; check: RuleCheck | null; failure: string }>();
  createEffect(() => {
    const rule = built();
    if (!rule) return;
    Promise.all([describeRule(rule), validateRule(rule)]).then(
      ([told, check]) => {
        if (built() === rule) setChecked({ rule, title: told.ok ? told.title : '', check, failure: '' });
      },
      (e) => {
        if (built() === rule) setChecked({ rule, title: '', check: null, failure: errorText(e) });
      },
    );
  });
  const answer = () => (built() ? checked() : undefined);
  const refusal = () => {
    const a = answer();
    if (a?.failure) return a.failure;
    if (!a?.check || a.check.ok) return '';
    const { what, token } = a.check.error;
    return token ? `${what} (${token})` : what;
  };
  const silent = () => {
    const c = answer()?.check;
    return c?.ok && c.partial ? (c.reason ?? '') : '';
  };
  const ruleReady = () => {
    const f = form();
    const a = checked();
    return !!f && serverWatches(f.market) && !!built() && a?.rule === built() && a.check?.ok === true;
  };

  const saveRule = async (f: Form) => {
    if (!ruleReady()) return;
    try {
      await createRuleAlert({ market: f.market, timeframe: f.timeframe, rule: JSON.parse(built()), message: f.message.trim() || null, repeat: f.repeat, server: true });
      setForm(null);
    } catch (e) {
      failed('Alert not created')(e);
    }
  };

  /** A log entry names no kind and keeps no level for a rule or script: the alert it came from says, while it lasts. */
  const logTitle = (l: AlertLog) => {
    if (l.price > 0) return titleOf(l);
    const from = alertState.alerts.find((a) => a.id === l.alertId);
    return from && !isPriced(from) ? studyTitle(from) : `${symbolOf(l.market)} · ${tl('Alert')}`;
  };

  /** What the market costs now, which says which way a level is reached. */
  const marketPrice = (market: string): number | undefined => {
    const chart = targetChart();
    const p = chart && lastPrice(chart.id);
    return p && p.market === market && Number.isFinite(p.price) ? p.price : undefined;
  };

  const save = async () => {
    const f = form();
    if (!f) return;
    if (f.kind === 'rule') return saveRule(f);
    const price = Number(f.price.replaceAll(',', ''));
    if (!(price > 0)) {
      toast({ tone: 'warn', title: 'Enter a price above zero' });
      return;
    }
    const atPrice = marketPrice(f.market);
    const server = f.server && serverWatches(f.market);
    try {
      if (f.id === null) await createAlert(f.market, f.condition, price, f.message.trim() || null, atPrice, { repeat: f.repeat, server });
      else await editAlert(f.id, { condition: f.condition, price, message: f.message.trim() || null, atPrice, repeat: f.repeat, server });
      setForm(null);
    } catch (e) {
      failed(f.id === null ? 'Alert not created' : 'Alert not saved')(e);
    }
  };

  const run = (f: () => Promise<void>, what: string) => () => {
    setMenu(false);
    f().catch(failed(what));
  };
  const triggered = (n: number) => `${n} triggered alert${n === 1 ? '' : 's'}`;
  const entries = (n: number) => `${n} log ${n === 1 ? 'entry' : 'entries'}`;
  const restartTriggered = run(restartAllAlerts, 'Alerts not restarted');
  const deleteTriggered = () => {
    void confirmDialog({
      title: tl('Delete triggered alerts'),
      message: `Delete ${triggered(stopped())}?`,
      confirmLabel: tl('Delete'),
      danger: true,
    }).then((ok) => {
      if (ok) run(() => clearAlerts('stopped'), 'Alerts not deleted')();
      else setMenu(false);
    });
  };
  const clearLog = () => {
    void confirmDialog({
      title: tl('Clear log'),
      message: `Clear ${entries(alertState.log.length)}?`,
      confirmLabel: tl('Clear'),
      danger: true,
    }).then((ok) => {
      if (ok) run(clearAlertLog, 'Log not cleared')();
      else setMenu(false);
    });
  };

  return (
    <div class="panelcol al">
      <div class="al-tabs">
        <button classList={{ on: tab() === 'alerts' }} onClick={() => setTab('alerts')}>
          {tl('Alerts')}
        </button>
        <button classList={{ on: tab() === 'log' }} onClick={() => setTab('log')}>
          {tl('Log')}
          <Show when={unread() > 0}>
            <span class="al-badge">{unread()}</span>
          </Show>
        </button>
      </div>
      <Show when={telegramMissing()}>
        <button class="al-notice" onClick={() => setOverlay({ kind: 'settings' })}>
          {tl('▲ Alerts are not going to Telegram — this browser has no chat linked. Connect it in Settings.')}
        </button>
      </Show>
      <div class="toolbar">
        <PanelHeadStart panelId={props.panel.id} />
        <Show when={tab() === 'alerts'}>
          <button class="iconbtn" data-tip="Create an alert on the chart's market" onClick={newAlert}>
            <Icon name="bell" size={14} />
          </button>
        </Show>
        <Show when={searching()} fallback={<span class="spacer" />}>
          <input class="al-search" placeholder={tl('Search')} value={query()} ref={(el) => setTimeout(() => el.focus())} onInput={(e) => setQuery(e.currentTarget.value)} onKeyDown={(e) => e.key === 'Escape' && (setQuery(''), setSearching(false))} />
        </Show>
        <button class="iconbtn" classList={{ on: searching() }} data-tip="Search" onClick={() => (setSearching(!searching()), setQuery(''))}>
          <Icon name="search" size={13} />
        </button>
        <Show when={tab() === 'alerts'}>
          <button
            class="iconbtn"
            data-tip={tlf('Sort: {0}', SORTS.find((s) => s.value === props.panel.sort)?.label)}
            onClick={() => patchPanel(id, { sort: SORTS[(SORTS.findIndex((s) => s.value === props.panel.sort) + 1) % SORTS.length]!.value })}
          >
            <Icon name="sort" size={13} />
          </button>
        </Show>
        <span class="al-more">
          <button class="iconbtn" data-tip="More" onClick={() => setMenu(!menu())}>
            <Icon name="more" size={14} stroke={3} />
          </button>
          <Show when={menu()}>
            <div class="menu" style={{ right: '0', top: 'calc(100% + 4px)' }} onPointerDown={(e) => e.stopPropagation()}>
              <button disabled={!stopped()} onClick={restartTriggered}>
                {tl('Restart all triggered')}
              </button>
              <button disabled={!stopped()} onClick={deleteTriggered}>
                {tl('Delete all triggered')}
              </button>
              <button disabled={!alertState.log.length} onClick={clearLog}>
                {tl('Clear log')}
              </button>
              <hr />
              <button
                disabled={!alertState.alerts.length}
                onClick={() => {
                  void confirmDialog({
                    title: tl('Delete all alerts'),
                    message: `Delete all ${alertState.alerts.length} alerts?`,
                    confirmLabel: tl('Delete all'),
                    danger: true,
                  }).then((ok) => {
                    if (ok) run(() => clearAlerts('all'), 'Alerts not deleted')();
                    else setMenu(false);
                  });
                }}
              >
                {tl('Delete all alerts')}
              </button>
            </div>
          </Show>
        </span>
        <PanelHeadEnd panelId={props.panel.id} />
      </div>

      {/* The log's clean-up in sight rather than only under the menu. */}
      <Show when={tab() === 'log' && alertState.log.length > 0}>
        <div class="al-bulk">
          <span>{alertState.log.length === 1 ? tl('1 entry') : tlf('{0} entries', alertState.log.length)}</span>
          <button class="del" onClick={clearLog}>
            <Icon name="trash" size={12} />
            <span>{tl('Clear log')}</span>
          </button>
        </div>
      </Show>

      <Show when={form()}>
        {(f) => (
          <form
            class="al-form"
            classList={{ 'al-rule': f().kind === 'rule' }}
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <div class="al-form-title">
              {f().id === null ? tl('New alert') : tl('Edit alert')} · <MarketTag market={f().market} />
            </div>
            <Show when={f().id === null}>
              <div class="al-tabs" role="group" aria-label={tl('Type')}>
                <button type="button" classList={{ on: f().kind === 'price' }} aria-pressed={f().kind === 'price'} onClick={() => patchForm({ kind: 'price' })}>
                  {tl('Price')}
                </button>
                <button type="button" classList={{ on: f().kind === 'rule' }} aria-pressed={f().kind === 'rule'} onClick={ruleForm}>
                  {tl('Rule')}
                </button>
              </div>
            </Show>
            <Show when={f().kind === 'price'}>
              <label>
                {tl('Condition')}
                <select value={f().condition} onChange={(e) => setForm({ ...f(), condition: e.currentTarget.value as AlertCondition })}>
                  <For each={CONDITIONS}>{(c) => <option value={c.value}>{tl(c.label)}</option>}</For>
                </select>
              </label>
              <label>
                {tl('Price')}
                <input inputmode="decimal" value={f().price} onInput={(e) => setForm({ ...f(), price: e.currentTarget.value })} />
              </label>
            </Show>
            <Show when={f().kind === 'rule'}>
              <label>
                {tl('Timeframe')}
                <select onChange={(e) => patchForm({ timeframe: e.currentTarget.value })}>
                  <For each={RULE_TIMEFRAMES}>
                    {(t) => (
                      <option value={t} selected={t === f().timeframe}>
                        {t}
                      </option>
                    )}
                  </For>
                </select>
              </label>
              <label>
                {tl('Match')}
                <select onChange={(e) => patchForm({ any: e.currentTarget.value === 'any' })}>
                  <option value="all" selected={!f().any}>
                    {tl('All')}
                  </option>
                  <option value="any" selected={f().any}>
                    {tl('Any')}
                  </option>
                </select>
              </label>
              <Show when={catalog()} fallback={<div class={catalogError() ? 'al-err' : 'al-form-hint'}>{catalogError() || tl('Loading…')}</div>}>
                {(c) => (
                  <>
                    <Index each={f().rows}>
                      {(row, i) => (
                        <div class="al-cond">
                          <RuleRow catalog={c()} row={row()} onChange={(next) => patchForm({ rows: f().rows.map((r, j) => (j === i ? next : r)) })} />
                          <Show when={f().rows.length > 1}>
                            <button type="button" class="tb al-cond-remove" onClick={() => patchForm({ rows: f().rows.filter((_, j) => j !== i) })}>
                              {tl('Remove')}
                            </button>
                          </Show>
                        </div>
                      )}
                    </Index>
                    <button type="button" class="tb al-cond-add" disabled={f().rows.length >= MAX_RULE_ROWS} onClick={() => patchForm({ rows: [...f().rows, newRow(c())] })}>
                      {tl('+ Add condition')}
                    </button>
                  </>
                )}
              </Show>
              <Show when={catalog() && !built()}>
                <div class="al-form-hint">{tl('Fill in every field')}</div>
              </Show>
              <Show when={answer()?.title}>
                <div class="al-preview">{answer()!.title}</div>
              </Show>
              <Show when={refusal()}>
                <div class="al-err" role="alert">
                  {refusal()}
                </div>
              </Show>
              <Show when={silent()}>
                <div class="al-warn">{silent()}</div>
              </Show>
            </Show>
            <label>
              {tl('Message')}
              <input placeholder={tl('Optional')} maxLength={280} value={f().message} onInput={(e) => setForm({ ...f(), message: e.currentTarget.value })} />
            </label>
            <label>
              {tl('Fires')}
              <select value={f().repeat ? 'every' : 'once'} onChange={(e) => setForm({ ...f(), repeat: e.currentTarget.value === 'every' })}>
                <option value="once">{tl('Once')}</option>
                <option value="every">{tl('Every time')}</option>
              </select>
            </label>
            <label class="al-check">
              {/* Only the server weighs a rule, so for one the box stays ticked. */}
              <input type="checkbox" checked={(f().kind === 'rule' || f().server) && serverWatches(f().market)} disabled={f().kind === 'rule' || !serverWatches(f().market)} onChange={(e) => setForm({ ...f(), server: e.currentTarget.checked })} />
              <span>{tl('Watch on server when no page is open')}</span>
            </label>
            <Show when={!serverWatches(f().market)}>
              <div class="al-form-hint">{f().kind === 'rule' ? tl('Rule alerts run on the server: Binance and Bybit only') : tl('Binance and Bybit only')}</div>
            </Show>
            <div class="al-form-actions">
              <button type="button" class="tb" onClick={() => setForm(null)}>
                {tl('Cancel')}
              </button>
              <button type="submit" class="tb on" disabled={f().kind === 'rule' && !ruleReady()}>
                {f().id === null ? tl('Create') : tl('Save')}
              </button>
            </div>
          </form>
        )}
      </Show>

      <div class="scroll">
        <Show when={tab() === 'alerts'}>
          <For each={alerts()} fallback={<div class="empty">{alertState.error ? `▲ ${alertState.error}` : query() ? tl('No alert matches.') : tl('No alerts. Hover the chart’s price axis and click the clock, or use the clock above.')}</div>}>
            {(a) => (
              <div class="al-row" classList={{ stopped: !a.active }} onClick={() => openMarket(a.market)}>
                <div class="al-title">
                  <Show when={isPriced(a)} fallback={studyTitle(a)}>
                    <Way condition={a.condition} level={a.price} startPrice={a.startPrice} />
                    {titleOf(a)}
                  </Show>
                </div>
                <Show when={a.message}>
                  <div class="al-message">{a.message}</div>
                </Show>
                <div class="al-sub">
                  <MarketTag market={a.market} />
                  <span class="dim">•</span>
                  <Show when={a.active} fallback={<span class="al-state stopped">{tl('Stopped — Triggered')}</span>}>
                    <span class="al-state active">{tl('Active')}</span>
                  </Show>
                  <Show when={!a.active && a.triggeredAt}>
                    <span class="dim">• {formatAlertTime(a.triggeredAt!)}</span>
                  </Show>
                  <Show when={a.repeat}>
                    <span class="al-tag">{tl('every time')}</span>
                  </Show>
                  <Show when={a.server}>
                    <span class="al-tag">{tl('server')}</span>
                  </Show>
                  <Show when={a.kind === 'rule' && ruleText(a)}>
                    <RuleRows alert={a} />
                  </Show>
                </div>
                <div class="al-actions" onClick={(e) => e.stopPropagation()}>
                  <Show when={!a.active}>
                    <button data-tip="Restart" aria-label={tl('Restart')} onClick={() => restartAlert(a.id).catch(failed('Alert not restarted'))}>
                      <Icon name="reset" size={13} />
                    </button>
                  </Show>
                  <Show when={isPriced(a)}>
                    <button data-tip="Edit" aria-label={tl('Edit')} onClick={() => edit(a)}>
                      <Icon name="pencil" size={13} />
                    </button>
                  </Show>
                  <button class="del" data-tip="Delete" aria-label={tl('Delete')} onClick={() => deleteAlert(a.id).catch(failed('Alert not deleted'))}>
                    <Icon name="trash" size={13} />
                  </button>
                </div>
              </div>
            )}
          </For>
        </Show>
        <Show when={tab() === 'log'}>
          <For each={log()} fallback={<div class="empty">{tl('Nothing has triggered yet.')}</div>}>
            {(l) => (
              <div class="al-row" onClick={() => openMarket(l.market)}>
                <div class="al-title">
                  <Show when={l.price > 0}>
                    <Way condition={l.condition} level={l.price} startPrice={l.startPrice} />
                  </Show>
                  {logTitle(l)}
                </div>
                <Show when={l.message}>
                  <div class="al-message">{l.message}</div>
                </Show>
                <div class="al-sub">
                  <MarketTag market={l.market} />
                  <span class="dim">•</span>
                  <Show when={Number.isFinite(l.value)}>
                    <span>
                      {l.price > 0 ? conditionLabel(l.condition) : ''} {tl('at')} {formatPrice(l.value, digitsFor(l.market, l.value))}
                    </span>
                  </Show>
                  <span class="dim">• {formatAlertTime(l.time)}</span>
                </div>
              </div>
            )}
          </For>
        </Show>
      </div>
    </div>
  );
}
