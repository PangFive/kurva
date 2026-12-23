//! Public crypto options chain aggregator and on-demand snapshot history for Options Heatmap.
//!
//! Fetches free public option chains from Bybit, Deribit, OKX, and Binance (zero API keys),
//! computes exposure metrics via `muara_core::options_math`, and persists rolling historical
//! columns on disk so charts build a multi-column time-series heatmap cleanly.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use muara_core::options_math::{
    aggregate_column_with_basis, ExpiryFilter, OptionBasis, OptionContract, OptionMetric,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex, Notify};

use crate::dns::Doh;
use crate::options_flow::OptionsFlowCollector;
use crate::recorder::{RecordKind, Recorder};

const CHAIN_TTL_MS: i64 = 15_000;
const SNAPSHOT_STEP_MS: i64 = 60_000; // store at most 1 snapshot per minute per asset
const DEFAULT_RETENTION_DAYS: u32 = 7;
const DEFAULT_INTERVAL_SECS: u64 = 300; // 5m background snapshot cadence

pub const SUPPORTED_OPTION_ASSETS: &[&str] = &[
    "BTC", "ETH", "SOL", "XRP", "BNB", "DOGE", "PAXG", "MATIC",
];

pub fn is_optionable_asset(asset: &str) -> bool {
    SUPPORTED_OPTION_ASSETS.contains(&asset)
}

pub const VENUE_DERIBIT: u8 = 1 << 0;
pub const VENUE_BYBIT: u8 = 1 << 1;
pub const VENUE_OKX: u8 = 1 << 2;
pub const VENUE_BINANCE: u8 = 1 << 3;

#[derive(Deserialize)]
pub struct OptionsHeatQuery {
    pub asset: Option<String>,
    pub metric: Option<String>,
    pub expiry: Option<String>,
    /// `naive` (`openInterest`) or `dealerFlow`.
    pub basis: Option<String>,
    /// Comma-separated venue names (`deribit,bybit,okx,binance`) or integer bitmask (`1..15`).
    pub venues: Option<String>,
    /// Chart interval in ms or string (`1m`, `5m`, `15m`, `1h`, `4h`, `1d`) used to bucket columns.
    pub interval: Option<String>,
    /// `bin` for packed little-endian Float64Array, otherwise JSON.
    pub format: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionsRecorderConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
}

fn default_true() -> bool {
    true
}
fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}
fn default_interval_secs() -> u64 {
    DEFAULT_INTERVAL_SECS
}

impl Default for OptionsRecorderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            assets: vec!["BTC".into(), "ETH".into(), "SOL".into(), "XRP".into()],
            retention_days: DEFAULT_RETENTION_DAYS,
            interval_secs: DEFAULT_INTERVAL_SECS,
        }
    }
}

impl OptionsRecorderConfig {
    pub fn normalized(mut self) -> Result<Self, String> {
        let mut uniq = BTreeSet::new();
        for raw in self.assets {
            let a = clean_asset(&raw);
            if !is_optionable_asset(&a) {
                return Err(format!(
                    "{a} has no public crypto options chain (supported: {})",
                    SUPPORTED_OPTION_ASSETS.join(", ")
                ));
            }
            uniq.insert(a);
        }
        self.assets = uniq.into_iter().collect();
        self.retention_days = match self.retention_days {
            1 | 7 | 14 | 30 => self.retention_days,
            d if d <= 1 => 1,
            d if d <= 7 => 7,
            d if d <= 14 => 14,
            _ => 30,
        };
        self.interval_secs = self.interval_secs.clamp(60, 3600);
        Ok(self)
    }

