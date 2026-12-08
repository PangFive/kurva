/**
 * The heatmaps' locked amounts (`thresholdAmount`, `ceilingAmount`) are in one
 * symbol's money or coins: a chart moved to another symbol has them back at 0,
 * so the percent inputs, which adapt, apply again.
 */
import type { StudyParam } from '../engine/protocol.ts';
import { HEATMAP_AMOUNTS, studyId } from './study-schema.ts';
import { renameOwner, type StudyStyles } from './study-style.ts';

/** One study's id with its amounts at 0; the id itself where none is set. */
function cleared(id: string): string {
  const [kind = '', ...inputs] = id.split(':');
  const at = HEATMAP_AMOUNTS[kind];
  if (!at?.some((i) => Number(inputs[i] ?? 0) !== 0)) return id;
  const values = inputs.map(Number);
  for (const i of at) if (i < values.length) values[i] = 0;
  // `studyId` drops trailing defaults only past a heatmap's always-written inputs, and each of those defaults to 0.
  return studyId({ kind, params: values.map(() => ({ default: 0 }) as StudyParam) }, values);
}

/** A comma list of study ids with every heatmap amount at 0. Two that differed only in them are left as one. */
export function clearHeatmapAmounts(studyIds: string): string {
  const before = studyIds.split(',');
  const after = before.map(cleared);
  const rewritten = new Set(after.filter((id, i) => id !== before[i]));
  return after.filter((id, i) => !rewritten.has(id) || after.indexOf(id) === i).join(',');
}

/** The patch that clears a chart's amounts, what is hidden and styled following each new id; null where none is set. */
export function withoutHeatmapAmounts(chart: { studies: string; hidden: string; studyStyles?: StudyStyles }): { studies: string; hidden: string; studyStyles: StudyStyles } | null {
  const moved = chart.studies.split(',').filter((id) => cleared(id) !== id);
  if (moved.length === 0) return null;
  return {
    studies: clearHeatmapAmounts(chart.studies),
    hidden: clearHeatmapAmounts(chart.hidden),
    studyStyles: moved.reduce((styles, id) => renameOwner(styles, id, cleared(id)), { ...chart.studyStyles }),
  };
}
