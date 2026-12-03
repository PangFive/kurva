/**
 * Markets worth a glance: last price, the day's change and volume, streamed.
 * Clicking a row drives the linked group, or the last chart used. The list never
 * reorders itself — knowing where each symbol sits is the point of a fixed
 * column — but it can be split into sections, flagged and dragged into order.
 *
 * Change and volume are the current daily candle's: since 00:00 UTC, not a
 * rolling 24 hours, which is what exchange tickers report.
 *
 * A row opens on what the page last knew, a visit before if need be, faded
 * until its stream speaks; the price then glows the way it moved, fading out
 * once it rests.
 */
import { batch, createEffect, createSignal, For, onCleanup, Show } from 'solid-js';
import { createStore } from 'solid-js/store';
import { mobile, setOverlay } from '../app/ui';
import { call } from '../engine/client';
import { dayOf, lastOf, watchDay, type Day } from '../lib/day-feed';
import { catalog, type Catalog } from '../lib/api';
import { useDismiss } from '../lib/dismiss';
import { formatPct, formatPrice, formatTurnover, formatVolume, priceDecimals } from '../lib/format';
import { formatCountdown, useDerivativesMetrics } from '../lib/derivatives-feed';
import { Icon } from '../lib/icons';
import { ExchangeLogo, exchangeOfVenue, kindLabel } from '../lib/exchanges';
import { parseMarket, symbolOf, venueLabel } from '../lib/markets';
import { blockOf, FLAG_COLORS, FLAGS, freshName, isSection, move, SECTION_NAME_MAX, sectionEnd, sectionName, sectionStops, visible } from '../lib/watchlist';
import type { WatchlistPanelState } from '../workspace/model';
import { doc, marketOf, patchPanel, setLinkMarket, setPanelMarket, targetChart, timeframeOf } from '../workspace/store';
import { tl, tlf } from '../lib/i18n';
import type { SymbolCard } from '../engine/protocol';
import { tfLabel } from '../lib/timeframes';
import { MarketList } from './MarketList';
import './symbol-card.css';

interface Row {
  last: number;
  /** The daily candle's, once one has arrived. */
  day: Day | null;
  /** Figures from before this page's stream: the catalogue's, or a visit before. */
  stale: boolean;
  /** The way the price last moved, while it is still moving: 1 up, -1 down. */
  move: number;
}

interface Drag {
  from: number;
  label: string;
  x: number;
  y: number;
  /** Where it would land, as an index into the list; null where it would not move. */
  to: number | null;
  lineY: number;
}

/** How long the pointer rests on a row before its market is fetched. */
const HOVER_MS = 120;

/** How long a price glows after its last move. */
const GLOW_MS = 600;

/** How far a press travels before it is a drag rather than a click. */
const DRAG_PX = 4;

const COIN_COLORS: Record<string, [string, string]> = {
  BTC: ['#f7931a', '₿'],
  ETH: ['#627eea', 'Ξ'],
  SOL: ['#14f195', 'S'],
  ZEC: ['#ecb244', 'ⓩ'],
  XRP: ['#3b82f6', '✕'],
  BNB: ['#f3ba2f', 'B'],
  DOGE: ['#c2a633', 'Ð'],
  ADA: ['#2563eb', 'A'],
  AVAX: ['#e84142', 'A'],
  SUI: ['#4da2ff', 'S'],
  HYPE: ['#2dd4bf', 'H'],
  EVAA: ['#5a45ff', 'E'],
  LINK: ['#2a5ada', 'L'],
  LTC: ['#345d9d', 'Ł'],
  TON: ['#0098ea', 'T'],
  PEPE: ['#3fa34d', 'P'],
  ARB: ['#28a0f0', 'A'],
  OP: ['#ff0420', 'O'],
};

function baseCoin(item: string): string {
  const sym = symbolOf(item).toUpperCase().replace(/\.P$/, '');
  return sym.replace(/(USDT|USDC|USD|BUSD|FDUSD|PERP)$/, '') || sym;
}

function coinBadge(coin: string): { bg: string; glyph: string } {
  const hit = COIN_COLORS[coin];
  if (hit) return { bg: hit[0], glyph: hit[1] };
  let h = 0;
  for (let i = 0; i < coin.length; i++) h = (h * 31 + coin.charCodeAt(i)) % 360;
  return { bg: `hsl(${h} 62% 46%)`, glyph: coin.slice(0, 1) };
}

function Sparkline(props: { pts: number[]; up: boolean }) {
  const geom = () => {
    const arr = props.pts;
    const W = 58;
    const H = 22;
    const padX = 2;
    const padY = 2.5;
    if (arr.length < 2) {
      return { d: `M${padX},${H / 2} L${W - padX},${H / 2}`, baseY: H / 2, ex: W - padX, ey: H / 2 };
    }
    const min = Math.min(...arr);
    const max = Math.max(...arr);
    const span = Math.max(1e-9, max - min);
    const yOf = (v: number) => H - padY - ((v - min) / span) * (H - padY * 2);
    const xOf = (i: number) => padX + (i / (arr.length - 1)) * (W - padX * 2);
    const d = arr.map((v, i) => `${i === 0 ? 'M' : 'L'}${xOf(i).toFixed(1)},${yOf(v).toFixed(1)}`).join(' ');
    return {
      d,
      baseY: yOf(arr[0]!),
      ex: xOf(arr.length - 1),
      ey: yOf(arr[arr.length - 1]!),
    };
  };
  const col = () => (props.up ? 'var(--bull)' : 'var(--bear)');
  return (
    <svg class="wl-spark-svg" width="58" height="22" viewBox="0 0 58 22" aria-hidden="true">
      <line x1="2" y1={geom().baseY} x2="56" y2={geom().baseY} stroke={col()} stroke-opacity="0.35" stroke-dasharray="2 2" stroke-width="1" />
      <path d={geom().d} fill="none" stroke={col()} stroke-width="1.35" stroke-linejoin="round" stroke-linecap="round" />
      <circle cx={geom().ex} cy={geom().ey} r="2" fill={col()} />
    </svg>
  );
}