    pub fn active_assets(&self) -> Vec<String> {
        if self.enabled {
            self.assets.clone()
        } else {
            Vec::new()
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredContract {
    k: f64,
    e: i64,
    c: bool,
    oi: f64,
    iv: f64,
    s: f64,
    m: f64,
}

impl From<&OptionContract> for StoredContract {
    fn from(v: &OptionContract) -> Self {
        Self {
            k: v.strike,
            e: v.expiry_ms,
            c: v.is_call,
            oi: v.oi,
            iv: v.mark_iv,
            s: v.underlying_price,
            m: v.multiplier,
        }
    }
}

impl From<&StoredContract> for OptionContract {
    fn from(v: &StoredContract) -> Self {
        Self {
            strike: v.k,
            expiry_ms: v.e,
            is_call: v.c,
            oi: v.oi,
            mark_iv: v.iv,
            underlying_price: v.s,
            multiplier: v.m,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct SnapshotRecord {
    t: i64,
    spot: f64,
    /// Per-venue stored contracts keyed by venue bit (`1`, `2`, `4`, `8`).
    by_venue: BTreeMap<u8, Vec<StoredContract>>,
}

#[derive(Clone)]
struct CachedVenueChain {
    fetched_at: i64,
    spot: f64,
    contracts: Vec<OptionContract>,
}

pub struct OptionsStore {
    http: reqwest::Client,
    dir: PathBuf,
    chains: Mutex<HashMap<(String, u8), CachedVenueChain>>,
    history: Mutex<HashMap<String, Vec<SnapshotRecord>>>,
    flow: Arc<OptionsFlowCollector>,
    rec_config: Mutex<OptionsRecorderConfig>,
    rec_tx: watch::Sender<Vec<String>>,
    rec_wake: Arc<Notify>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn clean_asset(raw: &str) -> String {
    let mut up = raw.trim().to_uppercase();
    // Strip exchange prefix like "BYBIT:SOLUSDT" or "BINANCE:BTCUSDT.P"
    if let Some((_, tail)) = up.rsplit_once(':') {
        up = tail.to_string();
    }
    if let Some((head, _)) = up.split_once('.') {
        up = head.to_string();
    }
    if let Some((head, _)) = up.split_once('-') {
        up = head.to_string();
    }
    if let Some((head, _)) = up.split_once('_') {
        up = head.to_string();
    }
    for suf in ["USDT", "USDC", "FDUSD", "BUSD", "USD", "PERP"] {
        if let Some(stem) = up.strip_suffix(suf) {
            if !stem.is_empty() {
                up = stem.to_string();
                break;
            }
        }
    }
    let up = up.strip_prefix("1000").unwrap_or(&up);
    match up {
        "XBT" => "BTC".to_string(),
        other => other.to_string(),
    }
}

pub fn parse_venues(raw: Option<&str>) -> u8 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return VENUE_DERIBIT | VENUE_BYBIT | VENUE_OKX;
    };
    if let Ok(mask) = s.parse::<u8>() {
        return (mask & 0x0f).max(1);
    }
    let mut mask = 0u8;
    for tok in s.split(',') {
        match tok.trim().to_ascii_lowercase().as_str() {
            "deribit" => mask |= VENUE_DERIBIT,
            "bybit" => mask |= VENUE_BYBIT,
            "okx" => mask |= VENUE_OKX,
            "binance" => mask |= VENUE_BINANCE,
            _ => {}
        }
    }
    if mask == 0 {
        VENUE_DERIBIT | VENUE_BYBIT | VENUE_OKX
    } else {
        mask
    }
}

pub fn parse_interval_ms(raw: Option<&str>) -> i64 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 300_000;
    };
    if let Ok(ms) = s.parse::<i64>() {
        return ms.clamp(60_000, 86_400_000);
    }
    match s.to_ascii_lowercase().as_str() {
        "1m" => 60_000,
        "3m" => 180_000,
        "5m" => 300_000,
        "15m" => 900_000,
        "30m" => 1_800_000,
        "1h" => 3_600_000,
        "2h" => 7_200_000,
        "4h" => 14_400_000,
        "6h" => 21_600_000,
        "12h" => 43_200_000,
        "1d" => 86_400_000,
        _ => 300_000,
    }
}

/// Parse date string `DDMMMYY` (e.g. `24DEC26`, `4JUL25`) at 08:00:00 UTC into epoch ms.
pub fn parse_ddmmmyy_utc8(token: &str) -> Option<i64> {
    let up = token.trim().to_ascii_uppercase();
    if up.len() < 6 || up.len() > 7 {
        return None;
    }
    let split = up.len() - 5;
    let day: u32 = up[..split].parse().ok()?;
    let mon_str = &up[split..split + 3];
    let yy: i32 = up[split + 3..].parse().ok()?;
    let month: u32 = match mon_str {
        "JAN" => 1,
        "FEB" => 2,
        "MAR" => 3,
        "APR" => 4,
        "MAY" => 5,
        "JUN" => 6,
        "JUL" => 7,
        "AUG" => 8,
        "SEP" => 9,
        "OCT" => 10,
        "NOV" => 11,
        "DEC" => 12,
        _ => return None,
    };
    ymd_hms_utc_ms(2000 + yy, month, day, 8, 0, 0)
}

/// Parse `YYMMDD` (e.g. `261224`) at 08:00:00 UTC into epoch ms.
pub fn parse_yymmdd_utc8(token: &str) -> Option<i64> {
    let s = token.trim();
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let yy: i32 = s[0..2].parse().ok()?;
    let month: u32 = s[2..4].parse().ok()?;
    let day: u32 = s[4..6].parse().ok()?;
    ymd_hms_utc_ms(2000 + yy, month, day, 8, 0, 0)
}

/// Howard Hinnant civil-from-days inverse -> Unix epoch ms (pure integer math, no chrono dep).
fn ymd_hms_utc_ms(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year as i64 - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let secs = days * 86_400 + (hour as i64) * 3600 + (min as i64) * 60 + sec as i64;
    Some(secs * 1000)
}

fn parse_f64_field(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

/// Infer finest strike step so near-spot half-step strikes (e.g. BTC $500 strikes
/// beside $1000 outer strikes) never round onto neighboring rows.
pub fn infer_strike_step(cols: &[(i64, Vec<(f64, f64)>)], spot: f64) -> f64 {
    let mut strikes: Vec<f64> = Vec::new();
    for (_, lvls) in cols {
        for &(k, _) in lvls {
            if k.is_finite() && k > 0.0 {
                strikes.push(k);
            }
        }
    }
    strikes.sort_by(|a, b| a.total_cmp(b));
    strikes.dedup_by(|a, b| (*a - *b).abs() <= 1e-9 * a.abs().max(1.0));
    if strikes.len() < 2 {
        return if spot > 10_000.0 {
            500.0
        } else if spot > 1_000.0 {
            10.0
        } else if spot > 20.0 {
            1.0
        } else {
            0.05
        };
    }
    let lo = strikes[0];
    let hi = strikes[strikes.len() - 1];
    let min_gap = strikes
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 1e-6)
        .min_by(|a, b| a.total_cmp(b))
        .unwrap_or(1.0);
    // Keep row count comfortably within GPU texture limits (max 2048 rows).
    let mut step = min_gap;
    while step > 0.0 && ((hi - lo) / step).ceil() > 2048.0 {
        step *= 2.0;
    }
    step
}

/// Pack heatmap columns into little-endian f64 bytes:
/// `[step, spot, col_count, (time_ms, strike_count, k0, v0, k1, v1, ...), ...]`
pub fn pack_options_heatmap_bin(step: f64, spot: f64, cols: &[(i64, Vec<(f64, f64)>)]) -> Vec<u8> {
    let total_floats = 3 + cols.iter().map(|(_, l)| 2 + l.len() * 2).sum::<usize>();
    let mut bytes = Vec::with_capacity(total_floats * 8);
    bytes.extend_from_slice(&step.to_le_bytes());
    bytes.extend_from_slice(&spot.to_le_bytes());
    bytes.extend_from_slice(&(cols.len() as f64).to_le_bytes());
    for (t, levels) in cols {
        bytes.extend_from_slice(&(*t as f64).to_le_bytes());
        bytes.extend_from_slice(&(levels.len() as f64).to_le_bytes());
        for &(k, v) in levels {
            bytes.extend_from_slice(&k.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    bytes
}

pub struct OptionsHeatResponse {
    pub asset: String,
    pub metric: OptionMetric,
    pub expiry: ExpiryFilter,
    pub basis: OptionBasis,
    pub dealer_pct: f64,
    pub spot: f64,
    pub step: f64,
    pub venues_used: Vec<&'static str>,
    pub columns: Vec<(i64, Vec<(f64, f64)>)>,
}

impl OptionsStore {
    pub fn new(http: reqwest::Client, data_dir: &Path) -> Self {
        let dir = data_dir.join("options-history");
        let _ = std::fs::create_dir_all(&dir);
        let cfg_path = dir.join("config.json");
        let rec_cfg = std::fs::read(&cfg_path)
            .ok()
            .and_then(|b| serde_json::from_slice::<OptionsRecorderConfig>(&b).ok())
            .and_then(|c| c.normalized().ok())
            .unwrap_or_default();
        let (rec_tx, _) = watch::channel(rec_cfg.active_assets());
        let flow = Arc::new(OptionsFlowCollector::new(&dir));
        Self {
            http,
            dir,
            chains: Mutex::new(HashMap::new()),
            history: Mutex::new(HashMap::new()),
            flow,
            rec_config: Mutex::new(rec_cfg),
            rec_tx,
            rec_wake: Arc::new(Notify::new()),
        }
    }

    fn config_path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    fn history_path(&self, asset: &str) -> PathBuf {
        self.dir.join(format!("{}.json", asset.to_ascii_lowercase()))
    }

    /// Extract optionable base assets from Admin's orderbook-recorded pairs (`RecordKind::Book`).
    pub async fn book_optionable_assets(recorder: &Recorder) -> Vec<String> {
        let cfg = recorder.config().await;
        let mut set = BTreeSet::new();
        for p in &cfg.pairs {
            if p.kinds.contains(&RecordKind::Book) {
                let a = clean_asset(&p.symbol);
                if is_optionable_asset(&a) {
                    set.insert(a);
                }
            }
        }
        set.into_iter().collect()
    }

    /// Start the 24/7 background Options snapshot recorder and Phase 2 Dealer Flow WS collector.
    /// If `<data_dir>/options-history/config.json` does not exist yet, auto-seeds its asset list
    /// from Admin's currently ticked Order Book pairs (falling back to BTC/ETH/SOL/XRP if none).
    pub fn start_background_recorder(
        self: &Arc<Self>,
        doh: Arc<Doh>,
        recorder: Arc<Recorder>,
    ) {
        let store = Arc::clone(self);
        tokio::spawn(async move {
            if !store.config_path().exists() {
                let seeded = Self::book_optionable_assets(&recorder).await;
                if !seeded.is_empty() {
                    let next = OptionsRecorderConfig {
                        enabled: true,
                        assets: seeded,
                        retention_days: DEFAULT_RETENTION_DAYS,
                        interval_secs: DEFAULT_INTERVAL_SECS,
                    };
                    let _ = store.save_recorder_config(next).await;
                } else {
                    let cur = store.rec_config.lock().await.clone();
                    let _ = store.save_recorder_config(cur).await;
                }
            }
            let rx = store.rec_tx.subscribe();
            store.flow.spawn(doh, rx);

            // Warm initial sample shortly after boot so new deploys record immediately.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6)) => {}
                _ = store.rec_wake.notified() => {}
            }

            loop {
                let cfg = store.rec_config.lock().await.clone();
                if cfg.enabled && !cfg.assets.is_empty() {
                    for asset in &cfg.assets {
                        store.record_snapshot_once(asset).await;
                    }
                }
                let wait = Duration::from_secs(cfg.interval_secs.clamp(60, 3600));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = store.rec_wake.notified() => {}
                }
            }
        });
    }

    /// Fetch Deribit + Bybit + OKX for `asset` and append one compact snapshot to disk.
    pub async fn record_snapshot_once(&self, asset: &str) -> bool {
        let asset = clean_asset(asset);
        if !is_optionable_asset(&asset) {
            return false;
        }
        let now = now_ms();
        let (r_der, r_byb, r_okx) = tokio::join!(
            self.get_venue_chain(&asset, VENUE_DERIBIT, now),
            self.get_venue_chain(&asset, VENUE_BYBIT, now),
            self.get_venue_chain(&asset, VENUE_OKX, now),
        );
        let mut live_by_venue: BTreeMap<u8, Vec<StoredContract>> = BTreeMap::new();
        let mut spot = 0.0f64;
        for (bit, res) in [
            (VENUE_DERIBIT, r_der),
            (VENUE_BYBIT, r_byb),
            (VENUE_OKX, r_okx),
        ] {
            if let Some((s, cs)) = res {
                if s > 0.0 && spot <= 0.0 {
                    spot = s;
                }
                if !cs.is_empty() {
                    live_by_venue.insert(bit, cs.iter().map(StoredContract::from).collect());
                }
            }
        }
        if live_by_venue.is_empty() || !(spot > 0.0) {
            return false;
        }
        let _ = self.load_history(&asset).await;
        let _ = self
            .append_history(
                &asset,
                SnapshotRecord {
                    t: now,
                    spot,
                    by_venue: live_by_venue,
                },
                now,
            )
            .await;
        true
    }

    pub async fn save_recorder_config(
        &self,
        next: OptionsRecorderConfig,
    ) -> Result<OptionsRecorderConfig, String> {
        let clean = next.normalized()?;
        let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
        let path = self.config_path();
        let tmp = path.with_extension("json.tmp");
        tokio::fs::write(&tmp, bytes)
            .await
            .map_err(|e| format!("failed to write options recorder config: {e}"))?;
        tokio::fs::rename(&tmp, &path)
            .await
            .map_err(|e| format!("failed to save options recorder config: {e}"))?;
        {
            let mut guard = self.rec_config.lock().await;
            *guard = clean.clone();
        }
        let _ = self.rec_tx.send(clean.active_assets());
        self.rec_wake.notify_one();
        Ok(clean)
    }

    pub async fn prune_history(&self) -> (usize, u64) {
        let now = now_ms();
        let retention_days = self.rec_config.lock().await.retention_days.max(1);
        let cutoff = now - (retention_days as i64) * 86_400_000;
        let max_cols = ((retention_days as usize) * 288).max(720);
        let mut removed_snaps = 0usize;
        let mut bytes_freed = 0u64;

        for &asset in SUPPORTED_OPTION_ASSETS {
            let path = self.history_path(asset);
            if !path.exists() {
                continue;
            }
            let before_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let _ = self.load_history(asset).await;
            let updated = {
                let mut guard = self.history.lock().await;
                let Some(entry) = guard.get_mut(asset) else {
                    continue;
                };
                let before_len = entry.len();
                entry.retain(|r| r.t >= cutoff);
                if entry.len() > max_cols {
                    let drop = entry.len() - max_cols;
                    entry.drain(0..drop);
                }
                let dropped = before_len.saturating_sub(entry.len());
                removed_snaps += dropped;
                if dropped == 0 {
                    None
                } else {
                    Some(entry.clone())
                }
            };
            if let Some(list) = updated {
                if let Ok(bytes) = serde_json::to_vec(&list) {
                    let tmp = path.with_extension("json.tmp");
                    if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                        let _ = tokio::fs::rename(&tmp, &path).await;
                        bytes_freed += before_bytes.saturating_sub(bytes.len() as u64);
                    }
                }
            }
        }
        self.flow.flush().await;
        (removed_snaps, bytes_freed)
    }

    pub async fn recorder_status(&self, book_assets: Vec<String>) -> Value {
        let cfg = self.rec_config.lock().await.clone();
        let flow_status = self.flow.status().await;
        let mut total_bytes = flow_status.bytes;
        let mut asset_rows = Vec::new();
        for &asset in SUPPORTED_OPTION_ASSETS {
            let path = self.history_path(asset);
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            total_bytes += bytes;
            let list = if bytes > 0 {
                self.load_history(asset).await
            } else {
                Vec::new()
            };
            let columns = list.len();
            let last_write = list.last().map(|r| r.t);
            let ticked = cfg.assets.iter().any(|a| a == asset);
            asset_rows.push(json!({
                "asset": asset,
                "ticked": ticked,
                "recording": cfg.enabled && ticked,
                "columns": columns,
                "bytes": bytes,
                "lastWrite": last_write,
            }));
        }
        json!({
            "config": cfg,
            "supportedAssets": SUPPORTED_OPTION_ASSETS,
            "bookAssets": book_assets,
            "assets": asset_rows,
            "diskBytes": total_bytes,
            "dealerFlow": flow_status,
        })
    }

    async fn load_history(&self, asset: &str) -> Vec<SnapshotRecord> {
        {
            let guard = self.history.lock().await;
            if let Some(list) = guard.get(asset) {
                return list.clone();
            }
        }
        let path = self.history_path(asset);
        let loaded = tokio::fs::read(&path)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<SnapshotRecord>>(&bytes).ok())
            .unwrap_or_default();
        let mut guard = self.history.lock().await;
        guard.entry(asset.to_string()).or_insert_with(|| loaded.clone());
        loaded
    }

    async fn append_history(&self, asset: &str, snap: SnapshotRecord, now: i64) -> Vec<SnapshotRecord> {
        let bucket = (snap.t / SNAPSHOT_STEP_MS) * SNAPSHOT_STEP_MS;
        let mut next_snap = snap;
        next_snap.t = bucket;

        let retention_days = self.rec_config.lock().await.retention_days.max(1);
        let max_age_ms = (retention_days as i64) * 86_400_000;
        let max_cols = ((retention_days as usize) * 288).max(720);

        let list = {
            let mut guard = self.history.lock().await;
            let entry = guard.entry(asset.to_string()).or_default();
            if let Some(last) = entry.last_mut().filter(|r| r.t == bucket) {
                last.spot = next_snap.spot;
                for (v, cs) in next_snap.by_venue {
                    last.by_venue.insert(v, cs);
                }
            } else {
                entry.push(next_snap);
            }
            let cutoff = now - max_age_ms;
            entry.retain(|r| r.t >= cutoff);
            if entry.len() > max_cols {
                let drop = entry.len() - max_cols;
                entry.drain(0..drop);
            }
            entry.clone()
        };

        // Persist asynchronously (best-effort; never fail query on disk hiccup).
        let path = self.history_path(asset);
        if let Ok(bytes) = serde_json::to_vec(&list) {
            let tmp = path.with_extension("json.tmp");
            if tokio::fs::write(&tmp, bytes).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &path).await;
            }
        }
        list
    }

