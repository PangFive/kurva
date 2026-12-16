use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, Notify};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum JSON container nesting depth accepted on store-writing HTTP routes.
/// Well below `serde_json`'s default 128 recursion limit even after wrapping inside `StoreData`.
pub(crate) const MAX_JSON_DEPTH: usize = 32;
pub(crate) const MAX_ALERT_BYTES: usize = 16 * 1024;
pub(crate) const MAX_PRICE_ALERTS_PER_OWNER: usize = 200;
pub(crate) const MAX_OTHER_ALERTS_PER_OWNER: usize = 200;
pub(crate) const MAX_ALERT_LOG_PER_OWNER: usize = 500;

/// Returns `true` if `value` nests JSON arrays/objects deeper than `max_depth` levels.
/// Iterative so deeply nested inputs cannot overflow the call stack.
pub(crate) fn json_exceeds_depth(value: &Value, max_depth: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((v, depth)) = stack.pop() {
        match v {
            Value::Array(arr) => {
                let next = depth + 1;
                if next > max_depth {
                    return true;
                }
                for item in arr {
                    if matches!(item, Value::Array(_) | Value::Object(_)) {
                        stack.push((item, next));
                    }
                }
            }
            Value::Object(map) => {
                let next = depth + 1;
                if next > max_depth {
                    return true;
                }
                for item in map.values() {
                    if matches!(item, Value::Array(_) | Value::Object(_)) {
                        stack.push((item, next));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StoreData {
    pub(crate) next_id: i64,
    pub(crate) workspaces: HashMap<String, HashMap<String, StoredWorkspace>>,
    pub(crate) drawings: HashMap<String, Vec<Value>>,
    pub(crate) alerts: HashMap<String, Vec<Value>>,
    pub(crate) alert_log: HashMap<String, Vec<Value>>,
    pub(crate) scripts: HashMap<String, Vec<Value>>,
    pub(crate) favourites: HashMap<String, Vec<String>>,
    pub(crate) journal: HashMap<String, Vec<Value>>,
    pub(crate) reviews: HashMap<String, HashMap<String, Value>>,
    pub(crate) training: HashMap<String, TrainingAccount>,
    /// When an owner holding a server alert was last heard from (ms), noted at most
    /// once an hour: what stops the alerts of an owner who never comes back. It
    /// is not data an owner is counted by; it goes with their other data.
    pub(crate) last_seen: HashMap<String, i64>,
    /// Preserves unknown top-level fields (e.g. from newer versions) across save/load.
    #[serde(flatten)]
    pub(crate) extra: serde_json::Map<String, Value>,
    /// The length of the store as last written or read: what `store_bytes_with`
    /// moves by one owner's change, so no check has to serialize all of it.
    #[serde(skip)]
    pub(crate) bytes_hint: usize,
}

impl StoreData {
    pub(crate) fn new() -> Self {
        Self {
            next_id: 1,
            ..Default::default()
        }
    }

    pub(crate) fn has_owner(&self, owner: &str) -> bool {
        self.workspaces.contains_key(owner)
            || self.drawings.contains_key(owner)
            || self.alerts.contains_key(owner)
            || self.alert_log.contains_key(owner)
            || self.scripts.contains_key(owner)
            || self.favourites.contains_key(owner)
            || self.journal.contains_key(owner)
            || self.reviews.contains_key(owner)
            || self.training.contains_key(owner)
    }

    pub(crate) fn owner_count(&self) -> usize {
        let mut owners: HashSet<&str> = HashSet::new();
        owners.extend(self.workspaces.keys().map(String::as_str));
        owners.extend(self.drawings.keys().map(String::as_str));
        owners.extend(self.alerts.keys().map(String::as_str));
        owners.extend(self.alert_log.keys().map(String::as_str));
        owners.extend(self.scripts.keys().map(String::as_str));
        owners.extend(self.favourites.keys().map(String::as_str));
        owners.extend(self.journal.keys().map(String::as_str));
        owners.extend(self.reviews.keys().map(String::as_str));
        owners.extend(self.training.keys().map(String::as_str));
        owners.len()
    }

    /// Bytes the whole store takes on disk once an owner's entries went from
    /// `owner_before` to `owner_after` bytes: its size when last saved or loaded,
    /// moved by that change. Nothing is serialized.
    pub(crate) fn store_bytes_with(&self, owner_before: usize, owner_after: usize) -> usize {
        (self.bytes_hint + owner_after).saturating_sub(owner_before)
    }

    /// Count the store afresh, for data put in without a save or load.
    pub(crate) fn recount_bytes(&mut self) -> usize {
        self.bytes_hint = json_size(&*self);
        self.bytes_hint
    }

    /// Bytes one owner's entries take in the store.
    pub(crate) fn owner_bytes(&self, owner: &str) -> usize {
        fn entry<V: Serialize>(map: &HashMap<String, V>, owner: &str) -> usize {
            // The key is written with its entry: quotes, colon and comma.
            map.get(owner).map_or(0, |v| json_size(v) + owner.len() + 4)
        }
        entry(&self.workspaces, owner)
            + entry(&self.drawings, owner)
            + entry(&self.alerts, owner)
            + entry(&self.alert_log, owner)
            + entry(&self.scripts, owner)
            + entry(&self.favourites, owner)
            + entry(&self.journal, owner)
            + entry(&self.reviews, owner)
            + entry(&self.training, owner)
            + entry(&self.last_seen, owner)
    }

    /// A copy of everything `owner` holds, to put back if a change is not kept.
    fn owner_data(&self, owner: &str) -> OwnerData {
        OwnerData {
            last_seen: self.last_seen.get(owner).copied(),
            workspaces: self.workspaces.get(owner).cloned(),
            drawings: self.drawings.get(owner).cloned(),
            alerts: self.alerts.get(owner).cloned(),
            alert_log: self.alert_log.get(owner).cloned(),
            scripts: self.scripts.get(owner).cloned(),
            favourites: self.favourites.get(owner).cloned(),
            journal: self.journal.get(owner).cloned(),
            reviews: self.reviews.get(owner).cloned(),
            training: self.training.get(owner).cloned(),
        }
    }

    /// Whether `owner` still holds exactly what `before` copied.
    fn owner_is(&self, owner: &str, before: &OwnerData) -> bool {
        self.workspaces.get(owner) == before.workspaces.as_ref()
            && self.drawings.get(owner) == before.drawings.as_ref()
            && self.alerts.get(owner) == before.alerts.as_ref()
            && self.alert_log.get(owner) == before.alert_log.as_ref()
            && self.scripts.get(owner) == before.scripts.as_ref()
            && self.favourites.get(owner) == before.favourites.as_ref()
            && self.journal.get(owner) == before.journal.as_ref()
            && self.reviews.get(owner) == before.reviews.as_ref()
            && self.training.get(owner) == before.training.as_ref()
            && self.last_seen.get(owner).copied() == before.last_seen
    }

    fn restore_owner(&mut self, owner: &str, data: OwnerData) {
        fn put<V>(map: &mut HashMap<String, V>, owner: &str, value: Option<V>) {
            match value {
                Some(value) => {
                    map.insert(owner.to_string(), value);
                }
                None => {
                    map.remove(owner);
                }
            }
        }
        put(&mut self.workspaces, owner, data.workspaces);
        put(&mut self.drawings, owner, data.drawings);
        put(&mut self.alerts, owner, data.alerts);
        put(&mut self.alert_log, owner, data.alert_log);
        put(&mut self.scripts, owner, data.scripts);
        put(&mut self.favourites, owner, data.favourites);
        put(&mut self.journal, owner, data.journal);
        put(&mut self.reviews, owner, data.reviews);
        put(&mut self.training, owner, data.training);
        put(&mut self.last_seen, owner, data.last_seen);
    }

    /// Drop empty lists and untouched training accounts, so an owner with
    /// nothing left is no longer an owner; and the note of when one was seen.
    pub(crate) fn prune_empty_owners(&mut self) {
        self.workspaces.retain(|_, v| !v.is_empty());
        self.drawings.retain(|_, v| !v.is_empty());
        self.alerts.retain(|_, v| !v.is_empty());
        self.alert_log.retain(|_, v| !v.is_empty());
        self.scripts.retain(|_, v| !v.is_empty());
        self.favourites.retain(|_, v| !v.is_empty());
        self.journal.retain(|_, v| !v.is_empty());
        self.reviews.retain(|_, v| !v.is_empty());
        self.training.retain(|_, account| account.is_used());
        if !self.last_seen.is_empty() {
            let gone: Vec<String> = self.last_seen.keys().filter(|owner| !self.has_owner(owner)).cloned().collect();
            for owner in gone {
                self.last_seen.remove(&owner);
            }
        }
    }

    /// A number that stands for everything but `owner`'s entries (and the ids
    /// handed out): the same before and after a change that touched only `owner`.
    /// Counted the way `prune_empty_owners` leaves the store, so an empty entry
    /// that a commit sweeps away is not a difference. Debug builds only.
    #[cfg(debug_assertions)]
    fn others_digest(&self, owner: &str) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};

        struct Feed<'a>(&'a mut DefaultHasher);
        impl Write for Feed<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.write(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        fn fold<V: Serialize>(sum: &mut u64, what: &str, map: &HashMap<String, V>, owner: &str, kept: impl Fn(&str, &V) -> bool) {
            for (key, value) in map {
                if key == owner || !kept(key, value) {
                    continue;
                }
                let mut hasher = DefaultHasher::new();
                what.hash(&mut hasher);
                key.hash(&mut hasher);
                let _ = serde_json::to_writer(Feed(&mut hasher), value);
                // Added, not chained: a map is not read in the same order twice.
                *sum = sum.wrapping_add(hasher.finish());
            }
        }
        let mut sum = 0u64;
        fold(&mut sum, "workspaces", &self.workspaces, owner, |_, v| !v.is_empty());
        fold(&mut sum, "drawings", &self.drawings, owner, |_, v| !v.is_empty());
        fold(&mut sum, "alerts", &self.alerts, owner, |_, v| !v.is_empty());
        fold(&mut sum, "alert_log", &self.alert_log, owner, |_, v| !v.is_empty());
        fold(&mut sum, "scripts", &self.scripts, owner, |_, v| !v.is_empty());
        fold(&mut sum, "favourites", &self.favourites, owner, |_, v| !v.is_empty());
        fold(&mut sum, "journal", &self.journal, owner, |_, v| !v.is_empty());
        fold(&mut sum, "reviews", &self.reviews, owner, |_, v| !v.is_empty());
        fold(&mut sum, "training", &self.training, owner, |_, v| v.is_used());
        fold(&mut sum, "last_seen", &self.last_seen, owner, |key, _| self.has_owner(key));
        let mut hasher = DefaultHasher::new();
        let _ = serde_json::to_writer(Feed(&mut hasher), &self.extra);
        sum.wrapping_add(hasher.finish())
    }

    /// Whether a value `owner` holds nests deeper than a load reads once it sits in
    /// the store: refused at the commit that made it, not found when the file will not load.
    fn owner_too_deep(&self, owner: &str) -> bool {
        let deep = |v: &Value| json_exceeds_depth(v, STORE_VALUE_DEPTH);
        let lists = [&self.drawings, &self.alerts, &self.alert_log, &self.scripts, &self.journal];
        lists.iter().any(|map| map.get(owner).is_some_and(|list| list.iter().any(deep)))
            || self.workspaces.get(owner).is_some_and(|all| all.values().any(|w| deep(&w.doc) || w.extra.values().any(deep)))
            || self.reviews.get(owner).is_some_and(|all| all.values().any(deep))
            || self.training.get(owner).is_some_and(|t| t.positions.iter().chain(&t.orders).chain(&t.trades).any(deep))
    }
}

/// The deepest a JSON value may nest inside the store: `serde_json` reads 128
/// levels, and the store, an entry's map, its owner and its list use a few of them.
const STORE_VALUE_DEPTH: usize = 100;

/// What one owner held, copied before a change: to put back, and to tell a change that changed nothing.
struct OwnerData {
    last_seen: Option<i64>,
    workspaces: Option<HashMap<String, StoredWorkspace>>,
    drawings: Option<Vec<Value>>,
    alerts: Option<Vec<Value>>,
    alert_log: Option<Vec<Value>>,
    scripts: Option<Vec<Value>>,
    favourites: Option<Vec<String>>,
    journal: Option<Vec<Value>>,
    reviews: Option<HashMap<String, Value>>,
    training: Option<TrainingAccount>,
}

impl OwnerData {
    /// What `StoreData::owner_bytes` counted for these entries.
    fn bytes(&self, owner: &str) -> usize {
        fn entry<V: Serialize>(value: &Option<V>, owner: &str) -> usize {
            value.as_ref().map_or(0, |v| json_size(v) + owner.len() + 4)
        }
        entry(&self.workspaces, owner)
            + entry(&self.drawings, owner)
            + entry(&self.alerts, owner)
            + entry(&self.alert_log, owner)
            + entry(&self.scripts, owner)
            + entry(&self.favourites, owner)
            + entry(&self.journal, owner)
            + entry(&self.reviews, owner)
            + entry(&self.training, owner)
            + entry(&self.last_seen, owner)
    }
}

/// The length of `value` as the store writes it, counted without building it.
pub(crate) fn json_size<T: Serialize + ?Sized>(value: &T) -> usize {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StoredWorkspace {
    pub(crate) name: String,
    pub(crate) doc: Value,
    pub(crate) version: i32,
    pub(crate) updated_at: i64,
    #[serde(flatten)]
    pub(crate) extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TrainingAccount {
    pub(crate) run: i64,
    pub(crate) wallet: f64,
    pub(crate) started_at: i64,
    pub(crate) start: f64,
    pub(crate) leverage: HashMap<String, i64>,
    pub(crate) positions: Vec<Value>,
    pub(crate) orders: Vec<Value>,
    pub(crate) trades: Vec<Value>,
    #[serde(flatten)]
    pub(crate) extra: serde_json::Map<String, Value>,
}

const TRAINING_START: f64 = 100_000.0;

fn default_leverage() -> HashMap<String, i64> {
    ["BTCUSDT", "ETHUSDT", "SOLUSDT"].into_iter().map(|symbol| (symbol.to_string(), 20)).collect()
}

impl TrainingAccount {
    /// Whether it differs from a new account in anything but when it was made.
    fn is_used(&self) -> bool {
        self.run != 1
            || self.wallet != TRAINING_START
            || self.start != TRAINING_START
            || !self.positions.is_empty()
            || !self.orders.is_empty()
            || !self.trades.is_empty()
            || !self.extra.is_empty()
            || self.leverage != default_leverage()
    }
}

impl Default for TrainingAccount {
    fn default() -> Self {
        Self {
            run: 1,
            wallet: TRAINING_START,
            started_at: now_ms(),
            start: TRAINING_START,
            leverage: default_leverage(),
            positions: Vec::new(),
            orders: Vec::new(),
            trades: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn alloc_id(s: &mut StoreData) -> i64 {
    let id = s.next_id.max(1);
    s.next_id = id + 1;
    id
}

/// Companion backup path (`muara-store.json.bak`).
pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

/// Quarantine path for a corrupt store file (`muara-store.json.corrupt-<unix>`).
pub(crate) fn corrupt_path(path: &Path, unix_secs: u64) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".corrupt-{unix_secs}"));
    PathBuf::from(os)
}

fn unique_corrupt_path(path: &Path, unix_secs: u64) -> PathBuf {
    let candidate = corrupt_path(path, unix_secs);
    if !candidate.exists() {
        return candidate;
    }
    for n in 1u64.. {
        let mut os = path.as_os_str().to_os_string();
        os.push(format!(".corrupt-{unix_secs}-{n}"));
        let p = PathBuf::from(os);
        if !p.exists() {
            return p;
        }
    }
    candidate
}

/// What a store file looked like when this process last wrote it: its length and
/// modification time. A file that still looks so is the one written, and needs
/// no reading to be kept as the backup.
type Fingerprint = (u64, SystemTime);

fn fingerprint(meta: &std::fs::Metadata) -> Option<Fingerprint> {
    Some((meta.len(), meta.modified().ok()?))
}

/// How often, and how patiently, the store file is brought up to date.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FlushPolicy {
    /// The least time from one save starting to the next: a flash disk is not
    /// written for every click.
    pub(crate) interval: Duration,
    /// The wait after a save fails, doubled by each failure that follows.
    pub(crate) retry_first: Duration,
    pub(crate) retry_max: Duration,
}

impl Default for FlushPolicy {
    fn default() -> Self {
        Self { interval: Duration::from_secs(1), retry_first: Duration::from_secs(1), retry_max: Duration::from_secs(30) }
    }
}

/// What the handle and its flusher task share.
struct Shared {
    path: PathBuf,
    policy: FlushPolicy,
    /// Held for the whole of a save, so two never run together.
    write_lock: Arc<Mutex<()>>,
    /// The main file as this process last wrote it; `None` after a failed write.
    written: std::sync::Mutex<Option<Fingerprint>>,
    /// Saves that reached disk.
    writes: AtomicU64,
    /// Commits kept in memory, counted; `saved` is how many of them the file holds.
    changed: AtomicU64,
    saved: AtomicU64,
    /// Commits asked for, kept or not: tests tell a request that never committed.
    #[cfg(test)]
    attempts: AtomicU64,
    /// The last save failed, and the data waits in memory for the next.
    failing: AtomicBool,
    /// Rung by a commit, for the flusher.
    wake: Notify,
    /// The flusher task is running.
    started: AtomicBool,
    /// The handle is gone, so the flusher ends.
    closed: AtomicBool,
}

/// Crash-safe handle for keeping the JSON store on disk.
///
/// A commit changes the store in memory and returns; one task writes the file at
/// most once per `FlushPolicy::interval`, and `flush` writes it now (at shutdown).
/// A route answered after its commit, so a save that fails later does not take
/// back what was answered: the data stays in memory, the task tries again with
/// a growing wait, and `is_failing` says so (`/api/health`).
pub(crate) struct StoreFile {
    shared: Arc<Shared>,
}

impl Drop for StoreFile {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }
}

impl StoreFile {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self::with_policy(path, FlushPolicy::default())
    }

    pub(crate) fn with_policy(path: PathBuf, policy: FlushPolicy) -> Self {
        Self {
            shared: Arc::new(Shared {
                path,
                policy,
                write_lock: Arc::new(Mutex::new(())),
                written: std::sync::Mutex::new(None),
                writes: AtomicU64::new(0),
                changed: AtomicU64::new(0),
                saved: AtomicU64::new(0),
                #[cfg(test)]
                attempts: AtomicU64::new(0),
                failing: AtomicBool::new(false),
                wake: Notify::new(),
                started: AtomicBool::new(false),
                closed: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.shared.path
    }

    /// Take the write lock as a save in progress would.
    #[cfg(test)]
    pub(crate) async fn hold_for_test(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.shared.write_lock).lock_owned().await
    }

    /// How many saves have reached disk: a change that changed nothing is not one,
    /// and many changes within an interval are one.
    #[cfg(test)]
    pub(crate) fn writes(&self) -> u64 {
        self.shared.writes.load(Ordering::SeqCst)
    }

    /// How many commits were asked for, kept or not.
    #[cfg(test)]
    pub(crate) fn commit_attempts(&self) -> u64 {
        self.shared.attempts.load(Ordering::SeqCst)
    }

    /// Whether the last save failed and what was changed since waits in memory.
    pub(crate) fn is_failing(&self) -> bool {
        self.shared.failing.load(Ordering::SeqCst)
    }

    /// Whether a commit is kept in memory that the file does not hold yet.
    #[cfg(test)]
    pub(crate) fn has_unsaved(&self) -> bool {
        self.shared.changed.load(Ordering::SeqCst) != self.shared.saved.load(Ordering::SeqCst)
    }

    /// Change `owner`'s data and keep it, for the file to follow.
    ///
    /// `change` may touch `owner`'s entries and the ids it takes, and nothing else:
    /// the check for a change that changed nothing looks at no more, so what it
    /// wrote under another owner would be neither saved nor noticed. A server-side
    /// writer that touches data of an owner other than the one it commits for, a
    /// watcher marking the state of an alert, uses `commit_any` instead. Debug builds
    /// check this on every `commit`.
    ///
    /// `change` returning `Err` keeps nothing and undoes what it did. A change that
    /// left the owner's data as it was is not kept at all. What a load would refuse
    /// (a value nested too deep) is refused here, as `CommitError::Save`, where it
    /// can still be undone and answered. The store is locked for the change alone;
    /// no disk is touched, so nothing here waits on one.
    pub(crate) async fn commit<T, E>(
        &self,
        store: &Arc<Mutex<StoreData>>,
        owner: &str,
        change: impl FnOnce(&mut StoreData) -> Result<T, E>,
    ) -> Result<T, CommitError<E>> {
        self.commit_scoped(store, owner, change, false).await
    }

    /// `commit` for a server-side writer (an alert watcher marking the state of an
    /// alert, say) whose `change` may write under another owner than `owner`.
    ///
    /// A commit cannot tell, in a release build, that what it wrote lay outside
    /// `owner`'s entries, and would skip it as "nothing changed": never saved. This one
    /// is not asked to tell. `Ok` always counts as a change and the file follows, so the
    /// writer calls it only when it did change something, and not on a tick that found
    /// nothing to do (that would be one save a second for nothing).
    ///
    /// `change` returning `Err` undoes what it did to `owner` alone: it must have
    /// written nothing elsewhere by then. The bytes the store takes are counted for
    /// `owner`'s entries only; the next save counts the whole.
    pub(crate) async fn commit_any<T, E>(
        &self,
        store: &Arc<Mutex<StoreData>>,
        owner: &str,
        change: impl FnOnce(&mut StoreData) -> Result<T, E>,
    ) -> Result<T, CommitError<E>> {
        self.commit_scoped(store, owner, change, true).await
    }

    async fn commit_scoped<T, E>(
        &self,
        store: &Arc<Mutex<StoreData>>,
        owner: &str,
        change: impl FnOnce(&mut StoreData) -> Result<T, E>,
        anywhere: bool,
    ) -> Result<T, CommitError<E>> {
        #[cfg(test)]
        self.shared.attempts.fetch_add(1, Ordering::SeqCst);
        let mut guard = store.lock().await;
        let before = guard.owner_data(owner);
        #[cfg(debug_assertions)]
        let others = guard.others_digest(owner);
        let (next_id, hint) = (guard.next_id, guard.bytes_hint);
        let out = match change(&mut guard) {
            Ok(out) => out,
            Err(refused) => {
                guard.restore_owner(owner, before);
                return Err(CommitError::Refused(refused));
            }
        };
        guard.prune_empty_owners();
        #[cfg(debug_assertions)]
        debug_assert!(
            anywhere || others == guard.others_digest(owner),
            "a commit for owner {owner:?} changed what another owner holds: commit under that owner, or use commit_any"
        );
        if !anywhere && guard.next_id == next_id && guard.owner_is(owner, &before) {
            return Ok(out);
        }
        if guard.owner_too_deep(owner) {
            guard.restore_owner(owner, before);
            return Err(CommitError::Save(io::Error::new(io::ErrorKind::InvalidData, "a value nests deeper than the store can read back")));
        }
        // What the file will weigh, until a save counts it.
        let after = guard.owner_bytes(owner);
        guard.bytes_hint = (hint + after).saturating_sub(before.bytes(owner));
        self.shared.changed.fetch_add(1, Ordering::SeqCst);
        drop(guard);
        if !self.shared.started.swap(true, Ordering::SeqCst) {
            tokio::spawn(keep_saved(Arc::clone(&self.shared), Arc::clone(store)));
        }
        self.shared.wake.notify_one();
        Ok(out)
    }

    /// Write what the file does not hold yet, now. Nothing to write is not a write.
    pub(crate) async fn flush(&self, store: &Arc<Mutex<StoreData>>) -> io::Result<()> {
        save_now(&self.shared, store, |_| Ok(())).await
    }

    /// `flush`, with a hook between the temp file and the rename for tests.
    #[cfg(test)]
    async fn flush_with_hook<H>(&self, store: &Arc<Mutex<StoreData>>, before_rename: H) -> io::Result<()>
    where
        H: FnOnce(&Path) -> io::Result<()> + Send + 'static,
    {
        save_now(&self.shared, store, before_rename).await
    }

    /// Save the store as it stands, even if nothing changed since the last save.
    #[cfg(test)]
    async fn persist(&self, store: &Arc<Mutex<StoreData>>) -> io::Result<()> {
        self.shared.changed.fetch_add(1, Ordering::SeqCst);
        self.flush(store).await
    }
}

/// One save of the store, if it has changed since the last. Holds `write_lock`
/// from before the store is read until the file is renamed, inside the
/// `spawn_blocking` task, which serializes the store once, there: so even if the
/// caller's future is dropped mid-write no later save can race ahead of it, and
/// no copy of the store is made. A save that fails keeps the data where it is.
async fn save_now<H>(shared: &Arc<Shared>, store: &Arc<Mutex<StoreData>>, before_rename: H) -> io::Result<()>
where
    H: FnOnce(&Path) -> io::Result<()> + Send + 'static,
{
    let write_guard = Arc::clone(&shared.write_lock).lock_owned().await;
    if shared.changed.load(Ordering::SeqCst) == shared.saved.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut guard = Arc::clone(store).lock_owned().await;
    // Commits count themselves with the store locked, so this is what the file will hold.
    let upto = shared.changed.load(Ordering::SeqCst);
    let trusted = *shared.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let shared = Arc::clone(shared);
    tokio::task::spawn_blocking(move || {
        let _write_guard = write_guard;
        let saved = serialize_store(&guard).and_then(|bytes| {
            guard.bytes_hint = bytes.len();
            // Readers have waited long enough; the disk is slow, not the store.
            drop(guard);
            persist_bytes_trusting(&shared.path, &bytes, trusted, before_rename)
        });
        match saved {
            Ok(fresh) => {
                *shared.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = fresh;
                shared.saved.store(upto, Ordering::SeqCst);
                shared.writes.fetch_add(1, Ordering::SeqCst);
                shared.failing.store(false, Ordering::SeqCst);
                Ok(())
            }
            Err(e) => {
                *shared.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                shared.failing.store(true, Ordering::SeqCst);
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| io::Error::other(format!("store save task failed: {e}")))?
}

/// The flusher: saves when something changed, no oftener than the policy's
/// interval, and after a failure waits longer each time. Runs until the handle is dropped.
async fn keep_saved(shared: Arc<Shared>, store: Arc<Mutex<StoreData>>) {
    let policy = shared.policy;
    let mut last_start: Option<Instant> = None;
    let mut wait_after_failure = policy.retry_first;
    let mut reported = false;
    loop {
        if shared.closed.load(Ordering::SeqCst) {
            return;
        }
        if shared.changed.load(Ordering::SeqCst) == shared.saved.load(Ordering::SeqCst) {
            shared.wake.notified().await;
            continue;
        }
        if let Some(started) = last_start {
            let rest = policy.interval.saturating_sub(started.elapsed());
            if !rest.is_zero() {
                tokio::time::sleep(rest).await;
            }
        }
        last_start = Some(Instant::now());
        match save_now(&shared, &store, |_| Ok(())).await {
            Ok(()) => {
                wait_after_failure = policy.retry_first;
                reported = false;
            }
            Err(e) => {
                let path = shared.path.display();
                tracing::error!(path = %path, error = %e, retry_in = ?wait_after_failure, "failed to save the store; the data stays in memory and the save is tried again");
                if !reported {
                    eprintln!("failed to save the store {path}: {e}; keeping it in memory and trying again");
                    reported = true;
                }
                tokio::time::sleep(wait_after_failure).await;
                wait_after_failure = (wait_after_failure * 2).min(policy.retry_max);
            }
        }
    }
}

/// Why a `commit` did not happen.
pub(crate) enum CommitError<E> {
    /// The change itself declined; nothing was kept.
    Refused(E),
    /// The change could not be kept as a store that loads; it was undone.
    Save(io::Error),
}

/// A notice about the store's safety: to the log, and to stderr, which is where
/// a supervisor keeps errors.
fn alarm(message: std::fmt::Arguments<'_>) {
    tracing::error!("{message}");
    eprintln!("{message}");
}

/// Delete stale temp files left behind by a crashed persist in `store_path`'s directory.
/// Matches both `<name>.*.tmp` and `.<name>.*.tmp` (including `.bak.*.tmp` variants).
pub(crate) fn sweep_stale_tmps(store_path: &Path) -> usize {
    let dir = store_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = store_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("muara-store.json");
    let prefix = format!("{name}.");
    let dot_prefix = format!(".{name}.");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(s) = fname.to_str() else { continue };
        if s.ends_with(".tmp") && (s.starts_with(&prefix) || s.starts_with(&dot_prefix)) {
            if entry.file_type().map_or(false, |t| t.is_file()) {
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => {
                        removed += 1;
                        tracing::info!(path = %entry.path().display(), "removed stale store temp file");
                    }
                    Err(e) => {
                        tracing::warn!(path = %entry.path().display(), error = %e, "failed to remove stale store temp file");
                    }
                }
            }
        }
    }
    removed
}

fn path_present(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!("cannot inspect store {}: {e}", path.display()),
        )),
    }
}

/// Load `path`, falling back to `legacy` only when neither `path` nor its `.bak` exists.
/// On success, sweeps stale `*.tmp` files left by previous crashed writes in `path`'s directory.
pub(crate) fn load_store_with_legacy(path: &Path, legacy: &Path) -> io::Result<StoreData> {
    let data = if path_present(path)? || path_present(&backup_path(path))? {
        load_store(path)?
    } else if path_present(legacy)? || path_present(&backup_path(legacy))? {
        load_store(legacy)?
    } else {
        StoreData::new()
    };
    sweep_stale_tmps(path);
    Ok(data)
}

/// Load the store from `path`.
///
/// - Only a JSON **parse** error enters recovery. Any read I/O error other than
///   `NotFound` (e.g. permission denied, share lock, directory at path) returns
///   `Err` so startup refuses to overwrite an unreadable good store.
/// - If `path` fails to parse and `path.bak` is valid, copies the corrupt main
///   bytes to `path.corrupt-<unix>` before returning the `.bak` data.
/// - If both fail to parse (or `.bak` is missing), moves the corrupt file(s)
///   aside as `<file>.corrupt-<unix>`, logs loudly, and returns an empty store.
/// - If quarantining (moving or copying aside) a corrupt file fails, returns
///   `Err` so startup refuses to overwrite unquarantined data.
pub(crate) fn load_store(path: &Path) -> io::Result<StoreData> {
    load_store_at(path, now_unix_secs())
}

enum ReadStoreError {
    NotFound,
    Io(io::Error),
    Parse {
        error: serde_json::Error,
        raw: Vec<u8>,
    },
}

fn load_store_at(path: &Path, unix_secs: u64) -> io::Result<StoreData> {
    load_store_at_with_ops(path, unix_secs, quarantine_corrupt, copy_corrupt_aside)
}

fn load_store_at_with_ops<FM, FC>(
    path: &Path,
    unix_secs: u64,
    mut move_corrupt: FM,
    mut copy_corrupt: FC,
) -> io::Result<StoreData>
where
    FM: FnMut(&Path, u64) -> io::Result<PathBuf>,
    FC: FnMut(&Path, &[u8], u64) -> io::Result<PathBuf>,
{
    let bak = backup_path(path);

    match read_and_parse(path) {
        Ok(data) => return Ok(data),
        Err(ReadStoreError::Io(e)) => {
            alarm(format_args!("REFUSING TO START: store file {} exists but cannot be read: {e}", path.display()));
            return Err(io::Error::new(
                e.kind(),
                format!("cannot read store {}: {e}", path.display()),
            ));
        }
        Err(ReadStoreError::Parse { error: main_err, raw: main_raw }) => {
            alarm(format_args!(
                "store file {} failed to parse; attempting backup recovery: {main_err}",
                path.display()
            ));
            match read_and_parse(&bak) {
                Ok(data) => {
                    // Preserve the corrupt main bytes BEFORE returning `.bak` data so the
                    // first save cannot destroy them.
                    copy_corrupt(path, &main_raw, unix_secs)?;
                    alarm(format_args!(
                        "recovered store from backup {} after main store {} failed to parse",
                        bak.display(),
                        path.display()
                    ));
                    return Ok(data);
                }
                Err(ReadStoreError::Io(bak_err)) => {
                    alarm(format_args!(
                        "REFUSING TO START: main store failed to parse and backup {} cannot be read: {bak_err}",
                        bak.display()
                    ));
                    return Err(io::Error::new(
                        bak_err.kind(),
                        format!("cannot read store backup {}: {bak_err}", bak.display()),
                    ));
                }
                Err(ReadStoreError::Parse { error: bak_err, .. }) => {
                    alarm(format_args!("store backup {} also failed to parse: {bak_err}", bak.display()));
                    move_corrupt(path, unix_secs)?;
                    move_corrupt(&bak, unix_secs)?;
                    return Ok(StoreData::new());
                }
                Err(ReadStoreError::NotFound) => {
                    move_corrupt(path, unix_secs)?;
                    return Ok(StoreData::new());
                }
            }
        }
        Err(ReadStoreError::NotFound) => {}
    }

    // Main store does not exist; check `.bak`.
    match read_and_parse(&bak) {
        Ok(data) => {
            alarm(format_args!(
                "main store {} missing; recovered store from backup {}",
                path.display(),
                bak.display()
            ));
            Ok(data)
        }
        Err(ReadStoreError::NotFound) => Ok(StoreData::new()),
        Err(ReadStoreError::Io(bak_err)) => {
            alarm(format_args!(
                "REFUSING TO START: main store missing and backup {} cannot be read: {bak_err}",
                bak.display()
            ));
            Err(io::Error::new(
                bak_err.kind(),
                format!("cannot read store backup {}: {bak_err}", bak.display()),
            ))
        }
        Err(ReadStoreError::Parse { error: bak_err, .. }) => {
            alarm(format_args!("main store missing and backup {} failed to parse: {bak_err}", bak.display()));
            move_corrupt(&bak, unix_secs)?;
            Ok(StoreData::new())
        }
    }
}

fn read_and_parse(path: &Path) -> Result<StoreData, ReadStoreError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ReadStoreError::NotFound),
        Err(e) => return Err(ReadStoreError::Io(e)),
    };
    let mut data: StoreData = match serde_json::from_slice(&bytes) {
        Ok(d) => d,
        Err(error) => return Err(ReadStoreError::Parse { error, raw: bytes }),
    };
    if data.next_id <= 0 {
        data.next_id = 1;
    }
    data.bytes_hint = bytes.len();
    Ok(data)
}

