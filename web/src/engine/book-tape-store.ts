/**
 * Live order-book heatmap tape persisted in this browser (IndexedDB), keyed by
 * market. Restores the right-edge live columns immediately on reload or tab
 * switch without waiting for the book to accumulate again. Falls back to an
 * in-memory map where IndexedDB is unavailable (private mode, tests).
 */

interface TapeRecord {
  market: string;
  updatedAt: number;
  bytes: ArrayBuffer;
}

const DB = 'muara-book-tape';
const STORE = 'tapes';
const MAX_AGE_MS = 6 * 3600_000;
const MAX_MARKETS = 16;

let opened: Promise<IDBDatabase | null> | null = null;
const memory = new Map<string, TapeRecord>();

function open(): Promise<IDBDatabase | null> {
  opened ??= new Promise((resolve) => {
    if (typeof indexedDB === 'undefined') return resolve(null);
    const req = indexedDB.open(DB, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE)) {
        db.createObjectStore(STORE, { keyPath: 'market' }).createIndex('updatedAt', 'updatedAt');
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => resolve(null);
    req.onblocked = () => resolve(null);
  });
  return opened;
}

const done = <T>(req: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });

export async function readBookTape(market: string): Promise<Uint8Array | null> {
  if (!market) return null;
  const now = Date.now();
  const db = await open();
  if (!db) {
    const rec = memory.get(market);
    if (!rec || now - rec.updatedAt > MAX_AGE_MS) {
      memory.delete(market);
      return null;
    }
    return new Uint8Array(rec.bytes);
  }
  try {
    const rec = (await done(db.transaction(STORE).objectStore(STORE).get(market))) as TapeRecord | undefined;
    if (!rec || !rec.bytes || now - rec.updatedAt > MAX_AGE_MS) return null;
    return new Uint8Array(rec.bytes);
  } catch {
    return null;
  }
}

export async function writeBookTape(market: string, bytes: Uint8Array): Promise<void> {
  if (!market || bytes.byteLength === 0) return;
  const now = Date.now();
  const copy = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(copy).set(bytes);
  const record: TapeRecord = { market, updatedAt: now, bytes: copy };
  const db = await open();
  if (!db) {
    memory.set(market, record);
    if (memory.size > MAX_MARKETS) {
      const oldest = [...memory.values()].sort((a, b) => a.updatedAt - b.updatedAt).slice(0, memory.size - MAX_MARKETS);
      for (const r of oldest) memory.delete(r.market);
    }
    return;
  }
  try {
    await done(db.transaction(STORE, 'readwrite').objectStore(STORE).put(record));
    // Best-effort prune of stale or excess market tapes.
    const tx = db.transaction(STORE, 'readwrite');
    const store = tx.objectStore(STORE);
    const all = (await done(store.getAll())) as TapeRecord[];
    const staleBefore = now - MAX_AGE_MS;
    const kept: TapeRecord[] = [];
    for (const r of all) {
      if (r.updatedAt < staleBefore) store.delete(r.market);
      else kept.push(r);
    }
    if (kept.length > MAX_MARKETS) {
      kept.sort((a, b) => a.updatedAt - b.updatedAt);
      for (const r of kept.slice(0, kept.length - MAX_MARKETS)) store.delete(r.market);
    }
  } catch {
    // Quota or transient IDB error: ignore, live tape remains in memory.
  }
}
