/**
 * The indicators as a reader meets them: what each is called, where the picker
 * files it, and how its settings ask for its inputs and styles. Loaded with the
 * picker and the settings dialog; the engine's own list (muara-core studies)
 * holds only what it computes with.
 */
import { OI_VENUES } from '../engine/open-interest';
import type { StudyDefinition, StudyLine, StudyParam } from '../engine/protocol';
import { readStyles, type StudyStyles } from './study-style';

export const CATEGORIES = ['Frost Script', 'Trend and averages', 'VWAP', 'Momentum', 'Volatility', 'Levels and structure', 'Flow and positioning', 'Time and cycles', 'Built in'] as const;
export type Category = (typeof CATEGORIES)[number];

interface Described {
  name: string;
  about: string;
  category: Category;
  /** What else a reader might type to find it. */
  keywords: string;
}

const STUDIES: Record<string, Described> = {
  ema: { name: 'Exponential Moving Average', category: 'Trend and averages', keywords: 'ma moving', about: 'Average close, weighted towards recent bars.' },
  sma: { name: 'Simple Moving Average', category: 'Trend and averages', keywords: 'ma moving', about: 'Plain average of the last N closes: every bar in the window counts the same.' },
  ichimoku: { name: 'Ichimoku Cloud', category: 'Trend and averages', keywords: 'kumo tenkan kijun senkou chikou', about: 'Conversion and base lines at the bar, a cloud between two spans carried ahead of it, and price carried behind it.' },
  vwap: { name: 'Volume Weighted Average Price', category: 'VWAP', keywords: 'session bands deviation value area vah val anchored monthly', about: 'Average price paid since the session, week, month, quarter or year opened, each trade weighted by its size. The first band is the value area, about two thirds of the volume, and last period’s VWAP and value area are labelled at the right. Sessions are UTC days.' },
  vwaplevels: { name: 'VWAP Levels', category: 'VWAP', keywords: 'levels only labels vah val value area weekly monthly quarterly yearly previous pwvah pmval', about: 'The VWAP and value area of the week, month, quarter and year, and of the last of each, as labels at the right edge with no lines: pmVAH is last month’s value area high. Worked out from hourly bars for the day, week and month and daily bars for the quarter and year, so a minute chart has the year’s too.' },
  avwap: { name: 'Anchored VWAP (S/W/M/Y)', category: 'VWAP', keywords: 'multi session weekly monthly yearly', about: 'Volume-weighted average price since the session, week, month and year opened. The session line is drawn on intraday charts only.' },
  rsi: { name: 'Relative Strength Index', category: 'Momentum', keywords: 'oscillator overbought oversold', about: 'Momentum bounded 0–100. Wilder smoothing.' },
  stochrsi: { name: 'Stochastic RSI', category: 'Momentum', keywords: 'oscillator overbought oversold', about: 'Where RSI sits inside its own recent range. Turns earlier than RSI, and whipsaws more.' },
  macd: { name: 'MACD', category: 'Momentum', keywords: 'moving average convergence divergence histogram oscillator', about: 'The gap between two EMAs, and an EMA of that gap. The histogram is the difference between them.' },
  bb: { name: 'Bollinger Bands', category: 'Volatility', keywords: 'deviation squeeze', about: 'An SMA with a band at N standard deviations, shaded between them. Narrow bands mark the quiet before an expansion.' },
  keltner: { name: 'Keltner Channels', category: 'Volatility', keywords: 'kc atr bands channel squeeze', about: 'An EMA with a band at a multiple of ATR, shaded between them. Smoother than Bollinger Bands, as it follows range rather than closes.' },
  atr: { name: 'Average True Range', category: 'Volatility', keywords: 'stop distance', about: 'Average range of a bar, in the instrument’s own price units. A stop distance, not a direction.' },
  garchbands: { name: 'GARCH Volatility Bands', category: 'Volatility', keywords: 'garch volatility clustering bands stop loss position sizing risk regime ewma mle shock', about: 'Forecast ±kσ price envelope from GARCH(1,1) volatility clustering (σ² = ω + α·ε² + β·σ²), with shock breakout markers, regime tag, and dynamic stop/position sizing readout.' },
  garchvol: { name: 'GARCH Volatility', category: 'Volatility', keywords: 'garch volatility clustering sigma normal half-life shock regime risk position sizing ewma mle', about: 'Conditional 1-step-ahead volatility σ (%) from GARCH(1,1), long-run normal σ∞, |r| shock bars, half-life, regime classifier, and risk-based position sizing.' },
  keylevels: { name: 'Historical Key Levels', category: 'Levels and structure', keywords: 'weekly monthly yearly open monday high low', about: 'Weekly, monthly and yearly opens plus Monday’s high and low: the prices the week is measured against.' },
  vpvr: { name: 'Volume Profile, Visible Range', category: 'Levels and structure', keywords: 'vp vrvp vpvr poc value area vah val', about: 'Volume by price over the bars on screen, split by whether each bar closed up or down, with its point of control and value area. It redraws as you scroll. Each bar’s volume is spread evenly over its range, so the levels are zones.' },
  swingmap: { name: 'Range Swing Structure Map', category: 'Levels and structure', keywords: 'pivot zigzag hh hl lh ll market structure', about: 'Zigzag of confirmed pivots tagged HH/HL/LH/LL, with each leg’s move and duration, and the averages across the window.' },
  flow: { name: 'Net Taker Flow Marks', category: 'Flow and positioning', keywords: 'delta orderflow buyers sellers', about: 'Minutes whose net taker flow ran hard one way, marked where they traded, the dot larger the harder it ran. What counts as hard is the size set per market in the Flow panel, and the server keeps two days of them.' },
  volumedelta: { name: 'Volume Delta', category: 'Flow and positioning', keywords: 'cvd cumulative taker buyers sellers orderflow', about: 'What market buyers took less what market sellers did, in coins, bar by bar or added up. Read from the exchange’s own taker buys, as Binance reports them. A bar without them shows no delta.' },
  cvd: { name: 'Cumulative Volume Delta', category: 'Flow and positioning', keywords: 'cvd delta cumulative taker buyers sellers orderflow divergence', about: 'What market buyers took less what market sellers did, added up bar by bar in a pane of its own, as a line or as candles of each bar’s move. It can start again from zero each session, week, month, quarter or year, and carry an EMA of itself. Read from the exchange’s own taker buys, as Binance reports them. A bar without them shows no delta.' },
  oi: { name: 'Aggregated Open Interest', category: 'Flow and positioning', keywords: 'oi positioning derivatives perpetuals', about: 'Open interest summed across Binance, Bybit, OKX, Deribit and Hyperliquid perpetuals, stablecoin- and coin-margined. Recorded by the Muara server.' },
  liqheat: { name: 'Liquidation Heatmap', category: 'Flow and positioning', keywords: 'liq heatmap clusters aurora lava afterglow', about: 'Leveraged liquidation pools predicted across price levels over time, shaded behind candles with dynamic wall filtering and edge density profile.' },
  bookheat: { name: 'Liquidity Heatmap (Order Book)', category: 'Flow and positioning', keywords: 'resting book orders depth heatmap', about: 'Historical resting order book liquidity walls over time behind candles, with cumulative right-edge profile and Alt+D inspect matrix.' },
  optheat: { name: 'Options Heatmap', category: 'Flow and positioning', keywords: 'options gex vex dex charm vanna oi iv gamma exposure heatmap nodes flip', about: 'Strike-level options exposure heatmap (Net GEX, VEX, DEX, Charm, Vanna, OI, IV) with Volumetric bands, key Nodes, and Zero/Flip line.' },
  gex: { name: 'GEX Levels (Gamma Exposure)', category: 'Levels and structure', keywords: 'gex gamma flip call wall put wall derive deribit options', about: 'Options dealer Call Walls, Put Walls and Gamma Flip solved from Derive and Deribit options open interest and gamma.' },
  bigtraders: { name: 'Big traders', category: 'Flow and positioning', keywords: 'big trades large trades whale bubbles volume bubbles aggressive orders prints tape zones support resistance', about: 'Each large aggressive trade marked where it printed: a buyer’s in the buy colour, a seller’s in the sell colour, the mark larger and stronger the more the trade weighs against the mean of the large trades so far plus a number of standard deviations. Zones can be left where they traded, held until price trades back through. Live, the trades are every fill of the market off the exchange’s own stream in this browser, those of one taker order joined as the reference joins them; before the chart opened (as far back as History sets) and where the stream dropped a while, they are the large-trade feed’s (about $1M and over for BTC). Nothing is recorded. The minimum and maximum filters are in coins.' },
  volbubbles: { name: 'Volume Bubble Delta', category: 'Flow and positioning', keywords: 'volume bubbles delta price bin footprint pie buyers sellers absorption large', about: 'A bubble on each price bin of each bar that traded enough, from the footprint. In Delta mode a bin shows when its delta reaches the threshold share of the largest absolute delta in the scaling window, drawn as a pie of its bought and sold shares; in Volume mode when its volume reaches the threshold share of the largest volume. Either way a bubble is as large as the square root of its volume over the largest, the largest drawn at the bubble size in pixels. Only prices on screen count toward the largest.' },
  sessiontpo: { name: 'Session TPO Profile', category: 'Levels and structure', keywords: 'tpo market profile session day week month value area point of control poc volume profile delta blocks', about: 'A block profile for each session (a UTC day, week or month) from its first bar to the right, with the session volume or delta profile to the left, and the value area and point of control ruled across. The volume side reads the footprint where the chart holds one for the whole session, and is estimated from the bars where it does not.' },
  funding: { name: 'Funding Rate', category: 'Flow and positioning', keywords: 'funding perpetual', about: 'Historical perpetual funding rate in percent per settlement interval.' },
  liq: { name: 'Liquidations History', category: 'Flow and positioning', keywords: 'long short liquidations', about: 'Short liquidations above zero and long liquidations below zero, per bar in USD.' },
  taker: { name: 'Taker Buy/Sell Value', category: 'Flow and positioning', keywords: 'taker flow net delta usd', about: 'Net aggressive taker buy minus sell dollar volume per bar.' },
  ls: { name: 'Long/Short Ratio', category: 'Flow and positioning', keywords: 'ls ratio sentiment accounts', about: 'Aggregated long/short account ratio across derivatives venues.' },
  fng: { name: 'Crypto Fear & Greed Index', category: 'Flow and positioning', keywords: 'sentiment fear greed', about: 'Market sentiment index bounded 0–100.' },
  premium: { name: 'Coinbase Premium Index', category: 'Flow and positioning', keywords: 'coinbase spot premium', about: 'Price spread between Coinbase USD spot and Binance USDT.' },
  futspot: { name: 'Futures / Spot Volume Ratio', category: 'Flow and positioning', keywords: 'futures spot volume compare', about: 'Ratio of aggregated perpetual futures volume against spot market volume.' },
  futcvd: { name: 'Aggregated Futures CVD', category: 'Flow and positioning', keywords: 'futures cvd aggregated', about: 'Cumulative volume delta summed across 11 major derivatives exchanges.' },
  spotcvd: { name: 'Aggregated Spot CVD', category: 'Flow and positioning', keywords: 'spot cvd aggregated coinbase binance okx', about: 'Cumulative volume delta summed across major spot exchanges.' },
  obdepth: { name: 'Order Book Depth (1%)', category: 'Flow and positioning', keywords: 'order book depth bid ask hundredth liquidity', about: 'Resting bid and ask depth within 1% of mid price.' },
  obdepthdelta: { name: 'Order Book Depth Delta', category: 'Flow and positioning', keywords: 'order book depth delta imbalance', about: 'Net bid minus ask depth within 1% of mid price.' },
  obdepthratio: { name: 'Order Book Depth Ratio', category: 'Flow and positioning', keywords: 'order book depth ratio', about: 'Ratio of resting bid depth to ask depth within 1%.' },
  takerqty: { name: 'Active Buy/Sell Volume', category: 'Flow and positioning', keywords: 'active taker buy sell volume quantity coins', about: 'Net aggressive taker buy minus sell quantity in coins per bar.' },
  takercount: { name: 'Active Buy/Sell Trades', category: 'Flow and positioning', keywords: 'active taker buy sell trades count', about: 'Net aggressive taker buy minus sell trade count per bar.' },
  aggfuttaker: { name: 'Aggregated Futures Taker Delta', category: 'Flow and positioning', keywords: 'aggregated futures taker buy sell volume usd', about: 'Net taker buy minus sell USD volume across major futures venues.' },
  aggspottaker: { name: 'Aggregated Spot Taker Delta', category: 'Flow and positioning', keywords: 'aggregated spot taker buy sell volume usd', about: 'Net taker buy minus sell USD volume across major spot venues.' },
  aggfutvol: { name: 'Aggregated Futures Volume', category: 'Flow and positioning', keywords: 'aggregated futures volume total usd', about: 'Total taker USD volume across major derivatives venues.' },
  aggspotvol: { name: 'Aggregated Spot Volume', category: 'Flow and positioning', keywords: 'aggregated spot volume total usd', about: 'Total taker USD volume across major spot venues.' },
  aggspotdepth: { name: 'Aggregated Spot Bid & Ask', category: 'Flow and positioning', keywords: 'aggregated spot bid ask depth', about: 'Aggregated resting spot bid and ask depth within 1%.' },
  aggspotdepthdelta: { name: 'Aggregated Spot Depth Delta', category: 'Flow and positioning', keywords: 'aggregated spot depth delta', about: 'Net aggregated spot bid minus ask depth within 1%.' },
  aggspotdepthratio: { name: 'Aggregated Spot Depth Ratio', category: 'Flow and positioning', keywords: 'aggregated spot depth ratio', about: 'Ratio of aggregated spot bid depth to ask depth.' },
  aggfutdepth: { name: 'Aggregated Futures Bid & Ask', category: 'Flow and positioning', keywords: 'aggregated futures bid ask depth', about: 'Aggregated resting futures bid and ask depth within 1%.' },
  aggfutdepthdelta: { name: 'Aggregated Futures Depth Delta', category: 'Flow and positioning', keywords: 'aggregated futures depth delta', about: 'Net aggregated futures bid minus ask depth within 1%.' },
  aggfutdepthratio: { name: 'Aggregated Futures Depth Ratio', category: 'Flow and positioning', keywords: 'aggregated futures depth ratio', about: 'Ratio of aggregated futures bid depth to ask depth.' },
  whale1: { name: 'Whale Activity 1', category: 'Flow and positioning', keywords: 'whale index 1 large flow', about: 'Large-account net directional flow index (tier 1).' },
  whale2: { name: 'Whale Activity 2', category: 'Flow and positioning', keywords: 'whale index 2 large flow', about: 'Large-account net directional flow index (tier 2).' },
  whale3: { name: 'Whale Activity 3', category: 'Flow and positioning', keywords: 'whale index 3 large flow', about: 'Large-account net directional flow index (tier 3).' },
  whale4: { name: 'Whale Activity 4', category: 'Flow and positioning', keywords: 'whale index 4 large flow', about: 'Large-account net directional flow index (tier 4).' },
  oidelta: { name: 'Open Interest Delta', category: 'Flow and positioning', keywords: 'oi delta open interest change', about: 'Net change in open interest per bar.' },
  oium: { name: 'USDT-M Aggregated OI', category: 'Flow and positioning', keywords: 'usdt open interest aggregated', about: 'Aggregated USDT-margined perpetual open interest.' },
  oicm: { name: 'Coin-M Aggregated OI', category: 'Flow and positioning', keywords: 'coin open interest aggregated', about: 'Aggregated coin-margined perpetual open interest.' },
  oiagg: { name: 'Coin Aggregated OI', category: 'Flow and positioning', keywords: 'coin aggregated open interest', about: 'Total coin-denominated aggregated open interest across venues.' },
  cmebtcoi: { name: 'CME BTC Futures OI', category: 'Flow and positioning', keywords: 'cme btc open interest institutional', about: 'CME Bitcoin futures open interest.' },
  cmeethoi: { name: 'CME ETH Futures OI', category: 'Flow and positioning', keywords: 'cme eth open interest institutional', about: 'CME Ethereum futures open interest.' },
  oimc: { name: 'OI / Market Cap Ratio', category: 'Flow and positioning', keywords: 'oi market cap ratio leverage', about: 'Ratio of open interest to coin market capitalization.' },
  pfr: { name: 'Predicted Funding Rate', category: 'Flow and positioning', keywords: 'predicted funding rate perpetual', about: 'Estimated next settlement perpetual funding rate (%).' },
  avgfr: { name: 'OI-Weighted Funding Rate', category: 'Flow and positioning', keywords: 'oi weighted funding rate', about: 'Open-interest weighted average funding rate across venues (%).' },
  lsacc: { name: 'Long/Short Account Ratio', category: 'Flow and positioning', keywords: 'long short account ratio', about: 'Ratio of net long to short trader accounts.' },
  lstoppos: { name: 'Top Trader Position Ratio', category: 'Flow and positioning', keywords: 'top trader position ratio whales', about: 'Long/short position ratio among top traders.' },
  lstopacc: { name: 'Top Trader Account Ratio', category: 'Flow and positioning', keywords: 'top trader account ratio whales', about: 'Long/short account ratio among top traders.' },
  netlong: { name: 'Net Long Positions', category: 'Flow and positioning', keywords: 'net long positions flow', about: 'Cumulative net long positioning delta.' },
  netshort: { name: 'Net Short Positions', category: 'Flow and positioning', keywords: 'net short positions flow', about: 'Cumulative net short positioning delta.' },
  liqcoin: { name: 'Coin Liquidations', category: 'Flow and positioning', keywords: 'coin liquidations aggregated', about: 'Aggregated long and short liquidations for the coin.' },
  liqum: { name: 'USDT-M Aggregated Liquidations', category: 'Flow and positioning', keywords: 'usdt liquidations aggregated', about: 'Aggregated USDT-margined futures liquidations.' },
  liqcm: { name: 'Coin-M Aggregated Liquidations', category: 'Flow and positioning', keywords: 'coin liquidations aggregated', about: 'Aggregated coin-margined futures liquidations.' },
  indexprice: { name: 'Index Price', category: 'Flow and positioning', keywords: 'spot index price benchmark', about: 'Composite spot index price across major exchanges.' },
  basis: { name: 'Basis (Futures - Spot)', category: 'Flow and positioning', keywords: 'basis spread futures spot', about: 'Price spread between perpetual futures and spot index.' },
  marketcap: { name: 'Market Cap', category: 'Flow and positioning', keywords: 'market cap circulating capitalization', about: 'Historical circulating market capitalization.' },
  premiumidx: { name: 'Premium Index', category: 'Flow and positioning', keywords: 'premium index perpetual', about: 'Perpetual contract premium index relative to spot.' },
  marginrate: { name: 'Borrow Yearly Interest Rate', category: 'Flow and positioning', keywords: 'margin borrow interest rate apr', about: 'Annualized margin borrow interest rate (%).' },
  grayscaleoi: { name: 'Grayscale Holdings', category: 'Flow and positioning', keywords: 'grayscale trust holdings', about: 'Historical Grayscale trust holdings.' },
  sessions: { name: 'Trading Sessions', category: 'Time and cycles', keywords: 'asia london new york ny killzone range', about: 'Each day’s Asia, London and New York sessions boxed from high to low, with London and New York following their summer time. Needs bars of an hour or less.' },
  moon: { name: 'Moon Phases', category: 'Time and cycles', keywords: 'full new lunar', about: 'A disc over the bar a full moon falls in, a ring under the bar a new moon does.' },
};