fn copy_corrupt_aside(path: &Path, raw: &[u8], unix_secs: u64) -> io::Result<PathBuf> {
    let dest = unique_corrupt_path(path, unix_secs);
    write_and_sync(&dest, raw).map_err(|e| {
        alarm(format_args!(
            "FAILED TO COPY CORRUPT STORE ASIDE {} -> {} — refusing to start to avoid losing bad file: {e}",
            path.display(),
            dest.display()
        ));
        io::Error::new(
            e.kind(),
            format!("failed to copy corrupt store {} to {}: {e}", path.display(), dest.display()),
        )
    })?;
    if let Some(dir) = dest.parent() {
        sync_parent_dir(dir);
    }
    alarm(format_args!(
        "CORRUPT STORE COPIED ASIDE {} -> {} — preserving bad file before recovering from backup",
        path.display(),
        dest.display()
    ));
    Ok(dest)
}

fn quarantine_corrupt(path: &Path, unix_secs: u64) -> io::Result<PathBuf> {
    let dest = unique_corrupt_path(path, unix_secs);
    std::fs::rename(path, &dest).map_err(|e| {
        alarm(format_args!(
            "FAILED TO MOVE CORRUPT STORE ASIDE {} -> {} — refusing to start to avoid overwriting bad file: {e}",
            path.display(),
            dest.display()
        ));
        io::Error::new(
            e.kind(),
            format!("failed to quarantine corrupt store {} to {}: {e}", path.display(), dest.display()),
        )
    })?;
    if let Some(dir) = path.parent() {
        sync_parent_dir(dir);
    }
    alarm(format_args!(
        "CORRUPT STORE MOVED ASIDE {} -> {} — starting with empty store to preserve bad file",
        path.display(),
        dest.display()
    ));
    Ok(dest)
}

