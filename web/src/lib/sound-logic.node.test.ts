/**
 * The sounds' arithmetic, the burst gate, and the path from a liquidation to
 * the notes it schedules (`node:test`, with a stand-in for Web Audio):
 * node --experimental-transform-types --test src/lib/sound-logic.node.test.ts
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (!specifier.startsWith('.')) throw err;
      return nextResolve(`${specifier}.ts`, context);
    }
  },
});

const logic = await import('./sound-logic.ts');
const { BURST_MS, liquidationShape, readSoundPrefs, scaleNote, SOUND_DEFAULTS, SOUND_IDS, SoundGate, sizeReach, tradeShape } = logic;

/** As much of Web Audio as the synth asks for, counting what it makes. */
class FakeContext {
  static made: FakeContext | null = null;
  state = 'running';
  currentTime = 0;
  sampleRate = 100;
  destination = {};
  gains: { gain: ReturnType<typeof param> }[] = [];
  oscillators = 0;
  resumes: (() => void)[] = [];
  constructor() {
    FakeContext.made = this;
  }
  createGain() {
    const node = { gain: param(), connect: (to: unknown) => to, disconnect() {} };
    this.gains.push(node);
    return node;
  }
  createOscillator() {
    this.oscillators += 1;
    return { type: '', frequency: param(), connect: (to: unknown) => to, start() {}, stop() {} };
  }
  createDynamicsCompressor() {
    return { threshold: param(), knee: param(), ratio: param(), attack: param(), release: param(), connect() {} };
  }
  createBiquadFilter() {
    return { type: '', frequency: param(), connect: (to: unknown) => to };
  }
  createBuffer(_channels: number, length: number) {
    return { getChannelData: () => new Float32Array(length) };
  }
  createBufferSource() {
    return { buffer: null, connect: (to: unknown) => to, start() {}, stop() {} };
  }
  resume() {
    return new Promise<void>((done) => this.resumes.push(done));
  }
}
function param() {
  return { value: 1, setValueAtTime() {}, exponentialRampToValueAtTime() {} };
}
Object.assign(globalThis, { AudioContext: FakeContext });

test('stored sound settings read back, anything wrong as the default', () => {
  assert.deepEqual(readSoundPrefs(null), SOUND_DEFAULTS);
  assert.deepEqual(readSoundPrefs('junk'), SOUND_DEFAULTS);
  const p = readSoundPrefs({ alerts: { on: false, sound: 'bell', volume: 0.2 }, trades: { on: true, sound: 'nope', volume: 7, minUsd: -1 }, perSecond: 2 });
  assert.deepEqual(p.alerts, { on: false, sound: 'bell', volume: 0.2 });
  assert.deepEqual(p.trades, { ...SOUND_DEFAULTS.trades, on: true });
  assert.deepEqual(p.liquidations, SOUND_DEFAULTS.liquidations);
  assert.equal(p.perSecond, 2);
  assert.equal(readSoundPrefs({ perSecond: 30 }).perSecond, SOUND_DEFAULTS.perSecond);
  assert.equal(SOUND_IDS.length, 10);
});

test('a size reaches from its minimum to a hundred times it', () => {
  assert.equal(sizeReach(5_000, 10_000), 0);
  assert.equal(sizeReach(10_000, 10_000), 0);
  assert.equal(sizeReach(100_000, 10_000), 0.5);
  assert.equal(sizeReach(1_000_000, 10_000), 1);
  assert.equal(sizeReach(1e12, 10_000), 1);
  assert.equal(sizeReach(Number.NaN, 10_000), 0);
  assert.equal(sizeReach(1_000, 0), 0);
});

test('bigger liquidations play louder and longer, longs lower than shorts', () => {
  const small = liquidationShape(10_000, 10_000, true);
  const big = liquidationShape(1_000_000, 10_000, true);
  assert.ok(big.gain > small.gain && big.length > small.length);
  assert.equal(big.gain, 1);
  assert.ok(liquidationShape(10_000, 10_000, true).pitch < liquidationShape(10_000, 10_000, false).pitch);
});

