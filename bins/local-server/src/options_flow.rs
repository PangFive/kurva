//! Phase 2 Dealer Flow accumulator: public WebSocket options trade collector for
//! Deribit and Bybit (zero API keys), persisting signed per-contract dealer inventory
//! under `<data_dir>/options-history/dealer-flow.json`.
//!
//! Sign convention:
//! - Taker BUY  -> dealer is counterparty (SHORT) -> `-amount`
//! - Taker SELL -> dealer is counterparty (LONG)  -> `+amount`
//!
//! Combined with live OI via `muara_core::options_math::reconcile_dealer_weight`
//! (`coverage = time_coverage * recon_quality >= 0.6`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use muara_core::options_math::{contract_flow_key, DealerFlowEntry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex};
use tokio_tungstenite::tungstenite::Message;

use crate::dns::Doh;
use crate::options_feed::parse_ddmmmyy_utc8;

const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
const DERIBIT_WS: &str = "wss://www.deribit.com/ws/api/v2";
const BYBIT_WS: &str = "wss://stream.bybit.com/v5/public/option";
const DERIBIT_REST: &str = "https://www.deribit.com/api/v2/public";
const DERIBIT_HISTORY_REST: &str = "https://history.deribit.com/api/v2/public";
const DERIBIT_PING_EVERY: Duration = Duration::from_secs(25);
const BYBIT_PING_EVERY: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(65);
const BACKOFF_INITIAL: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const MAX_CONTRACTS_PER_ASSET: usize = 2_048;
/// Top gamma-weighted contracts backfilled per Deribit currency from `creation_timestamp`.
const MAX_BACKFILL_CONTRACTS_PER_CURRENCY: usize = 120;
/// Cap pagination per contract (25 * 1000 = 25,000 trades covers full lifetime of virtually all expiries).
const MAX_BACKFILL_PAGES_PER_CONTRACT: usize = 25;
/// Polite pacing between Deribit history pages (~8 req/s, well under Deribit public limits).
const BACKFILL_PAGE_DELAY: Duration = Duration::from_millis(120);
/// Periodic re-scan cadence to backfill newly listed daily/weekly contracts and fill restart gaps.
const BACKFILL_RESCAN_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Flush `dealer-flow.json` every N backfilled contracts so progress persists incrementally.
const BACKFILL_FLUSH_EVERY: usize = 15;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DealerContractInv {
    pub expiry_ms: i64,
    pub strike: f64,
    pub is_call: bool,
    pub inv: f64,
    pub trades: u64,
    pub last_ms: i64,
    /// Contract listing timestamp from Deribit (`creation_timestamp`, ms). `0` if unknown.
    #[serde(default)]
    pub created_at_ms: i64,
    /// Earliest timestamp covered continuously for this contract (ms). `0` if unknown.
    #[serde(default)]
    pub first_ts_ms: i64,
    /// Upper bound of historical backfill applied to `inv` (ms). Live WS trades `<= backfill_to_ms` are skipped.
    #[serde(default)]
    pub backfill_to_ms: i64,
    /// True once Deribit history reached `creation_timestamp` (or `has_more == false`).
    #[serde(default)]
    pub backfill_complete: bool,
}

