/**
 * The Market tab: every market the feed lists, as the reference lists them.
 *
 * Crypto, on all exchanges and perpetuals, is one row a coin: every exchange
 * combined (turnover, open interest, liquidations), opening its largest
 * perpetual. Anything narrower — an exchange, a contract type, a search, the
 * other asset classes — is one row an instrument. Fifty rows a page, the next
 * page as the list is scrolled near its end; sorted by the header clicked.
 *
 * The columns follow the panel's width, as many as fit after Last and 24h,
 * chosen in the Columns menu (lib/market-columns); a derivatives figure the
 * list did not carry is asked for row by row, for the rows on screen only,
 * and worked out by the server (bins/local-server/src/feeds.rs).
 */
import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, type JSX } from 'solid-js';
import { useDismiss } from '../lib/dismiss';
import { tl, tlf } from '../lib/i18n';
import { Icon } from '../lib/icons';
import { readPref, writePref } from '../lib/prefs';
import { toast } from '../lib/toasts';
import { watchDay } from '../lib/day-feed';
import { catalog, type Catalog } from '../lib/api';
import './market-list.css';

// ---------------------------------------------------------------- formats, as the reference writes them

/** A price: the instrument's decimals, else by its size. */
export function fmtPrice(v: number | undefined | null, precision?: number): string {
  if (v == null || !Number.isFinite(v)) return '—';
  const a = Math.abs(v);
  const d = precision !== undefined && precision >= 0 && precision <= 12 ? precision : a && !(a >= 100) ? (a >= 1 ? 4 : Math.min(10, 4 - Math.floor(Math.log10(a)) - 1)) : 2;
  const [i, f] = Math.abs(v).toFixed(d).split('.');
  return `${v < 0 ? '-' : ''}${i!.replace(/\B(?=(\d{3})+(?!\d))/g, ',')}${f ? `.${f}` : ''}`;
}

/** `+1.23%`. */
export const fmtPct = (v: number | undefined | null): string => (v != null && Number.isFinite(v) ? `${v > 0 ? '+' : ''}${v.toFixed(2)}%` : '—');

/** `$61.1B`: three figures at most, in dollars unless `usd` is false. */
export function fmtCompact(v: number | undefined | null, usd = true): string {
  if (v == null || !Number.isFinite(v)) return '—';
  const a = Math.abs(v);
  const sign = v < 0 ? '-' : '';
  const cash = usd ? '$' : '';
  for (const [n, s] of [
    [1e12, 'T'],
    [1e9, 'B'],
    [1e6, 'M'],
    [1e3, 'K'],
  ] as const) {
    if (a < n) continue;
    const x = a / n;
    return `${sign}${cash}${x.toFixed(x >= 100 ? 0 : x >= 10 ? 1 : 2)}${s}`;
  }
  return `${sign}${cash}${a.toFixed(0)}`;
}

const signOf = (v: number | undefined | null): 'up' | 'down' | undefined => (v == null || !v ? undefined : v > 0 ? 'up' : 'down');

// ---------------------------------------------------------------- columns

type Col = 'price' | 'change' | 'vol' | 'oi' | 'utc' | 'hi' | 'lo' | 'amp' | 'oiv' | Derived;
type Derived = 'd_fr' | 'd_oi1' | 'd_oi4' | 'd_oi' | 'd_liq' | 'd_liql' | 'd_liqs' | 'd_lsa' | 'd_lst' | 'd_lsta' | 'd_tk' | 'd_net' | 'd_basis';
type Field = 'spark' | 'chg' | Exclude<Col, 'price' | 'change'>;
type Prefs = Partial<Record<Field, boolean>>;

const COMMON: Field[] = ['spark', 'chg', 'vol', 'oi'];
const MORE: Field[] = ['utc', 'hi', 'lo', 'amp', 'oiv'];
const DERIVED: Derived[] = ['d_fr', 'd_oi1', 'd_oi4', 'd_oi', 'd_liq', 'd_liql', 'd_liqs', 'd_lsa', 'd_lst', 'd_lsta', 'd_tk', 'd_net', 'd_basis'];
const ON = new Set<Field>(['spark', 'chg', 'vol', 'oi']);
/** In the order they take the room after Last and 24h. */
const ORDER: Field[] = ['vol', 'oi', ...DERIVED, 'utc', 'hi', 'lo', 'amp', 'oiv'];
const SORTABLE = new Set<Col>(['price', 'change', 'vol', 'oi', 'utc', 'oiv']);
const isDerived = (c: string): c is Derived => c.startsWith('d_');
/** Fields a spot market has no figure for. */
const notSpot = (c: Field) => c === 'oi' || c === 'oiv' || isDerived(c);
const shown = (p: Prefs, f: Field) => p[f] ?? ON.has(f);
const changed = (p: Prefs) => (Object.keys(p) as Field[]).some((k) => p[k] !== ON.has(k));
/** Columns after Last and 24h a width has room for. */
const room = (width: number) => Math.max(0, Math.floor((width - 344) / 96));

function wanted(p: Prefs, width: number, spot: boolean): Col[] {
  const cols: Col[] = ['price'];
  if (shown(p, 'chg')) cols.push('change');
  return [...cols, ...(ORDER.filter((c) => shown(p, c) && !(spot && notSpot(c))).slice(0, room(width)) as Col[])];
}

/** Why a field picked is not shown: too narrow, or a spot list. */
function hiddenWhy(p: Prefs, f: Field, width: number, spot: boolean): 'narrow' | 'spot' | undefined {
  if (!shown(p, f)) return undefined;
  if (f === 'spark') return width < 340 ? 'narrow' : undefined;
  if (f === 'chg') return undefined;
  if (spot && notSpot(f)) return 'spot';
  return wanted(p, width, spot).includes(f as Col) ? undefined : 'narrow';
}

/** The columns that fit beside the symbol and the price. */
function fitting(cols: Col[], width: number, priceW: number): Col[] {
  const pad = width < 250 ? 16 : width < 340 ? 22 : width < 400 ? 24 : 32;
  const gap = width < 250 ? 6 : width < 400 ? 8 : 12;
  const minSym = width < 250 ? 54 : width < 400 ? 110 : 210;
  let left = width - pad - minSym - gap - priceW;
  const out: Col[] = [];
  for (const c of cols) {
    if (c === 'price') {
      out.push(c);
      continue;
    }
    const chgW = width < 250 ? 46 : 58;
    const need = gap + (c === 'change' ? chgW : 64);
    if (left < need) {
      if (c === 'change' && width >= 175) {
        out.push(c);
        left -= need;
      }
      break;
    }
    left -= need;
    out.push(c);
  }
  return out;
}

const template = (cols: Col[], width: number, priceW: number) =>
  [
    `minmax(${width < 250 ? 52 : width < 400 ? 84 : 210}px, 1.6fr)`,
    `${priceW}px`,
    ...cols.slice(1).map((c) => (c === 'change' ? (width < 250 ? '46px' : width < 400 ? '58px' : 'minmax(58px, 0.6fr)') : 'minmax(0, 0.8fr)')),
  ].join(' ');

