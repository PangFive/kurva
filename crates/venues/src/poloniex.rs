//! Poloniex spot (`BTC_USDT`) and USDT perpetuals (`BTC_USDT_PERP`, sized in
//! contracts of `ctVal` coins). Its REST answers no page, so charts come
//! through the server's relay; its sockets take one.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{decimals_of, num, product, unique, Product};
use crate::{shape, Venue, VenueError};

pub const REST: &str = "https://api.poloniex.com";

pub fn spot_symbols_url() -> String {
    format!("{REST}/markets")
}

pub fn spot_tickers_url() -> String {
    format!("{REST}/markets/ticker24h")
}

pub fn contracts_url() -> String {
    format!("{REST}/v3/market/allInstruments")
}

pub fn perp_tickers_url() -> String {
    format!("{REST}/v3/market/tickers")
}

/// The futures answers' `data`, or the error they carry.
fn data(body: &str) -> Result<Vec<Value>, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    if v["code"] != 200 {
        return Err(VenueError::Api { code: v["code"].as_i64().unwrap_or(-1), message: v["msg"].as_str().unwrap_or_default().to_string() });
    }
    v["data"].as_array().cloned().ok_or_else(|| shape("poloniex data"))
}

/// Spot markets trading now (`NORMAL`), with the 24-hour table's close,
/// turnover in the quote (`amount`) and change (a fraction).
pub fn parse_spot(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Array(rows))) => rows.into_iter().filter_map(|r| Some((r["symbol"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let list: Value = serde_json::from_str(list)?;
    let products = list
        .as_array()
        .ok_or_else(|| shape("poloniex markets"))?
        .iter()
        .filter(|m| m["state"] == "NORMAL")
        .filter_map(|m| {
            let native = m["symbol"].as_str()?;
            let t = stats.get(native);
            let decimals = m["symbolTradeLimit"]["priceScale"].as_u64().and_then(|d| u8::try_from(d).ok());
            let change = t.and_then(|t| num(t.get("dailyChange"))).map(|c| c * 100.0);
            product(Venue::PoloniexSpot, m["baseCurrencyName"].as_str()?, m["quoteCurrencyName"].as_str()?, native, decimals, t.and_then(|t| num(t.get("amount"))), t.and_then(|t| num(t.get("close"))), change)
        })
        .collect();
    Ok(unique(products))
}

/// Open USDT perpetuals, with the ticker table's close, turnover (`amt`) and change (`dC`, a fraction).
pub fn parse_perps(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(data) {
        Some(Ok(rows)) => rows.into_iter().filter_map(|r| Some((r["s"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let products = data(list)?
        .iter()
        .filter(|c| c["status"] == "OPEN")
        .filter_map(|c| {
            let native = c["symbol"].as_str()?;
            let t = stats.get(native);
            let change = t.and_then(|t| num(t.get("dC"))).map(|c| c * 100.0);
            product(Venue::PoloniexPerp, c["bCcy"].as_str()?, c["qCcy"].as_str()?, native, num(c.get("tSz")).and_then(decimals_of), t.and_then(|t| num(t.get("amt"))), t.and_then(|t| num(t.get("c"))), change)
        })
        .collect();
    Ok(unique(products))
}

/// The coins in each perpetual's contract (`ctVal`), by its name.
pub fn contract_sizes(list: &str) -> HashMap<String, f64> {
    data(list).unwrap_or_default().iter().filter_map(|c| Some((c["symbol"].as_str()?.to_string(), num(c.get("ctVal"))?))).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn spot_markets_with_their_tickers() {
        let list = r#"[{"symbol":"BTC_USDT","baseCurrencyName":"BTC","quoteCurrencyName":"USDT","state":"NORMAL","symbolTradeLimit":{"symbol":"BTC_USDT","priceScale":2}},{"symbol":"OLD_USDT","baseCurrencyName":"OLD","quoteCurrencyName":"USDT","state":"PAUSE","symbolTradeLimit":{"priceScale":4}}]"#;
        let tickers = r#"[{"symbol":"BTC_USDT","close":"46651.94","amount":"364240263.68074587","dailyChange":"-0.0274"}]"#;
        let p = parse_spot(list, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["poloniex-spot:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].last_price, p[0].change_pct), (Some("BTC_USDT"), Some(2), Some(46651.94), Some(-2.74)));
    }

    #[test]
    fn perpetuals_with_their_tickers() {
        let list = r#"{"code":200,"msg":"Success","data":[{"symbol":"BTC_USDT_PERP","bCcy":"BTC","qCcy":"USDT","tSz":"0.01","ctVal":"0.001","status":"OPEN"},{"symbol":"OLD_USDT_PERP","bCcy":"OLD","qCcy":"USDT","tSz":"0.1","ctVal":"1","status":"CLOSE"}]}"#;
        let tickers = r#"{"code":200,"msg":"Success","data":[{"s":"BTC_USDT_PERP","c":"46582.24","amt":"3497164.68202","dC":"-0.0291"}]}"#;
        let p = parse_perps(list, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["poloniex-perp:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].last_price), (Some("BTC_USDT_PERP"), Some(2), Some(46582.24)));
        assert_eq!(contract_sizes(list).get("BTC_USDT_PERP"), Some(&0.001));
    }

}
