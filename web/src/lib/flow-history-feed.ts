/**
 * CoinGlass Legend historical footprint feed (`/api/feeds/orderflow`):
 * fetches up to 1000 bars per page for the active `(symbol, interval)` with
 * `endTime` backward pagination when scrolling, and packs the 7-column level
 * array `[price, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]` for WASM
 * `set_footprint_ext`.
 */
import { parseMarket, symbolOf } from './markets';

export interface FlowHistoryBar {
  t: number;
  levels: [number, number, number, number, number, number, number, number][]; // [lo, hi, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]
}

export class FlowHistoryFeed {
  private pages = new Map<string, FlowHistoryBar[]>();
  private loadingKeys = new Set<string>();
  private barsByTime = new Map<number, FlowHistoryBar>();
  private key = '';
  private oldestLoaded = Infinity;
  private noOlder = false;
  /** The history packed, made again only when its bars change; `version` counts those changes. */
  private hist: { flat: Float64Array; bars: { time: number; off: number; len: number; vol: number }[]; grid: number } | null = null;
  private version = 0;
  /** What the worker was last sent: the history it was packed from, and where its first recorded bar went. */
  private sent: { version: number; firstOff: number } | null = null;

  hasHistory(): boolean {
    return this.barsByTime.size > 0;
  }

  reset(market: string, interval: string): void {
    // The market, venue and all: the same symbol on two exchanges is two footprints.
    const k = `${market}|${interval}`;
    if (k === this.key) return;
    this.key = k;
    // Another market's or timeframe's pages are let go: only this one's are read again.
    for (const pageKey of [...this.pages.keys()]) if (!pageKey.startsWith(`${k}|`)) this.pages.delete(pageKey);
    this.barsByTime.clear();
    this.hist = null;
    this.version += 1;
    this.oldestLoaded = Infinity;
    this.noOlder = false;
  }

  /** Ensures latest page (and older pages up to `needBeforeMs` when scrolling left) is fetched. */
  async ensure(market: string, interval: string, needBeforeMs?: number): Promise<boolean> {
    this.reset(market, interval);
    const venue = parseMarket(market)?.venue;
    if (!venue || venue === 'index' || venue === 'idx') return false;
    const sym = symbolOf(market).toUpperCase();
    let anyAdded = false;
    const maxPages = needBeforeMs !== undefined ? 4 : 1;
    for (let page = 0; page < maxPages; page++) {
      if (this.noOlder && this.barsByTime.size > 0) break;
      if (needBeforeMs !== undefined && Number.isFinite(this.oldestLoaded) && needBeforeMs >= this.oldestLoaded) break;
      const endSec =
        needBeforeMs !== undefined && needBeforeMs < this.oldestLoaded && Number.isFinite(this.oldestLoaded)
          ? Math.floor(this.oldestLoaded / 1000)
          : undefined;
      if (page > 0 && !endSec) break;
      const pageKey = `${market}|${interval}|${endSec ?? 'latest'}`;
      if (this.pages.has(pageKey)) {
        const cached = this.pages.get(pageKey)!;
        const prevOldest = this.oldestLoaded;
        this.ingest(cached);
        if (this.oldestLoaded >= prevOldest && endSec !== undefined) this.noOlder = true;
        if (endSec === undefined) break;
        continue;
      }
      if (this.loadingKeys.has(pageKey)) break;
      this.loadingKeys.add(pageKey);
      try {
        const qs = `symbol=${encodeURIComponent(sym)}&market=${encodeURIComponent(market)}&interval=${encodeURIComponent(interval)}${endSec ? `&endTime=${endSec}` : ''}`;
        const res = await fetch(`/api/feeds/orderflow?${qs}`);
        if (!res.ok) break;
        const json = (await res.json()) as { ok?: boolean; bars?: FlowHistoryBar[] };
        if (!json.ok || !Array.isArray(json.bars) || json.bars.length === 0) {
          if (endSec !== undefined) this.noOlder = true;
          break;
        }
        if (`${market}|${interval}` !== this.key) break;
        const prevOldest = this.oldestLoaded;
        this.pages.set(pageKey, json.bars);
        this.ingest(json.bars);
        if (this.oldestLoaded >= prevOldest && endSec !== undefined) {
          this.noOlder = true;
          break;
        }
        anyAdded = true;
        if (needBeforeMs === undefined) break;
      } catch {
        break;
      } finally {
        this.loadingKeys.delete(pageKey);
      }
    }
    return anyAdded;
  }

  private ingest(bars: FlowHistoryBar[]): void {
    let changed = false;
    for (const b of bars) {
      if (b.t < this.oldestLoaded) this.oldestLoaded = b.t;
      if (this.barsByTime.get(b.t) !== b) {
        this.barsByTime.set(b.t, b);
        changed = true;
      }
    }
    if (changed) {
      this.hist = null;
      this.version += 1;
    }
  }

