/// <reference lib="deno.ns" />
/**
 * Hybrid direct-first + DoH proxy interceptor tests.
 *
 * Run with `deno task test`; tsc skips this file (see tsconfig exclude).
 */
import { assert, assertEquals, assertRejects } from 'jsr:@std/assert@1';
import { FakeTime } from 'jsr:@std/testing@1/time';
import { block, isBlocked, reached } from '../engine/reach.ts';
import {
  clearHostBlock,
  clearLayerBlocks,
  httpLatencyFor,
  installNetProxy,
  isClearlyFaster,
  openDirectWs,
  probeDirectHttp,
  probeDirectWs,
  probeWs,
  resolveWsRoute,
} from './net-proxy.ts';

const ORIGIN = 'http://localhost:5173';

function urlOf(input: RequestInfo | URL): string {
  return typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
}

/** A fetch that stays pending until its AbortSignal fires. */
function hangingFetch(init?: RequestInit): Promise<Response> {
  return new Promise<Response>((_resolve, reject) => {
    const signal = init?.signal;
    if (!signal) return;
    if (signal.aborted) {
      reject(new DOMException('The operation was aborted.', 'AbortError'));
      return;
    }
    signal.addEventListener(
      'abort',
      () => reject(new DOMException('The operation was aborted.', 'AbortError')),
      { once: true },
    );
  });
}

async function withProxy(
  stub: (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>,
  fn: () => Promise<void>,
): Promise<void> {
  const realFetch = globalThis.fetch;
  globalThis.fetch = stub as typeof fetch;
  const uninstall = installNetProxy(ORIGIN);
  assert(uninstall, 'net-proxy should install when given an http origin');
  try {
    await fn();
  } finally {
    uninstall?.();
    clearLayerBlocks();
    globalThis.fetch = realFetch;
  }
}

const test = (name: string, fn: () => Promise<void>) =>
  Deno.test({ name, fn, sanitizeOps: false, sanitizeResources: false });

test('POST to /exchange that times out is sent exactly once and never to /proxy/http', async () => {
  const time = new FakeTime();
  const host = 'api.hyperliquid.xyz';
  const target = `https://${host}/exchange`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        calls.push(urlOf(input));
        return hangingFetch(init);
      },
      async () => {
        const caller = new AbortController();
        const req = fetch(target, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ action: { type: 'order' } }),
          signal: caller.signal,
        });

        // Well past the 3.5 s direct probe timer: must not abort or replay via proxy.
        await time.tickAsync(5_000);
        assertEquals(calls, [target]);

        // Even when the caller's own timeout aborts, never replay to /proxy/http.
        caller.abort();
        await assertRejects(() => req);
        await time.tickAsync(100);
        assertEquals(calls, [target]);
        assert(calls.every((u) => !u.includes('/proxy/http')), 'signed POST must never hit /proxy/http');
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('POST to /exchange that hits a network TypeError is sent once and never replayed', async () => {
  const host = 'api.hyperliquid.xyz';
  const target = `https://${host}/exchange`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input) => {
        calls.push(urlOf(input));
        return Promise.reject(new TypeError('Failed to fetch'));
      },
      async () => {
        await assertRejects(
          () =>
            fetch(target, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: '{}',
            }),
          TypeError,
        );
        assertEquals(calls, [target]);
        assert(calls.every((u) => !u.includes('/proxy/http')));
      },
    );
  } finally {
    reached(host);
  }
});

