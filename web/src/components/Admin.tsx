/**
 * Settings → Account → Admin: what this server records, for which pairs and how
 * long. The password opens a cookie (`docs/recorder-api.md`); the config is the
 * server's, never this browser's. A pair is picked with the chart's own symbol
 * search, so the venue id is the catalogue's (`binance-perp`, `bybit-spot`).
 */
import { createSignal, For, onMount, Show } from 'solid-js';
import { Portal } from 'solid-js/web';
import { admin, type AdminStatus, KIND_CHOICES, type Kind, type OptionsRecorderConfig, type OptionsRecorderStatus, type PairConfig, pairMarket, RECORDABLE, type RecorderConfig, type Retention, RETENTIONS } from '../lib/admin';
import { errorText } from '../lib/api';
import { confirmDialog } from '../lib/dialog';
import { ExchangeLogo, exchangeOfVenue } from '../lib/exchanges';
import { Icon } from '../lib/icons';
import { tl, tlf } from '../lib/i18n';
import { symbolOf, venueLabel } from '../lib/markets';
import { formatDateTime } from '../lib/timezone';
import { SymbolSearch } from './SymbolSearch';
import './admin.css';

const size = (bytes: number): string =>
  bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : bytes >= 1e6 ? `${(bytes / 1e6).toFixed(1)} MB` : bytes > 0 ? `${Math.max(1, Math.round(bytes / 1e3))} KB` : tl('nothing');

/** `Binance Perp`, `Bybit`: a venue as the pair's own venue label names it. */
const venueName = (venue: string): string => exchangeOfVenue(venue).name + (venue.endsWith('-perp') ? ` ${tl('Perp')}` : '');

const clone = (config: RecorderConfig): RecorderConfig => {
  const next = JSON.parse(JSON.stringify(config)) as RecorderConfig;
  next.pairs = next.pairs.map((p) => ({
    ...p,
    kinds: p.kinds.filter((k) => k === 'book' || k === 'trades'),
    bookVenue: p.venue,
  }));
  return next;
};