impl DealerContractInv {
    /// Per-contract lifetime tape coverage (`0.0..=1.0`).
    ///
    /// - `1.0` once full lifetime history from `creation_timestamp` has been backfilled.
    /// - `observed_span / contract_age` when `created_at_ms` is known.
    /// - `0.0` when neither backfill nor birth time is known (prevents short WS closing
    ///   flow from corrupting long-dated OI).
    pub fn coverage_at(&self, now: i64) -> f64 {
        if self.backfill_complete {
            return 1.0;
        }
        if self.created_at_ms > 0 && self.first_ts_ms > 0 {
            let age = (now - self.created_at_ms).max(1) as f64;
            let covered_from = self.first_ts_ms.max(self.created_at_ms);
            let span = (now - covered_from).max(0) as f64;
            return (span / age).clamp(0.0, 1.0);
        }
        0.0
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DealerFlowDisk {
    started_at_ms: i64,
    total_trades: u64,
    /// Per base asset (`"BTC"`, `"SOL"`, ...) -> contract inventory list.
    contracts: BTreeMap<String, Vec<DealerContractInv>>,
}

#[derive(Default)]
struct FlowState {
    started_at_ms: i64,
    total_trades: u64,
    /// asset -> (expiry_ms, strike_micros, is_call) -> entry
    by_asset: HashMap<String, HashMap<(i64, i64, bool), DealerContractInv>>,
    dirty: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DealerFlowStatus {
    pub deribit_connected: bool,
    pub bybit_connected: bool,
    pub started_at_ms: i64,
    pub total_trades: u64,
    pub time_coverage_pct: f64,
    pub tracked_contracts: usize,
    pub backfilled_contracts: usize,
    pub bytes: u64,
}

pub struct OptionsFlowCollector {
    path: PathBuf,
    state: Mutex<FlowState>,
    deribit_up: AtomicBool,
    bybit_up: AtomicBool,
}

impl OptionsFlowCollector {
    pub fn new(options_dir: &Path) -> Self {
        let path = options_dir.join("dealer-flow.json");
        let now = now_ms();
        let disk: DealerFlowDisk = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| DealerFlowDisk {
                started_at_ms: now,
                total_trades: 0,
                contracts: BTreeMap::new(),
            });

        let mut by_asset: HashMap<String, HashMap<(i64, i64, bool), DealerContractInv>> = HashMap::new();
        for (asset, list) in disk.contracts {
            let map = by_asset.entry(asset).or_default();
            for item in list {
                if item.expiry_ms > now && item.inv.is_finite() {
                    let key = contract_flow_key(item.expiry_ms, item.strike, item.is_call);
                    map.insert(key, item);
                }
            }
        }

        let started_at_ms = if disk.started_at_ms > 0 { disk.started_at_ms } else { now };
        Self {
            path,
            state: Mutex::new(FlowState {
                started_at_ms,
                total_trades: disk.total_trades,
                by_asset,
                dirty: false,
            }),
            deribit_up: AtomicBool::new(false),
            bybit_up: AtomicBool::new(false),
        }
    }

    /// Record one signed dealer trade delta (`taker_buy = true` -> dealer short `-size`, `false` -> `+size`).
    pub async fn record_trade(
        &self,
        asset: &str,
        expiry_ms: i64,
        strike: f64,
        is_call: bool,
        taker_buy: bool,
        size_coin: f64,
        ts_ms: i64,
    ) {
        if !(size_coin > 0.0 && size_coin.is_finite() && strike > 0.0 && strike.is_finite()) {
            return;
        }
        let now = if ts_ms > 0 { ts_ms } else { now_ms() };
        if expiry_ms <= now {
            return;
        }
        let delta = if taker_buy { -size_coin } else { size_coin };
        let key = contract_flow_key(expiry_ms, strike, is_call);
        let mut guard = self.state.lock().await;
        if guard.started_at_ms <= 0 {
            guard.started_at_ms = now;
        }
        guard.total_trades = guard.total_trades.saturating_add(1);
        let map = guard.by_asset.entry(asset.to_string()).or_default();
        if !map.contains_key(&key) && map.len() >= MAX_CONTRACTS_PER_ASSET {
            map.retain(|_, v| v.expiry_ms > now);
        }
        let entry = map.entry(key).or_insert(DealerContractInv {
            expiry_ms,
            strike,
            is_call,
            inv: 0.0,
            trades: 0,
            last_ms: now,
            created_at_ms: 0,
            first_ts_ms: now,
            backfill_to_ms: 0,
            backfill_complete: false,
        });
        if entry.backfill_to_ms > 0 && now <= entry.backfill_to_ms {
            return;
        }
        if entry.first_ts_ms <= 0 || now < entry.first_ts_ms {
            entry.first_ts_ms = now;
        }
        entry.inv += delta;
        entry.trades = entry.trades.saturating_add(1);
        if now > entry.last_ms {
            entry.last_ms = now;
        }
        guard.dirty = true;
    }

    /// Return per-contract `(inv, coverage)` map for `asset` at `now`.
    pub async fn snapshot_for_asset(
        &self,
        asset: &str,
        now: i64,
    ) -> HashMap<(i64, i64, bool), DealerFlowEntry> {
        let guard = self.state.lock().await;
        let mut out = HashMap::new();
        if let Some(map) = guard.by_asset.get(asset) {
            for (&k, v) in map {
                if v.expiry_ms > now && v.inv.is_finite() && v.inv != 0.0 {
                    out.insert(
                        k,
                        DealerFlowEntry {
                            inv: v.inv,
                            coverage: v.coverage_at(now),
                        },
                    );
                }
            }
        }
        out
    }

    pub async fn status(&self) -> DealerFlowStatus {
        let now = now_ms();
        let guard = self.state.lock().await;
        let mut tracked_contracts = 0usize;
        let mut backfilled_contracts = 0usize;
        let mut covered_contracts = 0usize;
        for m in guard.by_asset.values() {
            for c in m.values() {
                if c.expiry_ms > now {
                    tracked_contracts += 1;
                    if c.backfill_complete {
                        backfilled_contracts += 1;
                    }
                    if c.coverage_at(now) >= 0.6 {
                        covered_contracts += 1;
                    }
                }
            }
        }
        let cov_pct = if tracked_contracts > 0 {
            ((covered_contracts as f64 / tracked_contracts as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        DealerFlowStatus {
            deribit_connected: self.deribit_up.load(Ordering::Relaxed),
            bybit_connected: self.bybit_up.load(Ordering::Relaxed),
            started_at_ms: guard.started_at_ms,
            total_trades: guard.total_trades,
            time_coverage_pct: cov_pct,
            tracked_contracts,
            backfilled_contracts,
            bytes,
        }
    }

    /// Persist dirty inventory to disk and prune expired contracts.
    pub async fn flush(&self) {
        let now = now_ms();
        let disk = {
            let mut guard = self.state.lock().await;
            for map in guard.by_asset.values_mut() {
                map.retain(|_, v| v.expiry_ms > now);
            }
            if !guard.dirty {
                return;
            }
            guard.dirty = false;
            let mut contracts = BTreeMap::new();
            for (asset, map) in &guard.by_asset {
                let list: Vec<DealerContractInv> = map.values().cloned().collect();
                if !list.is_empty() {
                    contracts.insert(asset.clone(), list);
                }
            }
            DealerFlowDisk {
                started_at_ms: guard.started_at_ms,
                total_trades: guard.total_trades,
                contracts,
            }
        };
        if let Ok(bytes) = serde_json::to_vec(&disk) {
            let tmp = self.path.with_extension("json.tmp");
            if tokio::fs::write(&tmp, bytes).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &self.path).await;
            }
        }
    }

    /// Spawn Deribit + Bybit public WebSocket loops, Deribit lifetime historical trade backfill,
    /// and periodic disk flusher. Automatically re-subscribes whenever `assets_rx` changes.
    pub fn spawn(
        self: &Arc<Self>,
        http: reqwest::Client,
        doh: Arc<Doh>,
        assets_rx: watch::Receiver<Vec<String>>,
    ) {
        let flusher = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(FLUSH_INTERVAL);
            loop {
                tick.tick().await;
                flusher.flush().await;
            }
        });

        let der_self = Arc::clone(self);
        let der_doh = Arc::clone(&doh);
        let der_rx = assets_rx.clone();
        tokio::spawn(async move {
            der_self.run_deribit_loop(der_doh, der_rx).await;
        });

        let byb_self = Arc::clone(self);
        let byb_doh = Arc::clone(&doh);
        let byb_rx = assets_rx.clone();
        tokio::spawn(async move {
            byb_self.run_bybit_loop(byb_doh, byb_rx).await;
        });

        let bf_self = Arc::clone(self);
        tokio::spawn(async move {
            bf_self.run_deribit_backfill_loop(http, assets_rx).await;
        });
    }

    async fn run_deribit_backfill_loop(
        &self,
        http: reqwest::Client,
        mut assets_rx: watch::Receiver<Vec<String>>,
    ) {
        // Brief boot delay so live WS sockets connect first.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            res = assets_rx.changed() => {
                if res.is_err() { return; }
            }
        }
        loop {
            let assets = assets_rx.borrow().clone();
            if !assets.is_empty() {
                self.backfill_deribit_assets(&http, &assets).await;
            }
            tokio::select! {
                _ = tokio::time::sleep(BACKFILL_RESCAN_INTERVAL) => {}
                res = assets_rx.changed() => {
                    if res.is_err() { return; }
                }
            }
        }
    }

    async fn backfill_deribit_assets(&self, http: &reqwest::Client, assets: &[String]) {
        let currencies = deribit_currencies(assets);
        for cur in currencies {
            self.backfill_deribit_currency(http, &cur, assets).await;
        }
        self.flush().await;
    }

    async fn backfill_deribit_currency(
        &self,
        http: &reqwest::Client,
        currency: &str,
        allowed_assets: &[String],
    ) {
        let now = now_ms();
        // 1. Fetch active instruments for creation_timestamp.
        let inst_url = format!(
            "{DERIBIT_REST}/get_instruments?currency={currency}&kind=option&expired=false"
        );
        let Ok(resp) = http.get(&inst_url).send().await else {
            return;
        };
        let Ok(inst_json) = resp.json::<Value>().await else {
            return;
        };
        let Some(insts) = inst_json.get("result").and_then(Value::as_array) else {
            return;
        };

        let mut meta_by_name: HashMap<String, (String, i64, f64, bool, i64)> = HashMap::new();
        for item in insts {
            let Some(name) = item.get("instrument_name").and_then(Value::as_str) else {
                continue;
            };
            let Some((asset, exp_ms, strike, is_call)) = parse_option_symbol(name) else {
                continue;
            };
            if exp_ms <= now || (!allowed_assets.is_empty() && !allowed_assets.iter().any(|a| a == &asset)) {
                continue;
            }
            let created = item
                .get("creation_timestamp")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            meta_by_name.insert(name.to_string(), (asset, exp_ms, strike, is_call, created));
        }
        if meta_by_name.is_empty() {
            return;
        }

        // Stamp creation_timestamp onto any existing WS-tracked entries right away.
        {
            let mut guard = self.state.lock().await;
            for (asset, exp_ms, strike, is_call, created) in meta_by_name.values() {
                if *created <= 0 {
                    continue;
                }
                if let Some(map) = guard.by_asset.get_mut(asset) {
                    let key = contract_flow_key(*exp_ms, *strike, *is_call);
                    if let Some(e) = map.get_mut(&key) {
                        if e.created_at_ms <= 0 {
                            e.created_at_ms = *created;
                            guard.dirty = true;
                        }
                    }
                }
            }
        }

        // 2. Fetch live OI summary so we prioritize highest-gamma contracts first.
        let sum_url = format!(
            "{DERIBIT_REST}/get_book_summary_by_currency?currency={currency}&kind=option"
        );
        let Ok(sresp) = http.get(&sum_url).send().await else {
            return;
        };
        let Ok(sum_json) = sresp.json::<Value>().await else {
            return;
        };
        let Some(summaries) = sum_json.get("result").and_then(Value::as_array) else {
            return;
        };

        // (priority_score, instrument_name, asset, exp_ms, strike, is_call, created_ms)
        let mut candidates: Vec<(f64, String, String, i64, f64, bool, i64)> = Vec::new();
        for item in summaries {
            let Some(name) = item.get("instrument_name").and_then(Value::as_str) else {
                continue;
            };
            let Some((asset, exp_ms, strike, is_call, created)) = meta_by_name.get(name) else {
                continue;
            };
            let oi = item
                .get("open_interest")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if !(oi > 0.0 && oi.is_finite()) {
                continue;
            }
            let spot = item
                .get("underlying_price")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if spot > 0.0 && (*strike < spot * 0.45 || *strike > spot * 1.55) {
                continue;
            }
            let days = ((*exp_ms - now).max(0) as f64 / 86_400_000.0).max(0.25);
            let moneyness = if spot > 0.0 {
                let d = ((*strike - spot) / spot).abs();
                (-6.0 * d * d).exp()
            } else {
                1.0
            };
            let score = (oi / days.sqrt()) * (0.25 + 0.75 * moneyness);
            candidates.push((
                score,
                name.to_string(),
                asset.clone(),
                *exp_ms,
                *strike,
                *is_call,
                *created,
            ));
        }

        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        candidates.truncate(MAX_BACKFILL_CONTRACTS_PER_CURRENCY);

        let mut completed_batch = 0usize;
        for (_, inst_name, asset, exp_ms, strike, is_call, created_ms) in candidates {
            let key = contract_flow_key(exp_ms, strike, is_call);
            let existing = {
                let guard = self.state.lock().await;
                guard
                    .by_asset
                    .get(&asset)
                    .and_then(|m| m.get(&key))
                    .cloned()
            };

            let fetch_now = now_ms();
            let (start_ms, is_gap_fill, pre_inv, pre_trades) = match existing {
                Some(ref e) if e.backfill_complete => {
                    // Already backfilled from creation; only fill a gap if server was offline > 10m.
                    let gap_from = e.last_ms.max(e.backfill_to_ms);
                    if gap_from > 0 && fetch_now - gap_from > 10 * 60_000 {
                        (gap_from + 1, true, e.inv, e.trades)
                    } else {
                        continue;
                    }
                }
                Some(ref e) => {
                    let s = if created_ms > 0 {
                        created_ms
                    } else {
                        fetch_now - 365 * 86_400_000
                    };
                    (s, false, e.inv, e.trades)
                }
                None => {
                    let s = if created_ms > 0 {
                        created_ms
                    } else {
                        fetch_now - 365 * 86_400_000
                    };
                    (s, false, 0.0, 0)
                }
            };

            let Some((sum_inv, count, oldest_ts, newest_ts, reached_start)) =
                fetch_deribit_instrument_trades(http, &inst_name, start_ms, fetch_now).await
            else {
                continue;
            };

            {
                let mut guard = self.state.lock().await;
                let map = guard.by_asset.entry(asset.clone()).or_default();
                let entry = map.entry(key).or_insert(DealerContractInv {
                    expiry_ms: exp_ms,
                    strike,
                    is_call,
                    inv: 0.0,
                    trades: 0,
                    last_ms: fetch_now,
                    created_at_ms: created_ms,
                    first_ts_ms: start_ms,
                    backfill_to_ms: 0,
                    backfill_complete: false,
                });
                // Preserve any live WS trades that arrived concurrently while the HTTP pages were downloading.
                let concurrent_inv = entry.inv - pre_inv;
                let concurrent_trades = entry.trades.saturating_sub(pre_trades);
                if is_gap_fill {
                    entry.inv = pre_inv + sum_inv + concurrent_inv;
                    entry.trades = pre_trades.saturating_add(count).saturating_add(concurrent_trades);
                } else {
                    entry.inv = sum_inv + concurrent_inv;
                    entry.trades = count.saturating_add(concurrent_trades);
                    entry.first_ts_ms = if reached_start {
                        created_ms.max(1)
                    } else if oldest_ts > 0 {
                        oldest_ts
                    } else {
                        start_ms
                    };
                    entry.backfill_complete = reached_start;
                }
                if created_ms > 0 {
                    entry.created_at_ms = created_ms;
                }
                entry.backfill_to_ms = entry.backfill_to_ms.max(newest_ts.max(fetch_now));
                entry.last_ms = entry.last_ms.max(entry.backfill_to_ms);
                guard.total_trades = guard.total_trades.saturating_add(count);
                guard.dirty = true;
            }

            completed_batch += 1;
            if completed_batch % BACKFILL_FLUSH_EVERY == 0 {
                self.flush().await;
            }
        }
    }

    async fn run_deribit_loop(&self, doh: Arc<Doh>, mut assets_rx: watch::Receiver<Vec<String>>) {
        let mut backoff = BACKOFF_INITIAL;
        loop {
            let assets = assets_rx.borrow().clone();
            let channels = deribit_channels(&assets);
            if channels.is_empty() {
                self.deribit_up.store(false, Ordering::Relaxed);
                if assets_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }

            let connected_at = std::time::Instant::now();
            match doh.connect_ws_with_origin(DERIBIT_WS, None).await {
                Ok(mut ws) => {
                    let sub = json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "public/subscribe",
                        "params": { "channels": channels }
                    });
                    if ws.send(Message::Text(sub.to_string().into())).await.is_err() {
                        self.deribit_up.store(false, Ordering::Relaxed);
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        continue;
                    }
                    self.deribit_up.store(true, Ordering::Relaxed);
                    let mut ping = tokio::time::interval(DERIBIT_PING_EVERY);
                    ping.tick().await;
                    let mut ping_id = 10u64;

                    loop {
                        tokio::select! {
                            changed = assets_rx.changed() => {
                                if changed.is_err() {
                                    self.deribit_up.store(false, Ordering::Relaxed);
                                    return;
                                }
                                // Asset list changed: reconnect cleanly with new channel set.
                                let _ = ws.close(None).await;
                                backoff = BACKOFF_INITIAL;
                                break;
                            }
                            _ = ping.tick() => {
                                ping_id += 1;
                                let hb = json!({"jsonrpc": "2.0", "id": ping_id, "method": "public/test", "params": {}});
                                if ws.send(Message::Text(hb.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                            frame = tokio::time::timeout(READ_TIMEOUT, ws.next()) => {
                                match frame {
                                    Ok(Some(Ok(Message::Text(txt)))) => {
                                        if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                                            if v.get("method").and_then(Value::as_str) == Some("heartbeat") {
                                                let hb = json!({"jsonrpc": "2.0", "id": 99, "method": "public/test", "params": {}});
                                                let _ = ws.send(Message::Text(hb.to_string().into())).await;
                                            } else {
                                                self.ingest_deribit_frame(&v, &assets).await;
                                            }
                                        }
                                    }
                                    Ok(Some(Ok(Message::Ping(p)))) => {
                                        let _ = ws.send(Message::Pong(p)).await;
                                    }
                                    Ok(Some(Ok(Message::Pong(_)))) => {}
                                    _ => break,
                                }
                            }
                        }
                    }
                    self.deribit_up.store(false, Ordering::Relaxed);
                    if connected_at.elapsed() >= Duration::from_secs(30) {
                        backoff = BACKOFF_INITIAL;
                    }
                }
                Err(_) => {
                    self.deribit_up.store(false, Ordering::Relaxed);
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                }
                res = assets_rx.changed() => {
                    if res.is_err() { return; }
                    backoff = BACKOFF_INITIAL;
                }
            }
        }
    }

    async fn run_bybit_loop(&self, doh: Arc<Doh>, mut assets_rx: watch::Receiver<Vec<String>>) {
        let mut backoff = BACKOFF_INITIAL;
        loop {
            let assets = assets_rx.borrow().clone();
            let topics = bybit_topics(&assets);
            if topics.is_empty() {
                self.bybit_up.store(false, Ordering::Relaxed);
                if assets_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }

            let connected_at = std::time::Instant::now();
            match doh.connect_ws_with_origin(BYBIT_WS, None).await {
                Ok(mut ws) => {
                    let sub = json!({ "op": "subscribe", "args": topics });
                    if ws.send(Message::Text(sub.to_string().into())).await.is_err() {
                        self.bybit_up.store(false, Ordering::Relaxed);
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        continue;
                    }
                    self.bybit_up.store(true, Ordering::Relaxed);
                    let mut ping = tokio::time::interval(BYBIT_PING_EVERY);
                    ping.tick().await;

                    loop {
                        tokio::select! {
                            changed = assets_rx.changed() => {
                                if changed.is_err() {
                                    self.bybit_up.store(false, Ordering::Relaxed);
                                    return;
                                }
                                let _ = ws.close(None).await;
                                backoff = BACKOFF_INITIAL;
                                break;
                            }
                            _ = ping.tick() => {
                                if ws.send(Message::Text("{\"op\":\"ping\"}".into())).await.is_err() {
                                    break;
                                }
                            }
                            frame = tokio::time::timeout(READ_TIMEOUT, ws.next()) => {
                                match frame {
                                    Ok(Some(Ok(Message::Text(txt)))) => {
                                        if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                                            self.ingest_bybit_frame(&v, &assets).await;
                                        }
                                    }
                                    Ok(Some(Ok(Message::Ping(p)))) => {
                                        let _ = ws.send(Message::Pong(p)).await;
                                    }
                                    Ok(Some(Ok(Message::Pong(_)))) => {}
                                    _ => break,
                                }
                            }
                        }
                    }
                    self.bybit_up.store(false, Ordering::Relaxed);
                    if connected_at.elapsed() >= Duration::from_secs(30) {
                        backoff = BACKOFF_INITIAL;
                    }
                }
                Err(_) => {
                    self.bybit_up.store(false, Ordering::Relaxed);
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                }
                res = assets_rx.changed() => {
                    if res.is_err() { return; }
                    backoff = BACKOFF_INITIAL;
                }
            }
        }
    }

    pub async fn ingest_deribit_frame(&self, frame: &Value, allowed_assets: &[String]) {
        let Some(data) = frame
            .get("params")
            .and_then(|p| p.get("data"))
            .and_then(Value::as_array)
        else {
            return;
        };
        for item in data {
            let Some(name) = item.get("instrument_name").and_then(Value::as_str) else {
                continue;
            };
            let Some((asset, expiry_ms, strike, is_call)) = parse_option_symbol(name) else {
                continue;
            };
            if !allowed_assets.is_empty() && !allowed_assets.iter().any(|a| a == &asset) {
                continue;
            }
            let taker_buy = match item.get("direction").and_then(Value::as_str) {
                Some("buy") => true,
                Some("sell") => false,
                _ => continue,
            };
            let amount = item
                .get("amount")
                .and_then(Value::as_f64)
                .or_else(|| item.get("amount").and_then(Value::as_str).and_then(|s| s.parse().ok()))
                .unwrap_or(0.0);
            let ts = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
            self.record_trade(&asset, expiry_ms, strike, is_call, taker_buy, amount, ts)
                .await;
        }
    }

    pub async fn ingest_bybit_frame(&self, frame: &Value, allowed_assets: &[String]) {
        let Some(data) = frame.get("data").and_then(Value::as_array) else {
            return;
        };
        for item in data {
            let Some(sym) = item.get("s").and_then(Value::as_str) else {
                continue;
            };
            let Some((asset, expiry_ms, strike, is_call)) = parse_option_symbol(sym) else {
                continue;
            };
            if !allowed_assets.is_empty() && !allowed_assets.iter().any(|a| a == &asset) {
                continue;
            }
            let taker_buy = match item.get("S").and_then(Value::as_str) {
                Some("Buy") => true,
                Some("Sell") => false,
                _ => continue,
            };
            let size = item
                .get("v")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| item.get("v").and_then(Value::as_f64))
                .unwrap_or(0.0);
            let ts = item.get("T").and_then(Value::as_i64).unwrap_or(0);
            self.record_trade(&asset, expiry_ms, strike, is_call, taker_buy, size, ts)
                .await;
        }
    }
}

