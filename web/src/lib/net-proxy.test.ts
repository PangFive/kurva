/// <reference lib="deno.ns" />
/**
 * Hybrid direct-first + DoH proxy interceptor tests.
 *
 * Run with `deno task test`; tsc skips this file (see tsconfig exclude).
 */
import { assert, assertEquals, assertRejects } from 'jsr:@std/assert@1';
import { FakeTime } from 'jsr:@std/testing@1/time';
import { block, isBlocked, reached } from '../engine/reach.ts';
import { clearLayerBlocks, installNetProxy, resolveWsRoute } from './net-proxy.ts';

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
