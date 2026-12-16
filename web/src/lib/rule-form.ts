/**
 * The rows of a rule alert as a form holds them, put together into the engine's
 * words. The engine's catalogue (crates/rules-wasm `rule_catalog`) says what a
 * row can read and compare and how each word is written; this only fills the
 * `{name}` places in those templates. Whether a rule is good, and what it says,
 * is the engine's to answer (./rules-engine `validateRule`, `describeRule`).
 */
import type { Rule } from './rules-engine.ts';

export interface CatalogParam {
  name: string;
  label: string;
  default: number;
  min: number;
  max: number;
  step: number;
  options?: { value: number; label: string }[];
}

export interface CatalogSource {
  id: string;
  label: string;
  group: string;
  token: string;
  params: CatalogParam[];
  runningTotal?: boolean;
  runningTotalWhen?: Record<string, number>;
}

export type TargetKind = 'value' | 'source' | 'average' | 'channel' | 'percent' | 'bars' | 'pivots';

export interface CatalogTarget {
  kind: TargetKind;
  token: string;
  params: CatalogParam[];
}

export interface CatalogOp {
  id: string;
  label: string;
  token: string;
  params: CatalogParam[];
  needsTarget: boolean;
  /** Read only off a study's line, not a price or volume field. */
  needsStudy: boolean;
  targets: CatalogTarget[];
}

export interface RuleCatalog {
  v: number;
  sources: CatalogSource[];
  ops: CatalogOp[];
}

/** The inputs of one template, as typed. */
export type Values = Record<string, string>;

/** A source picked, with its inputs. */
export interface SourcePick {
  id: string;
  values: Values;
}

export interface RowDraft {
  source: SourcePick;
  op: string;
  opValues: Values;
  kind: TargetKind;
  /** The inputs of the target's kind; a channel's two bounds among them. */
  targetValues: Values;
  /** The line compared with, where the kind is `source`. */
  other: SourcePick;
  /** A channel bound that is a line rather than the number typed. */
  low: SourcePick | null;
  high: SourcePick | null;
}

/** The engine weighs no more rows than this in one rule. */
export const MAX_RULE_ROWS = 4;

/** The timeframes the server weighs a rule on and the form offers. */
export const RULE_TIMEFRAMES = ['1m', '5m', '15m', '30m', '1h', '2h', '4h', '6h', '12h', '1d'];

export const defaultsOf = (params: CatalogParam[]): Values => Object.fromEntries(params.map((p) => [p.name, String(p.default)]));

export const sourceOf = (catalog: RuleCatalog, id: string): CatalogSource | undefined => catalog.sources.find((s) => s.id === id);
export const opOf = (catalog: RuleCatalog, id: string): CatalogOp | undefined => catalog.ops.find((o) => o.id === id);
export const targetOf = (op: CatalogOp | undefined, kind: TargetKind): CatalogTarget | undefined => op?.targets.find((t) => t.kind === kind);

/** A price or volume field of the bar, which no study's line stands behind. */
export const isField = (source: CatalogSource | undefined): boolean => !!source && source.token === source.id;

/** A source picked with its inputs as the catalogue starts them. */
export function pickSource(catalog: RuleCatalog, id: string): SourcePick {
  return { id, values: defaultsOf(sourceOf(catalog, id)?.params ?? []) };
}

/** The template with each input in its place; null while one is blank or not a number. */
export function fill(token: string, values: Values): string | null {
  let whole = true;
  const out = token.replace(/\{(\w+)\}/g, (_, name: string) => {
    const typed = values[name]?.trim();
    const n = typed ? Number(typed) : Number.NaN;
    if (!Number.isFinite(n)) whole = false;
    return String(n);
  });
  return whole ? out : null;
}

export function sourceWord(catalog: RuleCatalog, pick: SourcePick): string | null {
  const source = sourceOf(catalog, pick.id);
  return source ? fill(source.token, pick.values) : null;
}

/** Another condition: the target's kind and inputs are kept where it takes the same kind. */
export function withOp(catalog: RuleCatalog, row: RowDraft, id: string): RowDraft {
  const op = opOf(catalog, id);
  if (!op) return row;
  const kept = targetOf(op, row.kind);
  const target = kept ?? op.targets[0];
  if (!target) return row;
  return { ...row, op: id, opValues: defaultsOf(op.params), kind: target.kind, targetValues: kept ? row.targetValues : defaultsOf(target.params), low: kept ? row.low : null, high: kept ? row.high : null };
}

/** Another form of the condition's third word. */
export function withKind(catalog: RuleCatalog, row: RowDraft, kind: TargetKind): RowDraft {
  const target = targetOf(opOf(catalog, row.op), kind);
  return target ? { ...row, kind, targetValues: defaultsOf(target.params), low: null, high: null } : row;
}

/** Another source; a condition it cannot be read with gives way to the first it can. */
export function withSource(catalog: RuleCatalog, row: RowDraft, id: string): RowDraft {
  const next = { ...row, source: pickSource(catalog, id) };
  if (!isField(sourceOf(catalog, id)) || !opOf(catalog, row.op)?.needsStudy) return next;
  const first = catalog.ops.find((o) => !o.needsStudy);
  return first ? withOp(catalog, next, first.id) : next;
}

/** A new row: RSI crossing down 30 where the catalogue has them, else its first source and condition. */
export function newRow(catalog: RuleCatalog): RowDraft {
  const rsi = sourceOf(catalog, 'rsi/rsi');
  const source = rsi ?? catalog.sources[0];
  const op = (rsi && opOf(catalog, 'crossing_down')) || catalog.ops[0];
  const target = op?.targets[0];
  const values = defaultsOf(target?.params ?? []);
  if (rsi && target?.kind === 'value') values.value = '30';
  return {
    source: pickSource(catalog, source?.id ?? ''),
    op: op?.id ?? '',
    opValues: defaultsOf(op?.params ?? []),
    kind: target?.kind ?? 'value',
    targetValues: values,
    other: pickSource(catalog, sourceOf(catalog, 'ema/ema')?.id ?? source?.id ?? ''),
    low: null,
    high: null,
  };
}

/** A row's three words, or null while something in it is not filled in. */
export function rowWords(catalog: RuleCatalog, row: RowDraft): Rule['rows'][number] | null {
  const source = sourceWord(catalog, row.source);
  const op = opOf(catalog, row.op);
  const target = targetOf(op, row.kind);
  if (source === null || !op || !target) return null;
  const word = fill(op.token, row.opValues);
  let third: string | null;
  if (row.kind === 'source') {
    const other = sourceWord(catalog, row.other);
    third = other === null ? null : target.token.replace('{source}', other);
  } else if (row.kind === 'channel') {
    const values = { ...row.targetValues };
    let token = target.token;
    for (const bound of ['low', 'high'] as const) {
      const line = row[bound];
      if (!line) continue;
      const other = sourceWord(catalog, line);
      if (other === null) return null;
      token = token.replace(`{${bound}}`, other);
    }
    third = fill(token, values);
  } else {
    third = fill(target.token, row.targetValues);
  }
  return word === null || third === null ? null : { source, op: word, target: third };
}

/** The rule of these rows, or null while one is not filled in. */
export function buildRule(catalog: RuleCatalog, rows: RowDraft[], any: boolean, timeframe: string): Rule | null {
  const words = rows.map((row) => rowWords(catalog, row));
  if (!words.length || words.some((w) => w === null)) return null;
  return { v: catalog.v, any, rows: words as Rule['rows'], timeframe };
}