/** One number an owner takes, kept in its styles rather than in its id. */
export interface NumberInput {
  /** Whose it is, where not the study's or layer's own: RSI's guides are the pane's. */
  owner?: string;
  key: string;
  label: string;
  default: number;
  min: number;
  max: number;
  step?: number;
  hint?: string;
}

/** One row of the Style tab. */
export interface StylePlot {
  owner?: string;
  key: string;
  label: string;
  /** The colour it draws in unless changed: a theme entry's and an opacity, or its own. */
  theme?: string;
  alpha?: string;
  color?: string;
  width?: number;
  /** Shows or hides, and has nothing else to set. */
  onlyToggle?: boolean;
  noToggle?: boolean;
  noWidth?: boolean;
  /** Under a row with a box to tick, and lined up with it. */
  indent?: boolean;
  /** Has a width but no choice of pattern: drawn one way only. */
  noPattern?: boolean;
  /** Its pattern unless changed: `0` solid, `1` dashed, `2` dotted. */
  pattern?: string;
}

export interface LayerDef extends Described {
  id: string;
  short: string;
  /** Drawn with the candles, so not on a chart of TPO profiles. */
  candles: boolean;
  inputs: readonly NumberInput[];
  plots: readonly StylePlot[];
}

export const LAYER_DEFS: readonly LayerDef[] = [
  {
    id: 'ribbon',
    name: 'EMA ribbon',
    short: 'EMA 12/25',
    category: 'Built in',
    keywords: 'cloud moving average ma cross bull bear trend',
    about: 'The band between a fast and a slow EMA, coloured by which is on top, with a mark where they cross.',
    candles: true,
    inputs: [
      { key: 'fast', label: 'Fast length', default: 12, min: 2, max: 1000 },
      { key: 'slow', label: 'Slow length', default: 25, min: 2, max: 1000 },
    ],
    plots: [
      { key: 'bull', label: 'Fast above slow', theme: 'ribbonFast', alpha: '33', noWidth: true },
      { key: 'bear', label: 'Fast below slow', theme: 'ribbonSlow', alpha: '33', noWidth: true },
      { key: 'marks', label: 'Cross marks', onlyToggle: true },
    ],
  },
  {
    id: 'volume',
    name: 'Volume',
    short: 'Vol',
    category: 'Built in',
    keywords: 'bars',
    about: 'Each bar’s volume along the foot of the price pane, against the busiest bar on screen.',
    candles: true,
    inputs: [{ key: 'height', label: 'Height, % of pane', default: 18, min: 5, max: 60 }],
    plots: [
      { key: 'up', label: 'Up bars', theme: 'bull', alpha: '40', noToggle: true, noWidth: true },
      { key: 'down', label: 'Down bars', theme: 'bear', alpha: '40', noToggle: true, noWidth: true },
    ],
  },
  {
    id: 'liquidations',
    name: 'Liquidations',
    short: 'Liqs',
    category: 'Built in',
    keywords: 'feed long short forced',
    about: 'Positions force-closed in this market, as they happen, stacked in the corner of the price pane.',
    candles: false,
    inputs: [{ key: 'min', label: 'Smallest shown, USD', default: 0, min: 0, max: 1_000_000_000, step: 1000 }],
    plots: [
      { key: 'long', label: 'Longs closed out', theme: 'bear', noToggle: true, noWidth: true },
      { key: 'short', label: 'Shorts closed out', theme: 'bull', noToggle: true, noWidth: true },
    ],
  },
];