    async fn fetch_bybit(&self, asset: &str) -> Option<(f64, Vec<OptionContract>)> {
        if !matches!(asset, "BTC" | "ETH" | "SOL" | "XRP") {
            return None;
        }
        let url = format!("https://api.bybit.com/v5/market/tickers?category=option&baseCoin={asset}");
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let list = body.get("result")?.get("list")?.as_array()?;
        let mut spot = 0.0f64;
        let mut out = Vec::with_capacity(list.len());
        for row in list {
            let Some(sym) = row.get("symbol").and_then(Value::as_str) else {
                continue;
            };
            // Format: BTC-26MAR27-95000-P-USDT or SOL-24DEC26-48-C-USDT
            let parts: Vec<&str> = sym.split('-').collect();
            if parts.len() < 4 {
                continue;
            }
            let Some(expiry_ms) = parse_ddmmmyy_utc8(parts[1]) else {
                continue;
            };
            let Ok(strike) = parts[2].parse::<f64>() else {
                continue;
            };
            let is_call = match parts[3] {
                "C" => true,
                "P" => false,
                _ => continue,
            };
            let oi = parse_f64_field(row.get("openInterest").unwrap_or(&Value::Null));
            let mark_iv_raw = parse_f64_field(row.get("markIv").unwrap_or(&Value::Null));
            // Bybit sends decimal IV (e.g. 0.734 -> 73.4%).
            let mark_iv = if mark_iv_raw > 0.0 && mark_iv_raw <= 10.0 {
                mark_iv_raw * 100.0
            } else {
                mark_iv_raw
            };
            let und = parse_f64_field(row.get("underlyingPrice").unwrap_or(&Value::Null));
            let idx = parse_f64_field(row.get("indexPrice").unwrap_or(&Value::Null));
            let s = if und > 0.0 { und } else { idx };
            if s > 0.0 && spot <= 0.0 {
                spot = s;
            }
            out.push(OptionContract {
                strike,
                expiry_ms,
                is_call,
                oi,
                mark_iv,
                underlying_price: s,
                multiplier: 1.0,
            });
        }
        if out.is_empty() { None } else { Some((spot, out)) }
    }