test('GET that times out falls back to /proxy/http once', async () => {
  const time = new FakeTime();
  const host = 'api.binance.com';
  const target = `https://${host}/api/v3/time`;
  const expectedProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(target)}`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{"serverTime":1}', { status: 200 }));
        }
        return hangingFetch(init);
      },
      async () => {
        const req = fetch(target);
        await time.tickAsync(3_600);
        const res = await req;
        assertEquals(res.status, 200);
        assertEquals(calls, [target, expectedProxy]);
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('read-only POST to /info still falls back to /proxy/http on timeout', async () => {
  const time = new FakeTime();
  const host = 'api.hyperliquid.xyz';
  const target = `https://${host}/info`;
  const expectedProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(target)}`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('[]', { status: 200 }));
        }
        return hangingFetch(init);
      },
      async () => {
        const req = fetch(target, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ type: 'meta' }),
        });
        await time.tickAsync(3_600);
        const res = await req;
        assertEquals(res.status, 200);
        assertEquals(calls, [target, expectedProxy]);
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('one failure does not block the host, two consecutive failures within 60 s do', async () => {
  const time = new FakeTime();
  const host = 'api.bybit.com';
  const target = `https://${host}/v5/market/time`;
  const expectedProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(target)}`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{}', { status: 200 }));
        }
        return hangingFetch(init);
      },
      async () => {
        // 1st failure: falls back to proxy for this request, but host stays unblocked.
        const first = fetch(target);
        await time.tickAsync(3_600);
        await first;
        assertEquals(calls, [target, expectedProxy]);
        assertEquals(isBlocked(host), false, 'one failure must not block the host');

        // 2nd consecutive failure within 60 s: falls back AND blocks the host.
        const second = fetch(target);
        await time.tickAsync(3_600);
        await second;
        assertEquals(calls, [target, expectedProxy, target, expectedProxy]);
        assertEquals(isBlocked(host), true, 'two consecutive failures within 60 s must block the host');

        // 3rd request goes straight to proxy without a direct probe.
        const third = await fetch(target);
        assertEquals(third.status, 200);
        assertEquals(calls.length, 5);
        assertEquals(calls[4], expectedProxy);

        // Clearing layer blocks restores direct-first routing.
        clearLayerBlocks();
        assertEquals(isBlocked(host), false);
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('a direct success resets the consecutive failure count', async () => {
  const host = 'api.okx.com';
  const target = `https://${host}/api/v5/public/time`;
  let directOutcome: 'fail' | 'ok' = 'fail';
  try {
    await withProxy(
      (input) => {
        const u = urlOf(input);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{}', { status: 200 }));
        }
        if (directOutcome === 'fail') return Promise.reject(new TypeError('network down'));
        return Promise.resolve(new Response('{}', { status: 200 }));
      },
      async () => {
        await fetch(target);
        assertEquals(isBlocked(host), false);

        directOutcome = 'ok';
        await fetch(target);
        assertEquals(isBlocked(host), false);

        directOutcome = 'fail';
        await fetch(target);
        assertEquals(isBlocked(host), false, 'count was reset by the intervening success');
      },
    );
  } finally {
    reached(host);
  }
});

test('a request with an Authorization header never goes to the proxy', async () => {
  const host = 'mainnet.zklighter.elliot.ai';
  const target = `https://${host}/api/v1/account?by=index&value=1`;
  const calls: string[] = [];
  try {
    // Even when the host is already blocked, Authorization requests must go direct only.
    block(host);
    await withProxy(
      (input) => {
        const u = urlOf(input);
        calls.push(u);
        return Promise.resolve(new Response('{"code":200}', { status: 200 }));
      },
      async () => {
        const res1 = await fetch(target, { headers: { Authorization: 'token-1' } });
        assertEquals(res1.status, 200);

        const res2 = await fetch(target, { headers: new Headers({ authorization: 'token-2' }) });
        assertEquals(res2.status, 200);

        const req = new Request(target, { headers: [['Authorization', 'token-3']] });
        const res3 = await fetch(req);
        assertEquals(res3.status, 200);

        assertEquals(calls, [target, target, target]);
        assert(calls.every((u) => !u.includes('/proxy/http')));
      },
    );
  } finally {
    reached(host);
  }
});

test('Authorization request that fails with TypeError is never replayed to proxy', async () => {
  const host = 'mainnet.zklighter.elliot.ai';
  const target = `https://${host}/api/v1/account?by=index&value=1`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input) => {
        calls.push(urlOf(input));
        return Promise.reject(new TypeError('Failed to fetch'));
      },
      async () => {
        await assertRejects(() => fetch(target, { headers: { Authorization: 'secret' } }), TypeError);
        assertEquals(calls, [target]);
        assert(calls.every((u) => !u.includes('/proxy/http')));
      },
    );
  } finally {
    reached(host);
  }
});

Deno.test('resolveWsRoute exposes whether a WebSocket URL will be routed via /proxy/ws', () => {
  const host = 'stream.binance.com:9443';
  const wsUrl = `wss://${host}/ws`;
  try {
    reached(host);
    assertEquals(resolveWsRoute(wsUrl, ORIGIN), { url: wsUrl, proxied: false });
    block(host);
    assertEquals(resolveWsRoute(wsUrl, ORIGIN), {
      url: `ws://localhost:5173/proxy/ws?url=${encodeURIComponent(wsUrl)}`,
      proxied: true,
    });
  } finally {
    reached(host);
  }
});