  /** The history's bars packed once, oldest first, each bar's place in the flat and its volume. */
  private histPack(): { flat: Float64Array; bars: { time: number; off: number; len: number; vol: number }[]; grid: number } {
    if (this.hist) return this.hist;
    let step = Infinity;
    const rows: { time: number; maxD: number; minD: number; rowHeight: number; vol: number; levels: [number, number, number, number, number, number, number][] }[] = [];
    for (const b of this.barsByTime.values()) {
      const levels: [number, number, number, number, number, number, number][] = [];
      let run = 0;
      let maxD = 0;
      let minD = 0;
      let vol = 0;
      // The bar's own row height, its first row's as the reference reads it: some bars come coarser.
      const head = b.levels[0];
      const rowHeight = head ? Math.max(0, head[1] - head[0]) : 0;
      for (const lv of b.levels) {
        const [lo, hi, buy, sell, bu, su, bc, sc] = lv;
        if (hi > lo && hi - lo < step) step = hi - lo;
        run += buy - sell;
        if (run > maxD) maxD = run;
        if (run < minD) minD = run;
        vol += buy + sell;
        levels.push([lo, buy, sell, bu, su, bc, sc]);
      }
      levels.sort((a, b) => a[0] - b[0]);
      if (levels.length > 0) rows.push({ time: b.t, maxD, minD, rowHeight, vol, levels });
    }
    rows.sort((a, b) => a.time - b.time);
    let total = 0;
    for (const r of rows) total += 5 + r.levels.length * 7;
    const flat = new Float64Array(total);
    const bars: { time: number; off: number; len: number; vol: number }[] = [];
    let p = 0;
    for (const r of rows) {
      const off = p;
      flat[p++] = r.time;
      flat[p++] = r.levels.length;
      flat[p++] = r.maxD;
      flat[p++] = r.minD;
      flat[p++] = r.rowHeight;
      for (const lv of r.levels) for (const v of lv) flat[p++] = v;
      bars.push({ time: r.time, off, len: p - off, vol: r.vol });
    }
    this.hist = { flat, bars, grid: Number.isFinite(step) ? step : 5 };
    return this.hist;
  }

  /** What the worker was last sent of this feed is no longer what it holds: the next pack is whole. */
  forgetSent(): void {
    this.sent = null;
  }

  /**
   * Merges the history's bars with this browser's recorded ones. The history wins
   * wherever it has the bar: a recording may have started or stopped part way
   * through one (an earlier visit today, a tab put to sleep), and a part of a bar
   * would put its delta, and the day's running delta after it, wrong. A recorded
   * bar fills a time the history lacks, and the newest bar where it holds more.
   *
   * The history is packed once (it is days of bars), and only what follows the
   * first place a recorded bar went in, now or the last time, is packed again:
   * `flat` is that part, to go after the first `keep` numbers the worker holds.
   */
  pack(recorded?: { time: number; levels: [number, number, number][]; maxDelta?: number; minDelta?: number }[]): {
    flat: Float64Array;
    keep: number;
    grid: number;
    count: number;
  } {
    const h = this.histPack();
    const bars = h.bars;
    const at = new Map<number, number>();
    bars.forEach((b, i) => at.set(b.time, i));
    const newest = bars.length ? bars[bars.length - 1]!.time : -Infinity;
    // The recorded bars that go in, and the history bars they take the place of.
    const picks: { time: number; levels: [number, number, number][]; maxD: number; minD: number }[] = [];
    const replaced = new Set<number>();
    for (const r of recorded ?? []) {
      if (!r.levels.length) continue;
      const i = at.get(r.time);
      if (i !== undefined) {
        if (r.time < newest) continue;
        const ours = r.levels.reduce((s, [, buy, sell]) => s + buy + sell, 0);
        if (ours <= bars[i]!.vol) continue;
        replaced.add(i);
      }
      picks.push({ time: r.time, levels: r.levels, maxD: r.maxDelta ?? 0, minD: r.minDelta ?? 0 });
    }
    picks.sort((a, b) => a.time - b.time);
    // Up to the first recorded bar, the output is the history as packed.
    const firstAt = (time: number) => {
      let lo = 0;
      let hi = bars.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (bars[mid]!.time < time) lo = mid + 1;
        else hi = mid;
      }
      return lo;
    };
    const firstIdx = picks.length ? firstAt(picks[0]!.time) : bars.length;
    const firstOff = firstIdx < bars.length ? bars[firstIdx]!.off : h.flat.length;
    const same = this.sent !== null && this.sent.version === this.version;
    const keep = same ? Math.min(this.sent!.firstOff, firstOff) : 0;
    let startIdx = firstAt(Infinity);
    for (let i = 0; i < bars.length; i++) {
      if (bars[i]!.off >= keep) {
        startIdx = i;
        break;
      }
    }
    // The part past `keep`: the history's bars from there, and the recorded ones in their places.
    let len = 0;
    for (let i = startIdx; i < bars.length; i++) if (!replaced.has(i)) len += bars[i]!.len;
    for (const r of picks) len += 5 + r.levels.length * 7;
    const flat = new Float64Array(len);
    let p = 0;
    let j = 0;
    const putPick = (r: (typeof picks)[number]) => {
      flat[p++] = r.time;
      flat[p++] = r.levels.length;
      flat[p++] = r.maxD;
      flat[p++] = r.minD;
      flat[p++] = 0;
      for (const [price, buy, sell] of r.levels) {
        flat[p++] = price;
        flat[p++] = buy;
        flat[p++] = sell;
        flat[p++] = buy * price;
        flat[p++] = sell * price;
        flat[p++] = 0;
        flat[p++] = 0;
      }
    };
    for (let i = startIdx; i < bars.length; i++) {
      const b = bars[i]!;
      while (j < picks.length && picks[j]!.time < b.time) putPick(picks[j++]!);
      if (j < picks.length && picks[j]!.time === b.time) {
        if (replaced.has(i)) {
          putPick(picks[j++]!);
          continue;
        }
      }
      flat.set(h.flat.subarray(b.off, b.off + b.len), p);
      p += b.len;
    }
    while (j < picks.length) putPick(picks[j++]!);
    this.sent = { version: this.version, firstOff };
    return { flat, keep, grid: h.grid, count: bars.length - replaced.size + picks.length };
  }
}
