//! What the server records, for which pairs and for how long: the admin's
//! config (`data/rec/config.json`), the files a pair keeps on disk, the nightly
//! pruning, and the streams attached to a ticked pair. The contract with the web
//! is `docs/recorder-api.md`; the bytes on disk are `muara_codec::recfile`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use muara_core::time::{civil_from_days, days_from_civil, DAY};
use muara_codec::recfile::Kind;

/// How long a pair's files are kept. Anything older is deleted by the janitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Retention {
    #[serde(rename = "1d")]
    OneDay,
    #[serde(rename = "1w")]
    OneWeek,
    #[serde(rename = "2w")]
    TwoWeeks,
    #[serde(rename = "1m")]
    OneMonth,
}

impl Retention {
    pub fn days(self) -> i64 {
        match self {
            Retention::OneDay => 1,
            Retention::OneWeek => 7,
            Retention::TwoWeeks => 14,
            Retention::OneMonth => 30,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Retention::OneDay => "1d",
            Retention::OneWeek => "1w",
            Retention::TwoWeeks => "2w",
            Retention::OneMonth => "1m",
        }
    }
}

impl Default for Retention {
    fn default() -> Self {
        Retention::OneWeek
    }
}

/// The three kinds as the admin's config names them (`book`, `trades`, `orders`),
/// one for one with `muara_codec::recfile::Kind`, which is not ours to give serde to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordKind {
    Book,
    Trades,
    Orders,
}

impl RecordKind {
    pub fn kind(self) -> Kind {
        match self {
            RecordKind::Book => Kind::Book,
            RecordKind::Trades => Kind::Trades,
            RecordKind::Orders => Kind::Orders,
        }
    }
}

/// Optional per-kind retention overrides (`book`, `trades`, `orders`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindRetention {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<Retention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trades: Option<Retention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orders: Option<Retention>,
}

impl KindRetention {
    pub fn is_empty(&self) -> bool {
        self.book.is_none() && self.trades.is_none() && self.orders.is_none()
    }

    pub fn get(&self, kind: Kind) -> Option<Retention> {
        match kind {
            Kind::Book => self.book,
            Kind::Trades => self.trades,
            Kind::Orders => self.orders,
        }
    }
}

/// One pair the admin ticked: which kinds, which book venue, the bubble floor and
/// the retention that overrides the default (overall or per kind).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairConfig {
    pub venue: String,
    pub symbol: String,
    #[serde(default)]
    pub kinds: Vec<RecordKind>,
    /// `binance` or `bybit`: whose book is recorded when `book` is ticked.
    #[serde(default, rename = "bookVenue", skip_serializing_if = "Option::is_none")]
    pub book_venue: Option<String>,
    /// Dollars a taker order must pass to become a bubble.
    #[serde(default = "default_floor")]
    pub floor: f64,
    /// Unset: the config's own retention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<Retention>,
    /// Optional per-kind retention overrides (`book`, `trades`, `orders`).
    #[serde(default, rename = "kindRetention", skip_serializing_if = "KindRetention::is_empty")]
    pub kind_retention: KindRetention,
}

fn default_floor() -> f64 {
    10_000.0
}

impl PairConfig {
    /// `data/rec/<venue>/<SYMBOL>` — the folder holding this pair's kinds.
    pub fn folder(&self) -> String {
        format!("{}/{}", self.venue, self.symbol.to_uppercase())
    }

    pub fn key(&self) -> String {
        self.folder()
    }

    pub fn book_venue(&self) -> &str {
        self.book_venue.as_deref().unwrap_or(&self.venue)
    }

    pub fn records(&self, kind: Kind) -> bool {
        self.kinds.iter().any(|k| k.kind() == kind)
    }

    /// Whether two configs run the exact same live streams (ignoring retention).
    pub fn same_stream(&self, other: &PairConfig) -> bool {
        self.kinds == other.kinds
            && self.book_venue() == other.book_venue()
            && self.floor.to_bits() == other.floor.to_bits()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub pairs: Vec<PairConfig>,
    #[serde(default)]
    pub retention: Retention,
    /// Optional global per-kind retention overrides.
    #[serde(default, rename = "kindRetention", skip_serializing_if = "KindRetention::is_empty")]
    pub kind_retention: KindRetention,
}

impl Default for Config {
    fn default() -> Self {
        Config { pairs: Vec::new(), retention: Retention::default(), kind_retention: KindRetention::default() }
    }
}

impl Config {
    /// What a pair is kept for at the pair level: its own choice, else the config's.
    pub fn retention_of(&self, pair: &PairConfig) -> Retention {
        pair.retention.unwrap_or(self.retention)
    }

    /// Global retention for `kind` (used for unlisted/removed pair folders and
    /// as fallback when a pair has no override).
    pub fn global_retention_for(&self, kind: Kind) -> Retention {
        self.kind_retention.get(kind).unwrap_or(self.retention)
    }

    /// Effective retention for `(pair, kind)`:
    /// pair+kind override → pair override → global+kind override → global default.
    pub fn retention_for(&self, pair: &PairConfig, kind: Kind) -> Retention {
        pair.kind_retention
            .get(kind)
            .or(pair.retention)
            .or_else(|| self.kind_retention.get(kind))
            .unwrap_or(self.retention)
    }

    /// What is wrong with this config, in plain words, or none.
    pub fn complains(&self) -> Option<String> {
        let mut keys = BTreeMap::new();
        for pair in &self.pairs {
            if pair.venue.is_empty() || !pair.venue.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Some(format!("a pair's venue must be a venue id, not {:?}", pair.venue));
            }
            let symbol = pair.symbol.to_uppercase();
            if symbol.is_empty()
                || symbol.starts_with('.')
                || symbol.contains("..")
                || !symbol.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                return Some(format!("a pair's symbol must be a market id, not {:?}", pair.symbol));
            }
            let key = format!("{}:{symbol}", pair.venue);
            if keys.insert(key.clone(), ()).is_some() {
                return Some(format!("{key} is listed twice"));
            }
            if pair.kinds.iter().any(|k| !matches!(*k, RecordKind::Book)) && !recordable_venue(&pair.venue) {
                return Some(format!("{key}: trades and bubbles can be recorded from binance or bybit, not {}", pair.venue));
            }
            if pair.kinds.contains(&RecordKind::Book) && !recordable_venue(pair.book_venue()) {
                return Some(format!("{key}: the book can be recorded from binance or bybit, not {}", pair.book_venue()));
            }
            if !pair.floor.is_finite() || pair.floor < 0.0 {
                return Some(format!("{key}: the bubble floor must be dollars, not {}", pair.floor));
            }
        }
        if self.pairs.len() > 32 {
            return Some("at most 32 pairs can be recorded".to_string());
        }
        None
    }
}

/// The venues whose trades and book this build can record: Binance's and Bybit's
/// public streams, spot and perpetuals, named as the catalogue names them.
pub fn recordable_venue(venue: &str) -> bool {
    matches!(venue, "binance-spot" | "binance-perp" | "bybit-spot" | "bybit-perp")
}