    async fn fetch_deribit(&self, asset: &str) -> Option<(f64, Vec<OptionContract>)> {
        let currency = match asset {
            "BTC" => "BTC",
            "ETH" => "ETH",
            "SOL" | "XRP" | "BNB" | "PAXG" | "MATIC" => "USDC",
            _ => return None,
        };
        let url = format!(
            "https://www.deribit.com/api/v2/public/get_book_summary_by_currency?currency={currency}&kind=option"
        );
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let list = body.get("result")?.as_array()?;
        let prefix_dash = format!("{asset}-");
        let prefix_usdc = format!("{asset}_USDC-");
        let mut spot = 0.0f64;
        let mut out = Vec::new();
        for row in list {
            let Some(name) = row.get("instrument_name").and_then(Value::as_str) else {
                continue;
            };
            if !(name.starts_with(&prefix_dash) || name.starts_with(&prefix_usdc)) {
                continue;
            }
            // Format: BTC-27JUN25-100000-C or SOL_USDC-27JUN25-150-P
            let parts: Vec<&str> = name.split('-').collect();
            if parts.len() != 4 {
                continue;
            }
            let Some(expiry_ms) = parse_ddmmmyy_utc8(parts[1]) else {
                continue;
            };
            let Ok(strike) = parts[2].parse::<f64>() else {
                continue;
            };
            let is_call = match parts[3] {
                "C" => true,
                "P" => false,
                _ => continue,
            };
            let oi = parse_f64_field(row.get("open_interest").unwrap_or(&Value::Null));
            let mark_iv = parse_f64_field(row.get("mark_iv").unwrap_or(&Value::Null));
            let s = parse_f64_field(row.get("underlying_price").unwrap_or(&Value::Null));
            if s > 0.0 && spot <= 0.0 {
                spot = s;
            }
            out.push(OptionContract {
                strike,
                expiry_ms,
                is_call,
                oi,
                mark_iv,
                underlying_price: s,
                multiplier: 1.0,
            });
        }
        if out.is_empty() { None } else { Some((spot, out)) }
    }

