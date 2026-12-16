/**
 * The formula module's alert rows (crates/frost-script-wasm): `alert <mark> <0|1> <text>`
 * from a run, `alerts <count>` from a description, read off sample text. The wasm
 * module is faked: it answers with the text it is given.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.endsWith('?url')) return { url: 'fake:url', shortCircuit: true };
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === 'fake:url') return { format: 'module', source: "export default 'x';", shortCircuit: true };
    return nextLoad(url, context);
  },
});

const { describeFormula, runBacktest, runFormula } = await import('./formula.ts');

/** A module whose every answer is `text`, with no values and no report. */
function answering(text: string): Parameters<typeof runFormula>[0] {
  const memory = new WebAssembly.Memory({ initial: 2 });
  const at = 65_536;
  const bytes = new TextEncoder().encode(text);
  new Uint8Array(memory.buffer, at, bytes.length).set(bytes);
  let free = 8;
  return {
    memory,
    fx_alloc: (len) => {
      const ptr = free;
      free += Math.ceil(len / 8) * 8 + 8;
      return ptr;
    },
    fx_free: () => undefined,
    fx_run: () => 1,
    fx_describe: () => 1,
    fx_backtest: () => 1,
    fx_text_ptr: () => at,
    fx_text_len: () => bytes.length,
    fx_values_ptr: () => 0,
    fx_values_len: () => 0,
    fx_report_ptr: () => 0,
    fx_report_len: () => 0,
  };
}

const bars = () => {
  const column = () => Float64Array.from([1]);
  return { time: column(), open: column(), high: column(), low: column(), close: column(), volume: column() };
};

/** A run of an EMA cross on whose newest bar the first alert holds. */
const RUN = 'pane\t0\nplot\tline\t-\tFast EMA\nmark\tUp\nalert\t2\t1\tEMA 9 crossed above EMA 21 at 101.5\nalert\t3\t0\t\n';
const ALERTS = [
  { mark: 2, fired: true, text: 'EMA 9 crossed above EMA 21 at 101.5' },
  { mark: 3, fired: false, text: '' },
];

test('a run gives its alerts beside its text', () => {
  const out = runFormula(answering(RUN), 'x', [], bars(), 2);
  assert.ok('alerts' in out);
  assert.deepEqual(out.alerts, ALERTS);
  assert.equal(out.meta, RUN);
});

test('a backtest gives them too', () => {
  const out = runBacktest(answering(RUN), 'x', [], bars(), 2, [], null, null);
  assert.ok('alerts' in out);
  assert.deepEqual(out.alerts, ALERTS);
});

test('a run with no alert gives none', () => {
  const out = runFormula(answering('pane\t0\n'), 'x', [], bars(), 2);
  assert.ok('alerts' in out);
  assert.deepEqual(out.alerts, []);
});

test('a description counts them', () => {
  const two = describeFormula(answering('pane\t0\nalerts\t2\n'), 'x');
  assert.ok(two.ok);
  assert.equal(two.alerts, 2);
  const none = describeFormula(answering('pane\t0\n'), 'x');
  assert.ok(none.ok);
  assert.equal(none.alerts, 0);
});