const HEAD: Record<Col, string> = {
  price: 'Last',
  change: '24h',
  vol: 'Turnover',
  oi: 'Open Interest',
  utc: 'Today',
  hi: '24h high',
  lo: '24h low',
  amp: 'Amplitude',
  oiv: 'OI/Turnover',
  d_fr: 'Funding rate',
  d_oi1: 'OI 1h',
  d_oi4: 'OI 4h',
  d_oi: 'OI 24h',
  d_liq: '24h liq.',
  d_liql: 'Long liq.',
  d_liqs: 'Short liq.',
  d_lsa: 'L/S accounts',
  d_lst: 'Top positions',
  d_lsta: 'Top accounts',
  d_tk: 'Taker B/S',
  d_net: 'Net buy',
  d_basis: 'Basis',
};
const FIELD: Record<Field, string> = {
  spark: 'Sparkline',
  chg: '24h change',
  vol: 'Turnover',
  oi: 'Open Interest',
  utc: 'Today (since 00:00 UTC)',
  hi: '24h high',
  lo: '24h low',
  amp: '24h amplitude',
  oiv: 'OI / turnover',
  d_fr: 'Funding rate',
  d_oi1: 'OI change 1h',
  d_oi4: 'OI change 4h',
  d_oi: 'OI change 24h',
  d_liq: '24h liquidations',
  d_liql: '24h long liquidations',
  d_liqs: '24h short liquidations',
  d_lsa: 'Long/short account ratio',
  d_lst: 'Top trader position ratio',
  d_lsta: 'Top trader account ratio',
  d_tk: 'Taker buy/sell ratio (24h)',
  d_net: 'Taker net buy (24h)',
  d_basis: 'Basis (contract − index)',
};
/** How a derivatives figure is written. */
const DERIVED_KIND: Record<Derived, 'fr' | 'pct' | 'usd' | 'susd' | 'ratio' | 'num'> = {
  d_fr: 'fr',
  d_oi1: 'pct',
  d_oi4: 'pct',
  d_oi: 'pct',
  d_liq: 'usd',
  d_liql: 'usd',
  d_liqs: 'usd',
  d_lsa: 'ratio',
  d_lst: 'ratio',
  d_lsta: 'ratio',
  d_tk: 'ratio',
  d_net: 'susd',
  d_basis: 'num',
};

// ---------------------------------------------------------------- choices, kept in this browser

type AssetClass = 'crypto' | 'tradfi' | 'stock' | 'forex' | 'commodity' | 'index';
type Product = 'all' | 'perp' | 'futures' | 'spot';
type SortKey = 'price' | 'change' | 'vol' | 'oi' | 'utc' | 'oiv';
interface Choice {
  assetClass: AssetClass;
  exchange: string;
  product: Product;
  sort: { key: SortKey; dir: 'asc' | 'desc' };
}
export type IconMode = 'coin-ex' | 'coin' | 'ex' | 'ex-coin';

const CLASSES: { id: AssetClass; label: string }[] = [
  { id: 'crypto', label: 'Crypto' },
  { id: 'tradfi', label: 'TradFi' },
  { id: 'stock', label: 'Stocks' },
  { id: 'forex', label: 'Forex' },
  { id: 'commodity', label: 'Commodities' },
  { id: 'index', label: 'Indices' },
];
const PRODUCTS: Product[] = ['all', 'perp', 'futures', 'spot'];
const PRODUCT_NAME: Record<Exclude<Product, 'all'>, string> = { perp: 'Perpetual', futures: 'Futures', spot: 'Spot' };
const ICON_MODES: { id: IconMode; label: string }[] = [
  { id: 'coin-ex', label: 'Coin + exchange' },
  { id: 'coin', label: 'Coin' },
  { id: 'ex', label: 'Exchange' },
  { id: 'ex-coin', label: 'Exchange + coin' },
];
/** The venue that is not an exchange, left out of "All types". */
const NOT_AN_EXCHANGE = 'tradeXYZ';

function readChoice(): Choice {
  const fallback: Choice = { assetClass: 'crypto', exchange: '', product: 'perp', sort: { key: 'vol', dir: 'desc' } };
  try {
    const raw = JSON.parse(readPref('market-choice') ?? '{}') as Partial<Choice>;
    return {
      assetClass: CLASSES.some((c) => c.id === raw.assetClass) ? raw.assetClass! : fallback.assetClass,
      exchange: typeof raw.exchange === 'string' ? raw.exchange.slice(0, 40) : '',
      product: PRODUCTS.includes(raw.product as Product) ? raw.product! : fallback.product,
      sort: raw.sort && SORTABLE.has(raw.sort.key) && (raw.sort.dir === 'asc' || raw.sort.dir === 'desc') ? raw.sort : fallback.sort,
    };
  } catch {
    return fallback;
  }
}
export function readIconMode(): IconMode {
  return (ICON_MODES.find((m) => m.id === readPref('market-icon'))?.id ?? 'coin-ex') as IconMode;
}

const [sharedCoinLogos, setSharedCoinLogos] = createSignal<Record<string, string>>({});
const [sharedExLogos, setSharedExLogos] = createSignal<Record<string, string>>({});
const [sharedCoinSparks, setSharedCoinSparks] = createSignal<Record<string, number[]>>({});
let logosLoaded = false;

function rememberCoinLogos(rows: readonly Row[]): void {
  const add: Record<string, string> = {};
  const addSparks: Record<string, number[]> = {};
  let any = false;
  let anySparks = false;
  const cur = sharedCoinLogos();
  const curSparks = sharedCoinSparks();
  for (const r of rows) {
    const k = r.label.toUpperCase();
    if (r.logo && cur[k] !== r.logo) {
      add[k] = r.logo;
      any = true;
    }
    if (r.spark && r.spark.length > 1 && !curSparks[k]) {
      addSparks[k] = r.spark;
      anySparks = true;
    }
  }
  if (any) setSharedCoinLogos((prev) => ({ ...prev, ...add }));
  if (anySparks) setSharedCoinSparks((prev) => ({ ...prev, ...addSparks }));
}

function rememberExLogos(list: readonly Exchange[]): void {
  const add: Record<string, string> = {};
  let any = false;
  const cur = sharedExLogos();
  for (const e of list) {
    const k = e.name.toLowerCase();
    if (e.logo && cur[k] !== e.logo) {
      add[k] = e.logo;
      any = true;
    }
  }
  if (any) setSharedExLogos((prev) => ({ ...prev, ...add }));
}

