/**
 * CoinGlass Legend historical footprint feed (`/api/feeds/orderflow`):
 * fetches up to 1000 bars per page for the active `(symbol, interval)` with
 * `endTime` backward pagination when scrolling, and packs the 7-column level
 * array `[price, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]` for WASM
 * `set_footprint_ext`.
 */
import { symbolOf } from './markets';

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

  hasHistory(): boolean {
    return this.barsByTime.size > 0;
  }

  reset(market: string, interval: string): void {
    const k = `${symbolOf(market).toUpperCase()}|${interval}`;
    if (k === this.key) return;
    this.key = k;
    this.barsByTime.clear();
    this.oldestLoaded = Infinity;
    this.noOlder = false;
  }

  /** Ensures latest page (and older pages up to `needBeforeMs` when scrolling left) is fetched. */
  async ensure(market: string, interval: string, needBeforeMs?: number): Promise<boolean> {
    this.reset(market, interval);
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
      const pageKey = `${sym}|${interval}|${endSec ?? 'latest'}`;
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
        const qs = `symbol=${encodeURIComponent(sym)}&interval=${encodeURIComponent(interval)}${endSec ? `&endTime=${endSec}` : ''}`;
        const res = await fetch(`/api/feeds/orderflow?${qs}`);
        if (!res.ok) break;
        const json = (await res.json()) as { ok?: boolean; bars?: FlowHistoryBar[] };
        if (!json.ok || !Array.isArray(json.bars) || json.bars.length === 0) {
          if (endSec !== undefined) this.noOlder = true;
          break;
        }
        if (`${sym}|${interval}` !== this.key) break;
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
    for (const b of bars) {
      if (b.t < this.oldestLoaded) this.oldestLoaded = b.t;
      this.barsByTime.set(b.t, b);
    }
  }

  /**
   * Merges the history's bars with this browser's recorded ones. The history wins
   * wherever it has the bar: a recording may have started or stopped part way
   * through one (an earlier visit today, a tab put to sleep), and a part of a bar
   * would put its delta, and the day's running delta after it, wrong. A recorded
   * bar fills a time the history lacks, and the newest bar where it holds more.
   */
  pack(recorded?: { time: number; levels: [number, number, number][]; maxDelta?: number; minDelta?: number }[]): {
    flat: Float64Array;
    grid: number;
    count: number;
  } {
    const merged = new Map<number, { time: number; maxD: number; minD: number; rowHeight: number; levels: [number, number, number, number, number, number, number][] }>();
    let step = Infinity;

    for (const b of this.barsByTime.values()) {
      const levels: [number, number, number, number, number, number, number][] = [];
      let run = 0;
      let maxD = 0;
      let minD = 0;
      // The bar's own row height, its first row's as the reference reads it: some bars come coarser.
      const head = b.levels[0];
      const rowHeight = head ? Math.max(0, head[1] - head[0]) : 0;
      for (const lv of b.levels) {
        const [lo, hi, buy, sell, bu, su, bc, sc] = lv;
        if (hi > lo && hi - lo < step) step = hi - lo;
        run += buy - sell;
        if (run > maxD) maxD = run;
        if (run < minD) minD = run;
        levels.push([lo, buy, sell, bu, su, bc, sc]);
      }
      levels.sort((a, b) => a[0] - b[0]);
      if (levels.length > 0) merged.set(b.t, { time: b.t, maxD, minD, rowHeight, levels });
    }

    const newest = Math.max(-Infinity, ...this.barsByTime.keys());
    if (recorded) {
      for (const r of recorded) {
        if (!r.levels.length) continue;
        const held = merged.get(r.time);
        if (held) {
          if (r.time < newest) continue;
          const theirs = held.levels.reduce((s, lv) => s + lv[1] + lv[2], 0);
          const ours = r.levels.reduce((s, [, buy, sell]) => s + buy + sell, 0);
          if (ours <= theirs) continue;
        }
        const levels: [number, number, number, number, number, number, number][] = r.levels.map(([p, buy, sell]) => [
          p,
          buy,
          sell,
          buy * p,
          sell * p,
          0,
          0,
        ]);
        merged.set(r.time, {
          time: r.time,
          maxD: r.maxDelta ?? 0,
          minD: r.minDelta ?? 0,
          rowHeight: 0,
          levels,
        });
      }
    }

    const sorted = [...merged.values()].sort((a, b) => a.time - b.time);
    let len = 0;
    for (const b of sorted) len += 5 + b.levels.length * 7;
    const flat = new Float64Array(len);
    let p = 0;
    for (const b of sorted) {
      flat[p++] = b.time;
      flat[p++] = b.levels.length;
      flat[p++] = b.maxD;
      flat[p++] = b.minD;
      flat[p++] = b.rowHeight;
      for (const lv of b.levels) {
        flat[p++] = lv[0];
        flat[p++] = lv[1];
        flat[p++] = lv[2];
        flat[p++] = lv[3];
        flat[p++] = lv[4];
        flat[p++] = lv[5];
        flat[p++] = lv[6];
      }
    }
    return { flat, grid: Number.isFinite(step) ? step : 5, count: sorted.length };
  }
}
