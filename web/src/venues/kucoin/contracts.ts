/**
 * KuCoin: USDT perpetuals are sized in contracts of `multiplier` coins.
 *
 * Here: a perpetual's contract in coins (`contractSize`), for the DOM, the tape
 * and the chart.
 */
import { num, type ContractSize } from '../kit';

/** A perpetual's contract in coins (`multiplier`); its page answers no browser, so it is asked through the relay. */
export const contractSize: ContractSize = {
  url: (native) => `https://api-futures.kucoin.com/api/v1/contracts/${encodeURIComponent(native)}`,
  read: (body) => {
    const n = num((body as { data?: { multiplier?: number | string } } | null)?.data?.multiplier);
    return Number.isFinite(n) && n > 0 ? n : Number.NaN;
  },
};