/// Parse Deribit (`BTC-26MAR27-95000-P`, `SOL_USDC-24DEC26-62-C`) or
/// Bybit (`SOL-24DEC26-62-C-USDT`) option instrument symbols.
pub fn parse_option_symbol(raw: &str) -> Option<(String, i64, f64, bool)> {
    let parts: Vec<&str> = raw.trim().split('-').collect();
    if parts.len() < 4 {
        return None;
    }
    let asset = parts[0]
        .split('_')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if asset.is_empty() {
        return None;
    }
    let expiry_ms = parse_ddmmmyy_utc8(parts[1])?;
    let strike = parts[2].parse::<f64>().ok()?;
    let is_call = match parts[3].to_ascii_uppercase().as_str() {
        "C" => true,
        "P" => false,
        _ => return None,
    };
    Some((asset, expiry_ms, strike, is_call))
}

fn deribit_currencies(assets: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut need_usdc = false;
    for a in assets {
        match a.as_str() {
            "BTC" => out.push("BTC".to_string()),
            "ETH" => out.push("ETH".to_string()),
            "SOL" | "XRP" | "BNB" | "PAXG" | "MATIC" => need_usdc = true,
            _ => {}
        }
    }
    if need_usdc {
        out.push("USDC".to_string());
    }
    out.sort();
    out.dedup();
    out
}