export type StudySource = 'coinglass' | 'deepcharts' | 'mmt' | 'derivativesmonkey' | 'muara';

export const STUDY_SOURCE_LABELS: Record<StudySource, { short: string; full: string }> = {
  coinglass: { short: 'Aggregated', full: 'Aggregated market data' },
  deepcharts: { short: 'Big trades', full: 'Big trades (live feed and large-trade history)' },
  mmt: { short: 'Bubbles', full: 'Volume bubbles' },
  derivativesmonkey: { short: 'GEX', full: 'GEX (Derive & Deribit Options)' },
  muara: { short: 'Muara', full: 'Muara Native Rust Engine' },
};

export const COINGLASS_STUDY_IDS: ReadonlySet<string> = new Set([
  // Heatmaps (2)
  'liqheat', 'bookheat',
  // Order Flow (22)
  'taker', 'takerqty', 'takercount', 'futcvd', 'spotcvd',
  'aggfuttaker', 'aggspottaker', 'aggfutvol', 'aggspotvol',
  'obdepth', 'obdepthdelta', 'obdepthratio',
  'aggspotdepth', 'aggspotdepthdelta', 'aggspotdepthratio',
  'aggfutdepth', 'aggfutdepthdelta', 'aggfutdepthratio',
  'whale1', 'whale2', 'whale3', 'whale4',
  // Open Interest (7)
  'oidelta', 'oium', 'oicm', 'oiagg', 'cmebtcoi', 'cmeethoi', 'oimc',
  // Funding Rate (3)
  'funding', 'pfr', 'avgfr',
  // Long/Short Ratio (6)
  'ls', 'lsacc', 'lstoppos', 'lstopacc', 'netlong', 'netshort',
  // Liquidations (4)
  'liq', 'liqcoin', 'liqum', 'liqcm',
  // Market (9)
  'fng', 'premium', 'futspot', 'indexprice', 'basis', 'marketcap', 'premiumidx', 'marginrate', 'grayscaleoi',
]);

export function studySourceOf(rawId: string): StudySource {
  const id = (rawId.split(':')[0] ?? rawId).trim();
  if (COINGLASS_STUDY_IDS.has(id)) return 'coinglass';
  if (id === 'bigtraders') return 'deepcharts';
  if (id === 'volbubbles') return 'mmt';
  if (id === 'gex') return 'derivativesmonkey';
  return 'muara';
}

export interface Entry extends Described {
  id: string;
  short: string;
  /** Where it draws, as the picker says it. */
  where: string;
  source: StudySource;
  def?: StudyDefinition;
  layer?: LayerDef;
}

/** The picker's list: what the engine computes, then what every chart has built in. */
export function entries(defs: readonly StudyDefinition[]): Entry[] {
  return [
    ...defs.map((def): Entry => {
      const own = STUDIES[def.kind] ?? { name: def.short, about: '', category: 'Built in' as const, keywords: '' };
      return { ...own, id: def.kind, short: def.short, where: def.group === 'price' ? 'on price' : 'own pane', source: studySourceOf(def.kind), def };
    }),
    ...LAYER_DEFS.map((layer): Entry => ({ ...layer, where: 'on price', source: 'muara', layer })),
  ];
}

