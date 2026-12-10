//! WOOFi Pro: perpetuals on Orderly's order book (`PERP_BTC_USDC`, sized in
//! coins), read from Orderly's public API. Its REST answers a page; its
//! socket wants an account in its address; any name served for public data
//! until 2026-12-09, when it began closing on everyone without one.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{change, decimals_of, num, product, unique, Product};
use crate::{shape, Venue, VenueError};

pub const REST: &str = "https://api.orderly.org";

pub fn info_url() -> String {
    format!("{REST}/v1/public/info")
}

/// Every market's 24h figures.
pub fn futures_url() -> String {
    format!("{REST}/v1/public/futures")
}

fn rows(body: &str) -> Result<Vec<Value>, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    if v["success"] != true {
        return Err(VenueError::Api { code: v["code"].as_i64().unwrap_or(-1), message: v["message"].as_str().unwrap_or_default().to_string() });
    }
    v["data"]["rows"].as_array().cloned().ok_or_else(|| shape("orderly rows"))
}

/// Active perpetuals, named by `display_symbol_name`, with the last price,
/// the day's open and turnover (`24h_amount`).
pub fn parse_perps(info: &str, futures: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match futures.map(rows) {
        Some(Ok(rows)) => rows.into_iter().filter_map(|r| Some((r["symbol"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let products = rows(info)?
        .iter()
        .filter(|m| m["status"] == "ACTIVE")
        .filter_map(|m| {
            let native = m["symbol"].as_str()?;
            let quote = native.split('_').nth(2)?;
            let base = m["display_symbol_name"].as_str().filter(|b| !b.is_empty()).or_else(|| native.split('_').nth(1))?;
            let t = stats.get(native);
            let last = t.and_then(|t| num(t.get("24h_close")));
            product(Venue::WoofiPerp, base, quote, native, num(m.get("quote_tick")).and_then(decimals_of), t.and_then(|t| num(t.get("24h_amount"))), last, change(t.and_then(|t| num(t.get("24h_open"))), last))
        })
        .collect();
    Ok(unique(products))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn active_perpetuals_with_the_day() {
        let info = r#"{"success":true,"data":{"rows":[{"symbol":"PERP_BTC_USDC","display_symbol_name":"BTC","quote_tick":0.1,"status":"ACTIVE"},{"symbol":"PERP_AAPL_USDC_mythos","display_symbol_name":"AAPL","quote_tick":0.01,"status":"ACTIVE"},{"symbol":"PERP_OLD_USDC","display_symbol_name":"OLD","quote_tick":0.1,"status":"DELISTED"}]}}"#;
        let futures = r#"{"success":true,"data":{"rows":[{"symbol":"PERP_BTC_USDC","24h_open":47546.7,"24h_close":47452.4,"24h_amount":4547574.728837}]}}"#;
        let p = parse_perps(info, Some(futures)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["woofi-perp:BTCUSDC", "woofi-perp:AAPLUSDC"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].last_price, p[0].quote_volume_24h), (Some("PERP_BTC_USDC"), Some(1), Some(47452.4), Some(4547574.728837)));
        assert_eq!(p[1].native.as_deref(), Some("PERP_AAPL_USDC_mythos"));
    }
}
