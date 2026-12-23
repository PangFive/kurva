/**
 * The indicators, in three tabs: Muara's built-ins (starred ones first, then by
 * what they are for), the Community's public Frost Scripts under their authors'
 * usernames, and the reader's own scripts. One search runs through all three, each
 * tab saying how many it matches. A click adds one with its usual settings and
 * leaves the list open for the next; one already on the chart opens its
 * settings. A study's identity is its parameters, so another of the same takes
 * other ones.
 */
import { createEffect, createMemo, createResource, createSignal, For, onMount, Show } from 'solid-js';
import { setOverlay, setStudyEditing } from '../app/ui';
import { studyCatalog } from '../engine/client';
import { api, errorText } from '../lib/api';
import { favourites, loadFavourites, toggleFavourite } from '../lib/favourites';
import { community, communityError, formulaDefinition, formulas, isFormulaKind, isOurs, kindOf, loadCommunity, setEditing } from '../lib/formulas';
import { Icon } from '../lib/icons';
import { session } from '../lib/owner';
import { readPref, writePref } from '../lib/prefs';
import { BOOK_HEAT_FIRST } from '../lib/legacy-ids';
import { anotherId, CATEGORIES, entries, instanceLabel, savedDefault, searchEntries, startingStyles, startingValues, studyId, STUDY_SOURCE_LABELS, type Entry, type StudySource } from '../lib/study-schema';
import { BUILT_IN, builtIn } from '../lib/formula-sources';
import { splitList, withLayer, type StudyStyles } from '../lib/study-style';
import { toast } from '../lib/toasts';
import type { ChartPanelState } from '../workspace/model';
import { doc, patchPanel } from '../workspace/store';
import { tl, tlf } from '../lib/i18n';
import './indicator-dialog.css';

/** What the engine keeps of a chart's list (`parse_studies`). */
const MOST_STUDIES = 12;