/** The search: everything typed must appear, the closest matches first. */
export function searchEntries<T extends Pick<Entry, 'id' | 'name' | 'short' | 'keywords' | 'category'> & { source?: StudySource }>(list: readonly T[], query: string): T[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...list];
  const words = q.split(/\s+/);
  const rank = (e: T): number => {
    const [short, name] = [e.short.toLowerCase(), e.name.toLowerCase()];
    const src = e.source ? `${e.source} ${STUDY_SOURCE_LABELS[e.source].short.toLowerCase()} ${STUDY_SOURCE_LABELS[e.source].full.toLowerCase()}` : '';
    const text = `${name} ${short} ${e.id} ${e.keywords} ${e.category.toLowerCase()} ${src}`;
    if (!words.every((w) => text.includes(w))) return -1;
    if (short === q || e.id === q) return 0;
    if (short.startsWith(q) || name.startsWith(q)) return 1;
    return text.split(/[\s/()-]+/).some((w) => w.startsWith(q)) ? 2 : 3;
  };
  return list
    .map((e) => ({ e, r: rank(e) }))
    .filter((x) => x.r >= 0)
    .sort((a, b) => a.r - b.r)
    .map((x) => x.e);
}

/** The inputs a study gained after its first ones are written only where set, so the ids charts already hold still name it (`StudySpec::id` in muara-core). */
const WRITTEN: Record<string, number> = { vwap: 4, vpvr: 4, bookheat: 16, liqheat: 14, optheat: 13 };

/** A study's id with these inputs. */
export function studyId(def: Pick<StudyDefinition, 'kind' | 'params'>, values: readonly number[]): string {
  let n = values.length;
  const kept = WRITTEN[def.kind] ?? n;
  while (n > kept && values[n - 1] === def.params[n - 1]?.default) n -= 1;
  return [def.kind, ...values.slice(0, n)].join(':');
}

/** The id of a study as it is first added: its defaults, written as the engine names it. */
export const defaultId = (def: StudyDefinition): string => studyId(def, startingValues(def, null));

const ANOTHER_AVERAGE = [50, 200, 20, 100, 9, 21, 34, 55, 89, 144, 233];

/** One more of a study already on the chart: a study's identity is its parameters, so its first takes a value not yet there. Null where there is none to pick. */
export function anotherId(def: StudyDefinition, active: readonly string[], start = startingValues(def, null)): string | null {
  // A Frost Script: its first setting that can be otherwise is — a choice's next option, a tick box the other way, a number doubled.
  if (def.kind.startsWith('fx-')) {
    for (const [i, p] of def.params.entries()) {
      const v = start[i] ?? p.default;
      const tries = p.kind === 'choice' ? (p.options ?? []).map((_, k) => k) : p.kind === 'bool' ? [1 - v] : !p.kind || p.kind === 'number' ? [2, 3, 4, 5].map((k) => v * k) : [];
      for (const t of tries) {
        const id = studyId(def, start.map((x, j) => (j === i ? t : x)));
        if (t !== v && t >= p.min && t <= p.max && !active.includes(id)) return id;
      }
    }
    return null;
  }
  const first = def.params[0];
  if (!first || def.kind === 'oi' || def.kind === 'vpvr') return null;
  const rest = start.slice(1);
  const values = def.kind === 'vwap' ? [1, 2, 3] : def.kind === 'volumedelta' ? [0, 1] : def.kind === 'cvd' ? [0, 1, 2, 3, 5, 4] : def.kind === 'garchbands' || def.kind === 'garchvol' ? [0, 1, 2] : def.kind === 'ema' || def.kind === 'sma' ? ANOTHER_AVERAGE : [2, 3, 4, 5, 6, 7, 8].map((k) => first.default * k);
  for (const v of values) {
    const id = studyId(def, [v, ...rest]);
    if (v <= first.max && !active.includes(id)) return id;
  }
  return null;
}

/** A study's name as the picker lists it, from its id with or without parameters. */
export const studyTitle = (id: string): string => {
  const kind = id.split(':')[0] ?? id;
  return STUDIES[kind]?.name ?? kind;
};

/** What the picker writes for one on the chart: its parameters, or nothing where they would not say which. */
export function instanceLabel(id: string): string {
  const [kind, ...params] = id.split(':');
  // Multi-parameter studies and scripts run to too many numbers to list inline in the row.
  if (
    params.length === 0 ||
    params.length > 3 ||
    kind!.startsWith('fx-') ||
    [
      'vwap',
      'vwaplevels',
      'oi',
      'vpvr',
      'volumedelta',
      'cvd',
      'sessiontpo',
      'gex',
      'bookheat',
      'liqheat',
      'bigtraders',
      'volbubbles',
      'footprint',
      'keylevels',
      'rangefilter',
      'orderblocks',
      'fvg',
    ].includes(kind!)
  )
    return 'On chart';
  if (kind === 'vol') return params[0] && Number(params[0]) > 0 ? `MA ${params[0]}` : 'On chart';
  return params.join(' ');
}

// ---------------------------------------------------------------- inputs

export interface ParamUi {
  label: string;
  hint?: string;
  options?: readonly string[];
  /** The order to list `options` in, where their values cannot follow it. */
  order?: readonly number[];
  /** A band: on with this multiple, off at 0. */
  band?: number;
  /** 0 = automatic, > 0 = manual: renders a mode select plus a conditional number input when > 0. */
  autoManual?: {
    autoOption: string;
    manualOption: string;
    manualLabel: string;
    manualDefault: number;
    autoHint?: string;
  };
  /** One checkbox per bit, with these names. */
  bits?: readonly string[];
  /** A box to tick: 1 on, 0 off. */
  toggle?: boolean;
}

const OI_LABELS: Record<(typeof OI_VENUES)[number], string> = {
  'binance-usdt': 'Binance USDT Perp',
  'bybit-usdt': 'Bybit USDT Perp',
  'okx-usdt': 'OKX USDT Swap',
  'deribit-usd': 'Deribit USD Perp',
  'hyperliquid-usd': 'Hyperliquid USD Perp',
  'binance-usd': 'Binance USD Perp',
  'bybit-usd': 'Bybit USD Perp',
  'okx-usd': 'OKX USD Perp',
  'blofin-usdt': 'BloFin USDT Perp',
};

