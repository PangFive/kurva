/**
 * Hybrid Direct-First + DoH Proxy Fallback Interceptor for Muara Terminal.
 *
 * Installed in Window (main thread) and Web Workers (`worker.ts`, `fp-fold-worker.ts`,
 * `trade-worker.ts`).
 *
 * - Requests carrying an `Authorization` header always go direct once (server proxy strips it).
 * - Hosts that always reject browser CORS or require server-side Origin/Referer headers
 *   (`coinglass.com`, `derivativesmonkey.com`, etc.) go straight to `/proxy/http`.
 * - Read-only GET / HEAD / POST `.../info` requests try DIRECT first with a 3.5 s probe
 *   timeout and fall back to `/proxy/http` once on timeout or network failure.
 * - Mutating / non-idempotent requests (e.g. signed POST `/exchange`, `sendTx`) pick their
 *   route once up front (proxy if blocked/always-proxy, else direct), use only the caller's
 *   AbortSignal, and are NEVER replayed.
 * - A host is marked blocked in shared `reach.ts` state only after 2 consecutive direct
 *   failures within 60 s; any direct success resets the count, and `online` / long
 *   `visibilitychange` (> 30 s hidden) clears blocks set by this layer.
 */
import { block, blockedKeys, isBlocked, onBlock, reached } from '../engine/reach';

const PROXY_HOST_RE =
  /(?:^|\.)(?:binance\.com|binance\.vision|bybit\.com|okx\.com|bitget\.com|hyperliquid\.xyz|kraken\.com|elliot\.ai|deribit\.com|gateio\.ws|hbdm\.com|huobi\.pro|bitfinex\.com|asterdex\.com|coinbase\.com|bitstamp\.net|bingx\.com|blofin\.com|coinglass\.com|derivativesmonkey\.com)$/i;

/** Hosts whose REST endpoints always require server-side proxy (CORS / Origin spoofing). */
const ALWAYS_PROXY_HTTP_RE =
  /(?:^|\.)(?:coinglass\.com|derivativesmonkey\.com)$|^(?:futures\.kraken\.com|api-pub\.bitfinex\.com|www\.deribit\.com|open-api\.bingx\.com)$/i;

/** Max time to wait for a direct REST handshake before falling back to server proxy. */
const DIRECT_FETCH_MS = 3_500;
/** Max time to wait for a direct WebSocket handshake before recording a direct failure. */
const DIRECT_WS_OPEN_MS = 8_000;
/** Consecutive direct failures within this window required before blocking a host. */
const FAILURE_WINDOW_MS = 60_000;
const FAILURE_THRESHOLD = 2;
/** Hidden duration threshold before visibilitychange clears blocks set by this layer. */
const HIDDEN_RESET_MS = 30_000;
/** How often blocked HTTP hosts are re-probed directly for auto-return. */
const HTTP_PROBE_INTERVAL_MS = 60_000;
/** Per-host HTTP probe backoff after failed probes or trials (60 s -> 120 s -> 300 s cap). */
const HTTP_PROBE_BACKOFF_MS = [60_000, 120_000, 300_000] as const;
const HTTP_PROBE_TIMEOUT_MS = 4_000;
/** EWMA smoothing factor and hysteresis thresholds for replayable HTTP route selection. */
const HTTP_EWMA_ALPHA = 0.3;
const HTTP_MIN_SAMPLES = 3;
const HTTP_DIRECT_REMEASURE_MS = 5 * 60_000;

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
  lastDirectAt: number;
}

const directFailures = new Map<string, { count: number; lastAt: number }>();
const layerBlockedHosts = new Set<string>();
const httpTrialHosts = new Set<string>();
const httpProbeBackoff = new Map<string, { fails: number; nextAt: number }>();
const httpRoutes = new Map<string, HttpRoute>();
const httpLatency = new Map<string, HttpLatencyEntry>();
const httpProbingHosts = new Set<string>();

let rawFetch: typeof fetch | null = null;
let rawWebSocket: typeof WebSocket | null = null;
let httpProbeActive = false;
let httpProbeTimer: ReturnType<typeof setInterval> | null = null;

/**
 * True when `candidateMs` is strictly and clearly faster than `currentMs`
 * under the 20% relative or 50 ms absolute hysteresis margin.
 */
export function isClearlyFaster(candidateMs: number, currentMs: number): boolean {
  if (!Number.isFinite(candidateMs) || !Number.isFinite(currentMs) || candidateMs < 0 || currentMs < 0) {
    return false;
  }
  if (candidateMs >= currentMs) return false;
  return candidateMs <= currentMs * 0.8 || candidateMs + 50 <= currentMs;
}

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