type Tab = 'built-in' | 'community' | 'mine';
const TABS: readonly { id: Tab; label: string }[] = [
  { id: 'built-in', label: 'Built-in' },
  { id: 'community', label: 'Community' },
  { id: 'mine', label: 'My scripts' },
];
type S3SourceCat = 'src_coinglass' | 'src_deepcharts' | 'src_mmt' | 'src_gex' | 'src_muara';
type S3Cat = 'all' | 'templates' | 'favorite' | 'on_chart' | 'heatmaps' | 'order_flow' | 'oi' | 'funding' | 'ls' | 'liq' | 'market' | 'technical' | S3SourceCat;
const S3_CATS: readonly { id: S3Cat; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'templates', label: 'Popular templates' },
  { id: 'favorite', label: 'Favorite' },
  { id: 'on_chart', label: 'On the chart' },
  { id: 'heatmaps', label: 'Heatmaps' },
  { id: 'order_flow', label: 'Order Flow' },
  { id: 'oi', label: 'Open Interest' },
  { id: 'funding', label: 'Funding Rate' },
  { id: 'ls', label: 'Long/Short Ratio' },
  { id: 'liq', label: 'Liquidations' },
  { id: 'market', label: 'Market' },
  { id: 'technical', label: 'Technical' },
];
const SOURCE_CATS: readonly { id: S3SourceCat; label: string; source: StudySource }[] = [
  { id: 'src_coinglass', label: 'Aggregated data', source: 'coinglass' },
  { id: 'src_deepcharts', label: 'Big trades', source: 'deepcharts' },
  { id: 'src_mmt', label: 'Volume bubbles', source: 'mmt' },
  { id: 'src_gex', label: 'GEX', source: 'derivativesmonkey' },
  { id: 'src_muara', label: 'Muara Native', source: 'muara' },
];
const sourceOfCat = (c: S3Cat): StudySource | undefined => SOURCE_CATS.find((s) => s.id === c)?.source;
const POPULAR_TEMPLATES: readonly { id: string; name: string; desc: string; studies: string; footprint?: boolean }[] = [
  { id: 'whyorderflow', name: 'WHY Order Flow', desc: 'Session TPO + GEX Levels + Liquidity Heatmap + Big traders', studies: 'sessiontpo:0:23:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0' },
  { id: 'whycompare', name: 'WHY Compare', desc: 'Session TPO + GEX Levels + Liquidity Heatmap + Big traders (20) + CVD', studies: 'sessiontpo:0:25:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,gex:3:2:3:7:0:1:0:0,bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0,bigtraders:0:20:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,volbubbles:1:25:20:0.35:0.5:2:20:1:0:0,cvd:0:0:0' },
  { id: 'orderflow', name: 'Order flow', desc: 'Footprint + Net Taker Flow + Aggregated CVD', studies: 'flow,futcvd,spotcvd', footprint: true },
  { id: 'liqhunt', name: 'Liquidation hunt', desc: 'Liquidation Heatmap + Liquidations History + GEX', studies: 'liqheat,liq,gex' },
  { id: 'derivs', name: 'Derivatives sentiment', desc: 'Funding Rate + Long/Short Ratio + Aggregated OI', studies: 'funding,ls,oi' },
  { id: 'dualheat', name: 'Dual heatmaps', desc: 'Liquidation Heatmap + Liquidity Heatmap + Order Book Depth', studies: `liqheat,${BOOK_HEAT_FIRST},obdepthdelta` },
];
function s3CategoryOf(e: Entry): S3Cat {
  const id = e.id;
  if (id === 'liqheat' || id === 'bookheat') return 'heatmaps';
  if (id === 'oi' || id.startsWith('oi') || id === 'cmebtcoi' || id === 'cmeethoi') return 'oi';
  if (id === 'funding' || id === 'pfr' || id === 'avgfr') return 'funding';
  if (id === 'ls' || id.startsWith('ls') || id === 'netlong' || id === 'netshort') return 'ls';
  if (id === 'liq' || id === 'liquidations' || id.startsWith('liq')) return 'liq';
  if (
    id === 'flow' || id === 'bigtraders' || id === 'volbubbles' || id === 'volumedelta' || id === 'cvd' || id === 'volume' || id === 'taker' ||
    id === 'futcvd' || id === 'spotcvd' || id.startsWith('obdepth') || id.startsWith('taker') ||
    id.startsWith('aggfut') || id.startsWith('aggspot') || id.startsWith('whale') || id.startsWith('fx-')
  ) return 'order_flow';
  if (id === 'fng' || id === 'premium' || id === 'futspot' || id === 'gex' || id === 'sessiontpo' || id === 'sessions' || id === 'moon' || id === 'keylevels' || id === 'swingmap' || id === 'indexprice' || id === 'basis' || id === 'marketcap' || id === 'premiumidx' || id === 'marginrate' || id === 'grayscaleoi') return 'market';
  return 'technical';
}
/** A row: an entry, with its author's username for one from the Community, or whether one's own is public. */
type Listed = Entry & { by?: string; tag?: 'public' | 'private' };

