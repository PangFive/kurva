/**
 * The order of the symbol picker's list: what a query matches, how much each
 * coin trades on every exchange, and the day's movers. Kept apart from the
 * picker so it can be tested without a page.
 */
import type { Product } from './api';

export type Kind = 'all' | 'perp' | 'spot';
/** What a market follows: coins, or what the server's catalogue marks (`class`). */
export type Category = 'all' | 'crypto' | NonNullable<Product['class']>;
/** The picker's groups in order: everything, the coins, then the rest. */
export const CATEGORIES: { id: Category; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'crypto', label: 'Crypto' },
  { id: 'stock', label: 'Stocks' },
  { id: 'etf', label: 'ETFs' },
  { id: 'index', label: 'Indices' },
  { id: 'forex', label: 'Forex' },
  { id: 'commodity', label: 'Commodities' },
];
export const inCategory = (p: Product, c: Category): boolean => c === 'all' || (c === 'crypto' ? !p.class : p.class === c);
/** The list's order: the coins most traded, or the day's biggest moves up or down. */
export type Sort = 'popular' | 'gainers' | 'losers';
/** A mover that trades less than this a day is noise, not news. */
const MOVER_MIN_USD = 1_000_000;

export const DOLLARS = new Set(['USDT', 'USDC', 'USD', 'FDUSD', 'BUSD']);
/** Coins pegged to a currency: USDC/USDT trades billions and is no chart to browse — it is found when typed. */
const STABLE = new Set([...DOLLARS, 'TUSD', 'DAI', 'USDE', 'USDS', 'USD1', 'PYUSD', 'RLUSD', 'USDP', 'BFUSD', 'XUSD', 'EUR', 'EURI', 'EURC']);

/**
 * What an index perpetual is also called: trade.xyz's SP500 is the S&P 500,
 * its XYZ100 the Nasdaq-100. Found after a market spelled so: SPX is first the
 * coin SPX6900.
 */
const ALIASES: Record<string, string> = { SPX: 'SP500', US500: 'SP500', SPX500: 'SP500', NASDAQ: 'XYZ100', NDX: 'XYZ100', NAS100: 'XYZ100', US100: 'XYZ100', NQ: 'XYZ100', ES: 'SP500' };

/** TradingView's prefixes that name no exchange of ours: `CRYPTOCAP:TOTAL2`, `TVC:VIX`. */
const PREFIXES = new Set(['CRYPTO', 'INDEX', 'CRYPTOCAP', 'TVC', 'CBOE', 'SP', 'NASDAQ']);

/** A coin under every name it trades as: Binance's 1000SHIB is Bybit's SHIB1000. */
const coinOf = (base: string): string => base.replace(/^1(?:000)+(?=[A-Z])/, '').replace(/(?<=[A-Z])1(?:000)+$/, '');

/** Each coin's dollar turnover a day, every exchange and kind together — how much it is traded, not where. */
export function popularity(products: readonly Product[]): Map<string, number> {
  const out = new Map<string, number>();
  for (const p of products) {
    if (!DOLLARS.has(p.quote) || !p.quoteVolume24h) continue;
    const coin = coinOf(p.base);
    out.set(coin, (out.get(coin) ?? 0) + p.quoteVolume24h);
  }
  return out;
}

/** What one line of the list stands for: a coin, or a pair of currencies (EUR/USD and EUR/GBP are two). */
const lineOf = (p: Product): string => (p.class === 'forex' ? (p.base.length === 6 ? p.base : p.base + (DOLLARS.has(p.quote) ? 'USD' : p.quote)) : coinOf(p.base));
/** A stablecoin, unless a currency pair is meant: EUR/USD is no stablecoin. */
const stable = (p: Product): boolean => p.class !== 'forex' && STABLE.has(coinOf(p.base));

/** One market a coin: its most traded dollar market, where it has one. */
function perCoin(list: Product[]): Product[] {
  const best = new Map<string, Product>();
  const weight = (p: Product) => (DOLLARS.has(p.quote) ? 1e15 : 0) + (p.quoteVolume24h ?? 0);
  for (const p of list) {
    const coin = lineOf(p);
    const held = best.get(coin);
    if (!held || weight(p) > weight(held)) best.set(coin, p);
  }
  return [...best.values()];
}