#[cfg(test)]
pub(crate) fn persist_store_sync(path: &Path, data: &StoreData) -> io::Result<()> {
    persist_store_with_hook(path, data, |_| Ok(()))
}

/// Save `data` over the store and over its `.bak` too, for taking something out
/// of both: one save alone keeps the old store as the backup.
pub(crate) fn rewrite_store_and_backup(path: &Path, data: &StoreData) -> io::Result<()> {
    persist_store_with_hook(path, data, |_| Ok(()))?;
    persist_store_with_hook(path, data, |_| Ok(()))
}

/// The store as the file holds it. Written compact: indentation would let a
/// small, deeply nested request grow into many times its size on disk and in memory.
fn serialize_store(data: &StoreData) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(data.bytes_hint + data.bytes_hint / 16 + 4096);
    serde_json::to_writer(&mut bytes, data)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("serialize store: {e}")))?;
    Ok(bytes)
}

fn persist_store_with_hook<F>(path: &Path, data: &StoreData, before_rename: F) -> io::Result<()>
where
    F: FnOnce(&Path) -> io::Result<()>,
{
    let bytes = serialize_store(data)?;
    persist_bytes_with_hook(path, &bytes, before_rename)
}

fn persist_bytes_with_hook<F>(path: &Path, bytes: &[u8], before_rename: F) -> io::Result<()>
where
    F: FnOnce(&Path) -> io::Result<()>,
{
    persist_bytes_trusting(path, bytes, None, before_rename).map(drop)
}