    async fn fetch_okx(&self, asset: &str) -> Option<(f64, Vec<OptionContract>)> {
        if !matches!(asset, "BTC" | "ETH") {
            return None;
        }
        let family = format!("{asset}-USD");
        let summary_url = format!("https://www.okx.com/api/v5/public/opt-summary?instFamily={family}");
        let oi_url = format!("https://www.okx.com/api/v5/public/open-interest?instType=OPTION&instFamily={family}");
        let idx_url = format!("https://www.okx.com/api/v5/market/index-tickers?instId={asset}-USD");

        let (sum_r, oi_r, idx_r) = tokio::join!(
            self.http.get(&summary_url).timeout(Duration::from_secs(8)).send(),
            self.http.get(&oi_url).timeout(Duration::from_secs(8)).send(),
            self.http.get(&idx_url).timeout(Duration::from_secs(8)).send(),
        );
        let sum_json: Value = sum_r.ok()?.json().await.ok()?;
        let oi_json: Value = oi_r.ok()?.json().await.ok()?;
        let idx_json: Option<Value> = match idx_r {
            Ok(r) => r.json().await.ok(),
            Err(_) => None,
        };
        let spot = idx_json
            .as_ref()
            .and_then(|j| j.get("data")?.as_array()?.first()?.get("idxPx"))
            .map(parse_f64_field)
            .unwrap_or(0.0);

        let mut oi_map: HashMap<String, f64> = HashMap::new();
        if let Some(arr) = oi_json.get("data").and_then(Value::as_array) {
            for row in arr {
                if let Some(id) = row.get("instId").and_then(Value::as_str) {
                    let oi = parse_f64_field(row.get("oiCcy").unwrap_or(&Value::Null));
                    oi_map.insert(id.to_string(), oi);
                }
            }
        }
        let list = sum_json.get("data")?.as_array()?;
        let mut out = Vec::with_capacity(list.len());
        for row in list {
            let Some(id) = row.get("instId").and_then(Value::as_str) else {
                continue;
            };
            // Format: BTC-USD-250627-100000-C
            let parts: Vec<&str> = id.split('-').collect();
            if parts.len() != 5 {
                continue;
            }
            let Some(expiry_ms) = parse_yymmdd_utc8(parts[2]) else {
                continue;
            };
            let Ok(strike) = parts[3].parse::<f64>() else {
                continue;
            };
            let is_call = match parts[4] {
                "C" => true,
                "P" => false,
                _ => continue,
            };
            let oi = oi_map.get(id).copied().unwrap_or(0.0);
            let iv_raw = parse_f64_field(row.get("markVol").unwrap_or(&Value::Null));
            let mark_iv = if iv_raw > 0.0 && iv_raw <= 10.0 { iv_raw * 100.0 } else { iv_raw };
            out.push(OptionContract {
                strike,
                expiry_ms,
                is_call,
                oi,
                mark_iv,
                underlying_price: spot,
                multiplier: 1.0,
            });
        }
        if out.is_empty() { None } else { Some((spot, out)) }
    }