/**
 * Exact symbol, then base, then prefixes, then substrings; ties by how much the
 * coin trades everywhere, then by the market's own turnover — so "SO" is SOL
 * before SONIC, and BTC's most traded market leads its others. With nothing
 * typed, each coin shows once, the most traded first; or the day's movers.
 * Every match is returned: the picker draws them a page at a time.
 * Words like "bybit" or "perp" in the query filter instead of matching, and
 * TradingView's spelling works too: `BYBIT:XPLUSDT.P` is Bybit's perpetual.
 */
export function rank(
  products: readonly Product[],
  query: string,
  kindFilter: Kind,
  exchangeFilter: string | null,
  sort: Sort = 'popular',
  pop: Map<string, number> = new Map(),
  /** The exchanges a word of the query can name: `bybit btc`. */
  exchanges: readonly string[] = [],
  category: Category = 'all',
): Product[] {
  let exchange: string | null = exchangeFilter;
  let kind = kindFilter;
  const terms: string[] = [];
  for (let word of query.toUpperCase().split(/[\s/:-]+/).filter(Boolean)) {
    if (word.endsWith('.P')) {
      kind = 'perp';
      word = word.slice(0, -2);
    }
    if (exchanges.includes(word.toLowerCase())) exchange = word.toLowerCase();
    else if (word === 'PERP' || word === 'SPOT') kind = word.toLowerCase() as Kind;
    // TradingView's prefixes name no exchange of ours — unless it is the whole query.
    else if (!PREFIXES.has(word) || query.trim().toUpperCase() === word) terms.push(word.replace(/\./g, '_').replace(/[^A-Z0-9_]/g, ''));
  }
  const needle = terms.join('');
  const alias = ALIASES[needle];
  const scored: [number, number, Product][] = [];
  for (const p of products) {
    if (kind !== 'all' && p.kind !== kind) continue;
    if (exchange && !p.venue.startsWith(exchange)) continue;
    if (!inCategory(p, category)) continue;
    let score = 1;
    if (needle) {
      if (p.symbol === needle) score = 100;
      else if (p.base === needle) score = 90;
      else if (alias && p.base === alias) score = 80;
      else if (p.symbol.startsWith(needle)) score = 70;
      else if (p.base.startsWith(needle)) score = 60;
      else if (p.symbol.includes(needle)) score = 30;
      else if (p.name && terms.length > 0) {
        const nameUpper = p.name.toUpperCase();
        if (terms.every((t) => nameUpper.includes(t))) score = 20;
        else continue;
      } else continue;
    }
    // Turnover is counted in the quote: a BTC/IDR market's runs to trillions
    // of rupiah, so among equals a dollar-quoted market comes first.
    scored.push([score + (DOLLARS.has(p.quote) ? 0.5 : 0), p.quoteVolume24h ?? 0, p]);
  }
  if (sort !== 'popular') {
    const movers = perCoin(scored.map((s) => s[2]).filter((p) => DOLLARS.has(p.quote) && !stable(p) && (p.quoteVolume24h ?? 0) >= MOVER_MIN_USD && p.changePct !== null));
    const way = sort === 'gainers' ? -1 : 1;
    return movers.sort((a, b) => way * (a.changePct! - b.changePct!));
  }
  const coinPop = (p: Product) => pop.get(coinOf(p.base)) ?? 0;
  if (!needle) {
    // Coins show once each, the busiest market; the other groups are short
    // enough to list every exchange's, a name's markets together.
    const listed = scored.map((s) => s[2]).filter((p) => !stable(p));
    return (category === 'all' || category === 'crypto' ? perCoin(listed) : listed)
      .sort((a, b) => coinPop(b) - coinPop(a) || (b.quoteVolume24h ?? 0) - (a.quoteVolume24h ?? 0));
  }
  scored.sort((a, b) => b[0] - a[0] || coinPop(b[2]) - coinPop(a[2]) || b[1] - a[1]);
  return scored.map((s) => s[2]);
}
