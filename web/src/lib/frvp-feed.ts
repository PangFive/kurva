/**
 * Muara-style high-resolution FRVP market data feed for Muara:
 * Fetches 1m & 5m Binance klines (with historical endTime backfill) and real
 * CoinGlass per-price-level order flow (`orderFlow`) across m5 (41.6h),
 * m15 (5.2d), h1 (20.8d), and h4 (83.2d), stitched without overlap and routed
 * through the local DoH proxy (`/proxy/http`) via `net-proxy.ts`.
 */

import { parseMarket } from './markets';

export interface FrvpSubBar {
  t: number; // open time ms
  h: number;
  l: number;
  c: number;
  v: number;
  bv: number;
}

export interface FrvpFlowEntry {
  t: number; // open time ms
  levels: [number, number, number, number][]; // [lo, hi, buy, sell]
}

export interface FrvpPackedFeed {
  k1Time: Float64Array;
  k1High: Float64Array;
  k1Low: Float64Array;
  k1Close: Float64Array;
  k1Vol: Float64Array;
  k1Buy: Float64Array;
  k5Time: Float64Array;
  k5High: Float64Array;
  k5Low: Float64Array;
  k5Close: Float64Array;
  k5Vol: Float64Array;
  k5Buy: Float64Array;
  flowFlat: Float64Array;
}

type FlowInterval = 'm5' | 'm15' | 'h1' | 'h4';

const FLOW_DUR_MS: Record<FlowInterval, number> = {
  m5: 300_000,
  m15: 900_000,
  h1: 3_600_000,
  h4: 14_400_000,
};

interface SymbolBuffer {
  k1: Map<number, FrvpSubBar>;
  k5: Map<number, FrvpSubBar>;
  flow: Record<FlowInterval, Map<number, [number, number, number, number][]>>;
  flowLoaded: Set<FlowInterval>;
  flowMin: Record<FlowInterval, number>;
  min5: number;
  loading: boolean;
  backfilling: boolean;
  k5Backfills: number;
  lastRefresh: number;
}

const cache = new Map<string, SymbolBuffer>();

function symbolInfo(market: string): { pair: string; base: string; isPerp: boolean } | null {
  const ref = parseMarket(market);
  if (!ref || ref.venue === 'index' || ref.venue === 'idx') return null;
  const raw = ref.symbol.toUpperCase();
  const isPerp = ref.venue.endsWith('perp');
  const clean = raw.replace(/\.P$/, '').replace(/[-_](USDT|USDC|FDUSD|USD|PERP)$/i, '$1');
  const m = /^([A-Z0-9]+?)(USDT|USDC|FDUSD|BUSD|USD)?$/.exec(clean);
  const base = m ? m[1]! : clean;
  const quote = (m && m[2]) || 'USDT';
  return { pair: base + (quote === 'USD' ? 'USDT' : quote), base, isPerp };
}

async function fetchKlines(market: string, interval: '1m' | '5m', limit: number, endTimeMs = 0): Promise<FrvpSubBar[]> {
  const info = symbolInfo(market);
  if (!info) return [];
  const q = `symbol=${encodeURIComponent(info.pair)}&interval=${interval}&limit=${limit}${endTimeMs > 0 ? `&endTime=${Math.floor(endTimeMs)}` : ''}`;
  const urls = info.isPerp
    ? [`https://fapi.binance.com/fapi/v1/klines?${q}`, `https://data-api.binance.vision/api/v3/klines?${q}`]
    : [`https://data-api.binance.vision/api/v3/klines?${q}`, `https://fapi.binance.com/fapi/v1/klines?${q}`];
  for (const url of urls) {
    try {
      const ctrl = new AbortController();
      const timer = setTimeout(() => ctrl.abort(), 5000);
      const res = await fetch(url, { signal: ctrl.signal });
      clearTimeout(timer);
      if (!res.ok) continue;
      const arr = await res.json();
      if (Array.isArray(arr) && arr.length > 0) {
        return arr.map((k: unknown[]) => ({
          t: Number(k[0]),
          h: Number(k[2]),
          l: Number(k[3]),
          c: Number(k[4]),
          v: Number(k[5]),
          bv: Number(k[9] ?? 0),
        }));
      }
    } catch {
      // try next fallback URL
    }
  }
  return [];
}