const PARAMS: Record<string, Record<string, ParamUi>> = {
  bb: { mult: { label: 'Multiplier', hint: 'Standard deviations from the average to each band' } },
  keltner: { mult: { label: 'Multiplier', hint: 'ATRs from the average to each band' }, atr: { label: 'ATR length' } },
  garchbands: {
    mode: { label: 'Estimation model', options: ['Auto (MLE)', 'EWMA (λ=0.94)', 'Manual (α, β)'], hint: 'Auto fits (ω, α, β) via Quasi-MLE on the chart’s bars; EWMA uses RiskMetrics λ=0.94; Manual uses your α and β with variance targeting' },
    mult: { label: 'Stop multiplier (k·σ)', hint: 'Width of the ±kσ forecast envelope and planned stop distance (e.g. 2σ)' },
    risk: { label: 'Risk per trade ($)', hint: 'Planned dollar loss at the k·σ stop; sizes the position inversely with volatility (N = R ÷ d)' },
    alpha: { label: 'Manual α (shock weight)', hint: 'Used in Manual mode: how strongly the latest squared shock lifts next-bar variance' },
    beta: { label: 'Manual β (memory)', hint: 'Used in Manual mode: how slowly volatility fades back to normal (α + β closer to 1 = longer memory)' },
    seasonality: { label: 'Intraday session normalization', toggle: true, hint: 'Adjusts for UTC hour-of-day volatility patterns on timeframes below 4h so regular session opens do not trigger false shocks' },
    shocks: { label: 'Shock breakout markers', toggle: true, hint: 'Marks bars whose |return| exceeded the k·σ forecast envelope' },
  },
  garchvol: {
    mode: { label: 'Estimation model', options: ['Auto (MLE)', 'EWMA (λ=0.94)', 'Manual (α, β)'], hint: 'Auto fits (ω, α, β) via Quasi-MLE on the chart’s bars; EWMA uses RiskMetrics λ=0.94; Manual uses your α and β with variance targeting' },
    mult: { label: 'Shock & stop threshold (k·σ)', hint: 'Highlights |r| bars above k·σ in red and computes planned stop distance d = k·σ' },
    risk: { label: 'Risk per trade ($)', hint: 'Planned dollar loss at the k·σ stop; computes notional and coin size (N = R ÷ d)' },
    alpha: { label: 'Manual α (shock weight)', hint: 'Used in Manual mode: reaction to the latest squared return shock' },
    beta: { label: 'Manual β (memory)', hint: 'Used in Manual mode: persistence carried from the previous bar’s variance' },
    seasonality: { label: 'Intraday session normalization', toggle: true, hint: 'Adjusts for UTC hour-of-day volatility patterns on timeframes below 4h' },
  },
  ichimoku: { conversion: { label: 'Conversion length' }, base: { label: 'Base length' }, span: { label: 'Leading span B length' }, shift: { label: 'Displacement', hint: 'How far the spans run ahead and price runs behind, counting the current bar: 26 moves them 25 bars' } },
  vpvr: {
    profileType: { label: 'Profile type', options: ['Volume', 'Bid / Ask', 'Delta', 'Delta + Total volume'] },
    style: { label: 'Visual style', options: ['Solid', 'Hollow', 'Line', 'Combined'] },
    envelope: { label: 'Smooth envelope', toggle: true, hint: 'Draws a smooth contour outline along the outer profile edge' },
    rowTicks: {
      label: 'Grouping',
      autoManual: {
        autoOption: 'Automatic (price)',
        manualOption: 'Manual (ticks)',
        manualLabel: 'Manual ticks',
        manualDefault: 100,
        autoHint: 'Sizes rows by price: about 0.045% of price per row (200 ticks on BTC near 46k, 3 ticks on SOL near 61).',
      },
    },
    va: { label: 'Value area, %' },
    width: { label: 'Width, % of pane' },
    side: { label: 'Side', options: ['Auto', 'Left', 'Right'], hint: 'Auto anchors to the right and moves to the left automatically when the orderbook heatmap profile is active' },
    source: { label: 'Volume source', options: ['Footprint (fallback candles)', 'Candles only'] },
    vwap: { label: 'Visible VWAP', toggle: true, hint: 'Developing VWAP across the visible bars on screen' },
    labels: { label: 'Level labels', toggle: true, hint: 'Show POC, VAH, and VAL tags next to the profile' },
    lineReach: { label: 'Level lines', options: ['Profile only', 'Full chart', 'Off'], hint: 'Keep POC / VAH / VAL lines inside the profile width or extend them across the full chart' },
  },
  volumedelta: { view: { label: 'View', options: ['Each bar', 'Cumulative'] } },
  cvd: {
    reset: { label: 'Reset', options: ['None', 'Session', 'Week', 'Month', 'Year', 'Quarter'], order: [0, 1, 2, 3, 5, 4], hint: 'Where the sum starts again from zero, as the VWAP’s anchor does. A session is a UTC day' },
    view: { label: 'Display', options: ['Line', 'Candles'], hint: 'A line through each bar’s sum, or a candle from the sum before the bar to the sum after it' },
    smooth: { label: 'EMA length', hint: 'An exponential average of the CVD drawn over it; 0 draws none' },
  },
  stochrsi: { rsi: { label: 'RSI length' }, stoch: { label: 'Stochastic length' }, k: { label: '%K smoothing' }, d: { label: '%D smoothing' } },
  macd: { fast: { label: 'Fast length' }, slow: { label: 'Slow length' }, signal: { label: 'Signal length' } },
  swingmap: { left: { label: 'Left bars', hint: 'Bars a pivot must stand above on its left' }, right: { label: 'Right bars', hint: 'Bars to its right before it is confirmed' } },
  vwap: {
    hide: { label: 'Hide on 1D and above', toggle: true, hint: 'Draws nothing on daily bars and longer' },
    anchor: { label: 'Anchor', options: ['Session', 'Week', 'Month', 'Year', 'Quarter'], order: [0, 1, 2, 4, 3], hint: 'Where the average starts again. A session is a UTC day, and needs bars shorter than a day' },
    source: { label: 'Average of', options: ['(H+L+C)/3', 'Open', 'High', 'Low', 'Close', '(H+L)/2', '(O+H+L+C)/4', '(H+L+C+C)/4', 'Volume'], order: [1, 2, 3, 4, 5, 0, 6, 7, 8], hint: 'What of each bar is averaged, weighted by its volume. Volume, being no price, draws in a pane of its own' },
    offset: { label: 'Offset', hint: 'Bars the lines are moved by: to the right above 0, to the left below' },
    mode: { label: 'Bands calculation', options: ['Standard deviation', 'Percentage'], hint: 'Bands at standard deviations of price around the VWAP, or at a percent of it' },
    band1: { label: 'Value area', band: 1, hint: 'The first band. At one standard deviation it holds about two thirds of the volume' },
    band2: { label: 'Bands 2', band: 2 },
    band3: { label: 'Bands 3', band: 3 },
    timeframe: { label: 'Timeframe', options: ['Chart', '1m', '3m', '5m', '15m', '30m', '1h', '2h', '4h', '6h', '12h', '1D', '1W'], hint: 'Worked out on these bars, made from the chart’s own. One no longer than the chart’s bar is the chart’s' },
    wait: { label: 'Wait for timeframe closes', toggle: true, hint: 'Moves only as a bar of that timeframe closes, so what is drawn does not change afterwards' },
  },
  vwaplevels: {
    periods: { label: 'Periods', bits: ['Day', 'Week', 'Month', 'Quarter', 'Year'] },
    previous: { label: 'Previous periods', options: ['Off', 'On'], hint: 'Each period’s last VWAP and value area too, as pwVWAP' },
    band: { label: 'Value area', hint: 'Standard deviations of price around the VWAP to its VAH and VAL. One holds about two thirds of the volume' },
  },
  oi: {
    venues: { label: 'Venues', bits: OI_VENUES.map((v) => OI_LABELS[v]) },
    measure: { label: 'Measure', options: ['Coins', 'USD'] },
    view: { label: 'View', options: ['Candles', 'Line'] },
  },
  liqheat: {
    palette: { label: 'Palette', options: ['Aurora', 'Lava', 'Afterglow', 'Classic', 'Cool', 'Flame', 'Grayscale', 'Viridis', 'Deep Blue', 'Ocean', 'Spectrum', 'Ink'] },
    opacity: { label: 'Opacity (%)' },
    threshold: { label: 'Hide cells under (% of the strongest)' },
    profile: { label: 'Edge profile', options: ['Off', 'On'] },
    model: { label: 'Model', options: ['Model 1', 'Model 2', 'Model 3'] },
    ceiling: { label: 'Full colour at (% of the strongest)' },
    lens: { label: 'Lens', options: ['Heat', 'Bands', 'Blocks', 'Walls', 'Levels'] },
    show: { label: 'Show', options: ['Both', 'Heatmap', 'Liquidation map'] },
    keyLevels: { label: 'Key levels', toggle: true },
    screenRange: { label: 'Screen range only', toggle: true },
    cellValues: { label: 'Cell values', toggle: true },
    magnifier: { label: 'Magnifier', toggle: true },
    magnifierSize: { label: 'Magnifier size', options: ['Small', 'Medium', 'Large', 'Extra large'] },
    values: { label: 'Values', toggle: true },
    profileSource: { label: 'Profile source', options: ['Auto', 'Live book', 'Heatmap'] },
    profileGrid: { label: 'Price grid (ticks, 0 = Auto)' },
    thresholdAmount: { label: 'Threshold amount (0 = percent)' },
    ceilingAmount: { label: 'Ceiling amount (0 = percent)' },
    gamma: { label: 'Gamma', hint: 'Contrast curve exponent (0.25–4.0). Below 1 boosts faint levels; above 1 isolates strong walls.' },
  },
  bookheat: {
    palette: { label: 'Appearance', options: ['Aurora', 'Lava', 'Afterglow', 'Classic', 'Cool', 'Flame', 'Grayscale', 'Viridis', 'Deep Blue', 'Ocean', 'Spectrum', 'Ink', 'Heat', 'Emerald', 'Orchid', 'Polar', 'Coral', 'Circuit', 'High contrast'] },
    opacity: { label: 'Opacity (%)' },
    threshold: { label: 'Threshold (%)' },
    profile: { label: 'Edge profile', options: ['Off', 'On'] },
    walls: { label: 'Wall tags', options: ['Off', 'On'] },
    wallRange: { label: 'Wall range (± % of price)' },
    ceiling: { label: 'Ceiling (%)' },
    show: { label: 'Show', options: ['Both', 'Heatmap', 'Profile'] },
    exchanges: { label: 'Exchanges', options: ['Single', 'Aggregated'] },
    unit: { label: 'Unit', options: ['USD', 'COIN'] },
    screenRange: { label: 'Screen range only', toggle: true },
    style3d: { label: 'Style', options: ['Classic', '3D'] },
    cellValues: { label: 'Cell values', toggle: true },
    magnifier: { label: 'Magnifier', toggle: true },
    magnifierSize: { label: 'Magnifier size', options: ['Small', 'Medium', 'Large', 'Extra large'] },
    values: { label: 'Sizes in cells', toggle: true },
    profileSource: { label: 'Profile source', options: ['Auto', 'Live book', 'Heatmap'] },
    profileGrid: { label: 'Price grid (ticks, 0 = Auto)' },
    thresholdAmount: { label: 'Threshold amount (0 = percent)' },
    ceilingAmount: { label: 'Ceiling amount (0 = percent)' },
    bookSide: { label: 'Book side', options: ['Both', 'Split', 'Bids only', 'Asks only'] },
    depthCurve: { label: 'Depth curve', options: ['Off', 'On'] },
    liveTape: { label: 'Live tape', options: ['Off', 'On'], hint: '3-second book columns at the right edge' },
    extendRight: { label: 'Extend right', options: ['Off', 'On'], hint: 'Carry the newest column on to the right edge' },
    gamma: { label: 'Gamma', hint: 'Contrast curve exponent (0.25–4.0). Below 1 boosts faint levels; above 1 isolates strong walls.' },
  },
  sessiontpo: {
    period: { label: 'Session period', options: ['Day', 'Week', 'Month'] },
    sessions: { label: 'Sessions shown' },
    rowTicks: { label: 'Row height (ticks, 0 = automatic)' },
    rowsTarget: { label: 'Target rows per session (automatic)' },
    valueArea: { label: 'Value area (%)' },
    block: { label: 'TPO block', options: ['Chart bar', '1 minute', '5 minutes', '15 minutes', '30 minutes', '1 hour', '4 hours'], hint: 'A block longer than the chart bar needs the bars to divide into it evenly; otherwise the chart bar is used' },
    blockColour: { label: 'Block colour', options: ['Value area', 'Period gradient'] },
    lines: { label: 'TPOC / TVAH / TVAL lines', toggle: true },
    reach: { label: 'Line reach', options: ['To the end of the session', 'Until price returns', 'Blocks only'] },
    side: { label: 'Side profile', options: ['Off', 'Volume', 'Delta'] },
    source: { label: 'Side profile source', options: ['Footprint, where it spans the session', 'Estimated from the bars'] },
    sideWidth: { label: 'Side profile width (% of a session)' },
    sideLines: { label: 'VPOC / VVAH / VVAL lines', toggle: true },
    sideReach: { label: 'Extend the side lines to the right', toggle: true },
    labels: { label: 'Line labels', toggle: true },
    gap: { label: 'Gap between blocks', toggle: true },
    opacity: { label: 'Opacity (%)' },
    tooltip: { label: 'Hover card', toggle: true },
  },
  volbubbles: {
    mode: { label: 'Mode', options: ['Volume', 'Delta'] },
    size: { label: 'Bubble size', hint: 'The radius, in pixels, of a bubble as large as the largest in the window' },
    threshold: { label: 'Threshold (%)', hint: 'A bin shows when its volume (Volume) or its absolute delta (Delta) reaches this share of the window’s largest' },
    fillAlpha: { label: 'Fill alpha' },
    outline: { label: 'Outline thickness' },
    scaleFrom: { label: 'Scale from', options: ['Visible range', 'Daily', 'Weekly', 'Custom lookback'], hint: 'The bars each bubble is weighed against: those on screen, its UTC day, its week from Monday, or the lookback bars up to the last on screen' },
    lookback: { label: 'Lookback bars' },
    labels: { label: 'Show labels', toggle: true },
    labelUnits: { label: 'Label units', options: ['Follow global (Coin)', 'USD', 'Coin'] },
    bin: { label: 'Price bin (0 = auto)', hint: 'The price a bin covers. Auto is 25 of the market’s ticks, as the reference bins BTC at $2.5; it is read from this browser’s trade recording, and bars before the recording use the footprint’s rows' },
    screenPrices: { label: 'Weigh only prices on screen', toggle: true, hint: 'On, as the reference does: the largest bin is looked for only among the prices on screen, so zooming in on prices shows more bubbles. Off: among every price of the day, week or bars the scale is set to, so zooming changes nothing' },
  },
  bigtraders: {
    input: { label: 'Input data', options: ['Aggregate trades', 'Orders'], hint: 'Orders join the aggregate trades of one taker order: the same millisecond and side, at their volume-weighted price' },
    filterMin: { label: 'Filter min. (coins)' },
    filterMax: { label: 'Filter max. (coins, 0 = none)' },
    marker: { label: 'Marker', options: ['Circle', 'Square', 'Diamond', 'Text'] },
    hollow: { label: 'Hollow fill', toggle: true },
    showText: { label: 'Show text', toggle: true },
    stdDev: { label: 'Standard dev.', hint: 'A trade at the mean of the large trades so far plus this many standard deviations is drawn at the maximum size and opacity' },
    minSize: { label: 'Minimum size' },
    maxSize: { label: 'Maximum size' },
    minOpacity: { label: 'Minimum opacity' },
    maxOpacity: { label: 'Maximum opacity' },
    textInside: { label: 'Plot text only inside', toggle: true },
    tooltip: { label: 'Tooltip', toggle: true },
    zones: { label: 'Zones', toggle: true },
    biggestOnly: { label: 'Biggest only', toggle: true, hint: 'Only the largest trade of a bar leaves a zone' },
    shadowMode: { label: 'Shadow mode', options: ['All', 'Reverse only', 'Trend only', 'None'], hint: 'For a trade outside its bar’s body. Trend: a buy on a bar that closed up, a sell on one that did not; reverse: the other way' },
    bodyMode: { label: 'Body mode', options: ['All', 'Reverse only', 'Trend only', 'None'], hint: 'For a trade inside its bar’s body' },
    zoneOpacity: { label: 'Zone opacity' },
    zoneBars: { label: 'Number of bars (0 = unlimited)' },
    resetSession: { label: 'Reset on new session', toggle: true, hint: 'A zone ends where a new UTC day begins' },
    triggerShadow: { label: 'Trigger on shadow', toggle: true, hint: 'A wick through a zone ends it, not only a body' },
    history: { label: 'History', options: ['1 hour', '4 hours', '1 day', '1 week', '2 weeks', '1 month', 'Custom bars'], hint: 'How far back before the chart opened the trades reach. From the chart opening on, every live trade comes off the exchange into this browser; before that, the large-trade feed gives its own big trades (about $1M and over for BTC). Nothing is recorded' },
    historyBars: { label: 'Custom bars', hint: 'With History on Custom bars: how many of the chart’s bars back, on its timeframe (a month at the most)' },
    scaleFrom: {
      label: 'Scaling',
      options: ['All trades', 'Visible range', 'Daily', 'Weekly', 'Lookback bars', '1 hour', '4 hours', '1 month'],
      order: [0, 1, 5, 6, 2, 3, 7, 4],
      hint: 'Which time or bar window a mark’s size and fill are weighed against. Which trades show is the filter’s alone',
    },
    scaleBars: { label: 'Lookback bars', hint: 'With Scaling on Lookback bars: how many bars, up to the last one on screen' },
    scaleMethod: {
      label: 'Scaling mode',
      options: ['Auto (Std dev)', 'Window max'],
      hint: 'Auto (Std dev): mean plus standard deviations (original default). Window max: the largest trade in the window is 100% size, as Volume Bubble Delta scales',
    },
  },
  gex: {
    source: { label: 'Sources', options: ['Gabungan', 'Derive', 'Deribit', 'Derive + Deribit', 'Derive + Gabungan', 'Deribit + Gabungan', 'Semua', 'Mati'] },
    calls: { label: 'Call walls' },
    puts: { label: 'Put walls' },
    show: { label: 'Tampilkan', bits: ['Call Wall', 'GEX Flip', 'Put Wall'] },
    label: { label: 'Label', options: ['Penuh (Call Wall 1 · Derive)', 'Ringkas (CW1 · DRV)'] },
    width: { label: 'Tebal garis' },
    asset: { label: 'Aset', options: ['Otomatis', 'BTC', 'ETH', 'HYPE', 'SOL', 'ZEC', 'AVAX', 'XRP', 'XAUT', 'LIT', 'VVV', 'PUMP1K', 'PUMP'] },
    maxDist: { label: 'Filter jarak maks (%)' },
  },
};

