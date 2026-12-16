/**
 * Clearing a heatmap's amounts keeps the inputs a user set after them (`node:test`):
 * - the depth curve and the live tape are on by default, so their 0 is written;
 * - tail inputs at their defaults are dropped, as the app writes an id;
 * - the defaults held here are muara-core's.
 *
 * Run with `node --experimental-transform-types --test <this file>`.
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
            // next extension
          }
        }
      }
      throw err;
    }
  },
});

const { clearHeatmapAmounts } = await import('./heatmap-amounts.ts');
const { HEATMAP_AMOUNTS, HEATMAP_DEFAULT_ON } = await import('./study-schema.ts');

// Inputs 0..15 of a liquidity heatmap: always written.
const BOOK = 'bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0';

test('a live tape switched off stays off when the amounts are cleared', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:20000000:0:1:0`), `${BOOK}:0:0:0:0:0:1:0`);
});

test('a depth curve switched off stays off', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:0`), `${BOOK}:0:0:0:0:0:0`);
});

test('a book side and an extended column stay', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:2`), `${BOOK}:0:0:0:0:2`);
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:1:1:1`), `${BOOK}:0:0:0:0:0:1:1:1`);
});

test('tail inputs at their defaults are not written', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:1:1:0`), BOOK);
});

test("the tail defaults are muara-core's", () => {
  const core = readFileSync(new URL('../../../crates/core/src/studies.rs', import.meta.url), 'utf8');
  for (const [kind, variant, written] of [['bookheat', 'BookHeat', 16], ['liqheat', 'LiqHeat', 14]] as const) {
    const line = core.split('\n').find((l) => l.includes(`kind: StudyKind::${variant},`));
    assert.ok(line, variant);
    const params = [...line.matchAll(/p\("\w+", (\d+)|StudyParam \{ name: "\w+", default: ([\d.]+)|amount\("\w+"\)/g)].map((m) => Number(m[1] ?? m[2] ?? 0));
    const on = params.map((v, i) => (i >= written && v !== 0 ? i : -1)).filter((i) => i >= 0);
    assert.deepEqual(on, HEATMAP_DEFAULT_ON[kind], kind);
    assert.ok(params.length > Math.max(...HEATMAP_AMOUNTS[kind]!), kind);
  }
});
