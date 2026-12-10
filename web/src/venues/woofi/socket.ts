/**
 * WOOFi Pro: perpetuals on Orderly's order book (`PERP_BTC_USDC`, sized in
 * coins), read from Orderly's public API.
 *
 * Here: its trades (`woofiSocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, type Json } from '../kit';
import type { TradeSocket } from '../kit-trades';

const TRADES = 'https://api.orderly.org/v1/public/market_trades';
/** How often each market's latest trades are asked for, and how many. */
const EVERY_MS = 2_000;
const PAGE = 100;

/**
 * Orderly's socket names an account in its address, and since 2026-12-09 it
 * closes on everyone without one of their own, so its latest trades are
 * asked for instead, each visitor's browser asking for itself. A trade is
 * passed on once, in the socket's own frame; the first answer only sets where
 * that starts. Orderly's book is not public over REST: there is none here.
 */
export function woofiSocket(): TradeSocket {
  return {
    urls: [TRADES],
    books: false,
    frames: (op, what, symbol) => (what === 'trades' ? [{ event: op, symbol }] : []),
    read(m) {
      const d = m.data as Json | undefined;
      if (!d || typeof m.topic !== 'string' || !m.topic.endsWith('@trade')) return null;
      return { symbol: String(d.symbol), fills: [{ time: num(m.ts), price: num(d.price), qty: num(d.size), buy: d.side === 'BUY' }] };
    },
    socket: () => poller(),
  };
}

interface Row {
  side: string;
  executed_price: number;
  executed_quantity: number;
  executed_timestamp: number;
}

/** What the engine uses of a WebSocket, made of asking every two seconds. */
export function poller(): WebSocket {
  // Each market followed, with the trades its last answer held.
  const markets = new Map<string, Set<string> | null>();
  let timer: ReturnType<typeof setInterval> | undefined;
  const ws = {
    readyState: 0,
    onopen: null as (() => void) | null,
    onmessage: null as ((e: { data: string }) => void) | null,
    onclose: null as (() => void) | null,
    onerror: null as (() => void) | null,
    send(text: string) {
      const f = JSON.parse(text) as { event: string; symbol: string };
      if (f.event === 'subscribe') markets.set(f.symbol, null);
      else markets.delete(f.symbol);
    },
    close() {
      if (ws.readyState === 3) return;
      clearInterval(timer);
      ws.readyState = 3;
      ws.onclose?.();
    },
  };
  const tell = (frame: unknown) => ws.readyState === 1 && ws.onmessage?.({ data: JSON.stringify(frame) });
  const ask = async (symbol: string) => {
    const res = await fetch(`${TRADES}?symbol=${symbol}&limit=${PAGE}`);
    const rows = ((await res.json()) as { data?: { rows?: Row[] } }).data?.rows ?? [];
    if (!markets.has(symbol)) return;
    const key = (r: Row) => `${r.executed_timestamp}|${r.executed_price}|${r.executed_quantity}|${r.side}`;
    const before = markets.get(symbol);
    // Oldest first, as a socket would have sent them.
    if (before) for (const r of [...rows].reverse()) if (!before.has(key(r))) tell({ topic: `${symbol}@trade`, ts: r.executed_timestamp, data: { symbol, price: r.executed_price, size: r.executed_quantity, side: r.side } });
    markets.set(symbol, new Set(rows.map(key)));
    // Heard from, even with no trade: a quiet market is not a dead socket.
    tell({ event: 'polled' });
  };
  setTimeout(() => {
    if (ws.readyState !== 0) return;
    ws.readyState = 1;
    ws.onopen?.();
    const round = () => {
      for (const symbol of markets.keys()) ask(symbol).catch(() => ws.onerror?.());
    };
    round();
    timer = setInterval(round, EVERY_MS);
  }, 0);
  return ws as unknown as WebSocket;
}
