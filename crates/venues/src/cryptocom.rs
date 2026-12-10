//! Crypto.com Exchange: spot (`BTC_USDT`) and perpetuals (`BTCUSD-PERP`,
//! sized in coins), one instrument list and one ticker table for both. Its
//! REST answers a page; its socket sends every trade with the taker's side.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{num, product, tick_decimals, unique, Product};
use crate::{shape, Venue, VenueError};

pub const REST: &str = "https://api.crypto.com/exchange/v1";

pub fn instruments_url() -> String {
    format!("{REST}/public/get-instruments")
}

pub fn tickers_url() -> String {
    format!("{REST}/public/get-tickers")
}

fn rows(body: &str) -> Result<Vec<Value>, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    if v["code"] != 0 {
        return Err(VenueError::Api { code: v["code"].as_i64().unwrap_or(-1), message: v["message"].as_str().unwrap_or_default().to_string() });
    }
    v["result"]["data"].as_array().cloned().ok_or_else(|| shape("crypto.com data"))
}

/// Tradable pairs (`CCY_PAIR`) or perpetuals (`PERPETUAL_SWAP`), with the
/// ticker table's last price (`a`), change (`c`, a fraction) and turnover (`vv`).
pub fn parse_products(venue: Venue, list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(rows) {
        Some(Ok(rows)) => rows.into_iter().filter_map(|r| Some((r["i"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let kind = if venue == Venue::CryptocomPerp { "PERPETUAL_SWAP" } else { "CCY_PAIR" };
    let products = rows(list)?
        .iter()
        .filter(|i| i["inst_type"] == kind && i["tradable"] == true)
        .filter_map(|i| {
            let native = i["symbol"].as_str()?;
            let t = stats.get(native);
            let change = t.and_then(|t| num(t.get("c"))).map(|r| r * 100.0);
            product(venue, i["base_ccy"].as_str()?, i["quote_ccy"].as_str()?, native, tick_decimals(i["price_tick_size"].as_str()), t.and_then(|t| num(t.get("vv"))), t.and_then(|t| num(t.get("a"))), change)
        })
        .collect();
    Ok(unique(products))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    const INSTRUMENTS: &str = r#"{"id":-1,"method":"public/get-instruments","code":0,"result":{"data":[
        {"symbol":"BTCUSD-PERP","inst_type":"PERPETUAL_SWAP","base_ccy":"BTC","quote_ccy":"USD","price_tick_size":"0.1","tradable":true,"contract_size":"1"},
        {"symbol":"BTC_USDT","inst_type":"CCY_PAIR","base_ccy":"BTC","quote_ccy":"USDT","price_tick_size":"0.01","tradable":true},
        {"symbol":"BTCUSD-260327","inst_type":"FUTURE","base_ccy":"BTC","quote_ccy":"USD","price_tick_size":"0.1","tradable":true}]}}"#;
    const TICKERS: &str = r#"{"id":-1,"method":"public/get-tickers","code":0,"result":{"data":[{"i":"BTCUSD-PERP","h":"48267.6","l":"46015.0","a":"47440.8","v":"2419.2411","vv":"114493980.93","c":"-0.0044","t":1796727461371}]}}"#;

    #[test]
    fn spot_and_perpetuals_from_one_list() {
        let perps = parse_products(Venue::CryptocomPerp, INSTRUMENTS, Some(TICKERS)).unwrap();
        assert_eq!(perps.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["cryptocom-perp:BTCUSD"], "dated futures stay out");
        assert_eq!((perps[0].native.as_deref(), perps[0].price_decimals, perps[0].last_price, perps[0].change_pct), (Some("BTCUSD-PERP"), Some(1), Some(47440.8), Some(-0.44)));
        let spot = parse_products(Venue::CryptocomSpot, INSTRUMENTS, None).unwrap();
        assert_eq!((spot[0].market.as_str(), spot[0].native.as_deref()), ("cryptocom-spot:BTCUSDT", Some("BTC_USDT")));
    }
}
