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
use muara_core::options_math::contract_flow_key;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Mutex};
use tokio_tungstenite::tungstenite::Message;

use crate::dns::Doh;
use crate::options_feed::parse_ddmmmyy_utc8;

const COVERAGE_WINDOW_MS: f64 = 24.0 * 3_600_000.0; // 24h full time coverage
const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
const DERIBIT_WS: &str = "wss://www.deribit.com/ws/api/v2";
const BYBIT_WS: &str = "wss://stream.bybit.com/v5/public/option";
const DERIBIT_PING_EVERY: Duration = Duration::from_secs(25);
const BYBIT_PING_EVERY: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(65);
const BACKOFF_INITIAL: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const MAX_CONTRACTS_PER_ASSET: usize = 2_048;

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
        });
        entry.inv += delta;
        entry.trades = entry.trades.saturating_add(1);
        entry.last_ms = now;
        guard.dirty = true;
    }

    /// Return `(inventory_map, time_coverage)` for `asset` at `now`.
    pub async fn snapshot_for_asset(
        &self,
        asset: &str,
        now: i64,
    ) -> (HashMap<(i64, i64, bool), f64>, f64) {
        let guard = self.state.lock().await;
        let elapsed = (now - guard.started_at_ms).max(0) as f64;
        let time_cov = (elapsed / COVERAGE_WINDOW_MS).clamp(0.0, 1.0);
        let mut out = HashMap::new();
        if let Some(map) = guard.by_asset.get(asset) {
            for (&k, v) in map {
                if v.expiry_ms > now && v.inv.is_finite() && v.inv != 0.0 {
                    out.insert(k, v.inv);
                }
            }
        }
        (out, time_cov)
    }

    pub async fn status(&self) -> DealerFlowStatus {
        let now = now_ms();
        let guard = self.state.lock().await;
        let elapsed = (now - guard.started_at_ms).max(0) as f64;
        let time_cov = (elapsed / COVERAGE_WINDOW_MS).clamp(0.0, 1.0);
        let tracked_contracts: usize = guard
            .by_asset
            .values()
            .map(|m| m.values().filter(|c| c.expiry_ms > now).count())
            .sum();
        let bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        DealerFlowStatus {
            deribit_connected: self.deribit_up.load(Ordering::Relaxed),
            bybit_connected: self.bybit_up.load(Ordering::Relaxed),
            started_at_ms: guard.started_at_ms,
            total_trades: guard.total_trades,
            time_coverage_pct: (time_cov * 1000.0).round() / 10.0,
            tracked_contracts,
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

    /// Spawn Deribit + Bybit public WebSocket loops and periodic disk flusher.
    /// Automatically re-subscribes whenever `assets_rx` changes.
    pub fn spawn(
        self: &Arc<Self>,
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
        let byb_rx = assets_rx;
        tokio::spawn(async move {
            byb_self.run_bybit_loop(byb_doh, byb_rx).await;
        });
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
        let (map, _) = col2.snapshot_for_asset("SOL", now_ms()).await;
        let k_manual = contract_flow_key(future_exp, 62.0, true);
        assert!((map.get(&k_manual).copied().unwrap_or(0.0) - (-75.0)).abs() < 1e-9);

        let exp_mar = parse_ddmmmyy_utc8("26MAR27").unwrap();
        let k_mar = contract_flow_key(exp_mar, 62.0, true);
        // -10 (deribit taker buy) + 4 (bybit taker sell) = -6
        assert!((map.get(&k_mar).copied().unwrap_or(0.0) - (-6.0)).abs() < 1e-9);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