export function ensureMarketLogos(): void {
  if (logosLoaded) return;
  logosLoaded = true;
  void fetch('/api/feeds/market-exchanges')
    .then((r) => (r.ok ? r.json() : null))
    .then((j: { futures?: { exchangeName?: string; exchangeLogo?: string }[]; spot?: { exchangeName?: string; exchangeLogo?: string }[] } | null) => {
      const add: Record<string, string> = {};
      for (const f of [...(j?.futures ?? []), ...(j?.spot ?? [])]) {
        if (f?.exchangeName && f.exchangeLogo) add[f.exchangeName.toLowerCase()] = f.exchangeLogo;
      }
      if (Object.keys(add).length) setSharedExLogos((prev) => ({ ...prev, ...add }));
    })
    .catch(() => undefined);
  void fetch('/api/feeds/market-list?mode=coins&sort=volUsd&order=desc&page=1&size=200')
    .then((r) => (r.ok ? r.json() : null))
    .then((j: { list?: Record<string, unknown>[] } | null) => {
      const add: Record<string, string> = {};
      const addSparks: Record<string, number[]> = {};
      for (const e of j?.list ?? []) {
        const sym = typeof e?.symbol === 'string' ? e.symbol.toUpperCase() : '';
        const logo = typeof e?.symbolLogo === 'string' ? e.symbolLogo : '';
        const sp = sparkOf(e?.sparkline24h);
        if (sym && logo) add[sym] = logo;
        if (sym && sp) addSparks[sym] = sp;
      }
      if (Object.keys(add).length) setSharedCoinLogos((prev) => ({ ...prev, ...add }));
      if (Object.keys(addSparks).length) setSharedCoinSparks((prev) => ({ ...prev, ...addSparks }));
    })
    .catch(() => undefined);
}

export const coinLogoOf = (sym: string): string | undefined => sharedCoinLogos()[sym.toUpperCase()];
export const exchangeLogoOf = (name: string): string | undefined => sharedExLogos()[name.toLowerCase()];
export const coinSparkOf = (sym: string): number[] | undefined => sharedCoinSparks()[sym.toUpperCase()];

function readFields(): Prefs {
  try {
    const p = JSON.parse(readPref('market-fields') ?? '{}');
    return p && typeof p === 'object' ? (p as Prefs) : {};
  } catch {
    return {};
  }
}

// ---------------------------------------------------------------- rows

/** An instrument on an exchange, as the feed describes it. */
interface Instrument {
  exchange: string;
  symbol: string;
  base: string;
  quote: string;
  product: Exclude<Product, 'all'>;
  rawType: number;
  precision?: number;
}

interface Row {
  key: string;
  label: string;
  logo?: string;
  name?: string;
  price?: number;
  change?: number;
  changeUtc?: number;
  vol?: number;
  oi?: number;
  high?: number;
  low?: number;
  spark?: number[];
  derived: Partial<Record<Derived, number>>;
  /** The instrument it opens: the row's own, or a coin's largest perpetual. */
  inst?: Instrument;
  coin: boolean;
}

const num = (v: unknown): number | undefined => (v != null && v !== '' && Number.isFinite(Number(v)) ? Number(v) : undefined);
const sparkOf = (v: unknown): number[] | undefined => {
  if (!Array.isArray(v)) return undefined;
  const pts = v.map(Number).filter((x) => Number.isFinite(x) && x > 0);
  return pts.length > 1 ? pts : undefined;
};
const productOf = (type: number): Exclude<Product, 'all'> => (type === 10 ? 'spot' : type === 1 ? 'perp' : 'futures');
function instrumentOf(raw: unknown): Instrument | undefined {
  const i = raw as { exName?: string; instrumentId?: string; baseAsset?: string; quoteAsset?: string; type?: unknown; pricePrecision?: unknown } | null;
  const type = Number(i?.type);
  if (!i?.exName || !i.instrumentId || !i.baseAsset || !Number.isFinite(type)) return undefined;
  return { exchange: i.exName, symbol: i.instrumentId, base: i.baseAsset, quote: i.quoteAsset ?? '', product: productOf(type), rawType: type, precision: num(i.pricePrecision) };
}
const clean = <T extends object>(o: T): Partial<T> => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined)) as Partial<T>;

function coinRow(e: Record<string, unknown>): Row | null {
  if (typeof e.symbol !== 'string' || !e.symbol) return null;
  const long = num(e.h24LongVolUsd);
  const short = num(e.h24ShortVolUsd);
  return {
    key: `coin:${e.symbol}`,
    label: e.symbol,
    name: typeof e.name === 'string' ? e.name : undefined,
    logo: typeof e.symbolLogo === 'string' ? e.symbolLogo : undefined,
    price: num(e.price),
    change: num(e.h24PriceChangePercent),
    changeUtc: num(e.priceChangePercentUtc),
    vol: num(e.volUsd),
    oi: num(e.openInterest),
    high: num(e.h24High),
    low: num(e.h24Low),
    spark: sparkOf(e.sparkline24h),
    derived: clean({
      d_fr: num(e.avgFundingRateByOi),
      d_oi1: num(e.h1OiChangePercent),
      d_oi4: num(e.h4OiChangePercent),
      d_oi: num(e.h24OiChangePercent),
      d_liq: num(e.h24LiquidationUsd),
      d_liql: num(e.h24LongLiquidationUsd),
      d_liqs: num(e.h24ShortLiquidationUsd),
      d_tk: long !== undefined && short ? long / short : undefined,
      d_net: long !== undefined && short !== undefined ? long - short : undefined,
    }),
    inst: instrumentOf(e.mainMarket),
    coin: true,
  };
}

function tickerRow(e: Record<string, unknown>): Row | null {
  const inst = instrumentOf(e.instrument);
  if (!inst) return null;
  const long = num(e.longVolUsd);
  const short = num(e.shortVolUsd);
  return {
    key: `${inst.exchange}|${inst.product === 'spot' ? 'SPOT' : 'Futures'}|${inst.symbol}`,
    label: inst.base,
    logo: typeof e.symbolLogo === 'string' ? e.symbolLogo : undefined,
    name: typeof e.coinName === 'string' ? e.coinName : undefined,
    price: num(e.price),
    change: num(e.priceChangePercent),
    changeUtc: num(e.priceChangePercentUtc),
    vol: num(e.volUsd),
    oi: num(e.openInterest),
    high: num(e.highPrice),
    low: num(e.lowPrice),
    spark: sparkOf(e.sparkline24h),
    derived: clean({
      d_fr: num(e.fundingRate),
      d_oi: num(e.h24OiChangePercent),
      d_liq: num(e.liqUsd24h),
      d_liql: num(e.longLiqUsd24h),
      d_liqs: num(e.shortLiqUsd24h),
      d_lsa: num(e.globalAccountLsRatio),
      d_lst: num(e.topPositionLsRatio),
      d_lsta: num(e.topAccountLsRatio),
      d_tk: long !== undefined && short ? long / short : undefined,
      d_net: long !== undefined && short !== undefined ? long - short : undefined,
      d_basis: num(e.basis),
    }),
    inst,
    coin: false,
  };
}

/** The feed's key for an instrument's series: `Binance_BTCUSDT`, `Binance_SPOT_BTCUSDT`. */
const feedKey = (i: Instrument) => `${i.exchange}${i.product === 'spot' ? '_SPOT' : ''}_${i.symbol}`;

