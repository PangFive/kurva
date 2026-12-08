import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const SCANNER_URL = 'https://scanner.tradingview.com/indonesia/scan';
const COLUMNS = ['name', 'description', 'type', 'pricescale', 'minmov', 'exchange'];
const INDEX_CANDIDATES = ['COMPOSITE', 'LQ45', 'IDX30', 'IDX80', 'IDXSMC_COM', 'JII', 'IDXHIDIV20', 'KOMPAS100'];

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const OUT_PATH = resolve(ROOT, 'crates/venues/data/idx_symbols.json');

async function postScan(body) {
  const res = await fetch(SCANNER_URL, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!res.ok) throw new Error(`TradingView scanner HTTP ${res.status}`);
  return res.json();
}

function toEntry(row) {
  const [name, description, type, pricescale, minmov] = row.d ?? [];
  if (type !== 'stock' && type !== 'index') return null;
  if (typeof name !== 'string' || !name) return null;
  return {
    symbol: name,
    name: typeof description === 'string' && description ? description : name,
    kind: type,
    pricescale: Number.isFinite(pricescale) ? pricescale : 1,
    minmov: Number.isFinite(minmov) ? minmov : 1,
  };
}

async function main() {
  const scan = await postScan({
    columns: COLUMNS,
    filter: [{ left: 'exchange', operation: 'equal', right: 'IDX' }],
    range: [0, 2000],
  });

  const bySymbol = new Map();
  for (const row of scan.data ?? []) {
    const entry = toEntry(row);
    if (entry && !bySymbol.has(entry.symbol)) bySymbol.set(entry.symbol, entry);
  }

  if (!bySymbol.has('COMPOSITE')) {
    const idxScan = await postScan({
      columns: COLUMNS,
      symbols: { tickers: INDEX_CANDIDATES.map((s) => `IDX:${s}`) },
    });
    for (const row of idxScan.data ?? []) {
      const entry = toEntry(row);
      if (entry && entry.kind === 'index' && !bySymbol.has(entry.symbol)) {
        bySymbol.set(entry.symbol, entry);
      }
    }
  }

  const entries = [...bySymbol.values()].sort((a, b) => (a.symbol < b.symbol ? -1 : a.symbol > b.symbol ? 1 : 0));
  mkdirSync(dirname(OUT_PATH), { recursive: true });
  writeFileSync(OUT_PATH, `${JSON.stringify(entries, null, 2)}\n`, 'utf8');

  const stocks = entries.filter((e) => e.kind === 'stock').length;
  const indices = entries.filter((e) => e.kind === 'index').length;
  console.log(`Wrote ${entries.length} symbols (${stocks} stocks, ${indices} indices) -> ${OUT_PATH}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