/** The order a study's inputs are asked for in, where not their own. */
const PARAM_ORDER: Record<string, readonly number[]> = {
  vwap: [7, 0, 4, 5, 6, 1, 2, 3, 8, 9],
  vpvr: [4, 5, 6, 7, 1, 2, 3, 8, 11, 10, 9],
  bookheat: [8, 9, 0, 1, 2, 6, 18, 19, 24, 10, 7, 20, 3, 21, 16, 17, 22, 23, 11, 15, 12, 13, 14, 4, 5],
};
export const paramOrder = (kind: string, count: number): readonly number[] => PARAM_ORDER[kind]?.filter((i) => i < count) ?? [...Array(count).keys()];

const titled = (s: string): string => s.charAt(0).toUpperCase() + s.slice(1);
export const paramUi = (kind: string, param: StudyParam): ParamUi => PARAMS[kind]?.[param.name] ?? { label: titled(param.name) };

/** RSI and Stochastic RSI share a pane, and it one pair of guides. */
const PANE_GUIDES: readonly NumberInput[] = [
  { owner: 'pct', key: 'upper', label: 'Upper guide', default: 80, min: 0, max: 100, hint: 'Shared by every study in this pane' },
  { owner: 'pct', key: 'lower', label: 'Lower guide', default: 20, min: 0, max: 100, hint: 'Shared by every study in this pane' },
];
const GUIDES_PLOT: StylePlot = { owner: 'pct', key: 'guides', label: 'Guides', theme: 'border', width: 1, noPattern: true };