/** Our market for an instrument, where this app trades or charts it. */
function marketOf(c: Catalog | null, i: Instrument | undefined): string | null {
  if (!c || !i) return null;
  const venue = `${i.exchange.toLowerCase().replace(/[^a-z]/g, '')}-${i.product === 'spot' ? 'spot' : 'perp'}`;
  if (i.product === 'futures') return null;
  const exact = c.products.find((p) => p.venue === venue && p.symbol.toUpperCase() === i.symbol.toUpperCase());
  if (exact) return exact.market;
  const same = c.products.find((p) => p.venue === venue && p.base.toUpperCase() === i.base.toUpperCase() && p.quote.toUpperCase() === i.quote.toUpperCase());
  return same?.market ?? null;
}

/** What follows the name: the exchange and the kind of contract. */
function subLabel(i: Instrument | undefined): string {
  if (!i) return '';
  const parts = [i.exchange, i.product === 'futures' ? '' : PRODUCT_NAME[i.product]];
  if (i.product !== 'spot' && i.quote === 'USD' && /(USD_PERP|USD_\d{6}|-USD-SWAP|-USD-\d{6}|USD\d{0,2}[HMUZ]?\d{0,2})$/.test(i.symbol) && i.exchange !== 'Hyperliquid' && i.exchange !== NOT_AN_EXCHANGE) parts.push('Coin-margined');
  if (i.product === 'futures') {
    const m = /(\d{2})(\d{2})(\d{2})$/.exec(i.symbol);
    parts.push(m ? `Expires ${m[2]}-${m[3]}` : 'Futures');
  }
  return parts.filter(Boolean).join(' ');
}

// ---------------------------------------------------------------- the list

interface Exchange {
  name: string;
  logo?: string;
  spot: boolean;
  futures: boolean;
}

const PAGE = 50;
const SORT_COINS: Record<SortKey, string> = { price: 'price', change: 'h24PriceChangePercent', vol: 'volUsd', oi: 'openInterest', utc: 'priceChangePercentUtc', oiv: 'oiVolRadio' };
const SORT_TICKERS: Partial<Record<SortKey, string>> = { price: 'price', change: 'priceChangePercent', vol: 'volUsd', oi: 'openInterest', utc: 'priceChangePercentUtc' };
const TYPE: Record<Product, string> = { all: '', perp: 'PERPETUAL', futures: 'DELIVERY', spot: 'SPOT' };

/** The price column's width: the widest price as the list writes it, within the panel's share. */
let measure: CanvasRenderingContext2D | null = null;
function priceWidth(texts: string[], cap: number, compact = false): number {
  measure ??= document.createElement('canvas').getContext('2d');
  const px = compact ? 12 : (parseFloat(getComputedStyle(document.documentElement).fontSize) || 14) + 1;
  if (measure) measure.font = `600 ${px}px system-ui, -apple-system, "Segoe UI", sans-serif`;
  const widest = texts.reduce((w, t) => Math.max(w, measure ? measure.measureText(t).width : (compact ? 7.5 : 9) * t.length), 0);
  return Math.min(cap, Math.max(compact ? 48 : 58, Math.ceil(widest) + (compact ? 6 : 10)));
}

