/**
 * Hybrid Direct-First + DoH Proxy Fallback Interceptor for Muara Terminal.
 *
 * Installed in Window (main thread) and Web Workers (`worker.ts`, `fp-fold-worker.ts`,
 * `trade-worker.ts`).
 *
 * - Requests carrying an `Authorization` header always go direct once (server proxy strips it).
 * - Hosts that always reject browser CORS or require server-side Origin/Referer headers
 *   (`coinglass.com`, `derivativesmonkey.com`, etc.) go straight to `/proxy/http`.
 * - Direct first, always: read-only GET / HEAD / POST `.../info` requests try the exchange
 *   itself with a 3.5 s probe timeout (when an earlier page left a hint that the host was
 *   unreachable, the proxy races alongside at 1.5 s while direct keeps running up to 3.5 s so a
 *   direct answer wins and clears the hint) and fall back to `/proxy/http` once on timeout or
 *   network failure. The server is never preferred because it measures faster: latency is
 *   recorded for display only.
 * - Mutating / non-idempotent requests (e.g. signed POST `/exchange`, `sendTx`) always go direct
 *   once using only the caller's AbortSignal, never go through `/proxy/http`, and are NEVER
 *   replayed.
 * - REST and WebSocket failures use separate block keys (`restKey` vs `wsKey`) in `reach.ts`,
 *   marked blocked only after 2 consecutive direct failures within 60 s; any direct success
 *   resets the count, and `online` / every `visibilitychange` to visible clears blocks. A failed
 *   `no-cors` probe never renews a block: only a real request that fails does.
 */
import { block, blockedKeys, isBlocked, isHinted, onBlock, onWake, reached, restKey, wake, wsKey } from '../engine/reach';

const PROXY_HOST_RE =
  /(?:^|\.)(?:binance\.com|binance\.vision|bybit\.com|okx\.com|bitget\.com|hyperliquid\.xyz|kraken\.com|elliot\.ai|deribit\.com|gateio\.ws|hbdm\.com|huobi\.pro|bitfinex\.com|asterdex\.com|coinbase\.com|bitstamp\.net|bingx\.com|blofin\.com|bitunix\.com|upbit\.com|bithumb\.com|kucoin\.com|crypto\.com|hashkey\.com|mexc\.com|orderly\.org|poloniex\.com|coinglass\.com|derivativesmonkey\.com)$/i;

/** Hosts whose REST endpoints always require server-side proxy (CORS / Origin spoofing). */
const ALWAYS_PROXY_HTTP_RE =
  /(?:^|\.)(?:coinglass\.com|derivativesmonkey\.com)$|^(?:futures\.kraken\.com|api-pub\.bitfinex\.com|www\.deribit\.com|open-api\.bingx\.com|fapi\.bitunix\.com|api\.kucoin\.com|api-futures\.kucoin\.com|contract\.mexc\.com|api\.poloniex\.com)$/i;

/** Max time to wait for a direct REST handshake before falling back to server proxy. */
const DIRECT_FETCH_MS = 3_500;
/** The same wait where an earlier page left a hint that the host was unreachable: still tried first, not waited on. */
const DIRECT_FETCH_HINT_MS = 1_500;
/** Max time to wait for a direct WebSocket handshake before recording a direct failure. */
const DIRECT_WS_OPEN_MS = 8_000;
/** Consecutive direct failures within this window required before blocking a host. */
const FAILURE_WINDOW_MS = 60_000;
const FAILURE_THRESHOLD = 2;
/** How often blocked HTTP hosts are re-probed directly for auto-return. */
const HTTP_PROBE_INTERVAL_MS = 60_000;
/** Per-host HTTP probe backoff after failed probes or trials (60 s -> 120 s -> 300 s cap). */
const HTTP_PROBE_BACKOFF_MS = [60_000, 120_000, 300_000] as const;
const HTTP_PROBE_TIMEOUT_MS = 4_000;
/** EWMA smoothing factor for the per-host REST latency kept for display. */
const HTTP_EWMA_ALPHA = 0.3;

export type HttpRoute = 'direct' | 'server';