/// Paginate Deribit's public historical trades API (`history.deribit.com`) backwards from
/// `end_ms` down to `start_ms` for one option instrument.
/// Returns `Some((net_dealer_inv, trade_count, oldest_ts, newest_ts, reached_start))`.
async fn fetch_deribit_instrument_trades(
    http: &reqwest::Client,
    instrument_name: &str,
    start_ms: i64,
    end_ms: i64,
) -> Option<(f64, u64, i64, i64, bool)> {
    if end_ms <= start_ms {
        return Some((0.0, 0, start_ms, end_ms, true));
    }
    let mut cursor_end = end_ms;
    let mut net_inv = 0.0f64;
    let mut total_count = 0u64;
    let mut oldest_ts = 0i64;
    let mut newest_ts = 0i64;
    let mut reached_start = false;

    for _page in 0..MAX_BACKFILL_PAGES_PER_CONTRACT {
        let url = format!(
            "{DERIBIT_HISTORY_REST}/get_last_trades_by_instrument_and_time?instrument_name={instrument_name}&start_timestamp={start_ms}&end_timestamp={cursor_end}&count=1000&sorting=desc&include_old=true"
        );
        let mut resp_json: Option<Value> = None;
        for attempt in 0..3 {
            match http.get(&url).send().await {
                Ok(r) if r.status().is_success() => {
                    if let Ok(v) = r.json::<Value>().await {
                        resp_json = Some(v);
                        break;
                    }
                }
                Ok(r) if r.status().as_u16() == 429 => {
                    tokio::time::sleep(Duration::from_millis(600 * (attempt + 1) as u64)).await;
                }
                _ => {
                    tokio::time::sleep(Duration::from_millis(250 * (attempt + 1) as u64)).await;
                }
            }
        }
        let v = resp_json?;
        let Some(res) = v.get("result") else {
            return None;
        };
        let trades = res
            .get("trades")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if trades.is_empty() {
            reached_start = true;
            break;
        }

        let mut page_min_ts = cursor_end;
        for t in trades {
            let ts = t.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
            if ts > 0 {
                if ts < page_min_ts {
                    page_min_ts = ts;
                }
                if oldest_ts == 0 || ts < oldest_ts {
                    oldest_ts = ts;
                }
                if ts > newest_ts {
                    newest_ts = ts;
                }
            }
            let taker_buy = match t.get("direction").and_then(Value::as_str) {
                Some("buy") => true,
                Some("sell") => false,
                _ => continue,
            };
            let amt = t
                .get("amount")
                .and_then(Value::as_f64)
                .or_else(|| t.get("amount").and_then(Value::as_str).and_then(|s| s.parse().ok()))
                .unwrap_or(0.0);
            if amt > 0.0 && amt.is_finite() {
                net_inv += if taker_buy { -amt } else { amt };
                total_count += 1;
            }
        }

        let has_more = res.get("has_more").and_then(Value::as_bool).unwrap_or(false);
        if !has_more || page_min_ts <= start_ms || page_min_ts >= cursor_end {
            reached_start = !has_more || page_min_ts <= start_ms;
            break;
        }
        cursor_end = page_min_ts - 1;
        tokio::time::sleep(BACKFILL_PAGE_DELAY).await;
    }

    Some((net_inv, total_count, oldest_ts, newest_ts, reached_start))
}