const sparkCache = new Map<string, { at: number; pts: number[] }>();
const SPARK_TTL_MS = 300_000;

const NON_BINANCE_TICKERS = new Set(['SP500', 'XYZ100', 'VIX', 'TOTAL', 'TOTAL2', 'TOTAL3', 'TOTALES', 'OTHERS', 'BTC.D', 'ETH.D', 'USDT.D', 'OTHERS.D']);

async function fetch24hSparkline(market: string): Promise<number[] | null> {
  const hit = sparkCache.get(market);
  if (hit && Date.now() - hit.at < SPARK_TTL_MS) return hit.pts;
  const rawSym = symbolOf(market).toUpperCase().replace(/\.P$/, '');
  if (!rawSym || NON_BINANCE_TICKERS.has(rawSym) || NON_BINANCE_TICKERS.has(baseCoin(market)) || rawSym.includes('.')) return null;
  if (!/(USDT|USDC|BUSD|FDUSD)$/.test(rawSym)) return null;
  const isSpot = kindLabel(market) === 'SPOT';
  const url = isSpot
    ? `https://api.binance.com/api/v3/klines?symbol=${encodeURIComponent(rawSym)}&interval=1h&limit=25`
    : `https://fapi.binance.com/fapi/v1/klines?symbol=${encodeURIComponent(rawSym)}&interval=1h&limit=25`;
  try {
    const res = await fetch(url);
    if (!res.ok) return null;
    const rows = (await res.json()) as unknown[];
    if (!Array.isArray(rows) || rows.length < 2) return null;
    const pts = rows
      .map((r) => (Array.isArray(r) ? Number(r[4]) : NaN))
      .filter((v) => Number.isFinite(v) && v > 0);
    if (pts.length < 2) return null;
    sparkCache.set(market, { at: Date.now(), pts });
    return pts;
  } catch {
    return null;
  }
}


