/**
 * A price alert's conditions, how it is named — TradingView's conditions and
 * wording: `ETHFIUSDT.P Crossing 0.6223` — and which way its level is reached.
 * When it is due is the Rust engine's to say (./rules-engine).
 */
import type { AlertCondition } from './api';
import { formatPrice } from './format';
import { isPerp, symbolOf } from './markets';

export const CONDITIONS: { value: AlertCondition; label: string }[] = [
  { value: 'crossing', label: 'Crossing' },
  { value: 'crossing_up', label: 'Crossing Up' },
  { value: 'crossing_down', label: 'Crossing Down' },
  { value: 'greater', label: 'Greater Than' },
  { value: 'less', label: 'Less Than' },
];

export const conditionLabel = (c: AlertCondition): string => CONDITIONS.find((x) => x.value === c)?.label ?? c;

/**
 * Which way the price came to the level: true it rose to it, false it fell,
 * null when nothing says. The price the level was set from decides it — set it
 * above the market and reaching it is a rise — and without that the condition
 * does, leaving a bare crossing with nothing to say.
 */
export function rose(condition: AlertCondition, level: number, startPrice: number | null): boolean | null {
  if (startPrice !== null && startPrice !== level) return startPrice < level;
  if (condition === 'greater' || condition === 'crossing_up') return true;
  if (condition === 'less' || condition === 'crossing_down') return false;
  return null;
}

/** A market as TradingView names it: `BTCUSDT.P` for a perpetual. */
export const tvName = (market: string): string => (isPerp(market) ? `${symbolOf(market)}.P` : symbolOf(market));

export function alertTitle(a: { market: string; condition: AlertCondition; price: number }, digits?: number): string {
  return `${tvName(a.market)} ${conditionLabel(a.condition)} ${formatPrice(a.price, digits)}`;
}
