/**
 * Order-flow and crypto-derivatives guards for Indonesia Stock Exchange (`idx:`)
 * markets. TradingView provides OHLCV bars and quotes for IDX equities/indices
 * without tick-by-tick trade aggressor sides, L2 order books, open interest,
 * or liquidations. Candles, VPVR, and price/volume indicators work normally;
 * order-flow-only studies are kept inert with no errors or spinning loaders.
 */
import { parseMarket } from '../lib/markets';

/** Study token prefixes that require tick order-flow, L2 book, or crypto derivatives. */
export const IDX_UNSUPPORTED_STUDIES: ReadonlySet<string> = new Set([
  'cvd',
  'futcvd',
  'spotcvd',
  'bookheat',
  'liqheat',
  'bigtraders',
  'volbubbles',
  'oi',
  'oidelta',
  'oium',
  'oicm',
  'oiagg',
  'cmebtcoi',
  'cmeethoi',
  'oimc',
  'grayscaleoi',
  'liq',
  'liqcoin',
  'liqum',
  'liqcm',
  'flow',
  'taker',
  'takerqty',
  'takercount',
  'aggfuttaker',
  'aggspottaker',
  'aggfutvol',
  'aggspotvol',
  'obdepth',
  'obdepthdelta',
  'obdepthratio',
  'aggspotdepth',
  'aggspotdepthdelta',
  'aggspotdepthratio',
  'aggfutdepth',
  'aggfutdepthdelta',
  'aggfutdepthratio',
  'funding',
  'pfr',
  'avgfr',
  'ls',
  'lsacc',
  'lstoppos',
  'lstopacc',
  'netlong',
  'netshort',
  'whale1',
  'whale2',
  'whale3',
  'whale4',
  'premium',
  'futspot',
  'indexprice',
  'basis',
  'marketcap',
  'premiumidx',
  'marginrate',
  'gex',
  'fng',
]);

const STUDY_LABELS: Record<string, string> = {
  cvd: 'CVD',
  futcvd: 'Futures CVD',
  spotcvd: 'Spot CVD',
  bookheat: 'Liquidity Heatmap',
  liqheat: 'Liquidation Heatmap',
  bigtraders: 'Big traders',
  volbubbles: 'Volume Bubble Delta',
  oi: 'Open Interest',
  oidelta: 'OI Delta',
  liq: 'Liquidations',
  funding: 'Funding Rate',
  gex: 'Options GEX',
  flow: 'Taker Flow',
};

export function isIdxMarket(market: string): boolean {
  return parseMarket(market)?.venue === 'idx';
}

export function isUnsupportedOnIdx(token: string): boolean {
  const kind = token.trim().split(':')[0]?.toLowerCase() ?? '';
  return kind !== '' && IDX_UNSUPPORTED_STUDIES.has(kind);
}

/** Filters out order-flow-only study tokens for an `idx:` market. */
export function filterIdxStudies(studies: string): string {
  return studies
    .split(',')
    .map((s) => s.trim())
    .filter((s) => s !== '' && !isUnsupportedOnIdx(s))
    .join(',');
}

/** Returns any active order-flow-only study tokens on an `idx:` chart for legend notices. */
export function unsupportedIdxStudies(studies: string): { id: string; label: string }[] {
  const out: { id: string; label: string }[] = [];
  for (const raw of studies.split(',')) {
    const id = raw.trim();
    if (!id || !isUnsupportedOnIdx(id)) continue;
    const kind = id.split(':')[0]!.toLowerCase();
    out.push({ id, label: STUDY_LABELS[kind] ?? kind.toUpperCase() });
  }
  return out;
}