test('probeDirectHttp returns true on opaque response, false on rejection or timeout, and bypasses proxy', async () => {
  const time = new FakeTime();
  const host = 'api.binance.com';
  const origin = `https://${host}`;
  let mode: 'opaque' | 'reject' | 'hang' = 'opaque';
  const seen: Array<{ url: string; mode?: RequestMode; cache?: RequestCache }> = [];
  try {
    block(host);
    await withProxy(
      (input, init) => {
        seen.push({ url: urlOf(input), mode: init?.mode, cache: init?.cache });
        if (mode === 'opaque') {
          return Promise.resolve({ type: 'opaque', status: 0, ok: false, body: null } as unknown as Response);
        }
        if (mode === 'reject') {
          return Promise.reject(new TypeError('Failed to fetch'));
        }
        return hangingFetch(init);
      },
      async () => {
        assertEquals(await probeDirectHttp(origin, 4_000), true);
        assertEquals(seen[0], { url: `${origin}/`, mode: 'no-cors', cache: 'no-store' });

        mode = 'reject';
        assertEquals(await probeDirectHttp(origin, 4_000), false);

        mode = 'hang';
        const pending = probeDirectHttp(origin, 4_000);
        await time.tickAsync(4_100);
        assertEquals(await pending, false);
        assert(seen.every((s) => !s.url.includes('/proxy/http')), 'probeDirectHttp must bypass /proxy/http');
      },
    );
  } finally {
    clearHostBlock(host);
    time.restore();
  }
});

test('HTTP re-probe puts blocked hosts on HTTP-only trial without flipping WS routing, re-blocks on one failure, and skips mustProxyHttp', async () => {
  const time = new FakeTime();
  const layerHost = 'api.bybit.com';
  const reachHost = 'api.okx.com';
  const alwaysProxyHost = 'futures.kraken.com';
  const target = `https://${layerHost}/v5/market/time`;
  const reachTarget = `https://${reachHost}/api/v5/public/time`;
  const expectedProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(target)}`;
  const expectedReachProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(reachTarget)}`;
  let directUp = false;
  let reachRealFails = false;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{}', { status: 200 }));
        }
        if (!directUp) {
          return hangingFetch(init);
        }
        if (init?.mode === 'no-cors') {
          return Promise.resolve({ type: 'opaque', status: 0, ok: false, body: null } as unknown as Response);
        }
        if (reachRealFails && u === reachTarget) {
          return Promise.reject(new TypeError('CORS blocked by WAF'));
        }
        return Promise.resolve(new Response('{"direct":true}', { status: 200 }));
      },
      async () => {
        // Trigger 2 direct failures to block layerHost in net-proxy.
        const f1 = fetch(target);
        await time.tickAsync(3_600);
        await f1;
        const f2 = fetch(target);
        await time.tickAsync(3_600);
        await f2;
        assertEquals(isBlocked(layerHost), true);

        // Also block a reach-only host and an always-proxy host.
        block(reachHost);
        block(alwaysProxyHost);

        // While blocked, requests go straight to proxy.
        await fetch(target);
        assertEquals(calls[calls.length - 1], expectedProxy);

        // Exchange becomes reachable to no-cors probes; advance to the 60 s re-probe tick.
        directUp = true;
        reachRealFails = true;
        await time.tickAsync(60_000);

        // Probe must put hosts on HTTP-only trial without calling reached() / flipping WS routing.
        assertEquals(isBlocked(layerHost), true, 'HTTP probe must not call reached(host) for WS routing');
        assertEquals(resolveWsRoute(`wss://${layerHost}/v5/public/spot`, ORIGIN).proxied, true);
        assertEquals(isBlocked(reachHost), true);
        assertEquals(isBlocked(alwaysProxyHost), true, 'mustProxyHttp host must not be probed');
        assert(calls.includes(`https://${layerHost}/`));
        assert(calls.includes(`https://${reachHost}/`));
        assert(!calls.includes(`https://${alwaysProxyHost}/`));

        // Real direct REST success clears the trial and unblocks the host.
        const beforeOk = calls.length;
        const res = await fetch(target);
        assertEquals(res.status, 200);
        assertEquals(calls[beforeOk], target);
        assertEquals(isBlocked(layerHost), false, 'real direct success clears trial and unblocks host');

        // False-positive trial host: ONE real direct failure re-blocks it at once.
        const beforeFail = calls.length;
        const resFail = await fetch(reachTarget);
        assertEquals(resFail.status, 200);
        assertEquals(calls.slice(beforeFail), [reachTarget, expectedReachProxy]);
        assertEquals(isBlocked(reachHost), true);

        // Very next request goes straight to proxy (no second direct attempt).
        const beforeNext = calls.length;
        await fetch(reachTarget);
        assertEquals(calls.slice(beforeNext), [expectedReachProxy]);
      },
    );
  } finally {
    clearHostBlock(layerHost);
    clearHostBlock(reachHost);
    reached(alwaysProxyHost);
    time.restore();
  }
});

