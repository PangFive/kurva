/**
 * U83 behaviour tests (`node:test`):
 * - All JS folding paths (`foldMinutes`, `fetchFootprint`, `MinuteBook` + `toMinute` + `SeenBars`,
 *   and `FlowHistoryFeed.pack`) fold levels in coins (never multiplying by price in JS).
 * - Single footprint unit setting: `footprintUnitPatch` and `withFootprintUnit` keep the toolbar
 *   unit selector, `footprintConfig` string, and `FootprintSettings` dialog synchronized from one
 *   setting (`panel.footprintUnit`).
 * - End-to-end verification through the compiled Rust WASM `ChartEngine`: 2 BTC bought and 1 BTC
 *   sold at 46,000 produces buy = 92,000, sell = 46,000, delta = 46,000 (not 4,232,000,000 /
 *   2,116,000,000) across all three data paths:
 *     1) Server history (`fetchFootprint` -> `flatten` -> `set_footprint`)
 *     2) Browser recording (`foldMinutes` -> `FlowHistoryFeed.pack` -> `set_footprint_ext`,
 *        and standalone recording `flatten` -> `set_footprint`)
 *     3) Live trades (`MinuteBook` -> `toMinute` -> `foldMinutes` -> `SeenBars` -> `flatten` -> `set_footprint`)
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (specifier.startsWith('.')) {
        for (const ext of ['.ts', '.tsx']) {
          try {
            return nextResolve(specifier + ext, context);
          } catch {
            // try next extension
          }
        }
      }
      throw err;
    }
  },
});

class StubOffscreenCtx2D {
  font = '';
  fillStyle = '';
  strokeStyle = '';
  lineWidth = 1;
  textAlign = 'left';
  textBaseline = 'alphabetic';
  readonly texts: string[] = [];

  constructor() {
    return new Proxy(this, {
      get(target, prop, receiver) {
        if (prop in target) return Reflect.get(target, prop, receiver);
        if (typeof prop === 'string') {
          if (prop === 'fillText') {
            return (text: string) => {
              target.texts.push(String(text));
            };
          }
          if (prop === 'createImageData') {
            return (w: number, h: number) => ({ width: w, height: h, data: new Uint8ClampedArray(w * h * 4) });
          }
          return () => {};
        }
        return undefined;
      },
    });
  }

  measureText(text: string): { width: number } {
    return { width: text.length * 7 };
  }
}
class StubOffscreenCanvas {
  width = 800;
  height = 600;
  getContext(kind: string): StubOffscreenCtx2D | null {
    return kind === '2d' ? new StubOffscreenCtx2D() : null;
  }
}
(globalThis as unknown as { OffscreenCanvasRenderingContext2D: unknown }).OffscreenCanvasRenderingContext2D =
  StubOffscreenCtx2D;
(globalThis as unknown as { OffscreenCanvas: unknown }).OffscreenCanvas = StubOffscreenCanvas;

const { ChartEngine, initSync } = await import('../wasm/pkg/muara_wasm.js');
initSync({ module: readFileSync(new URL('../wasm/pkg/muara_wasm_bg.wasm', import.meta.url)) });

const {
  SeenBars,
  fetchFootprint,
  flatten,
  foldMinutes,
  footprintUnitPatch,
  withFootprintUnit,
} = await import('./footprint.ts');
const { FlowHistoryFeed } = await import('./flow-history-feed.ts');
const { MinuteBook, toMinute } = await import('./fp-minutes.ts');

const SAVED_DIALOG_CFG = 'coin;delta;0;1;1;1;75;1;300;0;3;1;1;0;0;1;0;0;0;100;#3ea20a;#ae0505;#ffffff9d;md;1m,5m,15m,1h';

const BAR_TIME = 1_700_000_040_000; // aligned to 1m (60_000 ms)
const HOUR_TIME = 1_700_002_800_000; // aligned to 1h (3_600_000 ms)
const PRICE = 46_000;

function makeEngine(tf = '1m', barTime = BAR_TIME): InstanceType<typeof ChartEngine> {
  const mkCanvas = () => new StubOffscreenCanvas() as unknown as OffscreenCanvas;
  const engine = new ChartEngine(mkCanvas(), mkCanvas(), mkCanvas(), tf, true);
  engine.resize(800, 600, 1);
  engine.set_candles(
    Float64Array.of(barTime),
    Float64Array.of(PRICE),
    Float64Array.of(PRICE + 10),
    Float64Array.of(PRICE - 10),
    Float64Array.of(PRICE + 5),
    Float64Array.of(3),
    Float64Array.of(2),
  );
  engine.set_footprint_shown(true);
  return engine;
}

test('U83: folding functions always keep levels in coins even if passed unit=usd, and FlowHistoryFeed packs single-multiplied USD extras', async () => {
  const realFetch = globalThis.fetch;
  const historyUrls: string[] = [];

  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    historyUrls.push(u);
    if (u.includes('/api/footprint/history')) {
      return Promise.resolve(
        new Response(
          JSON.stringify({
            grid: 10,
            fitted: true,
            bars: [{ time: HOUR_TIME, levels: [[PRICE, 2, 1]], maxDelta: 1, minDelta: 0 }],
          }),
          { status: 200 },
        ),
      );
    }
    return Promise.resolve(
      new Response(
        JSON.stringify({
          tick: 10,
          bars: [{ at: BAR_TIME, levels: [[PRICE, 2, 1]] }],
        }),
        { status: 200 },
      ),
    );
  }) as typeof fetch;

  try {
    // 1) foldMinutes folds in coins even when caller passes unit: 'usd'.
    const folded = foldMinutes([{ at: BAR_TIME, levels: [[PRICE, 2, 1]] }], 10, 60_000, {
      ticks: 0,
      unit: 'usd',
    });
    assert.deepEqual(folded.bars, [{ time: BAR_TIME, levels: [[PRICE, 2, 1]], maxDelta: 1, minDelta: 0 }]);

    // 2) fetchFootprint (minutes path & hourly path) always requests and folds in coins.
    const minFp = await fetchFootprint('binance-perp:BTCUSDT', 60_000, BAR_TIME, BAR_TIME + 60_000, {
      ticks: 0,
      unit: 'usd',
    });
    assert.deepEqual(minFp.bars, [{ time: BAR_TIME, levels: [[PRICE, 2, 1]], maxDelta: 1, minDelta: 0 }]);

    const hourFp = await fetchFootprint('binance-perp:BTCUSDT', 3_600_000, HOUR_TIME, HOUR_TIME + 3_600_000, {
      ticks: 0,
      unit: 'usd',
    });
    assert.ok(
      historyUrls.some((u) => u.includes('/api/footprint/history') && u.includes('unit=coins')),
      'hourly history endpoint is always queried with unit=coins',
    );
    assert.deepEqual(hourFp.bars[0]?.levels, [[PRICE, 2, 1]]);

    // 3) Browser-recorded bars packed by FlowHistoryFeed store [price, 2, 1, 92000, 46000, 0, 0].
    const feed = new FlowHistoryFeed();
    const packed = feed.pack(folded.bars);
    assert.deepEqual(
      Array.from(packed.flat),
      [BAR_TIME, 1, 1, 0, 0, PRICE, 2, 1, 92_000, 46_000, 0, 0],
      'packed 7-column level holds coins (2, 1) and single-multiplied USD (92_000, 46_000)',
    );
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('U83: toolbar unit selector and FootprintSettings dialog share one authoritative footprintUnit setting', () => {
  // Starting with custom FootprintSettings already saved (where p[0] was previously stuck on 'coin'):
  let panel: { footprintUnit: string; footprintConfig?: string } = {
    footprintUnit: 'coins',
    footprintConfig: SAVED_DIALOG_CFG,
  };
  assert.ok(panel.footprintConfig!.startsWith('coin;'));

  // Toolbar unit selector switches to USD -> updates footprintUnit AND synchronizes footprintConfig!
  panel = { ...panel, ...footprintUnitPatch(panel.footprintConfig, 'usd') };
  assert.equal(panel.footprintUnit, 'usd');
  assert.ok(panel.footprintConfig!.startsWith('usd;'));
  assert.equal(withFootprintUnit(panel.footprintConfig, panel.footprintUnit).split(';')[0], 'usd');
  assert.equal(panel.footprintConfig!.split(';')[6], '75', 'other settings preserved');

  // Toolbar unit selector switches to Trades -> updates both footprintUnit and p[0]!
  panel = { ...panel, ...footprintUnitPatch(panel.footprintConfig, 'trades') };
  assert.equal(panel.footprintUnit, 'trades');
  assert.equal(panel.footprintConfig!.split(';')[0], 'trades');

  // Even if an older saved workspace had stale `coin;...` in footprintConfig while footprintUnit is `usd`,
  // withFootprintUnit drives the engine from the single footprintUnit setting.
  assert.equal(withFootprintUnit('coin;delta;0;1', 'usd'), 'usd;delta;0;1');
  assert.equal(withFootprintUnit('usd;delta;0;1', 'trades'), 'trades;delta;0;1');
  assert.equal(withFootprintUnit(undefined, 'usd').split(';')[0], 'usd');
});

test('U83: end-to-end Rust WASM ChartEngine reports buy=92,000 / sell=46,000 / delta=46,000 on history, browser recording, and live paths', async () => {
  const realFetch = globalThis.fetch;
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    if (u.includes('/api/feeds/orderflow')) {
      const prevTime = BAR_TIME - 60_000;
      // The feed's newest row is its forming one and is left out (the tape owns it): the recorded bar at BAR_TIME
      // is merged where the feed has a newer row after it, and the older row is packed as it is.
      const levels = [[PRICE, PRICE + 10, 1, 0.5, 46_000, 23_000, 4, 2]];
      return Promise.resolve(
        new Response(
          JSON.stringify({
            ok: true,
            bars: [
              { t: prevTime, levels },
              { t: BAR_TIME + 60_000, levels },
            ],
          }),
          { status: 200 },
        ),
      );
    }
    return Promise.resolve(
      new Response(
        JSON.stringify({
          tick: 10,
          bars: [{ at: BAR_TIME, levels: [[PRICE, 2, 1]] }],
        }),
        { status: 200 },
      ),
    );
  }) as typeof fetch;

  try {
    const usdPatch = footprintUnitPatch(SAVED_DIALOG_CFG, 'usd');
    const usdEngineCfg = withFootprintUnit(usdPatch.footprintConfig, usdPatch.footprintUnit);
    const coinsPatch = footprintUnitPatch(usdPatch.footprintConfig, 'coins');
    const coinsEngineCfg = withFootprintUnit(coinsPatch.footprintConfig, coinsPatch.footprintUnit);

    // Path 1: History (`fetchFootprint` -> `flatten` -> `set_footprint`)
    {
      const engine = makeEngine('1m', BAR_TIME);
      try {
        const fp = await fetchFootprint('binance-perp:BTCUSDT', 60_000, BAR_TIME, BAR_TIME + 60_000, {
          ticks: 0,
          unit: 'coins',
        });
        engine.set_footprint(flatten(fp.bars), fp.grid, fp.fitted);
        engine.set_footprint_config(usdEngineCfg);
        engine.draw(BAR_TIME);

        const factsUsd = JSON.parse(engine.footprint_bar(BAR_TIME)) as {
          buy: number;
          sell: number;
          delta: number;
          volume: number;
        };
        assert.equal(factsUsd.buy, 92_000, 'history path USD buy');
        assert.equal(factsUsd.sell, 46_000, 'history path USD sell');
        assert.equal(factsUsd.delta, 46_000, 'history path USD delta');
        assert.equal(factsUsd.volume, 138_000, 'history path USD volume');

        engine.set_footprint_config(coinsEngineCfg);
        engine.draw(BAR_TIME);
        const factsCoins = JSON.parse(engine.footprint_bar(BAR_TIME)) as {
          buy: number;
          sell: number;
          delta: number;
        };
        assert.deepEqual(
          { buy: factsCoins.buy, sell: factsCoins.sell, delta: factsCoins.delta },
          { buy: 2, sell: 1, delta: 1 },
          'switching toolbar unit back to coins converts same bars without reload',
        );
      } finally {
        engine.free();
      }
    }

    // Path 2: Browser recording (`foldMinutes` -> `FlowHistoryFeed.pack` -> `set_footprint_ext`)
    {
      const engine = makeEngine('1m', BAR_TIME);
      engine.set_candles(
        Float64Array.of(BAR_TIME - 60_000, BAR_TIME),
        Float64Array.of(PRICE, PRICE),
        Float64Array.of(PRICE + 10, PRICE + 10),
        Float64Array.of(PRICE - 10, PRICE - 10),
        Float64Array.of(PRICE + 5, PRICE + 5),
        Float64Array.of(1.5, 3),
        Float64Array.of(1, 2),
      );
      try {
        const flowHistory = new FlowHistoryFeed();
        await flowHistory.ensure('binance-perp:BTCUSDT', '1m');
        const recorded = foldMinutes([{ at: BAR_TIME, levels: [[PRICE, 2, 1]] }], 10, 60_000, {
          ticks: 0,
          unit: 'coins',
        });
        const packed = flowHistory.pack(recorded.bars);
        engine.set_footprint_ext(packed.flat, packed.grid, true);
        engine.set_footprint_config(usdEngineCfg);
        engine.draw(BAR_TIME);

        const factsUsd = JSON.parse(engine.footprint_bar(BAR_TIME)) as {
          buy: number;
          sell: number;
          delta: number;
          volume: number;
        };
        assert.equal(factsUsd.buy, 92_000, 'browser recording path USD buy');
        assert.equal(factsUsd.sell, 46_000, 'browser recording path USD sell');
        assert.equal(factsUsd.delta, 46_000, 'browser recording path USD delta');
        assert.equal(factsUsd.volume, 138_000, 'browser recording path USD volume');
      } finally {
        engine.free();
      }
    }

    // Path 3: Live forming bar (`MinuteBook` -> `toMinute` -> `foldMinutes` -> `SeenBars` -> `flatten` -> `set_footprint`)
    {
      const engine = makeEngine('1m', BAR_TIME);
      try {
        const book = new MinuteBook(10, BAR_TIME);
        book.add(BAR_TIME + 1_000, PRICE, 2, true);
        book.add(BAR_TIME + 2_000, PRICE, 1, false);
        const minutes = [...book.minutes].map(([at, levels]) => toMinute(at, levels, 10));
        const liveBar = foldMinutes(minutes, 10, 60_000, { ticks: 0, unit: 'coins' }, 1).bars.find(
          (b) => b.time === BAR_TIME,
        );
        const bars = new SeenBars(60_000).over([], liveBar, BAR_TIME);
        engine.set_footprint(flatten(bars), 10, true);
        engine.set_footprint_config(usdEngineCfg);
        engine.draw(BAR_TIME);

        const factsUsd = JSON.parse(engine.footprint_bar(BAR_TIME)) as {
          buy: number;
          sell: number;
          delta: number;
          volume: number;
        };
        assert.equal(factsUsd.buy, 92_000, 'live path USD buy');
        assert.equal(factsUsd.sell, 46_000, 'live path USD sell');
        assert.equal(factsUsd.delta, 46_000, 'live path USD delta');
        assert.equal(factsUsd.volume, 138_000, 'live path USD volume');
      } finally {
        engine.free();
      }
    }
  } finally {
    globalThis.fetch = realFetch;
  }
});
