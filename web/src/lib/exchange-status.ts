/**
 * How each exchange answers from this browser, for Settings → Advanced →
 * Exchanges: a cheap reachability probe per exchange, not a flag. Solid-free,
 * so it tests as plain code (exchange-status.test.ts); the page reads it
 * through `subscribe`.
 *
 * - `direct`: this browser reaches the exchange itself.
 * - `server`: only through the Muara server's relay — the direct try failed, or
 *   the exchange's REST answers no browser page at all (see net-proxy
 *   `mustProxyHttp`).
 * - `down`: neither does.
 *
 * The direct probe is a real CORS request to the exchange's origin (see net-proxy
 * `probeDirectReach`), falling back to a no-cors one where the exchange's CORS
 * refuses the page. It is always tried, whatever the block list says: that list
 * is a hint about the past, and Direct is what the board must show when it works.
 * The relay probe asks the server to fetch that same origin with a unique query,
 * so the server's short answer cache can never make it read 0 ms, and counts any
 * answer below 500 as the server having reached it. Nothing is probed more than
 * once in 30 seconds.
 */
import type { ExchangeId } from './exchanges';

export type RouteState = 'checking' | 'direct' | 'server' | 'down' | 'unknown';

/** One route's try: whether it answered, and how long that took. `skipped`: not tried, and why it would not work. */
export type Leg = { ok: boolean; ms: number } | 'skipped';

export interface Status {
  state: RouteState;
  /** Latency of the route that answered, in ms. */
  ms?: number;
  /** Why the direct route was left out, where it was. (`blocked` is no longer set: the direct try is always made.) */
  skipped?: 'blocked' | 'relayed';
  /** When it was read. */
  at: number;
}

/** The least time between two probes of one exchange. */
export const PROBE_EVERY_MS = 30_000;
/** How long the direct route and the relay each have to answer. */
export const DIRECT_TIMEOUT_MS = 4_000;
export const SERVER_TIMEOUT_MS = 8_000;
/** Exchanges probed at once. */
const AT_ONCE = 6;

/**
 * Where each exchange is probed: its REST origin, the host the app asks
 * for candles. `null`: it is Muara's own server (the indices and IDX), probed
 * through `/api/health`.
 */
export const ORIGINS: Record<ExchangeId, string | null> = {
  binance: 'https://api.binance.com',
  bybit: 'https://api.bybit.com',
  okx: 'https://www.okx.com',
  bitget: 'https://api.bitget.com',
  hyperliquid: 'https://api.hyperliquid.xyz',
  kraken: 'https://api.kraken.com',
  lighter: 'https://mainnet.zklighter.elliot.ai',
  gate: 'https://api.gateio.ws',
  htx: 'https://api.huobi.pro',
  bitfinex: 'https://api-pub.bitfinex.com',
  aster: 'https://fapi.asterdex.com',
  deribit: 'https://www.deribit.com',
  coinbase: 'https://api.exchange.coinbase.com',
  bitstamp: 'https://www.bitstamp.net',
  bingx: 'https://open-api.bingx.com',
  blofin: 'https://openapi.blofin.com',
  bitunix: 'https://fapi.bitunix.com',
  upbit: 'https://api.upbit.com',
  bithumb: 'https://api.bithumb.com',
  kucoin: 'https://api.kucoin.com',
  cryptocom: 'https://api.crypto.com',
  hashkey: 'https://api-glb.hashkey.com',
  mexc: 'https://contract.mexc.com',
  woofi: 'https://api.orderly.org',
  nado: 'https://api.prod.nado.xyz',
  poloniex: 'https://api.poloniex.com',
  index: null,
  idx: null,
};

/**
 * What the two tries come to. Direct first: where it answers the exchange is
 * reached as it is meant to be. Where it did not (or was not tried) and the
 * relay did, the server carries it; where both failed, it is down; where the
 * relay has not been asked yet, it is still unknown.
 */
export function classify(direct: Leg | undefined, server: Leg | undefined): Pick<Status, 'state' | 'ms'> {
  if (direct && direct !== 'skipped' && direct.ok) return { state: 'direct', ms: direct.ms };
  if (server && server !== 'skipped' && server.ok) return { state: 'server', ms: server.ms };
  if (server === undefined) return { state: direct === undefined ? 'unknown' : 'checking' };
  return { state: 'down' };
}

/** The words for a state, in English (the page translates them). */
export const STATE_LABEL: Record<RouteState, string> = {
  checking: 'Checking…',
  direct: 'Direct',
  server: 'Via server',
  down: 'Down',
  unknown: 'Not checked',
};

