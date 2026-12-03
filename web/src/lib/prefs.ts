/** Per-browser conveniences in localStorage. Every access is guarded: storage
 *  throws in private windows and when blocked, and a chart that will not open
 *  because it could not remember something would be a poor trade. */

const PREFIX = 'muara:';
const LEGACY_PREFIX = 'tradoor:';

// One-time migration from pre-rebrand `tradoor:*` keys so existing workspaces,
// owner IDs, templates, and preferences carry over seamlessly.
try {
  const keys: string[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const k = localStorage.key(i);
    if (k && k.startsWith(LEGACY_PREFIX)) keys.push(k);
  }
  for (const oldKey of keys) {
    const newKey = PREFIX + oldKey.slice(LEGACY_PREFIX.length);
    if (localStorage.getItem(newKey) === null) {
      const val = localStorage.getItem(oldKey);
      if (val !== null) localStorage.setItem(newKey, val);
    }
  }
} catch {
  // Blocked or unavailable: ignore.
}

export function readPref(key: string): string | null {
  try {
    return localStorage.getItem(PREFIX + key);
  } catch {
    return null;
  }
}

export function writePref(key: string, value: string): void {
  try {
    localStorage.setItem(PREFIX + key, value);
  } catch {
    // Full or blocked: the value still applies to this session.
  }
}

export function readJson(key: string): unknown {
  const raw = readPref(key);
  if (raw === null) return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export function dropPref(key: string): void {
  try {
    localStorage.removeItem(PREFIX + key);
  } catch {
    // Blocked: nothing was kept to drop.
  }
}
