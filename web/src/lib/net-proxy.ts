/**
 * Muara-style DoH Network Interceptor for Tradoor Terminal.
 *
 * Installed in both Window (main thread) and Web Workers (`worker.ts`, `fp-fold-worker.ts`).
 * Routes all exchange REST calls (GET & POST) and WebSocket streams through the local
 * Rust server's DoH endpoints (`/proxy/http?url=...` and `/proxy/ws?url=...`) so ISP DNS
 * blocks (`ERR_CERT_COMMON_NAME_INVALID`) and browser CORS limits never block live market data.
 */
const PROXY_HOST_RE =
  /(?:^|\.)(?:binance\.com|binance\.vision|bybit\.com|okx\.com|bitget\.com|hyperliquid\.xyz|kraken\.com|elliot\.ai|deribit\.com|gateio\.ws|hbdm\.com|huobi\.pro|bitfinex\.com|asterdex\.com|coinbase\.com|bitstamp\.net|bingx\.com|blofin\.com|coinglass\.com|derivativesmonkey\.com)$/i;

function shouldProxyHost(hostname: string): boolean {
  return PROXY_HOST_RE.test(hostname);
}

function installNetProxy(): void {
  const scope = globalThis as typeof globalThis & { __tradoorDohProxy?: boolean };
  if (scope.__tradoorDohProxy) return;
  scope.__tradoorDohProxy = true;

  const origin = scope.location?.origin;
  if (!origin || !origin.startsWith('http')) return;

  const origFetch = scope.fetch;
  if (typeof origFetch === 'function') {
    scope.fetch = function (input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
      try {
        const raw =
          typeof input === 'string'
            ? input
            : input instanceof URL
              ? input.href
              : input && typeof input.url === 'string'
                ? input.url
                : '';
        if (/^https?:\/\//i.test(raw)) {
          const u = new URL(raw);
          if (shouldProxyHost(u.hostname)) {
            const proxied = `${origin}/proxy/http?url=${encodeURIComponent(raw)}`;
            if (typeof input === 'string' || input instanceof URL) {
              return origFetch.call(this, proxied, init);
            }
            return origFetch.call(this, new Request(proxied, input), init);
          }
        }
      } catch {
        // Fall back to direct fetch if URL parsing fails
      }
      return origFetch.call(this, input, init);
    };
  }

  const OrigWS = scope.WebSocket;
  if (typeof OrigWS === 'function') {
    scope.WebSocket = new Proxy(OrigWS, {
      construct(Target, args, NewTarget) {
        try {
          const raw = args[0] instanceof URL ? args[0].href : String(args[0] ?? '');
          if (/^wss?:\/\//i.test(raw)) {
            const u = new URL(raw);
            if (shouldProxyHost(u.hostname)) {
              const wsBase = origin.replace(/^http/i, 'ws');
              const proxied = `${wsBase}/proxy/ws?url=${encodeURIComponent(raw)}`;
              return Reflect.construct(Target, [proxied, ...args.slice(1)], NewTarget);
            }
          }
        } catch {
          // Fall back to direct WebSocket
        }
        return Reflect.construct(Target, args, NewTarget);
      },
    });
  }
}

installNetProxy();
