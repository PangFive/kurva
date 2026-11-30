use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tradoor_core::gex::{solve_gex_walls, GexKind};

const CACHE_TTL_MS: i64 = 20_000;

#[derive(Deserialize)]
pub struct GexQuery {
    pub asset: Option<String>,
    pub sources: Option<String>,
    #[serde(rename = "callCount")]
    pub call_count: Option<usize>,
    #[serde(rename = "putCount")]
    pub put_count: Option<usize>,
    pub scale: Option<f64>,
}

#[derive(Clone)]
struct CachedGex {
    fetched_at: i64,
    payload: Value,
}

pub struct GexStore {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, CachedGex>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn clean_asset(raw: &str) -> String {
    let up = raw.trim().to_uppercase();
    if up == "PUMP1K" {
        return "pump".to_string();
    }
    for suf in ["USDT", "USDC", "FDUSD", "BUSD", "USD"] {
        if let Some(stem) = up.strip_suffix(suf) {
            if !stem.is_empty() {
                let s = stem.strip_prefix("1000").unwrap_or(stem);
                return match s {
                    "XBT" => "btc".to_string(),
                    other => other.to_lowercase(),
                };
            }
        }
    }
    match up.as_str() {
        "XBT" => "btc".to_string(),
        _ => up.to_lowercase(),
    }
}

impl GexStore {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub async fn query(&self, q: GexQuery) -> Value {
        let asset_raw = q.asset.as_deref().unwrap_or("btc");
        let asset = clean_asset(asset_raw);
        let sources = q
            .sources
            .as_deref()
            .filter(|s| matches!(*s, "derive" | "deribit" | "derive,deribit"))
            .unwrap_or("derive,deribit")
            .to_string();
        let call_count = q.call_count.unwrap_or(2).clamp(1, 5);
        let put_count = q.put_count.unwrap_or(3).clamp(1, 5);
        let scale = q
            .scale
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(if asset_raw.eq_ignore_ascii_case("pump1k") { 1000.0 } else { 1.0 });

        let key = format!("{asset}|{sources}");
        let now = now_ms();
        let raw_opt = {
            let guard = self.cache.lock().await;
            guard
                .get(&key)
                .filter(|c| now - c.fetched_at < CACHE_TTL_MS)
                .map(|c| c.payload.clone())
        };

        let raw = if let Some(hit) = raw_opt {
            hit
        } else {
            let url = format!(
                "https://www.derivativesmonkey.com/api/market/gamma-flip?sources={sources}&asset={asset}"
            );
            let fetched = match self
                .http
                .get(&url)
                .header("Origin", "https://www.derivativesmonkey.com")
                .header("Referer", "https://www.derivativesmonkey.com/")
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
                _ => None,
            };
            if let Some(val) = fetched {
                self.cache.lock().await.insert(
                    key,
                    CachedGex {
                        fetched_at: now,
                        payload: val.clone(),
                    },
                );
                val
            } else {
                return json!({
                    "ok": false,
                    "asset": asset,
                    "sources": sources,
                    "spot": Value::Null,
                    "flip": Value::Null,
                    "regime": Value::Null,
                    "netGex": 0.0,
                    "levels": [],
                    "profile": [],
                });
            }
        };

        let spot = raw.get("spot").and_then(Value::as_f64).map(|v| v * scale);
        let flip = raw
            .get("flip_strike")
            .and_then(Value::as_f64)
            .map(|v| v * scale);
        let regime = raw
            .get("regime")
            .and_then(Value::as_str)
            .map(str::to_string);

        let rows = raw
            .get("gex_profile")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut strikes = Vec::with_capacity(rows.len());
        let mut net_gex_vec = Vec::with_capacity(rows.len());
        let mut profile_json = Vec::with_capacity(rows.len());
        let mut total_net = 0.0_f64;

        for row in &rows {
            let Some(s) = row.get("strike").and_then(Value::as_f64) else {
                continue;
            };
            let Some(g) = row.get("net_gex").and_then(Value::as_f64) else {
                continue;
            };
            if !s.is_finite() || !g.is_finite() {
                continue;
            }
            let sp = s * scale;
            strikes.push(sp);
            net_gex_vec.push(g);
            total_net += g;
            profile_json.push(json!({ "strike": sp, "netGex": g }));
        }

        let walls = solve_gex_walls(&strikes, &net_gex_vec, call_count, put_count);
        let mut levels_json = Vec::new();
        for w in &walls {
            if w.kind == GexKind::Call {
                levels_json.push(json!({
                    "kind": "call",
                    "rank": w.rank,
                    "price": w.price,
                    "gex": w.gex,
                }));
            }
        }
        if let Some(fp) = flip {
            levels_json.push(json!({
                "kind": "flip",
                "rank": 1,
                "price": fp,
                "gex": 0.0,
            }));
        }
        for w in &walls {
            if w.kind == GexKind::Put {
                levels_json.push(json!({
                    "kind": "put",
                    "rank": w.rank,
                    "price": w.price,
                    "gex": w.gex,
                }));
            }
        }

        json!({
            "ok": true,
            "asset": asset,
            "sources": sources,
            "spot": spot,
            "flip": flip,
            "regime": regime,
            "netGex": total_net,
            "levels": levels_json,
            "profile": profile_json,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_asset_normalizes_tickers_and_pump1k() {
        assert_eq!(clean_asset("BTCUSDT"), "btc");
        assert_eq!(clean_asset("XBTUSD"), "btc");
        assert_eq!(clean_asset("1000PEPEUSDT"), "pepe");
        assert_eq!(clean_asset("PUMP1K"), "pump");
    }
}