/// A day file's name: `2026-12-12`.
pub fn day_name(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The day a file name stands for.
pub(crate) fn parse_day(name: &str) -> Option<i64> {
    let mut it = name.split('-');
    let y = it.next()?.parse::<i64>().ok()?;
    let m = it.next()?.parse::<i64>().ok()?;
    let d = it.next()?.parse::<i64>().ok()?;
    if it.next().is_some() || !(1..=12).contains(&m) {
        return None;
    }
    Some(days_from_civil(y, m as i64 as u32, d as u32))
}

/// Whether a day is past a retention of `days` on `today`: the oldest kept day is
/// `today - days + 1`, and today itself never goes.
pub fn too_old(day: i64, today: i64, days: i64) -> bool {
    day < today && day < today - days + 1
}

/// Every `<venue>/<SYMBOL>` folder present under `data/rec`, sorted by `venue/SYMBOL`.
fn disk_pair_folders(root: &Path) -> Vec<(String, String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(venues) = std::fs::read_dir(root) else { return out };
    for venue_entry in venues.flatten() {
        let Ok(ft) = venue_entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let Some(venue) = venue_entry.file_name().to_str().map(str::to_string) else { continue };
        if venue.starts_with('.') {
            continue;
        }
        let Ok(symbols) = std::fs::read_dir(venue_entry.path()) else { continue };
        for sym_entry in symbols.flatten() {
            let Ok(ft) = sym_entry.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            let Some(symbol) = sym_entry.file_name().to_str().map(str::to_string) else { continue };
            if symbol.starts_with('.') {
                continue;
            }
            out.push((venue.clone(), symbol.to_uppercase(), sym_entry.path()));
        }
    }
    out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    out
}

/// Usage of one pair folder: total bytes, file count, newest mtime, and bytes per kind.
fn dir_usage(dir: &Path) -> (u64, u32, Option<i64>, BTreeMap<&'static str, u64>) {
    let mut bytes = 0u64;
    let mut files = 0u32;
    let mut newest: Option<i64> = None;
    let mut kind_bytes = BTreeMap::new();
    for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
        let kfiles = kind_files(&dir.join(kind.name()));
        let kbytes: u64 = kfiles.iter().map(|(_, _, sz)| *sz).sum();
        bytes += kbytes;
        files += kfiles.len() as u32;
        for (path, _, _) in &kfiles {
            if let Some(at) = written_at(path) {
                newest = Some(newest.map_or(at, |cur| cur.max(at)));
            }
        }
        kind_bytes.insert(kind.name(), kbytes);
    }
    (bytes, files, newest, kind_bytes)
}

/// Bytes in `dir` that would be pruned on `today` under `retention_for_kind`.
fn dir_bytes_over(dir: &Path, retention_for_kind: impl Fn(Kind) -> Retention, today: i64) -> u64 {
    let mut total = 0u64;
    for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
        let days = retention_for_kind(kind).days();
        for (_, day, size) in kind_files(&dir.join(kind.name())) {
            if too_old(day, today, days) {
                total += size;
            }
        }
    }
    total
}

/// Every `.tdc.gz` in one kind's folder, with its day and size.
fn kind_files(dir: &Path) -> Vec<(PathBuf, i64, u64)> {
    let mut out = Vec::new();
    let Ok(files) = std::fs::read_dir(dir) else { return out };
    for file in files.flatten() {
        let path = file.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
        // `<day>`, or an old-format day moved aside: `<day>.v1`.
        let Some(stem) = name.strip_suffix(".tdc.gz") else { continue };
        let (date, tag) = stem.split_once('.').map_or((stem, None), |(date, tag)| (date, Some(tag)));
        if tag.is_some_and(|tag| !tag.starts_with("v1")) {
            continue;
        }
        let Some(day) = parse_day(date) else { continue };
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        out.push((path, day, size));
    }
    out
}

