/**
 * Clearing a heatmap's amounts keeps the inputs a user set after them (`node:test`):
 * - the live tape is on by default, so its 0 is written; the depth curve is off by default, so its 1 is;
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
const { HEATMAP_AMOUNTS, HEATMAP_DEFAULT_ON, currentDefault, savedDefault, startingValues, withDefault } = await import('./study-schema.ts');

// Inputs 0..15 of a liquidity heatmap: always written.
const BOOK = 'bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0';
const BOOK_HEAT_FIRST_ID = BOOK;

test('a live tape switched off stays off when the amounts are cleared', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:20000000:0:1:0`), `${BOOK}:0:0:0:0:0:1:0`);
});

test('a depth curve is off unless an id writes its 1, and the 1 stays when the amounts are cleared', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:0`), BOOK, 'off is the default, so it is not written');
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:1`), `${BOOK}:0:0:0:0:0:1`);
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:1:0`), `${BOOK}:0:0:0:0:0:1:0`, 'with the live tape off beside it');
});

test('a book side and an extended column stay', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:2`), `${BOOK}:0:0:0:0:2`);
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:1:1:1`), `${BOOK}:0:0:0:0:0:1:1:1`);
});

test('tail inputs at their defaults are not written', () => {
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:0:1:0`), BOOK);
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:0:0:0:1:0:1`), BOOK);
});

test('non-default gamma stays while default gamma is dropped when clearing amounts', () => {
  const LIQ = 'liqheat:1:85:0:1:1:70:0:0:0:0:1:1:1:0';
  assert.equal(clearHeatmapAmounts(`${BOOK}:0:0:5000000:20000000:0:1:1:0:1.5`), `${BOOK}:0:0:0:0:0:1:1:0:1.5`);
  assert.equal(clearHeatmapAmounts(`${LIQ}:250000:9000000:1`), LIQ);
  assert.equal(clearHeatmapAmounts(`${LIQ}:250000:9000000:0.75`), `${LIQ}:0:0:0.75`);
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

test('withDefault, savedDefault, and startingValues preserve locked amounts and gamma verbatim', () => {
  const makeDef = (count: number) => ({
    params: Array.from({ length: count }, () => ({ name: 'p', default: 0, min: 0, max: 1e15, step: 0.01 })),
  });
  for (const [kind, count, thrIdx, ceilIdx, gammaIdx] of [
    ['bookheat', 25, 18, 19, 24],
    ['liqheat', 17, 14, 15, 16],
  ] as const) {
    const params = Array.from({ length: count }, () => 0);
    params[thrIdx] = 1_170_000;
    params[ceilIdx] = 16_390_000;
    params[gammaIdx] = 1.35;
    const stored = withDefault({}, kind, { params, styles: {} });
    const loaded = savedDefault(stored, kind);
    assert.ok(loaded, kind);
    assert.deepEqual(loaded.params, params, kind);
    const start = startingValues(makeDef(count), loaded);
    assert.equal(start[thrIdx], 1_170_000, kind);
    assert.equal(start[ceilIdx], 16_390_000, kind);
    assert.equal(start[gammaIdx], 1.35, kind);
  }
});

test('a heatmap first added has its depth curve off, and its id is the engine\'s own: sixteen inputs', async () => {
  const { defaultId } = await import('./study-schema.ts');
  const { BOOK_HEAT_DEFAULTS } = await import('./legacy-ids.ts');
  const def = { kind: 'bookheat', params: BOOK_HEAT_DEFAULTS.map((d) => ({ name: 'p', default: d, min: 0, max: 1e15, step: 0.01 })) };
  const id = defaultId(def as never);
  assert.equal(id, 'bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0');
  assert.equal(id.split(':').length, 1 + 16);
  const liq = { kind: 'liqheat', params: def.params.slice(0, 17) };
  assert.equal(defaultId(liq as never), 'liqheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1');
});

/** The liquidity heatmap's definition with muara-core's own defaults, read from its source. */
const coreBookDef = () => {
  const core = readFileSync(new URL('../../../crates/core/src/studies.rs', import.meta.url), 'utf8');
  const line = core.split('\n').find((l) => l.includes('kind: StudyKind::BookHeat,'));
  assert.ok(line);
  const params = [...line.matchAll(/p\("\w+", (\d+)|StudyParam \{ name: "\w+", default: ([\d.]+)|amount\("\w+"\)/g)].map((m) => Number(m[1] ?? m[2] ?? 0));
  return { kind: 'bookheat', params: params.map((d) => ({ name: 'p', default: d, min: 0, max: 1e15, step: 0.01 })) };
};

test('the id presets and templates write for a new heatmap is the one a first add gives', async () => {
  const { defaultId } = await import('./study-schema.ts');
  const { BOOK_HEAT_FIRST } = await import('./legacy-ids.ts');
  assert.equal(defaultId(coreBookDef() as never), BOOK_HEAT_FIRST);
  assert.equal(BOOK_HEAT_FIRST.split(':').length, 1 + 16, 'nothing past the always-written inputs: the depth curve is off by default');
  assert.equal(BOOK_HEAT_FIRST.split(':')[3], '0', 'the threshold (locked at 0)');
});

test('the table held for ids is the definition in muara-core', async () => {
  const { BOOK_HEAT_DEFAULTS, BOOK_HEAT_WRITTEN } = await import('./legacy-ids.ts');
  assert.deepEqual(BOOK_HEAT_DEFAULTS, coreBookDef().params.map((p) => p.default));
  assert.equal(BOOK_HEAT_WRITTEN, 16);
  assert.equal(BOOK_HEAT_DEFAULTS[21], 0, 'the depth curve');
});

test('the Indicators menu path starts a heatmap with the depth curve off, a saved default winning', async () => {
  const { startingValues, studyId, anotherId } = await import('./study-schema.ts');
  const def = coreBookDef();
  const bare = startingValues(def, null);
  assert.equal(bare[21], 0);
  assert.equal(studyId(def as never, bare), BOOK_HEAT_FIRST_ID, 'off is the default: not written');
  const on = [...bare];
  on[21] = 1;
  assert.equal(studyId(def as never, on), `${BOOK_HEAT_FIRST_ID}:0:0:0:0:0:1`, 'on is written as 1');
  // No default saved for that input (one saved before it existed): off too.
  assert.equal(startingValues(def, { params: [3, 90], styles: {} })[21], 0);
  // A default saved with the depth curve on keeps it; one saved off keeps that.
  const saved = (curve: number) => ({ params: Array.from({ length: 25 }, (_, i) => (i === 21 ? curve : 0)), styles: {} });
  assert.equal(startingValues(def, saved(1))[21], 1);
  assert.equal(startingValues(def, saved(0))[21], 0);
  // Another one starts from the same inputs, with no start given too; a study that has no start of its own is as it was.
  const { BOOK_HEAT_FIRST } = await import('./legacy-ids.ts');
  assert.equal(anotherId(def as never, [], bare), BOOK_HEAT_FIRST);
  assert.equal(anotherId(def as never, []), BOOK_HEAT_FIRST);
  assert.deepEqual(startingValues({ params: [{ name: 'p', default: 5, min: 0, max: 9, step: 1 }] }, null), [5]);
  const liq = { kind: 'liqheat', params: def.params.slice(0, 17) };
  assert.deepEqual(startingValues(liq, null), liq.params.map((p) => p.default), 'the liquidation heatmap has none');
});

test('a bare heatmap id in a saved chart becomes the full one, in studies, hidden and style keys alike', async () => {
  const { migrateIds, migrateStyleKeys, BOOK_HEAT_FIRST } = await import('./legacy-ids.ts');
  assert.equal(migrateIds('bookheat'), BOOK_HEAT_FIRST);
  assert.equal(migrateIds('bookheat,cvd,taker'), `${BOOK_HEAT_FIRST},cvd,taker`);
  assert.equal(migrateIds('liqheat,bookheat,obdepthdelta'), `liqheat,${BOOK_HEAT_FIRST},obdepthdelta`);
  assert.equal(migrateIds('ema:50,bookheat'), `ema:50,${BOOK_HEAT_FIRST}`);
  assert.equal(migrateIds('cgbookheat,cvd'), `${BOOK_HEAT_FIRST},cvd`, 'the older name too');
  // The hidden list names the same study as the studies list does, so they still match.
  assert.equal(migrateIds('volume,bookheat'), `volume,${BOOK_HEAT_FIRST}`);
  assert.deepEqual(migrateStyleKeys({ 'bookheat/up': '#fff,,', 'ema:50/ema': '#000,,' }), { [`${BOOK_HEAT_FIRST}/up`]: '#fff,,', 'ema:50/ema': '#000,,' });
});

test('a saved heatmap id becomes the engine\'s own: defaults trimmed, short ones filled, an explicit depth curve on kept', async () => {
  const { migrateIds, migrateStyleKeys, canonicalBookHeat } = await import('./legacy-ids.ts');
  const ON = `${BOOK}:0:0:0:0:0:1`;
  const cases: [string, string][] = [
    [BOOK, BOOK], // 16 inputs: already so
    [`${BOOK}:0:0`, BOOK], // 18, all defaults
    [`${BOOK}:0:0:0:0`, BOOK], // 20
    [`${BOOK}:0:0:0:0:0:0`, BOOK], // 22 written as off by the old default: the two saved ids in the live store
    [`${BOOK}:0:0:0:0:0:0:1`, BOOK], // off, the live tape on
    [`${BOOK}:0:0:0:0:0:0:1:0:1`, BOOK], // off, gamma too
    ['bookheat:0:100:0:1:1:3:20', BOOK], // older and shorter
    ['bookheat:0:100:0:0', `bookheat:0:100:0:0:1:3:20:0:0:0:0:0:1:1:1:0`],
    ['bookheat', BOOK], // bare
    [ON, ON], // switched on: never rewritten to 0
    [`${ON}:1`, ON], // on, the live tape at its default
    [`${ON}:0`, `${ON}:0`], // on, the live tape off
    [`${BOOK}:0:0:0:0:2:1`, `${BOOK}:0:0:0:0:2:1`], // a book side and the curve on
    [`${BOOK}:0:0:0:0:0:0:1:0:1.6`, `${BOOK}:0:0:0:0:0:0:1:0:1.6`], // off with gamma set: its 0 is written
    [`${BOOK}:0:5:0:0`, `${BOOK}:0:5`], // a price grid
  ];
  for (const [from, to] of cases) {
    assert.equal(canonicalBookHeat(from), to, from);
    assert.equal(migrateIds(`cvd,${from},taker`), `cvd,${to},taker`, from);
    assert.equal(canonicalBookHeat(to), to, `idempotent: ${to}`);
    assert.equal(migrateIds(migrateIds(from)), migrateIds(from), `idempotent in a list: ${from}`);
    assert.deepEqual(migrateStyleKeys({ [`${from}/up`]: 'x' }), { [`${to}/up`]: 'x' }, from);
  }
  // Hidden, removed and pane weights go through the same migration, so they keep matching the engine's id.
  assert.equal(migrateIds(`${BOOK}:0:0:0:0:0:0,volume`), `${BOOK},volume`);
  assert.equal(migrateIds('liqheat:1:100:0:1:1,mybookheat,bookheatx'), 'liqheat:1:100:0:1:1,mybookheat,bookheatx');
  assert.equal(canonicalBookHeat('bookheat:0:x'), 'bookheat:0:x', 'what is not numbers is left');
  assert.equal(canonicalBookHeat('liqheat:1:100'), 'liqheat:1:100');
});

test('the heatmap ids a live store holds (16, 18, 20 and 22 inputs, amounts set) come out as the engine names them', async () => {
  const { migrateIds, canonicalBookHeat } = await import('./legacy-ids.ts');
  const shapes: [string, string][] = [
    ['bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0', 'bookheat:0:100:7:1:1:3:21:0:0:0:0:0:1:1:1:0'],
    ['bookheat:0:100:25:1:1:3:61:2:0:0:0:0:1:0:1:0:0:5', 'bookheat:0:100:25:1:1:3:61:2:0:0:0:0:1:0:1:0:0:5'],
    ['bookheat:0:100:7:1:1:3:30:0:0:0:0:0:1:1:1:0:0:0:3502782.08:15011923.2', 'bookheat:0:100:7:1:1:3:30:0:0:0:0:0:1:1:1:0:0:0:3502782.08:15011923.2'],
    ['bookheat:0:100:4:1:1:3:41.09:0:0:0:0:0:1:1:1:0:0:0:1540102:15820947:0:0', 'bookheat:0:100:4:1:1:3:41.09:0:0:0:0:0:1:1:1:0:0:0:1540102:15820947'],
    ['bookheat:0:100:8.12:1:1:3:86.41:0:0:0:0:0:1:1:1:0:0:0:1462796:15572495:0:0', 'bookheat:0:100:8.12:1:1:3:86.41:0:0:0:0:0:1:1:1:0:0:0:1462796:15572495'],
  ];
  for (const [from, to] of shapes) {
    assert.equal(canonicalBookHeat(from), to, from);
    assert.equal(migrateIds(`${from},cvd`), `${to},cvd`);
    assert.equal(migrateIds(migrateIds(from)), to, 'idempotent');
    // Switched on again, the same ids keep their 1.
    const on = `${to}${to.split(':').length - 1 < 22 ? ':0'.repeat(22 - (to.split(':').length - 1) - 1) + ':1' : ''}`;
    assert.equal(on.split(':')[22], '1', on);
    assert.equal(canonicalBookHeat(on), on, `on stays on: ${on}`);
  }
});

test('a saved default for the heatmap that holds a 1 for the depth curve reads as off once, a later one is kept', () => {
  const params = Array.from({ length: 25 }, (_, i) => (i === 21 ? 1 : 0));
  // Saved before this change: no version.
  assert.equal(savedDefault({ bookheat: { params, styles: {} } }, 'bookheat')?.params[21], 0);
  assert.equal(savedDefault({ bookheat: { params, styles: {}, ver: 1 } }, 'bookheat')?.params[21], 0);
  // Other inputs and other studies are as saved.
  assert.deepEqual(savedDefault({ bookheat: { params: params.map((v, i) => (i === 18 ? 5 : v)), styles: {} } }, 'bookheat')?.params.filter((v) => v !== 0), [5]);
  assert.equal(savedDefault({ liqheat: { params, styles: {} } }, 'liqheat')?.params[21], 1);
  // Saved from the settings now: versioned, so its 1 is the user's.
  const mine = currentDefault('bookheat', 'bookheat', params, {}, []);
  assert.ok(mine.ver);
  const stored = withDefault({}, 'bookheat', mine);
  assert.equal(savedDefault(stored, 'bookheat')?.params[21], 1);
  assert.equal(savedDefault(JSON.parse(JSON.stringify(stored)), 'bookheat')?.params[21], 1, 'through a save and a reload');
  assert.equal(currentDefault('ema', 'ema:50', [50], {}, []).ver, undefined, 'other studies are written as they were');
});

test('every built-in preset, template and picker bundle starts its heatmap with the depth curve off', async () => {
  const { canonicalBookHeat } = await import('./legacy-ids.ts');
  for (const file of ['../workspace/presets.ts', '../workspace/workspaces.ts', '../components/IndicatorPicker.tsx']) {
    const text = readFileSync(new URL(file, import.meta.url), 'utf8');
    const ids = text.match(/bookheat:[0-9.:]+/g) ?? [];
    assert.ok(ids.length > 0, `${file} names a bookheat id`);
    for (const id of ids) {
      assert.equal(canonicalBookHeat(id), id, `${file}: ${id} is the engine's own id`);
      assert.notEqual(id.split(':')[22], '1', `${file}: ${id} leaves the depth curve (input 21) off`);
    }
  }
});