    async fn fetch_binance(&self, asset: &str) -> Option<(f64, Vec<OptionContract>)> {
        if !matches!(asset, "BTC" | "ETH" | "BNB" | "SOL" | "XRP" | "DOGE") {
            return None;
        }
        let mark_resp = self
            .http
            .get("https://eapi.binance.com/eapi/v1/mark")
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        if !mark_resp.status().is_success() {
            return None;
        }
        let mark_list: Value = mark_resp.json().await.ok()?;
        let arr = mark_list.as_array()?;
        let prefix = format!("{asset}-");
        let mut expiries: BTreeMap<String, i64> = BTreeMap::new();
        let mut marks: Vec<(String, f64, i64, bool, f64)> = Vec::new();
        for row in arr {
            let Some(sym) = row.get("symbol").and_then(Value::as_str) else {
                continue;
            };
            if !sym.starts_with(&prefix) {
                continue;
            }
            let parts: Vec<&str> = sym.split('-').collect();
            if parts.len() != 4 {
                continue;
            }
            let Some(exp_ms) = parse_yymmdd_utc8(parts[1]) else {
                continue;
            };
            let Ok(strike) = parts[2].parse::<f64>() else {
                continue;
            };
            let is_call = match parts[3] {
                "C" => true,
                "P" => false,
                _ => continue,
            };
            let iv_raw = parse_f64_field(row.get("markIV").unwrap_or(&Value::Null));
            let mark_iv = if iv_raw > 0.0 && iv_raw <= 10.0 { iv_raw * 100.0 } else { iv_raw };
            expiries.insert(parts[1].to_string(), exp_ms);
            marks.push((sym.to_string(), strike, exp_ms, is_call, mark_iv));
        }
        if marks.is_empty() {
            return None;
        }
        // Fetch index price + OI for up to 6 nearest expiries.
        let idx_url = format!("https://eapi.binance.com/eapi/v1/index?underlying={asset}USDT");
        let spot = match self.http.get(&idx_url).timeout(Duration::from_secs(6)).send().await {
            Ok(r) => r
                .json::<Value>()
                .await
                .ok()
                .map(|j| parse_f64_field(j.get("indexPrice").unwrap_or(&Value::Null)))
                .unwrap_or(0.0),
            Err(_) => 0.0,
        };
        let mut exp_list: Vec<(String, i64)> = expiries.into_iter().collect();
        exp_list.sort_by_key(|(_, ms)| *ms);
        exp_list.truncate(6);

        let mut oi_map: HashMap<String, f64> = HashMap::new();
        for (exp_str, _) in exp_list {
            let url = format!(
                "https://eapi.binance.com/eapi/v1/openInterest?underlyingAsset={asset}&expiration={exp_str}"
            );
            if let Ok(r) = self.http.get(&url).timeout(Duration::from_secs(6)).send().await {
                if let Ok(j) = r.json::<Value>().await {
                    if let Some(items) = j.as_array() {
                        for it in items {
                            if let Some(sym) = it.get("symbol").and_then(Value::as_str) {
                                let oi = parse_f64_field(it.get("sumOpenInterest").unwrap_or(&Value::Null));
                                oi_map.insert(sym.to_string(), oi);
                            }
                        }
                    }
                }
            }
        }

        let out: Vec<OptionContract> = marks
            .into_iter()
            .map(|(sym, strike, expiry_ms, is_call, mark_iv)| OptionContract {
                strike,
                expiry_ms,
                is_call,
                oi: oi_map.get(&sym).copied().unwrap_or(0.0),
                mark_iv,
                underlying_price: spot,
                multiplier: 1.0,
            })
            .collect();
        Some((spot, out))
    }

