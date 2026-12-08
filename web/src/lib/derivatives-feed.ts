/**
 * CoinGlass Legend-style live perpetual & market derivatives feed for Muara:
 * Polls Binance Futures 24h ticker, open interest, premium index (index/mark/funding/countdown),
 * and 24h 1h klines (taker buy vs taker sell volume split), routed through local `/proxy/http`.
 */
import { createEffect, createSignal, onCleanup } from 'solid-js';
import { parseMarket } from './markets';

export interface DerivativesMetrics {
  symbol: string;
  isPerp: boolean;
  lastPrice: number;
  priceChange: number;
  changePct: number;
  high24h: number;
  low24h: number;
  turnover24hUsd: number;
  openInterestCoins: number;
  openInterestUsd: number;
  indexPrice: number;
  markPrice: number;
  basisUsd: number;
  basisPct: number;
  fundingRate: number;
  nextFundingTime: number;
  takerBuyUsd: number;
  takerSellUsd: number;
  takerBuyPct: number;
  updatedAt: number;
}

const POLL_MS = 10_000;

function normalizePair(market: string): { pair: string; isPerp: boolean } | null {
  const ref = parseMarket(market);
  if (!ref || ref.venue === 'index' || ref.venue === 'idx') return null;
  const raw = ref.symbol.toUpperCase().replace(/\.P$/, '').replace(/[-_](USDT|USDC|FDUSD|USD|PERP)$/i, '$1');
  const m = /^([A-Z0-9]+?)(USDT|USDC|FDUSD|BUSD|USD)?$/.exec(raw);
  const base = m ? m[1]! : raw;
  const quote = (m && m[2]) || 'USDT';
  return { pair: base + (quote === 'USD' ? 'USDT' : quote), isPerp: ref.venue.endsWith('perp') };
}

async function fetchJson(url: string, timeoutMs = 4500): Promise<unknown> {
  const ctrl = new AbortController();
  const t = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(url, { signal: ctrl.signal });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  } finally {
    clearTimeout(t);
  }
}

async function loadMetrics(market: string): Promise<DerivativesMetrics | null> {
  const info = normalizePair(market);
  if (!info) return null;
  const q = `symbol=${encodeURIComponent(info.pair)}`;

  const [t24Raw, oiRaw, premRaw, k1hRaw] = await Promise.all([
    fetchJson(`https://fapi.binance.com/fapi/v1/ticker/24hr?${q}`),
    fetchJson(`https://fapi.binance.com/fapi/v1/openInterest?${q}`),
    fetchJson(`https://fapi.binance.com/fapi/v1/premiumIndex?${q}`),
    fetchJson(`https://fapi.binance.com/fapi/v1/klines?${q}&interval=1h&limit=24`),
  ]);

  const t24 = (t24Raw && typeof t24Raw === 'object' ? t24Raw : null) as Record<string, string> | null;
  if (!t24 || !t24.lastPrice) return null;

  const lastPrice = Number(t24.lastPrice) || 0;
  const priceChange = Number(t24.priceChange) || 0;
  const changePct = Number(t24.priceChangePercent) || 0;
  const high24h = Number(t24.highPrice) || lastPrice;
  const low24h = Number(t24.lowPrice) || lastPrice;
  const turnover24hUsd = Number(t24.quoteVolume) || 0;

  const oiObj = (oiRaw && typeof oiRaw === 'object' ? oiRaw : null) as Record<string, string> | null;
  const oiCoins = Number(oiObj?.openInterest) || 0;

  const prem = (premRaw && typeof premRaw === 'object' ? premRaw : null) as Record<string, string | number> | null;
  const markPrice = Number(prem?.markPrice) || lastPrice;
  const indexPrice = Number(prem?.indexPrice) || lastPrice;
  const fundingRate = Number(prem?.lastFundingRate) || 0;
  const nextFundingTime = Number(prem?.nextFundingTime) || 0;

  const openInterestUsd = oiCoins * (markPrice || lastPrice);
  const basisUsd = lastPrice - indexPrice;
  const basisPct = indexPrice > 0 ? (basisUsd / indexPrice) * 100 : 0;

  let totalQuote = 0;
  let buyQuote = 0;
  if (Array.isArray(k1hRaw)) {
    for (const row of k1hRaw) {
      if (!Array.isArray(row)) continue;
      totalQuote += Number(row[7]) || 0;
      buyQuote += Number(row[10]) || 0;
    }
  }
  const takerBuyUsd = buyQuote > 0 ? buyQuote : turnover24hUsd * 0.5;
  const takerSellUsd = totalQuote > 0 ? Math.max(0, totalQuote - buyQuote) : turnover24hUsd * 0.5;
  const sum = takerBuyUsd + takerSellUsd;
  const takerBuyPct = sum > 0 ? (takerBuyUsd / sum) * 100 : 50;

  return {
    symbol: info.pair,
    isPerp: info.isPerp,
    lastPrice,
    priceChange,
    changePct,
    high24h,
    low24h,
    turnover24hUsd,
    openInterestCoins: oiCoins,
    openInterestUsd,
    indexPrice,
    markPrice,
    basisUsd,
    basisPct,
    fundingRate,
    nextFundingTime,
    takerBuyUsd,
    takerSellUsd,
    takerBuyPct,
    updatedAt: Date.now(),
  };
}

interface Entry {
  data: () => DerivativesMetrics | null;
  setData: (v: DerivativesMetrics | null) => void;
  refs: number;
  timer: ReturnType<typeof setInterval> | undefined;
  inflight: boolean;
}

const entries = new Map<string, Entry>();

export function useDerivativesMetrics(market: () => string): () => DerivativesMetrics | null {
  const [data, setData] = createSignal<DerivativesMetrics | null>(null);

  const poll = (m: string, entry: Entry) => {
    if (entry.inflight) return;
    entry.inflight = true;
    void loadMetrics(m).then((res) => {
      entry.inflight = false;
      if (res) entry.setData(res);
    });
  };

  createEffect(() => {
    const m = market();
    const pair = normalizePair(m)?.pair ?? '';
    if (!pair) {
      setData(null);
      return;
    }
    let entry = entries.get(pair);
    if (!entry) {
      const [sig, setSig] = createSignal<DerivativesMetrics | null>(null);
      entry = { data: sig, setData: setSig, refs: 0, timer: undefined, inflight: false };
      entries.set(pair, entry);
      poll(m, entry);
      entry.timer = setInterval(() => poll(m, entry!), POLL_MS);
    }
    entry.refs += 1;
    createEffect(() => setData(entry!.data()));
    onCleanup(() => {
      const cur = entries.get(pair);
      if (!cur) return;
      cur.refs -= 1;
      if (cur.refs <= 0) {
        clearInterval(cur.timer);
        entries.delete(pair);
      }
    });
  });

  return data;
}

export function formatCountdown(targetMs: number, nowMs: number): string {
  const diff = Math.max(0, Math.floor((targetMs - nowMs) / 1000));
  const h = Math.floor(diff / 3600);
  const m = Math.floor((diff % 3600) / 60);
  const s = diff % 60;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}