export interface HttpLatencySnapshot {
  direct?: number;
  server?: number;
  directSamples: number;
  serverSamples: number;
}

interface HttpLatencyEntry {
  directMs?: number;
  directSamples: number;
  serverMs?: number;
  serverSamples: number;
}

const directHttpFailures = new Map<string, { count: number; lastAt: number }>();
const directWsFailures = new Map<string, { count: number; lastAt: number }>();
const layerBlockedKeys = new Set<string>();
const httpTrialHosts = new Set<string>();
const httpProbeBackoff = new Map<string, { fails: number; nextAt: number }>();
const httpRoutes = new Map<string, HttpRoute>();
const httpLatency = new Map<string, HttpLatencyEntry>();
const httpProbingHosts = new Set<string>();

let rawFetch: typeof fetch | null = null;
let rawWebSocket: typeof WebSocket | null = null;
let httpProbeActive = false;
let httpProbeTimer: ReturnType<typeof setInterval> | null = null;

/** Last HTTP route used for `host` by the net-proxy layer, if any request completed or proxied. */
export function lastHttpRoute(host: string): HttpRoute | undefined {
  return httpRoutes.get(host);
}

/** Current measured replayable-HTTP EWMA latency and sample counts for `host`. */
export function httpLatencyFor(host: string): HttpLatencySnapshot | undefined {
  const entry = httpLatency.get(host);
  if (!entry) return undefined;
  return {
    direct: entry.directMs,
    server: entry.serverMs,
    directSamples: entry.directSamples,
    serverSamples: entry.serverSamples,
  };
}

function recordHttpLatency(host: string, route: HttpRoute, elapsedMs: number): void {
  if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return;
  let entry = httpLatency.get(host);
  if (!entry) {
    entry = { directSamples: 0, serverSamples: 0 };
    httpLatency.set(host, entry);
  }
  if (route === 'direct') {
    entry.directMs =
      entry.directMs === undefined
        ? elapsedMs
        : entry.directMs * (1 - HTTP_EWMA_ALPHA) + elapsedMs * HTTP_EWMA_ALPHA;
    entry.directSamples += 1;
  } else {
    entry.serverMs =
      entry.serverMs === undefined
        ? elapsedMs
        : entry.serverMs * (1 - HTTP_EWMA_ALPHA) + elapsedMs * HTTP_EWMA_ALPHA;
    entry.serverSamples += 1;
  }
}

const resetChannel =
  typeof BroadcastChannel === 'undefined' ? null : new BroadcastChannel('muara-net-proxy-reset');
if (resetChannel) {
  resetChannel.onmessage = () => clearLayerBlocks();
}

export function shouldProxyHost(hostname: string): boolean {
  return PROXY_HOST_RE.test(hostname);
}

export function mustProxyHttp(hostname: string): boolean {
  return ALWAYS_PROXY_HTTP_RE.test(hostname);
}

/**
 * Resolves the effective WebSocket URL and whether this layer will route it through `/proxy/ws`.
 * Exposed so `streams.ts` can apply proxy timeouts and avoid re-blocking exchange hosts.
 */
export function resolveWsRoute(rawUrl: string, originOverride?: string): { url: string; proxied: boolean } {
  const origin = originOverride ?? globalThis.location?.origin;
  if (!origin || !origin.startsWith('http')) return { url: rawUrl, proxied: false };
  try {
    if (/^wss?:\/\//i.test(rawUrl)) {
      const parsed = new URL(rawUrl);
      if (shouldProxyHost(parsed.hostname) && (isBlocked(wsKey(parsed.host)) || isBlocked(rawUrl))) {
        const wsBase = origin.replace(/^http/i, 'ws');
        return { url: `${wsBase}/proxy/ws?url=${encodeURIComponent(rawUrl)}`, proxied: true };
      }
    }
  } catch {
    // Malformed URL — pass through unchanged.
  }
  return { url: rawUrl, proxied: false };
}

