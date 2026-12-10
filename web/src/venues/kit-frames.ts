/**
 * Helpers for reading socket frames (see kit): a book, gzipped frames, rows
 * that come as a list or one alone.
 */
import { num, type BookMsg, type Json } from './kit';

type Level = [number, number];

/** `[[price, size], …]`, or `[{price, qty}, …]` as Kraken and Lighter send them. */
function levels(rows: unknown): Level[] {
  if (!Array.isArray(rows)) return [];
  return rows.map((r): Level => (Array.isArray(r) ? [num(r[0]), num(r[1])] : [num((r as Json).price), num((r as Json).qty ?? (r as Json).size)]));
}

/** A book message: the whole book when `reset`, else its changes, a size of 0 being a level gone. */
export const book = (reset: boolean, bids: unknown, asks: unknown, seq: Partial<Pick<BookMsg, 'first' | 'last' | 'prev'>> = {}): BookMsg => ({ kind: 'book', reset, bids: levels(bids), asks: levels(asks), ...seq });

export async function gunzip(data: Blob): Promise<string> {
  try {
    return await new Response(data.stream().pipeThrough(new DecompressionStream('gzip'))).text();
  } catch {
    return '';
  }
}

/** Gzipped frames unpacked one after another, so one cannot overtake the one before it. */
export function inOrder(unpack: (data: Blob) => Promise<string> = gunzip): (data: Blob) => Promise<string> {
  let tail: Promise<unknown> = Promise.resolve();
  return (data) => {
    const text = tail.then(() => unpack(data));
    tail = text;
    return text;
  };
}

/** A frame's rows: a list, or one row alone. */
export const list = (v: unknown): Json[] => (Array.isArray(v) ? (v as Json[]) : v && typeof v === 'object' ? [v as Json] : []);

/** Milliseconds from seconds or milliseconds. */
export const toMs = (t: number) => (t >= 1e12 ? t : t * 1000);

/** One channel carries every market: subscribed once, never given up while the socket lives. */
export const everyMarket = (frame: unknown) => (op: 'subscribe' | 'unsubscribe') => (op === 'subscribe' ? [frame] : []);
