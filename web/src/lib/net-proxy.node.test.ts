/**
 * U75 HTTP, reachability, history/orderflow, and status probe behaviour tests (`node:test`):
 * - Req (a) & Finding 3: stored hint starts proxy at 1.5 s while keeping direct running up to 3.5 s;
 *   a 2 s direct answer wins and clears the hint without blocking the host.
 * - Req (b): a failed `no-cors` probe never renews a block.
 * - Req (c): working direct REST is never replaced by a faster server proxy.
 * - Req (d): blocks are hints with TTL <= 2 min, cleared on success, `online`, and `visibilitychange` -> visible.
 * - Req (e) & Finding 7: signed orders & Authorization requests go direct once (never `/proxy/http`, never replayed);
 *   two-failure threshold in `net-proxy.ts`, `history.ts`, and `orderflow.ts`; separate REST and WebSocket block keys.
 * - Req (f): Settings status probe bypasses the server's 2 s relay cache even on same-millisecond probes.
 */
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { after, test } from 'node:test';

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (specifier.startsWith('.')) {
        for (const ext of ['.ts', '.tsx']) {
          try {
            return nextResolve(specifier + ext, context);
          } catch {
            // continue
          }
        }
      }
      throw err;
    }
  },
});

const OrigBC = globalThis.BroadcastChannel;
const channels: BroadcastChannel[] = [];
if (typeof OrigBC === 'function') {
  globalThis.BroadcastChannel = class extends OrigBC {
    constructor(name: string) {
      super(name);
      channels.push(this);
      (this as unknown as { unref?: () => void }).unref?.();
    }
  };
}
after(() => {
  for (const ch of channels) ch.close();
});

const { BLOCKED_MS, block, clearAll, isBlocked, isHinted, restore, restKey, wsKey } = await import('../engine/reach.ts');
const { isBlocked: isStreamsWsBlocked } = await import('../engine/streams.ts');
const { getJson } = await import('../engine/history.ts');
const { holdFlow, releaseFlow } = await import('./orderflow.ts');
const {
  clearHostBlock,
  clearLayerBlocks,
  httpLatencyFor,
  installNetProxy,
  lastHttpRoute,
  resolveWsRoute,
} = await import('./net-proxy.ts');
const { liveDeps, relayProbeUrl } = await import('./exchange-status.ts');

const ORIGIN = 'http://localhost:5173';

function urlOf(input: RequestInfo | URL): string {
  return typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
}

function delayedResponse(ms: number, body: string, url: string, signal?: AbortSignal | null): Promise<Response> {
  return new Promise<Response>((resolve, reject) => {
    if (signal?.aborted) {
      reject(new DOMException('Aborted', 'AbortError'));
      return;
    }
    const timer = setTimeout(() => {
      const res = new Response(body, { status: 200 });
      Object.defineProperty(res, 'url', { value: url, configurable: true });
      resolve(res);
    }, ms);
    signal?.addEventListener(
      'abort',
      () => {
        clearTimeout(timer);
        reject(new DOMException('Aborted', 'AbortError'));
      },
      { once: true },
    );
  });
}

function hangingFetch(init?: RequestInit): Promise<Response> {
  return new Promise<Response>((_resolve, reject) => {
    const signal = init?.signal;
    if (!signal) return;
    if (signal.aborted) {
      reject(new DOMException('Aborted', 'AbortError'));
      return;
    }
    signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
  });
}

const flush = async (n = 8) => {
  for (let i = 0; i < n; i++) await Promise.resolve();
};

