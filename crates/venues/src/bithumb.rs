//! Bithumb spot: Upbit's API to the letter — `KRW-BTC`, the same socket frames
//! (see upbit) — on its own hosts. Its 24h figures come from its older public
//! ticker, which lists every won market in one answer.

use serde_json::Value;

use crate::catalog::{num, product, unique, Product};
use crate::upbit::markets;
use crate::{Venue, VenueError};

pub fn markets_url() -> String {
    "https://api.bithumb.com/v1/market/all".into()
}

pub fn tickers_url() -> String {
    "https://api.bithumb.com/public/ticker/ALL_KRW".into()
}

/// Every market; won markets with the last price, 24h change (a percent) and turnover.
pub fn parse_spot(list: &str, tickers: Option<&str>) -> Result<Vec<Product>, VenueError> {
    let stats: Value = tickers.and_then(|t| serde_json::from_str::<Value>(t).ok()).map(|v| v["data"].clone()).unwrap_or(Value::Null);
    let products = markets(list)?
        .iter()
        .filter_map(|(base, quote, native)| {
            let t = (quote == "KRW").then(|| stats.get(base.as_str())).flatten();
            product(Venue::BithumbSpot, base, quote, native, None, t.and_then(|t| num(t.get("acc_trade_value_24H"))), t.and_then(|t| num(t.get("closing_price"))), t.and_then(|t| num(t.get("fluctate_rate_24H"))))
        })
        .collect();
    Ok(unique(products))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured 2026-12-08, trimmed.
    #[test]
    fn won_markets_carry_the_public_ticker() {
        let list = r#"[{"market":"KRW-BTC","korean_name":"비트코인","english_name":"Bitcoin","market_warning":"NONE"},{"market":"BTC-ETH","english_name":"Ethereum","market_warning":"NONE"}]"#;
        let tickers = r#"{"status":"0000","data":{"BTC":{"opening_price":"62977000","closing_price":"64399000","acc_trade_value_24H":"118887955460.42126","fluctate_rate_24H":"-0.05"},"date":"1796727460000"}}"#;
        let p = parse_spot(list, Some(tickers)).unwrap();
        assert_eq!(p.iter().map(|p| p.market.as_str()).collect::<Vec<_>>(), ["bithumb-spot:BTCKRW", "bithumb-spot:ETHBTC"]);
        assert_eq!((p[0].last_price, p[0].change_pct, p[0].quote_volume_24h), (Some(64399000.0), Some(-0.05), Some(118887955460.42126)));
        assert_eq!(p[1].last_price, None, "the bitcoin market's stats are not in the won table");
    }
}