fn deribit_channels(assets: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut need_usdc = false;
    for a in assets {
        match a.as_str() {
            "BTC" => out.push("trades.option.BTC.100ms".to_string()),
            "ETH" => out.push("trades.option.ETH.100ms".to_string()),
            "SOL" | "XRP" | "BNB" | "PAXG" | "MATIC" => need_usdc = true,
            _ => {}
        }
    }
    if need_usdc {
        out.push("trades.option.USDC.100ms".to_string());
    }
    out.sort();
    out.dedup();
    out
}

fn bybit_topics(assets: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for a in assets {
        if matches!(a.as_str(), "BTC" | "ETH" | "SOL" | "XRP") {
            out.push(format!("publicTrade.{a}"));
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deribit_and_bybit_option_trade_symbols() {
        let (a1, e1, k1, c1) = parse_option_symbol("SOL_USDC-24DEC26-62-C").unwrap();
        assert_eq!(a1, "SOL");
        assert_eq!(k1, 62.0);
        assert!(c1);
        assert_eq!(e1, 1_798_099_200_000);

        let (a2, e2, k2, c2) = parse_option_symbol("SOL-24DEC26-62-C-USDT").unwrap();
        assert_eq!((a2, e2, k2, c2), (a1, e1, k1, c1));

        let (a3, _, k3, c3) = parse_option_symbol("BTC-26MAR27-95000-P").unwrap();
        assert_eq!(a3, "BTC");
        assert_eq!(k3, 95000.0);
        assert!(!c3);
    }

    #[tokio::test]
    async fn accumulates_signed_dealer_inventory_and_persists_round_trip() {
        let dir = std::env::temp_dir().join(format!("muara-optflow-{}", now_ms()));
        let _ = std::fs::create_dir_all(&dir);
        let col = OptionsFlowCollector::new(&dir);
        let future_exp = now_ms() + 10 * 86_400_000;
        let allow = vec!["SOL".to_string()];

        // Taker buys 100 SOL calls -> dealer is SHORT (-100).
        col.record_trade("SOL", future_exp, 62.0, true, true, 100.0, now_ms())
            .await;
        // Taker sells 25 SOL calls -> dealer buys back (+25) -> net -75.
        col.record_trade("SOL", future_exp, 62.0, true, false, 25.0, now_ms())
            .await;

        // Also test JSON frame ingestion (Deribit + Bybit)
        let der = json!({
            "params": { "data": [{
                "instrument_name": "SOL_USDC-26MAR27-62-C",
                "direction": "buy",
                "amount": 10.0,
                "timestamp": now_ms()
            }]}
        });
        col.ingest_deribit_frame(&der, &allow).await;

        let byb = json!({
            "data": [{
                "s": "SOL-26MAR27-62-C-USDT",
                "S": "Sell",
                "v": "4.0",
                "T": now_ms()
            }]
        });
        col.ingest_bybit_frame(&byb, &allow).await;

        col.flush().await;

        // Reload fresh collector from disk and verify round-trip!
        let col2 = OptionsFlowCollector::new(&dir);
        let map = col2.snapshot_for_asset("SOL", now_ms()).await;
        let k_manual = contract_flow_key(future_exp, 62.0, true);
        let e_manual = map.get(&k_manual).copied().unwrap();
        assert!((e_manual.inv - (-75.0)).abs() < 1e-9);
        assert_eq!(e_manual.coverage, 0.0, "unbackfilled contract without created_at stays 0 coverage");

        let exp_mar = parse_ddmmmyy_utc8("26MAR27").unwrap();
        let k_mar = contract_flow_key(exp_mar, 62.0, true);
        // -10 (deribit taker buy) + 4 (bybit taker sell) = -6
        assert!((map.get(&k_mar).copied().unwrap().inv - (-6.0)).abs() < 1e-9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_contract_coverage_reflects_backfill_and_contract_age() {
        let now = 1_800_000_000_000i64;
        let day = 86_400_000i64;
        // 300-day old contract with only 1 day of WS trades -> coverage ~ 1/300 < 0.01
        let partial = DealerContractInv {
            expiry_ms: now + day,
            strike: 45_000.0,
            is_call: false,
            inv: 300.0,
            trades: 50,
            last_ms: now,
            created_at_ms: now - 300 * day,
            first_ts_ms: now - day,
            backfill_to_ms: 0,
            backfill_complete: false,
        };
        assert!(partial.coverage_at(now) < 0.01);

        // Fully backfilled contract -> coverage = 1.0
        let full = DealerContractInv {
            backfill_complete: true,
            ..partial
        };
        assert_eq!(full.coverage_at(now), 1.0);
    }
}