/** Clears every host block set by this layer (via reach.ts `reached`) and resets failure counts. */
export function clearLayerBlocks(): void {
  directHttpFailures.clear();
  directWsFailures.clear();
  httpTrialHosts.clear();
  httpProbeBackoff.clear();
  httpLatency.clear();
  for (const key of layerBlockedKeys) {
    reached(key);
  }
  layerBlockedKeys.clear();
  syncHttpProbeTimer();
}

/** Clears this layer's HTTP failure count and REST block/hint for a single host. */
export function clearHttpHostBlock(host: string): void {
  const key = restKey(host);
  directHttpFailures.delete(host);
  httpTrialHosts.delete(host);
  httpProbeBackoff.delete(host);
  layerBlockedKeys.delete(key);
  reached(key);
  syncHttpProbeTimer();
}

/** Clears this layer's WebSocket failure count and WS block/hint for a single host. */
export function clearWsHostBlock(host: string): void {
  const key = wsKey(host);
  const rawHost = host.startsWith('ws:') ? host.slice(3) : host;
  directWsFailures.delete(rawHost);
  layerBlockedKeys.delete(key);
  reached(key);
}

/** Clears both REST and WebSocket failure counts and blocks for a single host. */
export function clearHostBlock(host: string): void {
  const rawHost = host.startsWith('ws:') ? host.slice(3) : host;
  clearHttpHostBlock(rawHost);
  clearWsHostBlock(rawHost);
}

/**
 * Opens a WebSocket directly using the unwrapped browser constructor,
 * bypassing `/proxy/ws` routing and wrapper-level direct-failure counting.
 */
export function openDirectWs(url: string): WebSocket {
  const WS = rawWebSocket ?? globalThis.WebSocket;
  return new WS(url);
}

/**
 * Performs an HTTP fetch directly using the unwrapped browser `fetch`,
 * bypassing `/proxy/http` routing and wrapper-level direct-failure counting.
 */
export function openDirectFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const fetchFn = rawFetch ?? globalThis.fetch;
  return fetchFn.call(globalThis, input, init);
}

/**
 * Probes whether a WebSocket URL is reachable using the unwrapped browser
 * WebSocket. Resolves with the open time in ms on `open`, or `null` on
 * error/close/timeout. Sends nothing and always closes the probe socket.
 *
 * Reachability only — do NOT feed this timing into stream latency EWMAs,
 * because relay/proxy endpoints send HTTP 101 before the upstream exchange
 * handshake completes.
 */
export function probeWs(url: string, timeoutMs = 5_000): Promise<number | null> {
  const WS = rawWebSocket ?? globalThis.WebSocket;
  if (typeof WS !== 'function') return Promise.resolve(null);
  return new Promise<number | null>((resolve) => {
    const startedAt = Date.now();
    let ws: WebSocket;
    try {
      ws = new WS(url);
    } catch {
      resolve(null);
      return;
    }
    let settled = false;
    const finish = (ms: number | null): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      ws.onopen = null;
      ws.onerror = null;
      ws.onclose = null;
      try {
        ws.close();
      } catch {
        // ignore close error
      }
      resolve(ms);
    };
    const timer = setTimeout(() => finish(null), timeoutMs);
    ws.onopen = () => finish(Math.max(0, Date.now() - startedAt));
    ws.onerror = () => finish(null);
    ws.onclose = () => finish(null);
  });
}

/**
 * Probes whether an exchange WebSocket URL is reachable directly using the
 * unwrapped browser WebSocket. Resolves true on `open`, sends nothing, and
 * always closes the probe socket.
 */
export function probeDirectWs(url: string, timeoutMs = 5_000): Promise<boolean> {
  return probeWs(url, timeoutMs).then((ms) => ms !== null);
}

/**
 * Probes whether an HTTP origin is reachable directly using the unwrapped
 * browser fetch with `mode: 'no-cors'`. An opaque response resolves on network
 * reachability and rejects on network failure.
 */
