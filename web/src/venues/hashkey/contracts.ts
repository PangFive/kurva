/**
 * HashKey Global: USDT perpetuals are sized in contracts of
 * `contractMultiplier` coins.
 *
 * Here: a perpetual's contract in coins (`contractSize`), for the DOM, the tape
 * and the chart.
 */
import { num, type ContractSize } from '../kit';

/** A perpetual's contract in coins, from the exchange list: asked for one market, it leaves the multiplier out. */
export const contractSize: ContractSize = {
  url: () => 'https://api-glb.hashkey.com/api/v1/exchangeInfo',
  read: (body, native) => num((body as { contracts?: { symbol: string; contractMultiplier: string }[] }).contracts?.find((c) => c.symbol === native)?.contractMultiplier) || 1,
};
