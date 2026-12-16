/**
 * MEXC: USDT perpetuals are sized in contracts of `contractSize` coins.
 *
 * Here: a perpetual's contract in coins (`contractSize`), for the DOM, the tape
 * and the chart.
 */
import { num, type ContractSize } from '../kit';

/** A perpetual's contract in coins; its page answers no browser, so it is asked through the relay. */
export const contractSize: ContractSize = {
  url: (native) => `https://contract.mexc.com/api/v1/contract/detail?symbol=${encodeURIComponent(native)}`,
  read: (body) => {
    const n = num((body as { data?: { contractSize?: number | string } } | null)?.data?.contractSize);
    return Number.isFinite(n) && n > 0 ? n : Number.NaN;
  },
};
