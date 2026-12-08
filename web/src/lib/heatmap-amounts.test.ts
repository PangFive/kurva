/// <reference lib="deno.ns" />
import { assertEquals } from 'jsr:@std/assert@1';
import { clearHeatmapAmounts, withoutHeatmapAmounts } from './heatmap-amounts.ts';
import type { StudyParam } from '../engine/protocol.ts';
import { savedDefault, startingValues, studyId, withDefault } from './study-schema.ts';

// Inputs 0..15 of a liquidity heatmap and 0..13 of a liquidation one: always written.
const BOOK = 'bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0';
const LIQ = 'liqheat:1:85:0:1:1:70:0:0:0:0:1:1:1:0';

Deno.test('a liquidity heatmap loses its amounts, and is written as the app writes it', () => {
  assertEquals(clearHeatmapAmounts(`${BOOK}:0:0:5000000:20000000`), BOOK);
  assertEquals(clearHeatmapAmounts(`${BOOK}:0:0:12.5`), BOOK, 'the threshold amount alone');
  assertEquals(clearHeatmapAmounts(`${BOOK}:0:0:0:900`), BOOK, 'the ceiling amount alone');
  assertEquals(clearHeatmapAmounts(`${BOOK}:2:0:5000000:0`), `${BOOK}:2`, 'an input before the amounts stays');
  assertEquals(clearHeatmapAmounts(`${BOOK}:0:5:5000000:0`), `${BOOK}:0:5`);
});

Deno.test('a liquidation heatmap loses its amounts', () => {
  assertEquals(clearHeatmapAmounts(`${LIQ}:250000:9000000`), LIQ);
  assertEquals(clearHeatmapAmounts(`${LIQ}:0:9000000`), LIQ);
});

Deno.test('ids with no amount set come back byte for byte', () => {
  for (const list of ['', 'bookheat', 'liqheat', BOOK, LIQ, `${BOOK}:0:0:0:0`, `${LIQ}:0:0`, `${BOOK}:2:5`, 'liqheat:1:100:0:1:1', 'bookheat:0:100:0.50:1:1']) {
    assertEquals(clearHeatmapAmounts(list), list);
  }
});

Deno.test('other studies are left alone, however long', () => {
  const others = 'ema:20,bigtraders:0:25:0:0:0:0:2.5:0.2:2:10:40:1:1:0:0:0:2:40:10:0:0:3:2:0:6:0,sessiontpo:0:23:100:100:70:0:0:1:0:2:0:20:0:0:1:1:100:1,cvd:0:0:0';
  assertEquals(clearHeatmapAmounts(others), others);
  assertEquals(clearHeatmapAmounts(`${others},${LIQ}:1:2,${BOOK}:0:0:3:4,oi`), `${others},${LIQ},${BOOK},oi`);
});

Deno.test('two that differed only in their amounts become one', () => {
  assertEquals(clearHeatmapAmounts(`${LIQ}:1:2,oi,${LIQ}`), `${LIQ},oi`);
  assertEquals(clearHeatmapAmounts(`${BOOK}:0:0:1:0,${BOOK}:0:0:2:0`), BOOK);
});

Deno.test('what is hidden and styled follows the new id', () => {
  const from = `${BOOK}:0:0:5000000:0`;
  const chart = { studies: `rsi:14,${from}`, hidden: `ribbon,${from}`, studyStyles: { [`${from}/bid`]: '#ff0000,,', 'rsi:14/rsi': ',2,' } };
  assertEquals(withoutHeatmapAmounts(chart), { studies: `rsi:14,${BOOK}`, hidden: `ribbon,${BOOK}`, studyStyles: { [`${BOOK}/bid`]: '#ff0000,,', 'rsi:14/rsi': ',2,' } });
});

Deno.test('a chart with no amount set is not patched', () => {
  assertEquals(withoutHeatmapAmounts({ studies: `${BOOK},${LIQ},rsi:14`, hidden: '' }), null);
});

/** A study of `count` inputs that takes any amount, each 0 by default. */
const open = (kind: string, count: number) => ({ kind, params: Array.from({ length: count }, () => ({ default: 0, min: 0, max: 1e12, step: 1 }) as StudyParam) });
const HEATMAPS = [
  { kind: 'bookheat', id: BOOK, count: 20, amounts: [18, 19] },
  { kind: 'liqheat', id: LIQ, count: 16, amounts: [14, 15] },
];
/** The inputs of `id`, padded to the study's count, with both amounts locked. */
const locked = ({ id, count, amounts }: (typeof HEATMAPS)[number]): number[] => {
  const given = id.split(':').slice(1).map(Number);
  return Array.from({ length: count }, (_, i) => (amounts.includes(i) ? 5000000 : (given[i] ?? 0)));
};

Deno.test('saving a default stores the amounts as 0, the other inputs as set', () => {
  for (const heat of HEATMAPS) {
    const params = locked(heat);
    const all = withDefault({}, heat.kind, { params, styles: {} });
    assertEquals(all[heat.kind], { params: params.map((v, i) => (heat.amounts.includes(i) ? 0 : v)), styles: {} });
    assertEquals(params, locked(heat), 'what was given is not changed');
  }
});

Deno.test('a default saved earlier with amounts starts a new heatmap without them', () => {
  for (const heat of HEATMAPS) {
    const stored = { [heat.kind]: { params: locked(heat), styles: {} } };
    const def = open(heat.kind, heat.count);
    const start = startingValues(def, savedDefault(stored, heat.kind));
    assertEquals(heat.amounts.map((i) => start[i]), [0, 0]);
    assertEquals(studyId(def, start), heat.id);
  }
});

Deno.test('a default of another study keeps every input', () => {
  const params = Array.from({ length: 20 }, (_, i) => i + 1);
  const all = withDefault({}, 'bigtraders', { params, styles: {} });
  assertEquals(all.bigtraders, { params, styles: {} });
  assertEquals(savedDefault(all, 'bigtraders'), { params, styles: {} });
});