function recordHttpLatency(host: string, route: HttpRoute, elapsedMs: number, now = Date.now()): void {
  if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return;
  let entry = httpLatency.get(host);
  if (!entry) {
    entry = { directSamples: 0, serverSamples: 0, lastDirectAt: 0 };
    httpLatency.set(host, entry);
  }
  if (route === 'direct') {
    entry.directMs =
      entry.directMs === undefined
        ? elapsedMs
        : entry.directMs * (1 - HTTP_EWMA_ALPHA) + elapsedMs * HTTP_EWMA_ALPHA;
    entry.directSamples += 1;
    entry.lastDirectAt = now;
  } else {
    entry.serverMs =
      entry.serverMs === undefined
        ? elapsedMs
        : entry.serverMs * (1 - HTTP_EWMA_ALPHA) + elapsedMs * HTTP_EWMA_ALPHA;
    entry.serverSamples += 1;
  }
}

function shouldPreferProxyByLatency(host: string, now = Date.now()): boolean {
  const entry = httpLatency.get(host);
  if (!entry) return false;
  if (entry.directSamples < HTTP_MIN_SAMPLES || entry.serverSamples < HTTP_MIN_SAMPLES) return false;
  if (entry.directMs === undefined || entry.serverMs === undefined) return false;
  if (!isClearlyFaster(entry.serverMs, entry.directMs)) return false;
  // Re-measure direct once every 5 min with a single direct attempt.
  if (entry.lastDirectAt > 0 && now - entry.lastDirectAt >= HTTP_DIRECT_REMEASURE_MS) {
    entry.lastDirectAt = now;
    return false;
  }
  return true;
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
      if (shouldProxyHost(parsed.hostname) && isBlocked(parsed.host)) {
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
  directFailures.clear();
  httpTrialHosts.clear();
  httpProbeBackoff.clear();
  httpLatency.clear();
  for (const host of layerBlockedHosts) {
    reached(host);
  }
  layerBlockedHosts.clear();
  syncHttpProbeTimer();
}

/** Clears this layer's failure count and block for a single host and marks it reached. */
export function clearHostBlock(host: string): void {
  directFailures.delete(host);
  httpTrialHosts.delete(host);
  httpProbeBackoff.delete(host);
  layerBlockedHosts.delete(host);
  reached(host);
  syncHttpProbeTimer();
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

function hostnameOf(host: string): string | null {
  if (!host || host.includes('://') || host.includes('/')) return null;
  try {
    return new URL(`https://${host}`).hostname;
  } catch {
    return null;
  }
}

function blockedHttpHosts(now = Date.now()): string[] {
  const hosts = new Set<string>();
  for (const host of layerBlockedHosts) {
    if (!isBlocked(host, now)) {
      layerBlockedHosts.delete(host);
      continue;
    }
    if (httpTrialHosts.has(host)) continue;
    const hostname = hostnameOf(host);
    if (hostname && !mustProxyHttp(hostname)) hosts.add(host);
  }
  for (const key of blockedKeys(now)) {
    if (httpTrialHosts.has(key)) continue;
    const hostname = hostnameOf(key);
    if (hostname && !mustProxyHttp(hostname)) hosts.add(key);
  }
  return [...hosts];
}

/**
 * Puts a blocked host on HTTP-only trial after a direct HTTP probe succeeds:
 * leaves `reach.ts` untouched (so same-host WS routing is not flipped) and
 * arms `directFailures` at `FAILURE_THRESHOLD - 1` so one real failure
 * re-blocks it at once. Cleared only when a real direct request succeeds.
 */
function startHttpTrial(host: string, now = Date.now()): void {
  httpTrialHosts.add(host);
  directFailures.set(host, { count: FAILURE_THRESHOLD - 1, lastAt: now });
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

function recordDirectSuccess(host: string): void {
  clearHostBlock(host);
}

function recordDirectFailure(host: string, now = Date.now()): boolean {
  const onTrial = httpTrialHosts.delete(host);
  if (onTrial) {
    const fails = (httpProbeBackoff.get(host)?.fails ?? 0) + 1;
    const delay = HTTP_PROBE_BACKOFF_MS[Math.min(fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
    httpProbeBackoff.set(host, { fails, nextAt: now + delay });
  }
  const prev = directFailures.get(host);
  const count = onTrial
    ? Math.max((prev?.count ?? FAILURE_THRESHOLD - 1) + 1, FAILURE_THRESHOLD)
    : prev && now - prev.lastAt <= FAILURE_WINDOW_MS
      ? prev.count + 1
      : 1;
  if (count >= FAILURE_THRESHOLD) {
    directFailures.delete(host);
    if (!onTrial) {
      const existing = httpProbeBackoff.get(host);
      if (existing) {
        const delay = HTTP_PROBE_BACKOFF_MS[Math.min(existing.fails, HTTP_PROBE_BACKOFF_MS.length - 1)]!;
        existing.nextAt = now + delay;
      }
    }
    layerBlockedHosts.add(host);
    block(host);
    syncHttpProbeTimer();
    return true;
  }
  directFailures.set(host, { count, lastAt: now });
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
      const callProxy = (fallbackReq?: Request, proxyInit?: RequestInit, measure = replayable): Promise<Response> => {
        const startedAt = Date.now();
        httpRoutes.set(host, 'server');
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

      // Skip doomed direct attempts for CORS-blocked / already-unreachable hosts.
      // HTTP trials apply to replayable requests only; non-replayable requests keep
      // the proxy while the host is blocked or on trial, sent once.
      const blockedForRequest = replayable
        ? isBlocked(host) && !httpTrialHosts.has(host)
        : isBlocked(host) || httpTrialHosts.has(host);
      if (mustProxyHttp(url.hostname) || blockedForRequest) {
        return callProxy();
      }

      // If caller already aborted, do not probe or fall back.
      if (callerSignal?.aborted) {
        return origFetch.call(this, input, init);
      }

      // Non-GET/HEAD requests (except read-only POST .../info): send once direct, no 3.5 s timer, never replay.
      if (!replayable) {
        return origFetch.call(this, input, init).then(
          (res) => {
            recordDirectSuccess(host);
            httpRoutes.set(host, 'direct');
            return res;
          },
          (err) => {
            if (!callerSignal?.aborted && err instanceof TypeError) {
              recordDirectFailure(host);
            }
            throw err;
          },
        );
      }

      const fallbackReq = input instanceof Request ? input.clone() : undefined;

      // Replayable request on a host where the proxy is clearly faster: try proxy first, fall back to direct once.
      if (!httpTrialHosts.has(host) && shouldPreferProxyByLatency(host)) {
        const proxyStart = Date.now();
        const probe = new AbortController();
        const timer = setTimeout(() => probe.abort(), DIRECT_FETCH_MS);
        const signal = combinedSignal(callerSignal, probe);

        const fallbackDirect = (): Promise<Response> => {
          const directStart = Date.now();
          return origFetch.call(this, fallbackReq ?? input, init).then(
            (res) => {
              recordDirectSuccess(host);
              httpRoutes.set(host, 'direct');
              recordHttpLatency(host, 'direct', Math.max(0, Date.now() - directStart));
              return res;
            },
            (err) => {
              if (!callerSignal?.aborted && err instanceof TypeError) {
                recordDirectFailure(host);
              }
              throw err;
            },
          );
        };

        return callProxy(undefined, { ...init, signal }, false).then(
          (res) => {
            clearTimeout(timer);
            if (res.status === 502 || res.status === 504) {
              try {
                void res.body?.cancel?.()?.catch?.(() => {});
              } catch {
                // ignore
              }
              return fallbackDirect();
            }
            recordHttpLatency(host, 'server', Math.max(0, Date.now() - proxyStart));
            return res;
          },
          (err) => {
            clearTimeout(timer);
            if (callerSignal?.aborted) throw err;
            if (err instanceof TypeError || probe.signal.aborted) {
              return fallbackDirect();
            }
            throw err;
          },
        );
      }

      const directStart = Date.now();
      const probe = new AbortController();
      const timer = setTimeout(() => probe.abort(), DIRECT_FETCH_MS);
      const signal = combinedSignal(callerSignal, probe);

      return origFetch
        .call(this, input, { ...init, signal })
        .then(
          (res) => {
            clearTimeout(timer);
            recordDirectSuccess(host);
            httpRoutes.set(host, 'direct');
            recordHttpLatency(host, 'direct', Math.max(0, Date.now() - directStart));
            return res;
          },
          (err) => {
            clearTimeout(timer);
            if (callerSignal?.aborted) throw err;
            if (err instanceof TypeError || probe.signal.aborted) {
              recordDirectFailure(host);
              return callProxy(fallbackReq);
            }
            throw err;
          },
        );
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
          recordDirectFailure(host);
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
            recordDirectSuccess(host);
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
              recordDirectFailure(host);
            }
          },
          { once: true },
        );
        return ws;
      },
    });
  }

  let hiddenAt: number | null = null;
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
    resetChannel?.postMessage('reset');
  };
  const onVisibilityChange = (): void => {
    const state = g.document?.visibilityState;
    if (state === 'hidden') {
      hiddenAt = Date.now();
    } else if (state === 'visible') {
      if (hiddenAt !== null && Date.now() - hiddenAt > HIDDEN_RESET_MS) {
        clearLayerBlocks();
        resetChannel?.postMessage('reset');
      }
      hiddenAt = null;
    }
  };

  if (typeof g.window?.addEventListener === 'function') {
    g.window.addEventListener('online', onOnline);
  }
  if (g.document && typeof g.document.addEventListener === 'function') {
    if (g.document.visibilityState === 'hidden') hiddenAt = Date.now();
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
    if (typeof g.window?.removeEventListener === 'function') {
      g.window.removeEventListener('online', onOnline);
    }
    if (g.document && typeof g.document.removeEventListener === 'function') {
      g.document.removeEventListener('visibilitychange', onVisibilityChange);
    }
    scope.__muaraDohProxy = false;
  };
}

installNetProxy();