export function probeDirectHttp(origin: string, timeoutMs = HTTP_PROBE_TIMEOUT_MS): Promise<boolean> {
  const fetchFn = rawFetch ?? globalThis.fetch;
  if (typeof fetchFn !== 'function') return Promise.resolve(false);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  const target = origin.endsWith('/') ? origin : `${origin}/`;
  return fetchFn
    .call(globalThis, target, {
      mode: 'no-cors',
      cache: 'no-store',
      signal: controller.signal,
    })
    .then(
      (res) => {
        clearTimeout(timer);
        try {
          void res?.body?.cancel?.()?.catch?.(() => {});
        } catch {
          // ignore
        }
        return true;
      },
      () => {
        clearTimeout(timer);
        return false;
      },
    );
}

/**
 * Whether the browser reaches an HTTP origin itself, for the status board. A
 * real CORS request first, with a cache-busting query: an answer of any status
 * proves it, and unlike `no-cors` it cannot be waved off by a blocker that only
 * lets plain requests through. Where the exchange's CORS refuses the page, that
 * fails exactly like a dead network, so a failure falls back to `no-cors`,
 * which resolves whenever the network reaches the host. Uses the unwrapped
 * fetch, so a failure is never quietly answered by the server's proxy.
 */
export async function probeDirectReach(origin: string, timeoutMs = HTTP_PROBE_TIMEOUT_MS): Promise<boolean> {
  const fetchFn = rawFetch ?? globalThis.fetch;
  if (typeof fetchFn !== 'function') return false;
  const startedAt = Date.now();
  const target = `${origin.endsWith('/') ? origin : `${origin}/`}?_=${startedAt}`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetchFn.call(globalThis, target, { mode: 'cors', cache: 'no-store', credentials: 'omit', signal: controller.signal });
    try {
      void res?.body?.cancel?.()?.catch?.(() => {});
    } catch {
      // ignore
    }
    return true;
  } catch {
    // CORS refused, or nothing answered: the plain request tells which.
  } finally {
    clearTimeout(timer);
  }
  const left = timeoutMs - (Date.now() - startedAt);
  if (left <= 0) return false;
  return probeDirectHttp(origin, left);
}

function hostnameOf(host: string): string | null {
  if (!host || host.startsWith('ws:') || host.includes('://') || host.includes('/')) return null;
  try {
    return new URL(`https://${host}`).hostname;
  } catch {
    return null;
  }
}

function blockedHttpHosts(now = Date.now()): string[] {
  const hosts = new Set<string>();
  for (const key of layerBlockedKeys) {
    if (key.startsWith('ws:')) continue;
    if (!isBlocked(key, now)) {
      layerBlockedKeys.delete(key);
      continue;
    }
    if (httpTrialHosts.has(key)) continue;
    const hostname = hostnameOf(key);
    if (hostname && !mustProxyHttp(hostname)) hosts.add(key);
  }
  for (const key of blockedKeys(now)) {
    if (key.startsWith('ws:') || httpTrialHosts.has(key)) continue;
    const hostname = hostnameOf(key);
    if (hostname && !mustProxyHttp(hostname)) hosts.add(key);
  }
  return [...hosts];
}

/**
 * Puts a blocked host on HTTP-only trial after a direct HTTP probe succeeds:
 * leaves `reach.ts` untouched and arms `directHttpFailures` at `FAILURE_THRESHOLD - 1`
 * so one real failure re-blocks it at once. Cleared only when a real direct request succeeds.
 */
function startHttpTrial(host: string, now = Date.now()): void {
  httpTrialHosts.add(host);
  directHttpFailures.set(host, { count: FAILURE_THRESHOLD - 1, lastAt: now });
}

function stopHttpProbeTimer(): void {
  if (httpProbeTimer !== null) {
    clearInterval(httpProbeTimer);
    httpProbeTimer = null;
  }
  httpProbingHosts.clear();
}

function syncHttpProbeTimer(): void {
  if (!httpProbeActive || blockedHttpHosts().length === 0) {
    if (httpProbeTimer !== null) {
      clearInterval(httpProbeTimer);
      httpProbeTimer = null;
    }
    return;
  }
  if (httpProbeTimer === null) {
    httpProbeTimer = setInterval(() => void runHttpProbes(), HTTP_PROBE_INTERVAL_MS);
  }
}

