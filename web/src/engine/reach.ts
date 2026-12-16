/**
 * Which exchange addresses this browser can reach from the network it is on.
 *
 * Some networks block the exchanges' names — a phone on an Indonesian carrier
 * most of all — and not always by turning a call away: a socket or a request
 * can hang until the phone gives up on it a minute or two later. Whatever
 * talks to an exchange asks here first, so what one part of the page learned
 * the slow way the rest go straight past, to the Muara server's relay. The
 * page and the chart engine's worker tell each other over a BroadcastChannel,
 * and the page keeps the list past a reload, which on a phone is often.
 *
 * The list is a hint, never a verdict: the browser always tries the exchange
 * itself first, and Muara's server is only where a connection goes while that
 * fails. An entry lasts two minutes, goes the moment the exchange answers, and
 * is wiped whenever the page comes back into view or the network changes. What
 * an earlier page left in storage is "old": it may shorten a direct attempt
 * (see `isHinted`) but it never sends one to the server without the attempt.
 */
export const BLOCKED_MS = 2 * 60_000;
const STORE = 'muara:unreachable';
const REST_FAILURE_WINDOW_MS = 60_000;
const REST_FAILURE_THRESHOLD = 2;

/** Separate block keys so a failing REST endpoint never blocks the host's WebSocket (or vice versa). */
export const restKey = (host: string): string => host;
export const wsKey = (host: string): string =>
  host.startsWith('ws:') || host.startsWith('wss://') || host.startsWith('ws://') ? host : `ws:${host}`;

type Note =
  | { blocked: [string, number][]; old?: string[] }
  | { reached: string }
  | { ask: true }
  | { wake: true }
  | { clear: true };

const blocked = new Map<string, number>();
/** Keys held from before this page: loaded from storage, or told as old by the page. */
const stale = new Set<string>();
const restFailures = new Map<string, { count: number; lastAt: number }>();
const wakers = new Set<() => void>();
const blockers = new Set<() => void>();

const channel = typeof BroadcastChannel === 'undefined' ? null : new BroadcastChannel('muara-reach');
const tell = (note: Note): void => channel?.postMessage(note);

/** The page's storage; a worker has none and asks the page instead. */
function storage(): Storage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

function merge(entries: [string, number][], old: readonly string[] = []): boolean {
  const since = Date.now() - BLOCKED_MS;
  let changed = false;
  for (const [key, at] of entries) {
    if (at > since && at > (blocked.get(key) ?? 0)) {
      blocked.set(key, at);
      if (old.includes(key)) {
        stale.add(key);
      } else {
        stale.delete(key);
        changed = true;
      }
    }
  }
  return changed;
}

function save(): void {
  const since = Date.now() - BLOCKED_MS;
  try {
    storage()?.setItem(STORE, JSON.stringify([...blocked].filter(([, at]) => at > since)));
  } catch {
    // Private mode or a full store: the list lives for this page only.
  }
}

/** Failed to answer during this page's life, and not long ago: step over it. */
export const isBlocked = (key: string, now = Date.now()): boolean =>
  (blocked.get(key) ?? 0) > now - BLOCKED_MS && !stale.has(key);

/**
 * Failed on an earlier page, and not long ago. Nothing this page has seen says
 * so: the address is still tried first, only not waited on for long.
 */
export const isHinted = (key: string, now = Date.now()): boolean =>
  (blocked.get(key) ?? 0) > now - BLOCKED_MS && stale.has(key);

/** Keys this page has marked unreachable (within the two-minute TTL). */
export function blockedKeys(now = Date.now()): string[] {
  const since = now - BLOCKED_MS;
  const keys: string[] = [];
  for (const [key, at] of blocked) {
    if (at > since && !stale.has(key)) keys.push(key);
  }
  return keys;
}

/** Forgets every entry: the page came back into view, or the network changed. */
export function clearAll(): void {
  restFailures.clear();
  if (blocked.size === 0 && stale.size === 0) return;
  blocked.clear();
  stale.clear();
  save();
}

/** Called when any address is marked unreachable (locally or via BroadcastChannel). */
export function onBlock(listener: () => void): () => void {
  blockers.add(listener);
  return () => blockers.delete(listener);
}

function notifyBlock(): void {
  for (const listener of blockers) listener();
}

/** An address that failed to answer: a whole host when it never connected, or one URL. */
export function block(key: string): void {
  const at = Date.now();
  blocked.set(key, at);
  stale.delete(key);
  save();
  tell({ blocked: [[key, at]] });
  notifyBlock();
}

/** It answered after all, whatever it did before. */
export function reached(key: string): void {
  restFailures.delete(key);
  stale.delete(key);
  if (!blocked.delete(key)) return;
  save();
  tell({ reached: key });
}

/** Records a direct REST success for `host`, clearing its failure streak and REST block/hint. */
export function noteRestSuccess(host: string): void {
  const key = restKey(host);
  restFailures.delete(key);
  reached(key);
}

/**
 * Records a direct REST failure for `host`; marks its REST key blocked only after
 * two consecutive failures within 60 s, leaving WebSocket routing untouched.
 */
export function noteRestFailure(host: string, now = Date.now()): boolean {
  const key = restKey(host);
  const prev = restFailures.get(key);
  const count = prev && now - prev.lastAt <= REST_FAILURE_WINDOW_MS ? prev.count + 1 : 1;
  if (count >= REST_FAILURE_THRESHOLD) {
    restFailures.delete(key);
    block(key);
    return true;
  }
  restFailures.set(key, { count, lastAt: now });
  return false;
}

/** Called when the page comes back into view, or the network changes under it. */
export function onWake(wake: () => void): () => void {
  wakers.add(wake);
  return () => wakers.delete(wake);
}

function wakeAll(): void {
  for (const wake of wakers) wake();
}

/** The page is back: here, and in the worker and any other tab. */
export function wake(): void {
  clearAll();
  tell({ clear: true });
  wakeAll();
  tell({ wake: true });
}

if (channel) {
  channel.onmessage = (e: MessageEvent<Note>) => {
    const note = e.data;
    if ('blocked' in note) {
      if (merge(note.blocked, note.old)) {
        save();
        notifyBlock();
      }
    } else if ('reached' in note) {
      stale.delete(note.reached);
      if (blocked.delete(note.reached)) save();
    } else if ('ask' in note) {
      if (storage()) tell({ blocked: [...blocked], old: [...stale] });
    } else if ('clear' in note) {
      clearAll();
    } else {
      wakeAll();
    }
  };
}

/** Takes entries an earlier page left as hints: held as old, never as this page's own word. */
export function restore(kept: [string, number][]): void {
  merge(kept, kept.map(([key]) => key));
}

try {
  // Whatever storage holds is from an earlier page: a hint, not this page's word.
  restore(JSON.parse(storage()?.getItem(STORE) ?? '[]') as [string, number][]);
} catch {
  // A list this page cannot read is one it starts without.
}
// The worker starts empty: whatever the page already knows, it wants now.
if (!storage()) tell({ ask: true });

// A phone unlocked, a tab brought back, a wifi joined: sockets left from before
// may be open and dead, and are better tested at once than in half a minute.
// Named loosely: this file also runs in the worker, and under the tests.
const page = (globalThis as { document?: { visibilityState: string; addEventListener(type: string, listener: () => void): void } }).document;
if (page) {
  page.addEventListener('visibilitychange', () => {
    if (page.visibilityState === 'visible') wake();
  });
  if (typeof addEventListener === 'function') addEventListener('online', wake);
}
