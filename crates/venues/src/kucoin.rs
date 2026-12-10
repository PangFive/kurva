//! KuCoin spot (`BTC-USDT`) and USDT-margined perpetuals (`XBTUSDTM`, sized in
//! contracts of `multiplier` coins; bitcoin is XBT). Its REST answers no page,
//! so charts come through the server's relay; its sockets want a token first,
//! handed out by a POST no page may make, so the relay asks for it (see
//! `bullet:` in the server's dns module) and the page's sockets go through the relay too.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{decimals_of, num, product, tick_decimals, unique, Product};
use crate::{shape, Venue, VenueError};

pub const SPOT_REST: &str = "https://api.kucoin.com";
pub const FUTURES_REST: &str = "https://api-futures.kucoin.com";

pub fn spot_symbols_url() -> String {
    format!("{SPOT_REST}/api/v2/symbols")
}

pub fn spot_tickers_url() -> String {
    format!("{SPOT_REST}/api/v1/market/allTickers")
}

/// Every open contract, with its last price and 24h figures.
pub fn contracts_url() -> String {
    format!("{FUTURES_REST}/api/v1/contracts/active")
}

fn data(body: &str) -> Result<Value, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    if v["code"] != "200000" {
        return Err(VenueError::Api { code: v["code"].as_str().and_then(|c| c.parse().ok()).unwrap_or(-1), message: v["msg"].as_str().unwrap_or_default().to_string() });
    }
    Ok(v["data"].clone())
}

/// KuCoin spells bitcoin XBT on its futures.
fn coin(name: &str) -> &str {
    if name == "XBT" { "BTC" } else { name }
}

/// Tradable spot pairs, with the ticker table's last price, change (a
/// fraction) and turnover (`volValue`).
pub fn parse_spot(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(data) {
        Some(Ok(v)) => v["ticker"].as_array().into_iter().flatten().filter_map(|t| Some((t["symbol"].as_str()?.to_string(), t.clone()))).collect(),
        _ => HashMap::new(),
    };
    let list = data(list)?;
    let products = list
        .as_array()
        .ok_or_else(|| shape("kucoin symbols"))?
        .iter()
        .filter(|s| s["enableTrading"] == true)
        .filter_map(|s| {
            let native = s["symbol"].as_str()?;
            let t = stats.get(native);
            let change = t.and_then(|t| num(t.get("changeRate"))).map(|r| r * 100.0);
            product(Venue::KucoinSpot, s["baseCurrency"].as_str()?, s["quoteCurrency"].as_str()?, native, tick_decimals(s["priceIncrement"].as_str()), t.and_then(|t| num(t.get("volValue"))), t.and_then(|t| num(t.get("last"))), change)
        })
        .collect();
    Ok(unique(products))
}

/// Open linear perpetuals in the dollar's stablecoins.
pub fn parse_perps(body: &str) -> Result<Vec<Product>, VenueError> {
    let list = data(body)?;
    let products = list
        .as_array()
        .ok_or_else(|| shape("kucoin contracts"))?
        .iter()
        .filter(|c| c["status"] == "Open" && c["isInverse"] == false && c["type"] == "FFWCSX" && matches!(c["quoteCurrency"].as_str(), Some("USDT" | "USDC")))
        .filter_map(|c| {
            let change = num(c.get("priceChgPct")).map(|r| r * 100.0);
            product(Venue::KucoinPerp, coin(c["baseCurrency"].as_str()?), c["quoteCurrency"].as_str()?, c["symbol"].as_str()?, num(c.get("tickSize")).and_then(decimals_of), num(c.get("turnoverOf24h")), num(c.get("lastTradePrice")), change)
        })
        .collect();
    Ok(unique(products))
}

/// The coins in each perpetual's contract, by its name.
pub fn contract_sizes(body: &str) -> HashMap<String, f64> {
    data(body).ok().and_then(|v| v.as_array().cloned()).into_iter().flatten().filter_map(|c| Some((c["symbol"].as_str()?.to_string(), num(c.get("multiplier"))?))).collect()
}

/// The socket address in a token answer: its first server, with the token.
pub fn socket_address(answer: &str) -> Option<String> {
    let v = data(answer).ok()?;
    let server = v["instanceServers"].get(0)?["endpoint"].as_str()?;
    Some(format!("{server}?token={}&connectId=muara", v["token"].as_str()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn spot_and_perps() {
        let symbols = r#"{"code":"200000","data":[{"symbol":"BTC-USDT","baseCurrency":"BTC","quoteCurrency":"USDT","priceIncrement":"0.1","enableTrading":true},{"symbol":"OLD-USDT","baseCurrency":"OLD","quoteCurrency":"USDT","priceIncrement":"0.1","enableTrading":false}]}"#;
        let tickers = r#"{"code":"200000","data":{"time":1796727460034,"ticker":[{"symbol":"BTC-USDT","changeRate":"-0.0076","last":"47450.1","volValue":"151855349.6"}]}}"#;
        let s = parse_spot(symbols, Some(tickers)).unwrap();
        assert_eq!(s.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["kucoin-spot:BTCUSDT"]);
        assert_eq!((s[0].native.as_deref(), s[0].price_decimals, s[0].last_price), (Some("BTC-USDT"), Some(1), Some(47450.1)));
        let contracts = r#"{"code":"200000","data":[{"symbol":"XBTUSDTM","baseCurrency":"XBT","quoteCurrency":"USDT","status":"Open","type":"FFWCSX","multiplier":0.001,"tickSize":0.1,"lastTradePrice":47449.9,"priceChgPct":-0.0037,"turnoverOf24h":801663877.8836,"isInverse":false},{"symbol":"XBTUSDM","baseCurrency":"XBT","quoteCurrency":"USD","status":"Open","type":"FFWCSX","multiplier":-1,"isInverse":true}]}"#;
        let p = parse_perps(contracts).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["kucoin-perp:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].price_decimals, p[0].change_pct), (Some("XBTUSDTM"), Some(1), Some(-0.37)));
        assert_eq!(contract_sizes(contracts).get("XBTUSDTM"), Some(&0.001));
        assert!(parse_perps(r#"{"code":"400100","msg":"busy"}"#).is_err());
    }

    #[test]
    fn a_token_answer_is_a_socket_address() {
        let answer = r#"{"code":"200000","data":{"token":"abc=","instanceServers":[{"endpoint":"wss://ws-api-spot.kucoin.com/","encrypt":true,"protocol":"websocket","pingInterval":18000,"pingTimeout":10000}]}}"#;
        assert_eq!(socket_address(answer).as_deref(), Some("wss://ws-api-spot.kucoin.com/?token=abc=&connectId=muara"));
    }
}