export function MarketList(props: { keyword: string; current: string | null; inList(market: string): boolean; onStar(market: string): void; onOpen(market: string): void }) {
  let root!: HTMLDivElement;
  let rowsEl!: HTMLDivElement;
  const [width, setWidth] = createSignal(320);
  onMount(() => {
    let frame = 0;
    let nextW = width();
    const ro = new ResizeObserver(([e]) => {
      nextW = Math.round(e!.contentRect.width);
      if (frame === 0) frame = requestAnimationFrame(() => { frame = 0; setWidth(nextW); });
    });
    ro.observe(root);
    onCleanup(() => {
      if (frame !== 0) cancelAnimationFrame(frame);
      ro.disconnect();
    });
  });

  const [choice, setChoiceRaw] = createSignal<Choice>(readChoice());
  const setChoice = (c: Choice) => {
    setChoiceRaw(c);
    writePref('market-choice', JSON.stringify(c));
  };
  const [fields, setFieldsRaw] = createSignal<Prefs>(readFields());
  const setFields = (p: Prefs) => {
    setFieldsRaw(p);
    writePref('market-fields', JSON.stringify(p));
  };
  const [iconMode, setIconModeRaw] = createSignal<IconMode>((ICON_MODES.find((m) => m.id === readPref('market-icon'))?.id ?? 'coin-ex') as IconMode);
  const setIconMode = (m: IconMode) => {
    setIconModeRaw(m);
    writePref('market-icon', m);
  };

  const [products, setProducts] = createSignal<Catalog | null>(null);
  void catalog().then(setProducts, () => undefined);
  const [exchanges, setExchanges] = createSignal<Exchange[]>([]);
  void fetch('/api/feeds/market-exchanges')
    .then((r) => (r.ok ? r.json() : null))
    .then((j: { futures?: { exchangeName?: string; exchangeLogo?: string }[]; spot?: { exchangeName?: string; exchangeLogo?: string }[] } | null) => {
      const by = new Map<string, Exchange>();
      for (const f of j?.futures ?? []) if (f?.exchangeName) by.set(f.exchangeName, { name: f.exchangeName, logo: f.exchangeLogo, spot: false, futures: true });
      for (const s of j?.spot ?? []) {
        if (!s?.exchangeName) continue;
        const e = by.get(s.exchangeName);
        if (e) {
          e.spot = true;
          e.logo ??= s.exchangeLogo;
        } else by.set(s.exchangeName, { name: s.exchangeName, logo: s.exchangeLogo, spot: true, futures: false });
      }
      const all = [...by.values()];
      setExchanges(all);
      rememberExLogos(all);
    })
    .catch(() => undefined);
  const exLogo = (name: string) => exchanges().find((e) => e.name === name)?.logo;

  const kw = () => props.keyword.trim().toUpperCase();
  const crypto = () => choice().assetClass === 'crypto';
  /** One row a coin: crypto, every exchange, perpetuals, no search. */
  const coinMode = () => crypto() && !choice().exchange && !kw() && choice().product === 'perp';
  /** Dated futures or spot across every exchange: the reference asks for an exchange first. */
  const pickFirst = () => crypto() && !choice().exchange && !kw() && (choice().product === 'futures' || choice().product === 'spot');
  const spotList = () => crypto() && choice().product === 'spot';
  const size = () => (width() < 250 ? 'xs' : width() < 340 ? 'nar' : width() < 400 ? 'mid' : undefined);
  const icoSize = () => (size() === 'xs' ? 20 : size() === 'nar' ? 26 : 30);
  const wide = () => width() >= 440;

  // ---- pages
  const [pages, setPages] = createSignal<Row[][]>([]);
  const [total, setTotal] = createSignal(0);
  const [state, setState] = createSignal<'loading' | 'ok' | 'error'>('loading');
  const [more, setMore] = createSignal(false);
  let generation = 0;

  const url = (page: number) => {
    const c = choice();
    if (coinMode()) return `/api/feeds/market-list?mode=coins&sort=${SORT_COINS[c.sort.key]}&order=${c.sort.dir}&page=${page}&size=${PAGE}`;
    const sort = SORT_TICKERS[c.sort.key] && !(kw() && c.sort.key === 'vol' && c.sort.dir === 'desc') ? `&sort=${SORT_TICKERS[c.sort.key]}&order=${c.sort.dir}` : '';
    const asset = c.assetClass === 'stock' ? 'stock,etf' : c.assetClass;
    const type = crypto() ? TYPE[c.product] : TYPE.perp;
    return `/api/feeds/market-list?mode=tickers&page=${page}&size=${PAGE}${type ? `&kind=${type}` : ''}${c.exchange ? `&ex=${encodeURIComponent(c.exchange)}` : ''}${kw() ? `&keyword=${encodeURIComponent(kw())}` : ''}&asset=${encodeURIComponent(asset)}${sort}`;
  };
  const load = async (page: number): Promise<{ rows: Row[]; total: number }> => {
    const j = (await (await fetch(url(page))).json()) as { list?: Record<string, unknown>[]; total?: unknown; error?: string };
    if (j.error) throw new Error(j.error);
    const list = j.list ?? [];
    const rows = list.map((e) => (coinMode() ? coinRow(e) : tickerRow(e))).filter((r): r is Row => r !== null);
    rememberCoinLogos(rows);
    return { rows, total: num(j.total) ?? rows.length };
  };

  createEffect(() => {
    choice();
    kw();
    const gen = ++generation;
    setPages([]);
    setState('loading');
    if (rowsEl) rowsEl.scrollTop = 0;
    if (pickFirst()) {
      setState('ok');
      return;
    }
    void load(1)
      .then((p) => {
        if (gen !== generation) return;
        setPages([p.rows]);
        setTotal(p.total);
        setState('ok');
      })
      .catch(() => gen === generation && setState('error'));
    // Every page held, read again as the reference refreshes it: coins every 30 s, instruments every 20 s.
    const timer = setInterval(() => {
      const held = pages().length;
      if (!held || gen !== generation) return;
      void Promise.all(Array.from({ length: held }, (_, i) => load(i + 1)))
        .then((all) => {
          if (gen !== generation) return;
          setPages(all.map((p) => p.rows));
          setTotal(all[0]?.total ?? total());
        })
        .catch(() => undefined);
    }, coinMode() ? 30_000 : 20_000);
    onCleanup(() => clearInterval(timer));
  });

  const nextPage = () => {
    const held = pages();
    if (more() || state() !== 'ok' || !held.length) return;
    if (PAGE * held.length >= total() || held.at(-1)!.length < PAGE) return;
    const gen = generation;
    setMore(true);
    void load(held.length + 1)
      .then((p) => gen === generation && setPages([...held, p.rows]))
      .catch(() => undefined)
      .finally(() => setMore(false));
  };

  const rows = createMemo<Row[]>(() => {
    const seen = new Set<string>();
    const all = pages()
      .flat()
      .filter((r) => (seen.has(r.key) ? false : (seen.add(r.key), true)));
    const c = choice();
    if (coinMode() || c.sort.key !== 'oiv') return all;
    // OI over turnover is not a sort the instrument list takes: sorted here.
    const v = (r: Row) => (r.oi && r.vol ? r.oi / r.vol : undefined);
    const dir = c.sort.dir === 'asc' ? 1 : -1;
    return all.slice().sort((a, b) => {
      const x = v(a);
      const y = v(b);
      return x === undefined ? +(y !== undefined) : y === undefined ? -1 : dir * (x - y);
    });
  });

  // ---- what is on screen: live prices, and the derivatives figures asked for
  const [onScreen, setOnScreen] = createSignal<Set<string>>(new Set());
  let io: IntersectionObserver | undefined;
  onMount(() => {
    io = new IntersectionObserver(
      (entries) => {
        setOnScreen((prev) => {
          const next = new Set(prev);
          for (const e of entries) {
            const k = (e.target as HTMLElement).dataset.key!;
            if (e.isIntersecting) next.add(k);
            else next.delete(k);
          }
          return next;
        });
      },
      { root: rowsEl },
    );
    onCleanup(() => io?.disconnect());
  });
  const observe = (el: HTMLElement) => {
    io?.observe(el);
    onCleanup(() => io?.unobserve(el));
  };

  const [live, setLive] = createSignal<Record<string, number>>({});
  const subs = new Map<string, () => void>();
  createEffect(() => {
    const want = new Set<string>();
    const cat = products();
    for (const r of rows()) {
      if (!onScreen().has(r.key)) continue;
      const m = marketOf(cat, r.inst);
      if (m) want.add(m);
    }
    for (const [m, off] of subs) if (!want.has(m)) (off(), subs.delete(m));
    for (const m of want) if (!subs.has(m)) subs.set(m, watchDay(m, (day) => setLive((l) => ({ ...l, [m]: day.close }))));
  });
  onCleanup(() => {
    for (const off of subs.values()) off();
    subs.clear();
  });

  const [derived, setDerived] = createSignal<Record<string, number | null>>({});
  const asked = new Set<string>();
  const derivedOf = (r: Row, col: Derived): number | undefined | null => {
    const given = r.derived[col];
    if (given !== undefined) return given;
    if (!r.inst || r.inst.product === 'spot') return undefined;
    const id = `${feedKey(r.inst)}|${col}`;
    const got = derived()[id];
    if (got !== undefined) return got;
    if (onScreen().has(r.key) && !asked.has(id)) {
      asked.add(id);
      void fetch(`/api/feeds/market-derived?symbol=${encodeURIComponent(feedKey(r.inst))}&col=${col}`)
        .then((x) => (x.ok ? x.json() : null))
        .then((j: { value?: number | null } | null) => setDerived((d) => ({ ...d, [id]: j?.value ?? null })))
        .catch(() => asked.delete(id));
    }
    return undefined;
  };

  // ---- columns
  const priceW = createMemo(() => {
    const compact = width() < 250;
    return priceWidth(rows().map((r) => fmtPrice(r.price, r.inst?.precision)), compact ? 64 : width() < 340 ? 84 : width() < 400 ? 100 : 150, compact);
  });
  const cols = createMemo(() => fitting(wanted(fields(), width(), spotList()), width(), priceW()));
  const grid = () => template(cols(), width(), priceW());
  const showSpark = () => width() >= 340 && shown(fields(), 'spark');

  const sortBy = (k: Col) => {
    if (!SORTABLE.has(k)) return;
    const c = choice();
    const key = k as SortKey;
    setChoice({ ...c, sort: c.sort.key === key ? { key, dir: c.sort.dir === 'desc' ? 'asc' : 'desc' } : { key, dir: 'desc' } });
  };

  // ---- menus
  const [menu, setMenu] = createSignal<{ kind: 'ex' | 'type' | 'both' | 'cols'; x: number; y: number } | null>(null);
  const [ctx, setCtx] = createSignal<{ x: number; y: number; row: Row } | null>(null);
  useDismiss(menu, () => setMenu(null));
  useDismiss(ctx, () => setCtx(null));
  const openMenu = (kind: 'ex' | 'type' | 'both' | 'cols', e: MouseEvent) => {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    setMenu((m) => (m?.kind === kind ? null : { kind, x: r.left, y: r.bottom + 4 }));
  };
  const productLabel = (p: Product) => (p === 'all' ? tl('All types') : tl(PRODUCT_NAME[p]));
  const exList = () =>
    exchanges().filter((x) => (crypto() ? (choice().product === 'all' ? x.name !== NOT_AN_EXCHANGE : choice().product === 'spot' ? x.spot : x.futures) : x.futures));
  const pickEx = (name: string) => {
    setMenu(null);
    setChoice({ ...choice(), exchange: name });
  };
  const pickProduct = (p: Product) => {
    setMenu(null);
    const c = choice();
    const keep = !c.exchange || p === 'all' || exchanges().some((x) => x.name === c.exchange && (p === 'spot' ? x.spot : x.futures));
    setChoice({ ...c, product: p, exchange: keep ? c.exchange : '' });
  };

  const open = (r: Row) => {
    const m = marketOf(products(), r.inst);
    if (m) props.onOpen(m);
    else toast({ tone: 'warn', title: tl('This pair cannot be opened right now') });
  };
  const star = (r: Row) => {
    const m = marketOf(products(), r.inst);
    if (!m) return toast({ tone: 'warn', title: tl('This pair cannot be opened right now') });
    const was = props.inList(m);
    props.onStar(m);
    toast({ tone: 'info', title: was ? tl('Removed from watchlist') : tl('Added to watchlist') });
  };
  const starred = (r: Row) => {
    const m = marketOf(products(), r.inst);
    return m ? props.inList(m) : false;
  };

  const Item = (p: { label: JSX.Element; checked?: boolean; onClick(): void; title?: string }) => (
    <button type="button" class="mkl-item" role="menuitemradio" aria-checked={!!p.checked} title={p.title} onClick={() => p.onClick()}>
      <span class="mkl-item-label">{p.label}</span>
      <Show when={p.checked}>
        <Icon name="check" size={13} />
      </Show>
    </button>
  );
  const exMenu = () => (
    <>
      <Item label={tl('All exchanges')} checked={!choice().exchange} onClick={() => pickEx('')} />
      <div class="mkl-sep" />
      <div class="mkl-exgrid">
        <For each={exList()}>
          {(x) => (
            <Item
              title={x.name}
              label={
                <span class="mkl-exitem">
                  <Logo src={x.logo} label={x.name} size={16} round={false} />
                  {x.name}
                </span>
              }
              checked={choice().exchange === x.name}
              onClick={() => pickEx(x.name)}
            />
          )}
        </For>
      </div>
    </>
  );
  const typeMenu = () => <For each={PRODUCTS}>{(p) => <Item label={productLabel(p)} checked={choice().product === p} onClick={() => pickProduct(p)} />}</For>;

  return (
    <div class="mkl" data-size={size()} ref={root}>
      <div class="mkl-bar">
        <div class="mkl-cats" role="group" aria-label={tl('Asset class')}>
          <For each={CLASSES}>
            {(c) => (
              <button type="button" aria-pressed={choice().assetClass === c.id} onClick={() => setChoice({ ...choice(), assetClass: c.id })}>
                {tl(c.label)}
              </button>
            )}
          </For>
        </div>
        <Show
          when={wide()}
          fallback={
            <button type="button" class="mkl-drop" data-icon="" data-set={choice().exchange || choice().product !== 'perp' ? '' : undefined} aria-label={tl('Filter: exchange and contract type')} title={crypto() ? `${choice().exchange || tl('All exchanges')} · ${productLabel(choice().product)}` : choice().exchange || tl('All exchanges')} onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openMenu('both', e)}>
              <Icon name="filter" size={15} />
            </button>
          }
        >
          <button type="button" class="mkl-drop" aria-expanded={menu()?.kind === 'ex'} aria-label={tl('Choose exchange')} onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openMenu('ex', e)}>
            <Show when={choice().exchange}>
              <Logo src={exLogo(choice().exchange)} label={choice().exchange} size={14} round={false} />
            </Show>
            <b>{choice().exchange || tl('All exchanges')}</b>
            <span class="mkl-chev">
              <Icon name="chevron" size={12} />
            </span>
          </button>
          <Show when={crypto()}>
            <button type="button" class="mkl-drop" aria-expanded={menu()?.kind === 'type'} aria-label={tl('Contract type')} onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openMenu('type', e)}>
              <b>{productLabel(choice().product)}</b>
              <span class="mkl-chev">
                <Icon name="chevron" size={12} />
              </span>
            </button>
          </Show>
        </Show>
        <button type="button" class="mkl-drop" data-icon="" data-set={changed(fields()) ? '' : undefined} aria-expanded={menu()?.kind === 'cols'} aria-label={tl('Columns')} title={tl('Columns')} onPointerDown={(e) => e.stopPropagation()} onClick={(e) => openMenu('cols', e)}>
          <Icon name="layout" size={15} />
        </button>
      </div>
      <div class="mkl-th" style={{ 'grid-template-columns': grid() }}>
        <span>{tl('Symbol')}</span>
        <For each={cols()}>
          {(c) =>
            SORTABLE.has(c) ? (
              <span role="button" tabindex="0" data-sort="" onClick={() => sortBy(c)} onKeyDown={(e) => e.key === 'Enter' && sortBy(c)}>
                {tl(HEAD[c])}
                {choice().sort.key === c ? (choice().sort.dir === 'desc' ? ' ↓' : ' ↑') : ''}
              </span>
            ) : (
              <span>{tl(HEAD[c])}</span>
            )
          }
        </For>
      </div>
      <div
        class="mkl-rows"
        ref={rowsEl}
        tabindex="0"
        role="listbox"
        aria-label={tl('Market list')}
        onScroll={(e) => {
          const t = e.currentTarget;
          if (t.scrollTop + t.clientHeight > t.scrollHeight - 200) nextPage();
        }}
      >
        <Show when={!pickFirst()} fallback={<div class="mkl-note">{choice().product === 'spot' ? tl('Choose an exchange to list its spot pairs') : tl('Choose an exchange to list its dated futures')}</div>}>
          <Show
            when={state() !== 'loading'}
            fallback={
              <For each={Array.from({ length: 14 }, (_, i) => i)}>
                {(i) => (
                  <div class="mkl-tr" data-skeleton="" style={{ 'grid-template-columns': grid() }} aria-hidden="true">
                    <span class="mkl-sym">
                      <i class="mkl-skcoin" />
                      <i class="mkl-sk" style={{ width: `${[46, 38, 58, 42, 64, 36, 52][i % 7]}px` }} />
                    </span>
                    <For each={cols()}>{(_, a) => <span><i class="mkl-sk" style={{ width: `${[62, 46, 56, 50][(i + a()) % 4]}px` }} /></span>}</For>
                  </div>
                )}
              </For>
            }
          >
            <Show when={state() !== 'error' || rows().length} fallback={<div class="mkl-note">{tl('Failed to load; retrying shortly')}</div>}>
              <Show when={rows().length} fallback={<div class="mkl-note">{tl('No matching pairs')}</div>}>
                <For each={rows()}>
                  {(r) => {
                    const market = () => marketOf(products(), r.inst);
                    const price = () => {
                      const m = market();
                      return (m && live()[m]) || r.price;
                    };
                    const cur = () => !!market() && market() === props.current;
                    const title = () =>
                      r.coin ? `${r.name ?? r.label} · ${tl('All exchanges combined; opens its largest perpetual')}${r.inst ? ` (${r.inst.exchange} ${r.inst.symbol})` : ''}` : r.inst ? `${r.inst.symbol} · ${r.inst.exchange} · ${tl(PRODUCT_NAME[r.inst.product])}` : undefined;
                    return (
                      <div
                        ref={observe}
                        data-key={r.key}
                        role="option"
                        aria-selected={cur()}
                        tabindex="-1"
                        class="mkl-tr"
                        data-cur={cur() || undefined}
                        style={{ 'grid-template-columns': grid() }}
                        title={title()}
                        onClick={() => open(r)}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          setCtx({ x: e.clientX, y: e.clientY, row: r });
                        }}
                        onKeyDown={(e) => e.key === 'Enter' && open(r)}
                      >
                        <span class="mkl-sym">
                          <span class="mkl-ico" style={{ width: `${icoSize()}px`, height: `${icoSize()}px` }}>
                            <SymbolIcon mode={iconMode()} coin={{ src: r.logo, label: r.label }} exchange={r.inst ? { src: exLogo(r.inst.exchange), label: r.inst.exchange } : undefined} size={icoSize()} />
                          </span>
                          <span class="mkl-name">
                            <span class="mkl-l1">
                              <b>{r.label}</b>
                              <Show when={crypto() && r.inst && r.inst.quote && r.inst.quote !== 'USDT'}>
                                <span class="mkl-quote">/{r.inst!.quote}</span>
                              </Show>
                              <button
                                type="button"
                                class="mkl-star"
                                aria-pressed={starred(r)}
                                aria-label={starred(r) ? tl('Remove from watchlist') : tl('Add to watchlist')}
                                title={starred(r) ? tl('Remove from watchlist') : tl('Add to watchlist')}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  star(r);
                                }}
                              >
                                <Icon name="star" size={15} fill />
                              </button>
                            </span>
                            <span class="mkl-l2">{subLabel(r.inst) || ' '}</span>
                          </span>
                          <Show when={showSpark()}>
                            <Spark closes={r.spark} width={width() < 400 ? 34 : 64} />
                          </Show>
                        </span>
                        <For each={cols()}>{(c) => <Cell col={c} row={r} price={price()} derivedOf={derivedOf} />}</For>
                      </div>
                    );
                  }}
                </For>
                <Show when={more()}>
                  <div class="mkl-note">{tl('Loading…')}</div>
                </Show>
              </Show>
            </Show>
          </Show>
        </Show>
      </div>

      <Show when={menu()}>
        {(m) => (
          <div class="mkl-menu" classList={{ wide: m().kind === 'ex' || m().kind === 'both', cols: m().kind === 'cols' }} style={{ left: `${Math.max(8, Math.min(m().x, innerWidth - (m().kind === 'cols' ? 452 : m().kind === 'type' ? 148 : 328)))}px`, top: `${m().y}px` }} role="menu" onPointerDown={(e) => e.stopPropagation()}>
            <Show when={m().kind === 'cols'}>
              <FieldPicker prefs={fields()} onChange={setFields} width={width()} spot={spotList()} icon={iconMode()} onIcon={setIconMode} />
            </Show>
            <Show when={m().kind === 'type'}>{typeMenu()}</Show>
            <Show when={m().kind === 'ex'}>{exMenu()}</Show>
            <Show when={m().kind === 'both'}>
              <Show when={crypto()}>
                <div class="mkl-cap">{tl('Contract type')}</div>
                {typeMenu()}
                <div class="mkl-cap">{tl('Exchange')}</div>
              </Show>
              {exMenu()}
            </Show>
          </div>
        )}
      </Show>
      <Show when={ctx()}>
        {(c) => (
          <div class="mkl-menu" style={{ left: `${Math.min(c().x, innerWidth - 208)}px`, top: `${c().y}px`, width: '200px' }} role="menu" onPointerDown={(e) => e.stopPropagation()}>
            <div class="mkl-cap">{c().row.inst && !c().row.coin ? `${c().row.inst!.symbol} · ${c().row.inst!.exchange}` : c().row.label}</div>
            <button
              type="button"
              class="mkl-item"
              onClick={() => {
                star(c().row);
                setCtx(null);
              }}
            >
              <span class="mkl-item-label">
                <Icon name="star" size={13} /> {starred(c().row) ? tl('Remove from watchlist') : tl('Add to watchlist')}
              </span>
            </button>
          </div>
        )}
      </Show>
    </div>
  );
}

