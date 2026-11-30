/**
 * A layout saved before the feed studies were renamed. They went by `cg` and their id
 * (`cgliqheat`), and their panes by `cg` and a number (`cg3`); both read as today's names.
 */
const LEGACY_STUDIES = new RegExp(`\\bcg(${['aggspotdepthdelta', 'aggspotdepthratio', 'aggfutdepthdelta', 'aggfutdepthratio', 'aggspotdepth', 'aggspottaker', 'obdepthdelta', 'obdepthratio', 'aggfutdepth', 'aggfuttaker', 'aggspotvol', 'takercount', 'aggfutvol', 'bookheat', 'takerqty', 'funding', 'futspot', 'liqheat', 'obdepth', 'premium', 'spotcvd', 'futcvd', 'whale1', 'whale2', 'whale3', 'whale4', 'taker', 'fng', 'liq', 'ls'].join('|')})\\b`, 'g');
const LEGACY_PANES = /\bcg(\d{1,2})\b/g;

/** A list or spec string (studies, hidden layers, pane weights, a style owner) with today's names. */
export const migrateIds = (text: string): string => text.replace(LEGACY_STUDIES, '$1').replace(LEGACY_PANES, 'fd$1');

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