test('probeDirectWs uses unwrapped WebSocket, sends nothing, always closes, and handles open/error/timeout', async () => {
  const time = new FakeTime();
  const host = 'fstream.binance.com';
  const wsUrl = `wss://${host}/market/ws`;
  const created: StubWs[] = [];

  class StubWs {
    static readonly CONNECTING = 0;
    static readonly OPEN = 1;
    static readonly CLOSING = 2;
    static readonly CLOSED = 3;
    readonly CONNECTING = 0;
    readonly OPEN = 1;
    readonly CLOSING = 2;
    readonly CLOSED = 3;
    url: string;
    readyState = StubWs.CONNECTING;
    onopen: ((ev: Event) => void) | null = null;
    onerror: ((ev: Event) => void) | null = null;
    onclose: ((ev: CloseEvent) => void) | null = null;
    sent: unknown[] = [];
    closed = false;

    constructor(url: string | URL) {
      this.url = url instanceof URL ? url.href : url;
      created.push(this);
    }

    send(data: unknown): void {
      this.sent.push(data);
    }

    close(): void {
      this.closed = true;
      this.readyState = StubWs.CLOSED;
    }

    addEventListener(): void {
      // no-op for stub
    }

    triggerOpen(): void {
      this.readyState = StubWs.OPEN;
      this.onopen?.(new Event('open'));
    }

    triggerError(): void {
      this.onerror?.(new Event('error'));
    }
  }

  const realWs = globalThis.WebSocket;
  const realFetch = globalThis.fetch;
  globalThis.WebSocket = StubWs as unknown as typeof WebSocket;
  const uninstall = installNetProxy(ORIGIN);
  assert(uninstall, 'net-proxy should install');
  try {
    // Even while blocked, probeDirectWs must hit the raw direct URL, not /proxy/ws.
    block(host);

    const p1 = probeDirectWs(wsUrl, 5_000);
    const s1 = created[0];
    if (!s1) throw new Error('probe should construct a StubWs');
    assertEquals(s1.url, wsUrl);
    s1.triggerOpen();
    assertEquals(await p1, true);
    assertEquals(s1.sent.length, 0, 'probe must not send any subscribe frame');
    assertEquals(s1.closed, true, 'probe must close socket after open');

    const p2 = probeDirectWs(wsUrl, 5_000);
    const s2 = created[1];
    if (!s2) throw new Error('probe should construct a second StubWs');
    s2.triggerError();
    assertEquals(await p2, false);
    assertEquals(s2.closed, true);

    const p3 = probeDirectWs(wsUrl, 5_000);
    const s3 = created[2];
    if (!s3) throw new Error('probe should construct a third StubWs');
    await time.tickAsync(5_100);
    assertEquals(await p3, false);
    assertEquals(s3.closed, true);

    // openDirectWs also uses the raw constructor, bypassing /proxy/ws and wrapper timeouts.
    const raw = openDirectWs(wsUrl);
    const s4 = created[3];
    if (!s4) throw new Error('openDirectWs should construct a fourth StubWs');
    assertEquals(raw.url, wsUrl);
    await time.tickAsync(9_000);
    assertEquals(s4.closed, false, 'openDirectWs must not be closed by net-proxy 8 s timer');
    s4.close();

    // probeWs measures open latency in ms for any URL (including relay URLs) and returns null on error.
    const relayUrl = 'ws://localhost:5173/api/relay/ws?venue=binance-perp';
    const pLat = probeWs(relayUrl, 5_000);
    const s5 = created[4];
    if (!s5) throw new Error('probeWs should construct a fifth StubWs');
    assertEquals(s5.url, relayUrl);
    await time.tickAsync(120);
    s5.triggerOpen();
    assertEquals(await pLat, 120, 'probeWs returns open time in ms');
    assertEquals(s5.closed, true, 'probeWs closes socket after open');

    const pErr = probeWs(relayUrl, 5_000);
    const s6 = created[5];
    if (!s6) throw new Error('probeWs should construct a sixth StubWs');
    s6.triggerError();
    assertEquals(await pErr, null, 'probeWs returns null on error');
  } finally {
    uninstall?.();
    clearHostBlock(host);
    globalThis.WebSocket = realWs;
    globalThis.fetch = realFetch;
    time.restore();
  }
});