function Cell(props: { col: Col; row: Row; price: number | undefined; derivedOf(r: Row, c: Derived): number | undefined | null }) {
  const r = props.row;
  const p = r.inst?.precision;
  switch (props.col) {
    case 'price':
      return (
        <span>
          <i class="mkl-pxv">{fmtPrice(props.price, p)}</i>
        </span>
      );
    case 'change':
      return <span data-sign={signOf(r.change)}>{fmtPct(r.change)}</span>;
    case 'vol':
      return <span>{r.vol ? fmtCompact(r.vol) : '—'}</span>;
    case 'oi':
      return <span>{r.oi ? fmtCompact(r.oi) : '—'}</span>;
    case 'utc':
      return <span data-sign={signOf(r.changeUtc)}>{fmtPct(r.changeUtc)}</span>;
    case 'oiv':
      return <span>{r.oi && r.vol ? (r.oi / r.vol).toFixed(2) : '—'}</span>;
    case 'hi':
      return <span>{r.high ? fmtPrice(r.high, p) : '—'}</span>;
    case 'lo':
      return <span>{r.low ? fmtPrice(r.low, p) : '—'}</span>;
    case 'amp':
      return <span>{r.high && r.low ? `${(((r.high - r.low) / r.low) * 100).toFixed(2)}%` : '—'}</span>;
    default: {
      const col = props.col;
      const v = () => props.derivedOf(r, col);
      return (
        <Show when={v() != null && Number.isFinite(v()!)} fallback={<span>—</span>}>
          {(() => {
            const o = v()!;
            const kind = DERIVED_KIND[col];
            if (kind === 'fr') return <span data-sign={o >= 0 ? 'up' : 'down'}>{`${o.toFixed(4)}%`}</span>;
            if (kind === 'pct') return <span data-sign={o >= 0 ? 'up' : 'down'}>{fmtPct(o)}</span>;
            if (kind === 'usd') return <span>{o > 0 ? fmtCompact(o) : '$0'}</span>;
            if (kind === 'susd') return <span data-sign={o >= 0 ? 'up' : 'down'}>{`${o >= 0 ? '+' : '-'}${fmtCompact(Math.abs(o))}`}</span>;
            if (kind === 'num') return <span>{Math.abs(o) >= 100 ? o.toFixed(1) : Math.abs(o) >= 1 ? o.toFixed(2) : o.toPrecision(3)}</span>;
            if (!(o > 0)) return <span>—</span>;
            const t = o.toFixed(2);
            return <span data-sign={t === '1.00' ? undefined : o > 1 ? 'up' : 'down'}>{t}</span>;
          })()}
        </Show>
      );
    }
  }
}

