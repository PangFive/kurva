/**
 * The alert engine as the browser runs it (`node:test`), over the built wasm in
 * ../wasm/rules: the loader and the typed wrappers of ./rules-engine.
 *
 *   node --experimental-transform-types --test src/lib/rules-engine.node.test.ts
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import type { PriceRule, PriceState } from './rules-engine.ts';

// `?url` is Vite's. The module is initialised from its bytes below, so the loader's address is never read.
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.endsWith('?url')) return { url: 'data:text/javascript,export default "unread"', shortCircuit: true };
    return nextResolve(specifier, context);
  },
});

const wasm = await import('../wasm/rules/rules.js');
wasm.initSync({ module: readFileSync(new URL('../wasm/rules/rules_bg.wasm', import.meta.url)) });
const { evalBars, evaluateRule, loadRulesEngine, previewRule, priceStep, rulesEngineReady, validateRule } = await import('./rules-engine.ts');

/** An alert fed one price at a time, keeping its state as the watcher does. */
function watcher(rule: PriceRule) {
  let state: PriceState | null = null;
  return (price: number, now: number): { fired: boolean; state: PriceState } => {
    const step = priceStep(rule, state, price, now);
    assert.ok(step.ok, JSON.stringify(step));
    state = step.state;
    return step;
  };
}

test('the engine says when it is loaded', async () => {
  assert.equal(rulesEngineReady(), false);
  assert.throws(() => priceStep({ condition: 'greater', level: 1, repeat: false }, null, 2, 0));
  await loadRulesEngine();
  assert.equal(rulesEngineReady(), true);
});

test('crossing up arms on the first price and fires on the cross', () => {
  const armed = watcher({ condition: 'crossing_up', level: 100, repeat: false });
  assert.equal(armed(99, 0).fired, false);
  assert.equal(armed(101, 1_000).fired, true);

  const above = watcher({ condition: 'crossing_up', level: 100, repeat: false });
  assert.equal(above(101, 0).fired, false, 'a first price past the level is no cross');
});

test('a one-time alert fires once and is done', () => {
  const step = watcher({ condition: 'crossing_up', level: 100, repeat: false });
  step(99, 0);
  const first = step(101, 1_000);
  assert.equal(first.fired, true);
  assert.equal(first.state.done, true);
  step(99, 100_000);
  assert.equal(step(101, 200_000).fired, false);
});

test('one firing every time waits to be re-armed, and for 60 s', () => {
  const step = watcher({ condition: 'crossing_up', level: 100, repeat: true });
  step(99, 0);
  assert.equal(step(101, 1_000).fired, true);
  assert.equal(step(101, 70_000).fired, false, 'never went back');
  step(99.9, 71_000);
  assert.equal(step(101, 72_000).fired, false, 'not back far enough (0.2%)');
  step(99, 73_000);
  assert.equal(step(101, 74_000).fired, true, 're-armed, and past the gap');

  // Re-armed inside the gap: the cross is held, and told when the gap is over.
  step(99, 75_000);
  const held = step(101, 76_000);
  assert.equal(held.fired, false);
  assert.equal(held.state.pending, 'up');
  assert.equal(step(101, 133_999).fired, false, '1 ms short of 60 s');
  assert.equal(step(101, 134_000).fired, true);
});

/** What the watcher starts from for an every-time alert that fired at `t` and has no kept state. */
const firedAt = (t: number): PriceState => ({ last: null, armed: false, firedAt: t, done: false });

test('an every-time alert seeded as fired is not told again until the price goes back', () => {
  const rule: PriceRule = { condition: 'greater', level: 100, repeat: true };
  const t = 1_000_000;

  const past = priceStep(rule, firedAt(t), 101, t + 120_000);
  assert.ok(past.ok, JSON.stringify(past));
  assert.equal(past.fired, false, 'still past the level after a reload');

  const back = priceStep(rule, past.state, 99.7, t + 121_000);
  assert.ok(back.ok, JSON.stringify(back));
  assert.equal(back.fired, false);

  const again = priceStep(rule, back.state, 101, t + 122_000);
  assert.ok(again.ok, JSON.stringify(again));
  assert.equal(again.fired, true, 're-armed, and past the gap');
});

test('without the seed the same price fires on first sight', () => {
  const step = priceStep({ condition: 'greater', level: 100, repeat: true }, null, 101, 1_120_000);
  assert.ok(step.ok, JSON.stringify(step));
  assert.equal(step.fired, true);
});

test('a price alert the engine does not read is refused, not thrown', () => {
  const step = priceStep({ condition: 'greater', level: 0, repeat: false }, null, 1, 0);
  assert.equal(step.ok, false);
});

const RSI = { v: 1, rows: [{ source: 'rsi/rsi', op: 'crossing_down', target: '30.0' }] };

test('a rule that reads has a key, a title and one way to be written', async () => {
  const got = await validateRule(RSI);
  assert.ok(got.ok, JSON.stringify(got));
  assert.equal(got.key, 'rsi:14/rsi crossing_down 30');
  assert.ok(got.title.length > 0);
  assert.deepEqual(got.rule.rows, [{ source: 'rsi:14/rsi', op: 'crossing_down', target: '30' }]);
  assert.equal(got.partial, undefined);
});

test('a rule silent for part of the time says why', async () => {
  const got = await validateRule({ v: 1, rows: [{ source: 'close', op: 'crossing_up', target: 'vwap:2/vwap' }], timeframe: '15m' });
  assert.ok(got.ok, JSON.stringify(got));
  assert.equal(got.partial, true);
  assert.ok(got.reason);
  assert.equal(got.partialRows?.[0]?.period, 'month');
});

test('garbage is refused, not thrown', async () => {
  for (const bad of ['nonsense', '', '{"v":1,"rows":[]}', {}]) {
    const got = await validateRule(bad);
    assert.equal(got.ok, false, JSON.stringify(bad));
    assert.ok(!got.ok && got.error.what.length > 0);
  }
});

/** Closed one-minute bars of these closes, in the engine's eight columns. */
function bars(closes: number[]): Float64Array {
  const n = closes.length;
  const flat = new Float64Array(n * 8);
  closes.forEach((close, i) => {
    [i * 60_000, close, close, close, close, 1, -1, -1].forEach((v, column) => {
      flat[column * n + i] = v;
    });
  });
  return flat;
}

test('a rule is weighed over closed bars, and looked back over', async () => {
  const rule = { v: 1, rows: [{ source: 'close', op: 'crossing_down', target: '10' }] };
  const weighed = await evaluateRule(rule, bars([12, 11, 9]));
  assert.ok(weighed.ok, JSON.stringify(weighed));
  assert.deepEqual([weighed.fired, weighed.bars, weighed.time, weighed.close, weighed.judgeable], [true, 3, 120_000, 9, true]);

  const back = await previewRule(rule, bars([12, 9, 12, 9]));
  assert.ok(back.ok, JSON.stringify(back));
  assert.deepEqual(back.fired, [60_000, 180_000]);
  assert.equal(back.from, 0);

  assert.equal((await evaluateRule(rule, new Float64Array(7))).ok, false);
  assert.ok((await evalBars()) > 0);
});