/// The millisecond a file was last written, from its mtime.
fn written_at(path: &Path) -> Option<i64> {
    let time = std::fs::metadata(path).ok()?.modified().ok()?;
    time.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// One pair's recording, while it runs: the config it was started with, its stop
/// signal, its task and the time it last wrote. A changed config (kinds, book
/// venue, floor) restarts it.
pub struct Running {
    pair: PairConfig,
    stop: tokio::sync::watch::Sender<bool>,
    task: JoinHandle<()>,
    last_write: Arc<AtomicI64>,
}

impl Running {
    /// Tell the pair's streams to flush and exit, and abort them if they stall.
    async fn stop(self) {
        let _ = self.stop.send(true);
        let mut task = self.task;
        if tokio::time::timeout(std::time::Duration::from_secs(5), &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
}

/// Minimum free bytes required on the volume holding `data/rec` before
/// recording pauses, even when `used < cap`.
pub const FREE_SPACE_FLOOR: u64 = 512 * 1024 * 1024;

/// The recorder: the admin's config, the files on disk, and the streams for the
/// pairs ticked in it.
pub struct Recorder {
    /// The server's data directory; recordings live in `<data>/rec`.
    data: PathBuf,
    config: RwLock<Config>,
    running: Mutex<HashMap<String, Running>>,
    /// Serializes `reconcile` and `stop_all` so concurrent saves never overlap
    /// writers for the same pair and shutdown waits for in-flight stops.
    /// `status()` never takes this lock.
    reconciling: Mutex<()>,
    /// Above this many bytes for the whole of `data/rec`, recording pauses.
    cap: u64,
    /// Below this many free bytes on the volume, recording pauses.
    free_floor: AtomicU64,
    /// Running estimate of bytes under `data/rec`, incremented on every flush
    /// and re-synced from disk on every prune.
    used_bytes: AtomicU64,
    paused: AtomicBool,
    /// The `Doh` the streams resolve through, set once at boot.
    doh: OnceDoh,
    /// Catalogue price decimals keyed by `<venue>:<SYMBOL>`.
    decimals: std::sync::RwLock<HashMap<String, u8>>,
    /// Why `config.json` is there but not usable. While set, nothing is recorded
    /// and nothing is pruned: the defaults could delete what the admin keeps.
    config_error: std::sync::Mutex<Option<String>>,
    /// Records dropped per `venue/SYMBOL` because they could not be written.
    dropped: std::sync::Mutex<HashMap<String, u64>>,
    /// Last active stream error per `(venue/SYMBOL, stream_kind)` (`"trades"` or `"book"`).
    stream_errors: std::sync::Mutex<HashMap<(String, &'static str), String>>,
    /// Raised at shutdown: no stream starts any more.
    closing: AtomicBool,
    #[cfg(test)]
    free_override: std::sync::Mutex<Option<u64>>,
    #[cfg(test)]
    test_hooks: std::sync::Mutex<Option<crate::recorder_engine::TestHooks>>,
}

/// The `Doh` a stream dials through, filled at boot before any pair starts.
#[derive(Default)]
pub struct OnceDoh(std::sync::OnceLock<Arc<crate::dns::Doh>>);

impl OnceDoh {
    pub fn set(&self, doh: Arc<crate::dns::Doh>) {
        let _ = self.0.set(doh);
    }

    fn get(&self) -> Option<Arc<crate::dns::Doh>> {
        self.0.get().cloned()
    }
}

impl Recorder {
    /// Load `data/rec/config.json`, or start with nothing ticked when there is
    /// none. A file that is there but does not load is kept as an error.
    pub fn load(data: &Path, cap: u64) -> Arc<Self> {
        let (config, config_error) = match load_config(&data.join("rec/config.json")) {
            Ok(config) => (config, None),
            Err(why) => {
                tracing::error!(why = %why, "the recording config does not load: nothing is recorded or pruned");
                (Config::default(), Some(why))
            }
        };
        let rec = Arc::new(Recorder {
            data: data.to_path_buf(),
            config: RwLock::new(config),
            running: Mutex::new(HashMap::new()),
            reconciling: Mutex::new(()),
            cap,
            free_floor: AtomicU64::new(FREE_SPACE_FLOOR),
            used_bytes: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            doh: OnceDoh::default(),
            decimals: std::sync::RwLock::new(HashMap::new()),
            config_error: std::sync::Mutex::new(config_error),
            dropped: std::sync::Mutex::new(HashMap::new()),
            stream_errors: std::sync::Mutex::new(HashMap::new()),
            closing: AtomicBool::new(false),
            #[cfg(test)]
            free_override: std::sync::Mutex::new(None),
            #[cfg(test)]
            test_hooks: std::sync::Mutex::new(None),
        });
        let used = rec.recording_bytes();
        rec.used_bytes.store(used, Ordering::Relaxed);
        rec.refresh_pause_state();
        rec
    }

    /// Background task that keeps market price decimals synced from the catalogue.
    pub fn attach_catalog(self: &Arc<Self>, catalog: Arc<crate::catalog::Catalog>) {
        let rec = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wire = catalog.wire().await;
                rec.load_decimals_from_wire(&wire.json);
                tokio::time::sleep(std::time::Duration::from_secs(30 * 60)).await;
            }
        });
    }

    pub(crate) fn load_decimals_from_wire(&self, json_bytes: &[u8]) {
        let Ok(value) = serde_json::from_slice::<Value>(json_bytes) else { return };
        let Some(markets) = value.get("markets").and_then(|m| m.as_object()) else { return };
        let mut next = HashMap::new();
        for (venue, rows) in markets {
            let Some(rows) = rows.as_array() else { continue };
            for row in rows {
                let Some(sym) = row.get(0).and_then(|s| s.as_str()) else { continue };
                let Some(dec) = row.get(3).and_then(|d| d.as_u64()) else { continue };
                next.insert(format!("{venue}:{}", sym.to_uppercase()), dec.min(8) as u8);
            }
        }
        if !next.is_empty() {
            if let Ok(mut guard) = self.decimals.write() {
                *guard = next;
            }
        }
    }

    pub fn price_decimals(&self, venue: &str, symbol: &str) -> Option<u8> {
        let key = format!("{venue}:{}", symbol.to_uppercase());
        self.decimals.read().ok()?.get(&key).copied()
    }

    #[cfg(test)]
    pub(crate) fn set_free_override(&self, free: Option<u64>) {
        *self.free_override.lock().unwrap() = free;
        self.refresh_pause_state();
    }

    #[cfg(test)]
    pub(crate) fn set_free_floor(&self, floor: u64) {
        self.free_floor.store(floor, Ordering::Relaxed);
        self.refresh_pause_state();
    }

    #[cfg(test)]
    pub(crate) fn set_test_hooks(&self, hooks: crate::recorder_engine::TestHooks) {
        *self.test_hooks.lock().unwrap() = Some(hooks);
    }

    #[cfg(test)]
    pub(crate) fn test_hooks(&self) -> Option<crate::recorder_engine::TestHooks> {
        self.test_hooks.lock().unwrap().clone()
    }

    pub fn set_doh(&self, doh: Arc<crate::dns::Doh>) {
        self.doh.set(doh);
    }

    /// The `Doh` a stream dials through, once boot has given it one.
    pub fn doh(&self) -> Option<Arc<crate::dns::Doh>> {
        self.doh.get()
    }

    pub fn root(&self) -> PathBuf {
        self.data.join("rec")
    }

    fn pair_dir(&self, pair: &PairConfig) -> PathBuf {
        self.root().join(pair.folder())
    }

    /// `data/rec/<venue>/<SYMBOL>` for a pair the admin ticked.
    pub fn folder_path(&self, pair: &PairConfig) -> PathBuf {
        self.pair_dir(pair)
    }


    /// Why the saved config is not in use, if it is not.
    pub fn config_error(&self) -> Option<String> {
        self.config_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Count records of `pair` (`venue/SYMBOL`) that never reached the disk.
    pub fn note_dropped(&self, pair: &str, count: u64) {
        if count > 0 {
            *self.dropped.lock().unwrap_or_else(|e| e.into_inner()).entry(pair.to_string()).or_insert(0) += count;
        }
    }

    pub fn dropped(&self, pair: &str) -> u64 {
        self.dropped.lock().unwrap_or_else(|e| e.into_inner()).get(pair).copied().unwrap_or(0)
    }

    /// Record or clear the active error for one stream (`"trades"` or `"book"`) of `pair`.
    pub fn set_stream_error(&self, pair: &str, stream: &'static str, error: Option<String>) {
        let mut map = self.stream_errors.lock().unwrap_or_else(|e| e.into_inner());
        let key = (pair.to_string(), stream);
        match error {
            Some(msg) => {
                map.insert(key, msg);
            }
            None => {
                map.remove(&key);
            }
        }
    }

    /// Clear every stream error associated with `pair`.
    pub fn clear_stream_errors(&self, pair: &str) {
        let mut map = self.stream_errors.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|(p, _), _| p != pair);
    }

    /// Current stream error(s) for `pair`, or `None` when healthy.
    pub fn stream_error(&self, pair: &str) -> Option<String> {
        let map = self.stream_errors.lock().unwrap_or_else(|e| e.into_inner());
        let mut msgs: Vec<(&'static str, &str)> = map
            .iter()
            .filter(|((p, _), _)| p == pair)
            .map(|((_, stream), msg)| (*stream, msg.as_str()))
            .collect();
        if msgs.is_empty() {
            return None;
        }
        msgs.sort_by_key(|(stream, _)| *stream);
        Some(msgs.into_iter().map(|(_, msg)| msg).collect::<Vec<_>>().join("; "))
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Account for `bytes` just written to `data/rec` and pause immediately if
    /// the disk cap or free-space floor was crossed.
    pub fn note_written(&self, bytes: u64) {
        self.used_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.refresh_pause_state();
    }

    /// Re-evaluate the pause flag against the current `used_bytes`, `cap`, and
    /// volume free-space floor (with 20% hysteresis for resuming).
    pub fn refresh_pause_state(&self) {
        let used = self.used_bytes.load(Ordering::Relaxed);
        let floor = self.free_floor.load(Ordering::Relaxed);
        let free = self.disk_free_bytes();
        let over_cap = used >= self.cap;
        let low_free = free.is_some_and(|f| f < floor);
        if over_cap || low_free {
            self.paused.store(true, Ordering::Relaxed);
        } else {
            let under_resume_cap = used < self.cap / 5 * 4;
            let free_recovered = free.is_none_or(|f| f >= floor.saturating_add(floor / 4));
            if under_resume_cap && free_recovered {
                self.paused.store(false, Ordering::Relaxed);
            }
        }
    }

    fn disk_free_bytes(&self) -> Option<u64> {
        #[cfg(test)]
        if let Some(v) = *self.free_override.lock().unwrap() {
            return Some(v);
        }
        free_bytes(&self.data)
    }


    pub async fn config(&self) -> Config {
        self.config.read().await.clone()
    }

    /// Bytes every recording under `data/rec` takes (excluding `config.json` and temp files).
    fn recording_bytes(&self) -> u64 {
        let mut total = 0;
        let root = self.root();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                match entry.file_type() {
                    Ok(t) if t.is_dir() => stack.push(path),
                    Ok(_) => {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        if dir == root && (name == "config.json" || name == "config.json.new") {
                            continue;
                        }
                        if name.starts_with('.') && name.ends_with(".tmp") {
                            continue;
                        }
                        total += entry.metadata().map(|m| m.len()).unwrap_or(0);
                    }
                    _ => {}
                }
            }
        }
        total
    }

    /// What one pair holds: bytes, files, and the newest write.
    #[cfg(test)]
    fn pair_usage(&self, pair: &PairConfig) -> (u64, u32, Option<i64>) {
        let (bytes, files, newest, _) = dir_usage(&self.pair_dir(pair));
        (bytes, files, newest)
    }

    /// What a pair would lose if `config` were saved now.
    fn bytes_over_with(&self, pair_dir: &Path, config: &Config, pair: Option<&PairConfig>, today: i64) -> u64 {
        dir_bytes_over(
            pair_dir,
            |kind| pair.map_or_else(|| config.global_retention_for(kind), |p| config.retention_for(p, kind)),
            today,
        )
    }

    /// The payload `GET /api/admin/recorder` answers, with `asked`'s retention in
    /// place of the saved one so the page can warn before saving a shorter one.
    pub async fn status(&self, asked: Option<&Config>) -> Value {
        let saved = self.config().await;
        let eval = asked.unwrap_or(&saved);
        let today = utc_day(now_ms());
        let running = self.running.lock().await;
        let mut configured_keys = std::collections::HashSet::with_capacity(saved.pairs.len());
        let mut pairs = Vec::with_capacity(saved.pairs.len());
        for pair in &saved.pairs {
            configured_keys.insert(pair.key());
            let dir = self.pair_dir(pair);
            let (bytes, files, last_write, kind_bytes) = dir_usage(&dir);
            let eval_pair = eval.pairs.iter().find(|p| p.key() == pair.key());
            let bytes_over = self.bytes_over_with(&dir, eval, eval_pair, today);
            let last = running.get(&pair.key()).map_or(0, |r| r.last_write.load(Ordering::Relaxed));
            pairs.push(json!({
                "venue": pair.venue,
                "symbol": pair.symbol.to_uppercase(),
                "kinds": pair.kinds,
                "bookVenue": pair.book_venue(),
                "floor": pair.floor,
                "retention": saved.retention_of(pair).name(),
                "kindRetention": {
                    "book": saved.retention_for(pair, Kind::Book).name(),
                    "trades": saved.retention_for(pair, Kind::Trades).name(),
                    "orders": saved.retention_for(pair, Kind::Orders).name(),
                },
                "recording": running.contains_key(&pair.key()),
                "paused": self.paused(),
                "lastWrite": (last > 0).then_some(last).or(last_write),
                "bytes": bytes,
                "kindBytes": kind_bytes,
                "bytesOver": bytes_over,
                "files": files,
                "dropped": self.dropped(&pair.key()),
                "error": self.stream_error(&pair.key()),
            }));
        }
        let mut unlisted = Vec::new();
        for (venue, symbol, dir) in disk_pair_folders(&self.root()) {
            let key = format!("{venue}/{symbol}");
            if configured_keys.contains(&key) {
                continue;
            }
            let (bytes, files, last_write, kind_bytes) = dir_usage(&dir);
            if files == 0 {
                continue;
            }
            let eval_pair = eval.pairs.iter().find(|p| p.key() == key);
            let bytes_over = self.bytes_over_with(&dir, eval, eval_pair, today);
            unlisted.push(json!({
                "venue": venue,
                "symbol": symbol,
                "bytes": bytes,
                "kindBytes": kind_bytes,
                "bytesOver": bytes_over,
                "files": files,
                "lastWrite": last_write,
            }));
        }
        let used = self.recording_bytes();
        json!({
            "config": saved,
            "configError": self.config_error(),
            "pairs": pairs,
            "unlisted": unlisted,
            "disk": { "used": used, "cap": self.cap, "free": self.disk_free_bytes().unwrap_or(0) },
        })
    }

    /// What is on disk for one pair, as `GET /data/rec/<venue>/<SYMBOL>/index.json`
    /// answers: the days and bytes each kind holds (no admin settings exposed).
    pub async fn index(&self, venue: &str, symbol: &str) -> Value {
        let symbol = symbol.to_uppercase();
        let mut kinds = serde_json::Map::new();
        let pair_dir = self.root().join(format!("{venue}/{symbol}"));
        for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
            let dir = pair_dir.join(kind.name());
            let files = kind_files(&dir);
            if files.is_empty() {
                continue;
            }
            // A moved-aside day has no `<day>.tdc.gz` to fetch.
            let mut days: Vec<String> = files
                .iter()
                .filter(|(path, day, _)| path.file_name().is_some_and(|n| n == format!("{}.tdc.gz", day_name(*day)).as_str()))
                .map(|(_, day, _)| day_name(*day))
                .collect();
            days.sort();
            let bytes: u64 = files.iter().map(|(_, _, size)| *size).sum();
            kinds.insert(kind.name().to_string(), json!({ "days": days, "bytes": bytes }));
        }
        json!({
            "venue": venue,
            "symbol": symbol,
            "kinds": kinds,
        })
    }

    /// Save `config`: written first, then streams attached or dropped, then pruned
    /// to the new retention. A refused config changes nothing.
    pub async fn save(self: &Arc<Self>, config: Config) -> Result<Config, String> {
        if let Some(why) = config.complains() {
            return Err(why);
        }
        if let Some(dir) = self.root().parent() {
            std::fs::create_dir_all(dir.join("rec")).map_err(|e| format!("could not make the recording folder: {e}"))?;
        }
        let bytes = serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?;
        let path = self.root().join("config.json");
        // Temp file, fsync, rename: a power cut leaves the old config or the new one.
        crate::recorder_engine::write_atomic(&path, &bytes).map_err(|e| format!("could not write the config: {e}"))?;
        *self.config_error.lock().unwrap_or_else(|e| e.into_inner()) = None;

        for pair in &config.pairs {
            std::fs::create_dir_all(self.pair_dir(pair)).ok();
        }
        *self.config.write().await = config.clone();
        self.reconcile().await;
        self.prune_now().await;
        Ok(config)
    }

    /// Start recording any pairs already ticked in the saved config, only when
    /// `enabled` is true (admin password is set). When disabled, nothing records.
    pub async fn start_saved(self: &Arc<Self>, enabled: bool) {
        if !enabled || self.config_error().is_some() {
            return;
        }
        let config = self.config().await;
        if let Some(why) = config.complains() {
            tracing::warn!(why = %why, "the saved recording config was refused");
            return;
        }
        if config.pairs.iter().any(|p| !p.kinds.is_empty()) {
            self.reconcile().await;
            self.prune_now().await;
        }
    }

    /// Stop every running pair at once and wait for their buffers to be written.
    /// Nothing starts again afterwards: this is for shutdown.
    pub async fn stop_all(&self) {
        self.closing.store(true, Ordering::SeqCst);
        let _reconcile_guard = self.reconciling.lock().await;
        let running: Vec<Running> = self.running.lock().await.drain().map(|(_, r)| r).collect();
        self.stream_errors.lock().unwrap_or_else(|e| e.into_inner()).clear();
        for run in &running {
            let _ = run.stop.send(true);
        }
        futures_util::future::join_all(running.into_iter().map(Running::stop)).await;
    }

    /// Attach a stream to every ticked pair, drop it from every unticked one.
    /// Serialized by `reconciling` so concurrent saves never overlap writers
    /// for the same pair and `stop_all` waits for in-flight stops. Stale pairs
    /// are stopped concurrently with the `running` lock released so `status()`
    /// never stalls behind slow flushes.
    async fn reconcile(self: &Arc<Self>) {
        let _reconcile_guard = self.reconciling.lock().await;
        let current = self.config().await;
        let wanted: HashMap<String, PairConfig> = current
            .pairs
            .iter()
            .filter(|p| !p.kinds.is_empty())
            .map(|p| (p.key(), p.clone()))
            .collect();
        let to_stop: Vec<Running> = {
            let mut running = self.running.lock().await;
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            let stale: Vec<String> = running
                .iter()
                .filter(|(key, run)| !wanted.get(*key).is_some_and(|w| w.same_stream(&run.pair)))
                .map(|(key, _)| key.clone())
                .collect();
            stale
                .into_iter()
                .filter_map(|key| {
                    self.clear_stream_errors(&key);
                    running.remove(&key)
                })
                .collect()
        };
        for run in &to_stop {
            let _ = run.stop.send(true);
        }
        futures_util::future::join_all(to_stop.into_iter().map(Running::stop)).await;

        let latest = self.config().await;
        let wanted_now: HashMap<String, PairConfig> = latest
            .pairs
            .iter()
            .filter(|p| !p.kinds.is_empty())
            .map(|p| (p.key(), p.clone()))
            .collect();
        let mut running = self.running.lock().await;
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        for (key, pair) in wanted_now {
            if let Some(run) = running.get_mut(&key) {
                if pair.same_stream(&run.pair) {
                    run.pair = pair;
                }
                continue;
            }
            if let Some((task, stop, last_write)) = crate::recorder_engine::spawn(Arc::clone(self), pair.clone()).await {
                running.insert(key, Running { pair, stop, task, last_write });
            }
        }
    }


    /// Delete every file past its effective per-kind retention across ALL folders
    /// under `data/rec` (including removed/unlisted pairs, which use global
    /// retention), and pause or resume recording on the disk cap and free floor.
    pub async fn prune_now(&self) -> (u32, u64) {
        let config = self.config().await;
        let today = utc_day(now_ms());
        let mut removed = 0u32;
        let mut bytes = 0u64;
        // Without the admin's own retention, nothing may be deleted.
        let folders = if self.config_error().is_none() { disk_pair_folders(&self.root()) } else { Vec::new() };
        for (venue, symbol, pair_dir) in folders {
            let key = format!("{venue}/{symbol}");
            let matched = config.pairs.iter().find(|p| p.key() == key);
            for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
                let days = matched
                    .map(|p| config.retention_for(p, kind))
                    .unwrap_or_else(|| config.global_retention_for(kind))
                    .days();
                let kind_dir = pair_dir.join(kind.name());
                for (path, day, size) in kind_files(&kind_dir) {
                    if too_old(day, today, days) && std::fs::remove_file(&path).is_ok() {
                        removed += 1;
                        bytes += size;
                    }
                }
                if matched.is_none() {
                    let _ = std::fs::remove_dir(&kind_dir);
                }
            }
            if matched.is_none() {
                let _ = std::fs::remove_dir(&pair_dir);
                if let Some(venue_dir) = pair_dir.parent() {
                    let _ = std::fs::remove_dir(venue_dir);
                }
            }
        }
        let used = self.recording_bytes();
        self.used_bytes.store(used, Ordering::Relaxed);
        self.refresh_pause_state();
        (removed, bytes)
    }

    /// Prune every ten minutes, and once at boot.
    pub fn keep_pruning(self: &Arc<Self>) {
        let recorder = Arc::clone(self);
        tokio::spawn(async move {
            recorder.prune_now().await;
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                recorder.prune_now().await;
            }
        });
    }
}

