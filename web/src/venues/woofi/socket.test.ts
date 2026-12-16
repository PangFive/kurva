import assert from 'node:assert/strict';
import { test } from 'node:test';
import { poller, woofiSocket } from './socket.ts';

const row = (t: number, side: string, qty: number) => ({ side, executed_price: 100, executed_quantity: qty, executed_timestamp: t });

test('WOOFi trades are asked for and each passed on once, oldest first', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  // Newest first, as Orderly answers.
  const answers = [
    [row(2, 'SELL', 1), row(1, 'BUY', 1)],
    [row(4, 'BUY', 3), row(3, 'SELL', 2), row(2, 'SELL', 1)],
  ];
  const asked: string[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = ((url: string) => {
    asked.push(url);
    return Promise.resolve(new Response(JSON.stringify({ success: true, data: { rows: answers.shift() ?? [] } })));
  }) as typeof fetch;
  try {
    const ws = poller();
    const heard: unknown[] = [];
    ws.onopen = () => ws.send(JSON.stringify(woofiSocket().frames('subscribe', 'trades', 'PERP_BTC_USDC', { trades: [], book: [] })[0]));
    ws.onmessage = (e) => {
      const fill = woofiSocket().read(JSON.parse(e.data as string));
      if (fill) heard.push(fill.fills![0]);
    };
    const flush = async () => {
      for (let i = 0; i < 8; i++) await Promise.resolve();
    };
    t.mock.timers.tick(1);
    await flush();
    t.mock.timers.tick(2_000);
    await flush();
    ws.close();
    assert.equal(asked[0], 'https://api.orderly.org/v1/public/market_trades?symbol=PERP_BTC_USDC&limit=100');
    assert.deepEqual(
      heard,
      [
        { time: 3, price: 100, qty: 2, buy: false },
        { time: 4, price: 100, qty: 3, buy: true },
      ],
      'the first answer is where counting starts',
    );
    assert.deepEqual(woofiSocket().frames('subscribe', 'book', 'PERP_BTC_USDC', { trades: [], book: [] }), [], 'no book over REST');
  } finally {
    globalThis.fetch = real;
  }
});
