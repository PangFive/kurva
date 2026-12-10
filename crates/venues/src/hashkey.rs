//! HashKey Global: spot (`BTCUSDT`) and USDT perpetuals (`BTCUSDT-PERPETUAL`,
//! sized in contracts of `contractMultiplier` coins). One exchange list holds
//! both. Its socket sends a day of trades on subscribing, then each one.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{change, num, product, tick_decimals, unique, Product};
use crate::{shape, Venue, VenueError};

pub const REST: &str = "https://api-glb.hashkey.com";

pub fn info_url() -> String {
    format!("{REST}/api/v1/exchangeInfo")
}

pub fn tickers_url() -> String {
    format!("{REST}/quote/v1/ticker/24hr")
}

/// Trading spot pairs (`symbols`) or perpetuals (`contracts`), with the
/// ticker table's last price, open and turnover where it lists them.
pub fn parse_products(venue: Venue, info: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Array(rows))) => rows.into_iter().filter_map(|r| Some((r["s"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let v: Value = serde_json::from_str(info)?;
    let perp = venue == Venue::HashkeyPerp;
    let list = v[if perp { "contracts" } else { "symbols" }].as_array().ok_or_else(|| shape("hashkey exchangeInfo"))?;
    let products = list
        .iter()
        .filter(|s| s["status"] == "TRADING" && s["inverse"] != true)
        .filter_map(|s| {
            let native = s["symbol"].as_str()?;
            let base = if perp { s["underlying"].as_str()? } else { s["baseAsset"].as_str()? };
            let tick = s["filters"].as_array()?.iter().find(|f| f["filterType"] == "PRICE_FILTER").and_then(|f| f["tickSize"].as_str());
            let t = stats.get(native);
            let last = t.and_then(|t| num(t.get("c")));
            product(venue, base, s["quoteAsset"].as_str()?, native, tick_decimals(tick), t.and_then(|t| num(t.get("qv"))), last, change(t.and_then(|t| num(t.get("o"))), last))
        })
        .collect();
    Ok(unique(products))
}

/// The coins in each perpetual's contract, by its name.
pub fn contract_sizes(info: &str) -> HashMap<String, f64> {
    let v: Value = serde_json::from_str(info).unwrap_or_default();
    v["contracts"].as_array().into_iter().flatten().filter_map(|c| Some((c["symbol"].as_str()?.to_string(), num(c.get("contractMultiplier"))?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    const INFO: &str = r#"{"timezone":"UTC","symbols":[{"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","filters":[{"minPrice":"0.01","tickSize":"0.01","filterType":"PRICE_FILTER"}]}],
        "contracts":[{"symbol":"BTCUSDT-PERPETUAL","status":"TRADING","baseAsset":"BTCUSDT-PERPETUAL","quoteAsset":"USDT","inverse":false,"contractMultiplier":"0.001","underlying":"BTC","filters":[{"minPrice":"0.1","tickSize":"0.1","filterType":"PRICE_FILTER"}]}]}"#;

    #[test]
    fn spot_and_perpetuals_from_one_list() {
        let tickers = r#"[{"t":1796727452228,"s":"BTCUSDT","c":"47868.27","h":"48253.21","l":"46242.97","o":"47606.14","v":"0.35239","qv":"16699.0179561","it":"SPOT"}]"#;
        let spot = parse_products(Venue::HashkeySpot, INFO, Some(tickers)).unwrap();
        assert_eq!((spot[0].market.as_str(), spot[0].price_decimals, spot[0].last_price, spot[0].quote_volume_24h), ("hashkey-spot:BTCUSDT", Some(2), Some(47868.27), Some(16699.0179561)));
        let perps = parse_products(Venue::HashkeyPerp, INFO, Some(tickers)).unwrap();
        assert_eq!((perps[0].market.as_str(), perps[0].native.as_deref(), perps[0].last_price), ("hashkey-perp:BTCUSDT", Some("BTCUSDT-PERPETUAL"), None));
        assert_eq!(contract_sizes(INFO).get("BTCUSDT-PERPETUAL"), Some(&0.001));
    }
}
