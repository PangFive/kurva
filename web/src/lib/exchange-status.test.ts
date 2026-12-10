/**
 * The exchange status board: how two tries become Direct, Via server or Down,
 * what is left untried, and that nothing is probed twice inside 30 seconds.
 *
 * Plain node:test, no network and no browser:
 *   node --test src/lib/exchange-status.test.ts          (Node 22.18+ strips the types itself)
 * `deno test` runs it too.
 */
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { classify, createBoard, ORIGINS, PROBE_EVERY_MS, probe, relayProbeUrl, type Deps } from './exchange-status.ts';

/** Deps that answer from a table, and keep a count of what was asked. */
function fake(over: Partial<{ direct: boolean; server: number | null; relayed: string[]; clock: { t: number } }> = {}) {
  const clock = over.clock ?? { t: 1_000_000 };
  const asked = { direct: [] as string[], server: [] as (string | null)[] };
  const deps: Deps = {
    now: () => clock.t,
    direct: async (origin) => {
      asked.direct.push(origin);
      clock.t += 40;
      return over.direct ?? true;
    },
    server: async (origin) => {
      asked.server.push(origin);
      clock.t += 120;
      return over.server === undefined ? 200 : over.server;
    },
    relayed: (host) => (over.relayed ?? []).includes(host),
  };
  return { deps, asked, clock };
}

test('classify: direct wins, the relay carries what direct cannot, both failing is down', () => {
  assert.deepEqual(classify({ ok: true, ms: 40 }, undefined), { state: 'direct', ms: 40 });
  assert.deepEqual(classify({ ok: true, ms: 40 }, { ok: true, ms: 9 }), { state: 'direct', ms: 40 }, 'direct is preferred even when the relay is quicker');
  assert.deepEqual(classify({ ok: false, ms: 4000 }, { ok: true, ms: 150 }), { state: 'server', ms: 150 });
  assert.deepEqual(classify('skipped', { ok: true, ms: 150 }), { state: 'server', ms: 150 });
  assert.deepEqual(classify({ ok: false, ms: 4000 }, { ok: false, ms: 8000 }), { state: 'down' });
  assert.deepEqual(classify('skipped', 'skipped'), { state: 'down' });
});

test('classify: before the relay has been asked it is not yet down', () => {
  assert.deepEqual(classify(undefined, undefined), { state: 'unknown' });
  assert.deepEqual(classify({ ok: false, ms: 4000 }, undefined), { state: 'checking' });
});

test('every exchange the page knows has a place to be probed, and the two own feeds none', () => {
  assert.equal(Object.keys(ORIGINS).length, 28, '26 exchanges, the indices and IDX');
  assert.equal(ORIGINS.index, null);
  assert.equal(ORIGINS.idx, null);
  for (const [id, origin] of Object.entries(ORIGINS)) if (origin !== null) assert.match(origin, /^https:\/\/[a-z0-9.-]+$/, `${id}: a bare https origin`);
});

test('a reachable exchange is Direct with its latency, and the relay is never asked', async () => {
  const { deps, asked } = fake();
  const status = await probe('bybit', deps);
  assert.equal(status.state, 'direct');
  assert.equal(status.ms, 40);
  assert.deepEqual(asked.server, []);
  assert.deepEqual(asked.direct, ['https://api.bybit.com']);
});

test('an unreachable exchange the relay reaches is Via server', async () => {
  const { deps, asked } = fake({ direct: false });
  const status = await probe('okx', deps);
  assert.deepEqual([status.state, status.ms], ['server', 120]);
  assert.equal(asked.server.length, 1);
});

test('direct is always tried first, whatever the block list holds: Direct is shown where it works', async () => {
  const { deps, asked } = fake();
  const status = await probe('binance', deps);
  assert.equal(status.state, 'direct');
  assert.equal(status.skipped, undefined);
  assert.deepEqual(asked.direct, ['https://api.binance.com']);
});

test('the relay probe carries a unique query on the exchange URL, so the server cache cannot answer it', () => {
  const a = decodeURIComponent(relayProbeUrl('https://api.bybit.com', 1_000).split('url=')[1]!);
  const b = decodeURIComponent(relayProbeUrl('https://api.bybit.com', 1_001).split('url=')[1]!);
  assert.equal(a, 'https://api.bybit.com/?_=1000');
  assert.notEqual(a, b);
});

test('an exchange whose REST answers no browser is Via server, though its network is reachable', async () => {
  const { deps, asked } = fake({ relayed: ['api.kucoin.com'] });
  const status = await probe('kucoin', deps);
  assert.equal(status.state, 'server');
  assert.equal(status.skipped, 'relayed');
  assert.deepEqual(asked.direct, []);
});

test('neither route answering is Down, and so is a relay that answers with a server error', async () => {
  assert.equal((await probe('gate', fake({ direct: false, server: null }).deps)).state, 'down');
  assert.equal((await probe('gate', fake({ direct: false, server: 502 }).deps)).state, 'down', 'the server could not reach it');
  assert.equal((await probe('gate', fake({ direct: false, server: 404 }).deps)).state, 'server', 'any answer below 500 means it was reached');
});

test('the indices and IDX are Muara\'s own: probed through the server alone', async () => {
  const { deps, asked } = fake();
  const status = await probe('idx', deps);
  assert.equal(status.state, 'server');
  assert.deepEqual(asked.direct, []);
  assert.deepEqual(asked.server, [null]);
  assert.equal((await probe('index', fake({ server: null }).deps)).state, 'down');
});

test('the board probes each exchange once in 30 seconds, however often it is asked', async () => {
  const { deps, asked, clock } = fake();
  const board = createBoard(deps);
  assert.equal(board.get('okx').state, 'unknown');
  assert.equal(await board.refresh(['okx', 'bybit']), 2);
  assert.equal(board.get('okx').state, 'direct');
  const before = asked.direct.length;
  assert.equal(await board.refresh(['okx', 'bybit']), 0, 'a second ask straight away probes nothing');
  assert.equal(asked.direct.length, before);
  clock.t += PROBE_EVERY_MS - 500;
  assert.equal(await board.refresh(['okx']), 0, 'still inside the 30 seconds');
  clock.t += 1_000;
  assert.equal(await board.refresh(['okx']), 1, 'past it, it is probed again');
});

test('a refresh asked for while another is under way does not probe the same exchange twice', async () => {
  const { deps, asked } = fake();
  const board = createBoard(deps);
  const first = board.refresh(['okx', 'bybit', 'gate']);
  assert.equal(board.get('gate').state, 'checking', 'waiting its turn shows as checking');
  const second = board.refresh(['okx', 'bybit', 'gate']);
  assert.deepEqual(await Promise.all([first, second]), [3, 0]);
  assert.equal(asked.direct.length, 3);
});

test('the board tells its listeners as readings change', async () => {
  const { deps } = fake();
  const board = createBoard(deps);
  let told = 0;
  const off = board.subscribe(() => told++);
  await board.refresh(['okx']);
  assert.ok(told >= 2, 'once as it starts, once as it ends');
  off();
  const seen = told;
  await board.refresh(['bybit']);
  assert.equal(told, seen, 'not after it unsubscribes');
});