async function fetchFlowHistory(market: string, interval: FlowInterval): Promise<FrvpFlowEntry[]> {
  const info = symbolInfo(market);
  if (!info) return [];
  const feedKey = info.isPerp ? `Binance_${info.base}USDT` : `Binance_SPOT_${info.base}USDT`;
  const url = `https://capi.coinglass.com/api/orderFlow?symbol=${encodeURIComponent(feedKey + '#order_flow')}&interval=${interval}&limit=500&minLimit=false`;
  try {
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 6000);
    const res = await fetch(url, { signal: ctrl.signal });
    clearTimeout(timer);
    if (!res.ok) return [];
    const body = (await res.json()) as { data?: unknown[] };
    if (!Array.isArray(body?.data)) return [];
    const out: FrvpFlowEntry[] = [];
    for (const item of body.data) {
      if (!Array.isArray(item) || item.length < 2 || !Array.isArray(item[1])) continue;
      const tMs = Number(item[0]) * 1000;
      const levels: [number, number, number, number][] = [];
      for (const lv of item[1] as unknown[][]) {
        if (!Array.isArray(lv) || lv.length < 4) continue;
        const lo = Number(lv[0]);
        const hi = Number(lv[1]);
        const buy = Number(lv[2]) || 0;
        const sell = Number(lv[3]) || 0;
        if (lo > 0 && hi > 0 && buy + sell > 0) levels.push([lo, hi, buy, sell]);
      }
      if (levels.length > 0) out.push({ t: tMs, levels });
    }
    return out;
  } catch {
    return [];
  }
}

function packBars(map: Map<number, FrvpSubBar>): [Float64Array, Float64Array, Float64Array, Float64Array, Float64Array, Float64Array] {
  const list = [...map.values()].sort((a, b) => a.t - b.t);
  const n = list.length;
  const t = new Float64Array(n);
  const h = new Float64Array(n);
  const l = new Float64Array(n);
  const c = new Float64Array(n);
  const v = new Float64Array(n);
  const bv = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    const b = list[i]!;
    t[i] = b.t;
    h[i] = b.h;
    l[i] = b.l;
    c[i] = b.c;
    v[i] = b.v;
    bv[i] = b.bv;
  }
  return [t, h, l, c, v, bv];
}

