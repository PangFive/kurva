/**
 * Bitunix: perpetuals, sized in coins. Its REST answers no page, so candles
 * come through the server's relay.
 *
 * Here: its chart sockets (`CANDLES`) and candle pages (`rows`).
 */
import { num, relay, HOUR_MS, type Json, type Protocol, type Row, type Rows } from '../kit';
import { bar, barOpen, inRange } from '../kit-bars';

/** Bitunix's socket names for a bar length: its 2h stream sends hourly bars, so that one is folded (see intervals). */
const BITUNIX_NAMES: Record<string, string> = { '1m': '1min', '5m': '5min', '15m': '15min', '30m': '30min', '1h': '60min', '4h': '4h', '6h': '6h', '12h': '12h', '1d': '1day', '1w': '1week', '1M': '1month' };

const BITUNIX_MS: Record<string, number> = { '1m': 60_000, '5m': 300_000, '15m': 900_000, '30m': 1_800_000, '1h': HOUR_MS, '4h': 4 * HOUR_MS, '6h': 6 * HOUR_MS, '12h': 12 * HOUR_MS, '1d': 24 * HOUR_MS };

/** Where the bar holding `at` starts: on UTC boundaries, a week on Monday, a month on its first. */
export const bitunixOpen = (interval: string, at: number): number => barOpen(BITUNIX_MS[interval], interval, at);

/**
 * Bitunix: a forming bar carries no start of its own, so it is placed by the
 * frame's time. Its channels are named `market_kline_<name>`; any number pinged
 * is answered, and a socket that says nothing for a minute is closed.
 */
function candleSocket(urls: string[]): Protocol {
  const names = Object.entries(BITUNIX_NAMES);
  return {
    urls,
    topic: (spec) => (spec.kind === 'kline' ? `market_kline_${BITUNIX_NAMES[spec.interval] ?? spec.interval}|${spec.symbol}` : ''),
    frames: (op, topics) => [{ op, args: topics.map((t) => ({ symbol: t.split('|')[1], ch: t.split('|')[0] })) }],
    read(m, emit) {
      const ch = typeof m.ch === 'string' ? m.ch : '';
      const k = m.data as Json | undefined;
      const interval = names.find(([, n]) => ch === `market_kline_${n}`)?.[0];
      if (!interval || !k || k.o === undefined) return;
      emit(`${ch}|${m.symbol}`, bar(bitunixOpen(interval, num(m.ts)), k.o, k.h, k.l, k.c, num(k.b)));
    },
    heartbeat: { op: 'ping', ping: 1 },
  };
}

/** Chart sockets, by name. */
export const CANDLES: Record<string, () => Protocol> = {
  'bitunix-perp': () => candleSocket(['wss://fapi.bitunix.com/public/', ...relay('bitunix-perp')]),
};

/** Candle rows, oldest first, in coins (see kit's `Rows`). */
export const rows: Rows = async (venue, native, interval, range, limit, getJson, ms) => {
  const end = range.end ?? Date.now();
  switch (venue) {
    case 'bitunix-perp': {
      // `limit` bars (two hundred at most) up to the end, newest first. Through the relay: Bitunix answers no page.
      // Asked with an end, it leaves out the last bars before it, so the latest page is asked without one.
      let url = `https://fapi.bitunix.com/api/v1/futures/market/kline?symbol=${native}&interval=${interval}&limit=${Math.min(limit, 200)}`;
      if (range.end !== undefined) url += `&endTime=${range.end}`;
      if (range.start !== undefined) url += `&startTime=${range.start}`;
      const body = (await getJson(url)) as { code?: number; msg?: string; data?: Json[] };
      if (body.code !== 0 || !Array.isArray(body.data)) throw new Error(body.msg || 'Bitunix refused the candle request');
      return inRange(body.data.map((k): Row => [num(k.time), num(k.open), num(k.high), num(k.low), num(k.close), num(k.baseVol)]).sort((a, b) => a[0]! - b[0]!), range);
    }
    default:
      throw new Error(`no candle loader for ${venue}`);
  }
};