export function IndicatorPicker(props: { panel: ChartPanelState; onClose(): void }) {
  const [query, setQuery] = createSignal('');
  const [cur, setCur] = createSignal(0);
  const [cat, setCat] = createSignal<S3Cat>('all');
  const [defs] = createResource(() => studyCatalog());
  // The tab last open, in this browser.
  const [tab, setTab] = createSignal<Tab>(TABS.find((t) => t.id === readPref('pickerTab'))?.id ?? 'built-in');
  let input!: HTMLInputElement;
  let list!: HTMLDivElement;
  onMount(() => {
    input.focus();
    void loadFavourites();
    void loadCommunity();
  });
  const choose = (t: Tab) => {
    setTab(t);
    writePref('pickerTab', t);
    setCur(0);
    list.scrollTop = 0;
    input.focus();
  };

  const active = () => splitList(props.panel.studies);
  const hidden = () => splitList(props.panel.hidden);
  const removed = () => splitList(props.panel.removed);
  const on = (kind: string) => active().filter((id) => id.split(':')[0] === kind);
  /** Muara's own scripts, listed and starred as the indicators they sit beside: no author's mark, nothing to copy. */
  const ours = Object.entries(BUILT_IN).map(([id, b]): Listed => ({ id: `fx-${id}`, name: b.name, short: b.name, category: 'Flow and positioning', keywords: b.keywords, about: b.about, where: b.where, source: 'muara', def: { kind: `fx-${id}`, short: b.name, group: 'formula', params: [] } }));
  const builtins = createMemo(() => [...(defs.state === 'ready' ? entries(defs()!) : []).filter((e) => !(props.panel.tpo && e.layer?.candles)), ...(defs.state === 'ready' ? ours : [])]);
  /** The reader's own scripts: added as any indicator is, with the settings they write. */
  const mine = createMemo(() =>
    formulas().map((f): Listed => {
      const kind = kindOf(f);
      // One the moderator removed is listed, to open and delete, and not added.
      const about = f.removed
        ? `Removed by the moderator${f.why ? `: ${f.why}` : ''}.`
        : f.about
          ? `${f.public ? 'Public' : 'Private'}: ${f.about.replace(/\s+/g, ' ')}`
          : `Your Frost Script, ${f.public ? 'public: in the Community under your username' : 'private: yours alone'}. Edit opens it.`;
      return {
        id: kind,
        name: f.name,
        short: f.name,
        category: 'Frost Script',
        keywords: 'frost script custom own formula code mine',
        about,
        where: f.removed ? 'removed' : '',
        source: 'muara',
        def: f.removed ? undefined : { kind, short: f.name, group: 'price', params: [] },
        tag: f.removed ? undefined : f.public ? 'public' : 'private',
      };
    }),
  );
  const own = createMemo(() => new Set(formulas().map((f) => f.id)));
  /** Everyone's public scripts, by their authors' usernames. */
  const shared = createMemo(() =>
    (community() ?? []).map((s): Listed => {
      const kind = `fx-${s.id}`;
      const about = `@${s.username}: ${s.about.replace(/\s+/g, ' ')}${s.more ? '…' : ''}`;
      return { id: kind, name: s.name, short: s.name, category: 'Frost Script', keywords: `${s.username} @${s.username} frost script community ${s.about}`, about, where: '', source: 'muara', def: { kind, short: s.name, group: 'price', params: [] }, by: s.username };
    }),
  );
  const write = (id?: string) => {
    props.onClose();
    setEditing({ id, panelId: props.panel.id });
  };
  /** Someone's public script, as a copy of one's own in the editor: to read, or to change. */
  const copy = async (e: Listed) => {
    try {
      const id = e.id.slice(3);
      const s = id.includes('.') ? builtIn(id) : await api.communityScript(id);
      props.onClose();
      setEditing({ seed: { name: `My ${s.name}`.slice(0, 40), source: s.source }, panelId: props.panel.id });
    } catch (err) {
      toast({ tone: 'warn', title: 'Not opened', body: errorText(err) });
    }
  };

  const q = () => query().trim();
  // Each its own memo, so a star redraws its own section and the list stays where it is scrolled to.
  const filed = createMemo(() =>
    CATEGORIES.filter((c) => c !== 'Frost Script')
      .map((title): { title: string; items: Listed[] } => ({ title, items: builtins().filter((e) => e.category === title) }))
      .filter((s) => s.items.length > 0),
  );
  const starred = createMemo(() => ({ title: 'Favourites', items: favourites().flatMap((id) => builtins().filter((e) => e.id === id)) }));
  /** Each tab's matches for the search, for the tab itself and for the count on the others. */
  const found = createMemo((): Record<Tab, Listed[]> => ({ 'built-in': searchEntries(builtins(), q()), community: searchEntries(shared(), q()), mine: searchEntries(mine(), q()) }));
  /** What shows, in order: a search's matches alone, or the tab's sections. */
  const sections = createMemo((): { title: string; items: Listed[]; showcase?: boolean }[] => {
    const t = tab();
    if (q()) return [{ title: '', items: found()[t] }];
    if (t === 'built-in') return [starred(), ...filed()];
    if (t === 'community') return shared().length > 0 ? [{ title: 'The last changed first', items: shared(), showcase: true }] : [];
    return mine().length > 0 ? [{ title: '', items: mine() }] : [];
  });
  const flat = createMemo(() => sections().flatMap((s) => s.items));
  const current = () => flat()[cur()];
  createEffect(() => {
    void query();
    void tab();
    setCur(0);
  });
  /** What the footer says with nothing highlighted. */
  const blurb = () =>
    tab() === 'community'
      ? 'Frost Scripts their authors made public, under their usernames. Read one’s source before you trade on it.'
      : tab() === 'mine'
        ? 'Your own Frost Scripts. Each is private until you make it public in the editor.'
        : defs.loading
          ? 'Loading…'
          : '';

  const settings = (id: string) => {
    props.onClose();
    setStudyEditing({ panelId: props.panel.id, id });
  };
  const add = (id: string, studyStyles?: StudyStyles): boolean => {
    if (active().length >= MOST_STUDIES) {
      toast({ tone: 'warn', title: tlf('A chart holds {0} indicators', MOST_STUDIES), body: 'Remove one from the chart’s legend first.' });
      return false;
    }
    patchPanel(props.panel.id, { studies: [...active(), id].join(','), ...(studyStyles && { studyStyles }) });
    return true;
  };
  /** One more on the chart, with what was saved as its default or its usual inputs; `another` beside one there already. */
  const addFresh = async (e: Entry, another: boolean): Promise<string | null> => {
    const saved = e.def && savedDefault(doc.studyDefaults, e.def.kind);
    // A script's inputs are its own to read: the picker's row names none.
    // Another beside it reads them too, to set one otherwise.
    const def = (saved || another) && isFormulaKind(e.def!.kind) ? ((await formulaDefinition(e.def!.kind)) ?? e.def) : e.def;
    if (!def) return null;
    const start = startingValues(def, saved ?? null);
    const id = another ? anotherId(def, active(), start) : studyId(def, start);
    return id && add(id, saved ? startingStyles(props.panel.studyStyles, def.kind, id, saved) : undefined) ? id : null;
  };
  const toggleLayer = (id: string) => patchPanel(props.panel.id, { hidden: hidden().includes(id) ? hidden().filter((h) => h !== id).join(',') : [...hidden(), id].join(',') });

  /** A click on a row, or Enter on the one highlighted. */
  const pick = (e: Entry | undefined) => {
    if (!e) return;
    if (e.layer) {
      if (removed().includes(e.id)) patchPanel(props.panel.id, withLayer(props.panel, e.id));
      else if (hidden().includes(e.id)) toggleLayer(e.id);
      else settings(e.id);
    } else if (on(e.id).length > 0) settings(on(e.id).at(-1)!);
    else if (e.def) void addFresh(e, false);
    input.select();
  };
  const another = (e: Entry) => void addFresh(e, true).then((id) => id && settings(id));
  const move = (by: number) => {
    setCur(Math.max(0, Math.min(flat().length - 1, cur() + by)));
    queueMicrotask(() => list.querySelector('.ind.cur')?.scrollIntoView({ block: 'nearest' }));
  };

  const Row = (p: { entry: Listed; index: number }) => {
    const e = p.entry;
    const shown = () => (e.layer ? !hidden().includes(e.id) : on(e.id).length > 0);
    const starred = () => favourites().includes(e.id);
    return (
      <div class="ind" classList={{ cur: cur() === p.index, on: shown() }} role="option" aria-selected={cur() === p.index} onPointerMove={() => setCur(p.index)} onPointerDown={() => setCur(p.index)} onClick={() => pick(e)}>
        <button
          class="star"
          classList={{ on: starred(), none: isFormulaKind(e.id) && !isOurs(e.id) }}
          disabled={isFormulaKind(e.id) && !isOurs(e.id)}
          aria-pressed={starred()}
          aria-label={starred() ? tlf('Take {0} out of your favourites', e.name) : tlf('Add {0} to your favourites', e.name)}
          data-tip={starred() ? 'In your favourites' : 'Add to your favourites'}
          onClick={(ev) => {
            ev.stopPropagation();
            toggleFavourite(e.id);
            input.focus();
          }}
        >
          <Icon name="star" size={13} fill={starred()} />
        </button>
        <span class="iname">{e.name}</span>
        <Show when={e.by}>
          <span class="iby">{tl('by @')}{e.by}</span>
        </Show>
        <Show when={e.tag}>
          <span class="itag" classList={{ public: e.tag === 'public' }} data-tip={e.tag === 'public' ? 'Listed in the Community' : 'Yours alone: not in the Community'}>
            {e.tag}
          </span>
        </Show>
        <Show when={isFormulaKind(e.id) && own().has(e.id.slice(3))}>
          <button
            class="inst"
            data-tip="Open it in the editor"
            onClick={(ev) => {
              ev.stopPropagation();
              write(e.id.slice(3));
            }}
          >
            {tl('Edit')}
          </button>
        </Show>
        <Show when={e.by && !own().has(e.id.slice(3))}>
          <button
            class="inst"
            data-tip="Open a copy of your own in the editor, to read or change"
            onClick={(ev) => {
              ev.stopPropagation();
              void copy(e);
            }}
          >
            {tl('Copy')}
          </button>
        </Show>
        <Show when={e.short !== e.name}>
          <span class="ishort">{e.short}</span>
        </Show>
        <span class="spacer" />
        <Show when={!e.by && !e.tag}>
          <span class={`itag isrc src-${e.source}`} data-tip={`Source: ${STUDY_SOURCE_LABELS[e.source].full}`}>
            {STUDY_SOURCE_LABELS[e.source].short}
          </span>
        </Show>
        <span class="itag">{tl(e.layer || e.def?.group === 'price' ? 'Main chart' : 'Sub-pane')}</span>
        {/* A script the moderator removed, or a built-in layer hidden from this chart. */}
        <Show when={e.where === 'removed' || (e.layer && !shown() && !removed().includes(e.id))}>
          <span class="where">{e.where === 'removed' ? tl('removed') : tl('hidden')}</span>
        </Show>
        <Show
          when={e.layer}
          fallback={
            <For each={on(e.id)}>
              {(id, i) => (
                <button
                  class="inst"
                  data-tip="On this chart: open its settings"
                  onClick={(ev) => {
                    ev.stopPropagation();
                    settings(id);
                  }}
                >
                  {/* Two alike in name are told apart by their place. */}
                  {instanceLabel(id)}
                  {instanceLabel(id) === 'On chart' && on(e.id).length > 1 ? ` ${i() + 1}` : ''}
                  <Icon name="settings" size={11} />
                </button>
              )}
            </For>
          }
        >
          <Show when={shown()}>
            <button
              class="inst"
              data-tip="On this chart: open its settings"
              onClick={(ev) => {
                ev.stopPropagation();
                settings(e.id);
              }}
            >
              {tl('On chart')}
              <Icon name="settings" size={11} />
            </button>
          </Show>
        </Show>
        {/* A script's settings are read when it is added: another is offered, and set otherwise then. */}
        <Show when={e.layer ? removed().includes(e.id) : on(e.id).length === 0 || isFormulaKind(e.id) || (e.def && anotherId(e.def, active()))}>
          <button
            class="iadd"
            aria-label={on(e.id).length > 0 ? tlf('Add another {0}', e.short) : `Add ${e.short}`}
            data-tip={on(e.id).length > 0 ? 'Add another, with other settings' : 'Add to the chart'}
            onClick={(ev) => {
              ev.stopPropagation();
              if (on(e.id).length > 0) another(e);
              else pick(e);
            }}
          >
            {shown() ? tl('✓ Added') : tl('+ Add')}
          </button>
        </Show>
      </div>
    );
  };

  /** A tab with nothing to show: what it would hold, and where a search matches instead. */
  const Empty = () => {
    const elsewhere = () => TABS.filter((t) => t.id !== tab() && found()[t.id].length > 0);
    return (
      <div class="empty ind-empty">
        <Show
          when={q()}
          fallback={
            <Show
              when={tab() === 'community'}
              fallback={
                <Show when={session()} fallback={<SignIn text="Sign in with Telegram to write Frost Scripts of your own, and to make them public." />}>
                  <p>{tl('None yet. Write one with New Frost Script below, or open a copy of a built-in’s or a Community script’s.')}</p>
                </Show>
              }
            >
              <Show when={!communityError()} fallback={<p class="warn">{tl('▲ The Community did not load:')} {communityError()}</p>}>
                <p>{community() ? tl('No public scripts yet. Make one of yours public in the editor, and it is listed here under your username.') : tl('Loading the Community…')}</p>
                {/* The showcase is never empty: Muara's own scripts are there, drawn live. */}
                <a class="ind-hint" href="/community.html" target="_blank" rel="noopener">
                  {tl('The showcase, with Muara\'s own scripts ↗')}
                </a>
              </Show>
            </Show>
          }
        >
          <p>
            {tl('Nothing in')} {tl(TABS.find((t) => t.id === tab())!.label)} {tl('matches “')}{q()}”.
          </p>
          <For each={elsewhere()}>
            {(t) => (
              <button class="ind-hint" onClick={() => choose(t.id)}>
                {tl(t.label)} {tl('has')} {found()[t.id].length} →
              </button>
            )}
          </For>
        </Show>
      </div>
    );
  };
  const SignIn = (p: { text: string }) => (
    <>
      <p>{p.text}</p>
      <button
        class="dbtn"
        onClick={() => {
          props.onClose();
          setOverlay({ kind: 'settings' });
        }}
      >
        {tl('Sign in')}
      </button>
    </>
  );

  return (
    <div class="isd-backdrop" onPointerDown={() => props.onClose()}>
      <div
        class="isd isd-picker dialog picker"
        role="dialog"
        aria-label={tl('Indicators')}
        onPointerDown={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            props.onClose();
          } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            move(e.key === 'ArrowDown' ? 1 : -1);
          } else if (e.key === 'Enter') {
            e.preventDefault();
            pick(current());
          }
        }}
      >
        <aside class="isd-side">
          <div class="isd-title">{tl('Indicators')}</div>
          <div class="isd-place">{tl('On the chart')} · {active().length}</div>
          <nav class="isd-nav set-nav">
            <Show when={tab() === 'built-in'}>
              <For each={S3_CATS}>
                {(c) => {
                  const cnt = () => {
                    if (c.id === 'all') return builtins().length;
                    if (c.id === 'templates') return POPULAR_TEMPLATES.length;
                    if (c.id === 'favorite') return builtins().filter((e) => favourites().includes(e.id)).length;
                    if (c.id === 'on_chart') return builtins().filter((e) => (e.layer ? !hidden().includes(e.id) : on(e.id).length > 0)).length;
                    return builtins().filter((e) => s3CategoryOf(e) === c.id).length;
                  };
                  return (
                    <button classList={{ on: cat() === c.id }} onClick={() => setCat(c.id)}>
                      <span>{tl(c.label)}</span>
                      <span class="dim" style={{ 'margin-left': 'auto', 'font-size': '11px' }}>{cnt()}</span>
                    </button>
                  );
                }}
              </For>
              <div class="set-nav-cap">{tl('By source')}</div>
              <For each={SOURCE_CATS}>
                {(c) => (
                  <button classList={{ on: cat() === c.id }} onClick={() => setCat(c.id)}>
                    <span>{tl(c.label)}</span>
                    <span class="dim" style={{ 'margin-left': 'auto', 'font-size': '11px' }}>{builtins().filter((e) => e.source === c.source).length}</span>
                  </button>
                )}
              </For>
            </Show>
            <Show when={tab() !== 'built-in'}>
              <button class="on" onClick={() => choose('built-in')}>
                <span>← {tl('Built-in')}</span>
              </button>
            </Show>
          </nav>
        </aside>
        <section class="isd-main">
          <header class="isd-picker-head">
            <div class="isd-search-wrap">
              <Icon name="search" size={13} />
              <input ref={input} class="isd-search q" value={query()} onInput={(e) => setQuery(e.currentTarget.value)} placeholder={tl('Search indicators')} aria-label={tl('Search indicators')} />
            </div>
            <button class="isd-x" aria-label={tl('Close')} onClick={() => props.onClose()}>
              <Icon name="close" size={14} />
            </button>
          </header>
          <nav class="ind-tabs" role="tablist" aria-label={tl('Which indicators')}>
            <For each={TABS}>
              {(t) => (
                <button role="tab" aria-selected={tab() === t.id} classList={{ on: tab() === t.id }} onClick={() => choose(t.id)}>
                  <Show when={t.id !== 'built-in'}>
                    <Icon name="ice" size={11} />
                  </Show>
                  {tl(t.label)}
                  <Show when={q()}>
                    <span class="n">{found()[t.id].length}</span>
                  </Show>
                </button>
              )}
            </For>
          </nav>
          <div class="list" ref={list} role="listbox">
            <Show when={tab() === 'built-in' && cat() === 'templates' && !q()}>
              <div class="themes" style={{ padding: '14px 20px' }}>
                <For each={POPULAR_TEMPLATES}>
                  {(tpl) => (
                    <button
                      class="theme-card"
                      onClick={() => {
                        patchPanel(props.panel.id, {
                          studies: tpl.studies,
                          ...(tpl.footprint ? { footprint: true } : {}),
                        });
                        toast({ tone: 'info', title: tpl.name, body: tpl.desc });
                      }}
                    >
                      <span class="theme-name">{tl(tpl.name)}</span>
                      <span class="theme-note">{tl(tpl.desc)}</span>
                    </button>
                  )}
                </For>
              </div>
            </Show>
            <Show when={tab() !== 'built-in' || cat() !== 'templates' || q()}>
              <Show when={tab() !== 'built-in' || defs.state !== 'errored'} fallback={<div class="empty warn">▲ {errorText(defs.error)}</div>}>
                <Show when={flat().length > 0 || (!q() && tab() === 'built-in')} fallback={<Empty />}>
                  <For each={sections()}>
                    {(section, s) => {
                      const items = () => {
                        const src = sourceOfCat(cat());
                        return tab() !== 'built-in' || q() || cat() === 'all'
                          ? section.items
                          : cat() === 'favorite'
                            ? section.items.filter((e) => favourites().includes(e.id))
                            : cat() === 'on_chart'
                              ? section.items.filter((e) => (e.layer ? !hidden().includes(e.id) : on(e.id).length > 0))
                              : src
                                ? section.items.filter((e) => e.source === src)
                                : section.items.filter((e) => s3CategoryOf(e) === cat());
                      };
                      return (
                        <Show when={items().length > 0}>
                          <Show when={tl(section.title)}>
                            <div class="ind-head">
                              <span>{tl(section.title)}</span>
                            </div>
                          </Show>
                          <For each={items()}>{(entry, i) => <Row entry={entry} index={sections().slice(0, s()).reduce((n, x) => n + x.items.length, 0) + i()} />}</For>
                        </Show>
                      );
                    }}
                  </For>
                </Show>
              </Show>
            </Show>
          </div>
          <footer class="ind-about">
            <span class="ind-about-text">{current() ? (!current()!.by && !current()!.tag ? `[${STUDY_SOURCE_LABELS[current()!.source].full}] · ${current()!.about}` : current()!.about) : blurb()}</span>
            <button class="fx-write" data-tip="An indicator of your own, in a few lines of Frost Script" onClick={() => write()}>
              <Icon name="ice" size={12} /> {tl('New Frost Script')}
            </button>
          </footer>
        </section>
      </div>
    </div>
  );
}
