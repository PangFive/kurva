/**
 * Which intervals a study is drawn on. The reference lists these thirteen; a
 * study switched off on one is kept in the chart's list and only not drawn
 * there. Stored as a mask in the chart's styles under the study's own id, so
 * it follows the study when its inputs change.
 */
import { splitList, type StudyStyles } from './study-style';

export const SHOW_INTERVALS = ['1m', '3m', '5m', '15m', '30m', '1h', '2h', '4h', '6h', '8h', '12h', '1D', '1W'] as const;

/** The style key the mask is kept under. */
const PLOT = 'hideOn';

/** A timeframe's place in SHOW_INTERVALS, by the app's own spelling of it. */
const PLACE: Record<string, number> = Object.fromEntries([...SHOW_INTERVALS.map((s, i) => [s, i] as const), ['1d', 11] as const, ['1w', 12] as const]);

/** The bit for a timeframe; 0 for one the list does not name, which is never switched off. */
export const intervalBit = (timeframe: string): number => {
  const i = PLACE[timeframe];
  return i === undefined ? 0 : 1 << i;
};

/** The intervals a study is switched off on. */
export const hiddenMask = (styles: StudyStyles | undefined, owner: string): number => {
  const v = Number(styles?.[`${owner}/${PLOT}`] ?? 0);
  return Number.isFinite(v) ? v & ((1 << SHOW_INTERVALS.length) - 1) : 0;
};

/** The styles with a study's mask set; none switched off is nothing kept. */
export const withHiddenMask = (styles: StudyStyles | undefined, owner: string, mask: number): StudyStyles => {
  const next = { ...(styles ?? {}) };
  const key = `${owner}/${PLOT}`;
  if (mask) next[key] = String(mask);
  else delete next[key];
  return next;
};

/** The studies of a chart switched off on this timeframe. */
export const offOn = (panel: { studies: string; studyStyles?: StudyStyles }, timeframe: string): string[] => {
  const bit = intervalBit(timeframe);
  if (!bit) return [];
  return splitList(panel.studies).filter((id) => (hiddenMask(panel.studyStyles, id) & bit) !== 0);
};