/** A picture on another site, by way of the server: the page takes pictures from its own origin only. */
const ownOrigin = (src: string | undefined): string | undefined => (src && /^https:\/\//i.test(src) ? `/api/logo?url=${encodeURIComponent(src)}` : src);

/** A coin's or an exchange's picture, a letter in a disc where there is none. */
export function Logo(props: { src?: string; label: string; size: number; round?: boolean }) {
  const [failed, setFailed] = createSignal(false);
  return (
    <Show
      when={ownOrigin(props.src) && !failed()}
      fallback={
        <span class="mkl-logo-fb" style={{ width: `${props.size}px`, height: `${props.size}px`, 'font-size': `${Math.round(props.size * 0.45)}px`, 'border-radius': props.round === false ? '4px' : '50%' }}>
          {props.label.slice(0, 1)}
        </span>
      }
    >
      <img class="mkl-logo" src={ownOrigin(props.src)} alt="" width={props.size} height={props.size} loading="lazy" style={{ 'border-radius': props.round === false ? '4px' : '50%' }} onError={() => setFailed(true)} />
    </Show>
  );
}

/** The row's picture as the Icon setting puts it: coin, exchange, or one with the other as a badge. */
export function SymbolIcon(props: { mode: IconMode; coin: { src?: string; label: string }; exchange?: { src?: string; label: string }; size: number }) {
  const coin = () => <Logo src={props.coin.src} label={props.coin.label} size={props.size} />;
  const ex = () => (props.exchange ? <Logo src={props.exchange.src} label={props.exchange.label} size={props.size} round={false} /> : coin());
  return (
    <Show when={props.mode === 'coin-ex' || props.mode === 'ex-coin'} fallback={props.mode === 'ex' ? ex() : coin()}>
      <>
        {props.mode === 'coin-ex' ? coin() : ex()}
        <Show when={props.exchange}>
          <span class="mkl-exi">
            <Logo src={props.mode === 'coin-ex' ? props.exchange!.src : props.coin.src} label={props.mode === 'coin-ex' ? props.exchange!.label : props.coin.label} size={15} />
          </span>
        </Show>
      </>
    </Show>
  );
}

/** The day so far as a line, its start dotted across, the last close a dot. */
export function Spark(props: { closes?: number[]; width: number }) {
  const h = 26;
  return (
    <Show when={props.closes && props.closes.length >= 2} fallback={<span class="mkl-spark" style={{ width: `${props.width}px`, height: `${h}px` }} aria-hidden="true" />}>
      {(() => {
        const c = props.closes!;
        const w = props.width;
        const lo = Math.min(...c);
        const hi = Math.max(...c);
        const x = (i: number) => 1 + (i * (w - 6)) / (c.length - 1);
        const y = (v: number) => (hi > lo ? 3 + ((hi - v) * (h - 6)) / (hi - lo) : h / 2);
        const d = c.map((v, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
        const last = c[c.length - 1]!;
        const sign = last > c[0]! ? 'up' : last < c[0]! ? 'down' : undefined;
        return (
          <svg class="mkl-spark" data-sign={sign} width={w} height={h} viewBox={`0 0 ${w} ${h}`} aria-hidden="true">
            <line x1={1} x2={w - 1} y1={y(c[0]!)} y2={y(c[0]!)} stroke="currentColor" stroke-width={1} stroke-dasharray="2 2" opacity={0.45} />
            <path d={d} fill="none" stroke="currentColor" stroke-width={1.5} stroke-linejoin="round" stroke-linecap="round" />
            <circle cx={x(c.length - 1)} cy={y(last)} r={2.6} fill="currentColor" />
          </svg>
        );
      })()}
    </Show>
  );
}

/** The Columns menu: the row icon, the common columns, more market data, and the derivatives fetched row by row. */
function FieldPicker(props: { prefs: Prefs; onChange(p: Prefs): void; width: number; spot: boolean; icon: IconMode; onIcon(m: IconMode): void }) {
  const chip = (f: Field) => {
    const on = () => shown(props.prefs, f);
    const why = () => hiddenWhy(props.prefs, f, props.width, props.spot);
    return (
      <button
        type="button"
        role="menuitemcheckbox"
        aria-checked={on()}
        class="mkl-chip"
        data-hidden={why() || undefined}
        title={why() === 'narrow' ? tl('Widen the panel to show this column') : why() === 'spot' ? tl('Spot markets have no data for this field') : undefined}
        onClick={() => props.onChange({ ...props.prefs, [f]: !on() })}
      >
        <span class="mkl-box" aria-hidden="true">
          <Show when={on()}>
            <Icon name="check" size={12} />
          </Show>
        </span>
        <span class="mkl-chip-name">{tl(FIELD[f])}</span>
        <Show when={why()}>
          <i class="mkl-why">{why() === 'narrow' ? tl('Too narrow') : tl('Spot')}</i>
        </Show>
      </button>
    );
  };
  const n = () => room(props.width);
  return (
    <div class="mkl-picker">
      <div class="mkl-picker-head">
        <b>{tl('Columns')}</b>
        <button type="button" class="mkl-reset" disabled={!changed(props.prefs)} onClick={() => props.onChange({})}>
          {tl('Restore defaults')}
        </button>
      </div>
      <div class="mkl-iconpick">
        <div class="mkl-iconcap">{tl('Icon')}</div>
        <div class="mkl-iconopts" role="radiogroup" aria-label={tl('Icon')}>
          <For each={ICON_MODES}>
            {(m) => (
              <button type="button" role="radio" aria-checked={m.id === props.icon} class="mkl-iconopt" onClick={() => props.onIcon(m.id)}>
                <span class="mkl-preview" data-badged={m.id === 'coin-ex' || m.id === 'ex-coin' || undefined}>
                  <span class={m.id === 'ex' || m.id === 'ex-coin' ? 'pv-ex' : 'pv-coin'} />
                  <Show when={m.id === 'coin-ex' || m.id === 'ex-coin'}>
                    <span class="pv-badge">
                      <span class={m.id === 'coin-ex' ? 'pv-ex' : 'pv-coin'} />
                    </span>
                  </Show>
                </span>
                <span class="mkl-iconname">{tl(m.label)}</span>
              </button>
            )}
          </For>
        </div>
      </div>
      <div class="mkl-lab">{tl('Common')}</div>
      <div class="mkl-grid">
        <For each={COMMON}>{chip}</For>
      </div>
      <div class="mkl-lab">{tl('More market data')}</div>
      <div class="mkl-grid">
        <For each={MORE}>{chip}</For>
      </div>
      <div class="mkl-lab">
        {tl('Derivatives')}
        <span>{tl('Fetched per row, for the rows on screen only')}</span>
      </div>
      <div class="mkl-grid">
        <For each={DERIVED}>{chip}</For>
      </div>
      <div class="mkl-foot">{n() ? tlf('This width fits {0} columns after Last and 24h; widen the panel for more.', n()) : tl('Only Last and 24h fit at this width; widen the panel for more.')}</div>
    </div>
  );
}
