//! What the server records, for which pairs and for how long: the admin's
//! config (`data/rec/config.json`), the files a pair keeps on disk, the nightly
//! pruning, and the streams attached to a ticked pair. The contract with the web
//! is `docs/recorder-api.md`; the bytes on disk are `muara_codec::recfile`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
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

/// One pair the admin ticked: which kinds, which book venue, the bubble floor and
/// the retention that overrides the default.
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

}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub pairs: Vec<PairConfig>,
    #[serde(default)]
    pub retention: Retention,
}

impl Default for Config {
    fn default() -> Self {
        Config { pairs: Vec::new(), retention: Retention::default() }
    }
}

impl Config {
    /// What a pair is really kept for: its own choice, else the config's.
    pub fn retention_of(&self, pair: &PairConfig) -> Retention {
        pair.retention.unwrap_or(self.retention)
    }

    /// What is wrong with this config, in plain words, or none.
    pub fn complains(&self) -> Option<String> {
        let mut keys = BTreeMap::new();
        for pair in &self.pairs {
            if pair.venue.is_empty() || !pair.venue.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Some(format!("a pair's venue must be a venue id, not {:?}", pair.venue));
            }
            let symbol = pair.symbol.to_uppercase();
            if symbol.is_empty() || !symbol.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) {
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
fn parse_day(name: &str) -> Option<i64> {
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
    day < today - days + 1
}

/// Every `.tdc.gz` under a pair's folder, with its day and size.
fn day_files(root: &Path) -> Vec<(PathBuf, i64, u64)> {
    let mut out = Vec::new();
    let Ok(kinds) = std::fs::read_dir(root) else { return out };
    for kind in kinds.flatten() {
        out.extend(kind_files(&kind.path()));
    }
    out
}

/// Every `.tdc.gz` in one kind's folder, with its day and size.
fn kind_files(dir: &Path) -> Vec<(PathBuf, i64, u64)> {
    let mut out = Vec::new();
    let Ok(files) = std::fs::read_dir(dir) else { return out };
    for file in files.flatten() {
        let path = file.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
        let Some(day) = name.strip_suffix(".tdc.gz").and_then(parse_day) else { continue };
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

/// One pair's recording, while it runs: the config it was started with, its task
/// and the time it last wrote. A changed config (kinds, book venue, floor) restarts it.
pub struct Running {
    pair: PairConfig,
    task: JoinHandle<()>,
    last_write: Arc<AtomicI64>,
}

impl Running {
    /// Stop the pair's streams and wait for them to let go.
    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// The recorder: the admin's config, the files on disk, and the streams for the
/// pairs ticked in it.
pub struct Recorder {
    /// The server's data directory; recordings live in `<data>/rec`.
    data: PathBuf,
    config: RwLock<Config>,
    running: Mutex<HashMap<String, Running>>,
    /// Above this many bytes for the whole of `data/rec`, recording pauses.
    cap: u64,
    paused: AtomicBool,
    /// The `Doh` the streams resolve through, set once at boot.
    doh: OnceDoh,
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
    /// Load `data/rec/config.json`, or start with nothing ticked.
    pub fn load(data: &Path, cap: u64) -> Arc<Self> {
        let config = std::fs::read(data.join("rec/config.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Config>(&bytes).ok())
            .filter(|c| c.complains().is_none())
            .unwrap_or_default();
        Arc::new(Recorder {
            data: data.to_path_buf(),
            config: RwLock::new(config),
            running: Mutex::new(HashMap::new()),
            cap,
            paused: AtomicBool::new(false),
            doh: OnceDoh::default(),
        })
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


    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }


    pub async fn config(&self) -> Config {
        self.config.read().await.clone()
    }

    /// Bytes every recording under `data/rec` takes.
    fn recording_bytes(&self) -> u64 {
        let mut total = 0;
        let mut stack = vec![self.root()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                match entry.file_type() {
                    Ok(t) if t.is_dir() => stack.push(path),
                    Ok(_) => total += entry.metadata().map(|m| m.len()).unwrap_or(0),
                    _ => {}
                }
            }
        }
        total
    }

    /// What one pair holds: bytes, files, and the newest write.
    fn pair_usage(&self, pair: &PairConfig) -> (u64, u32, Option<i64>) {
        let dir = self.pair_dir(pair);
        let files = day_files(&dir);
        let bytes = files.iter().map(|(_, _, size)| size).sum();
        let newest = files.iter().filter_map(|(path, _, _)| written_at(path)).max();
        (bytes, files.len() as u32, newest)
    }

    /// What a pair would lose if `retention` were saved now.
    fn bytes_over(&self, pair: &PairConfig, retention: Retention, today: i64) -> u64 {
        day_files(&self.pair_dir(pair)).iter().filter(|(_, day, _)| too_old(*day, today, retention.days())).map(|(_, _, size)| *size).sum()
    }

    /// The payload `GET /api/admin/recorder` answers, with `asked`'s retention in
    /// place of the saved one so the page can warn before saving a shorter one.
    pub async fn status(&self, asked: Option<&Config>) -> Value {
        let saved = self.config().await;
        let today = utc_day(now_ms());
        let running = self.running.lock().await;
        let mut pairs = Vec::with_capacity(saved.pairs.len());
        for pair in &saved.pairs {
            let (bytes, files, last_write) = self.pair_usage(pair);
            let asked_retention = asked.and_then(|c| c.pairs.iter().find(|p| p.key() == pair.key()).map(|p| c_retention(c, p))).unwrap_or_else(|| saved.retention_of(pair));
            let bytes_over = self.bytes_over(pair, asked_retention, today);
            let last = running.get(&pair.key()).map_or(0, |r| r.last_write.load(Ordering::Relaxed));
            pairs.push(json!({
                "venue": pair.venue,
                "symbol": pair.symbol.to_uppercase(),
                "kinds": pair.kinds,
                "bookVenue": pair.book_venue(),
                "floor": pair.floor,
                "retention": c_retention(&saved, pair).name(),
                "recording": running.contains_key(&pair.key()),
                "paused": self.paused(),
                "lastWrite": (last > 0).then_some(last).or(last_write),
                "bytes": bytes,
                "bytesOver": bytes_over,
                "files": files,
            }));
        }
        let used = self.recording_bytes();
        json!({
            "config": saved,
            "pairs": pairs,
            "disk": { "used": used, "cap": self.cap, "free": free_bytes(&self.data) },
        })
    }

    /// What is on disk for one pair, as `GET /data/rec/<venue>/<SYMBOL>/index.json`
    /// answers: the days each kind holds, and what the config asks of it.
    pub async fn index(&self, venue: &str, symbol: &str) -> Value {
        let config = self.config().await;
        let symbol = symbol.to_uppercase();
        let mut kinds = serde_json::Map::new();
        let pair_dir = self.root().join(format!("{venue}/{symbol}"));
        for kind in [Kind::Book, Kind::Trades, Kind::Orders] {
            let dir = pair_dir.join(kind.name());
            let files = kind_files(&dir);
            if files.is_empty() {
                continue;
            }
            let mut days: Vec<String> = files.iter().map(|(_, day, _)| day_name(*day)).collect();
            days.sort();
            let bytes: u64 = files.iter().map(|(_, _, size)| *size).sum();
            kinds.insert(kind.name().to_string(), json!({ "days": days, "bytes": bytes }));
        }
        let asked = config.pairs.iter().find(|p| p.venue == venue && p.symbol.to_uppercase() == symbol);
        json!({
            "venue": venue,
            "symbol": symbol,
            "kinds": kinds,
            "floor": asked.map_or(10_000.0, |p| p.floor),
            "retention": asked.map(|p| config.retention_of(p).name()).unwrap_or_else(|| config.retention.name()),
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
        let tmp = self.root().join("config.json.new");
        std::fs::write(&tmp, bytes).map_err(|e| format!("could not write the config: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("could not replace the config: {e}"))?;

        for pair in &config.pairs {
            std::fs::create_dir_all(self.pair_dir(pair)).ok();
        }
        *self.config.write().await = config.clone();
        self.reconcile(&config).await;
        self.prune_now().await;
        Ok(config)
    }

    /// Attach a stream to every ticked pair, drop it from every unticked one.
    async fn reconcile(self: &Arc<Self>, config: &Config) {
        let wanted: HashMap<String, PairConfig> = config.pairs.iter().filter(|p| !p.kinds.is_empty()).map(|p| (p.key(), p.clone())).collect();
        let mut running = self.running.lock().await;
        let stale: Vec<String> = running.iter().filter(|(key, run)| wanted.get(*key) != Some(&run.pair)).map(|(key, _)| key.clone()).collect();
        for key in stale {
            if let Some(task) = running.remove(&key) {
                task.stop().await;
            }
        }
        for (key, pair) in wanted {
            if running.contains_key(&key) {
                continue;
            }
            if let Some((task, last_write)) = crate::recorder_engine::spawn(Arc::clone(self), pair.clone()).await {
                running.insert(key, Running { pair, task, last_write });
            }
        }
    }


    /// Delete every file past its retention, and pause or resume recording on the
    /// disk cap. Returns how many files went and how many bytes.
    pub async fn prune_now(&self) -> (u32, u64) {
        let config = self.config().await;
        let today = utc_day(now_ms());
        let mut removed = 0u32;
        let mut bytes = 0u64;
        for pair in &config.pairs {
            let days = config.retention_of(pair).days();
            for (path, day, size) in day_files(&self.pair_dir(pair)) {
                if too_old(day, today, days) && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                    bytes += size;
                }
            }
        }
        let used = self.recording_bytes();
        if used > self.cap {
            self.paused.store(true, Ordering::Relaxed);
        } else if used < self.cap / 5 * 4 {
            self.paused.store(false, Ordering::Relaxed);
        }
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

/// A pair's retention: its own, else the config's.
fn c_retention(config: &Config, pair: &PairConfig) -> Retention {
    pair.retention.unwrap_or(config.retention)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Bytes free on the volume holding `path`, as far as the OS tells.
#[cfg(windows)]
fn free_bytes(_path: &Path) -> u64 {
    0
}

#[cfg(not(windows))]
fn free_bytes(path: &Path) -> u64 {
    use std::ffi::CString;
    let Ok(cpath) = CString::new(path.to_string_lossy().as_bytes()) else { return 0 };
    // SAFETY-free: read the C struct back through `statvfs`, a plain libc call.
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return 0;
    }
    let stat = unsafe { stat.assume_init() };
    stat.f_bavail.saturating_mul(stat.f_frsize)
}

/// The UTC day a millisecond falls in, as days since the epoch.
pub fn utc_day(ms: i64) -> i64 {
    ms.div_euclid(DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(kinds: &[RecordKind]) -> PairConfig {
        PairConfig { venue: "binance-perp".into(), symbol: "btcusdt".into(), kinds: kinds.to_vec(), book_venue: None, floor: 10_000.0, retention: None }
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
        let config = Config { pairs: vec![pair(&[RecordKind::Book, RecordKind::Trades, RecordKind::Orders])], retention: Retention::OneWeek };
        assert_eq!(config.complains(), None);
    }

    #[test]
    fn a_clean_spot_pair_with_its_book_from_bybit_is_accepted() {
        let mut p = pair(&[RecordKind::Book, RecordKind::Trades]);
        p.venue = "binance-spot".into();
        p.book_venue = Some("bybit-spot".into());
        assert_eq!(Config { pairs: vec![p], retention: Retention::OneDay }.complains(), None);
    }

    #[test]
    fn trades_from_a_venue_without_a_stream_are_refused() {
        let mut p = pair(&[RecordKind::Trades]);
        p.venue = "kucoin-spot".into();
        assert!(Config { pairs: vec![p], retention: Retention::OneDay }.complains().unwrap().contains("binance or bybit"));
    }

    #[test]
    fn a_book_from_a_venue_without_one_is_refused() {
        let mut p = pair(&[RecordKind::Book]);
        p.venue = "kucoin-spot".into();
        assert!(Config { pairs: vec![p], retention: Retention::OneDay }.complains().unwrap().contains("binance or bybit"));
    }

    #[test]
    fn a_pair_listed_twice_is_refused_whatever_the_symbols_case() {
        let config = Config { pairs: vec![pair(&[RecordKind::Trades]), pair(&[RecordKind::Orders])], retention: Retention::OneDay };
        assert!(config.complains().unwrap().contains("listed twice"));
    }

    #[test]
    fn the_kinds_of_one_pair_are_fewer_than_the_whole_catalog() {
        let pairs: Vec<PairConfig> = (0..40).map(|i| PairConfig { symbol: format!("S{i}"), ..pair(&[RecordKind::Trades]) }).collect();
        assert!(Config { pairs, retention: Retention::OneDay }.complains().unwrap().contains("at most 32"));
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
        let config = Config { pairs: vec![pair], retention: Retention::OneWeek };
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
        assert_eq!(recorder.bytes_over(&pair, Retention::OneWeek, today), 0);
        assert_eq!(recorder.bytes_over(&pair, Retention::OneDay, today), 7);
        assert_eq!(recorder.pair_usage(&pair).0, 107);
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}