export function WatchlistPanel(props: { panel: WatchlistPanelState }) {
  const id = props.panel.id;
  const [rows, setRows] = createStore<Record<string, Row>>({});
  const [sparks, setSparks] = createStore<Record<string, number[]>>({});
  const [products, setProducts] = createSignal<Catalog | null>(null);
  const [menu, setMenu] = createSignal<{ x: number; y: number; item: string | null } | null>(null);
  const [editing, setEditing] = createSignal<string | null>(null);
  const [drag, setDrag] = createSignal<Drag | null>(null);
  const [tab, setTab] = createSignal<'market' | 'watchlist'>('market');
  const [query, setQuery] = createSignal('');
  const [kindFilter, setKindFilter] = createSignal<'all' | 'perp' | 'spot'>('perp');
  const [exFilter, setExFilter] = createSignal<string>('all');
  /** Starred: in this panel's own list, the Watchlist tab. */
  const inList = (item: string) => props.panel.markets.includes(item);
  const toggleStar = (item: string) => {
    if (inList(item)) remove(item);
    else patchPanel(id, { markets: [...props.panel.markets, item] });
  };
  let list!: HTMLDivElement;

  useDismiss(menu, () => setMenu(null));
  catalog().then(setProducts, () => {});

  const items = () => props.panel.markets;
  const markets = () => items().filter((m) => !isSection(m));
  const collapsed = () => props.panel.collapsed ?? [];
  const flags = () => props.panel.flags ?? {};
  /** A section being dragged: every section shows folded meanwhile, so it
   *  moves among their headers as a market moves among rows. */
  const [folding, setFolding] = createSignal(false);
  const shown = () => visible(items(), folding() ? items().filter(isSection).map(sectionName) : collapsed()).map((i) => items()[i]!);

  const pushSpark = (m: string, day: Day | null, price: number) => {
    const existing = sparks[m];
    if (!existing || existing.length < 2) {
      if (day && day.open > 0) {
        setSparks(m, [day.open, day.close]);
      } else if (price > 0) {
        setSparks(m, [price, price]);
      }
      return;
    }
    const next = existing.slice();
    next[next.length - 1] = price;
    setSparks(m, next);
  };

  /** Every market with a row of this panel's own: the market list keeps its own rows. */
  const rowMarkets = () => markets();

  // Seed 24h real hourly sparklines for visible markets.
  createEffect(() => {
    for (const m of rowMarkets()) {
      void fetch24hSparkline(m).then((pts) => {
        if (pts && pts.length >= 2) setSparks(m, pts);
      });
    }
  });

  // Seed the price from the catalogue so rows are not blank until the first tick.
  createEffect(() => {
    const c = products();
    if (!c) return;
    for (const m of rowMarkets()) {
      const p = c.byMarket.get(m);
      if (p?.lastPrice != null && !rows[m]) {
        setRows(m, { last: p.lastPrice, day: null, stale: true, move: 0 });
        pushSpark(m, null, p.lastPrice);
      }
    }
  });

  // One daily-candle stream per market, kept while the market stays listed.
  const subs = new Map<string, () => void>();
  const glows = new Map<string, ReturnType<typeof setTimeout>>();
  const update = (m: string, day: Day) => {
    const was = rows[m]?.last;
    const move = was == null || day.close === was ? (rows[m]?.move ?? 0) : day.close > was ? 1 : -1;
    setRows(m, { last: day.close, day, stale: false, move });
    pushSpark(m, day, day.close);
    if (move === 0 || day.close === was) return;
    clearTimeout(glows.get(m));
    glows.set(m, setTimeout(() => setRows(m, 'move', 0), GLOW_MS));
  };
  createEffect(() => {
    const own = new Set(markets());
    const want = new Set(rowMarkets());
    for (const [m, off] of subs) {
      if (!want.has(m)) {
        off();
        subs.delete(m);
      }
    }
    for (const m of want) {
      if (!subs.has(m)) {
        // What the page already knows, so a panel mounted afresh shows numbers
        // at once rather than dashes until the market trades again.
        const known = dayOf(m);
        const last = lastOf(m);
        if (last) setRows(m, { last: last.close, day: known ?? null, stale: !last.live, move: 0 });
        // Off a phone, the price follows every trade as a chart's does; a phone keeps to the lighter candle.
        // The market list's rows keep to the daily candle: a page of them following every trade would be a flood.
        subs.set(m, watchDay(m, (day) => update(m, day), own.has(m) && !mobile()));
      }
    }
  });
  onCleanup(() => {
    for (const off of subs.values()) off();
    subs.clear();
    for (const t of glows.values()) clearTimeout(t);
  });

  /** A market under the pointer is fetched before it is clicked. */
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;
  const asked = new Set<string>();
  const warm = (market: string) => {
    clearTimeout(hoverTimer);
    const chart = targetChart();
    if (!chart || asked.has(market)) return;
    hoverTimer = setTimeout(() => {
      asked.add(market);
      void call('prefetch', { market, timeframe: timeframeOf(chart) }).catch(() => asked.delete(market));
    }, HOVER_MS);
  };
  onCleanup(() => clearTimeout(hoverTimer));

  const current = (): string | null => {
    if (props.panel.link) return doc.links[props.panel.link].market;
    const chart = targetChart();
    return chart ? marketOf(chart) : null;
  };
  const detailMarket = () => current() ?? markets()[0] ?? 'binance-perp:BTCUSDT';
  const derivs = useDerivativesMetrics(detailMarket);
  const [detailOpen, setDetailOpen] = createSignal(true);
  const [detailHeight, setDetailHeight] = createSignal<number | null>((() => {
    try {
      const raw = localStorage.getItem('muara.wl.detailHeight') ?? localStorage.getItem('kurva.wl.detailHeight');
      const v = Number(raw);
      return Number.isFinite(v) && v >= 60 ? v : null;
    } catch {
      return null;
    }
  })());
  const [splitDrag, setSplitDrag] = createSignal(false);
  let panelRoot!: HTMLDivElement;
  let detailBodyRef: HTMLDivElement | undefined;
  const saveDetailHeight = (h: number | null) => {
    setDetailHeight(h);
    try {
      if (h === null) localStorage.removeItem('muara.wl.detailHeight');
      else localStorage.setItem('muara.wl.detailHeight', String(h));
    } catch {}
  };
  const onSplitDown = (e: PointerEvent) => {
    if (e.button !== 0 || !detailOpen()) return;
    e.preventDefault();
    const y0 = e.clientY;
    const h0 = detailBodyRef?.offsetHeight ?? detailHeight() ?? 300;
    const maxH = Math.max(120, (panelRoot?.clientHeight ?? 680) - 180);
    setSplitDrag(true);
    const onMove = (ev: PointerEvent) => {
      const next = Math.round(Math.min(maxH, Math.max(60, h0 + (y0 - ev.clientY))));
      setDetailHeight(next);
    };
    const onUp = () => {
      setSplitDrag(false);
      saveDetailHeight(detailHeight());
      removeEventListener('pointermove', onMove);
      removeEventListener('pointerup', onUp);
      removeEventListener('pointercancel', onUp);
    };
    addEventListener('pointermove', onMove);
    addEventListener('pointerup', onUp);
    addEventListener('pointercancel', onUp);
  };

  // The card's lower half, as the reference's: the pair's liquidations over 24
  // hours, its returns from a week to a year, and its technical rating on the
  // timeframe of the chart it follows (crates/core/src/rating.rs).
  const cardTimeframe = () => {
    if (props.panel.link) return doc.links[props.panel.link].timeframe;
    const chart = targetChart();
    return chart ? timeframeOf(chart) : '1h';
  };
  const [card, setCard] = createSignal<SymbolCard | null>(null);
  const [liq24, setLiq24] = createSignal<{ shorts: number; longs: number } | null>(null);
  createEffect(() => {
    const market = detailMarket();
    const timeframe = cardTimeframe();
    if (!detailOpen()) return;
    let alive = true;
    setCard(null);
    const readCard = () =>
      void call('symbolCard', { market, timeframe })
        .then((c) => alive && setCard(c))
        .catch(() => alive && setCard(null));
    readCard();
    const cardTimer = setInterval(readCard, 60_000);
    setLiq24(null);
    const perp = !(parseMarket(market)?.venue ?? '').endsWith('-spot');
    const sym = market.slice(market.indexOf(':') + 1).toUpperCase();
    const readLiq = () => {
      if (!perp) return;
      void fetch(`/api/feeds/kline?symbol=${encodeURIComponent(sym)}&interval=1h&kind=liq`)
        .then((r) => (r.ok ? r.json() : null))
        .then((j: { primary?: number[]; secondary?: number[] } | null) => {
          if (!alive || !j || !Array.isArray(j.primary)) return;
          const last = (v: number[] | undefined) => (v ?? []).slice(-24).reduce((a, b) => a + (Number.isFinite(b) ? b : 0), 0);
          // The pair's hourly liquidations: shorts first, longs second, as the feed carries them.
          setLiq24({ shorts: last(j.primary), longs: last(j.secondary) });
        })
        .catch(() => undefined);
    };
    readLiq();
    const liqTimer = setInterval(readLiq, 300_000);
    onCleanup(() => {
      alive = false;
      clearInterval(cardTimer);
      clearInterval(liqTimer);
    });
  });
  const RATING: Record<string, string> = { strong_buy: 'Strong buy', buy: 'Buy', neutral: 'Neutral', sell: 'Sell', strong_sell: 'Strong sell' };
  const SPANS = ['1W', '1M', '3M', '6M', 'YTD', '1Y'];
  const [cdNow, setCdNow] = createSignal(Date.now());
  onCleanup(
    (() => {
      const t = setInterval(() => setCdNow(Date.now()), 1000);
      return () => clearInterval(t);
    })(),
  );

  const open = (market: string) => {
    if (props.panel.link) {
      setLinkMarket(props.panel.link, market);
      return;
    }
    const chart = targetChart();
    if (chart) setPanelMarket(chart.id, market);
  };

  const changePct = (r: Row | undefined): number | null => (r?.day ? ((r.last - r.day.open) / r.day.open) * 100 : null);
  const digits = (market: string, last: number) => products()?.byMarket.get(market)?.priceDecimals ?? priceDecimals(last);

  // ------------------------------------------------------------ editing the list

  const setFlag = (market: string, color: string | null) => {
    const next = { ...flags() };
    if (color && next[market] !== color) next[market] = color;
    else delete next[market];
    patchPanel(id, { flags: next });
  };

  const remove = (item: string) => {
    if (isSection(item)) {
      // The section goes; its symbols stay, in the section above.
      patchPanel(id, { markets: items().filter((m) => m !== item), collapsed: collapsed().filter((n) => n !== sectionName(item)) });
      return;
    }
    const next = { ...flags() };
    delete next[item];
    patchPanel(id, { markets: items().filter((m) => m !== item), flags: next });
  };

  /** A new section above `before` (the end by default), named at once. */
  const addSection = (before: string | null) => {
    const name = freshName(items());
    const list = [...items()];
    const at = before === null ? list.length : list.indexOf(before);
    list.splice(at === -1 ? list.length : at, 0, `#${name}`);
    patchPanel(id, { markets: list });
    setEditing(name);
  };

  const rename = (from: string, to: string) => {
    setEditing(null);
    const name = to.trim().slice(0, SECTION_NAME_MAX);
    if (!name || name === from || items().includes(`#${name}`)) return;
    patchPanel(id, {
      markets: items().map((m) => (m === `#${from}` ? `#${name}` : m)),
      collapsed: collapsed().map((n) => (n === from ? name : n)),
    });
  };

  const toggle = (name: string) => {
    const c = collapsed();
    patchPanel(id, { collapsed: c.includes(name) ? c.filter((n) => n !== name) : [...c, name] });
  };

  const addSymbol = (at: number) => setOverlay({ kind: 'symbol', panelId: id, initial: '', at });

  // ------------------------------------------------------------ dragging

  let press: { from: number; x: number; y: number; started: boolean } | null = null;
  let dragged = false;

  /** Where a drop at `y` (viewport) lands, and where the line for it goes in the list. */
  const dropAt = (from: number, y: number): { to: number | null; lineY: number } => {
    const box = list.getBoundingClientRect();
    const els = [...list.querySelectorAll<HTMLElement>('[data-item]')];
    const [start, end] = blockOf(items(), from);
    const bottom = els.length ? els[els.length - 1]!.getBoundingClientRect().bottom : box.top;
    const landing = (to: number, edge: number) => ({ to: to >= start && to <= end ? null : to, lineY: edge - box.top + list.scrollTop });
    // A section carries its markets, so it lands between whole sections, never
    // among another's rows. Every section is folded while it moves, so the
    // places it may land are rows on screen, chosen as a market's are: the
    // first whose middle is below the pointer.
    if (isSection(items()[from]!)) {
      for (const to of sectionStops(items())) {
        const r = els.find((el) => el.dataset.item === items()[to])?.getBoundingClientRect();
        if (r && y < r.top + r.height / 2) return landing(to, r.top);
      }
      return landing(items().length, bottom);
    }
    let to = items().length;
    let edge = bottom;
    for (const el of els) {
      const r = el.getBoundingClientRect();
      if (y < r.top + r.height / 2) {
        to = items().indexOf(el.dataset.item!);
        edge = r.top;
        break;
      }
    }
    return landing(to, edge);
  };

  const onMove = (e: PointerEvent) => {
    if (!press) return;
    if (!press.started) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < DRAG_PX) return;
      press.started = true;
      setMenu(null);
      if (isSection(items()[press.from]!)) setFolding(true);
    }
    // Near an edge, the list scrolls to reach rows out of view.
    const box = list.getBoundingClientRect();
    if (e.clientY < box.top + 20) list.scrollTop -= 8;
    else if (e.clientY > box.bottom - 20) list.scrollTop += 8;
    const item = items()[press.from]!;
    setDrag({ from: press.from, label: isSection(item) ? sectionName(item).toUpperCase() : symbolOf(item), x: e.clientX, y: e.clientY, ...dropAt(press.from, e.clientY) });
  };

  const onUp = () => {
    removeEventListener('pointermove', onMove);
    removeEventListener('pointerup', onUp);
    removeEventListener('pointercancel', onUp);
    const d = drag();
    if (press?.started) {
      dragged = true;
      // The click this release makes is not a click on the row.
      setTimeout(() => (dragged = false));
    }
    press = null;
    batch(() => {
      setDrag(null);
      setFolding(false);
      if (d && d.to !== null) patchPanel(id, { markets: move(items(), d.from, d.to) });
    });
  };

  const onDown = (e: PointerEvent, item: string) => {
    if (e.button !== 0 || editing() !== null || (e.target as HTMLElement).closest('button, input')) return;
    press = { from: items().indexOf(item), x: e.clientX, y: e.clientY, started: false };
    addEventListener('pointermove', onMove);
    addEventListener('pointerup', onUp);
    addEventListener('pointercancel', onUp);
  };
  onCleanup(onUp);

  const openMenu = (e: MouseEvent, item: string | null) => {
    e.preventDefault();
    e.stopPropagation();
    setMenu({ x: Math.min(e.clientX, innerWidth - 210), y: Math.min(e.clientY, innerHeight - 240), item });
  };

  const run = (f: () => void) => () => {
    setMenu(null);
    f();
  };

  /** Rows that would move with the drag under way. */
  const moving = (item: string): boolean => {
    const d = drag();
    if (!d) return false;
    const [start, end] = blockOf(items(), d.from);
    const i = items().indexOf(item);
    return i >= start && i < end;
  };

  /** Rolling 24h % change (from 24h-ago hourly open when available, else UTC daily change). */
  const rowChangePct = (item: string, row: Row | undefined): number | null => {
    if (!row) return null;
    const pts = sparks[item];
    if (pts && pts.length >= 2 && pts[0]! > 0) {
      return ((row.last - pts[0]!) / pts[0]!) * 100;
    }
    return changePct(row);
  };

  const filteredShown = () => {
    const q = query().trim().toLowerCase();
    const kf = kindFilter();
    const ef = exFilter();
    const base = shown();
    if (!q && kf === 'all' && ef === 'all') return base;
    return base.filter((item) => {
      if (isSection(item)) return !q && kf === 'all' && ef === 'all';
      if (q) {
        const sym = symbolOf(item).toLowerCase();
        const coin = baseCoin(item).toLowerCase();
        const venue = venueLabel(item).toLowerCase();
        if (!sym.includes(q) && !coin.includes(q) && !venue.includes(q)) return false;
      }
      if (kf !== 'all') {
        const k = kindLabel(item).toLowerCase();
        if (kf === 'perp' && !k.includes('perp')) return false;
        if (kf === 'spot' && !k.includes('spot')) return false;
      }
      if (ef !== 'all') {
        const ex = exchangeOfVenue(parseMarket(item)?.venue ?? 'binance');
        if (ex.id !== ef) return false;
      }
      return true;
    });
  };

  const sectionCount = (item: string) => {
    const i = items().indexOf(item);
    return sectionEnd(items(), i) - i - 1;
  };

  return (
    <div class="panelcol wl" ref={panelRoot}>
      <div class="wl-top">
        <div class="wl-tabs">
          <button type="button" class="wl-tab" classList={{ active: tab() === 'market' }} onClick={() => setTab('market')}>
            {tl('Market')}
          </button>
          <button type="button" class="wl-tab" classList={{ active: tab() === 'watchlist' }} onClick={() => setTab('watchlist')}>
            {tl('Watchlist')}
          </button>
        </div>
        <div class="wl-search-wrap">
          <input
            class="wl-search"
            type="text"
            value={query()}
            placeholder="Search pairs, e.g. BTC, SOL"
            onInput={(e) => setQuery(e.currentTarget.value)}
            onKeyDown={(e) => e.stopPropagation()}
          />
          <Show when={query()}>
            <button type="button" class="wl-search-x" onClick={() => setQuery('')} aria-label="Clear search">
              ×
            </button>
          </Show>
        </div>
        <button class="iconbtn" data-tip="Add a market" onClick={() => addSymbol(items().length)}>
          <Icon name="plus" size={13} />
        </button>
      </div>
      <Show when={tab() === 'watchlist'}>
      <div class="wl-filters">
        <button type="button" class="wl-fpill active" onClick={() => setKindFilter('all')}>
          Crypto
        </button>
        <span class="spacer" />
        <select class="wl-ex-sel" aria-label="Filter exchange" value={exFilter()} onChange={(e) => setExFilter(e.currentTarget.value)}>
          <option value="all">All exchanges</option>
          <option value="binance">Binance</option>
          <option value="bybit">Bybit</option>
          <option value="okx">OKX</option>
        </select>
        <select class="wl-ex-sel" aria-label="Filter product" value={kindFilter()} onChange={(e) => setKindFilter(e.currentTarget.value as 'all' | 'perp' | 'spot')}>
          <option value="perp">Perpetual</option>
          <option value="spot">Spot</option>
          <option value="all">All types</option>
        </select>
        <button class="iconbtn" data-tip="Add a section" onClick={() => addSection(null)}>
          <Icon name="section" size={12} />
        </button>
      </div>
      <div class="wl-head">
        <span>{tl('Symbol')}</span>
        <span class="r spark-h" aria-hidden="true" />
        <span class="r">{tl('Last')}</span>
        <span class="r chg" data-tip="Change since the day's open, 00:00 UTC">
          24h
        </span>
      </div>
      </Show>
      <Show
        when={tab() === 'watchlist'}
        fallback={<MarketList keyword={query()} current={current()} inList={inList} onStar={toggleStar} onOpen={open} />}
      >
      <div class="scroll wl-list" ref={list} onContextMenu={(e) => openMenu(e, null)}>
        <For each={filteredShown()}>
          {(item) =>
            isSection(item) ? (
              <div
                class="wl-section"
                data-item={item}
                classList={{ dragging: moving(item) }}
                onPointerDown={(e) => onDown(e, item)}
                onClick={() => !dragged && editing() === null && toggle(sectionName(item))}
                onDblClick={() => setEditing(sectionName(item))}
                onContextMenu={(e) => openMenu(e, item)}
              >
                <span class="chev" classList={{ shut: collapsed().includes(sectionName(item)) }}>
                  <Icon name="chevron" size={11} stroke={2.2} />
                </span>
                <Show when={editing() === sectionName(item)} fallback={<span class="name">{sectionName(item)}</span>}>
                  <input
                    class="wl-rename"
                    value={sectionName(item)}
                    maxLength={SECTION_NAME_MAX}
                    ref={(el) =>
                      setTimeout(() => {
                        el.focus();
                        el.select();
                      })
                    }
                    onClick={(e) => e.stopPropagation()}
                    onBlur={(e) => rename(sectionName(item), e.currentTarget.value)}
                    onKeyDown={(e) => {
                      e.stopPropagation();
                      if (e.key === 'Enter') e.currentTarget.blur();
                      if (e.key === 'Escape') {
                        e.currentTarget.value = sectionName(item);
                        e.currentTarget.blur();
                      }
                    }}
                  />
                </Show>
                <span class="dim num">{sectionCount(item)}</span>
              </div>
            ) : (
              <div
                class="wl-row"
                data-item={item}
                classList={{ active: item === current(), dragging: moving(item) }}
                data-tip={`${symbolOf(item)} · ${venueLabel(item)}`}
                onPointerDown={(e) => onDown(e, item)}
                onPointerEnter={() => warm(item)}
                onPointerLeave={() => clearTimeout(hoverTimer)}
                onClick={() => !dragged && open(item)}
                onContextMenu={(e) => openMenu(e, item)}
              >
                <Show when={flags()[item]}>{(c) => <span class="flag" style={{ background: FLAG_COLORS[c()] }} />}</Show>
                <span class="sym">
                  {(() => {
                    const coin = baseCoin(item);
                    const badge = coinBadge(coin);
                    const ex = exchangeOfVenue(parseMarket(item)?.venue ?? 'binance');
                    const exName = ex.name;
                    const kind = kindLabel(item) === 'PERP' ? 'Perpetual' : kindLabel(item) || 'Spot';
                    return (
                      <>
                        <span class="wl-avatar" style={{ background: badge.bg }}>
                          <span class="wl-avatar-g">{badge.glyph}</span>
                          <span class="wl-avatar-ex">
                            <ExchangeLogo exchange={ex} size={10} />
                          </span>
                        </span>
                        <span class="wl-sym-txt">
                          <span class="wl-l1">
                            <span class="name">{coin}</span>
                            <button
                              type="button"
                              class="wl-star"
                              classList={{ on: inList(item) }}
                              aria-label="Star"
                              onClick={(e) => {
                                e.stopPropagation();
                                toggleStar(item);
                              }}
                            >
                              ★
                            </button>
                          </span>
                          <span class="wl-sub">{exName} {kind}</span>
                        </span>
                      </>
                    );
                  })()}
                </span>
                <span class="wl-spark">
                  <Sparkline pts={sparks[item] ?? []} up={(rowChangePct(item, rows[item]) ?? 0) >= 0} />
                </span>
                <span class="num r muted last" classList={{ stale: rows[item]?.stale, up: rows[item]?.move === 1, down: rows[item]?.move === -1 }}>
                  {rows[item] ? formatPrice(rows[item]!.last, digits(item, rows[item]!.last)) : '—'}
                </span>
                <span class="num r chg" classList={{ stale: rows[item]?.stale, bull: (rowChangePct(item, rows[item]) ?? 0) > 0, bear: (rowChangePct(item, rows[item]) ?? 0) < 0, dim: rowChangePct(item, rows[item]) === null }}>
                  {formatPct(rowChangePct(item, rows[item]))}
                </span>
                <button
                  class="x"
                  data-tip="Remove from the watchlist"
                  onClick={(e) => {
                    e.stopPropagation();
                    remove(item);
                  }}
                >
                  <Icon name="close" size={10} stroke={2.4} />
                </button>
              </div>
            )
          }
        </For>
        <Show when={items().length === 0}>
          <div class="empty">{tl('Empty. Add a market with + above.')}</div>
        </Show>
        <Show when={drag()?.to != null}>
          <div class="wl-drop" style={{ top: `${Math.max(0, drag()!.lineY - 1)}px` }} />
        </Show>
      </div>
      </Show>
      <Show when={derivs()}>
        {(d) => {
          const span = Math.max(1e-9, d().high24h - d().low24h);
          const posPct = Math.max(0, Math.min(100, ((d().lastPrice - d().low24h) / span) * 100));
          const dec = digits(detailMarket(), d().lastPrice);
          return (
            <div class="mx-detail" classList={{ shut: !detailOpen() }}>
              <Show when={detailOpen()}>
                <div
                  class="mx-detail-split"
                  classList={{ drag: splitDrag() }}
                  role="separator"
                  aria-orientation="horizontal"
                  data-tip="Drag to resize; double-click to reset"
                  onPointerDown={onSplitDown}
                  onDblClick={() => saveDetailHeight(null)}
                />
              </Show>
              <button class="mx-detail-head" onClick={() => setDetailOpen((v) => !v)}>
                {(() => {
                  const coin = baseCoin(detailMarket());
                  const badge = coinBadge(coin);
                  return (
                    <span class="wl-avatar sm" style={{ background: badge.bg }}>
                      <span class="wl-avatar-g">{badge.glyph}</span>
                    </span>
                  );
                })()}
                <span class="sym-name">{symbolOf(detailMarket())}</span>
                <span class="num price" classList={{ bull: d().changePct >= 0, bear: d().changePct < 0 }}>{formatPrice(d().lastPrice, dec)}</span>
                <span class="mx-chg-pill num" classList={{ bull: d().changePct >= 0, bear: d().changePct < 0 }}>
                  {formatPct(d().changePct)}
                </span>
                <span class="spacer" />
                <span class="chev" classList={{ shut: !detailOpen() }}>
                  <Icon name="chevron" size={11} />
                </span>
              </button>
              <Show when={detailOpen()}>
                <div
                  class="mx-detail-body"
                  ref={detailBodyRef}
                  style={detailHeight() != null ? { height: `${detailHeight()}px` } : undefined}
                >
                  <div class="mx-sub-line">
                    <span>{baseCoin(detailMarket())}</span>
                    <span>·</span>
                    <ExchangeLogo exchange={exchangeOfVenue(parseMarket(detailMarket())?.venue ?? 'binance')} size={11} />
                    <span>{venueLabel(detailMarket())}</span>
                    <span>·</span>
                    <span>{kindLabel(detailMarket()) === 'PERP' ? 'Perpetual' : kindLabel(detailMarket()) || 'Spot'}</span>
                  </div>
                  <div class="mx-range-wrap">
                    <div class="mx-range-track">
                      <div class="mx-range-dot" style={{ left: `${posPct}%` }} />
                    </div>
                    <div class="mx-range-nums num">
                      <span>{formatPrice(d().low24h, dec)}</span>
                      <span class="dim">24h range</span>
                      <span>{formatPrice(d().high24h, dec)}</span>
                    </div>
                  </div>
                  <div class="mx-kv num">
                    <span class="dim">24h turnover</span>
                    <span>${formatTurnover(d().turnover24hUsd)}</span>
                  </div>
                  <div class="mx-kv num">
                    <span class="dim">Open Interest</span>
                    <span>${formatTurnover(d().openInterestUsd)}</span>
                  </div>
                  <div class="mx-kv num">
                    <span class="dim">Index Price</span>
                    <span>{formatPrice(d().indexPrice, dec)}</span>
                  </div>
                  <div class="mx-kv num">
                    <span class="dim">Basis</span>
                    <span class={d().basisUsd >= 0 ? 'bull' : 'bear'}>
                      {d().basisUsd >= 0 ? '+' : ''}{d().basisUsd.toFixed(1)} ({d().basisPct >= 0 ? '+' : ''}{d().basisPct.toFixed(2)}%)
                    </span>
                  </div>
                  <div class="mx-kv num">
                    <span class="dim">
                      {tl('Funding rate')} <i class="sc-sub">· {tlf('settles in {0}', formatCountdown(d().nextFundingTime, cdNow()))}</i>
                    </span>
                    <span class={d().fundingRate >= 0 ? 'bull' : 'bear'}>
                      {d().fundingRate >= 0 ? '+' : ''}{(d().fundingRate * 100).toFixed(4)}%
                    </span>
                  </div>
                  <div class="mx-taker">
                    <div class="dim">24h taker buy / sell</div>
                    <div class="mx-taker-bar">
                      <div class="buy" style={{ width: `${d().takerBuyPct}%` }} />
                      <div class="sell" style={{ width: `${100 - d().takerBuyPct}%` }} />
                    </div>
                    <div class="mx-taker-nums num">
                      <span class="bull">Buy {d().takerBuyPct.toFixed(1)}%</span>
                      <span class="dim">${formatTurnover(d().takerBuyUsd)} / ${formatTurnover(d().takerSellUsd)}</span>
                      <span class="bear">{(100 - d().takerBuyPct).toFixed(1)}% Sell</span>
                    </div>
                  </div>
                  <Show when={liq24() && liq24()!.shorts + liq24()!.longs > 0 ? liq24() : null}>
                    {(l) => {
                      const total = () => l().shorts + l().longs;
                      const share = () => (l().shorts / total()) * 100;
                      return (
                        <div class="mx-taker">
                          <div class="sc-sec">
                            <span>{tl('24h liquidations')}</span>
                            <span class="num">${formatTurnover(total())}</span>
                          </div>
                          <div class="mx-taker-bar" data-tip={`Shorts $${formatTurnover(l().shorts)} · Longs $${formatTurnover(l().longs)}`}>
                            <div class="buy" style={{ width: `${share()}%` }} />
                            <div class="sell" style={{ width: `${100 - share()}%` }} />
                          </div>
                          <div class="mx-taker-nums num">
                            <span class="bull">
                              {tl('Shorts')} {share().toFixed(1)}%
                            </span>
                            <span class="dim">
                              ${formatTurnover(l().shorts)} / ${formatTurnover(l().longs)}
                            </span>
                            <span class="bear">
                              {(100 - share()).toFixed(1)}% {tl('Longs')}
                            </span>
                          </div>
                        </div>
                      );
                    }}
                  </Show>
                  <Show when={card()?.returns.some((r) => r !== null)}>
                    <div class="mx-taker">
                      <div class="sc-sec">{tl('Performance')}</div>
                      <div class="sc-perf">
                        <For each={card()!.returns}>
                          {(r, i) => {
                            const strength = r === null ? 0 : Math.min(1, Math.abs(r) / 40);
                            const tone = r === null ? '' : r >= 0 ? 'var(--bull)' : 'var(--bear)';
                            return (
                              <div classList={{ bull: r !== null && r >= 0, bear: r !== null && r < 0 }} style={tone ? { background: `color-mix(in srgb, ${tone} ${(8 + 22 * strength).toFixed(0)}%, transparent)` } : undefined}>
                                <b class="num">{r === null ? '—' : formatPct(r)}</b>
                                <span>{tl(SPANS[i()]!)}</span>
                              </div>
                            );
                          }}
                        </For>
                      </div>
                    </div>
                  </Show>
                  <Show when={card()?.rating}>
                    {(r) => (
                      <div class="mx-taker">
                        <div class="sc-sec">
                          <span>{tl('Technical rating')}</span>
                          <span class="num">{tfLabel(cardTimeframe())}</span>
                        </div>
                        <div class="sc-scale">
                          <i />
                          <i />
                          <i />
                          <i />
                          <i />
                          <b style={{ left: `${Math.min(98, Math.max(2, ((r().score + 1) / 2) * 100)).toFixed(1)}%` }} />
                        </div>
                        <div class="mx-range-nums">
                          <span class="dim">{tl('Sell')}</span>
                          <span class="dim">{tl('Neutral')}</span>
                          <span class="dim">{tl('Buy')}</span>
                        </div>
                        <div class="sc-verdict">
                          <b classList={{ bull: r().score > 0.1, bear: r().score < -0.1 }}>{tl(RATING[r().label] ?? r().label)}</b>
                          <span class="num">
                            <span class="bull">{tlf('Buy {0}', r().buy)}</span> · {tlf('Neutral {0}', r().neutral)} · <span class="bear">{tlf('Sell {0}', r().sell)}</span>
                          </span>
                        </div>
                        <div class="mx-kv num">
                          <span class="dim">{tl('Moving averages (10)')}</span>
                          <span>
                            <span class="bull">{r().ma[0]}</span> / <span class="bear">{r().ma[1]}</span>
                          </span>
                        </div>
                        <div class="mx-kv num">
                          <span class="dim">{tl('Oscillators (7)')}</span>
                          <span>
                            <span class="bull">{r().osc[0]}</span> / {r().osc[2]} / <span class="bear">{r().osc[1]}</span>
                          </span>
                        </div>
                      </div>
                    )}
                  </Show>
                </div>
              </Show>
            </div>
          );
        }}
      </Show>
      <Show when={drag()}>
        {(d) => (
          <div class="wl-ghost" style={{ left: `${d().x + 12}px`, top: `${d().y - 10}px` }}>
            {tl(d().label)}
          </div>
        )}
      </Show>
      <Show when={menu()}>
        {(m) => {
          const item = m().item;
          const at = item === null ? items().length : items().indexOf(item);
          const anyFlag = Object.keys(flags()).length > 0;
          return (
            <div class="menu wl-menu" style={{ position: 'fixed', left: `${m().x}px`, top: `${m().y}px` }} onPointerDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
              <Show when={item !== null && !isSection(item)}>
                <div class="wl-flags">
                  <For each={FLAGS}>
                    {(c) => (
                      <button
                        class="swatch"
                        classList={{ on: flags()[item!] === c }}
                        style={{ '--flag': FLAG_COLORS[c] }}
                        data-tip={flags()[item!] === c ? 'Unflag' : tlf('Flag {0}', c)}
                        aria-label={tlf('Flag {0}', c)}
                        onClick={run(() => setFlag(item!, c))}
                      />
                    )}
                  </For>
                </div>
                <Show when={flags()[item!]}>
                  <button onClick={run(() => setFlag(item!, null))}>{tl('Unflag')} {symbolOf(item!)}</button>
                </Show>
              </Show>
              <Show when={anyFlag}>
                <button onClick={run(() => patchPanel(id, { flags: {} }))}>{tl('Unflag all symbols')}</button>
              </Show>
              <Show when={item !== null && !isSection(item) && anyFlag}>
                <hr />
              </Show>
              <Show when={item !== null && isSection(item)}>
                <button onClick={run(() => setEditing(sectionName(item!)))}>{tl('Rename section')}</button>
                <button onClick={run(() => toggle(sectionName(item!)))}>{collapsed().includes(sectionName(item!)) ? tl('Expand section') : tl('Collapse section')}</button>
              </Show>
              <button onClick={run(() => addSection(item))}>
                {tl('Add section')}<span class="dim">{item === null ? tl('at the end') : tl('above')}</span>
              </button>
              <button onClick={run(() => addSymbol(item !== null && isSection(item) ? sectionEnd(items(), at) : item === null ? at : at + 1))}>
                {tl('Add symbol…')}<span class="dim">{item !== null && isSection(item) ? tl('to this section') : item === null ? '' : tl('below')}</span>
              </button>
              <Show when={item !== null}>
                <hr />
                <button onClick={run(() => remove(item!))}>{isSection(item!) ? tl('Remove section') : tlf('Remove {0}', symbolOf(item!))}</button>
              </Show>
            </div>
          );
        }}
      </Show>
    </div>
  );
}