function delayedResponse(ms: number, body = '{}', status = 200): Promise<Response> {
  return new Promise<Response>((resolve) => {
    setTimeout(() => resolve(new Response(body, { status })), ms);
  });
}

test('REST uses proxy first only after 3+ samples show proxy is clearly faster, re-measures direct every 5 min, falls back to direct on proxy failure, and never affects non-replayable POST or Authorization requests', async () => {
  const time = new FakeTime();
  const host = 'api.binance.com';
  const readUrl = `https://${host}/api/v3/klines?symbol=BTCUSDT`;
  const orderUrl = `https://${host}/api/v3/order`;
  const proxyReadUrl = `${ORIGIN}/proxy/http?url=${encodeURIComponent(readUrl)}`;
  const calls: string[] = [];
  let proxyShouldFail = false;
  try {
    await withProxy(
      (input) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          if (proxyShouldFail) return Promise.reject(new TypeError('proxy down'));
          return delayedResponse(100, '{"via":"proxy"}');
        }
        return delayedResponse(400, '{"via":"direct"}');
      },
      async () => {
        // Collect 3 proxy samples while host is temporarily blocked (each ~100 ms).
        block(host);
        for (let i = 0; i < 3; i++) {
          const p = fetch(readUrl);
          await time.tickAsync(100);
          await p;
        }
        reached(host);

        // Fewer than 3 direct samples: must still try direct first (requests 1, 2, 3).
        for (let i = 0; i < 3; i++) {
          const before = calls.length;
          const p = fetch(readUrl);
          await time.tickAsync(400);
          await p;
          assertEquals(calls.slice(before), [readUrl], `direct sample ${i + 1} goes direct first`);
        }

        const stats = httpLatencyFor(host);
        assert(stats && stats.directSamples === 3 && stats.serverSamples === 3);
        assert(stats.direct !== undefined && stats.server !== undefined);
        assertEquals(isClearlyFaster(stats.server, stats.direct), true);

        // Now both routes have 3+ samples and proxy (100 ms) is clearly faster than direct (400 ms).
        const beforeProxyFirst = calls.length;
        const fastReq = fetch(readUrl);
        await time.tickAsync(100);
        const fastRes = await fastReq;
        assertEquals(fastRes.status, 200);
        assertEquals(calls.slice(beforeProxyFirst), [proxyReadUrl], 'replayable GET now uses proxy first');

        // Non-replayable POST (order) on the same host MUST still go direct once and NEVER hit /proxy/http.
        const beforeOrder = calls.length;
        const orderReq = fetch(orderUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ symbol: 'BTCUSDT', side: 'BUY' }),
        });
        await time.tickAsync(400);
        await orderReq;
        assertEquals(calls.slice(beforeOrder), [orderUrl], 'non-replayable POST is unaffected by latency routing');

        // Authenticated GET on the same host MUST still go direct once and NEVER hit /proxy/http.
        const beforeAuth = calls.length;
        const authReq = fetch(readUrl, { headers: { Authorization: 'Bearer secret' } });
        await time.tickAsync(400);
        await authReq;
        assertEquals(calls.slice(beforeAuth), [readUrl], 'Authorization request is unaffected by latency routing');

        // Proxy failure on a proxy-first replayable request falls back to direct once.
        proxyShouldFail = true;
        const beforeFallback = calls.length;
        const fbReq = fetch(readUrl);
        await time.tickAsync(400);
        const fbRes = await fbReq;
        assertEquals(fbRes.status, 200);
        assertEquals(calls.slice(beforeFallback), [proxyReadUrl, readUrl], 'proxy failure falls back to direct once');
        proxyShouldFail = false;

        // After 5 min, one replayable request re-measures direct once; the next stays on proxy.
        await time.tickAsync(5 * 60_000);
        const beforeRemeasure = calls.length;
        const r1 = fetch(readUrl);
        const r2 = fetch(readUrl);
        await time.tickAsync(400);
        await Promise.all([r1, r2]);
        assertEquals(calls.slice(beforeRemeasure), [readUrl, proxyReadUrl], 'one direct re-measure attempt every 5 min');
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('REST stays direct-first when proxy is not clearly faster even with 3+ samples of both routes', async () => {
  const time = new FakeTime();
  const host = 'api.okx.com';
  const readUrl = `https://${host}/api/v5/market/candles`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return delayedResponse(370, '{"via":"proxy"}');
        }
        return delayedResponse(400, '{"via":"direct"}');
      },
      async () => {
        block(host);
        for (let i = 0; i < 3; i++) {
          const p = fetch(readUrl);
          await time.tickAsync(370);
          await p;
        }
        reached(host);

        for (let i = 0; i < 3; i++) {
          const p = fetch(readUrl);
          await time.tickAsync(400);
          await p;
        }

        // 370 ms is not clearly faster than 400 ms (neither <= 320 ms nor +50 <= 400 ms).
        const before = calls.length;
        const p = fetch(readUrl);
        await time.tickAsync(400);
        await p;
        assertEquals(calls.slice(before), [readUrl], 'stays direct-first when proxy is within hysteresis band');
      },
    );
  } finally {
    reached(host);
    time.restore();
  }
});

