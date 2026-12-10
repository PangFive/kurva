//! Nado perpetuals, named by product number as Lighter's are; prices and
//! sizes on its socket and candles are integers scaled by 10^18.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{decimals_of, num, product, unique, Product};
use crate::{shape, Venue, VenueError};

pub const ARCHIVE: &str = "https://api.prod.nado.xyz/archive/v2";

pub fn symbols_url() -> String {
    format!("{ARCHIVE}/symbols")
}

pub fn tickers_url() -> String {
    format!("{ARCHIVE}/tickers?market=perp")
}

/// Live perpetuals, the product number as the native name, with the ticker
/// table's last price, change (a percent) and turnover. The margin is USDT0, a
/// bridged USDT.
pub fn parse_perps(symbols: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<u64, Value> = match tickers.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Object(rows))) => rows.into_iter().filter_map(|(_, r)| Some((r["product_id"].as_u64()?, r))).collect(),
        _ => HashMap::new(),
    };
    let v: Value = serde_json::from_str(symbols)?;
    let list = v.as_object().ok_or_else(|| shape("nado symbols"))?;
    let mut products: Vec<Product> = list
        .values()
        .filter(|s| s["type"] == "perp" && s["trading_status"] == "live")
        .filter_map(|s| {
            let id = s["product_id"].as_u64()?;
            let base = s["symbol"].as_str()?.strip_suffix("-PERP")?;
            let tick = num(s.get("price_increment_x18")).map(|t| t / 1e18).and_then(decimals_of);
            let t = stats.get(&id);
            product(Venue::NadoPerp, base, "USDT", &id.to_string(), tick, t.and_then(|t| num(t.get("quote_volume"))), t.and_then(|t| num(t.get("last_price"))), t.and_then(|t| num(t.get("price_change_percent_24h"))))
        })
        .collect();
    products.sort_by(|a, b| a.native.cmp(&b.native));
    Ok(unique(products))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn live_perpetuals_by_product_number() {
        let symbols = r#"{"BTC-PERP":{"type":"perp","product_id":2,"symbol":"BTC-PERP","price_increment_x18":"1000000000000000000","trading_status":"live"},
            "USDT0":{"type":"spot","product_id":0,"symbol":"USDT0","price_increment_x18":"1","trading_status":"live"},
            "OLD-PERP":{"type":"perp","product_id":9,"symbol":"OLD-PERP","price_increment_x18":"1","trading_status":"not_tradable"}}"#;
        let tickers = r#"{"BTC-PERP_USDT0":{"product_id":2,"ticker_id":"BTC-PERP_USDT0","base_currency":"BTC-PERP","quote_currency":"USDT0","last_price":47443.0,"base_volume":3707.86245,"quote_volume":175475647.09254923,"price_change_percent_24h":-0.3978505572532146}}"#;
        let p = parse_perps(symbols, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["nado-perp:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].last_price), (Some("2"), Some(0), Some(47443.0)));
    }

}
