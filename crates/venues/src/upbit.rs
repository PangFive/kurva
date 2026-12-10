//! Upbit spot, and Bithumb's, which speaks the same API: markets named
//! `KRW-BTC`, quote first, in won, bitcoin and USDT. Its REST answers a page
//! and its socket sends trades and the book with the `SIMPLE` field names.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{num, product, unique, Product};
use crate::{shape, Venue, VenueError};

pub fn markets_url() -> String {
    "https://api.upbit.com/v1/market/all".into()
}

pub fn tickers_url() -> String {
    "https://api.upbit.com/v1/ticker/all?quote_currencies=KRW,BTC,USDT".into()
}

/// Upbit's and Bithumb's market list: `[{"market":"KRW-BTC",…}]`.
pub(crate) fn markets(body: &str) -> Result<Vec<(String, String, String)>, VenueError> {
    let v: Value = serde_json::from_str(body)?;
    let list = v.as_array().ok_or_else(|| shape("upbit markets"))?;
    Ok(list
        .iter()
        .filter_map(|m| {
            let native = m["market"].as_str()?;
            let (quote, base) = native.split_once('-')?;
            Some((base.to_string(), quote.to_string(), native.to_string()))
        })
        .collect())
}

/// Every market, with the ticker table's last price, signed 24h change (a
/// fraction) and 24h turnover in the quote.
pub fn parse_spot(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: HashMap<String, Value> = match tickers.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Array(rows))) => rows.into_iter().filter_map(|r| Some((r["market"].as_str()?.to_string(), r))).collect(),
        _ => HashMap::new(),
    };
    let products = markets(list)?
        .iter()
        .filter_map(|(base, quote, native)| {
            let t = stats.get(native);
            let change = t.and_then(|t| num(t.get("signed_change_rate"))).map(|r| r * 100.0);
            product(Venue::UpbitSpot, base, quote, native, None, t.and_then(|t| num(t.get("acc_trade_price_24h"))), t.and_then(|t| num(t.get("trade_price"))), change)
        })
        .collect();
    Ok(unique(products))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn markets_quote_first_with_the_ticker_table() {
        let list = r#"[{"market":"KRW-BTC","korean_name":"비트코인","english_name":"Bitcoin"},{"market":"BTC-ETH","english_name":"Ethereum"},{"market":"USDT-BTC","english_name":"Bitcoin"}]"#;
        let tickers = r#"[{"market":"KRW-BTC","trade_price":64101000.00000000,"signed_change_rate":-0.0016820072,"acc_trade_price_24h":211999466633.83325,"opening_price":64251000.00000000}]"#;
        let p = parse_spot(list, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["upbit-spot:BTCKRW", "upbit-spot:ETHBTC", "upbit-spot:BTCUSDT"]);
        assert_eq!((p[0].native.as_deref(), p[0].last_price, p[0].quote_volume_24h), (Some("KRW-BTC"), Some(64101000.0), Some(211999466633.83325)));
        assert!((p[0].change_pct.unwrap() + 0.1682).abs() < 1e-3);
        assert!(parse_spot("{}", None).is_err());
    }
}