test('a non-replayable request on a trial host goes through the proxy once, while replayable requests run the trial', async () => {
  const time = new FakeTime();
  const host = 'api.hyperliquid.xyz';
  const orderUrl = `https://${host}/exchange`;
  const infoUrl = `https://${host}/info`;
  const expectedOrderProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(orderUrl)}`;
  const calls: string[] = [];
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        calls.push(u);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{"proxied":true}', { status: 200 }));
        }
        if (init?.mode === 'no-cors') {
          return Promise.resolve({ type: 'opaque', status: 0, ok: false, body: null } as unknown as Response);
        }
        return Promise.resolve(new Response('{"direct":true}', { status: 200 }));
      },
      async () => {
        block(host);
        // Trigger the 60 s HTTP re-probe so `host` enters HTTP trial state.
        await time.tickAsync(60_000);
        assert(calls.includes(`https://${host}/`), 'HTTP probe ran and put host on trial');
        assertEquals(isBlocked(host), true, 'host stays blocked in reach.ts during HTTP trial');

        // Non-replayable POST /exchange MUST go through the proxy once (never direct while on trial).
        const beforeOrder = calls.length;
        const orderRes = await fetch(orderUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ action: { type: 'order' } }),
        });
        assertEquals(orderRes.status, 200);
        assertEquals(calls.slice(beforeOrder), [expectedOrderProxy], 'non-replayable POST on trial host goes through proxy once');
        assertEquals(isBlocked(host), true, 'non-replayable proxy request does not clear trial');

        // Replayable POST /info still runs the trial directly and unblocks on success.
        const beforeInfo = calls.length;
        const infoRes = await fetch(infoUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ type: 'meta' }),
        });
        assertEquals(infoRes.status, 200);
        assertEquals(calls.slice(beforeInfo), [infoUrl], 'replayable request runs the direct trial');
        assertEquals(isBlocked(host), false, 'real direct success on replayable trial unblocks host');
      },
    );
  } finally {
    clearHostBlock(host);
    time.restore();
  }
});

