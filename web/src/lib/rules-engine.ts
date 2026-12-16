/**
 * The Rust alert engine (crates/rules-wasm) in the browser: price alerts tick by
 * tick, and rules checked and weighed over closed bars. The module is loaded on
 * the first call, not with the page, and the server weighs with the same code.
 *
 * A refusal (`ok: false`) is an answer, not an error: it is returned. Only a
 * module that does not load rejects, and the next call tries again.
 */
import type { AlertCondition } from './api';
import type { RuleCatalog } from './rule-form';

export interface EngineRefusal {
  ok: false;
  error: { what: string; token: string };
}

/** What a price alert remembers between ticks; kept and given back as it is. */
export interface PriceState {
  last: number | null;
  armed: boolean;
  firedAt: number | null;
  done: boolean;
  /** A cross held back by the gap between firings; left out when none. */
  pending?: 'up' | 'down';
}

export interface PriceRule {
  condition: AlertCondition;
  level: number;
  /** Every time, rather than once. */
  repeat: boolean;
}

export type PriceStep = { ok: true; fired: boolean; state: PriceState } | EngineRefusal;

export interface Rule {
  v: number;
  any?: boolean;
  rows: { source: string; op: string; target: string }[];
  timeframe?: string;
}

export type RuleCheck =
  | {
      ok: true;
      /** Equal rules have one. */
      key: string;
      title: string;
      /** The rule written the one way. */
      rule: Rule;
      /** Silent for part of the time at this timeframe; `reason` says why. */
      partial?: true;
      reason?: string;
      partialRows?: { row: string; line: string; period: string; reason: string }[];
    }
  | EngineRefusal;

interface Weighed {
  ok: true;
  key: string;
  title: string;
  /** How many bars were weighed. */
  bars: number;
  /** False when a line it reads held no value over them (`blind` says which). */
  judgeable: boolean;
  blind: { row: string; line: string }[];
}

export type RuleEval = (Weighed & { fired: boolean; time: number | null; close: number | null }) | EngineRefusal;

export type RulePreview = (Weighed & { from: number | null; fired: number[] }) | EngineRefusal;

/** A rule in the engine's words: all of it in one line, and row by row. */
export type RuleText = { ok: true; title: string; rows: string[] } | EngineRefusal;

/** The built module, with the exports its generated types may not list yet. */
type Engine = typeof import('../wasm/rules/rules.js') & {
  rule_catalog?: () => string;
  describe_rule?: (rule: string) => string;
};

let engine: Engine | null = null;
let loading: Promise<Engine> | null = null;

async function load(): Promise<Engine> {
  const [module, { default: url }] = await Promise.all([import('../wasm/rules/rules.js'), import('../wasm/rules/rules_bg.wasm?url')]);
  await module.default({ module_or_path: url });
  engine = module;
  return module;
}

function ready(): Promise<Engine> {
  loading ??= load().catch((e: unknown) => {
    loading = null;
    throw e;
  });
  return loading;
}

export async function loadRulesEngine(): Promise<void> {
  await ready();
}

export const rulesEngineReady = (): boolean => engine !== null;

/**
 * One price tick: `state` is what the last one returned, null for a fresh alert.
 * It answers at once, so the engine must be loaded (`rulesEngineReady`).
 */
export function priceStep(rule: PriceRule, state: PriceState | null, price: number, now: number): PriceStep {
  if (!engine) throw new Error('the alert engine is not loaded');
  const alert = JSON.stringify({ v: 1, condition: rule.condition, level: rule.level, repeat: rule.repeat });
  return JSON.parse(engine.price_step(alert, state ? JSON.stringify(state) : '', price, now)) as PriceStep;
}

const text = (rule: object | string): string => (typeof rule === 'string' ? rule : JSON.stringify(rule));

export async function validateRule(rule: object | string): Promise<RuleCheck> {
  return JSON.parse((await ready()).validate(text(rule))) as RuleCheck;
}

/** `bars`: eight columns of closed bars, oldest first (crates/rules-wasm `bars_of`). */
export async function evaluateRule(rule: object | string, bars: Float64Array): Promise<RuleEval> {
  return JSON.parse((await ready()).evaluate(text(rule), bars)) as RuleEval;
}

export async function previewRule(rule: object | string, bars: Float64Array): Promise<RulePreview> {
  return JSON.parse((await ready()).preview(text(rule), bars)) as RulePreview;
}

/** How many closed bars to give `evaluateRule` and `previewRule`. */
export async function evalBars(): Promise<number> {
  return (await ready()).eval_bars();
}

/** What a rule row can read and compare, for the form that builds rows. */
export async function ruleCatalog(): Promise<RuleCatalog> {
  const { rule_catalog } = await ready();
  if (!rule_catalog) throw new Error('the alert engine is out of date');
  return JSON.parse(rule_catalog()) as RuleCatalog;
}

export async function describeRule(rule: object | string): Promise<RuleText> {
  const { describe_rule } = await ready();
  if (!describe_rule) throw new Error('the alert engine is out of date');
  return JSON.parse(describe_rule(text(rule))) as RuleText;
}