/** Everything a probe needs from outside, so a test can answer for it. */
export interface Deps {
  now(): number;
  /** Whether the network reaches `origin` itself (a real CORS request, else no-cors). */
  direct(origin: string, timeoutMs: number): Promise<boolean>;
  /** The relay's try at `origin`: an HTTP status, or null where the relay itself could not be asked. */
  server(origin: string | null, timeoutMs: number): Promise<number | null>;
  /** Hosts whose REST answers no browser page, so it is always relayed (net-proxy). */
  relayed(host: string): boolean;
}

const hostOf = (origin: string): string => new URL(origin).host;

/** One exchange probed: the direct try where it can work, the relay's where it did not. */
export async function probe(id: ExchangeId, deps: Deps): Promise<Status> {
  const origin = ORIGINS[id];
  let direct: Leg | undefined;
  let skipped: Status['skipped'];
  if (origin === null) {
    direct = 'skipped';
  } else if (deps.relayed(hostOf(origin))) {
    direct = 'skipped';
    skipped = 'relayed';
  } else {
    const started = deps.now();
    const ok = await deps.direct(origin, DIRECT_TIMEOUT_MS);
    direct = { ok, ms: Math.max(0, deps.now() - started) };
  }
  let server: Leg | undefined;
  if (direct === 'skipped' || !direct.ok) {
    const started = deps.now();
    const status = await deps.server(origin, SERVER_TIMEOUT_MS);
    server = { ok: status !== null && status < 500, ms: Math.max(0, deps.now() - started) };
  }
  const { state, ms } = classify(direct, server ?? 'skipped');
  return { state, ms, skipped, at: deps.now() };
}

/** The statuses, kept between visits to Settings so a reopened section does not probe again within 30 seconds. */
export function createBoard(deps: Deps) {
  const statuses = new Map<ExchangeId, Status>();
  /** Under way or waiting its turn. */
  const asking = new Set<ExchangeId>();
  const listeners = new Set<() => void>();
  const tell = (): void => {
    for (const listener of listeners) listener();
  };

  async function one(id: ExchangeId): Promise<void> {
    try {
      statuses.set(id, await probe(id, deps));
    } catch {
      statuses.set(id, { state: 'down', at: deps.now() });
    } finally {
      asking.delete(id);
      tell();
    }
  }

  return {
    /** The last reading of an exchange; `checking` while one is under way. */
    get(id: ExchangeId): Status {
      const held = statuses.get(id);
      if (asking.has(id)) return { ...held, state: 'checking', at: held?.at ?? 0 };
      return held ?? { state: 'unknown', at: 0 };
    },
    /** Probes `ids` that were not probed in the last 30 seconds, a few at a time. Resolves with how many were. */
    async refresh(ids: readonly ExchangeId[]): Promise<number> {
      const due = ids.filter((id) => !asking.has(id) && deps.now() - (statuses.get(id)?.at ?? -Infinity) >= PROBE_EVERY_MS);
      // Held from now, not from when its turn comes, so a second refresh meanwhile leaves them be.
      for (const id of due) asking.add(id);
      tell();
      const queue = [...due];
      const worker = async (): Promise<void> => {
        for (let id = queue.shift(); id !== undefined; id = queue.shift()) await one(id);
      };
      await Promise.all(Array.from({ length: Math.min(AT_ONCE, queue.length) }, worker));
      return due.length;
    },
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

/** The relay's REST address for `origin`, with a query on the exchange's own URL so the server's 2-second answer cache is never read. */
export const relayProbeUrl = (origin: string, stamp: number): string => `/api/relay/rest?url=${encodeURIComponent(`${origin}/?_=${stamp}`)}`;

/** The page's own deps: the real network, through net-proxy, loaded when first used. */
export async function liveDeps(): Promise<Deps> {
  const { probeDirectReach, mustProxyHttp } = await import('./net-proxy');
  let lastStamp = 0;
  const nextStamp = (): number => (lastStamp = Math.max(Date.now(), lastStamp + 1));
  return {
    now: () => Date.now(),
    direct: (origin, timeoutMs) => probeDirectReach(origin, timeoutMs),
    async server(origin, timeoutMs) {
      try {
        const url = origin === null ? '/api/health' : relayProbeUrl(origin, nextStamp());
        const res = await fetch(url, { cache: 'no-store', signal: AbortSignal.timeout(timeoutMs) });
        void res.body?.cancel().catch(() => undefined);
        return res.status;
      } catch {
        return null;
      }
    },
    relayed: (host) => mustProxyHttp(host),
  };
}

let board: ReturnType<typeof createBoard> | null = null;

/** The page's one board, made on first use. */
export async function statusBoard(): Promise<ReturnType<typeof createBoard>> {
  board ??= createBoard(await liveDeps());
  return board;
}