test('Finding 3 & Req (a): hinted REST starts proxy at 1.5 s while keeping direct running to 3.5 s; 2 s direct answer wins and clears hint', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 10_000_000 });
  const realFetch = globalThis.fetch;
  // Uninstall default module-init hook if any, then install against fake fetch.
  const host = 'api.okx.com';
  const target = `https://${host}/api/v5/public/time`;
  const expectedProxy = `${ORIGIN}/proxy/http?url=${encodeURIComponent(target)}`;
  const calls: string[] = [];
  let proxyAborted = false;
  let proxyDelay = 900;

  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const u = urlOf(input);
    calls.push(u);
    if (u.includes('/proxy/http')) {
      init?.signal?.addEventListener('abort', () => {
        proxyAborted = true;
      });
      return delayedResponse(proxyDelay, '{"via":"proxy"}', u, init?.signal);
    }
    return delayedResponse(2_000, '{"via":"direct"}', u, init?.signal);
  }) as typeof fetch;

  const uninstall = installNetProxy(ORIGIN);
  assert.ok(uninstall);
  try {
    // Case 1: Direct answers at 2.0 s before proxy (1.5 s + 0.9 s = 2.4 s) -> direct response returned, proxy aborted, hint cleared!
    clearAll();
    restore([[host, Date.now()]]);
    assert.equal(isHinted(host), true);

    const p1 = fetch(target);
    t.mock.timers.tick(1_400);
    await flush();
    assert.deepEqual(calls, [target], 'only direct runs before 1.5 s');

    t.mock.timers.tick(200);
    await flush();
    assert.deepEqual(calls, [target, expectedProxy], 'proxy joins at 1.5 s while direct stays alive');

    t.mock.timers.tick(450);
    await flush();
    const res1 = await p1;
    assert.equal(await res1.text(), '{"via":"direct"}', '2 s direct answer won');
    assert.equal(proxyAborted, true, 'in-flight proxy aborted once direct answered');
    assert.equal(isHinted(host), false, 'hint cleared');
    assert.equal(isBlocked(host), false, 'host never blocked');
    assert.equal(lastHttpRoute(host), 'direct');

    // Case 2: Even if proxy answers faster at 1.7 s (200 ms) while direct answers at 2.0 s (< 3.5 s),
    // direct is NOT aborted at 1.5 s or 1.7 s, finishes at 2.0 s, clears the hint, and does NOT count as a failure!
    calls.length = 0;
    proxyDelay = 200;
    restore([[host, Date.now()]]);
    assert.equal(isHinted(host), true);

    const p2 = fetch(target);
    t.mock.timers.tick(1_500);
    await flush();
    t.mock.timers.tick(250);
    await flush();
    const res2 = await p2;
    assert.equal(await res2.text(), '{"via":"proxy"}');

    // Advance past 2.0 s so the still-running direct request completes cleanly.
    t.mock.timers.tick(300);
    await flush();
    assert.equal(isHinted(host), false, '2 s direct completion cleared the hint');
    assert.equal(isBlocked(host), false, 'host not blocked');
    assert.equal(lastHttpRoute(host), 'direct');
  } finally {
    uninstall();
    clearLayerBlocks();
    clearAll();
    globalThis.fetch = realFetch;
  }
});

