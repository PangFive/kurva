/**
 * Poloniex: USDT perpetuals are sized in contracts of `ctVal` coins.
 *
 * Here: a perpetual's contract in coins (`contractSize`), for the DOM, the
 * tape, the chart and liquidations.
 */
import { num, type ContractSize } from '../kit';

/** A perpetual's contract in coins (`ctVal`); its REST answers no page, so it is asked through the relay. */
export const contractSize: ContractSize = {
  url: (native) => `https://api.poloniex.com/v3/market/allInstruments?symbol=${encodeURIComponent(native)}`,
  read: (body, native) => {
    const n = num((body as { data?: { symbol: string; ctVal: number | string }[] } | null)?.data?.find((c) => c.symbol === native)?.ctVal);
    return Number.isFinite(n) && n > 0 ? n : Number.NaN;
  },
};