const KEY_LEVEL_NUMBERS: readonly NumberInput[] = [
  { key: 'ahead', label: 'Line past the last bar', default: 8, min: 0, max: 500, hint: 'How many bars a level still in force runs on into the space ahead; 0 stops it at the last bar' },
];

export const studyNumbers = (kind: string): readonly NumberInput[] => (kind === 'rsi' || kind === 'stochrsi' ? PANE_GUIDES : kind === 'keylevels' ? KEY_LEVEL_NUMBERS : []);
/** The owners besides a study's own that its settings change. */
export const otherOwners = (kind: string): readonly string[] => (kind === 'rsi' || kind === 'stochrsi' ? ['pct'] : kind === 'gex' ? ['gex'] : kind === 'sessiontpo' ? ['sessiontpo'] : kind === 'bigtraders' ? ['bigtraders'] : kind === 'volbubbles' ? ['volbubbles'] : []);

/** Written under the inputs, where the description does not say it. */
export const NOTES: Record<string, string> = {
  oi: 'Recorded by the Muara server every 15 seconds. Binance and Bybit are backfilled for the last month and OKX for five days. Before a venue’s own record begins, it is estimated at the share it held when it began.',
  garchbands: 'Volatility clustering forecasts move magnitude, not direction (~50:50 up/down). Use it for stop width and position sizing; GARCH reacts after the first shock, not before it.',
  garchvol: 'GARCH(1,1) models σ²(t+1) = ω + α·ε²(t) + β·σ²(t). Red bars mark shocks exceeding k·σ; the dashed line is long-run normal volatility σ∞. Regime combines σ/σ∞ with efficiency ratio.',
};

// ---------------------------------------------------------------- styles

const LABELS: Record<string, Record<string, string>> = {
  keylevels: { wo: 'Weekly open', mo: 'Monthly open', yo: 'Yearly open', monH: 'Monday high', monL: 'Monday low' },
  macd: { histogram: 'Histogram, above zero' },
  vwap: { upper1: 'Value Area High', lower1: 'Value Area Low', prevVwap: 'Previous VWAP', prevVah: 'Previous VAH', prevVal: 'Previous VAL', upper2: 'Upper band 2', lower2: 'Lower band 2', upper3: 'Upper band 3', lower3: 'Lower band 3' },
  swingmap: { zigzag: 'Zigzag' },
  volumedelta: { histogram: 'Delta, above zero', cvd: 'Cumulative delta' },
  cvd: { cvd: 'CVD', ema: 'EMA of CVD' },
  ichimoku: { conversion: 'Conversion line', base: 'Base line', lagging: 'Lagging span', leadA: 'Leading span A', leadB: 'Leading span B' },
  garchbands: { upper: 'Upper band (+kσ)', basis: 'Anchor (prev close)', lower: 'Lower band (−kσ)' },
  garchvol: { ret: '|r| return bars (%)', normal: 'Long-run normal σ∞ (%)', sigma: 'GARCH volatility σ (%)' },
};

const LINE_STYLE: Record<string, Record<string, Partial<StylePlot>>> = {
  macd: { histogram: { theme: 'bull', alpha: '80', noWidth: true } },
  volumedelta: { histogram: { theme: 'bull', alpha: '80', noWidth: true } },
  vwap: { vwap: { pattern: '2' }, prevVwap: { noWidth: true }, prevVah: { noWidth: true }, prevVal: { noWidth: true } },
  garchbands: { basis: { pattern: '2' } },
  garchvol: { ret: { noWidth: true, noPattern: true }, normal: { pattern: '1' } },
};

/** `rgba(r,g,b,a)`, as the engine writes a colour, in the spelling the colour field takes. */
export function toHex(css: string): string {
  const m = /^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/.exec(css);
  if (!m) return css;
  const hex = (n: number) => n.toString(16).padStart(2, '0');
  const alpha = Math.round(Number(m[4] ?? 1) * 255);
  return `#${hex(Number(m[1]))}${hex(Number(m[2]))}${hex(Number(m[3]))}${alpha === 255 ? '' : hex(alpha)}`;
}

