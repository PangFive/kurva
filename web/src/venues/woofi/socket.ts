/**
 * WOOFi Pro: perpetuals on Orderly's order book (`PERP_BTC_USDC`, sized in
 * coins), read from Orderly's public API.
 *
 * Here: its trades (`woofiSocket`), described once for the chart and the DOM
 * (kit-trades).
 */
import { num, type Json } from '../kit.ts';
import type { TradeSocket } from '../kit-trades.ts';

const TRADES = 'https://api.orderly.org/v1/public/market_trades';
/** How often each market's latest trades are asked for, how many, and consecutive failures before closing. */
const EVERY_MS = 2_000;
const PAGE = 100;
const MAX_FAILS = 3;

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
    socket: (url, fetchFn) => poller(url, fetchFn),
  };
}

interface Row {
  id?: string | number;
  trade_id?: string | number;
  side: string;
  executed_price: number;
  executed_quantity: number;
  executed_timestamp: number;
}

interface MarketSeen {
  /** How many trades of each key have been counted: two fills can be alike to the millisecond. */
  seen: Map<string, number>;
  latest: number;
}

const keyOf = (r: Row): string =>
  r.id !== undefined || r.trade_id !== undefined
    ? `${r.id ?? r.trade_id}|${r.executed_timestamp}`
    : `${r.executed_timestamp}|${r.executed_price}|${r.executed_quantity}|${r.side}`;

/** What the engine uses of a WebSocket, made of asking every two seconds. */
export function poller(initialUrl = TRADES, fetchFn?: typeof fetch): WebSocket {
  // Each market followed, with the trades and latest timestamp its answers held.
  const markets = new Map<string, MarketSeen | null>();
  const inflight = new Set<string>();
  let fails = 0;
  let timer: ReturnType<typeof setInterval> | undefined;
  const ws = {
    url: initialUrl,
    readyState: 0,
    onopen: null as (() => void) | null,
    onmessage: null as ((e: { data: string }) => void) | null,
    onclose: null as (() => void) | null,
    onerror: null as (() => void) | null,
    send(text: string) {
      const f = JSON.parse(text) as { event: string; symbol: string };
      if (f.event === 'subscribe') {
        if (!markets.has(f.symbol)) markets.set(f.symbol, null);
      } else {
        markets.delete(f.symbol);
      }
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
    if (inflight.has(symbol)) return;
    inflight.add(symbol);
    try {
      const res = await (fetchFn ?? fetch)(`${TRADES}?symbol=${symbol}&limit=${PAGE}`);
      if (res.url) ws.url = res.url;
      if (!res.ok) throw new Error(`Orderly answered ${res.status}`);
      const body = (await res.json()) as { success?: boolean; data?: { rows?: Row[] } };
      if (body.success === false) throw new Error('Orderly refused market_trades');
      const rows = body.data?.rows ?? [];
      fails = 0;
      if (!markets.has(symbol)) return;
      const before = markets.get(symbol) ?? null;
      const held: MarketSeen = before ?? { seen: new Map(), latest: 0 };
      // How many of each this answer has shown so far.
      const shown = new Map<string, number>();
      // Oldest first, as a socket would have sent them.
      for (const r of [...rows].reverse()) {
        const k = keyOf(r);
        const nth = (shown.get(k) ?? 0) + 1;
        shown.set(k, nth);
        if (r.executed_timestamp < held.latest || nth <= (held.seen.get(k) ?? 0)) continue;
        held.seen.set(k, nth);
        if (r.executed_timestamp > held.latest) held.latest = r.executed_timestamp;
        // The first answer only sets where counting starts.
        if (before) tell({ topic: `${symbol}@trade`, ts: r.executed_timestamp, data: { symbol, price: r.executed_price, size: r.executed_quantity, side: r.side } });
      }
      for (const k of held.seen.keys()) {
        if (held.seen.size <= PAGE * 4) break;
        held.seen.delete(k);
      }
      markets.set(symbol, held);
      // Heard from, even with no trade: a quiet market is not a dead socket.
      tell({ event: 'polled' });
    } finally {
      inflight.delete(symbol);
    }
  };
  const onPollError = () => {
    if (ws.readyState !== 1) return;
    fails += 1;
    if (fails >= MAX_FAILS) {
      ws.onerror?.();
      ws.close();
    }
  };
  setTimeout(() => {
    if (ws.readyState !== 0) return;
    ws.readyState = 1;
    ws.onopen?.();
    const round = () => {
      for (const symbol of markets.keys()) ask(symbol).catch(onPollError);
    };
    round();
    timer = setInterval(round, EVERY_MS);
  }, 0);
  return ws as unknown as WebSocket;
}
