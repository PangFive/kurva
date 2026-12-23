import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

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
            // next extension
          }
        }
      }
      throw err;
    }
  },
});

const { defaultWorkspace, linkColorOf, linkLabelOf, validate } = await import('./model.ts');

test('validate preserves custom link groups, edited names, palette colours, and panel references', () => {
  const doc = defaultWorkspace();
  doc.links.green!.name = 'Scalp BTC';
  doc.links.green!.color = '#00c3ff';
  doc.links['link-1'] = {
    market: 'binance-perp:SOLUSDT',
    timeframe: '15m',
    name: 'Altcoins',
    color: '#fe7235',
  };
  const chart = Object.values(doc.panels).find((p) => p.type === 'chart')!;
  chart.link = 'link-1';

  const roundtrip = validate(JSON.parse(JSON.stringify(doc)));
  assert.ok(roundtrip);
  assert.equal(roundtrip.links.green?.name, 'Scalp BTC');
  assert.equal(roundtrip.links.green?.color, '#00c3ff');
  assert.equal(roundtrip.links['link-1']?.name, 'Altcoins');
  assert.equal(roundtrip.links['link-1']?.color, '#fe7235');
  assert.equal(roundtrip.links['link-1']?.market, 'binance-perp:SOLUSDT');
  assert.equal(roundtrip.panels[chart.id]?.link, 'link-1');
  assert.equal(linkLabelOf(roundtrip.links, 'green'), 'Scalp BTC');
  assert.equal(linkLabelOf(roundtrip.links, 'blue'), 'Blue');
  assert.equal(linkColorOf(roundtrip.links, 'green'), '#00c3ff');
  assert.equal(linkColorOf(roundtrip.links, 'blue'), 'var(--link-blue)');
  assert.equal(linkColorOf(roundtrip.links, 'link-1'), '#fe7235');
});

test('validate sanitizes invalid link ids, colours, names, and dangling panel links', () => {
  const doc = defaultWorkspace();
  const raw = JSON.parse(JSON.stringify(doc));
  raw.links['bad id!'] = { market: 'binance-perp:BTCUSDT', timeframe: '1h', name: 'Bad', color: '#0077ff' };
  raw.links['link-2'] = { market: 'binance-perp:ETHUSDT', timeframe: '5m', name: '  LongName'.repeat(10), color: 'not-hex' };
  const firstId = Object.keys(raw.panels)[0]!;
  raw.panels[firstId].link = 'missing-group';

  const clean = validate(raw);
  assert.ok(clean);
  assert.equal('bad id!' in clean.links, false);
  assert.ok(clean.links['link-2']);
  assert.ok((clean.links['link-2']!.name ?? '').length <= 32);
  assert.match(clean.links['link-2']!.color ?? '', /^#[0-9a-f]{6}$/);
  assert.equal(clean.panels[firstId]?.link, null);
});
