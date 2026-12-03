/**
 * How a chart's studies and layers draw, where the reader changed it. By
 * `owner/plot` — a study's id or a layer's, and one of its plots — either
 * `colour,width,off,pattern` or a number the owner takes. A value back at its default
 * is forgotten, so a chart left alone stores nothing. The engine reads the same
 * spelling (`Styles::parse` in muara-render).
 */
export type StudyStyles = Record<string, string>;

export interface PlotStyle {
  /** `#rrggbb` or `#rrggbbaa`; empty is the study's own. */
  color: string;
  /** Empty is the study's own. */
  width: string;
  off: boolean;
  /** `0` solid, `1` dashed, `2` dotted; empty is the study's own. */
  pattern: string;
}

export const splitList = (s: string): string[] =>
  s
    .split(',')
    .map((x) => x.trim())
    .filter(Boolean);

const at = (owner: string, plot: string): string => `${owner}/${plot}`;
const ownerOf = (key: string): string => key.slice(0, key.indexOf('/'));

export function plotStyle(styles: StudyStyles | undefined, owner: string, plot: string): PlotStyle {
  const [color = '', width = '', off = '', pattern = ''] = (styles?.[at(owner, plot)] ?? '').split(',');
  return { color, width, off: off === '1', pattern };
}

export function withPlot(styles: StudyStyles | undefined, owner: string, plot: string, patch: Partial<PlotStyle>): StudyStyles {
  const p = { ...plotStyle(styles, owner, plot), ...patch };
  const next = { ...styles };
  if (p.color || p.width || p.off || p.pattern) next[at(owner, plot)] = `${p.color},${p.width},${p.off ? '1' : ''}${p.pattern ? `,${p.pattern}` : ''}`;
  else delete next[at(owner, plot)];
  return next;
}

export function numberOf(styles: StudyStyles | undefined, owner: string, key: string, fallback: number): number {
  const raw = styles?.[at(owner, key)];
  return raw !== undefined && Number.isFinite(Number(raw)) ? Number(raw) : fallback;
}

export function withNumber(styles: StudyStyles | undefined, owner: string, key: string, value: number, fallback: number): StudyStyles {
  const next = { ...styles };
  if (value === fallback) delete next[at(owner, key)];
  else next[at(owner, key)] = String(value);
  return next;
}

/** What it was changed to, carried to the same study with other parameters. */
export function renameOwner(styles: StudyStyles | undefined, from: string, to: string): StudyStyles {
  return Object.fromEntries(Object.entries(styles ?? {}).map(([key, value]) => [ownerOf(key) === from ? `${to}${key.slice(from.length)}` : key, value]));
}

/** Everything of one owner's forgotten: it was removed, or put back to its defaults. */
export function dropOwner(styles: StudyStyles | undefined, owner: string): StudyStyles {
  return Object.fromEntries(Object.entries(styles ?? {}).filter(([key]) => ownerOf(key) !== owner));
}

/** What the engine is sent. */
export const serializeStyles = (styles: StudyStyles | undefined): string =>
  Object.entries(styles ?? {})
    .map(([key, value]) => `${key}=${value}`)
    .join(';');

// A Frost Script's owner is `fx-<id>:<inputs…>`: a dash, and room for a few long inputs (a date is 13 digits).
const KEY = /^[a-z0-9.:-]{1,160}\/[A-Za-z0-9]{1,20}$/;
const VALUE = /^[#0-9a-fA-F.,]{0,32}$/;

/** A stored chart's styles, with what cannot be one left out. */
export function readStyles(raw: unknown): StudyStyles {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return {};
  return Object.fromEntries(Object.entries(raw).filter(([key, value]) => KEY.test(key) && typeof value === 'string' && VALUE.test(value)).slice(0, 300)) as StudyStyles;
}

/** A study swapped for the same one with other parameters: shown or hidden as it was, and styled. */
export function replaceStudy(panel: { studies: string; hidden: string; studyStyles?: StudyStyles }, from: string, to: string): { studies: string; hidden: string; studyStyles: StudyStyles } {
  const kind = from.split(':')[0]!;
  const swap = (list: string) => {
    const items = list.split(',');
    if (items.includes(from)) return items.map((s) => (s === from ? to : s)).join(',');
    let done = false;
    return items
      .map((s) => {
        if (!done && (s === kind || s.startsWith(`${kind}:`)) && from.startsWith(`${s}:`)) {
          done = true;
          return to;
        }
        return s;
      })
      .join(',');
  };
  return { studies: swap(panel.studies), hidden: swap(panel.hidden), studyStyles: renameOwner(panel.studyStyles, from, to) };
}

/**
 * `list` without the study whose id is `id`. A study can be stored shorter than
 * its id (a template writes `bookheat`; the engine names it with every
 * parameter, `bookheat:8:9:…`), so where none is written as the id, the first
 * written as its kind and the start of its parameters goes, as `replaceStudy`
 * finds one.
 */
export function withoutStudy(list: string, id: string): string {
  const items = splitList(list);
  if (items.includes(id)) return items.filter((s) => s !== id).join(',');
  const kind = id.split(':')[0]!;
  const at = items.findIndex((s) => (s === kind || s.startsWith(`${kind}:`)) && id.startsWith(`${s}:`));
  return (at < 0 ? items : items.filter((_, i) => i !== at)).join(',');
}

const listed = (list: string, item: string): string => [...splitList(list).filter((x) => x !== item), item].join(',');
const unlisted = (list: string, item: string): string => splitList(list).filter((x) => x !== item).join(',');

/** A built-in layer taken off a chart: hidden, so nothing draws it, with no legend row, and its settings forgotten as a removed study's are. */
export function withoutLayer(panel: { hidden: string; removed: string; studyStyles?: StudyStyles }, layer: string): { hidden: string; removed: string; studyStyles: StudyStyles } {
  return { hidden: listed(panel.hidden, layer), removed: listed(panel.removed, layer), studyStyles: dropOwner(panel.studyStyles, layer) };
}

/** A built-in layer back on a chart, and drawn. */
export function withLayer(panel: { hidden: string; removed: string }, layer: string): { hidden: string; removed: string } {
  return { hidden: unlisted(panel.hidden, layer), removed: unlisted(panel.removed, layer) };
}