async function runHttpProbes(): Promise<void> {
  const now = Date.now();
  const hosts = blockedHttpHosts(now);
  if (hosts.length === 0) {
    syncHttpProbeTimer();
    return;
  }
  await Promise.all(
    hosts.map(async (host) => {
      if (httpProbingHosts.has(host)) return;
      const backoff = httpProbeBackoff.get(host);
      if (backoff && now < backoff.nextAt) return;
      if (backoff) {
        const delay = HTTP_PROBE_BACKOFF_MS[Math.min(backoff.fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
        backoff.nextAt = now + delay;
      }
      httpProbingHosts.add(host);
      try {
        const ok = await probeDirectHttp(`https://${host}`, HTTP_PROBE_TIMEOUT_MS);
        if (!isBlocked(host)) return;
        if (ok) {
          startHttpTrial(host);
        } else {
          const fails = (httpProbeBackoff.get(host)?.fails ?? 0) + 1;
          const delay = HTTP_PROBE_BACKOFF_MS[Math.min(fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
          httpProbeBackoff.set(host, { fails, nextAt: now + delay });
        }
      } finally {
        httpProbingHosts.delete(host);
      }
    }),
  );
  syncHttpProbeTimer();
}

onBlock(() => syncHttpProbeTimer());
onWake(() => clearLayerBlocks());

function recordDirectHttpSuccess(host: string): void {
  clearHttpHostBlock(host);
}

function recordDirectHttpFailure(host: string, now = Date.now()): boolean {
  const key = restKey(host);
  const wasBlocked = isBlocked(key, now);
  const onTrial = httpTrialHosts.delete(host) && wasBlocked;
  if (onTrial) {
    const fails = (httpProbeBackoff.get(host)?.fails ?? 0) + 1;
    const delay = HTTP_PROBE_BACKOFF_MS[Math.min(fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
    httpProbeBackoff.set(host, { fails, nextAt: now + delay });
  }
  const prev = directHttpFailures.get(host);
  const count = onTrial
    ? Math.max((prev?.count ?? FAILURE_THRESHOLD - 1) + 1, FAILURE_THRESHOLD)
    : prev && now - prev.lastAt <= FAILURE_WINDOW_MS
      ? prev.count + 1
      : 1;
  if (count >= FAILURE_THRESHOLD) {
    directHttpFailures.delete(host);
    if (!onTrial) {
      const existing = httpProbeBackoff.get(host);
      if (existing) {
        const delay = HTTP_PROBE_BACKOFF_MS[Math.min(existing.fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
        existing.nextAt = now + delay;
      }
    }
    layerBlockedKeys.add(key);
    block(key);
    syncHttpProbeTimer();
    return true;
  }
  directHttpFailures.set(host, { count, lastAt: now });
  return false;
}

function recordDirectWsSuccess(host: string): void {
  clearWsHostBlock(host);
}

function recordDirectWsFailure(host: string, now = Date.now()): boolean {
  const prev = directWsFailures.get(host);
  const count = prev && now - prev.lastAt <= FAILURE_WINDOW_MS ? prev.count + 1 : 1;
  if (count >= FAILURE_THRESHOLD) {
    directWsFailures.delete(host);
    const key = wsKey(host);
    layerBlockedKeys.add(key);
    block(key);
    return true;
  }
  directWsFailures.set(host, { count, lastAt: now });
  return false;
}

function isReplayableRequest(method: string, pathname: string): boolean {
  if (method === 'GET' || method === 'HEAD') return true;
  return method === 'POST' && pathname.endsWith('/info');
}

function headersHaveAuth(headers: HeadersInit | undefined): boolean {
  if (!headers) return false;
  if (headers instanceof Headers) return headers.has('authorization');
  if (Array.isArray(headers)) {
    return headers.some(([k]) => typeof k === 'string' && k.toLowerCase() === 'authorization');
  }
  for (const k of Object.keys(headers)) {
    if (k.toLowerCase() === 'authorization') return true;
  }
  return false;
}

function hasAuthorizationHeader(input: RequestInfo | URL, init?: RequestInit): boolean {
  if (init?.headers !== undefined) return headersHaveAuth(init.headers);
  if (input instanceof Request) return input.headers.has('authorization');
  return false;
}

function combinedSignal(caller: AbortSignal | null | undefined, probe: AbortController): AbortSignal {
  if (!caller) return probe.signal;
  if (typeof AbortSignal.any === 'function') {
    return AbortSignal.any([caller, probe.signal]);
  }
  if (caller.aborted) {
    probe.abort(caller.reason);
    return probe.signal;
  }
  // Keep forwarding caller aborts even after headers arrive so body reads still cancel.
  caller.addEventListener('abort', () => probe.abort(caller.reason), { once: true });
  return probe.signal;
}

export function installNetProxy(originOverride?: string): (() => void) | null {
  const scope = globalThis as typeof globalThis & { __muaraDohProxy?: boolean };
  const origin = originOverride ?? scope.location?.origin;
  if (!origin || !origin.startsWith('http')) return null;
  if (scope.__muaraDohProxy) return null;
  scope.__muaraDohProxy = true;

  const origFetch = scope.fetch;
  if (typeof origFetch === 'function') {
    rawFetch = origFetch;
    scope.fetch = function (input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
      let url: URL | null = null;
      let raw = '';
      try {
        raw =
          typeof input === 'string'
            ? input
            : input instanceof URL
              ? input.href
              : input && typeof input.url === 'string'
                ? input.url
                : '';
        if (/^https?:\/\//i.test(raw)) {
          const parsed = new URL(raw);
          if (shouldProxyHost(parsed.hostname)) url = parsed;
        }
      } catch {
        url = null;
      }

      if (!url) return origFetch.call(this, input, init);

      // Server proxy strips Authorization: go direct only, once, with no replay.
      if (hasAuthorizationHeader(input, init)) {
        return origFetch.call(this, input, init);
      }

      const host = url.host;
      const method = (init?.method ?? (input instanceof Request ? input.method : 'GET')).toUpperCase();
      const callerSignal = init?.signal ?? (input instanceof Request ? input.signal : undefined);
      const replayable = isReplayableRequest(method, url.pathname);

      const proxied = `${origin}/proxy/http?url=${encodeURIComponent(raw)}`;
      const callProxy = (
        fallbackReq?: Request,
        proxyInit?: RequestInit,
        measure = replayable,
        markRoute = true,
      ): Promise<Response> => {
        const startedAt = Date.now();
        if (markRoute) httpRoutes.set(host, 'server');
        const effectiveInit = proxyInit ?? init;
        const req =
          typeof input === 'string' || input instanceof URL
            ? origFetch.call(this, proxied, effectiveInit)
            : origFetch.call(this, new Request(proxied, fallbackReq ?? input), effectiveInit);
        if (!measure) return req;
        return req.then((res) => {
          recordHttpLatency(host, 'server', Math.max(0, Date.now() - startedAt));
          return res;
        });
      };

      // If caller already aborted, do not probe or fall back.
      if (callerSignal?.aborted) {
        return origFetch.call(this, input, init);
      }

      // Non-GET/HEAD requests (except read-only POST .../info) — signed orders, mutations:
      // send direct once with no 3.5 s timer, never route through `/proxy/http`, never replay.
      if (!replayable) {
        return origFetch.call(this, input, init).then(
          (res) => {
            recordDirectHttpSuccess(host);
            httpRoutes.set(host, 'direct');
            return res;
          },
          (err) => {
            if (!callerSignal?.aborted && err instanceof TypeError) {
              recordDirectHttpFailure(host);
            }
            throw err;
          },
        );
      }

      // Skip doomed direct attempts for CORS-blocked or currently-blocked REST hosts.
      const httpKey = restKey(host);
      const blockedForRequest = isBlocked(httpKey) && !httpTrialHosts.has(host);
      if (mustProxyHttp(url.hostname) || blockedForRequest) {
        return callProxy();
      }

      const fallbackReq = input instanceof Request ? input.clone() : undefined;
      const hintedHost = isHinted(httpKey);

      // Direct first, always kept alive up to 3.5 s.
      const directStart = Date.now();
      const probe = new AbortController();
      const directTimer = setTimeout(() => probe.abort(), DIRECT_FETCH_MS);
      const signal = combinedSignal(callerSignal, probe);

      if (!hintedHost) {
        return origFetch
          .call(this, input, { ...init, signal })
          .then(
            (res) => {
              clearTimeout(directTimer);
              recordDirectHttpSuccess(host);
              httpRoutes.set(host, 'direct');
              recordHttpLatency(host, 'direct', Math.max(0, Date.now() - directStart));
              return res;
            },
            (err) => {
              clearTimeout(directTimer);
              if (callerSignal?.aborted) throw err;
              if (err instanceof TypeError || probe.signal.aborted) {
                recordDirectHttpFailure(host);
                return callProxy(fallbackReq);
              }
              throw err;
            },
          );
      }

      // Stored hint from an earlier page: start proxy at 1.5 s if direct is still pending,
      // while keeping direct running until 3.5 s so a 2 s direct answer wins and clears the hint.
      return new Promise<Response>((resolve, reject) => {
        let settled = false;
        let directDone = false;
        let proxyStarted = false;
        let proxyDone = false;
        let proxyErr: unknown;
        /** The server's own failure, held while direct may still answer. */
        let proxyBad: Response | undefined;
        const proxyAbort = new AbortController();

        const cancelBody = (res: Response | undefined): void => {
          if (!res) return;
          try {
            void res.body?.cancel?.()?.catch?.(() => {});
          } catch {
            // ignore
          }
        };

        const discardProxyBad = (): void => {
          if (!proxyBad) return;
          cancelBody(proxyBad);
          proxyBad = undefined;
        };

        const startProxy = (): void => {
          if (proxyStarted || callerSignal?.aborted) return;
          proxyStarted = true;
          const proxySignal = combinedSignal(callerSignal, proxyAbort);
          callProxy(fallbackReq, { ...init, signal: proxySignal }, true, false).then(
            (proxyRes) => {
              proxyDone = true;
              if (!proxyRes.ok && !directDone && !settled) {
                proxyBad = proxyRes;
                return;
              }
              if (!settled) {
                settled = true;
                httpRoutes.set(host, 'server');
                resolve(proxyRes);
              } else {
                cancelBody(proxyRes);
              }
            },
            (err) => {
              proxyDone = true;
              proxyErr = err;
              if (!settled && directDone) {
                settled = true;
                reject(err);
              }
            },
          );
        };

        const hintTimer = setTimeout(startProxy, DIRECT_FETCH_HINT_MS);

        origFetch.call(this, input, { ...init, signal }).then(
          (directRes) => {
            directDone = true;
            clearTimeout(hintTimer);
            clearTimeout(directTimer);
            recordDirectHttpSuccess(host);
            httpRoutes.set(host, 'direct');
            recordHttpLatency(host, 'direct', Math.max(0, Date.now() - directStart));
            if (!settled) {
              settled = true;
              if (proxyStarted && !proxyDone) proxyAbort.abort();
              discardProxyBad();
              resolve(directRes);
            } else {
              discardProxyBad();
              cancelBody(directRes);
            }
          },
          (err) => {
            directDone = true;
            clearTimeout(hintTimer);
            clearTimeout(directTimer);
            if (callerSignal?.aborted) {
              if (proxyStarted && !proxyDone) proxyAbort.abort(callerSignal.reason);
              discardProxyBad();
              if (!settled) {
                settled = true;
                reject(err);
              }
              return;
            }
            if (err instanceof TypeError || probe.signal.aborted) {
              recordDirectHttpFailure(host);
              if (!proxyStarted) {
                startProxy();
                return;
              }
              if (!settled && proxyDone) {
                settled = true;
                if (proxyBad) {
                  const bad = proxyBad;
                  proxyBad = undefined;
                  resolve(bad);
                } else {
                  reject(proxyErr ?? err);
                }
              } else if (settled) {
                discardProxyBad();
              }
              return;
            }
            if (proxyStarted && !proxyDone) proxyAbort.abort();
            discardProxyBad();
            if (!settled) {
              settled = true;
              reject(err);
            }
          },
        );
      });
    };
  }

  const OrigWS = scope.WebSocket;
  if (typeof OrigWS === 'function') {
    rawWebSocket = OrigWS;
    scope.WebSocket = new Proxy(OrigWS, {
      construct(Target, args, NewTarget) {
        let url: URL | null = null;
        let raw = '';
        try {
          raw = args[0] instanceof URL ? args[0].href : String(args[0] ?? '');
          if (/^wss?:\/\//i.test(raw)) {
            const parsed = new URL(raw);
            if (shouldProxyHost(parsed.hostname)) url = parsed;
          }
        } catch {
          url = null;
        }

        if (!url) return Reflect.construct(Target, args, NewTarget);

        const route = resolveWsRoute(raw, origin);
        if (route.proxied) {
          return Reflect.construct(Target, [route.url, ...args.slice(1)], NewTarget);
        }

        const host = url.host;
        // Direct WebSocket first: observe open/error/close to update shared reachability.
        const ws: WebSocket = Reflect.construct(Target, args, NewTarget);
        const origClose = ws.close.bind(ws);
        let opened = false;
        let errored = false;
        let callerClosed = false;
        let timedOut = false;

        const timer = setTimeout(() => {
          if (callerClosed || ws.readyState !== Target.CONNECTING) return;
          timedOut = true;
          recordDirectWsFailure(host);
          try {
            origClose();
          } catch {
            // ignore close error
          }
        }, DIRECT_WS_OPEN_MS);

        ws.close = (...closeArgs: Parameters<WebSocket['close']>): void => {
          callerClosed = true;
          clearTimeout(timer);
          origClose(...closeArgs);
        };

        ws.addEventListener(
          'open',
          () => {
            opened = true;
            clearTimeout(timer);
            recordDirectWsSuccess(host);
          },
          { once: true },
        );
        ws.addEventListener(
          'error',
          () => {
            errored = true;
          },
          { once: true },
        );
        ws.addEventListener(
          'close',
          () => {
            clearTimeout(timer);
            if (!opened && errored && !callerClosed && !timedOut) {
              recordDirectWsFailure(host);
            }
          },
          { once: true },
        );
        return ws;
      },
    });
  }

  const g = globalThis as {
    window?: {
      addEventListener?: (type: string, listener: () => void) => void;
      removeEventListener?: (type: string, listener: () => void) => void;
    };
    document?: {
      visibilityState: string;
      addEventListener?: (type: string, listener: () => void) => void;
      removeEventListener?: (type: string, listener: () => void) => void;
    };
  };

  const onOnline = (): void => {
    clearLayerBlocks();
    wake();
    resetChannel?.postMessage('reset');
  };
  const onVisibilityChange = (): void => {
    const state = g.document?.visibilityState;
    if (state === 'visible') {
      // Back in view: whatever failed before may work now, so every host gets a direct try again.
      clearLayerBlocks();
      wake();
      resetChannel?.postMessage('reset');
    }
  };

  const onlineTarget =
    typeof g.window?.addEventListener === 'function'
      ? g.window
      : typeof (globalThis as { addEventListener?: unknown }).addEventListener === 'function'
        ? (globalThis as unknown as { addEventListener: (t: string, l: () => void) => void; removeEventListener?: (t: string, l: () => void) => void })
        : undefined;
  onlineTarget?.addEventListener?.('online', onOnline);
  if (g.document && typeof g.document.addEventListener === 'function') {
    g.document.addEventListener('visibilitychange', onVisibilityChange);
  }

  httpProbeActive = true;
  syncHttpProbeTimer();

  return () => {
    httpProbeActive = false;
    stopHttpProbeTimer();
    httpTrialHosts.clear();
    httpProbeBackoff.clear();
    rawFetch = null;
    rawWebSocket = null;
    if (typeof origFetch === 'function') scope.fetch = origFetch;
    if (typeof OrigWS === 'function') scope.WebSocket = OrigWS;
    onlineTarget?.removeEventListener?.('online', onOnline);
    if (g.document && typeof g.document.removeEventListener === 'function') {
      g.document.removeEventListener('visibilitychange', onVisibilityChange);
    }
    scope.__muaraDohProxy = false;
  };
}

installNetProxy();