test('Req (b) & Req (d): blocks have TTL <= 2 min, failed no-cors probes never renew blocks, and online/visible/success clear them', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 20_000_000 });
  assert.ok(BLOCKED_MS <= 2 * 60_000, 'block TTL must be <= 2 minutes');

  const realFetch = globalThis.fetch;
  const winListeners = new Map<string, Set<() => void>>();
  const docListeners = new Map<string, Set<() => void>>();
  const realWin = (globalThis as { window?: unknown }).window;
  const realDoc = (globalThis as { document?: unknown }).document;

  const mockWindow = {
    addEventListener(type: string, fn: () => void) {
      if (!winListeners.has(type)) winListeners.set(type, new Set());
      winListeners.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      winListeners.get(type)?.delete(fn);
    },
  };
  const mockDocument = {
    visibilityState: 'hidden',
    addEventListener(type: string, fn: () => void) {
      if (!docListeners.has(type)) docListeners.set(type, new Set());
      docListeners.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      docListeners.get(type)?.delete(fn);
    },
  };
  (globalThis as { window?: unknown }).window = mockWindow;
  (globalThis as { document?: unknown }).document = mockDocument;

  const host = 'api.bybit.com';
  const target = `https://${host}/v5/market/time`;
  let directUp = false;
  let noCorsProbes = 0;
  const calls: string[] = [];

  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const u = urlOf(input);
    calls.push(u);
    if (u.includes('/proxy/http')) return Promise.resolve(new Response('{}', { status: 200 }));
    if (init?.mode === 'no-cors') {
      noCorsProbes += 1;
      return Promise.reject(new TypeError('Tracking Prevention blocked no-cors ping'));
    }
    if (!directUp) return Promise.reject(new TypeError('network down'));
    return Promise.resolve(new Response('{"ok":true}', { status: 200 }));
  }) as typeof fetch;

  const uninstall = installNetProxy(ORIGIN);
  assert.ok(uninstall);
  try {
    clearAll();
    // 2 direct failures block the host.
    await fetch(target);
    assert.equal(isBlocked(host), false, '1st failure does not block');
    await fetch(target);
    assert.equal(isBlocked(host), true, '2nd failure blocks');

    // At +60 s, the background no-cors probe runs and FAILS — must NOT renew the block TTL!
    t.mock.timers.tick(60_000);
    await flush();
    assert.equal(noCorsProbes, 1);
    assert.equal(isBlocked(host), true, 'still within 2-min TTL at 60 s');

    // At +120 s total (BLOCKED_MS = 120_000 ms), block expires despite the failed no-cors probe at 60 s!
    t.mock.timers.tick(60_000);
    await flush();
    assert.equal(isBlocked(host), false, 'failed no-cors probe never renewed the 2-min block');

    // Direct is back up -> next real request tries direct and succeeds.
    directUp = true;
    const beforeDirect = calls.length;
    await fetch(target);
    assert.deepEqual(calls.slice(beforeDirect), [target]);

    // Re-block and verify `online` clears blocks immediately.
    directUp = false;
    await fetch(target);
    await fetch(target);
    assert.equal(isBlocked(host), true);
    for (const fn of winListeners.get('online') ?? []) fn();
    assert.equal(isBlocked(host), false, '`online` clears blocks immediately');

    // Re-block + add WS block and stored hint, then verify becoming `visible` clears all of them.
    await fetch(target);
    await fetch(target);
    block(wsKey(host));
    restore([['api.binance.com', Date.now()]]);
    assert.equal(isBlocked(host), true);
    assert.equal(isBlocked(wsKey(host)), true);
    assert.equal(isHinted('api.binance.com'), true);

    mockDocument.visibilityState = 'visible';
    for (const fn of docListeners.get('visibilitychange') ?? []) fn();
    assert.equal(isBlocked(host), false, 'becoming visible clears REST blocks');
    assert.equal(isBlocked(wsKey(host)), false, 'becoming visible clears WS blocks');
    assert.equal(isHinted('api.binance.com'), false, 'becoming visible clears stored hints');
  } finally {
    uninstall();
    clearLayerBlocks();
    clearAll();
    (globalThis as { window?: unknown }).window = realWin;
    (globalThis as { document?: unknown }).document = realDoc;
    globalThis.fetch = realFetch;
  }
});

