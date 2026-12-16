/**
 * Settings, Sounds: which of the ten sounds plays for an alert, a liquidation
 * and a large order on a tape, how loud, and from what size. Kept in this
 * browser (lib/sound-prefs).
 */
import { For, type JSX, Show } from 'solid-js';
import { tl, tlf } from '../lib/i18n';
import { liquidationShape, PER_SECOND, SOUND_IDS, SOUND_MIN_USD, tradeShape, type SizedUse, type SoundPrefs, type SoundUse } from '../lib/sound-logic';
import { setSoundPrefs, soundPrefs } from '../lib/sound-prefs';
import { playSound, SOUND_NAMES } from '../lib/sounds';

type SoundPlace = 'alerts' | 'liquidations' | 'trades';

/** What a place's preview plays: a buy then a sell, or a short then a long closed out, at ten times the smallest size. */
function preview(place: SoundPlace): void {
  const use = soundPrefs()[place];
  if (place === 'alerts') return playSound(use.sound, use.volume);
  const min = (use as SizedUse).minUsd;
  const shape = place === 'trades' ? tradeShape : liquidationShape;
  playSound(use.sound, use.volume, shape(min * 10, min, place === 'trades'));
  setTimeout(() => playSound(use.sound, use.volume, shape(min * 10, min, place !== 'trades')), 450);
}

/** A labelled line of a card: what it is on the left, its control on the right. */
function Row(props: { label: string; tip?: string; children: JSX.Element }) {
  return (
    <div class="set-row">
      <span class="label" data-tip={props.tip}>
        {tl(props.label)}
      </span>
      <div class="grow">{props.children}</div>
    </div>
  );
}

/** One place a sound plays: on or off, which, how loud, and from what size. */
function SoundCard(props: { place: SoundPlace; title: string; hint: string }) {
  const use = (): SoundUse => soundPrefs()[props.place];
  const sized = () => (props.place === 'alerts' ? null : (use() as SizedUse));
  const set = (patch: Partial<SizedUse>) => setSoundPrefs({ [props.place]: { ...use(), ...patch } } as Partial<SoundPrefs>);
  return (
    <div class="set-card">
      <h3>{tl(props.title)}</h3>
      <Row label="Play" tip={props.hint}>
        <label class="set-check">
          <input type="checkbox" checked={use().on} onChange={(e) => set({ on: e.currentTarget.checked })} />
          <span>{use().on ? tl('On') : tl('Off')}</span>
        </label>
      </Row>
      <Row label="Sound">
        <div class="set-inline">
          <select class="box wide" aria-label={tl('Sound')} onChange={(e) => set({ sound: e.currentTarget.value as SoundUse['sound'] })}>
            <For each={SOUND_IDS}>
              {(id) => (
                <option value={id} selected={use().sound === id}>
                  {tl(SOUND_NAMES[id])}
                </option>
              )}
            </For>
          </select>
          <button class="btn" data-tip={props.place === 'alerts' ? 'Play it' : props.place === 'trades' ? 'Play it for a buy, then a sell' : 'Play it for a short closed out, then a long'} onClick={() => preview(props.place)}>
            {tl('Preview')}
          </button>
        </div>
      </Row>
      <Row label="Volume">
        <div class="set-inline">
          <input type="range" aria-label={tl('Volume')} min="0" max="100" step="5" value={Math.round(use().volume * 100)} style={{ flex: 1, 'accent-color': 'var(--primary)' }} onChange={(e) => set({ volume: Number(e.currentTarget.value) / 100 })} />
          <span class="num dim">{Math.round(use().volume * 100)}%</span>
        </div>
      </Row>
      <Show when={sized()}>
        {(u) => (
          <Row label="Smallest" tip="Nothing smaller sounds; the bigger past it, the louder and longer">
            <select class="box wide" aria-label={tl('Smallest')} onChange={(e) => set({ minUsd: Number(e.currentTarget.value) })}>
              <For each={SOUND_MIN_USD}>
                {(v) => (
                  <option value={v} selected={u().minUsd === v}>
                    {`≥ $${v >= 1e6 ? `${v / 1e6}M` : v >= 1e3 ? `${v / 1e3}K` : v}`}
                  </option>
                )}
              </For>
            </select>
          </Row>
        )}
      </Show>
    </div>
  );
}

export function SoundsSection() {
  return (
    <>
      <h2>{tl('Sounds')}</h2>
      <p class="lead">{tl('Played in this browser only, not on Telegram.')}</p>
      <SoundCard place="alerts" title="Alerts" hint="Price alerts, as they fire in this page" />
      <SoundCard place="liquidations" title="Liquidations" hint="Liquidations on the Liquidations panel's ticker, a long closed out lower than a short" />
      <SoundCard place="trades" title="Tape order sound" hint="Large orders on the Tape panel's market, buys higher than sells" />
      <div class="set-card">
        <Row label="At most" tip="Of a burst only the biggest plays. Liquidations and tape orders are counted apart; alerts always sound.">
          <select class="box wide" aria-label={tl('At most')} onChange={(e) => setSoundPrefs({ perSecond: Number(e.currentTarget.value) })}>
            <For each={PER_SECOND}>
              {(n) => (
                <option value={n} selected={soundPrefs().perSecond === n}>
                  {n === 1 ? tl('1 sound a second') : tlf('{0} sounds a second', n)}
                </option>
              )}
            </For>
          </select>
        </Row>
      </div>
    </>
  );
}