test('buys play higher than sells, and bigger trades louder', () => {
  assert.ok(tradeShape(100_000, 100_000, true).pitch > 1);
  assert.ok(tradeShape(100_000, 100_000, false).pitch < 1);
  assert.ok(tradeShape(5_000_000, 100_000, true).gain > tradeShape(200_000, 100_000, true).gain);
  assert.ok(tradeShape(1e9, 100_000, false).gain <= 1);
});

test('notes sit on one scale, the lower side an octave under', () => {
  const ratios = [0, 0.25, 0.5, 0.75, 1].flatMap((r) => [scaleNote(r, true), scaleNote(r, false)]);
  for (const x of ratios) assert.ok(x >= 0.5 && x < 2);
  assert.ok(scaleNote(1, true) < scaleNote(0, true));
  assert.ok(scaleNote(0, false) < scaleNote(1, true));
});

test('a burst of 20 in 200 ms plays one sound, the biggest', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const played: number[] = [];
  const gate = new SoundGate<number>((usd) => played.push(usd), 4);
  for (let i = 0; i < 20; i++) {
    const usd = i === 7 ? 900_000 : 1_000 + i;
    assert.ok(gate.offer(`k${i}`, usd, usd));
    t.mock.timers.tick(10);
  }
  assert.deepEqual(played, []);
  t.mock.timers.tick(BURST_MS);
  assert.deepEqual(played, [900_000]);
  t.mock.timers.tick(5_000);
  assert.deepEqual(played, [900_000]);
});

test('the gate keeps to its pace and hears a key once', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const played: string[] = [];
  const gate = new SoundGate<string>((k) => played.push(k), 1);
  assert.ok(gate.offer('a', 'a', 1));
  assert.ok(!gate.offer('a', 'again', 99));
  t.mock.timers.tick(BURST_MS);
  assert.deepEqual(played, ['a']);
  gate.offer('b', 'b', 1);
  gate.offer('c', 'c', 2);
  t.mock.timers.tick(999);
  assert.deepEqual(played, ['a']);
  t.mock.timers.tick(1);
  assert.deepEqual(played, ['a', 'c']);
});

test('20 liquidations in 200 ms schedule one voice; none pile up while audio is held', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const { setSoundPrefs } = await import('./sound-prefs.ts');
  const { liquidationSound } = await import('./sounds.ts');
  setSoundPrefs({ liquidations: { on: true, sound: 'double', volume: 0.5, minUsd: 1_000 } });

  for (let i = 0; i < 20; i++) {
    liquidationSound(`run|${i}`, i === 3 ? 100_000 : 2_000, true);
    t.mock.timers.tick(10);
  }
  t.mock.timers.tick(BURST_MS);
  const audio = FakeContext.made!;
  // The "double" voice is two oscillators; the first gain made is the sound's own level.
  assert.equal(audio.oscillators, 2);
  assert.equal(audio.gains[0]!.gain.value, 0.5 * liquidationShape(100_000, 1_000, true).gain);

  // Held by the browser until a click: what is asked for meanwhile is dropped, one wait kept.
  audio.state = 'suspended';
  audio.oscillators = 0;
  for (let i = 0; i < 10; i++) {
    liquidationSound(`held|${i}`, 5_000, false);
    // In two steps: the mock clock reads the end of a step inside its timers.
    t.mock.timers.tick(BURST_MS);
    t.mock.timers.tick(750);
  }
  liquidationSound('held|last', 5_000, false);
  t.mock.timers.tick(BURST_MS);
  assert.equal(audio.oscillators, 0);
  audio.state = 'running';
  for (const done of audio.resumes) done();
  await Promise.resolve();
  assert.equal(audio.oscillators, 2);
});
