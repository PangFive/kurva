import assert from 'node:assert/strict';
import { test } from 'node:test';
import { x18 } from './socket.ts';

test('Nado prices are read by moving the point, so a tick stays a tick', () => {
  assert.equal(x18('46783300000000000000000'), 46783.3, 'dividing by 1e18 gives 46783.299999999996');
  assert.equal(x18('2512340000000000000000'), 2512.34);
  assert.equal(x18('-2500000000000000'), -0.0025, 'a short');
  assert.equal(x18('1'), 1e-18);
  assert.equal(x18(5e18), 5, 'a number as it is');
});