    async fn get_venue_chain(&self, asset: &str, venue: u8, now: i64) -> Option<(f64, Vec<OptionContract>)> {
        let key = (asset.to_string(), venue);
        {
            let guard = self.chains.lock().await;
            if let Some(hit) = guard.get(&key) {
                if now - hit.fetched_at < CHAIN_TTL_MS {
                    return Some((hit.spot, hit.contracts.clone()));
                }
            }
        }
        let fetched = match venue {
            VENUE_DERIBIT => self.fetch_deribit(asset).await,
            VENUE_BYBIT => self.fetch_bybit(asset).await,
            VENUE_OKX => self.fetch_okx(asset).await,
            VENUE_BINANCE => self.fetch_binance(asset).await,
            _ => None,
        };
        if let Some((spot, contracts)) = fetched {
            self.chains.lock().await.insert(
                key,
                CachedVenueChain {
                    fetched_at: now,
                    spot,
                    contracts: contracts.clone(),
                },
            );
            Some((spot, contracts))
        } else {
            // Serve stale cached data if upstream transiently timed out.
            let guard = self.chains.lock().await;
            guard.get(&key).map(|c| (c.spot, c.contracts.clone()))
        }
    }

    pub async fn query(&self, q: &OptionsHeatQuery) -> OptionsHeatResponse {
        let asset = clean_asset(q.asset.as_deref().unwrap_or("BTC"));
        let metric = OptionMetric::from_key(q.metric.as_deref().unwrap_or("netGex"));
        let expiry = ExpiryFilter::from_key(q.expiry.as_deref().unwrap_or("all"));
        let basis = OptionBasis::from_key(q.basis.as_deref().unwrap_or("naive"));
        let venues_mask = parse_venues(q.venues.as_deref());
        let interval_ms = parse_interval_ms(q.interval.as_deref());
        let now = now_ms();

        // Fetch selected venues concurrently.
        let (r_der, r_byb, r_okx, r_bin) = tokio::join!(
            async {
                if (venues_mask & VENUE_DERIBIT) != 0 {
                    self.get_venue_chain(&asset, VENUE_DERIBIT, now).await
                } else {
                    None
                }
            },
            async {
                if (venues_mask & VENUE_BYBIT) != 0 {
                    self.get_venue_chain(&asset, VENUE_BYBIT, now).await
                } else {
                    None
                }
            },
            async {
                if (venues_mask & VENUE_OKX) != 0 {
                    self.get_venue_chain(&asset, VENUE_OKX, now).await
                } else {
                    None
                }
            },
            async {
                if (venues_mask & VENUE_BINANCE) != 0 {
                    self.get_venue_chain(&asset, VENUE_BINANCE, now).await
                } else {
                    None
                }
            },
        );

        let mut live_by_venue: BTreeMap<u8, Vec<StoredContract>> = BTreeMap::new();
        let mut venues_used: Vec<&'static str> = Vec::new();
        let mut spot = 0.0f64;

        for (bit, name, res) in [
            (VENUE_DERIBIT, "deribit", r_der),
            (VENUE_BYBIT, "bybit", r_byb),
            (VENUE_OKX, "okx", r_okx),
            (VENUE_BINANCE, "binance", r_bin),
        ] {
            if let Some((s, cs)) = res {
                if s > 0.0 && spot <= 0.0 {
                    spot = s;
                }
                if !cs.is_empty() {
                    venues_used.push(name);
                    live_by_venue.insert(bit, cs.iter().map(StoredContract::from).collect());
                }
            }
        }

        let _ = self.load_history(&asset).await;
        let history = if !live_by_venue.is_empty() && spot > 0.0 {
            self.append_history(
                &asset,
                SnapshotRecord {
                    t: now,
                    spot,
                    by_venue: live_by_venue,
                },
                now,
            )
            .await
        } else {
            self.load_history(&asset).await
        };

        // Bucket historical records to chart timeframe (keep latest snapshot inside each bar).
        let mut by_bar: BTreeMap<i64, &SnapshotRecord> = BTreeMap::new();
        for rec in &history {
            let bar_t = (rec.t / interval_ms) * interval_ms;
            by_bar.insert(bar_t, rec);
        }

        let (dealer_inv_map, time_cov) = if basis == OptionBasis::DealerFlow {
            let (m, cov) = self.flow.snapshot_for_asset(&asset, now).await;
            (Some(m), cov)
        } else {
            (None, 0.0)
        };

        let mut columns: Vec<(i64, Vec<(f64, f64)>)> = Vec::with_capacity(by_bar.len());
        let mut latest_spot = spot;
        let mut latest_dealer_pct = 0.0f64;
        for (bar_t, rec) in by_bar {
            let mut combined: Vec<OptionContract> = Vec::new();
            for (&vbit, stored) in &rec.by_venue {
                if (venues_mask & vbit) != 0 {
                    combined.extend(stored.iter().map(OptionContract::from));
                }
            }
            if combined.is_empty() {
                continue;
            }
            if rec.spot > 0.0 {
                latest_spot = rec.spot;
            }
            let (levels, dpct) = aggregate_column_with_basis(
                &combined,
                rec.spot,
                rec.t,
                metric,
                expiry,
                basis,
                dealer_inv_map.as_ref(),
                time_cov,
            );
            if !levels.is_empty() {
                latest_dealer_pct = dpct;
                columns.push((bar_t, levels));
            }
        }

        let step = infer_strike_step(&columns, latest_spot);
        OptionsHeatResponse {
            asset,
            metric,
            expiry,
            basis,
            dealer_pct: latest_dealer_pct,
            spot: latest_spot,
            step,
            venues_used,
            columns,
        }
    }

