use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

use crate::dns::Doh;

const DAY_MS: i64 = 86_400_000;
const CACHE_TTL_MS: i64 = 15_000;
const MAX_OKX_PAGES: usize = 18;
const MAX_HITS_KEEP: usize = 4_000;
const MAX_RECENT_RETURN: usize = 150;

#[derive(Clone, Debug, Serialize)]
pub struct LiqHit {
    pub venue: String,
    pub time: i64,
    pub price: f64,
    pub qty: f64,
    pub usd: f64,
    pub long: bool,
}

#[derive(Clone)]
struct CachedTicker {
    fetched_at: i64,
    hits: Vec<LiqHit>,
    oldest_okx_ts: Option<i64>,
    okx_ok: bool,
    htx_ok: bool,
    gate_ok: bool,
}

#[derive(Clone)]
struct OkxContract {
    ct_val: f64,
    in_usd: bool,
}

pub struct LiquidationStore {
    http: reqwest::Client,
    doh: Arc<Doh>,
    cache: Mutex<HashMap<String, CachedTicker>>,
    live_hits: Mutex<HashMap<String, Vec<LiqHit>>>,
    ws_state: Mutex<(String, i64, Option<String>)>,
    okx_meta: Mutex<HashMap<String, OkxContract>>,
    gate_meta: Mutex<HashMap<String, f64>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn base_coin(ticker: &str) -> String {
    let up = ticker.to_uppercase();
    for suffix in ["USDT", "USDC", "FDUSD", "BUSD", "USD"] {
        if let Some(stem) = up.strip_suffix(suffix) {
            if !stem.is_empty() {
                return stem.to_string();
            }
        }
    }
    up
}

fn num_val(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

fn i64_val(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        .unwrap_or(0)
}

impl LiquidationStore {
    pub fn new(http: reqwest::Client, doh: Arc<Doh>) -> Arc<Self> {
        Arc::new(Self {
            http,
            doh,
            cache: Mutex::new(HashMap::new()),
            live_hits: Mutex::new(HashMap::new()),
            ws_state: Mutex::new(("connecting".to_string(), now_ms(), None)),
            okx_meta: Mutex::new(HashMap::new()),
            gate_meta: Mutex::new(HashMap::new()),
        })
    }

    /// Background listener for Binance's global futures liquidation stream (`!forceOrder@arr`).
    pub fn keep_live(self: &Arc<Self>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut backoff_secs = 2u64;
            loop {
                {
                    let mut st = this.ws_state.lock().await;
                    *st = ("connecting".to_string(), now_ms(), None);
                }
                match this
                    .doh
                    .connect_ws("wss://fstream.binance.com/market/ws/!forceOrder@arr")
                    .await
                {
                    Ok(mut stream) => {
                        backoff_secs = 2;
                        {
                            let mut st = this.ws_state.lock().await;
                            *st = ("connected".to_string(), now_ms(), None);
                        }
                        while let Some(msg) = stream.next().await {
                            let Ok(frame) = msg else { break };
                            let Message::Text(txt) = frame else { continue };
                            this.ingest_binance_ws(txt.as_str()).await;
                        }
                    }
                    Err(err) => {
                        let mut st = this.ws_state.lock().await;
                        *st = ("retrying".to_string(), now_ms(), Some(err.to_string()));
                    }
                }
                {
                    let mut st = this.ws_state.lock().await;
                    if st.0 != "retrying" {
                        *st = ("retrying".to_string(), now_ms(), None);
                    }
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(30);
            }
        });
    }

    async fn ingest_binance_ws(&self, text: &str) {
        let Ok(val) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let items: Vec<&Value> = if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else {
            vec![&val]
        };
        let mut parsed: Vec<(String, LiqHit)> = Vec::new();
        for item in items {
            let Some(o) = item.get("o") else { continue };
            let sym = o.get("s").and_then(Value::as_str).unwrap_or("");
            if sym.is_empty() {
                continue;
            }
            let coin = base_coin(sym);
            let price = num_val(&o["ap"]);
            let price = if price > 0.0 { price } else { num_val(&o["p"]) };
            let qty = num_val(&o["z"]);
            let qty = if qty > 0.0 { qty } else { num_val(&o["q"]) };
            let time = i64_val(&o["T"]);
            let time = if time > 0 { time } else { now_ms() };
            let long = o.get("S").and_then(Value::as_str) == Some("SELL");
            if price > 0.0 && qty > 0.0 {
                parsed.push((
                    coin,
                    LiqHit {
                        venue: "binance-perp".to_string(),
                        time,
                        price,
                        qty,
                        usd: price * qty,
                        long,
                    },
                ));
            }
        }
        if parsed.is_empty() {
            return;
        }
        let cutoff = now_ms() - DAY_MS;
        let mut live = self.live_hits.lock().await;
        for (coin, hit) in parsed {
            let list = live.entry(coin).or_default();
            list.push(hit);
            list.retain(|h| h.time >= cutoff);
            if list.len() > MAX_HITS_KEEP {
                let drop_n = list.len() - MAX_HITS_KEEP;
                list.drain(0..drop_n);
            }
        }
    }

    async fn okx_contract(&self, coin: &str) -> Option<OkxContract> {
        if let Some(c) = self.okx_meta.lock().await.get(coin).cloned() {
            return Some(c);
        }
        let url = format!(
            "https://www.okx.com/api/v5/public/instruments?instType=SWAP&instId={coin}-USDT-SWAP"
        );
        let resp = self.http.get(&url).send().await.ok()?;
        let body: Value = resp.json().await.ok()?;
        let item = body.get("data")?.get(0)?;
        let ct_val = num_val(&item["ctVal"]);
        if ct_val <= 0.0 {
            return None;
        }
        let ccy = item.get("ctValCcy").and_then(Value::as_str).unwrap_or("");
        let info = OkxContract {
            ct_val,
            in_usd: ccy.eq_ignore_ascii_case("USD"),
        };
        self.okx_meta
            .lock()
            .await
            .insert(coin.to_string(), info.clone());
        Some(info)
    }

    async fn gate_multiplier(&self, coin: &str) -> Option<f64> {
        if let Some(m) = self.gate_meta.lock().await.get(coin).copied() {
            return Some(m);
        }
        let url = format!("https://api.gateio.ws/api/v4/futures/usdt/contracts/{coin}_USDT");
        let resp = self.http.get(&url).send().await.ok()?;
        let body: Value = resp.json().await.ok()?;
        let mult = num_val(&body["quanto_multiplier"]);
        if mult <= 0.0 {
            return None;
        }
        self.gate_meta.lock().await.insert(coin.to_string(), mult);
        Some(mult)
    }

    async fn fetch_okx(&self, coin: &str, cutoff_ms: i64) -> (bool, Vec<LiqHit>, Option<i64>) {
        let Some(contract) = self.okx_contract(coin).await else {
            return (false, Vec::new(), None);
        };
        let mut out = Vec::new();
        let mut after: Option<i64> = None;
        let mut ok = false;
        let mut oldest_ts: Option<i64> = None;

        for _ in 0..MAX_OKX_PAGES {
            let mut url = format!(
                "https://www.okx.com/api/v5/public/liquidation-orders?instType=SWAP&uly={coin}-USDT&state=filled&limit=100"
            );
            if let Some(a) = after {
                url.push_str(&format!("&after={a}"));
            }
            let Ok(resp) = self.http.get(&url).send().await else {
                break;
            };
            let Ok(body) = resp.json::<Value>().await else {
                break;
            };
            ok = true;
            let Some(details) = body
                .get("data")
                .and_then(|d| d.get(0))
                .and_then(|d| d.get("details"))
                .and_then(Value::as_array)
            else {
                break;
            };
            if details.is_empty() {
                break;
            }
            let mut page_oldest = i64::MAX;
            for d in details {
                let ts = i64_val(&d["ts"]);
                if ts <= 0 {
                    continue;
                }
                page_oldest = page_oldest.min(ts);
                oldest_ts = Some(oldest_ts.map_or(ts, |cur| cur.min(ts)));
                if ts < cutoff_ms {
                    continue;
                }
                let px = num_val(&d["bkPx"]);
                let sz = num_val(&d["sz"]);
                if px <= 0.0 || sz <= 0.0 {
                    continue;
                }
                let (qty, usd) = if contract.in_usd {
                    let u = sz * contract.ct_val;
                    (u / px, u)
                } else {
                    let q = sz * contract.ct_val;
                    (q, q * px)
                };
                let pos_side = d.get("posSide").and_then(Value::as_str).unwrap_or("");
                let side = d.get("side").and_then(Value::as_str).unwrap_or("");
                let long = pos_side == "long" || (pos_side != "short" && side == "sell");
                out.push(LiqHit {
                    venue: "okx-perp".to_string(),
                    time: ts,
                    price: px,
                    qty,
                    usd,
                    long,
                });
            }
            if page_oldest == i64::MAX || page_oldest < cutoff_ms || details.len() < 100 {
                break;
            }
            after = Some(page_oldest);
        }

        (ok, out, oldest_ts)
    }

    async fn fetch_htx(&self, coin: &str, cutoff_ms: i64) -> (bool, Vec<LiqHit>) {
        let url = format!(
            "https://api.hbdm.com/linear-swap-api/v3/swap_liquidation_orders?contract_code={coin}-USDT&trade_type=0"
        );
        let Ok(resp) = self.http.get(&url).send().await else {
            return (false, Vec::new());
        };
        let Ok(body) = resp.json::<Value>().await else {
            return (false, Vec::new());
        };
        let Some(arr) = body.get("data").and_then(Value::as_array) else {
            return (body.get("code").and_then(Value::as_i64) == Some(200), Vec::new());
        };
        let mut out = Vec::with_capacity(arr.len());
        for d in arr {
            let ts = i64_val(&d["created_at"]);
            if ts < cutoff_ms {
                continue;
            }
            let px = num_val(&d["price"]);
            let usd = num_val(&d["trade_turnover"]);
            if px <= 0.0 || usd <= 0.0 {
                continue;
            }
            let dir = d.get("direction").and_then(Value::as_str).unwrap_or("");
            out.push(LiqHit {
                venue: "htx-perp".to_string(),
                time: ts,
                price: px,
                qty: usd / px,
                usd,
                long: dir == "sell",
            });
        }
        (true, out)
    }

    async fn fetch_gate(&self, coin: &str, cutoff_ms: i64) -> (bool, Vec<LiqHit>) {
        let Some(mult) = self.gate_multiplier(coin).await else {
            return (false, Vec::new());
        };
        let url = format!(
            "https://api.gateio.ws/api/v4/futures/usdt/liq_orders?contract={coin}_USDT&limit=100"
        );
        let Ok(resp) = self.http.get(&url).send().await else {
            return (false, Vec::new());
        };
        let Ok(arr) = resp.json::<Vec<Value>>().await else {
            return (false, Vec::new());
        };
        let mut out = Vec::with_capacity(arr.len());
        for d in arr {
            let ts = i64_val(&d["time"]) * 1000;
            if ts < cutoff_ms {
                continue;
            }
            let px = num_val(&d["fill_price"]);
            let order_sz = num_val(&d["order_size"]);
            if px <= 0.0 || order_sz == 0.0 {
                continue;
            }
            let qty = order_sz.abs() * mult;
            out.push(LiqHit {
                venue: "gate-perp".to_string(),
                time: ts,
                price: px,
                qty,
                usd: qty * px,
                long: order_sz < 0.0,
            });
        }
        (true, out)
    }

    async fn load_or_refresh(&self, coin: &str, now: i64) -> CachedTicker {
        if let Some(cached) = self.cache.lock().await.get(coin).cloned() {
            if now - cached.fetched_at < CACHE_TTL_MS {
                return cached;
            }
        }
        let cutoff = now - DAY_MS;
        let ((okx_ok, okx_hits, oldest_okx_ts), (htx_ok, htx_hits), (gate_ok, gate_hits)) = tokio::join!(
            self.fetch_okx(coin, cutoff),
            self.fetch_htx(coin, cutoff),
            self.fetch_gate(coin, cutoff),
        );
        let mut all = okx_hits;
        all.extend(htx_hits);
        all.extend(gate_hits);

        let entry = CachedTicker {
            fetched_at: now,
            hits: all,
            oldest_okx_ts,
            okx_ok,
            htx_ok,
            gate_ok,
        };
        self.cache
            .lock()
            .await
            .insert(coin.to_string(), entry.clone());
        entry
    }

    pub async fn query(&self, ticker: &str) -> Value {
        let coin = base_coin(ticker);
        let now = now_ms();
        let cutoff = now - DAY_MS;

        let cached = self.load_or_refresh(&coin, now).await;
        let live_for_coin = self
            .live_hits
            .lock()
            .await
            .get(&coin)
            .cloned()
            .unwrap_or_default();
        let ws = self.ws_state.lock().await.clone();

        let (merged, windows) = merge_and_aggregate_hits(
            cached.hits.into_iter().chain(live_for_coin.into_iter()).collect(),
            now,
        );

        let coverage_from = cached
            .oldest_okx_ts
            .map(|ts| ts.max(cutoff))
            .or_else(|| merged.last().map(|h| h.time))
            .unwrap_or(now);

        let venues = vec![
            json!({
                "venue": "binance-perp",
                "state": ws.0,
                "since": ws.1,
                "error": ws.2,
            }),
            json!({
                "venue": "okx-perp",
                "state": if cached.okx_ok { "connected" } else { "retrying" },
                "since": cached.fetched_at,
                "error": Value::Null,
            }),
            json!({
                "venue": "gate-perp",
                "state": if cached.gate_ok { "connected" } else { "retrying" },
                "since": cached.fetched_at,
                "error": Value::Null,
            }),
            json!({
                "venue": "htx-perp",
                "state": if cached.htx_ok { "connected" } else { "retrying" },
                "since": cached.fetched_at,
                "error": Value::Null,
            }),
        ];

        let recent: Vec<&LiqHit> = merged.iter().take(MAX_RECENT_RETURN).collect();

        json!({
            "ticker": ticker,
            "tracked": true,
            "now": now,
            "coverageFrom": coverage_from,
            "windows": windows,
            "venues": venues,
            "recent": recent,
        })
    }
}

pub fn merge_and_aggregate_hits(hits: Vec<LiqHit>, now: i64) -> (Vec<LiqHit>, Vec<Value>) {
    let cutoff = now - DAY_MS;
    let mut merged: Vec<LiqHit> = Vec::with_capacity(hits.len());
    let mut seen: HashSet<(String, i64, i64, i64)> = HashSet::new();
    for hit in hits {
        if hit.time < cutoff || hit.usd <= 0.0 {
            continue;
        }
        let key = (
            hit.venue.clone(),
            hit.time,
            (hit.price * 100.0).round() as i64,
            (hit.usd * 100.0).round() as i64,
        );
        if seen.insert(key) {
            merged.push(hit);
        }
    }
    merged.sort_by(|a, b| b.time.cmp(&a.time));

    let specs: [(&str, i64); 4] = [
        ("1h", 3_600_000),
        ("4h", 14_400_000),
        ("12h", 43_200_000),
        ("24h", DAY_MS),
    ];
    let windows: Vec<Value> = specs
        .iter()
        .map(|(name, span)| {
            let since = now - *span;
            let mut long_usd = 0.0;
            let mut short_usd = 0.0;
            let mut longs = 0i64;
            let mut shorts = 0i64;
            for h in &merged {
                if h.time < since {
                    break;
                }
                if h.long {
                    long_usd += h.usd;
                    longs += 1;
                } else {
                    short_usd += h.usd;
                    shorts += 1;
                }
            }
            json!({
                "window": name,
                "longUsd": long_usd,
                "shortUsd": short_usd,
                "longs": longs,
                "shorts": shorts,
            })
        })
        .collect();
    (merged, windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_and_aggregate_hits_deduplicates_and_windows_correctly() {
        let now = 100_000_000;
        let hit = |venue: &str, age_ms: i64, usd: f64, long: bool| LiqHit {
            venue: venue.into(),
            time: now - age_ms,
            price: 60000.0,
            qty: usd / 60000.0,
            usd,
            long,
        };
        let (merged, windows) = merge_and_aggregate_hits(
            vec![
                hit("okx", 10_000, 5000.0, true),
                hit("okx", 10_000, 5000.0, true), // duplicate
                hit("htx", 7_200_000, 3000.0, false), // 2h ago (in 4h, not 1h)
                hit("gate", DAY_MS + 1000, 9999.0, true), // expired > 24h
            ],
            now,
        );
        assert_eq!(merged.len(), 2, "dedupes exact match and drops expired >24h");
        assert_eq!(windows[0]["longUsd"].as_f64(), Some(5000.0));
        assert_eq!(windows[0]["shortUsd"].as_f64(), Some(0.0));
        assert_eq!(windows[1]["shortUsd"].as_f64(), Some(3000.0));
    }
}
