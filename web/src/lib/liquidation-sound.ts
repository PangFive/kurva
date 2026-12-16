/**
 * A liquidation tape's hits as they print, to the sound set in Settings. The
 * sound gate hears a key once, so duplicate hits play once. The synth loads
 * the first time it is on, and hits from before (the server's day, a tape
 * kept from another tab) stay quiet.
 */
import { createEffect, createRoot, createSignal, onCleanup, untrack } from 'solid-js';
import { holdTape, releaseTape, type Tape } from './liquidation-tape';
import { soundPrefs } from './sound-prefs';

/** Call inside a reactive scope; it lets go with it. */
export function soundTape(tape: () => Tape | null): void {
  createEffect(() => {
    const held = tape();
    if (!held || !soundPrefs().liquidations.on) return;
    let sound: typeof import('./sounds') | null = null;
    void import('./sounds').then((m) => void (sound = m)).catch(() => {});
    const from = Date.now() - 3_000;
    let heard = new Set(untrack(held.hits).map((h) => h.key));
    createEffect(() => {
      const rows = held.hits();
      if (heard.size > 2_000) heard = new Set(rows.map((h) => h.key));
      for (const h of rows) {
        if (h.time < from) break;
        if (heard.has(h.key)) continue;
        heard.add(h.key);
        sound?.liquidationSound(h.key, h.usd, h.long);
      }
    });
  });
}

/**
 * The chart's Liquidations indicator on `market`: the ticker's shared tape,
 * held only while the sound is on, sounded as the panel sounds it. Returns
 * the call that lets go.
 */
export function soundIndicator(market: string): () => void {
  return createRoot((dispose) => {
    const [tape, setTape] = createSignal<Tape | null>(null);
    createEffect(() => {
      if (!soundPrefs().liquidations.on) return;
      const held = holdTape(market);
      setTape(held);
      onCleanup(() => {
        setTape(null);
        releaseTape(held);
      });
    });
    soundTape(tape);
    return dispose;
  });
}