test('failed HTTP trials back off probe interval 60 s -> 120 s -> 300 s cap and reset on real direct success', async () => {
  const time = new FakeTime();
  const host = 'api.okx.com';
  const target = `https://${host}/api/v5/public/time`;
  const probeUrl = `https://${host}/`;
  let realDirectSucceeds = false;
  let probeCount = 0;
  try {
    await withProxy(
      (input, init) => {
        const u = urlOf(input);
        if (u.includes('/proxy/http')) {
          return Promise.resolve(new Response('{}', { status: 200 }));
        }
        if (init?.mode === 'no-cors') {
          probeCount += 1;
          return Promise.resolve({ type: 'opaque', status: 0, ok: false, body: null } as unknown as Response);
        }
        if (!realDirectSucceeds) {
          return Promise.reject(new TypeError('WAF blocks real CORS request'));
        }
        return Promise.resolve(new Response('{"direct":true}', { status: 200 }));
      },
      async () => {
        block(host);

        // Initial probe after 60 s -> trial 1 fails -> back off to 120 s.
        await time.tickAsync(60_000);
        assertEquals(probeCount, 1, 'initial probe runs at 60 s');
        await fetch(target); // trial 1 fails -> re-blocked, backoff 120 s

        // 60 s later: still inside 120 s backoff -> no probe.
        await time.tickAsync(60_000);
        assertEquals(probeCount, 1, 'no probe at +60 s during 120 s backoff');

        // 120 s after failure: probe 2 runs -> trial 2 fails -> back off to 300 s cap.
        await time.tickAsync(60_000);
        assertEquals(probeCount, 2, 'second probe runs after 120 s backoff');
        await fetch(target); // trial 2 fails -> re-blocked, backoff 300 s

        // Through +240 s after trial 2 failure: no probe (refresh block mid-window so reach.ts 5-min TTL stays active).
        await time.tickAsync(180_000);
        block(host);
        await time.tickAsync(60_000);
        assertEquals(probeCount, 2, 'no probe before 300 s backoff elapses');

        // At +300 s: probe 3 runs -> trial 3 fails -> stays capped at 300 s.
        await time.tickAsync(60_000);
        assertEquals(probeCount, 3, 'third probe runs after 300 s backoff');
        await fetch(target); // trial 3 fails -> still capped at 300 s

        await time.tickAsync(180_000);
        block(host);
        await time.tickAsync(60_000);
        assertEquals(probeCount, 3, 'cap stays at 300 s after 3rd failed trial');

        // At +300 s: probe 4 runs -> real direct request succeeds -> unblocks and resets backoff!
        realDirectSucceeds = true;
        await time.tickAsync(60_000);
        assertEquals(probeCount, 4, 'fourth probe runs at 300 s cap');
        const okRes = await fetch(target);
        assertEquals(okRes.status, 200);
        assertEquals(isBlocked(host), false, 'real direct success unblocks host');

        // Re-blocking the host starts fresh at 60 s (backoff was reset).
        block(host);
        await time.tickAsync(60_000);
        assertEquals(probeCount, 5, 'probe interval reset to 60 s after real direct success');
        assert(probeUrl.endsWith('/'));
      },
    );
  } finally {
    clearHostBlock(host);
    time.restore();
  }
});

test('a failing HTTP probe backs off 60 s -> 120 s -> 300 s cap and resets on real direct success', async () => {
  const time = new FakeTime();
  const host = 'api.bitget.com';
  const target = `https://${host}/api/v2/public/time`;
  let reachable = false;
  const probes: number[] = [];
  const start = Date.now();
  try {
    await withProxy(
      (input, init) => {
        if (urlOf(input).includes('/proxy/http')) return Promise.resolve(new Response('{}', { status: 200 }));
        if (init?.mode === 'no-cors') {
          probes.push(Math.round((Date.now() - start) / 1000));
          if (!reachable) return Promise.reject(new TypeError('unreachable'));
          return Promise.resolve({ type: 'opaque', status: 0, ok: false, body: null } as unknown as Response);
        }
        return Promise.resolve(new Response('{"direct":true}', { status: 200 }));
      },
      async () => {
        // Refresh the block every minute so the 5-min reach.ts entry never lapses.
        const minutes = async (n: number) => {
          for (let i = 0; i < n; i++) {
            block(host);
            await time.tickAsync(60_000);
          }
        };
        await minutes(13);
        assertEquals(probes, [60, 180, 480, 780], 'unreachable host is probed less and less often');

        reachable = true;
        await minutes(5);
        assertEquals(probes.at(-1), 1080);
        await fetch(target);
        assertEquals(isBlocked(host), false, 'real direct success unblocks host');

        const before = probes.length;
        await minutes(1);
        assertEquals(probes.length, before + 1, 'probe interval is back to 60 s');
      },
    );
  } finally {
    clearHostBlock(host);
    time.restore();
  }
});