/** The password field, until the cookie is set. */
function Unlock(props: { onOpen(): void }) {
  const [password, setPassword] = createSignal('');
  const [error, setError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const submit = async (e: Event) => {
    e.preventDefault();
    if (busy() || !password()) return;
    setBusy(true);
    setError(null);
    try {
      await admin.login(password());
      setPassword('');
      props.onOpen();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form class="set-card" onSubmit={(e) => void submit(e)}>
      <h3>{tl('Unlock the recorder')}</h3>
      <div class="set-row">
        <span class="label">{tl('Password')}</span>
        <div class="grow set-inline">
          <input class="box wide" type="password" autocomplete="current-password" placeholder={tl('the server\'s admin password')} value={password()} onInput={(e) => setPassword(e.currentTarget.value)} />
          <button class="btn primary" type="submit" disabled={busy() || !password()}>
            {busy() ? tl('Opening…') : tl('Unlock')}
          </button>
        </div>
      </div>
      <Show when={error()}>{(e) => <div class="warn">▲ {e()}</div>}</Show>
      <p class="note dim">{tl('The password is MUARA_ADMIN_PASSWORD on the server. The answer is an HttpOnly cookie kept for twelve hours, never this page or its storage.')}</p>
    </form>
  );
}

/** The dashboard, once the cookie is set. */
function Dashboard(props: { onLocked(): void }) {
  const [status, setStatus] = createSignal<AdminStatus | null>(null);
  const [draft, setDraft] = createSignal<RecorderConfig | null>(null);
  const [optStatus, setOptStatus] = createSignal<OptionsRecorderStatus | null>(null);
  const [optDraft, setOptDraft] = createSignal<OptionsRecorderConfig | null>(null);
  const [optBusy, setOptBusy] = createSignal(false);
  const [optNote, setOptNote] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [picking, setPicking] = createSignal(false);

  const load = async (reset: boolean): Promise<void> => {
    try {
      const [next, opt] = await Promise.all([
        admin.recorder(),
        admin.optionsRecorder().catch(() => null),
      ]);
      setStatus(next);
      if (reset || !draft()) setDraft(clone(next.config));
      if (opt) {
        setOptStatus(opt);
        if (reset || !optDraft()) setOptDraft({ ...opt.config, assets: [...opt.config.assets] });
      }
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };
  void onMount(() => load(true));

  const toggleOptAsset = (asset: string) => {
    setOptDraft((cur) => {
      if (!cur) return cur;
      const has = cur.assets.includes(asset);
      const assets = has ? cur.assets.filter((a) => a !== asset) : [...cur.assets, asset];
      return { ...cur, assets };
    });
  };

  const copyFromOrderbook = () => {
    const bookAssets = optStatus()?.bookAssets ?? [];
    if (bookAssets.length === 0) {
      setOptNote(tl('No optionable pairs are ticked for Order book yet.'));
      return;
    }
    setOptDraft((cur) => (cur ? { ...cur, enabled: true, assets: [...bookAssets] } : cur));
    setOptNote(tlf('Copied {0} from Order book pairs. Click Save to apply.', bookAssets.join(', ')));
  };

  const saveOptions = async () => {
    const cfg = optDraft();
    if (!cfg || optBusy()) return;
    setOptBusy(true);
    setError(null);
    setOptNote(null);
    try {
      await admin.saveOptionsRecorder(cfg);
      const refreshed = await admin.optionsRecorder();
      setOptStatus(refreshed);
      setOptDraft({ ...refreshed.config, assets: [...refreshed.config.assets] });
      setOptNote(tl('Saved. Options snapshots and Dealer Flow streams updated (stored separately from Order book).'));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setOptBusy(false);
    }
  };

  const pruneOptions = async () => {
    const ok = await confirmDialog({
      title: tl('Prune expired options snapshots'),
      message: tl('Snapshots older than the options retention and expired dealer flow contracts will be removed.'),
      confirmLabel: tl('Prune'),
      danger: true,
    });
    if (!ok) return;
    setOptBusy(true);
    try {
      const done = await admin.pruneOptionsRecorder();
      setOptNote(tlf('Pruned {0} snapshot(s), {1} freed.', done.removed, size(done.bytes)));
      const refreshed = await admin.optionsRecorder();
      setOptStatus(refreshed);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setOptBusy(false);
    }
  };

  const pairs = () => draft()?.pairs ?? [];
  const usage = (pair: PairConfig) => status()?.pairs.find((p) => p.venue === pair.venue && p.symbol.toUpperCase() === pair.symbol.toUpperCase());

  const setPair = (i: number, patch: Partial<PairConfig>) => setDraft((d) => (d ? { ...d, pairs: d.pairs.map((p, j) => (j === i ? { ...p, ...patch } : p)) } : d));
  const removePair = (i: number) => setDraft((d) => (d ? { ...d, pairs: d.pairs.filter((_, j) => j !== i) } : d));
  const toggleKind = (i: number, kind: Kind) => {
    const pair = pairs()[i];
    if (!pair) return;
    const kinds = pair.kinds.includes(kind) ? pair.kinds.filter((k) => k !== kind) : [...pair.kinds, kind];
    setPair(i, { kinds, bookVenue: pair.venue });
  };
  const addPair = (venue: string, symbol: string) => {
    setPicking(false);
    if (!RECORDABLE.has(venue)) {
      setError(tlf('{0} has no stream on the server yet: choose a Binance or Bybit market.', venueName(venue)));
      return;
    }
    if (pairs().some((p) => p.venue === venue && p.symbol.toUpperCase() === symbol.toUpperCase())) {
      setError(tlf('{0} is already on the list.', `${venue}:${symbol}`));
      return;
    }
    setError(null);
    setDraft((d) => (d ? { ...d, pairs: [...d.pairs, { venue, symbol, kinds: ['trades'], bookVenue: venue, floor: 10_000 }] } : d));
  };

  const save = async () => {
    const config = draft();
    if (!config || busy()) return;
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      const preview = await admin.preview(config);
      if (preview.bytesOver > 0 || preview.unticked.length > 0) {
        const parts: string[] = [];
        if (preview.bytesOver > 0) parts.push(tlf('{0} of recorded files older than the new retention will be deleted now.', size(preview.bytesOver)));
        if (preview.unticked.length > 0) parts.push(tlf('{0} pair(s) stop recording: {1}. Their files stay until the janitor next passes.', preview.unticked.length, preview.unticked.join(', ')));
        const ok = await confirmDialog({ title: tl('Save the recorder config'), message: parts.join(' '), confirmLabel: tl('Save'), danger: preview.bytesOver > 0 });
        if (!ok) return;
      }
      await admin.save(config);
      await load(true);
      setNote(tl('Saved. The streams are attached and the retention applied.'));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const prune = async () => {
    const ok = await confirmDialog({ title: tl('Delete older recordings now'), message: tl('Every file past its pair\'s retention is deleted. Today\'s files stay.'), confirmLabel: tl('Delete'), danger: true });
    if (!ok) return;
    try {
      const done = await admin.prune();
      setNote(tlf('Deleted {0} file(s), {1} free.', done.removed, size(done.bytes)));
      await load(false);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const logout = async () => {
    try {
      await admin.logout();
    } finally {
      props.onLocked();
    }
  };

  return (
    <>
      <div class="set-card">
        <h3>{tl('Recorder')}</h3>
        <div class="set-row">
          <span class="label" data-tip={tl('The retention every pair takes unless it picks its own')}>
            {tl('Keep for')}
          </span>
          <div class="grow">
            <select class="box wide" value={draft()?.retention ?? '1w'} onChange={(e) => setDraft((d) => (d ? { ...d, retention: e.currentTarget.value as Retention } : d))}>
              <For each={RETENTIONS}>{(r) => <option value={r.value}>{tl(r.label)}</option>}</For>
            </select>
          </div>
        </div>
        <Show when={status()}>
          {(s) => (
            <div class="set-row">
              <span class="label">{tl('On disk')}</span>
              <div class="grow set-actions">
                <span class="num">{size(s().disk.used)}</span>
                <span class="dim">
                  {tlf('of a {0} cap', size(s().disk.cap))}
                  <Show when={s().disk.free > 0}> {tlf('· {0} free on the disk', size(s().disk.free))}</Show>
                </span>
              </div>
            </div>
          )}
        </Show>
        <div class="set-actions">
          <button type="button" class="btn primary" disabled={busy() || !draft()} onClick={() => void save()}>
            {busy() ? tl('Saving…') : tl('Save')}
          </button>
          <button type="button" class="btn" disabled={busy()} onClick={() => void prune()}>
            {tl('Prune now')}
          </button>
          <button type="button" class="btn" disabled={busy()} onClick={() => void load(false)}>
            {tl('Refresh')}
          </button>
          <span class="isd-grow" />
          <button type="button" class="btn" onClick={() => void logout()}>
            {tl('Log out')}
          </button>
        </div>
      </div>

      <For each={pairs()} fallback={<div class="set-card dim">{tl('No pair is recorded yet. Add one below; only ticked pairs are recorded, and everything else stays live from the exchange.')}</div>}>
        {(pair, i) => (
          <div class="set-card adm-pair">
            <div class="adm-head">
              <ExchangeLogo exchange={exchangeOfVenue(pair.venue)} size={14} />
              <span class="adm-sym">{symbolOf(pairMarket(pair))}</span>
              <span class="dim">{venueLabel(pairMarket(pair))}</span>
              <span class="isd-grow" />
              <Show when={usage(pair)} fallback={<span class="dim">{tl('not saved yet')}</span>}>
                {(u) => (
                  <span class="adm-state" classList={{ bull: u().recording && !u().paused, warn: u().paused, dim: !u().recording && !u().paused }}>
                    ● {u().paused ? tl('paused, disk full') : u().recording ? tl('recording') : tl('stopped')}
                  </span>
                )}
              </Show>
              <button type="button" class="dim" aria-label={tl('Stop recording this pair')} data-tip={tl('Take it out of the config. Its files stay until the janitor next passes.')} onClick={() => removePair(i())}>
                <Icon name="close" size={12} />
              </button>
            </div>
            <div class="set-row">
              <span class="label">{tl('Record')}</span>
              <div class="grow adm-kinds">
                <For each={KIND_CHOICES}>
                  {(k) => (
                    <label class="set-check" data-tip={tl(k.tip)}>
                      <input type="checkbox" checked={pair.kinds.includes(k.value)} onChange={() => toggleKind(i(), k.value)} />
                      <span>{tl(k.label)}</span>
                    </label>
                  )}
                </For>
              </div>
            </div>
            <div class="set-row">
              <span class="label" data-tip={tl('How long this pair is kept. Older day files are deleted on their own.')}>
                {tl('Keep for')}
              </span>
              <div class="grow">
                <select
                  class="box wide"
                  value={pair.retention ?? ''}
                  onChange={(e) => {
                    const next = { ...pair };
                    const value = e.currentTarget.value;
                    if (value) next.retention = value as Retention;
                    else delete next.retention;
                    setDraft((d) => (d ? { ...d, pairs: d.pairs.map((p, j) => (j === i() ? next : p)) } : d));
                  }}
                >
                  <option value="">{tlf('Same as the default ({0})', tl(RETENTIONS.find((r) => r.value === (draft()?.retention ?? '1w'))?.label ?? '1 week'))}</option>
                  <For each={RETENTIONS}>{(r) => <option value={r.value}>{tl(r.label)}</option>}</For>
                </select>
              </div>
            </div>
            <Show when={usage(pair)}>
              {(u) => (
                <div class="set-row">
                  <span class="label">{tl('On disk')}</span>
                  <div class="grow set-actions">
                    <span class="num">{tlf('{0} file(s), {1}', u().files, size(u().bytes))}</span>
                    <Show when={u().lastWrite}>{(at) => <span class="dim">{tlf('last write {0}', formatDateTime(at()).slice(0, 16))}</span>}</Show>
                    <Show when={u().bytesOver > 0}>
                      <span class="warn" data-tip={tl('Saving this retention deletes these files now')}>
                        {tlf('{0} older files go on save', size(u().bytesOver))}
                      </span>
                    </Show>
                  </div>
                </div>
              )}
            </Show>
          </div>
        )}
      </For>

      <div class="set-actions">
        <button type="button" class="btn" onClick={() => setPicking(true)}>
          + {tl('Add a pair')}
        </button>
      </div>
      <p class="note dim">{tl('Trades and books are recorded from Binance and Bybit (spot and perpetuals). Another venue keeps its chart live from the browser, as before.')}</p>

      <Show when={error()}>{(e) => <div class="warn">▲ {e()}</div>}</Show>
      <Show when={note() && !error()}>{(n) => <div class="dim">{n()}</div>}</Show>

      <Show when={optStatus() && optDraft()}>
        <div class="set-card adm-opt-card">
          <div class="adm-head">
            <h3 style={{ margin: 0 }}>{tl('Options Recorder')}</h3>
            <span class="isd-grow" />
            <span class="adm-state" classList={{ bull: (optDraft()?.enabled ?? false) && (optDraft()?.assets.length ?? 0) > 0, dim: !(optDraft()?.enabled ?? false) || (optDraft()?.assets.length ?? 0) === 0 }}>
              ● {(optDraft()?.enabled ?? false) && (optDraft()?.assets.length ?? 0) > 0 ? tl('recording') : tl('stopped')}
            </span>
          </div>
          <p class="note dim" style={{ margin: 0 }}>
            {tl('Records 5-minute options chain snapshots (Deribit, Bybit, OKX) and live Dealer Flow trades into data/options-history/ — completely separate from Order book files.')}
          </p>
          <div class="set-row">
            <span class="label">{tl('Active')}</span>
            <div class="grow adm-kinds">
              <label class="set-check">
                <input
                  type="checkbox"
                  checked={optDraft()?.enabled ?? true}
                  onChange={(e) => setOptDraft((c) => (c ? { ...c, enabled: e.currentTarget.checked } : c))}
                />
                <span>{tl('Enable 24/7 options snapshots + Dealer Flow WS')}</span>
              </label>
            </div>
          </div>
          <div class="set-row">
            <span class="label">{tl('Keep for')}</span>
            <div class="grow">
              <select
                class="box wide"
                value={String(optDraft()?.retentionDays ?? 7)}
                onChange={(e) => setOptDraft((c) => (c ? { ...c, retentionDays: Number(e.currentTarget.value) || 7 } : c))}
              >
                <option value="1">{tl('1 day')}</option>
                <option value="7">{tl('1 week')}</option>
                <option value="14">{tl('2 weeks')}</option>
                <option value="30">{tl('1 month')}</option>
              </select>
            </div>
          </div>
          <div class="set-row">
            <span class="label">{tl('Assets')}</span>
            <div class="grow adm-opt-grid">
              <For each={optStatus()?.assets ?? []}>
                {(row) => (
                  <label class="adm-opt-item" classList={{ on: optDraft()?.assets.includes(row.asset) ?? false }}>
                    <input
                      type="checkbox"
                      checked={optDraft()?.assets.includes(row.asset) ?? false}
                      onChange={() => toggleOptAsset(row.asset)}
                    />
                    <span class="adm-opt-sym">{row.asset}</span>
                    <span class="dim adm-opt-meta">
                      {row.columns} cols · {size(row.bytes)}
                    </span>
                  </label>
                )}
              </For>
            </div>
          </div>
          <div class="set-row">
            <span class="label">{tl('Dealer flow')}</span>
            <div class="grow set-actions">
              <span class="adm-state" classList={{ bull: optStatus()?.dealerFlow.deribitConnected ?? false, dim: !(optStatus()?.dealerFlow.deribitConnected ?? false) }}>
                ● Deribit
              </span>
              <span class="adm-state" classList={{ bull: optStatus()?.dealerFlow.bybitConnected ?? false, dim: !(optStatus()?.dealerFlow.bybitConnected ?? false) }}>
                ● Bybit
              </span>
              <span class="dim">
                {(optStatus()?.dealerFlow.totalTrades ?? 0).toLocaleString()} {tl('trades')} · {optStatus()?.dealerFlow.trackedContracts ?? 0} {tl('contracts')} · {(optStatus()?.dealerFlow.timeCoveragePct ?? 0).toFixed(1)}% {tl('coverage')}
              </span>
            </div>
          </div>
          <div class="set-row">
            <span class="label">{tl('On disk')}</span>
            <div class="grow set-actions">
              <span class="num">{size(optStatus()?.diskBytes ?? 0)}</span>
              <span class="dim">{tl('in data/options-history/ (separate from Order book)')}</span>
            </div>
          </div>
          <div class="set-actions">
            <button type="button" class="btn primary" disabled={optBusy()} onClick={() => void saveOptions()}>
              {optBusy() ? tl('Saving…') : tl('Save options')}
            </button>
            <button type="button" class="btn" disabled={optBusy()} onClick={copyFromOrderbook}>
              {tl('Copy from Order book')}
            </button>
            <button type="button" class="btn" disabled={optBusy()} onClick={() => void pruneOptions()}>
              {tl('Prune now')}
            </button>
          </div>
          <Show when={optNote()}>{(n) => <div class="dim">{n()}</div>}</Show>
        </div>
      </Show>

      <Show when={picking()}>
        {/* In a portal: closing the search on a press outside must not land that click on this dialog's backdrop. */}
        <Portal>
          <div class="adm-pick">
            <SymbolSearch
              initial=""
              title={tl('Pair to record')}
              onClose={() => setPicking(false)}
              onSelect={(market) => {
                const [venue, symbol] = market.split(':');
                if (venue && symbol) addPair(venue, symbol);
                else setPicking(false);
              }}
            />
          </div>
        </Portal>
      </Show>
    </>
  );
}

export function AdminSection() {
  const [session, setSession] = createSignal<{ locked: boolean; configured: boolean } | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const read = async () => {
    try {
      setSession(await admin.session());
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };
  void onMount(read);
  return (
    <>
      <h2>{tl('Admin')}</h2>
      <p class="lead">{tl('What this server records, for which pairs and for how long. Only the pairs ticked here are recorded by the server; every other market stays live from the exchange in the browser.')}</p>
      <Show when={session()} fallback={<div class="dim">{error() ?? tl('Reading…')}</div>}>
        {(s) => (
          <Show when={s().configured} fallback={<div class="set-card dim">{tl('This server has no admin password. Start it with MUARA_ADMIN_PASSWORD to open the recorder.')}</div>}>
            <Show when={!s().locked} fallback={<Unlock onOpen={() => setSession({ locked: false, configured: true })} />}>
              <Dashboard onLocked={() => setSession({ locked: true, configured: true })} />
            </Show>
          </Show>
        )}
      </Show>
      <Show when={error()}>{(e) => <div class="warn">▲ {e()}</div>}</Show>
    </>
  );
}