test('Req (c), Req (e) & Finding 7: faster proxy never replaces direct; orders & Authorization go direct once (never /proxy/http); separate REST/WS keys & 2-failure threshold in history.ts', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 30_000_000 });
  const realFetch = globalThis.fetch;

  const host = 'api.hyperliquid.xyz';
  const infoUrl = `https://${host}/info`;
  const orderUrl = `https://${host}/exchange`;
  const wsUrl = `wss://${host}/ws`;
  const calls: string[] = [];
  let orderShouldFail = false;

  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const u = urlOf(input);
    calls.push(u);
    if (u.includes('/proxy/http')) {
      return delayedResponse(50, '{"via":"proxy"}', u, init?.signal);
    }
    if (u === orderUrl && orderShouldFail) {
      return Promise.reject(new TypeError('direct order failed'));
    }
    return delayedResponse(350, '{"via":"direct"}', u, init?.signal);
  }) as typeof fetch;

  const uninstall = installNetProxy(ORIGIN);
  assert.ok(uninstall);
  try {
    clearAll();
    // 1) Collect 3 fast server samples (50 ms) and 3 slower direct samples (350 ms): direct stays direct!
    block(restKey(host));
    for (let i = 0; i < 3; i++) {
      const p = fetch(infoUrl, { method: 'POST', body: '{"type":"meta"}' });
      t.mock.timers.tick(60);
      await p;
    }
    clearHostBlock(host);
    for (let i = 0; i < 3; i++) {
      const p = fetch(infoUrl, { method: 'POST', body: '{"type":"meta"}' });
      t.mock.timers.tick(360);
      await p;
    }
    const stats = httpLatencyFor(host);
    assert.ok(stats && stats.server! < stats.direct!);

    const beforeStayDirect = calls.length;
    const stayP = fetch(infoUrl, { method: 'POST', body: '{"type":"meta"}' });
    t.mock.timers.tick(360);
    await stayP;
    assert.deepEqual(calls.slice(beforeStayDirect), [infoUrl], 'working direct REST never switches to faster proxy');

    // 2) Block REST on `host`: WebSocket on the same host MUST remain direct (separate REST vs WS block keys).
    block(restKey(host));
    assert.equal(isBlocked(restKey(host)), true);
    assert.equal(resolveWsRoute(wsUrl, ORIGIN).proxied, false, 'REST block does not route WebSocket to /proxy/ws');
    assert.equal(isStreamsWsBlocked(wsUrl), false, 'REST block does not mark streams.ts WebSocket blocked');

    // Conversely, blocking WS key does NOT block REST.
    clearHostBlock(host);
    block(wsKey(host));
    assert.equal(resolveWsRoute(wsUrl, ORIGIN).proxied, true);
    assert.equal(isBlocked(restKey(host)), false, 'WS block does not block REST');

    // 3) Req (e) & Finding 7: Signed orders (`POST /exchange`) and `Authorization` requests go direct
    //    EXACTLY ONCE and NEVER hit `/proxy/http`, even while REST is blocked!
    block(restKey(host));
    const beforeOrder = calls.length;
    const orderP = fetch(orderUrl, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: { type: 'order' }, signature: '0xsig' }),
    });
    t.mock.timers.tick(360);
    await orderP;
    assert.deepEqual(calls.slice(beforeOrder), [orderUrl], 'signed order sent direct once even while host REST is blocked');

    orderShouldFail = true;
    const beforeOrderFail = calls.length;
    await assert.rejects(
      () => fetch(orderUrl, { method: 'POST', body: '{"action":{"type":"order"}}' }),
      TypeError,
      'failed signed order rejects clearly without proxying or replaying',
    );
    assert.deepEqual(calls.slice(beforeOrderFail), [orderUrl], 'failed signed order never replayed to /proxy/http');

    const beforeAuth = calls.length;
    const authUrl = 'https://mainnet.zklighter.elliot.ai/api/v1/account?by=index&value=1';
    block(restKey('mainnet.zklighter.elliot.ai'));
    const authP = fetch(authUrl, { headers: { Authorization: 'Bearer token' } });
    t.mock.timers.tick(360);
    await authP;
    assert.deepEqual(calls.slice(beforeAuth), [authUrl], 'Authorization request sent direct once even when blocked');
  } finally {
    uninstall();
    clearLayerBlocks();
    clearAll();
    globalThis.fetch = realFetch;
  }

  // 4) Finding 7 in `history.ts` (without net-proxy wrapper): 1 failed REST call does NOT block host or WS;
  //    2 consecutive failed REST calls block REST only and leave WS unblocked.
  const histHost = 'fapi.binance.com';
  const histUrl = `https://${histHost}/fapi/v1/klines?symbol=BTCUSDT&interval=1m&limit=2`;
  const histCalls: string[] = [];
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = urlOf(input);
    histCalls.push(u);
    if (u.startsWith('/api/relay/rest')) {
      return Promise.resolve(new Response('[[1,"1","2","0.5","1.5","10",2,"15",1,"5","7.5","0"]]', { status: 200 }));
    }
    return Promise.reject(new TypeError('direct REST failed'));
  }) as typeof fetch;

  try {
    clearAll();
    await getJson(histUrl);
    assert.equal(isBlocked(restKey(histHost)), false, 'history.ts: 1st REST failure must not block REST');
    assert.equal(isStreamsWsBlocked(`wss://${histHost}/market/ws`), false);

    await getJson(histUrl);
    assert.equal(isBlocked(restKey(histHost)), true, 'history.ts: 2nd consecutive REST failure blocks REST');
    assert.equal(isStreamsWsBlocked(`wss://${histHost}/market/ws`), false, 'history.ts REST block never blocks WebSocket');
    assert.equal(resolveWsRoute(`wss://${histHost}/market/ws`, ORIGIN).proxied, false);

    // 3rd call skips direct REST and goes straight to /api/relay/rest.
    const beforeThird = histCalls.length;
    await getJson(histUrl);
    assert.equal(histCalls.slice(beforeThird).length, 1);
    assert.ok(histCalls[beforeThird]!.startsWith('/api/relay/rest?url='));
  } finally {
    clearAll();
    globalThis.fetch = realFetch;
  }

  // 5) Finding 7 in `orderflow.ts`: contract/depth `rest()` also applies the 2-failure threshold
  //    and separate REST block key (leaving WebSocket unblocked).
  const flowHost = 'api.gateio.ws';
  const realWs = globalThis.WebSocket;
  class StubFlowWs {
    static CONNECTING = 0;
    static OPEN = 1;
    readyState = 0;
    onopen: (() => void) | null = null;
    onmessage: ((e: { data: string }) => void) | null = null;
    onclose: (() => void) | null = null;
    onerror: (() => void) | null = null;
    send(): void {}
    close(): void {
      this.readyState = 3;
    }
  }
  globalThis.WebSocket = StubFlowWs as unknown as typeof WebSocket;
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const u = urlOf(input);
    if (u.startsWith('/api/relay/rest')) {
      return Promise.resolve(new Response('{"quanto_multiplier":"0.0001"}', { status: 200 }));
    }
    if (u.startsWith('/api/')) {
      return Promise.resolve(new Response('[]', { status: 200 }));
    }
    return Promise.reject(new TypeError('direct contract REST failed'));
  }) as typeof fetch;

  try {
    clearAll();
    const f1 = holdFlow('gate-perp:BTCUSDT');
    await flush(16);
    releaseFlow(f1);
    assert.equal(isBlocked(restKey(flowHost)), false, 'orderflow.ts: 1st REST failure must not block REST');
    assert.equal(isStreamsWsBlocked('wss://fx-ws.gateio.ws/v4/ws/usdt'), false);

    // 2nd distinct market on same host within 60 s triggers 2nd contractSize REST failure -> blocks REST only.
    t.mock.timers.tick(5_000);
    const f2 = holdFlow('gate-perp:ETHUSDT');
    await flush(16);
    releaseFlow(f2);
    assert.equal(isBlocked(restKey(flowHost)), true, 'orderflow.ts: 2nd consecutive REST failure blocks REST');
    assert.equal(isStreamsWsBlocked(`wss://${flowHost}/ws/v4/`), false, 'orderflow.ts REST block never blocks same-host WebSocket');
    assert.equal(resolveWsRoute(`wss://${flowHost}/ws/v4/`, ORIGIN).proxied, false);
    t.mock.timers.tick(300_001);
  } finally {
    clearAll();
    globalThis.WebSocket = realWs;
    globalThis.fetch = realFetch;
  }
});

