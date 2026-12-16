/**
 * The page's ten sounds, made with Web Audio as they play: oscillators,
 * envelopes and filtered noise, no files. Loaded the first time a sound is
 * turned on, an alert fires or Settings opens, out of the page's first load.
 * Liquidations and trades pass the gate in lib/sound-logic, each their own, so
 * only the biggest of a burst plays. A compressor keeps overlapping notes from
 * clipping. A browser holds audio until a click or a key: a sound asked for
 * before then is dropped, not saved up.
 */
import { liquidationShape, type Shape, SoundGate, type SoundId, tradeShape } from './sound-logic';
import { soundPrefs } from './sound-prefs';

export const SOUND_NAMES: Record<SoundId, string> = {
  chime: 'Chime',
  double: 'Double beep',
  bell: 'Bell',
  thud: 'Thud',
  rise: 'Rise',
  fall: 'Fall',
  click: 'Click',
  coin: 'Coin',
  pop: 'Pop',
  alarm: 'Alarm',
};

let audio: AudioContext | null = null;
let noiseBuffer: AudioBuffer | null = null;
let bus: AudioNode | null = null;
let unlockBound = false;

/** The events a browser lets audio start from: a mouse press, a finger lifted, a key. */
const GESTURES = ['pointerdown', 'pointerup', 'keydown'] as const;

function bindUnlock(): void {
  if (unlockBound || typeof window === 'undefined') return;
  unlockBound = true;
  const unlock = () => {
    if (audio && audio.state !== 'running') {
      void audio.resume().catch(() => {});
      return;
    }
    for (const type of GESTURES) window.removeEventListener(type, unlock, true);
    unlockBound = false;
  };
  for (const type of GESTURES) window.addEventListener(type, unlock, { capture: true, passive: true });
}

/** A sound waiting longer than this for audio to start is dropped. */
const STALE_MS = 500;
let held: { at: number; run: () => void }[] = [];

/**
 * Runs `run` now, or as soon as audio starts. Notes scheduled on a suspended
 * context would all sound together on the first click, so none are.
 */
function whenRunning(ctx: AudioContext, run: () => void): void {
  if (ctx.state === 'running') return run();
  bindUnlock();
  const now = Date.now();
  held = held.filter((h) => now - h.at < STALE_MS);
  held.push({ at: now, run });
  // One wait at a time, not one for every sound asked for while it is held.
  if (held.length === 1) {
    void ctx.resume().then(
      () => {
        const due = held;
        held = [];
        const at = Date.now();
        for (const h of due) if (at - h.at < STALE_MS) h.run();
      },
      () => {},
    );
  }
}

function context(): AudioContext | null {
  try {
    const Ctor =
      typeof AudioContext === 'function'
        ? AudioContext
        : (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctor) return null;
    if (!audio) {
      audio = new Ctor();
      // Many notes at once are held under the ceiling rather than clipped.
      const comp = audio.createDynamicsCompressor();
      comp.threshold.value = -14;
      comp.knee.value = 8;
      comp.ratio.value = 6;
      comp.attack.value = 0.003;
      comp.release.value = 0.2;
      comp.connect(audio.destination);
      bus = comp;
    }
    return audio;
  } catch {
    return null;
  }
}

/** What a voice draws with: when it starts, where it goes, and its shape. */
interface Voice {
  ctx: AudioContext;
  out: AudioNode;
  t: number;
  s: Shape;
}

/** A tone: an attack, then an exponential fall to nothing; its pitch can glide to `to`. */
function tone(v: Voice, type: OscillatorType, freq: number, at: number, dur: number, peak: number, to?: number, attack = 0.005): void {
  const { ctx, s } = v;
  const start = v.t + at * s.length;
  const end = start + dur * s.length;
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(freq * s.pitch, start);
  if (to) osc.frequency.exponentialRampToValueAtTime(to * s.pitch, end);
  gain.gain.setValueAtTime(0.0001, start);
  gain.gain.exponentialRampToValueAtTime(peak, start + attack);
  gain.gain.exponentialRampToValueAtTime(0.0001, end);
  osc.connect(gain).connect(v.out);
  osc.start(start);
  osc.stop(end + 0.02);
}

/** A burst of noise through a filter. */
function noise(v: Voice, filter: BiquadFilterType, freq: number, at: number, dur: number, peak: number): void {
  const { ctx, s } = v;
  if (!noiseBuffer) {
    noiseBuffer = ctx.createBuffer(1, ctx.sampleRate, ctx.sampleRate);
    const data = noiseBuffer.getChannelData(0);
    for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1;
  }
  const start = v.t + at * s.length;
  const end = start + dur * s.length;
  const src = ctx.createBufferSource();
  src.buffer = noiseBuffer;
  const f = ctx.createBiquadFilter();
  f.type = filter;
  f.frequency.value = freq * s.pitch;
  const gain = ctx.createGain();
  gain.gain.setValueAtTime(peak, start);
  gain.gain.exponentialRampToValueAtTime(0.0001, end);
  src.connect(f).connect(gain).connect(v.out);
  src.start(start);
  src.stop(end + 0.02);
}