function stitchFlow(st: SymbolBuffer): Array<[number, number, [number, number, number, number][]]> {
  const out: Array<[number, number, [number, number, number, number][]]> = [];
  const ceilStep = (ms: number, step: number) => (Number.isFinite(ms) ? Math.ceil(ms / step) * step : Infinity);

  const m5Seam = st.flow.m5.size > 0 ? ceilStep(st.flowMin.m5, FLOW_DUR_MS.m15) : Infinity;
  const m15RawMin = st.flow.m15.size > 0 ? st.flowMin.m15 : st.flowMin.m5;
  const m15Seam = st.flow.m15.size > 0 ? ceilStep(m15RawMin, FLOW_DUR_MS.h1) : m5Seam;
  const h1RawMin = st.flow.h1.size > 0 ? st.flowMin.h1 : m15RawMin;
  const h1Seam = st.flow.h1.size > 0 ? ceilStep(h1RawMin, FLOW_DUR_MS.h4) : m15Seam;

  const pushSlice = (iv: FlowInterval, fromMs: number, beforeMs: number) => {
    const dur = FLOW_DUR_MS[iv];
    for (const [ts, lvls] of st.flow[iv].entries()) {
      if (ts >= fromMs && ts + dur <= beforeMs) {
        out.push([ts, dur, lvls]);
      }
    }
  };

  pushSlice('m5', Number.NEGATIVE_INFINITY, Number.POSITIVE_INFINITY);
  if (Number.isFinite(m5Seam)) {
    // Only use m5 >= m5Seam; wait: replace any m5 < m5Seam so seam is gap/overlap-free with m15
    if (st.flow.m15.size > 0) {
      out.length = 0;
      pushSlice('m5', m5Seam, Number.POSITIVE_INFINITY);
      pushSlice('m15', st.flow.h1.size > 0 ? m15Seam : Number.NEGATIVE_INFINITY, m5Seam);
      if (st.flow.h1.size > 0) {
        pushSlice('h1', st.flow.h4.size > 0 ? h1Seam : Number.NEGATIVE_INFINITY, Math.min(m5Seam, m15Seam));
      }
      if (st.flow.h4.size > 0) {
        pushSlice('h4', Number.NEGATIVE_INFINITY, Math.min(m5Seam, m15Seam, h1Seam));
      }
    } else if (st.flow.h1.size > 0) {
      const m5H1Seam = ceilStep(st.flowMin.m5, FLOW_DUR_MS.h1);
      out.length = 0;
      pushSlice('m5', m5H1Seam, Number.POSITIVE_INFINITY);
      pushSlice('h1', st.flow.h4.size > 0 ? h1Seam : Number.NEGATIVE_INFINITY, m5H1Seam);
      if (st.flow.h4.size > 0) {
        pushSlice('h4', Number.NEGATIVE_INFINITY, Math.min(m5H1Seam, h1Seam));
      }
    }
  } else {
    pushSlice('m15', st.flow.h1.size > 0 ? m15Seam : Number.NEGATIVE_INFINITY, Number.POSITIVE_INFINITY);
    if (st.flow.h1.size > 0) {
      pushSlice('h1', st.flow.h4.size > 0 ? h1Seam : Number.NEGATIVE_INFINITY, m15Seam);
    }
    if (st.flow.h4.size > 0) {
      pushSlice('h4', Number.NEGATIVE_INFINITY, Math.min(m15Seam, h1Seam));
    }
  }

  out.sort((a, b) => a[0] - b[0]);
  return out;
}

function packBuffer(st: SymbolBuffer): FrvpPackedFeed {
  const [k1Time, k1High, k1Low, k1Close, k1Vol, k1Buy] = packBars(st.k1);
  const [k5Time, k5High, k5Low, k5Close, k5Vol, k5Buy] = packBars(st.k5);
  const flowEntries = stitchFlow(st);
  let totalLen = 0;
  for (const [, , lvls] of flowEntries) totalLen += 3 + lvls.length * 4;
  const flowFlat = new Float64Array(totalLen);
  let pos = 0;
  for (const [ts, durMs, lvls] of flowEntries) {
    flowFlat[pos++] = ts;
    flowFlat[pos++] = durMs;
    flowFlat[pos++] = lvls.length;
    for (const [lo, hi, buy, sell] of lvls) {
      flowFlat[pos++] = lo;
      flowFlat[pos++] = hi;
      flowFlat[pos++] = buy;
      flowFlat[pos++] = sell;
    }
  }
  return { k1Time, k1High, k1Low, k1Close, k1Vol, k1Buy, k5Time, k5High, k5Low, k5Close, k5Vol, k5Buy, flowFlat };
}

function storeOf(market: string): SymbolBuffer {
  let st = cache.get(market);
  if (!st) {
    if (cache.size >= 6) {
      const oldest = cache.keys().next().value;
      if (oldest) cache.delete(oldest);
    }
    st = {
      k1: new Map(),
      k5: new Map(),
      flow: { m5: new Map(), m15: new Map(), h1: new Map(), h4: new Map() },
      flowLoaded: new Set(),
      flowMin: { m5: Infinity, m15: Infinity, h1: Infinity, h4: Infinity },
      min5: Infinity,
      loading: false,
      backfilling: false,
      k5Backfills: 0,
      lastRefresh: 0,
    };
    cache.set(market, st);
  }
  return st;
}

export class FrvpFeed {
  private market = '';
  private minNeedMs = Infinity;
  private onUpdate: (packed: FrvpPackedFeed) => void;

  constructor(onUpdate: (packed: FrvpPackedFeed) => void) {
    this.onUpdate = onUpdate;
  }

  private emitIfActive(market: string, st: SymbolBuffer): void {
    if (this.market === market) this.onUpdate(packBuffer(st));
  }