test('Req (f): Settings status probe bypasses the server 2 s relay cache even across same-millisecond probes', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 40_000_000 });
  const realFetch = globalThis.fetch;

  // Simulate the server's 2 s relay cache keyed on the decoded upstream `url` parameter.
  const serverCache = new Map<string, { at: number; status: number }>();
  let upstreamHits = 0;

  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const u = urlOf(input);
    if (!u.startsWith('/api/relay/rest?url=')) {
      return hangingFetch(init);
    }
    assert.equal(init?.cache, 'no-store', 'browser cache bypassed with no-store');
    const upstreamUrl = decodeURIComponent(u.split('url=')[1]!);
    const cached = serverCache.get(upstreamUrl);
    if (cached && Date.now() - cached.at < 2_000) {
      return Promise.resolve(new Response('cached', { status: cached.status }));
    }
    upstreamHits += 1;
    const status = upstreamHits === 1 ? 200 : 503;
    serverCache.set(upstreamUrl, { at: Date.now(), status });
    return Promise.resolve(new Response('live', { status }));
  }) as typeof fetch;

  try {
    // Populate the server cache with the bare origin URL first.
    serverCache.set('https://api.bybit.com/', { at: Date.now(), status: 200 });

    const deps = await liveDeps();
    // Two relay probes inside the exact same millisecond (0 ms elapsed, well within 2 s server cache TTL):
    // both MUST miss the 2 s server cache and hit upstream directly!
    const s1 = await deps.server('https://api.bybit.com', 8_000);
    const s2 = await deps.server('https://api.bybit.com', 8_000);
    assert.equal(s1, 200);
    assert.equal(s2, 503, 'second probe within 2 s bypassed server cache and read live 503 status');
    assert.equal(upstreamHits, 2);
    assert.notEqual(relayProbeUrl('https://api.bybit.com', 100), relayProbeUrl('https://api.bybit.com', 101));
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('hinted REST: a direct failure before 1.5 s still settles through the proxy, and a proxy error never beats a pending direct answer', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 50_000_000 });
  const realFetch = globalThis.fetch;
  const host = 'api.okx.com';
  const target = `https://${host}/api/v5/public/time`;
  const calls: string[] = [];
  let direct: (init?: RequestInit) => Promise<Response> = () => Promise.reject(new TypeError('refused'));
  let proxy: () => Promise<Response> = () => Promise.resolve(new Response('{"via":"proxy"}', { status: 200 }));

  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const u = urlOf(input);
    calls.push(u);
    return u.includes('/proxy/http') ? proxy() : direct(init);
  }) as typeof fetch;

  const uninstall = installNetProxy(ORIGIN);
  assert.ok(uninstall);
  const settle = async (p: Promise<Response>): Promise<string> => {
    let out = 'pending';
    void p.then(
      async (r) => (out = await r.text()),
      (e) => (out = `rejected: ${(e as Error).message}`),
    );
    for (let i = 0; i < 40 && out === 'pending'; i++) {
      t.mock.timers.tick(250);
      await new Promise((r) => setImmediate(r));
    }
    return out;
  };
  try {
    clearAll();
    restore([[host, Date.now()]]);
    assert.equal(await settle(fetch(target)), '{"via":"proxy"}', 'fast direct failure falls back');
    assert.equal(calls.length, 2);

    // Both routes fail: the caller hears it.
    clearLayerBlocks();
    clearAll();
    restore([[host, Date.now()]]);
    proxy = () => Promise.reject(new TypeError('server down'));
    assert.equal(await settle(fetch(target)), 'rejected: server down');

    // The server answers 502 at 1.5 s; direct answers at 2 s and wins, cancelling proxyBad's body (U82.4).
    clearLayerBlocks();
    clearAll();
    restore([[host, Date.now()]]);
    let proxyBadCancelled = false;
    proxy = () =>
      Promise.resolve(
        new Response(
          new ReadableStream<Uint8Array>({
            start(controller) {
              controller.enqueue(new TextEncoder().encode('bad gateway'));
            },
            cancel() {
              proxyBadCancelled = true;
            },
          }),
          { status: 502 },
        ),
      );
    direct = (init) => delayedResponse(2_000, '{"via":"direct"}', target, init?.signal);
    assert.equal(await settle(fetch(target)), '{"via":"direct"}');
    await flush();
    assert.equal(proxyBadCancelled, true, 'U82.4: non-ok proxyBad body cancelled when direct wins');

    // Direct fails too: the server's own answer is what there is (body must NOT be cancelled).
    clearLayerBlocks();
    clearAll();
    restore([[host, Date.now()]]);
    let fallbackBadCancelled = false;
    proxy = () =>
      Promise.resolve(
        new Response(
          new ReadableStream<Uint8Array>({
            start(controller) {
              controller.enqueue(new TextEncoder().encode('bad gateway'));
              controller.close();
            },
            cancel() {
              fallbackBadCancelled = true;
            },
          }),
          { status: 502 },
        ),
      );
    direct = () => new Promise((_resolve, reject) => setTimeout(() => reject(new TypeError('reset')), 2_000));
    assert.equal(await settle(fetch(target)), 'bad gateway');
    assert.equal(fallbackBadCancelled, false, 'returned proxyBad body stays readable when direct also fails');
  } finally {
    uninstall();
    clearLayerBlocks();
    clearAll();
    globalThis.fetch = realFetch;
  }
});
