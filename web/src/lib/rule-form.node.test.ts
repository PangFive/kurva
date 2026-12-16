/**
 * The rule form's rows put into the engine's words (`node:test`), over a sample
 * of the engine's catalogue, and over the built engine's own where the wasm in
 * ../wasm/rules has one.
 *
 *   node --experimental-transform-types --test src/lib/rule-form.node.test.ts
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { buildRule, fill, newRow, pickSource, rowWords, withKind, withOp, withSource, type CatalogParam, type RowDraft, type RuleCatalog } from './rule-form.ts';

const p = (name: string, def: number): CatalogParam => ({ name, label: name, default: def, min: 0, max: 1000, step: 1 });
const level = [
  { kind: 'value' as const, token: '{value}', params: [p('value', 0)] },
  { kind: 'source' as const, token: '{source}', params: [] },
  { kind: 'average' as const, token: '{times}x{length}', params: [p('times', 2), p('length', 20)] },
];
const op = (id: string, targets: RuleCatalog['ops'][number]['targets'], more: Partial<RuleCatalog['ops'][number]> = {}) => ({ id, label: id, token: id, params: [], needsTarget: true, needsStudy: false, targets, ...more });

const CATALOG: RuleCatalog = {
  v: 1,
  sources: [
    { id: 'close', label: 'Close', group: 'Price', token: 'close', params: [] },
    { id: 'volume', label: 'Volume', group: 'Volume', token: 'volume', params: [] },
    { id: 'ema/ema', label: 'EMA', group: 'Trend', token: 'ema:{length}/ema', params: [p('length', 9)] },
    { id: 'rsi/rsi', label: 'RSI', group: 'Momentum', token: 'rsi:{length}/rsi', params: [p('length', 14)] },
    { id: 'cvd/ema', label: 'CVD average', group: 'Delta', token: 'cvd:{reset}:0:{smooth}/ema', params: [p('reset', 1), p('smooth', 9)], runningTotalWhen: { reset: 0 } },
  ],
  ops: [
    op('crossing', level),
    op('crossing_down', level),
    op('greater', level),
    op('entering', [{ kind: 'channel', token: '{low}..{high}', params: [p('low', 30), p('high', 70)] }]),
    op('moving_up', [{ kind: 'percent', token: '{percent}', params: [p('percent', 1)] }], { token: 'moving_up:{bars}', params: [p('bars', 12)], needsTarget: false }),
    op('bull_div', [{ kind: 'pivots', token: '{left}:{right}:{span}', params: [p('left', 5), p('right', 5), p('span', 60)] }], { needsTarget: false, needsStudy: true }),
  ],
};

const words = (row: RowDraft) => rowWords(CATALOG, row);

test('a template takes each input, and is nothing while one is blank or not a number', () => {
  assert.equal(fill('cvd:{reset}:0:{smooth}/ema', { reset: '1', smooth: ' 9 ' }), 'cvd:1:0:9/ema');
  assert.equal(fill('{times}x{length}', { times: '2.50', length: '20' }), '2.5x20');
  assert.equal(fill('close', {}), 'close');
  for (const typed of ['', '  ', '-', '1,5', 'abc', 'Infinity']) assert.equal(fill('{value}', { value: typed }), null, typed);
  assert.equal(fill('{value}', {}), null);
});

test('a new row is RSI crossing down 30', () => {
  assert.deepEqual(words(newRow(CATALOG)), { source: 'rsi:14/rsi', op: 'crossing_down', target: '30' });
});

test('every form of the third word', () => {
  const row = newRow(CATALOG);
  assert.equal(words(withKind(CATALOG, row, 'source'))?.target, 'ema:9/ema');
  assert.equal(words(withKind(CATALOG, withSource(CATALOG, row, 'volume'), 'average'))?.target, '2x20');
  assert.deepEqual(words(withOp(CATALOG, row, 'moving_up')), { source: 'rsi:14/rsi', op: 'moving_up:12', target: '1' });
  assert.equal(words(withOp(CATALOG, row, 'bull_div'))?.target, '5:5:60');
});

test('a channel bound is a number or a line', () => {
  const row = withOp(CATALOG, newRow(CATALOG), 'entering');
  assert.equal(words(row)?.target, '30..70');
  assert.equal(words({ ...row, high: pickSource(CATALOG, 'ema/ema') })?.target, '30..ema:9/ema');
  assert.equal(words({ ...row, low: pickSource(CATALOG, 'close'), high: pickSource(CATALOG, 'ema/ema') })?.target, 'close..ema:9/ema');
  // The blank number behind a bound that is a line is not asked for.
  assert.equal(words({ ...row, targetValues: { low: '', high: '70' }, low: pickSource(CATALOG, 'close') })?.target, 'close..70');
  assert.equal(words({ ...row, targetValues: { low: '', high: '70' } }), null);
});

test('a condition keeps the third word it can, and starts over where it cannot', () => {
  const typed = { ...newRow(CATALOG), targetValues: { value: '25' } };
  assert.equal(words(withOp(CATALOG, typed, 'greater'))?.target, '25');
  const channel = withOp(CATALOG, typed, 'entering');
  assert.equal(channel.kind, 'channel');
  assert.equal(words(withOp(CATALOG, channel, 'greater'))?.target, '0');
});

test('a price or volume field gives up a condition that reads only a study', () => {
  const divergence = withOp(CATALOG, newRow(CATALOG), 'bull_div');
  assert.equal(withSource(CATALOG, divergence, 'ema/ema').op, 'bull_div');
  const field = withSource(CATALOG, divergence, 'close');
  assert.equal(field.op, 'crossing');
  assert.deepEqual(words(field), { source: 'close', op: 'crossing', target: '0' });
});

test('the rule is its rows, or nothing while one is not filled in', () => {
  const row = newRow(CATALOG);
  const volume = withKind(CATALOG, withOp(CATALOG, withSource(CATALOG, row, 'volume'), 'greater'), 'average');
  assert.deepEqual(buildRule(CATALOG, [row, volume], false, '1h'), {
    v: 1,
    any: false,
    rows: [
      { source: 'rsi:14/rsi', op: 'crossing_down', target: '30' },
      { source: 'volume', op: 'greater', target: '2x20' },
    ],
    timeframe: '1h',
  });
  assert.equal(buildRule(CATALOG, [row, { ...row, targetValues: { value: '' } }], false, '1h'), null);
  assert.equal(buildRule(CATALOG, [{ ...row, source: { id: 'rsi/rsi', values: { length: '' } } }], false, '1h'), null);
  assert.equal(buildRule(CATALOG, [], true, '1h'), null);
});

const wasm = await import('../wasm/rules/rules.js');
const real = wasm as unknown as { rule_catalog?: () => string; describe_rule?: (rule: string) => string; validate: (rule: string) => string };

test('rows built from the engine’s own catalogue are rules it takes', { skip: !real.rule_catalog && 'the built wasm has no rule_catalog yet: rebuild it' }, () => {
  wasm.initSync({ module: readFileSync(new URL('../wasm/rules/rules_bg.wasm', import.meta.url)) });
  const catalog = JSON.parse(real.rule_catalog!()) as RuleCatalog;
  const start = newRow(catalog);
  for (const condition of catalog.ops) {
    for (const target of condition.targets) {
      const row = withKind(catalog, withOp(catalog, start, condition.id), target.kind);
      const rule = buildRule(catalog, [row], false, '1h');
      assert.ok(rule, `${condition.id} ${target.kind}`);
      const got = JSON.parse(real.validate(JSON.stringify(rule))) as { ok: boolean };
      assert.ok(got.ok, `${condition.id} ${target.kind}: ${JSON.stringify(got)}`);
      const told = JSON.parse(real.describe_rule!(JSON.stringify(rule))) as { ok: boolean; rows: string[] };
      assert.ok(told.ok && told.rows.length === 1, JSON.stringify(told));
    }
  }
});