  private async ensureOlder(market: string, st: SymbolBuffer): Promise<void> {
    if (st.backfilling || !Number.isFinite(this.minNeedMs)) return;
    const needMs = this.minNeedMs;
    const tasks: Promise<void>[] = [];

    if (!st.flowLoaded.has('h1') && needMs < (Number.isFinite(st.flowMin.m15) ? st.flowMin.m15 : Date.now() - 40 * 3_600_000)) {
      st.flowLoaded.add('h1');
      tasks.push(
        fetchFlowHistory(market, 'h1').then((entries) => {
          if (!entries.length) return;
          for (const e of entries) {
            st.flow.h1.set(e.t, e.levels);
            if (e.t < st.flowMin.h1) st.flowMin.h1 = e.t;
          }
          this.emitIfActive(market, st);
        }),
      );
    }

    if (!st.flowLoaded.has('h4') && needMs < Date.now() - 18 * 86_400_000) {
      st.flowLoaded.add('h4');
      tasks.push(
        fetchFlowHistory(market, 'h4').then((entries) => {
          if (!entries.length) return;
          for (const e of entries) {
            st.flow.h4.set(e.t, e.levels);
            if (e.t < st.flowMin.h4) st.flowMin.h4 = e.t;
          }
          this.emitIfActive(market, st);
        }),
      );
    }

    if (st.k5.size > 0 && needMs < st.min5 + 300_000 && st.k5Backfills < 4) {
      st.k5Backfills += 1;
      tasks.push(
        fetchKlines(market, '5m', 1000, st.min5 - 1).then((bars) => {
          if (!bars.length) return;
          for (const b of bars) {
            st.k5.set(b.t, b);
            if (b.t < st.min5) st.min5 = b.t;
          }
          this.emitIfActive(market, st);
        }),
      );
    }

    if (tasks.length === 0) return;
    st.backfilling = true;
    try {
      await Promise.all(tasks);
    } finally {
      st.backfilling = false;
    }
    if (this.market === market && this.minNeedMs < st.min5 + 300_000 && st.k5Backfills < 4) {
      void this.ensureOlder(market, st);
    }
  }

  follow(market: string, minNeedMs: number): void {
    const info = symbolInfo(market);
    if (!info) return;
    const changed = this.market !== market;
    this.market = market;
    if (changed) {
      this.minNeedMs = Number.isFinite(minNeedMs) ? minNeedMs : Infinity;
    } else if (Number.isFinite(minNeedMs)) {
      this.minNeedMs = Math.min(this.minNeedMs, minNeedMs);
    }

    const st = storeOf(market);
    const now = Date.now();
    const needInit = st.k5.size === 0 || now - st.lastRefresh > 45_000;

    if (st.k5.size > 0 || st.k1.size > 0 || st.flow.m5.size > 0 || st.flow.m15.size > 0) {
      this.emitIfActive(market, st);
    }

    if (needInit && !st.loading) {
      st.loading = true;
      st.lastRefresh = now;
      const recordFlow = (iv: FlowInterval) =>
        fetchFlowHistory(market, iv).then((entries) => {
          st.flowLoaded.add(iv);
          if (!entries.length) return;
          for (const e of entries) {
            st.flow[iv].set(e.t, e.levels);
            if (e.t < st.flowMin[iv]) st.flowMin[iv] = e.t;
          }
          this.emitIfActive(market, st);
        });

      const jobs: Promise<void>[] = [
        fetchKlines(market, '5m', 1000, 0).then((bars) => {
          if (!bars.length) return;
          for (const b of bars) {
            st.k5.set(b.t, b);
            if (b.t < st.min5) st.min5 = b.t;
          }
          this.emitIfActive(market, st);
        }),
        fetchKlines(market, '1m', 1000, 0).then((bars) => {
          if (!bars.length) return;
          for (const b of bars) st.k1.set(b.t, b);
          this.emitIfActive(market, st);
        }),
        recordFlow('m5'),
        recordFlow('m15'),
      ];

      void Promise.allSettled(jobs).finally(() => {
        st.loading = false;
        if (this.market === market) {
          void this.ensureOlder(market, st);
        }
      });
    } else if (!st.loading) {
      void this.ensureOlder(market, st);
    }
  }
}