const VOICES: Record<SoundId, (v: Voice) => void> = {
  // Two soft sines, a rising pair.
  chime: (v) => {
    tone(v, 'sine', 880, 0, 0.3, 0.35, undefined, 0.02);
    tone(v, 'sine', 1175, 0.16, 0.4, 0.35, undefined, 0.02);
  },
  // Two short square beeps on one note.
  double: (v) => {
    tone(v, 'square', 1046, 0, 0.09, 0.12);
    tone(v, 'square', 1046, 0.13, 0.09, 0.12);
  },
  // A struck bell: partials that do not sit on a scale, the high ones dying first.
  bell: (v) => {
    for (const [ratio, peak, dur] of [[1, 0.3, 1.4], [2.76, 0.14, 0.9], [5.4, 0.08, 0.5], [8.93, 0.04, 0.3]] as const) {
      tone(v, 'sine', 523 * ratio, 0, dur, peak, undefined, 0.002);
    }
  },
  // A low drum: a sine falling fast, and a breath of low noise.
  thud: (v) => {
    tone(v, 'sine', 150, 0, 0.32, 0.7, 42, 0.003);
    noise(v, 'lowpass', 400, 0, 0.08, 0.3);
  },
  rise: (v) => tone(v, 'triangle', 330, 0, 0.32, 0.35, 1320, 0.02),
  fall: (v) => tone(v, 'triangle', 1320, 0, 0.32, 0.35, 330, 0.02),
  // A tick: a few milliseconds of bright noise over a high sine.
  click: (v) => {
    noise(v, 'bandpass', 3200, 0, 0.025, 0.6);
    tone(v, 'sine', 2100, 0, 0.03, 0.2, undefined, 0.001);
  },
  // A short note and a longer one a fourth up.
  coin: (v) => {
    tone(v, 'square', 988, 0, 0.08, 0.1, undefined, 0.002);
    tone(v, 'square', 1319, 0.07, 0.35, 0.1, undefined, 0.002);
  },
  // A bubble: a sine that leaps up and is gone.
  pop: (v) => tone(v, 'sine', 380, 0, 0.07, 0.5, 980, 0.002),
  // Three high-low pairs.
  alarm: (v) => {
    for (let i = 0; i < 3; i++) {
      tone(v, 'sawtooth', 880, i * 0.24, 0.11, 0.1, undefined, 0.004);
      tone(v, 'sawtooth', 660, i * 0.24 + 0.12, 0.11, 0.1, undefined, 0.004);
    }
  },
};

const PLAIN: Shape = { gain: 1, length: 1, pitch: 1 };

/** Plays a sound now, at `volume` (0 to 1) and the shape's size. */
export function playSound(id: SoundId, volume: number, shape: Shape = PLAIN): void {
  const ctx = context();
  if (!ctx || !(volume > 0)) return;
  const run = () => {
    try {
      const out = ctx.createGain();
      out.gain.value = Math.min(1, volume * shape.gain);
      out.connect(bus ?? ctx.destination);
      VOICES[id]({ ctx, out, t: ctx.currentTime + 0.01, s: shape });
      // Let go of the node once every voice is over.
      setTimeout(() => {
        try {
          out.disconnect();
        } catch {
          // Already disconnected or context closed.
        }
      }, 4_000 * shape.length);
    } catch {
      // No sound where the browser has none to give.
    }
  };
  try {
    whenRunning(ctx, run);
  } catch {
    // A context that will not resume stays silent.
  }
}

const gateFor = () => new SoundGate<() => void>((play) => play(), soundPrefs().perSecond);
const liquidations = gateFor();
const trades = gateFor();

function offer(gate: SoundGate<() => void>, key: string, weight: number, play: () => void): void {
  gate.perSecond = soundPrefs().perSecond;
  gate.offer(key, play, weight);
}

/** A liquidation as it prints, if its sound is on and it is big enough. */
export function liquidationSound(key: string, usd: number, long: boolean): void {
  const use = soundPrefs().liquidations;
  if (!use.on || usd < use.minUsd) return;
  offer(liquidations, key, usd, () => playSound(use.sound, use.volume, liquidationShape(usd, use.minUsd, long)));
}

/** A big order on a tape, if its sound is on and it is big enough. */
export function tradeSound(key: string, usd: number, buy: boolean): void {
  const use = soundPrefs().trades;
  if (!use.on || usd < use.minUsd) return;
  offer(trades, key, usd, () => playSound(use.sound, use.volume, tradeShape(usd, use.minUsd, buy)));
}

/** An alert firing: its sound plays whatever the gate, an alert being rare and asked for. */
export function alertSound(): void {
  const use = soundPrefs().alerts;
  if (use.on) playSound(use.sound, use.volume);
}