/// JSON read and dropped as it goes: nothing is built from it, yet it is walked
/// as a typed read walks it, so it fails where a load would, on a text nested
/// past `serde_json`'s depth limit. (`IgnoredAny` skips values without counting
/// depth, so it would pass what a load then refuses.)
struct Walked;

impl<'de> Deserialize<'de> for Walked {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Walk;
        impl<'de> serde::de::Visitor<'de> for Walk {
            type Value = Walked;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_str<E>(self, _: &str) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_none<E>(self) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_unit<E>(self) -> Result<Walked, E> {
                Ok(Walked)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Walked, A::Error> {
                while seq.next_element::<Walked>()?.is_some() {}
                Ok(Walked)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Walked, A::Error> {
                while map.next_entry::<Walked, Walked>()?.is_some() {}
                Ok(Walked)
            }
        }
        deserializer.deserialize_any(Walk)
    }
}

/// Whether `bytes` read as one JSON document that a load would take to the end.
fn bytes_are_json(bytes: &[u8]) -> Result<(), serde_json::Error> {
    serde_json::from_slice::<Walked>(bytes).map(drop)
}

/// Whether the file at `path` is one JSON document, read as a stream: a store of
/// any size takes a buffer's worth of memory.
fn file_is_json(path: &Path) -> io::Result<bool> {
    let file = std::fs::File::open(path)?;
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::with_capacity(64 * 1024, file));
    match Walked::deserialize(&mut reader).and_then(|_| reader.end()) {
        Ok(()) => Ok(true),
        Err(e) if e.classify() == serde_json::error::Category::Io => Err(e.into()),
        Err(_) => Ok(false),
    }
}