/** A study's rows on the Style tab: the lines it draws, and what else it paints. */
export function studyPlots(id: string, lines: readonly StudyLine[]): StylePlot[] {
  const kind = id.split(':')[0]!;
  const out: StylePlot[] = lines
    // A width of 0 only carries values for the legend; key levels draw theirs as segments.
    .filter((l) => l.width > 0 || kind === 'keylevels')
    .map((l) => {
      const key = l.id.slice(id.length + 1);
      // A VWAP level is a label and its stub, in a colour alone.
      const tag = kind === 'vwaplevels';
      return { key, label: LABELS[kind]?.[key] ?? l.label, color: toHex(l.color), width: l.width || 1, noPattern: kind === 'keylevels' || tag, noWidth: tag, ...LINE_STYLE[kind]?.[key] };
    });
  if (kind === 'macd') out.splice(1, 0, { key: 'histogramDown', label: 'Histogram, below zero', theme: 'bear', alpha: '80', noToggle: true, noWidth: true, indent: true });
  if (kind === 'volumedelta' && out.some((p) => p.key === 'histogram')) out.push({ key: 'histogramDown', label: 'Delta, below zero', theme: 'bear', alpha: '80', noToggle: true, noWidth: true, indent: true });
  if (kind === 'vwap') {
    const fills = [['1', 'Value area shading', '#2962ff12'], ['2', 'Bands 2 shading', '#2962ff0c'], ['3', 'Bands 3 shading', '#2962ff08']] as const;
    const at = out.findIndex((p) => p.key.startsWith('prev'));
    out.splice(at < 0 ? out.length : at, 0, ...fills.filter(([n]) => out.some((p) => p.key === `upper${n}`)).map(([n, label, color]): StylePlot => ({ key: `fill${n}`, label, color, noWidth: true })));
  }
  if (kind === 'bb' || kind === 'keltner') out.push({ key: 'fill', label: 'Background', color: '#2196f31a', noWidth: true });
  if (kind === 'garchbands') {
    out.push(
      { key: 'fill', label: 'Envelope shading', color: '#5b93ff1f', noWidth: true },
      { key: 'shock', label: 'Shock markers', color: '#ff5a50', noWidth: true, noPattern: true },
      { key: 'stats', label: 'Sizing & regime readout', onlyToggle: true },
    );
  }
  if (kind === 'garchvol') {
    out.push({ key: 'stats', label: 'Sizing & regime readout', onlyToggle: true });
  }
  if (kind === 'gex') {
    out.push(
      { owner: 'gex', key: 'call', label: 'Call Wall', color: '#f97316', noWidth: true, noPattern: true },
      { owner: 'gex', key: 'flip', label: 'GEX Flip', color: '#14b8a6', noWidth: true, noPattern: true },
      { owner: 'gex', key: 'put', label: 'Put Wall', color: '#2dd4bf', noWidth: true, noPattern: true },
    );
  }
  if (kind === 'sessiontpo') {
    out.push(
      { owner: 'sessiontpo', key: 'va', label: 'Blocks inside the value area', color: '#cf5b26', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'out', label: 'Blocks outside the value area', color: '#ccb638', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'poc', label: 'Point-of-control row', color: '#c0c0c0', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'sideva', label: 'Side profile inside the value area', color: '#e5e5e5', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'sideout', label: 'Side profile outside the value area', color: '#606060', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'up', label: 'Delta, buying', color: '#74ff79', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'down', label: 'Delta, selling', color: '#8f4ffe', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'tpoc', label: 'Point-of-control line', color: '#e5484d', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'tva', label: 'Value area lines', color: '#9f9fa8', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'vpoc', label: 'Side point-of-control line', color: '#d7c350', noWidth: true, noPattern: true },
      { owner: 'sessiontpo', key: 'vva', label: 'Side value area lines', color: '#d7c350', noWidth: true, noPattern: true },
    );
  }
  if (kind === 'bigtraders') {
    out.push(
      { owner: 'bigtraders', key: 'buy', label: 'Ask color (buyers)', color: '#086c0d', noWidth: true, noPattern: true },
      { owner: 'bigtraders', key: 'sell', label: 'Bid color (sellers)', color: '#a45bf1', noWidth: true, noPattern: true },
      { owner: 'bigtraders', key: 'text', label: 'Text color', theme: 'text', noWidth: true, noPattern: true },
      { owner: 'bigtraders', key: 'zonebuy', label: 'Zone ask color', color: '#086c0d', noWidth: true, noPattern: true },
      { owner: 'bigtraders', key: 'zonesell', label: 'Zone bid color', color: '#a45bf1', noWidth: true, noPattern: true },
    );
  }
  if (kind === 'volbubbles') {
    out.push(
      { owner: 'volbubbles', key: 'buy', label: 'Buy color', color: '#00ff0a', noWidth: true, noPattern: true },
      { owner: 'volbubbles', key: 'sell', label: 'Sell color', color: '#813df6', noWidth: true, noPattern: true },
      { owner: 'volbubbles', key: 'volume', label: 'Volume color', color: '#4d99ff', noWidth: true, noPattern: true },
      { owner: 'volbubbles', key: 'text', label: 'Label color', theme: 'text', noWidth: true, noPattern: true },
    );
  }
  if (kind === 'ichimoku') out.push({ key: 'cloudUp', label: 'Cloud, A above B', color: '#43a04733', noWidth: true }, { key: 'cloudDown', label: 'Cloud, A below B', color: '#f4433633', noWidth: true });
  if (kind === 'sessions') out.push({ key: 'asia', label: 'Asia', color: '#e3cd2a', noWidth: true }, { key: 'london', label: 'London', color: '#c8202e', noWidth: true }, { key: 'ny', label: 'New York', color: '#2f5bd8', noWidth: true });
  if (kind === 'moon') out.push({ key: 'full', label: 'Full moon', color: '#f5efc8', noWidth: true }, { key: 'new', label: 'New moon', color: '#9aa0a6', noWidth: true });
  if (kind === 'vpvr')
    out.push(
      { key: 'up', label: 'Buy / Positive delta', theme: 'bull', noWidth: true },
      { key: 'down', label: 'Sell / Negative delta', theme: 'bear', noWidth: true },
      { key: 'vol', label: 'Total volume fill', theme: 'text', noWidth: true },
      { key: 'contour', label: 'Contour / Envelope', theme: 'text', noWidth: true },
      { key: 'poc', label: 'Point of control', color: '#f43f5e', width: 1, noPattern: true },
      { key: 'va', label: 'Value area edges', color: '#7dd3fc', width: 1, noPattern: true },
      { key: 'vwap', label: 'Visible VWAP', color: '#f59e0b', width: 1.5, noPattern: true },
    );
  if (kind === 'swingmap') out.push({ key: 'labels', label: 'Swing labels', onlyToggle: true }, { key: 'stats', label: 'Averages in the legend', onlyToggle: true });
  if (kind === 'flow') out.push({ key: 'bought', label: 'Bought', theme: 'bull', noWidth: true }, { key: 'sold', label: 'Sold', theme: 'bear', noWidth: true });
  if (kind === 'cvd') {
    // As candles, the candles are drawn: the CVD line only carries their closes, unstroked.
    if (id.split(':')[2] === '1') out.push({ key: 'up', label: 'Rising', theme: 'bull', noToggle: true, noWidth: true }, { key: 'down', label: 'Falling', theme: 'bear', noToggle: true, noWidth: true });
    out.push({ key: 'zero', label: 'Zero line', theme: 'text', alpha: '66', width: 1, pattern: '1' });
  }
  if (kind === 'oi' && id.split(':')[3] !== '1') out.push({ key: 'up', label: 'Rising', theme: 'bull', noToggle: true, noWidth: true }, { key: 'down', label: 'Falling', theme: 'bear', noToggle: true, noWidth: true });
  if (kind === 'rsi' || kind === 'stochrsi') out.push(GUIDES_PLOT);
  return out;
}

// ---------------------------------------------------------------- saved defaults

/*
 * What an indicator starts with when it is added: the inputs and styles saved
 * from its settings with Save as default, kept in the workspace (`studyDefaults`),
 * so they go where it is synced and stay when another layout is opened. Styles
 * are by `kind/plot` for its own and `owner/plot` for what it shares, as RSI's guides.
 */

export interface StudyDefault {
  params: number[];
  styles: StudyStyles;
  /** Written with a book heatmap's default (`BOOK_DEFAULT_VERSION`); one without it was saved while the depth curve was on by default. */
  ver?: number;
}

/**
 * The book heatmap's depth curve (input 21) is off by default. A default saved before that has a 1 there
 * that may only be the old default, which cannot be told from a choice, so it reads as off once; a default
 * saved from now on carries this version and its 1 is kept.
 */
const BOOK_DEFAULT_VERSION = 2;
const BOOK_DEPTH_CURVE = 21;

const KIND = /^[a-z][a-z0-9-]{0,60}$/;
const ownerOf = (key: string): string => key.slice(0, key.indexOf('/'));

/** Where each heatmap's locked amounts, `thresholdAmount` and `ceilingAmount`, sit among its inputs (muara-core's study definitions). */
export const HEATMAP_AMOUNTS: Record<string, readonly number[]> = { bookheat: [18, 19], liqheat: [14, 15] };
/** Which of each heatmap's inputs past its always-written ones are 1 by default, the rest 0 (muara-core's study definitions). */
export const HEATMAP_DEFAULT_ON: Record<string, readonly number[]> = { bookheat: [22, 24], liqheat: [16] };

/** The one saved for `kind` in a workspace's `studyDefaults`, where it reads as one. */
export function savedDefault(all: Record<string, unknown> | undefined, kind: string): StudyDefault | null {
  const raw = all?.[kind];
  if (!KIND.test(kind) || typeof raw !== 'object' || raw === null) return null;
  const { params, styles, ver } = raw as { params?: unknown; styles?: unknown; ver?: unknown };
  if (!Array.isArray(params) || params.length > 64 || !params.every((v) => typeof v === 'number' && Number.isFinite(v))) return null;
  const version = typeof ver === 'number' && Number.isFinite(ver) ? ver : undefined;
  const older = kind === 'bookheat' && (version ?? 0) < BOOK_DEFAULT_VERSION && params[BOOK_DEPTH_CURVE] === 1;
  return { params: older ? params.map((v, i) => (i === BOOK_DEPTH_CURVE ? 0 : v)) : params, styles: readStyles(styles), ...(version !== undefined && { ver: version }) };
}

/** The workspace's `studyDefaults` with `saved` for `kind`, or with it forgotten at null. */
export function withDefault(all: Record<string, unknown> | undefined, kind: string, saved: StudyDefault | null): Record<string, unknown> {
  const next = { ...all };
  if (saved) next[kind] = saved;
  else delete next[kind];
  return next;
}

/** Its inputs as saved, each where the study still takes it: a script changed since has its own default for the rest. */
export function startingValues(def: Pick<StudyDefinition, 'params'> & { kind?: string }, saved: StudyDefault | null): number[] {
  return def.params.map((p, i) => {
    const v = saved?.params[i];
    return v !== undefined && v >= p.min && v <= p.max ? v : p.default;
  });
}

/** The saved styles on a study of `kind` that is `id` on the chart: its own, and a shared owner's where the chart has none yet. */
export function startingStyles(styles: StudyStyles | undefined, kind: string, id: string, saved: StudyDefault | null): StudyStyles {
  const next = { ...styles };
  for (const [key, value] of Object.entries(saved?.styles ?? {})) {
    const owner = ownerOf(key);
    if (owner === kind) next[`${id}${key.slice(owner.length)}`] = value;
    else next[key] ??= value;
  }
  return next;
}

/** What a study's settings show, to save: its inputs, its own styles and those of the owners it shares. */
export function currentDefault(kind: string, id: string, params: number[], styles: StudyStyles | undefined, shared: readonly string[]): StudyDefault {
  const own: StudyStyles = {};
  for (const [key, value] of Object.entries(styles ?? {})) {
    const owner = ownerOf(key);
    if (owner === id) own[`${kind}${key.slice(owner.length)}`] = value;
    else if (shared.includes(owner)) own[key] = value;
  }
  return { params, styles: own, ...(kind === 'bookheat' && { ver: BOOK_DEFAULT_VERSION }) };
}
