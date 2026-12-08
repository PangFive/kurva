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
import { block, isBlocked, reached } from '../engine/reach';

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

const directFailures = new Map<string, { count: number; lastAt: number }>();
const layerBlockedHosts = new Set<string>();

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
  for (const host of layerBlockedHosts) {
    reached(host);
  }
  layerBlockedHosts.clear();
}

function recordDirectSuccess(host: string): void {
  directFailures.delete(host);
  layerBlockedHosts.delete(host);
  reached(host);
}

function recordDirectFailure(host: string, now = Date.now()): boolean {
  const prev = directFailures.get(host);
  const count = prev && now - prev.lastAt <= FAILURE_WINDOW_MS ? prev.count + 1 : 1;
  if (count >= FAILURE_THRESHOLD) {
    directFailures.delete(host);
    layerBlockedHosts.add(host);
    block(host);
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

      const proxied = `${origin}/proxy/http?url=${encodeURIComponent(raw)}`;
      const callProxy = (fallbackReq?: Request): Promise<Response> => {
        if (typeof input === 'string' || input instanceof URL) {
          return origFetch.call(this, proxied, init);
        }
        return origFetch.call(this, new Request(proxied, fallbackReq ?? input), init);
      };

      // Skip doomed direct attempts for CORS-blocked / already-unreachable hosts.
      if (mustProxyHttp(url.hostname) || isBlocked(host)) {
        return callProxy();
      }

      // If caller already aborted, do not probe or fall back.
      if (callerSignal?.aborted) {
        return origFetch.call(this, input, init);
      }

      // Non-GET/HEAD requests (except read-only POST .../info): send once direct, no 3.5 s timer, never replay.
      if (!isReplayableRequest(method, url.pathname)) {
        return origFetch.call(this, input, init).then(
          (res) => {
            recordDirectSuccess(host);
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
      const probe = new AbortController();
      const timer = setTimeout(() => probe.abort(), DIRECT_FETCH_MS);
      const signal = combinedSignal(callerSignal, probe);

      return origFetch
        .call(this, input, { ...init, signal })
        .then(
          (res) => {
            clearTimeout(timer);
            recordDirectSuccess(host);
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

  return () => {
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
