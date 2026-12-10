/**
 * What every exchange module in this folder is built from, in three files a
 * bundle takes only as much of as it uses (README.md): here the few helpers
 * the first download carries — numbers, the relay's address — and the shapes
 * every module answers in; `kit-bars` for candles and REST, `kit-frames` for
 * socket frames. Pure code that imports nothing at run time.
 */
import type { Range, Row } from '../engine/history';
import type { BookMsg, Json, Protocol, StreamMsg } from '../engine/streams';

export type { BookMsg, Json, Protocol, Range, Row, StreamMsg };

/** A number from a number or a string; NaN from anything else. */
export const num = (v: unknown): number => (typeof v === 'number' ? v : typeof v === 'string' ? Number(v) : Number.NaN);

export const iso = (ms: number): string => new Date(ms).toISOString();

export const sec = (ms: number): number => Math.floor(ms / 1000);

export const DAY_MS = 86_400_000;
export const HOUR_MS = 3_600_000;

export function chunks<T>(list: T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < list.length; i += size) out.push(list.slice(i, i + size));
  return out;
}

/**
 * The server's relay for a socket, for networks that block the exchanges'
 * names: tried after the exchange's own addresses (see streams).
 */
export const relay = (socket: string): string[] => (typeof location === 'undefined' ? [] : [`${location.origin.replace(/^http/, 'ws')}/api/relay/ws?venue=${socket}`]);

export type Emit = (topic: string, msg: StreamMsg) => void;

/** How a candle loader asks for JSON: the history's own fetch, with its retries and relay. */
export type Ask = (url: string) => Promise<unknown>;

/** `[time, open, high, low, close, volume]` rows in the range, oldest first, in coins (`ms`: the bar's length). */
export type Rows = (venue: string, native: string, interval: string, range: Range, limit: number, getJson: Ask, ms: number) => Promise<Row[]>;

/** A liquidation as a module's `LIQUIDATIONS` socket hears it: sizes as the exchange sends them, `long` the side closed out. */
export type LiquidationEmit = (topic: string, msg: { kind: 'liquidation'; time: number; price: number; qty: number; long: boolean }) => void;

/** Pages of funding read at most for one market: two years of Binance's, at three settlements a day. */
export const MOST_PAGES = 30;

/**
 * A perpetual's funding settlements from `from` to `to`, each handed to `add`
 * (time, rate; positive where longs pay). `ask` reads JSON, through the
 * server's relay when `direct` is false or the exchange cannot be reached.
 */
export type Funding = (native: string, from: number, to: number, add: (time: unknown, rate: unknown) => void, ask: (url: string, direct?: boolean) => Promise<unknown>) => Promise<void>;

/** How many coins one contract is, where an exchange sizes in contracts: the page to ask and what to read from its answer. */
export interface ContractSize {
  url(native: string): string;
  read(body: unknown, native: string): number;
}