/// The saved config. No file is nothing ticked; a file that cannot be read,
/// parsed or accepted is an error.
fn load_config(path: &Path) -> Result<Config, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("config.json cannot be read: {e}")),
    };
    let config: Config = serde_json::from_slice(&bytes).map_err(|e| format!("config.json does not parse: {e}"))?;
    match config.complains() {
        Some(why) => Err(format!("config.json is refused: {why}")),
        None => Ok(config),
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Bytes free on the volume holding `path`, as far as the OS tells (`None` when unavailable).
#[cfg(windows)]
fn free_bytes(_path: &Path) -> Option<u64> {
    None
}

#[cfg(not(windows))]
fn free_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    let cpath = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    // SAFETY-free: read the C struct back through `statvfs`, a plain libc call.
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// The UTC day a millisecond falls in, as days since the epoch.
pub fn utc_day(ms: i64) -> i64 {
    ms.div_euclid(DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(kinds: &[RecordKind]) -> PairConfig {
        PairConfig {
            venue: "binance-perp".into(),
            symbol: "btcusdt".into(),
            kinds: kinds.to_vec(),
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        }
    }

    fn cfg(pairs: Vec<PairConfig>, retention: Retention) -> Config {
        Config { pairs, retention, kind_retention: KindRetention::default() }
    }

    #[test]
    fn a_retention_round_trips_by_name_and_counts_days() {
        for (name, days) in [("1d", 1), ("1w", 7), ("2w", 14), ("1m", 30)] {
            let r: Retention = serde_json::from_str(&format!("\"{name}\"")).unwrap();
            assert_eq!(r.days(), days);
            assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"{name}\""));
        }
        assert!(serde_json::from_str::<Retention>("\"3w\"").is_err());
    }

    #[test]
    fn only_days_past_the_retention_are_deleted_and_never_today() {
        let today = 20_000;
        assert!(!too_old(today, today, 1), "today is kept at one day");
        assert!(too_old(today - 1, today, 1), "yesterday goes at one day");
        assert!(!too_old(today - 6, today, 7));
        assert!(too_old(today - 7, today, 7));
        assert!(!too_old(today - 29, today, 30));
        assert!(too_old(today - 30, today, 30));
    }

    #[test]
    fn a_day_name_round_trips() {
        let day = days_from_civil(2026, 12, 12);
        assert_eq!(day_name(day), "2026-12-12");
        assert_eq!(parse_day("2026-12-12"), Some(day));
        assert_eq!(parse_day("2026-13-01"), None);
        assert_eq!(parse_day("nonsense"), None);
    }

    #[test]
    fn a_clean_config_is_accepted() {
        let config = cfg(vec![pair(&[RecordKind::Book, RecordKind::Trades, RecordKind::Orders])], Retention::OneWeek);
        assert_eq!(config.complains(), None);
    }

    #[test]
    fn a_clean_spot_pair_with_its_book_from_bybit_is_accepted() {
        let mut p = pair(&[RecordKind::Book, RecordKind::Trades]);
        p.venue = "binance-spot".into();
        p.book_venue = Some("bybit-spot".into());
        assert_eq!(cfg(vec![p], Retention::OneDay).complains(), None);
    }

    #[test]
    fn trades_from_a_venue_without_a_stream_are_refused() {
        let mut p = pair(&[RecordKind::Trades]);
        p.venue = "kucoin-spot".into();
        assert!(cfg(vec![p], Retention::OneDay).complains().unwrap().contains("binance or bybit"));
    }

    #[test]
    fn a_book_from_a_venue_without_one_is_refused() {
        let mut p = pair(&[RecordKind::Book]);
        p.venue = "kucoin-spot".into();
        assert!(cfg(vec![p], Retention::OneDay).complains().unwrap().contains("binance or bybit"));
    }

    #[test]
    fn a_pair_listed_twice_is_refused_whatever_the_symbols_case() {
        let config = cfg(vec![pair(&[RecordKind::Trades]), pair(&[RecordKind::Orders])], Retention::OneDay);
        assert!(config.complains().unwrap().contains("listed twice"));
    }

    #[test]
    fn the_kinds_of_one_pair_are_fewer_than_the_whole_catalog() {
        let pairs: Vec<PairConfig> = (0..40).map(|i| PairConfig { symbol: format!("S{i}"), ..pair(&[RecordKind::Trades]) }).collect();
        assert!(cfg(pairs, Retention::OneDay).complains().unwrap().contains("at most 32"));
    }

    #[test]
    fn dot_and_traversal_symbols_are_refused() {
        for bad in ["", ".", "..", ".BTCUSDT", "..USDT", "BTC..USDT", "../etc"] {
            let mut p = pair(&[RecordKind::Trades]);
            p.symbol = bad.into();
            assert!(
                cfg(vec![p], Retention::OneDay).complains().is_some(),
                "symbol {bad:?} must be refused"
            );
        }
        // Valid symbol containing a single non-leading dot (e.g. indexed pair) is still accepted.
        let mut ok = pair(&[RecordKind::Trades]);
        ok.symbol = "BTC.USDT".into();
        assert_eq!(cfg(vec![ok], Retention::OneDay).complains(), None);
    }

    #[tokio::test]
    async fn reconcile_stops_stale_pairs_concurrently_without_holding_running_lock() {
        let dir = tmp("reconcile-concurrent");
        let recorder = Recorder::load(&dir, u64::MAX);
        // Insert 3 fake slow-stopping running tasks (each takes 250ms to exit on stop).
        {
            let mut running = recorder.running.lock().await;
            for sym in ["AAAUSDT", "BBBUSDT", "CCCUSDT"] {
                let mut p = pair(&[RecordKind::Trades]);
                p.symbol = sym.into();
                let (tx, mut rx) = tokio::sync::watch::channel(false);
                let task = tokio::spawn(async move {
                    let _ = rx.wait_for(|v| *v).await;
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                });
                running.insert(
                    p.key(),
                    Running { pair: p, stop: tx, task, last_write: Arc::new(AtomicI64::new(0)) },
                );
            }
        }

        let start = std::time::Instant::now();
        let rec_for_status = Arc::clone(&recorder);
        let status_task = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            let t0 = std::time::Instant::now();
            let _ = rec_for_status.status(None).await;
            t0.elapsed()
        });
        recorder.save(cfg(vec![], Retention::OneWeek)).await.unwrap();
        let total = start.elapsed();
        let status_wait = status_task.await.unwrap();

        // 3 × 250ms sequentially would be >= 750ms; concurrently it finishes in ~250-450ms.
        assert!(total < std::time::Duration::from_millis(600), "reconcile took {total:?}, expected concurrent stop");
        // Status must not be blocked waiting for the 250ms stop.
        assert!(status_wait < std::time::Duration::from_millis(120), "status waited {status_wait:?} behind reconcile");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn concurrent_saves_never_run_two_live_writers_for_the_same_pair() {
        use futures_util::StreamExt;
        use std::sync::atomic::AtomicUsize;

        let dir = tmp("reconcile-no-double-writer");
        let active_writers = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let ws_conns = Arc::new(AtomicUsize::new(0));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let active_ws = Arc::clone(&active_writers);
        let max_ws = Arc::clone(&max_active);
        let conns_ws = Arc::clone(&ws_conns);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let active = Arc::clone(&active_ws);
                let max = Arc::clone(&max_ws);
                let conns = Arc::clone(&conns_ws);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                    conns.fetch_add(1, Ordering::SeqCst);
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(cur, Ordering::SeqCst);
                    while let Some(Ok(_)) = ws.next().await {}
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(crate::dns::Doh::new().unwrap());
        recorder.set_test_hooks(crate::recorder_engine::TestHooks {
            trade_url: Some(url.clone()),
            ..Default::default()
        });

        // Seed a slow-stopping writer for BTCUSDT (250ms flush after stop signal).
        let p = pair(&[RecordKind::Trades]);
        {
            let mut running = recorder.running.lock().await;
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            let cur = active_writers.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(cur, Ordering::SeqCst);
            let active_old = Arc::clone(&active_writers);
            let task = tokio::spawn(async move {
                let _ = rx.wait_for(|v| *v).await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                active_old.fetch_sub(1, Ordering::SeqCst);
            });
            running.insert(
                p.key(),
                Running { pair: p.clone(), stop: tx, task, last_write: Arc::new(AtomicI64::new(0)) },
            );
        }

        // Save A unticks BTCUSDT (starts 250ms stop); 50ms later Save B re-ticks BTCUSDT.
        let rec_a = Arc::clone(&recorder);
        let save_a = tokio::spawn(async move { rec_a.save(cfg(vec![], Retention::OneWeek)).await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let rec_b = Arc::clone(&recorder);
        let p_b = p.clone();
        let save_b = tokio::spawn(async move { rec_b.save(cfg(vec![p_b], Retention::OneWeek)).await.unwrap() });

        save_a.await.unwrap();
        save_b.await.unwrap();

        for _ in 0..40 {
            if ws_conns.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(ws_conns.load(Ordering::SeqCst) >= 1, "re-ticked pair must connect after old writer stops");
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "two live writers must never overlap for the same pair"
        );
        recorder.stop_all().await;

        // Also verify an older config cannot respawn a pair that a newer save just unticked.
        let dir2 = tmp("reconcile-no-respawn");
        let rec2 = Recorder::load(&dir2, u64::MAX);
        rec2.set_doh(crate::dns::Doh::new().unwrap());
        let conns_before = ws_conns.load(Ordering::SeqCst);
        rec2.set_test_hooks(crate::recorder_engine::TestHooks {
            trade_url: Some(url),
            ..Default::default()
        });
        {
            let mut running = rec2.running.lock().await;
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(async move {
                let _ = rx.wait_for(|v| *v).await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            });
            running.insert(
                p.key(),
                Running { pair: p.clone(), stop: tx, task, last_write: Arc::new(AtomicI64::new(0)) },
            );
        }
        let mut changed = p.clone();
        changed.floor = 20_000.0;
        let r1 = Arc::clone(&rec2);
        let s1 = tokio::spawn(async move { r1.save(cfg(vec![changed], Retention::OneWeek)).await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r2 = Arc::clone(&rec2);
        let s2 = tokio::spawn(async move { r2.save(cfg(vec![], Retention::OneWeek)).await.unwrap() });
        s1.await.unwrap();
        s2.await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(rec2.running.lock().await.is_empty(), "unticked pair must not be respawned by older save");
        assert_eq!(ws_conns.load(Ordering::SeqCst), conns_before, "unticked pair must never dial");
        rec2.stop_all().await;

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[tokio::test]
    async fn stop_all_waits_for_in_flight_reconcile_stops() {
        let dir = tmp("reconcile-stop-all");
        let recorder = Recorder::load(&dir, u64::MAX);
        let flushed = Arc::new(AtomicBool::new(false));
        let p = pair(&[RecordKind::Trades]);
        {
            let mut running = recorder.running.lock().await;
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            let done = Arc::clone(&flushed);
            let task = tokio::spawn(async move {
                let _ = rx.wait_for(|v| *v).await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                done.store(true, Ordering::SeqCst);
            });
            running.insert(
                p.key(),
                Running { pair: p, stop: tx, task, last_write: Arc::new(AtomicI64::new(0)) },
            );
        }

        // Save removes the pair from `running` and spends 250ms waiting for it to flush.
        let rec_save = Arc::clone(&recorder);
        let save_task = tokio::spawn(async move { rec_save.save(cfg(vec![], Retention::OneWeek)).await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        recorder.stop_all().await;
        assert!(
            flushed.load(Ordering::SeqCst),
            "stop_all must not return before in-flight reconcile stops finish flushing"
        );
        save_task.await.unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn a_pair_folder_is_venue_then_upper_cased_symbol() {
        assert_eq!(pair(&[]).folder(), "binance-perp/BTCUSDT");
    }

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muara-rec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_prune_deletes_past_the_retention_and_leaves_the_rest() {
        let dir = tmp("prune");
        let recorder = Recorder::load(&dir, u64::MAX);
        let pair = pair(&[RecordKind::Trades]);
        let folder = recorder.pair_dir(&pair).join("trades");
        std::fs::create_dir_all(&folder).unwrap();
        let today = utc_day(now_ms());
        for (day, _) in [(today, true), (today - 1, true), (today - 6, true), (today - 7, false), (today - 40, false)] {
            std::fs::write(folder.join(format!("{}.tdc.gz", day_name(day))), vec![0u8; 10]).unwrap();
        }
        let config = cfg(vec![pair], Retention::OneWeek);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(recorder.save(config)).unwrap();
        let left: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left.len(), 3, "{left:?}");
        for day in [today, today - 1, today - 6] {
            assert!(folder.join(format!("{}.tdc.gz", day_name(day))).exists(), "day {day} is inside the week");
        }
        for day in [today - 7, today - 40] {
            assert!(!folder.join(format!("{}.tdc.gz", day_name(day))).exists(), "day {day} is past the week");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytes_over_counts_only_what_the_new_retention_would_delete() {
        let dir = tmp("over");
        let recorder = Recorder::load(&dir, u64::MAX);
        let pair = pair(&[RecordKind::Trades]);
        let folder = recorder.pair_dir(&pair).join("trades");
        std::fs::create_dir_all(&folder).unwrap();
        let today = utc_day(now_ms());
        std::fs::write(folder.join(format!("{}.tdc.gz", day_name(today))), vec![0u8; 100]).unwrap();
        std::fs::write(folder.join(format!("{}.tdc.gz", day_name(today - 3))), vec![0u8; 7]).unwrap();
        let week_cfg = cfg(vec![pair.clone()], Retention::OneWeek);
        let day_cfg = cfg(vec![pair.clone()], Retention::OneDay);
        assert_eq!(recorder.bytes_over_with(&recorder.pair_dir(&pair), &week_cfg, Some(&pair), today), 0);
        assert_eq!(recorder.bytes_over_with(&recorder.pair_dir(&pair), &day_cfg, Some(&pair), today), 7);
        assert_eq!(recorder.pair_usage(&pair).0, 107);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_kind_retention_deletes_only_out_of_window_days_of_each_kind_and_never_today() {
        let dir = tmp("per-kind");
        let recorder = Recorder::load(&dir, u64::MAX);
        let mut p = pair(&[RecordKind::Book, RecordKind::Trades, RecordKind::Orders]);
        // Global: 2w; pair: 1w; per-kind overrides: book=1d, orders=1m (trades inherits pair's 1w).
        p.retention = Some(Retention::OneWeek);
        p.kind_retention = KindRetention {
            book: Some(Retention::OneDay),
            trades: None,
            orders: Some(Retention::OneMonth),
        };
        let config = Config {
            pairs: vec![p.clone()],
            retention: Retention::TwoWeeks,
            kind_retention: KindRetention { book: None, trades: None, orders: None },
        };
        assert_eq!(config.retention_for(&p, Kind::Book), Retention::OneDay);
        assert_eq!(config.retention_for(&p, Kind::Trades), Retention::OneWeek);
        assert_eq!(config.retention_for(&p, Kind::Orders), Retention::OneMonth);

        let today = utc_day(now_ms());
        for kind in ["book", "trades", "orders"] {
            let folder = recorder.pair_dir(&p).join(kind);
            std::fs::create_dir_all(&folder).unwrap();
            for offset in [0, 2, 10, 35] {
                std::fs::write(folder.join(format!("{}.tdc.gz", day_name(today - offset))), vec![0u8; 10]).unwrap();
            }
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(recorder.save(config)).unwrap();

        let exists = |kind: &str, offset: i64| recorder.pair_dir(&p).join(kind).join(format!("{}.tdc.gz", day_name(today - offset))).exists();
        // book (1d): only today survives.
        assert!(exists("book", 0), "today is never deleted");
        assert!(!exists("book", 2) && !exists("book", 10) && !exists("book", 35));
        // trades (1w): today and day-2 survive; day-10 and day-35 deleted.
        assert!(exists("trades", 0) && exists("trades", 2));
        assert!(!exists("trades", 10) && !exists("trades", 35));
        // orders (1m): today, day-2, day-10 survive; day-35 deleted.
        assert!(exists("orders", 0) && exists("orders", 2) && exists("orders", 10));
        assert!(!exists("orders", 35));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removed_pair_files_are_pruned_by_global_retention_and_reported_in_status() {
        let dir = tmp("unlisted");
        let recorder = Recorder::load(&dir, u64::MAX);
        let today = utc_day(now_ms());
        // Seed files for an unlisted/removed pair: bybit-perp/ETHUSDT.
        let eth_trades = recorder.root().join("bybit-perp/ETHUSDT/trades");
        std::fs::create_dir_all(&eth_trades).unwrap();
        std::fs::write(eth_trades.join(format!("{}.tdc.gz", day_name(today))), vec![0u8; 50]).unwrap();
        std::fs::write(eth_trades.join(format!("{}.tdc.gz", day_name(today - 3))), vec![0u8; 30]).unwrap();
        std::fs::write(eth_trades.join(format!("{}.tdc.gz", day_name(today - 10))), vec![0u8; 20]).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        // Config has NO pairs and global retention 1w.
        rt.block_on(recorder.save(cfg(vec![], Retention::OneWeek))).unwrap();

        // Day -10 (> 1w) was pruned even though ETHUSDT is not in config.pairs!
        assert!(eth_trades.join(format!("{}.tdc.gz", day_name(today))).exists());
        assert!(eth_trades.join(format!("{}.tdc.gz", day_name(today - 3))).exists());
        assert!(!eth_trades.join(format!("{}.tdc.gz", day_name(today - 10))).exists());

        // Status reports the remaining unlisted folder and computes bytesOver against an asked 1d config.
        let asked = cfg(vec![], Retention::OneDay);
        let st = rt.block_on(recorder.status(Some(&asked)));
        let unlisted = st["unlisted"].as_array().expect("unlisted array");
        assert_eq!(unlisted.len(), 1);
        assert_eq!(unlisted[0]["venue"], "bybit-perp");
        assert_eq!(unlisted[0]["symbol"], "ETHUSDT");
        assert_eq!(unlisted[0]["bytes"], 80);
        assert_eq!(unlisted[0]["bytesOver"], 30, "day -3 would be deleted under asked 1d retention");
        assert_eq!(unlisted[0]["files"], 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_that_does_not_load_stops_pruning_and_recording_until_one_is_saved() {
        let dir = tmp("bad-config");
        std::fs::create_dir_all(dir.join("rec")).unwrap();
        let today = utc_day(now_ms());
        // Kept for a month by the admin; past the default week.
        let old = dir.join("rec/binance-perp/BTCUSDT/trades").join(format!("{}.tdc.gz", day_name(today - 20)));
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("rec/config.json"), br#"{"pairs":[{"venue":"binance-p"#).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let recorder = Recorder::load(&dir, u64::MAX);
            assert_eq!(recorder.prune_now().await, (0, 0));
            recorder.start_saved(true).await;
            assert!(recorder.running.lock().await.is_empty());
            assert!(old.exists(), "nothing is deleted on a config that does not load");
            let status = recorder.status(None).await;
            assert!(status["configError"].as_str().unwrap().contains("config.json"), "{status}");

            recorder.save(cfg(vec![], Retention::OneWeek)).await.unwrap();
            assert!(recorder.status(None).await["configError"].is_null());
            assert!(!old.exists(), "a saved config prunes again");
            assert!(Recorder::load(&dir, u64::MAX).config_error().is_none());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_moved_aside_v1_day_is_counted_and_pruned_but_not_listed() {
        let dir = tmp("v1-aside");
        let recorder = Recorder::load(&dir, u64::MAX);
        let pair = pair(&[RecordKind::Trades]);
        let folder = recorder.pair_dir(&pair).join("trades");
        std::fs::create_dir_all(&folder).unwrap();
        let today = utc_day(now_ms());
        let kept = folder.join(format!("{}.v1.tdc.gz", day_name(today - 1)));
        let old = folder.join(format!("{}.v1.tdc.gz", day_name(today - 9)));
        std::fs::write(&kept, vec![0u8; 5]).unwrap();
        std::fs::write(&old, vec![0u8; 3]).unwrap();
        std::fs::write(folder.join(format!("{}.tdc.gz", day_name(today))), vec![0u8; 2]).unwrap();
        assert_eq!(recorder.pair_usage(&pair).0, 10);

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            recorder.save(cfg(vec![PairConfig { kinds: vec![], ..pair.clone() }], Retention::OneWeek)).await.unwrap();
            assert!(kept.exists() && !old.exists());
            let index = recorder.index(&pair.venue, &pair.symbol).await;
            assert_eq!(index["kinds"]["trades"]["days"], json!([day_name(today)]));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_lists_the_days_and_bytes_of_each_kind_on_disk() {
        let dir = tmp("index");
        let recorder = Recorder::load(&dir, u64::MAX);
        let pair = pair(&[RecordKind::Trades, RecordKind::Book]);
        let today = utc_day(now_ms());
        for (kind, size) in [("trades", 100), ("book", 7)] {
            let folder = recorder.pair_dir(&pair).join(kind);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{}.tdc.gz", day_name(today))), vec![0u8; size]).unwrap();
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let index = rt.block_on(recorder.index(&pair.venue, "btcusdt"));
        assert_eq!(index["symbol"], "BTCUSDT");
        assert_eq!(index["kinds"]["trades"]["bytes"], 100);
        assert_eq!(index["kinds"]["trades"]["days"][0], day_name(today));
        assert_eq!(index["kinds"]["book"]["bytes"], 7);
        assert!(index["kinds"].get("orders").is_none(), "nothing is recorded for orders");
        assert!(index.get("floor").is_none(), "public index must not expose admin floor");
        assert!(index.get("retention").is_none(), "public index must not expose admin retention");
        let _ = std::fs::remove_dir_all(&dir);
    }
}