/// Write `bytes` as the store, keeping what it replaces as `.bak`. `trusted` is
/// what the file looked like when this process last wrote it: a file that still
/// looks so is copied as the backup unread; any other is read as a stream first,
/// so a corrupt main file never replaces a good backup. Says what the new file looks like.
fn persist_bytes_trusting<F>(path: &Path, bytes: &[u8], trusted: Option<Fingerprint>, before_rename: F) -> io::Result<Option<Fingerprint>>
where
    F: FnOnce(&Path) -> io::Result<()>,
{
    // 0. Validate before touching disk so we can never write a store file that
    //    fails to load (e.g. exceeding serde_json's depth limit). The text is only
    //    read, not built into a store: it was written from one.
    if let Err(e) = bytes_are_json(bytes) {
        tracing::error!(
            path = %path.display(),
            error = %e,
            "REFUSING TO PERSIST STORE: serialized store failed round-trip parse check; keeping old store and .bak untouched"
        );
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("serialized store failed round-trip parse check: {e}"),
        ));
    }

    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;

    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("muara-store.json");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));

    // 1. Write new store to a temp file in the same directory, flush + fsync.
    write_and_sync(&tmp, bytes)?;

    // 2. Preserve the previous good main file as `<name>.bak` atomically,
    //    without ever clobbering a good `.bak` with corrupt bytes.
    //    If the existing main file cannot be read (non-NotFound I/O error) or
    //    the `.bak` write/rename fails, abort and keep the old file intact.
    match std::fs::metadata(path) {
        Ok(meta) => {
            let good = if trusted.is_some() && trusted == fingerprint(&meta) {
                Ok(true)
            } else {
                file_is_json(path)
            };
            match good {
                Ok(true) => {
                    let bak = backup_path(path);
                    let bak_seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
                    let bak_tmp = dir.join(format!(".{name}.bak.{}.{bak_seq}.tmp", std::process::id()));
                    let copied = std::fs::copy(path, &bak_tmp).and_then(|_| std::fs::OpenOptions::new().write(true).open(&bak_tmp)?.sync_all());
                    if let Err(e) = copied {
                        let _ = std::fs::remove_file(&bak_tmp);
                        let _ = std::fs::remove_file(&tmp);
                        return Err(e);
                    }
                    if let Err(e) = std::fs::rename(&bak_tmp, &bak) {
                        let _ = std::fs::remove_file(&bak_tmp);
                        let _ = std::fs::remove_file(&tmp);
                        return Err(e);
                    }
                    sync_parent_dir(dir);
                }
                Ok(false) => {
                    tracing::warn!(
                        path = %path.display(),
                        "skipping backup update because existing store file is not valid JSON"
                    );
                }
                Err(e) => {
                    tracing::error!(
                        path = %path.display(),
                        error = %e,
                        "aborting store persist: existing store file could not be read for backup"
                    );
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::error!(
                path = %path.display(),
                error = %e,
                "aborting store persist: existing store file could not be read for backup"
            );
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }

    // 3. Test hook / interruption point between temp write and final rename.
    if let Err(e) = before_rename(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    // 4. Atomically replace the main store file with the fsynced temp file.
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent_dir(dir);
    Ok(std::fs::metadata(path).ok().and_then(|meta| fingerprint(&meta)))
}

fn write_and_sync(tmp: &Path, bytes: &[u8]) -> io::Result<()> {
    let res = (|| -> io::Result<()> {
        let mut file = std::fs::File::create(tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    res
}

fn sync_parent_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    fn tmp_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("muara-store-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn nested_arrays(depth: usize) -> Value {
        let mut v = json!(1);
        for _ in 0..depth {
            v = Value::Array(vec![v]);
        }
        v
    }

    fn sample_store(ws_name: &str, drawing_id: i64) -> StoreData {
        let mut s = StoreData::new();
        s.next_id = drawing_id + 1;
        s.workspaces.entry("owner-1".into()).or_default().insert(
            "ws-1".into(),
            StoredWorkspace {
                name: ws_name.into(),
                doc: json!({ "layout": "2x2" }),
                version: 1,
                updated_at: 1_700_000_000_000,
                ..Default::default()
            },
        );
        s.drawings.entry("owner-1".into()).or_default().push(json!({
            "id": drawing_id,
            "market": "BTCUSDT",
            "tool": "hline",
            "price": 90000.0
        }));
        s
    }

    #[test]
    fn persist_keeps_previous_good_version_as_bak() {
        let dir = tmp_dir("bak");
        let path = dir.join("muara-store.json");
        let bak = backup_path(&path);

        let v1 = sample_store("Alpha", 10);
        persist_store_sync(&path, &v1).unwrap();
        assert!(path.exists());
        assert!(!bak.exists(), "first write has no previous file to back up");

        let v2 = sample_store("Beta", 20);
        persist_store_sync(&path, &v2).unwrap();
        assert!(bak.exists(), "second write preserves previous good file as .bak");

        let loaded_main = load_store(&path).unwrap();
        assert_eq!(loaded_main.workspaces["owner-1"]["ws-1"].name, "Beta");
        assert_eq!(loaded_main.next_id, 21);

        let loaded_bak: StoreData = serde_json::from_slice(&std::fs::read(&bak).unwrap()).unwrap();
        assert_eq!(loaded_bak.workspaces["owner-1"]["ws-1"].name, "Alpha");
        assert_eq!(loaded_bak.next_id, 11);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_main_with_good_bak_loads_bak_data() {
        let dir = tmp_dir("recover-bak");
        let path = dir.join("muara-store.json");

        let v1 = sample_store("ImportantWorkspace", 42);
        let v2 = sample_store("NewerWorkspace", 43);
        persist_store_sync(&path, &v1).unwrap();
        persist_store_sync(&path, &v2).unwrap();

        // Simulate a truncated / half-written main store file.
        let raw = std::fs::read(&path).unwrap();
        let truncated = raw[..raw.len() / 3].to_vec();
        std::fs::write(&path, &truncated).unwrap();

        let ts = 1_760_000_001u64;
        let recovered = load_store_at(&path, ts).unwrap();
        assert_eq!(recovered.workspaces["owner-1"]["ws-1"].name, "ImportantWorkspace");
        assert_eq!(recovered.drawings["owner-1"].len(), 1);
        assert_eq!(recovered.drawings["owner-1"][0]["id"], json!(42));

        // Corrupt main bytes must have been copied aside BEFORE returning `.bak` data.
        let copied = corrupt_path(&path, ts);
        assert!(copied.exists(), "corrupt main must be copied to .corrupt-<unix>");
        assert_eq!(std::fs::read(&copied).unwrap(), truncated);

        // Next persist must not clobber the valid .bak with the truncated main bytes,
        // and must leave the preserved .corrupt-<unix> file intact.
        let mut v3 = recovered.clone();
        v3.workspaces.get_mut("owner-1").unwrap().get_mut("ws-1").unwrap().name = "SavedAfterRecovery".into();
        persist_store_sync(&path, &v3).unwrap();

        let bak_after: StoreData = serde_json::from_slice(&std::fs::read(backup_path(&path)).unwrap()).unwrap();
        assert_eq!(bak_after.workspaces["owner-1"]["ws-1"].name, "ImportantWorkspace");
        assert_eq!(load_store(&path).unwrap().workspaces["owner-1"]["ws-1"].name, "SavedAfterRecovery");
        assert_eq!(std::fs::read(&copied).unwrap(), truncated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_main_with_good_bak_preserves_corrupt_bytes_across_first_save() {
        let dir = tmp_dir("corrupt-main-good-bak");
        let path = dir.join("muara-store.json");

        let v1 = sample_store("GoodBackup", 11);
        let v2 = sample_store("BeforeCrash", 12);
        persist_store_sync(&path, &v1).unwrap();
        persist_store_sync(&path, &v2).unwrap();

        let corrupt_bytes = b"{\"next_id\": 999, \"alerts\": {\"victim\": [{\"id\": 1, BROKEN";
        std::fs::write(&path, corrupt_bytes).unwrap();

        let ts = 1_760_000_555u64;
        let recovered = load_store_at(&path, ts).unwrap();
        assert_eq!(recovered.workspaces["owner-1"]["ws-1"].name, "GoodBackup");

        let preserved = corrupt_path(&path, ts);
        assert!(preserved.exists(), "corrupt main must be preserved before returning .bak");
        assert_eq!(std::fs::read(&preserved).unwrap(), corrupt_bytes);

        // First save after recovery must NOT destroy the preserved corrupt copy.
        let v3 = sample_store("AfterRecovery", 13);
        persist_store_sync(&path, &v3).unwrap();
        assert_eq!(std::fs::read(&preserved).unwrap(), corrupt_bytes);
        assert_eq!(load_store(&path).unwrap().workspaces["owner-1"]["ws-1"].name, "AfterRecovery");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn both_main_and_bak_corrupt_moves_bad_file_aside_and_does_not_overwrite() {
        let dir = tmp_dir("both-bad");
        let path = dir.join("muara-store.json");
        let bak = backup_path(&path);

        let corrupt_main_bytes = b"{\"next_id\": 99, \"workspaces\": {\"owner\": TRUNCATED";
        let corrupt_bak_bytes = b"{not valid json at all";
        std::fs::write(&path, corrupt_main_bytes).unwrap();
        std::fs::write(&bak, corrupt_bak_bytes).unwrap();

        let ts = 1_750_000_123u64;
        let loaded = load_store_at(&path, ts).unwrap();
        assert_eq!(loaded.next_id, 1);
        assert!(loaded.workspaces.is_empty());

        // Main corrupt file must be moved aside with the exact .corrupt-<unix> suffix.
        let moved_main = corrupt_path(&path, ts);
        assert!(moved_main.exists(), "corrupt main file must be kept aside");
        assert_eq!(std::fs::read(&moved_main).unwrap(), corrupt_main_bytes);
        assert!(!path.exists(), "original corrupt path was moved aside");

        // Subsequent persist writes the new store without overwriting the quarantined corrupt file.
        let fresh = sample_store("FreshAfterIncident", 5);
        persist_store_sync(&path, &fresh).unwrap();
        assert_eq!(std::fs::read(&moved_main).unwrap(), corrupt_main_bytes);
        assert_eq!(load_store(&path).unwrap().workspaces["owner-1"]["ws-1"].name, "FreshAfterIncident");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_rejects_unparseable_deep_store_and_leaves_main_and_bak_untouched() {
        let dir = tmp_dir("deep-persist-guard");
        let path = dir.join("muara-store.json");
        let bak = backup_path(&path);

        let v1 = sample_store("OldBak", 1);
        let v2 = sample_store("CurrentMain", 2);
        persist_store_sync(&path, &v1).unwrap();
        persist_store_sync(&path, &v2).unwrap();
        let main_before = std::fs::read(&path).unwrap();
        let bak_before = std::fs::read(&bak).unwrap();

        // Construct an in-memory store with 126 nested arrays inside an alert
        // (wraps past serde_json's 128 recursion limit when serialized inside StoreData).
        let mut poison = v2.clone();
        poison.alerts.entry("attacker".into()).or_default().push(json!({
            "id": 99,
            "deep": nested_arrays(126)
        }));

        let err = persist_store_sync(&path, &poison).expect_err("deep unparseable store must fail round-trip check");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), main_before, "existing main must remain untouched");
        assert_eq!(std::fs::read(&bak).unwrap(), bak_before, "existing .bak must remain untouched");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_refuses_to_start_when_main_has_read_error() {
        let dir = tmp_dir("read-err-main");
        let path = dir.join("muara-store.json");
        let bak = backup_path(&path);

        // Simulate a main store path that exists but cannot be read by placing a directory there.
        std::fs::create_dir(&path).unwrap();
        // Even with a valid `.bak`, a read error on main must NOT enter parse-recovery or move main aside.
        let good_bak = sample_store("BakData", 777);
        std::fs::write(&bak, serde_json::to_vec_pretty(&good_bak).unwrap()).unwrap();

        let ts = 1_760_000_200u64;
        let err = load_store_at(&path, ts).expect_err("read error on main must refuse to start");
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
        assert!(path.is_dir(), "unreadable main path must NOT be moved aside or deleted");
        assert!(!corrupt_path(&path, ts).exists(), "no .corrupt file may be created for a read error");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_refuses_to_start_when_quarantine_fails() {
        let dir = tmp_dir("quarantine-fail");
        let path = dir.join("muara-store.json");
        let corrupt_bytes = b"{not valid json";
        std::fs::write(&path, corrupt_bytes).unwrap();

        // 1. Corrupt main + no .bak + move quarantine fails -> must refuse to start.
        let err = load_store_at_with_ops(
            &path,
            1_760_000_300,
            |_p, _ts| Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected rename failure")),
            copy_corrupt_aside,
        )
        .expect_err("failed quarantine move must refuse to start");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&path).unwrap(), corrupt_bytes);

        // 2. Corrupt main + good .bak + copy quarantine fails -> must refuse to start.
        let bak = backup_path(&path);
        std::fs::write(&bak, serde_json::to_vec_pretty(&sample_store("GoodBak", 10)).unwrap()).unwrap();
        let err2 = load_store_at_with_ops(
            &path,
            1_760_000_301,
            quarantine_corrupt,
            |_p, _raw, _ts| Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected copy failure")),
        )
        .expect_err("failed quarantine copy must refuse to start");
        assert_eq!(err2.kind(), io::ErrorKind::PermissionDenied);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_aborts_without_renaming_when_backup_read_or_copy_fails() {
        // Case A: existing main path exists but cannot be read (directory at main path).
        let dir_a = tmp_dir("persist-bak-read-fail");
        let path_a = dir_a.join("muara-store.json");
        std::fs::create_dir(&path_a).unwrap();
        let err_a = persist_store_sync(&path_a, &sample_store("NewData", 1))
            .expect_err("persist must abort when existing main cannot be read for backup");
        assert_ne!(err_a.kind(), io::ErrorKind::NotFound);
        assert!(path_a.is_dir());
        assert!(!backup_path(&path_a).exists());
        let _ = std::fs::remove_dir_all(&dir_a);

        // Case B: existing main is good, but `.bak` path is a non-empty directory so backup rename fails.
        let dir_b = tmp_dir("persist-bak-copy-fail");
        let path_b = dir_b.join("muara-store.json");
        let bak_b = backup_path(&path_b);
        let v1 = sample_store("OriginalGood777", 777);
        persist_store_sync(&path_b, &v1).unwrap();
        let v1_bytes = std::fs::read(&path_b).unwrap();

        std::fs::create_dir(&bak_b).unwrap();
        std::fs::write(bak_b.join("blocker"), b"x").unwrap();

        let err_b = persist_store_sync(&path_b, &sample_store("OverwriteAttempt", 1))
            .expect_err("persist must fail and not rename when backup copy fails");
        assert_ne!(err_b.kind(), io::ErrorKind::NotFound);
        // Original good main file must remain completely untouched.
        assert_eq!(std::fs::read(&path_b).unwrap(), v1_bytes);
        let stray_tmps: Vec<_> = std::fs::read_dir(&dir_b)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(stray_tmps.is_empty(), "temp files must be cleaned up when backup copy fails");
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn persist_interrupted_between_temp_write_and_rename_leaves_old_store_intact() {
        let dir = tmp_dir("interrupted");
        let path = dir.join("muara-store.json");

        let v1 = sample_store("SafeV1", 7);
        persist_store_sync(&path, &v1).unwrap();

        let v2 = sample_store("InterruptedV2", 8);
        let v2_bytes = serde_json::to_vec_pretty(&v2).unwrap();

        let mut saw_temp = false;
        let err = persist_bytes_with_hook(&path, &v2_bytes, |tmp| {
            saw_temp = tmp.exists() && std::fs::read(tmp).unwrap() == v2_bytes;
            Err(io::Error::new(io::ErrorKind::Interrupted, "simulated crash before rename"))
        });

        assert!(err.is_err(), "interrupted persist must return error");
        assert!(saw_temp, "temp file must be fully written before rename hook runs");

        // Old store on disk must still be completely intact as V1.
        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.workspaces["owner-1"]["ws-1"].name, "SafeV1");
        assert_eq!(loaded.drawings["owner-1"][0]["id"], json!(7));

        // No stray temp files left behind after clean abort.
        let stray_tmps: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(stray_tmps.is_empty(), "temp file must be cleaned up on failure");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dropped_persist_future_keeps_write_lock_until_blocking_write_finishes() {
        let dir = tmp_dir("dropped-future-lock");
        let path = dir.join("muara-store.json");
        let store_file = Arc::new(StoreFile::new(path.clone()));
        let store = Arc::new(Mutex::new(sample_store("OlderV1", 10)));

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        // Start V1 persist and pause it inside spawn_blocking right before rename.
        let sf1 = Arc::clone(&store_file);
        let st1 = Arc::clone(&store);
        let task1 = tokio::spawn(async move {
            let hook = move |_tmp: &Path| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(())
            };
            sf1.shared.changed.fetch_add(1, Ordering::SeqCst);
            sf1.flush_with_hook(&st1, hook).await.is_ok()
        });

        // Wait until V1 is inside the blocking rename section, then drop/abort its future!
        entered_rx.await.unwrap();
        task1.abort();
        let _ = task1.await;

        // Mutate store to newer V2 and start a second persist.
        *store.lock().await = sample_store("NewerV2", 20);
        let sf2 = Arc::clone(&store_file);
        let st2 = Arc::clone(&store);
        let mut task2 = tokio::spawn(async move { sf2.persist(&st2).await });

        // Because the owned write lock moved into spawn_blocking, V2 MUST still be waiting for V1.
        let raced = tokio::time::timeout(Duration::from_millis(120), &mut task2).await;
        assert!(
            raced.is_err(),
            "second persist must wait for the dropped future's blocking write to finish"
        );

        // Now let V1 finish its rename, then V2 must run AFTER V1 and end up on disk.
        release_tx.send(()).unwrap();
        task2.await.unwrap().unwrap();

        let on_disk = load_store(&path).unwrap();
        assert_eq!(on_disk.workspaces["owner-1"]["ws-1"].name, "NewerV2");
        assert_eq!(on_disk.next_id, 21);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn concurrent_persists_are_serialized_and_preserve_latest_state() {
        let dir = tmp_dir("concurrent");
        let path = dir.join("muara-store.json");
        let store_file = Arc::new(StoreFile::new(path.clone()));
        let store = Arc::new(Mutex::new(StoreData::new()));

        let mut handles = Vec::new();
        for i in 1..=20i64 {
            let sf = Arc::clone(&store_file);
            let st = Arc::clone(&store);
            handles.push(tokio::spawn(async move {
                {
                    let mut guard = st.lock().await;
                    guard.next_id = guard.next_id.max(i + 1);
                    guard
                        .drawings
                        .entry("owner".into())
                        .or_default()
                        .push(json!({ "id": i }));
                }
                sf.persist(&st).await.unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.drawings["owner"].len(), 20);
        assert_eq!(loaded.next_id, 21);
        assert!(backup_path(&path).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_sweeps_stale_store_tmp_files_and_keeps_unrelated_files() {
        let dir = tmp_dir("sweep-tmps");
        let path = dir.join("muara-store.json");
        let legacy = dir.join("tradoor-store.json");

        persist_store_sync(&path, &sample_store("Live", 1)).unwrap();
        persist_store_sync(&path, &sample_store("Live2", 2)).unwrap();

        let stale1 = dir.join("muara-store.json.1234.1.tmp");
        let stale2 = dir.join(".muara-store.json.1234.2.tmp");
        let stale3 = dir.join(".muara-store.json.bak.1234.3.tmp");
        let unrelated_tmp = dir.join("other-file.tmp");
        let corrupt_keep = dir.join("muara-store.json.corrupt-1700000000");
        for f in [&stale1, &stale2, &stale3, &unrelated_tmp, &corrupt_keep] {
            std::fs::write(f, b"temp").unwrap();
        }

        let loaded = load_store_with_legacy(&path, &legacy).unwrap();
        assert_eq!(loaded.workspaces["owner-1"]["ws-1"].name, "Live2");

        assert!(!stale1.exists(), "muara-store.json.*.tmp must be swept on startup");
        assert!(!stale2.exists(), ".muara-store.json.*.tmp must be swept on startup");
        assert!(!stale3.exists(), ".muara-store.json.bak.*.tmp must be swept on startup");
        assert!(path.exists(), "main store must remain");
        assert!(backup_path(&path).exists(), ".bak must remain");
        assert!(corrupt_keep.exists(), ".corrupt-* must remain");
        assert!(unrelated_tmp.exists(), "unrelated .tmp files must not be deleted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_serde_defaults_missing_fields_and_preserves_unknown_top_level_fields() {
        let dir = tmp_dir("serde-compat");
        let path = dir.join("muara-store.json");

        // Old/partial JSON missing most fields + future unknown top-level & nested fields.
        let raw = json!({
            "next_id": 42,
            "workspaces": {
                "owner-1": {
                    "ws-1": {
                        "name": "PartialWs",
                        "future_ws_flag": true
                    }
                }
            },
            "training": {
                "owner-1": {
                    "run": 3
                }
            },
            "future_section": { "enabled": true, "version": 9 },
            "schema_tag": "v2-preview"
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.next_id, 42);
        assert_eq!(loaded.workspaces["owner-1"]["ws-1"].name, "PartialWs");
        assert_eq!(loaded.workspaces["owner-1"]["ws-1"].version, 0);
        assert_eq!(loaded.training["owner-1"].run, 3);
        assert!(loaded.alerts.is_empty());
        assert_eq!(loaded.extra.get("schema_tag"), Some(&json!("v2-preview")));

        // Saving and reloading must preserve the unknown top-level fields.
        persist_store_sync(&path, &loaded).unwrap();
        let disk_val: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(disk_val["future_section"], json!({ "enabled": true, "version": 9 }));
        assert_eq!(disk_val["schema_tag"], json!("v2-preview"));
        assert_eq!(disk_val["workspaces"]["owner-1"]["ws-1"]["future_ws_flag"], json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_main_with_good_bak_loads_bak() {
        let dir = tmp_dir("missing-main-good-bak");
        let path = dir.join("muara-store.json");
        let bak = backup_path(&path);

        let v1 = sample_store("FromBakOnly", 55);
        std::fs::write(&bak, serde_json::to_vec_pretty(&v1).unwrap()).unwrap();
        assert!(!path.exists());

        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.workspaces["owner-1"]["ws-1"].name, "FromBakOnly");
        assert_eq!(loaded.next_id, 56);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_byte_main_recovers_from_bak_or_quarantines() {
        // Case A: 0-byte main + good .bak -> recovers .bak and preserves 0-byte main as .corrupt-<unix>.
        let dir_a = tmp_dir("zero-byte-with-bak");
        let path_a = dir_a.join("muara-store.json");
        let bak_a = backup_path(&path_a);
        std::fs::write(&path_a, b"").unwrap();
        std::fs::write(&bak_a, serde_json::to_vec_pretty(&sample_store("RecoveredFromBak", 33)).unwrap()).unwrap();

        let ts_a = 1_760_000_600u64;
        let loaded_a = load_store_at(&path_a, ts_a).unwrap();
        assert_eq!(loaded_a.workspaces["owner-1"]["ws-1"].name, "RecoveredFromBak");
        assert!(corrupt_path(&path_a, ts_a).exists());
        assert_eq!(std::fs::read(corrupt_path(&path_a, ts_a)).unwrap(), b"");
        let _ = std::fs::remove_dir_all(&dir_a);

        // Case B: 0-byte main + no .bak -> quarantines 0-byte main and returns empty store.
        let dir_b = tmp_dir("zero-byte-no-bak");
        let path_b = dir_b.join("muara-store.json");
        std::fs::write(&path_b, b"").unwrap();

        let ts_b = 1_760_000_601u64;
        let loaded_b = load_store_at(&path_b, ts_b).unwrap();
        assert_eq!(loaded_b.next_id, 1);
        assert!(loaded_b.workspaces.is_empty());
        assert!(!path_b.exists());
        assert!(corrupt_path(&path_b, ts_b).exists());
        assert_eq!(std::fs::read(corrupt_path(&path_b, ts_b)).unwrap(), b"");
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn legacy_migration_loads_tradoor_store_only_when_muara_store_absent() {
        let dir = tmp_dir("legacy-migration");
        let path = dir.join("muara-store.json");
        let legacy = dir.join("tradoor-store.json");

        let legacy_data = sample_store("LegacyWorkspace", 88);
        std::fs::write(&legacy, serde_json::to_vec_pretty(&legacy_data).unwrap()).unwrap();

        // When muara-store.json and its .bak do not exist, legacy tradoor-store.json is loaded.
        let migrated = load_store_with_legacy(&path, &legacy).unwrap();
        assert_eq!(migrated.workspaces["owner-1"]["ws-1"].name, "LegacyWorkspace");
        assert_eq!(migrated.next_id, 89);

        // Once muara-store.json exists, it takes precedence over tradoor-store.json.
        persist_store_sync(&path, &sample_store("NewMuara", 100)).unwrap();
        let current = load_store_with_legacy(&path, &legacy).unwrap();
        assert_eq!(current.workspaces["owner-1"]["ws-1"].name, "NewMuara");

        // Even if muara-store.json is removed while muara-store.json.bak exists, .bak wins over legacy.
        persist_store_sync(&path, &sample_store("NewMuara2", 101)).unwrap();
        std::fs::remove_file(&path).unwrap();
        let from_bak = load_store_with_legacy(&path, &legacy).unwrap();
        assert_eq!(from_bak.workspaces["owner-1"]["ws-1"].name, "NewMuara");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_exceeds_depth_enforces_exact_32_level_boundary() {
        assert!(!json_exceeds_depth(&json!(42), MAX_JSON_DEPTH));
        assert!(!json_exceeds_depth(&nested_arrays(MAX_JSON_DEPTH), MAX_JSON_DEPTH));
        assert!(json_exceeds_depth(&nested_arrays(MAX_JSON_DEPTH + 1), MAX_JSON_DEPTH));
        assert!(json_exceeds_depth(&json!({ "x": nested_arrays(MAX_JSON_DEPTH) }), MAX_JSON_DEPTH));
        assert!(json_exceeds_depth(&json!({ "x": nested_arrays(125) }), MAX_JSON_DEPTH));
    }

    // ---- what a save holds in memory ----

    mod counting {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        thread_local! {
            static LIVE: Cell<isize> = const { Cell::new(0) };
            static PEAK: Cell<isize> = const { Cell::new(0) };
        }

        /// The system allocator, counting per thread what is held and the most it was.
        pub(super) struct Counting;

        fn bump(by: isize) {
            let _ = LIVE.try_with(|live| {
                let now = live.get() + by;
                live.set(now);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
            });
        }

        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                let ptr = unsafe { System.alloc(layout) };
                if !ptr.is_null() {
                    bump(layout.size() as isize);
                }
                ptr
            }

            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                let ptr = unsafe { System.alloc_zeroed(layout) };
                if !ptr.is_null() {
                    bump(layout.size() as isize);
                }
                ptr
            }

            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                unsafe { System.dealloc(ptr, layout) };
                bump(-(layout.size() as isize));
            }

            unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
                let moved = unsafe { System.realloc(ptr, layout, new_size) };
                if !moved.is_null() {
                    bump(new_size as isize - layout.size() as isize);
                }
                moved
            }
        }

        /// The most `work` held on this thread beyond what it held when it began.
        pub(super) fn peak_of<T>(work: impl FnOnce() -> T) -> (T, usize) {
            let base = LIVE.with(Cell::get);
            PEAK.with(|peak| peak.set(base));
            let out = work();
            (out, (PEAK.with(Cell::get) - base).max(0) as usize)
        }
    }

    #[global_allocator]
    static COUNTING: counting::Counting = counting::Counting;

    /// About 5 MB of small alerts: little JSON, a lot more once it is a tree.
    fn dense_store() -> StoreData {
        let mut s = StoreData::new();
        for owner in 0..20 {
            let alerts = (0..3_000)
                .map(|i| json!({ "id": i, "market": "bybit-perp:BTCUSDT", "condition": "crossing_up", "price": 1.5 + i as f64, "active": true, "message": null }))
                .collect();
            s.alerts.insert(format!("owner-{owner}"), alerts);
        }
        s.recount_bytes();
        s
    }

    #[test]
    fn a_save_holds_about_one_copy_of_the_store_not_four() {
        let dir = tmp_dir("peak");
        let path = dir.join("muara-store.json");
        let data = dense_store();
        let size = data.bytes_hint;
        assert!(size > 4 * 1024 * 1024, "{size}");
        persist_store_sync(&path, &data).unwrap();

        // Saving over a store already there: it is backed up too.
        let ((), peak) = counting::peak_of(|| persist_store_sync(&path, &data).unwrap());
        assert!(peak < size * 5 / 2, "a save held {peak} bytes for a store of {size}");
        assert_eq!(std::fs::read(backup_path(&path)).unwrap(), std::fs::read(&path).unwrap());

        // What reading the store into a tree, as a save used to twice, holds: the check this one passes is not slack.
        let bytes = std::fs::read(&path).unwrap();
        let (tree, parsed) = counting::peak_of(|| serde_json::from_slice::<StoreData>(&bytes).unwrap());
        assert_eq!(tree.alerts.len(), 20);
        assert!(parsed > size * 5 / 2, "a tree of the store is only {parsed} bytes for {size}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_load_would_refuse_is_refused_before_it_is_written() {
        assert!(bytes_are_json(br#"{"a":[1,2,{"b":null}],"c":"d"}"#).is_ok());
        assert!(bytes_are_json(b"{\"a\": [1,").is_err());
        assert!(bytes_are_json(b"[1] x").is_err());
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        assert!(bytes_are_json(deep.as_bytes()).is_err(), "deeper than a load reads");
        assert!(serde_json::from_slice::<StoreData>(format!("{{\"alerts\":{{\"a\":[{deep}]}}}}").as_bytes()).is_err());
    }

    #[tokio::test]
    async fn the_backup_is_the_file_it_replaced_and_the_size_is_what_was_written() {
        let dir = tmp_dir("bak-copy");
        let path = dir.join("muara-store.json");
        let file = StoreFile::new(path.clone());
        let store = Arc::new(Mutex::new(StoreData::new()));
        let favourite = |name: &'static str| move |s: &mut StoreData| {
            s.favourites.entry("owner".into()).or_default().push(name.into());
            Ok::<(), ()>(())
        };
        file.commit(&store, "owner", favourite("A")).await.ok().unwrap();
        file.flush(&store).await.unwrap();
        let first = std::fs::read(&path).unwrap();
        assert_eq!(store.lock().await.bytes_hint, first.len());
        file.commit(&store, "owner", favourite("B")).await.ok().unwrap();
        file.flush(&store).await.unwrap();
        assert_eq!(std::fs::read(backup_path(&path)).unwrap(), first, "kept as it was, not rebuilt");
        let second = std::fs::read(&path).unwrap();
        assert_eq!(store.lock().await.bytes_hint, second.len());
        assert_eq!(load_store(&path).unwrap().bytes_hint, second.len(), "and a load counts the file");

        // A file changed from outside is not copied over the good backup unread.
        std::fs::write(&path, b"{ half a store").unwrap();
        file.commit(&store, "owner", favourite("C")).await.ok().unwrap();
        file.flush(&store).await.unwrap();
        assert_eq!(std::fs::read(backup_path(&path)).unwrap(), first, "the good backup stands");

        // A save that fails keeps the data: it was answered, and the next save has it.
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, b"a file where the directory was").unwrap();
        file.commit(&store, "owner", favourite("D")).await.ok().unwrap();
        assert!(file.flush(&store).await.is_err());
        assert!(file.is_failing() && file.has_unsaved());
        assert_eq!(store.lock().await.favourites["owner"], ["A", "B", "C", "D"], "nothing answered is taken back");
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        file.flush(&store).await.unwrap();
        assert!(!file.is_failing() && !file.has_unsaved());
        assert_eq!(load_store(&path).unwrap().favourites["owner"], ["A", "B", "C", "D"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_change_that_changes_nothing_is_not_saved() {
        let dir = tmp_dir("no-op");
        let path = dir.join("muara-store.json");
        let file = StoreFile::new(path.clone());
        let store = Arc::new(Mutex::new(sample_store("Alpha", 10)));
        let nothing = |_: &mut StoreData| Ok::<(), ()>(());
        file.commit(&store, "owner-1", nothing).await.ok().unwrap();
        file.flush(&store).await.unwrap();
        assert!(!path.exists() && file.writes() == 0, "nothing to save, nothing written");
        file.commit(&store, "owner-1", |s| {
            s.drawings.get_mut("owner-1").unwrap()[0]["price"] = json!(91000.0);
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        file.flush(&store).await.unwrap();
        assert_eq!(file.writes(), 1);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        // Putting back what is there, deleting what is not, and a refused change.
        file.commit(&store, "owner-1", |s| {
            s.drawings.get_mut("owner-1").unwrap()[0]["price"] = json!(91000.0);
            if let Some(list) = s.favourites.get_mut("owner-1") {
                list.retain(|k| k != "none");
            }
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        assert!(file.commit(&store, "owner-1", |_| Err::<(), _>(())).await.is_err());
        file.flush(&store).await.unwrap();
        assert_eq!(file.writes(), 1);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), modified, "the file was not rewritten");
        // An owner brought and taken out again leaves nothing to save either.
        file.commit(&store, "visitor", |s| {
            s.favourites.entry("visitor".into()).or_default();
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        assert!(!store.lock().await.has_owner("visitor"));
        file.flush(&store).await.unwrap();
        assert_eq!(file.writes(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- saves follow commits, no oftener than once an interval ----

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..300 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}");
    }

    fn drawing(n: i64) -> impl FnOnce(&mut StoreData) -> Result<(), ()> {
        move |s| {
            s.drawings.entry("owner".into()).or_default().push(json!({ "id": n }));
            Ok(())
        }
    }

    #[tokio::test]
    async fn fifty_changes_within_a_second_are_at_most_two_writes() {
        let dir = tmp_dir("debounce");
        let path = dir.join("muara-store.json");
        let file = StoreFile::new(path.clone());
        let store = Arc::new(Mutex::new(StoreData::new()));
        for n in 0..50 {
            file.commit(&store, "owner", drawing(n)).await.ok().unwrap();
        }
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!file.has_unsaved(), "what was changed reached the file");
        assert!(file.writes() >= 1 && file.writes() <= 2, "{} writes", file.writes());
        assert_eq!(load_store(&path).unwrap().drawings["owner"].len(), 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_shutdown_saves_what_is_still_waiting() {
        let dir = tmp_dir("shutdown-flush");
        let path = dir.join("muara-store.json");
        let policy = FlushPolicy { interval: Duration::from_secs(3600), ..FlushPolicy::default() };
        let file = StoreFile::with_policy(path.clone(), policy);
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "owner", drawing(1)).await.ok().unwrap();
        until("the first save", || file.writes() == 1).await;
        file.commit(&store, "owner", drawing(2)).await.ok().unwrap();
        file.commit(&store, "owner", drawing(3)).await.ok().unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(file.has_unsaved());
        assert_eq!(load_store(&path).unwrap().drawings["owner"].len(), 1, "within the interval the file waits");

        file.flush(&store).await.unwrap();
        assert!(!file.has_unsaved());
        assert_eq!(load_store(&path).unwrap().drawings["owner"].len(), 3);
        let writes = file.writes();
        file.flush(&store).await.unwrap();
        assert_eq!(file.writes(), writes, "nothing waiting, nothing written");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_failing_disk_keeps_the_data_and_tries_again() {
        let dir = tmp_dir("failing-disk");
        let path = dir.join("muara-store.json");
        std::fs::create_dir(&path).unwrap();
        let policy = FlushPolicy { interval: Duration::from_millis(10), retry_first: Duration::from_millis(20), retry_max: Duration::from_millis(40) };
        let file = StoreFile::with_policy(path.clone(), policy);
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "owner", drawing(1)).await.ok().unwrap();
        until("the failure is seen", || file.is_failing()).await;
        assert_eq!(store.lock().await.drawings["owner"].len(), 1, "an answered change is not taken back");
        file.commit(&store, "owner", drawing(2)).await.ok().unwrap();
        assert!(file.has_unsaved() && file.is_failing());

        std::fs::remove_dir(&path).unwrap();
        until("the retry", || !file.is_failing() && !file.has_unsaved()).await;
        assert_eq!(load_store(&path).unwrap().drawings["owner"].len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_value_a_load_would_refuse_is_refused_at_the_commit_and_undone() {
        let dir = tmp_dir("too-deep");
        let file = StoreFile::new(dir.join("muara-store.json"));
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "owner", drawing(1)).await.ok().unwrap();
        let deep = nested_arrays(110);
        let refused = file
            .commit(&store, "owner", |s| {
                s.next_id += 1;
                s.drawings.get_mut("owner").unwrap().push(deep.clone());
                Ok::<(), ()>(())
            })
            .await;
        assert!(matches!(refused, Err(CommitError::Save(e)) if e.kind() == io::ErrorKind::InvalidData));
        assert_eq!(store.lock().await.drawings["owner"].len(), 1, "undone");
        file.flush(&store).await.unwrap();
        assert!(load_store(&dir.join("muara-store.json")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "changed what another owner holds")]
    async fn a_commit_that_touches_another_owner_is_caught() {
        let dir = tmp_dir("other-owner");
        let file = StoreFile::new(dir.join("muara-store.json"));
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "other", |s| {
            s.drawings.entry("other".into()).or_default().push(json!({ "id": 1 }));
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        // The change names one owner and writes under another: skipped as a no-op and never saved.
        let _ = file
            .commit(&store, "mine", |s| {
                s.drawings.get_mut("other").unwrap()[0]["state"] = json!({ "seen": true });
                Ok::<(), ()>(())
            })
            .await;
    }

    #[tokio::test]
    async fn a_server_side_write_under_another_owner_is_saved() {
        let dir = tmp_dir("commit-any");
        let path = dir.join("muara-store.json");
        let file = StoreFile::new(path.clone());
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "other", |s| {
            s.alerts.entry("other".into()).or_default().push(json!({ "id": 1, "active": true }));
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        file.flush(&store).await.unwrap();
        let writes = file.writes();
        // A watcher marks the state of `other`'s alert, committing under its own key.
        file.commit_any(&store, "watcher", |s| {
            s.alerts.get_mut("other").unwrap()[0]["state"] = json!({ "seen": true });
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        assert!(file.has_unsaved(), "counted as a change though `watcher` holds nothing");
        file.flush(&store).await.unwrap();
        assert_eq!(file.writes(), writes + 1);
        assert_eq!(load_store(&path).unwrap().alerts["other"][0]["state"], json!({ "seen": true }));
        // A refused change keeps nothing.
        let refused = file.commit_any(&store, "watcher", |_| Err::<(), _>("no")).await;
        assert!(matches!(refused, Err(CommitError::Refused("no"))));
        assert!(!file.has_unsaved());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_note_of_when_an_owner_was_seen_goes_with_their_data() {
        let dir = tmp_dir("last-seen");
        let file = StoreFile::new(dir.join("muara-store.json"));
        let store = Arc::new(Mutex::new(StoreData::new()));
        file.commit(&store, "owner", drawing(1)).await.ok().unwrap();
        file.commit(&store, "owner", |s| {
            s.last_seen.insert("owner".into(), 1_700_000_000_000);
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        file.flush(&store).await.unwrap();
        assert_eq!(load_store(&dir.join("muara-store.json")).unwrap().last_seen["owner"], 1_700_000_000_000, "a note alone is a change");
        // The owner's last entry goes, and the note with it.
        file.commit(&store, "owner", |s| {
            s.drawings.remove("owner");
            Ok::<(), ()>(())
        })
        .await
        .ok()
        .unwrap();
        assert!(store.lock().await.last_seen.is_empty());
        assert!(!store.lock().await.has_owner("owner"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
