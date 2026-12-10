//! MEXC perpetuals (`BTC_USDT`, sized in contracts of `contractSize` coins).
//! Its spot socket speaks only protobuf, so spot is left out. Its REST answers
//! no page, so charts come through the server's relay; its socket takes one.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{decimals_of, num, product, unique, Product};
use crate::{shape, Venue, VenueError};

pub const REST: &str = "https://contract.mexc.com";

pub fn contracts_url() -> String {
    format!("{REST}/api/v1/contract/detail")
}

pub fn tickers_url() -> String {
    format!("{REST}/api/v1/contract/ticker")
}

fn data(body: &str) -> Result<Vec<Value>, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    if v["success"] != true {
        return Err(VenueError::Api { code: v["code"].as_i64().unwrap_or(-1), message: v["message"].as_str().unwrap_or_default().to_string() });
    }
    v["data"].as_array().cloned().ok_or_else(|| shape("mexc data"))
}

/// Listed perpetuals in the dollar's stablecoins (`state` 0), with the ticker
/// table's last price, change (a fraction) and turnover (`amount24`).
pub fn parse_perps(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(data) {
        Some(Ok(rows)) => rows.into_iter().filter_map(|r| Some((r["symbol"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let products = data(list)?
        .iter()
        .filter(|c| c["state"] == 0 && c["isHidden"] != true && matches!(c["quoteCoin"].as_str(), Some("USDT" | "USDC")))
        .filter_map(|c| {
            let native = c["symbol"].as_str()?;
            let t = stats.get(native);
            let change = t.and_then(|t| num(t.get("riseFallRate"))).map(|r| r * 100.0);
            product(Venue::MexcPerp, c["baseCoin"].as_str()?, c["quoteCoin"].as_str()?, native, num(c.get("priceUnit")).and_then(decimals_of), t.and_then(|t| num(t.get("amount24"))), t.and_then(|t| num(t.get("lastPrice"))), change)
        })
        .collect();
    Ok(unique(products))
}

/// The coins in each perpetual's contract, by its name.
pub fn contract_sizes(list: &str) -> HashMap<String, f64> {
    data(list).unwrap_or_default().iter().filter_map(|c| Some((c["symbol"].as_str()?.to_string(), num(c.get("contractSize"))?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn perpetuals_with_their_tickers() {
        let list = r#"{"success":true,"code":0,"data":[{"symbol":"BTC_USDT","baseCoin":"BTC","quoteCoin":"USDT","settleCoin":"USDT","contractSize":0.0001,"priceUnit":0.1,"state":0,"isHidden":false},{"symbol":"BTC_USD","baseCoin":"BTC","quoteCoin":"USD","contractSize":100,"priceUnit":0.1,"state":0}]}"#;
        let tickers = r#"{"success":true,"code":0,"data":[{"contractId":10,"symbol":"BTC_USDT","lastPrice":47450,"amount24":4081793728.76891,"riseFallRate":-0.0029}]}"#;
        let p = parse_perps(list, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["mexc-perp:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].last_price, p[0].change_pct), (Some("BTC_USDT"), Some(1), Some(47450.0), Some(-0.29)));
        assert_eq!(contract_sizes(list).get("BTC_USDT"), Some(&0.0001));
    }
}
