/**
 * A layout saved before the feed studies were renamed. They went by `cg` and their id
 * (`cgliqheat`), and their panes by `cg` and a number (`cg3`); both read as today's names.
 */
const LEGACY_STUDIES = new RegExp(`\\bcg(${['aggspotdepthdelta', 'aggspotdepthratio', 'aggfutdepthdelta', 'aggfutdepthratio', 'aggspotdepth', 'aggspottaker', 'obdepthdelta', 'obdepthratio', 'aggfutdepth', 'aggfuttaker', 'aggspotvol', 'takercount', 'aggfutvol', 'bookheat', 'takerqty', 'funding', 'futspot', 'liqheat', 'obdepth', 'premium', 'spotcvd', 'futcvd', 'whale1', 'whale2', 'whale3', 'whale4', 'taker', 'fng', 'liq', 'ls'].join('|')})\\b`, 'g');
const LEGACY_PANES = /\bcg(\d{1,2})\b/g;

/**
 * The Liquidity Heatmap's inputs with muara-core's defaults, and how many of them an id always writes.
 * The depth curve (input 21) is off by default: an id that leaves it out reads it off, and on is written
 * as an explicit 1. A test holds this table equal to the definition in crates/core/src/studies.rs.
 */
export const BOOK_HEAT_DEFAULTS: readonly number[] = [0, 100, 0, 1, 1, 3, 20, 0, 0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1];
export const BOOK_HEAT_WRITTEN = 16;

/**
 * The id a Liquidity Heatmap is first added as: its usual inputs, with nothing past
 * the always-written ones. `defaultId` in study-schema gives the same one; a test holds them equal.
 */
export const BOOK_HEAT_FIRST = 'bookheat:0:100:0:1:1:3:20:0:0:0:0:0:1:1:1:0';

/**
 * A Liquidity Heatmap id as the engine names it (`StudySpec::id` in muara-core): its first sixteen
 * inputs always, the rest only up to the last one that is not its default, so a hide, a style or a
 * removal written for the engine's id still finds it. Shorter ids (a bare `bookheat` too) gain the
 * defaults they left out; an id with the depth curve written as 1 keeps it. Applying it twice changes nothing.
 */
export function canonicalBookHeat(id: string): string {
  const [kind, ...parts] = id.split(':');
  if (kind !== 'bookheat' || parts.some((p) => p.trim() === '' || !Number.isFinite(Number(p)))) return id;
  while (parts.length < BOOK_HEAT_WRITTEN) parts.push(String(BOOK_HEAT_DEFAULTS[parts.length]));
  while (parts.length > BOOK_HEAT_WRITTEN && parts.length <= BOOK_HEAT_DEFAULTS.length && Number(parts[parts.length - 1]) === BOOK_HEAT_DEFAULTS[parts.length - 1]) parts.pop();
  return [kind, ...parts].join(':');
}

/**
 * Every `bookheat` in a list, or as a style key's owner, as its canonical id. The settings read
 * what an id leaves out as the definition's defaults, and the engine hides, styles and removes
 * by its own full id.
 */
const BOOK_HEAT_IDS = /(^|,)(bookheat(?::[^,/:]*)*)(?=[,/]|$)/g;

/** A list or spec string (studies, hidden layers, pane weights, a style owner) with today's names. */
export const migrateIds = (text: string): string => text.replace(LEGACY_STUDIES, '$1').replace(LEGACY_PANES, 'fd$1').replace(BOOK_HEAT_IDS, (_all, lead: string, id: string) => lead + canonicalBookHeat(id));

/**
 * Studies with each heatmap's floor (its third setting) at 0. The floor changed
 * meaning, from a share of the 98th percentile to a share of the strongest
 * cell, so a chart saved before it reads the old value as 0, once.
 */
export const resetHeatFloors = (studies: string): string =>
  studies
    .split(',')
    .map((spec) => {
      const parts = spec.split(':');
      if ((parts[0] === 'bookheat' || parts[0] === 'liqheat') && parts.length > 3) parts[3] = '0';
      return parts.join(':');
    })
    .join(',');

/**
 * Studies with the liquidity heatmap's opacity at 100 where it was the old
 * default of 80: the reference draws it fully opaque.
 */
export const liftBookOpacity = (studies: string): string =>
  studies
    .split(',')
    .map((spec) => {
      const parts = spec.split(':');
      if (parts[0] === 'bookheat' && parts[2] === '80') parts[2] = '100';
      return parts.join(':');
    })
    .join(',');

/**
 * Studies with the liquidity heatmap's full-colour share and screen range as
 * the reference's definition has them (20 %, off), where they still hold the
 * defaults that had crept in (38 %, on).
 */
export const bookHeatAsReference = (studies: string): string =>
  studies
    .split(',')
    .map((spec) => {
      const parts = spec.split(':');
      if (parts[0] === 'bookheat') {
        if (parts[7] === '38') parts[7] = '20';
        if (parts[11] === '1') parts[11] = '0';
      }
      return parts.join(':');
    })
    .join(',');

/** A chart's styles with each key's owner under today's name. */
export const migrateStyleKeys = (styles: Record<string, string>): Record<string, string> =>
  Object.fromEntries(Object.entries(styles).map(([key, value]) => [migrateIds(key), value]));