    pub fn to_json(resp: &OptionsHeatResponse) -> Value {
        let cols: Vec<Value> = resp
            .columns
            .iter()
            .map(|(t, lvls)| {
                json!({
                    "t": t,
                    "levels": lvls.iter().map(|(k, v)| [k, v]).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "ok": true,
            "asset": resp.asset,
            "metric": resp.metric.as_key(),
            "expiry": resp.expiry.as_key(),
            "basis": resp.basis.as_key(),
            "dealerPct": (resp.dealer_pct * 10.0).round() / 10.0,
            "spot": resp.spot,
            "step": resp.step,
            "venues": resp.venues_used,
            "columns": cols,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exchange_dates_and_assets() {
        assert_eq!(clean_asset("BYBIT:SOLUSDT"), "SOL");
        assert_eq!(clean_asset("BINANCE:BTCUSDT.P"), "BTC");
        assert_eq!(clean_asset("XBTUSD"), "BTC");

        let d1 = parse_ddmmmyy_utc8("24DEC26").unwrap();
        let d2 = parse_yymmdd_utc8("261224").unwrap();
        assert_eq!(d1, d2);
        // 2026-12-24 08:00:00 UTC
        assert_eq!(d1, 1_798_099_200_000);
    }

    #[test]
    fn binary_pack_round_trip() {
        let cols = vec![(1_700_000_000_000i64, vec![(55.0, -1200.0), (60.0, 3400.0)])];
        let bytes = pack_options_heatmap_bin(5.0, 58.5, &cols);
        assert_eq!(bytes.len(), (3 + 2 + 4) * 8);
        let read_f64 = |i: usize| f64::from_le_bytes(bytes[i * 8..(i + 1) * 8].try_into().unwrap());
        assert_eq!(read_f64(0), 5.0);
        assert_eq!(read_f64(1), 58.5);
        assert_eq!(read_f64(2), 1.0);
        assert_eq!(read_f64(3), 1_700_000_000_000.0);
        assert_eq!(read_f64(4), 2.0);
        assert_eq!(read_f64(5), 55.0);
        assert_eq!(read_f64(6), -1200.0);
    }

    #[tokio::test]
    async fn options_recorder_config_persists_separately_and_prunes_old_snapshots() {
        let dir = std::env::temp_dir().join(format!("muara-optrec-{}", now_ms()));
        let _ = std::fs::create_dir_all(&dir);
        let store = OptionsStore::new(reqwest::Client::new(), &dir);

        let saved = store
            .save_recorder_config(OptionsRecorderConfig {
                enabled: true,
                assets: vec!["solusdt".into(), "BTC".into(), "btc".into()],
                retention_days: 1,
                interval_secs: 300,
            })
            .await
            .unwrap();
        assert_eq!(saved.assets, vec!["BTC", "SOL"]);
        assert_eq!(saved.retention_days, 1);
        assert!(dir.join("options-history/config.json").exists());
        assert!(!dir.join("rec").exists(), "options recorder must never touch orderbook rec/");

        let now = now_ms();
        let old = SnapshotRecord {
            t: now - 3 * 86_400_000,
            spot: 58.0,
            by_venue: BTreeMap::new(),
        };
        let fresh = SnapshotRecord {
            t: now,
            spot: 59.0,
            by_venue: BTreeMap::new(),
        };
        let sol_path = dir.join("options-history/sol.json");
        std::fs::write(&sol_path, serde_json::to_vec(&vec![old, fresh]).unwrap()).unwrap();

        let (removed, _) = store.prune_history().await;
        assert_eq!(removed, 1);
        let status = store.recorder_status(vec!["BTC".into(), "SOL".into()]).await;
        assert_eq!(status["config"]["retentionDays"], 1);
        let sol_row = status["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["asset"] == "SOL")
            .unwrap();
        assert_eq!(sol_row["columns"], 1);
        assert_eq!(sol_row["recording"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
