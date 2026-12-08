//! Indonesia Stock Exchange (BEI/IDX) catalog, TradingView wire protocol, and
//! WIB session awareness.
//!
//! No networking lives here: the server binaries run the WebSocket connection
//! to TradingView using the framing, session messages, and decoders defined
//! below.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{MarketRef, Product, Venue, VenueError};

/// TradingView chart WebSocket endpoint and required handshake headers.
pub const TV_WS_URL: &str = "wss://data.tradingview.com/socket.io/websocket?from=chart%2F&type=chart";
pub const TV_ORIGIN: &str = "https://www.tradingview.com";
pub const TV_AUTH_TOKEN: &str = "unauthorized_user_token";

/// Western Indonesian Time (WIB) offset from UTC, in milliseconds.
pub const WIB_OFFSET_MS: i64 = 7 * 3_600_000;

const RAW_SYMBOLS: &str = include_str!("../data/idx_symbols.json");

/// Core IDX indices guaranteed to be listed even if a partial symbol snapshot
/// omitted some of them.
const EXTRA_INDICES: [(&str, &str); 8] = [
    ("COMPOSITE", "IDX Composite Index (IHSG)"),
    ("LQ45", "IDX LQ45 Index"),
    ("IDX30", "IDX 30 Index"),
    ("IDX80", "IDX 80 Index"),
    ("IDXSMC_COM", "IDX SMC Composite Index"),
    ("KOMPAS100", "IDX Kompas 100 Index"),
    ("JII", "Jakarta Islamic Index"),
    ("IDXHIDIV20", "IDX High Dividend 20 Index"),
];

/// One entry in `crates/venues/data/idx_symbols.json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct IdxSymbol {
    pub symbol: String,
    pub name: String,
    pub kind: String,
    pub pricescale: i64,
    pub minmov: i64,
}

/// Parses an IDX symbol list JSON array.
pub fn parse_symbols(json_text: &str) -> Result<Vec<IdxSymbol>, VenueError> {
    let list: Vec<IdxSymbol> = serde_json::from_str(json_text)?;
    Ok(list)
}

/// Builds Muara catalogue `Product` entries from IDX symbols.
pub fn products_from_symbols(symbols: &[IdxSymbol], include_extra_indices: bool) -> Vec<Product> {
    let mut seen = HashSet::with_capacity(symbols.len() + EXTRA_INDICES.len());
    let mut out = Vec::with_capacity(symbols.len() + EXTRA_INDICES.len());

    let mut push_one = |sym: &str, name: &str, is_index: bool| {
        let up = sym.to_ascii_uppercase();
        if !seen.insert(up.clone()) {
            return;
        }
        let Some(market) = MarketRef::new(Venue::Idx, &up) else {
            return;
        };
        out.push(Product {
            market: market.to_string(),
            venue: Venue::Idx.id(),
            symbol: up.clone(),
            base: up,
            quote: "IDR".to_string(),
            kind: Venue::Idx.kind().as_str(),
            native: None,
            name: (!name.is_empty()).then(|| name.to_string()),
            price_decimals: Some(if is_index { 2 } else { 0 }),
            quote_volume_24h: None,
            last_price: None,
            change_pct: None,
            class: Some(if is_index { "index" } else { "stock" }),
        });
    };

    for s in symbols {
        push_one(&s.symbol, &s.name, s.kind.eq_ignore_ascii_case("index"));
    }
    if include_extra_indices {
        for (sym, name) in EXTRA_INDICES {
            push_one(sym, name, true);
        }
    }
    out
}

/// All bundled IDX products (equities + core indices).
pub fn products() -> Vec<Product> {
    match parse_symbols(RAW_SYMBOLS) {
        Ok(list) => products_from_symbols(&list, true),
        Err(_) => products_from_symbols(&[], true),
    }
}

/// TradingView full ticker for an IDX symbol: `BBCA` -> `IDX:BBCA`.
pub fn tv_symbol(symbol: &str) -> String {
    format!("IDX:{}", symbol.to_ascii_uppercase())
}

/// TradingView `resolve_symbol` payload for an IDX symbol.
pub fn resolve_symbol_spec(symbol: &str) -> String {
    format!(
        "={{\"adjustment\":\"splits\",\"session\":\"regular\",\"symbol\":\"{}\"}}",
        tv_symbol(symbol)
    )
}

/// Maps a Muara bar interval to a TradingView chart resolution string.
pub fn tv_resolution(interval: &str) -> Option<&'static str> {
    match interval {
        "1m" | "1" => Some("1"),
        "5m" | "5" => Some("5"),
        "15m" | "15" => Some("15"),
        "30m" | "30" => Some("30"),
        "1h" | "60" => Some("60"),
        "4h" | "240" => Some("240"),
        "1d" | "1D" | "D" => Some("1D"),
        "1w" | "1W" | "W" => Some("1W"),
        "1M" | "M" => Some("1M"),
        _ => None,
    }
}

/// Nominal duration of a supported IDX bar length in milliseconds.
pub fn interval_ms(interval: &str) -> Option<i64> {
    match tv_resolution(interval)? {
        "1" => Some(60_000),
        "5" => Some(5 * 60_000),
        "15" => Some(15 * 60_000),
        "30" => Some(30 * 60_000),
        "60" => Some(60 * 60_000),
        "240" => Some(240 * 60_000),
        "1D" => Some(86_400_000),
        "1W" => Some(7 * 86_400_000),
        "1M" => Some(30 * 86_400_000),
        _ => None,
    }
}

// ------------------------------------------------------------------ TradingView Socket.IO framing

/// Wraps a payload in TradingView's `~m~<len>~m~<payload>` frame format.
/// TradingView counts UTF-16 code units (JavaScript `String.length`).
pub fn encode_frame(payload: &str) -> String {
    let len = payload.encode_utf16().count();
    format!("~m~{len}~m~{payload}")
}

/// Encodes a TradingView RPC message `{ "m": method, "p": params }`.
pub fn encode_msg(method: &str, params: Value) -> String {
    let body = serde_json::to_string(&json!({ "m": method, "p": params }))
        .expect("TradingView RPC message serializes");
    encode_frame(&body)
}

/// Echo frame for a TradingView heartbeat payload (e.g. `~h~12`).
pub fn heartbeat_reply(heartbeat_payload: &str) -> String {
    encode_frame(heartbeat_payload)
}

/// A decoded TradingView Socket.IO frame.
#[derive(Clone, Debug, PartialEq)]
pub enum TvFrame {
    /// Server heartbeat (`~h~N`), which must be echoed back unchanged inside `~m~<len>~m~`.
    Heartbeat(String),
    /// Parsed JSON payload.
    Json(Value),
    /// Non-JSON, non-heartbeat frame payload.
    Raw(String),
}

/// Splits a raw TradingView WebSocket text message into its constituent frames.
///
/// Handles multiple concatenated `~m~<len>~m~<payload>` segments and UTF-16 code
/// unit lengths (matching JavaScript's `.length`).
pub fn decode_frames(raw: &str) -> Vec<TvFrame> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(after_head) = rest.strip_prefix("~m~") {
        let Some(sep) = after_head.find("~m~") else {
            break;
        };
        let Ok(want_units) = after_head[..sep].parse::<usize>() else {
            break;
        };
        let body = &after_head[sep + 3..];
        let Some(byte_end) = byte_index_after_utf16_units(body, want_units) else {
            break;
        };
        let payload = &body[..byte_end];
        rest = &body[byte_end..];

        if payload.starts_with("~h~") {
            out.push(TvFrame::Heartbeat(payload.to_string()));
        } else if let Ok(v) = serde_json::from_str::<Value>(payload) {
            out.push(TvFrame::Json(v));
        } else {
            out.push(TvFrame::Raw(payload.to_string()));
        }
    }
    out
}

fn byte_index_after_utf16_units(s: &str, target_units: usize) -> Option<usize> {
    if target_units == 0 {
        return Some(0);
    }
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        units += ch.len_utf16();
        let next_idx = byte_idx + ch.len_utf8();
        if units == target_units {
            return Some(next_idx);
        }
        if units > target_units {
            return None;
        }
    }
    None
}

// ------------------------------------------------------------------ TradingView message decoders

/// A single OHLCV bar decoded from TradingView (`open_time` in UTC milliseconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TvBar {
    pub open_time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl TvBar {
    /// Wire array shape consumed by Muara web: `[open_time, open, high, low, close, volume]`.
    pub fn as_row(self) -> [f64; 6] {
        [self.open_time as f64, self.open, self.high, self.low, self.close, self.volume]
    }
}

/// Metadata reported by TradingView in `symbol_resolved`.
#[derive(Clone, Debug, PartialEq)]
pub struct TvSymbolMeta {
    pub session: String,
    pub symbol: String,
    pub delayed: bool,
    pub delay_sec: i64,
    pub data_status: String,
    pub pricescale: Option<i64>,
}

/// Bars emitted by `timescale_update` (initial snapshot) or `du` (incremental/live update).
#[derive(Clone, Debug, PartialEq)]
pub struct TvSeriesUpdate {
    pub session: String,
    pub series_id: String,
    pub bars: Vec<TvBar>,
    pub is_snapshot: bool,
}

/// Live quote fields emitted by TradingView `qsd`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TvQuote {
    pub symbol: String,
    pub last: Option<f64>,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub prev_close: Option<f64>,
    pub volume: Option<f64>,
    pub change: Option<f64>,
    pub change_pct: Option<f64>,
    pub lp_time: Option<i64>,
    pub delayed: Option<bool>,
}

/// High-level events parsed from a TradingView JSON message.
#[derive(Clone, Debug, PartialEq)]
pub enum TvEvent {
    SeriesUpdate(TvSeriesUpdate),
    SeriesCompleted {
        session: String,
        series_id: String,
        update_mode: String,
    },
    SymbolResolved(TvSymbolMeta),
    QuoteData(TvQuote),
    SeriesError {
        session: String,
        message: String,
    },
    Other,
}

fn bar_from_entry(entry: &Value) -> Option<TvBar> {
    let arr = entry.get("v")?.as_array()?;
    if arr.len() < 5 {
        return None;
    }
    let ts_sec = arr[0].as_f64()?;
    let open = arr[1].as_f64()?;
    let high = arr[2].as_f64()?;
    let low = arr[3].as_f64()?;
    let close = arr[4].as_f64()?;
    let volume = arr
        .get(5)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() < 1e50)
        .unwrap_or(0.0);
    if !ts_sec.is_finite() || !open.is_finite() || !high.is_finite() || !low.is_finite() || !close.is_finite() {
        return None;
    }
    Some(TvBar {
        open_time: (ts_sec.round() as i64) * 1000,
        open,
        high,
        low,
        close,
        volume,
    })
}

/// Decodes a TradingView JSON message into zero or more `TvEvent`s.
pub fn decode_events(msg: &Value) -> Vec<TvEvent> {
    let Some(method) = msg.get("m").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(params) = msg.get("p").and_then(Value::as_array) else {
        return Vec::new();
    };

    match method {
        "timescale_update" | "du" => {
            let Some(session) = params.first().and_then(Value::as_str) else {
                return Vec::new();
            };
            let Some(obj) = params.get(1).and_then(Value::as_object) else {
                return Vec::new();
            };
            let is_snapshot = method == "timescale_update";
            let mut out = Vec::new();
            for (series_id, payload) in obj {
                let Some(rows) = payload.get("s").and_then(Value::as_array) else {
                    continue;
                };
                let bars: Vec<TvBar> = rows.iter().filter_map(bar_from_entry).collect();
                if !bars.is_empty() {
                    out.push(TvEvent::SeriesUpdate(TvSeriesUpdate {
                        session: session.to_string(),
                        series_id: series_id.clone(),
                        bars,
                        is_snapshot,
                    }));
                }
            }
            out
        }
        "series_completed" => {
            let Some(session) = params.first().and_then(Value::as_str) else {
                return Vec::new();
            };
            let series_id = params.get(1).and_then(Value::as_str).unwrap_or("sds_1").to_string();
            let update_mode = params.get(2).and_then(Value::as_str).unwrap_or("").to_string();
            vec![TvEvent::SeriesCompleted {
                session: session.to_string(),
                series_id,
                update_mode,
            }]
        }
        "symbol_resolved" => {
            let Some(session) = params.first().and_then(Value::as_str) else {
                return Vec::new();
            };
            let Some(info) = params.get(2).and_then(Value::as_object) else {
                return Vec::new();
            };
            let symbol = info
                .get("pro_name")
                .or_else(|| info.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let delay_sec = info.get("delay").and_then(Value::as_i64).unwrap_or(0);
            let data_status = info
                .get("data_status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let delayed = delay_sec > 0
                || data_status.to_ascii_lowercase().contains("delayed")
                || data_status.eq_ignore_ascii_case("endofday");
            let pricescale = info.get("pricescale").and_then(Value::as_i64);
            vec![TvEvent::SymbolResolved(TvSymbolMeta {
                session: session.to_string(),
                symbol,
                delayed,
                delay_sec,
                data_status,
                pricescale,
            })]
        }
        "qsd" => {
            let Some(payload) = params.get(1).and_then(Value::as_object) else {
                return Vec::new();
            };
            let Some(name) = payload.get("n").and_then(Value::as_str) else {
                return Vec::new();
            };
            if payload.get("s").and_then(Value::as_str) == Some("error") {
                return Vec::new();
            }
            let Some(v) = payload.get("v").and_then(Value::as_object) else {
                return Vec::new();
            };
            let f = |k: &str| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && x.abs() < 1e50);
            let delayed = v
                .get("data_status")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase().contains("delayed") || s.eq_ignore_ascii_case("endofday"))
                .or_else(|| v.get("delay").and_then(Value::as_i64).map(|d| d > 0));
            let sym = name.strip_prefix("IDX:").unwrap_or(name).to_ascii_uppercase();
            vec![TvEvent::QuoteData(TvQuote {
                symbol: sym,
                last: f("lp"),
                open: f("open_price"),
                high: f("high_price"),
                low: f("low_price"),
                prev_close: f("prev_close_price"),
                volume: f("volume"),
                change: f("ch"),
                change_pct: f("chp"),
                lp_time: v.get("lp_time").and_then(Value::as_i64).map(|s| s * 1000),
                delayed,
            })]
        }
        "symbol_error" | "series_error" | "critical_error" => {
            let session = params.first().and_then(Value::as_str).unwrap_or("").to_string();
            let message = params
                .iter()
                .skip(1)
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(": ");
            vec![TvEvent::SeriesError {
                session,
                message: if message.is_empty() { method.to_string() } else { message },
            }]
        }
        _ => vec![TvEvent::Other],
    }
}

// ------------------------------------------------------------------ IDX WIB (UTC+7) session awareness

/// Indonesia Stock Exchange regular trading session phase (WIB / UTC+7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdxSession {
    /// Pre-opening auction (08:45–09:00 WIB).
    PreOpen,
    /// Session 1 (Mon–Thu 09:00–12:00, Fri 09:00–11:30 WIB).
    Session1,
    /// Midday break (Mon–Thu 12:00–13:30, Fri 11:30–14:00 WIB).
    LunchBreak,
    /// Session 2 (Mon–Thu 13:30–15:49:59, Fri 14:00–15:49:59 WIB).
    Session2,
    /// Pre-closing auction (15:50–16:00 WIB).
    PreClose,
    /// Post-closing session (16:00–16:15 WIB).
    PostClose,
    /// Outside market hours or weekend.
    Closed,
}

/// Determines the IDX trading session phase for a UTC timestamp in milliseconds.
///
/// Uses WIB (UTC+7, no DST). Does not account for Indonesian national holidays.
pub fn idx_session_at(utc_ms: i64) -> IdxSession {
    const DAY_MS: i64 = 86_400_000;
    let wib_ms = utc_ms + WIB_OFFSET_MS;
    let days = wib_ms.div_euclid(DAY_MS);
    let time_sec = wib_ms.rem_euclid(DAY_MS) / 1000;
    // 1970-01-01 was Thursday (4); 0 = Sun, 1 = Mon, ..., 5 = Fri, 6 = Sat.
    let dow = (days + 4).rem_euclid(7);
    if dow == 0 || dow == 6 {
        return IdxSession::Closed;
    }
    let is_friday = dow == 5;
    let hms = |h: i64, m: i64, s: i64| h * 3600 + m * 60 + s;

    if time_sec >= hms(8, 45, 0) && time_sec < hms(9, 0, 0) {
        IdxSession::PreOpen
    } else if !is_friday {
        if time_sec >= hms(9, 0, 0) && time_sec < hms(12, 0, 0) {
            IdxSession::Session1
        } else if time_sec >= hms(12, 0, 0) && time_sec < hms(13, 30, 0) {
            IdxSession::LunchBreak
        } else if time_sec >= hms(13, 30, 0) && time_sec < hms(15, 50, 0) {
            IdxSession::Session2
        } else if time_sec >= hms(15, 50, 0) && time_sec < hms(16, 0, 0) {
            IdxSession::PreClose
        } else if time_sec >= hms(16, 0, 0) && time_sec < hms(16, 15, 0) {
            IdxSession::PostClose
        } else {
            IdxSession::Closed
        }
    } else if time_sec >= hms(9, 0, 0) && time_sec < hms(11, 30, 0) {
        IdxSession::Session1
    } else if time_sec >= hms(11, 30, 0) && time_sec < hms(14, 0, 0) {
        IdxSession::LunchBreak
    } else if time_sec >= hms(14, 0, 0) && time_sec < hms(15, 50, 0) {
        IdxSession::Session2
    } else if time_sec >= hms(15, 50, 0) && time_sec < hms(16, 0, 0) {
        IdxSession::PreClose
    } else if time_sec >= hms(16, 0, 0) && time_sec < hms(16, 15, 0) {
        IdxSession::PostClose
    } else {
        IdxSession::Closed
    }
}

/// True when IDX is actively accepting trades or auction orders (WIB).
pub fn is_idx_active(utc_ms: i64) -> bool {
    !matches!(idx_session_at(utc_ms), IdxSession::Closed | IdxSession::LunchBreak)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_encode_and_decode_roundtrip() {
        let m1 = encode_msg("set_auth_token", json!([TV_AUTH_TOKEN]));
        let hb = heartbeat_reply("~h~42");
        let combined = format!("{m1}{hb}");
        let frames = decode_frames(&combined);
        assert_eq!(frames.len(), 2);
        match &frames[0] {
            TvFrame::Json(v) => {
                assert_eq!(v["m"], "set_auth_token");
                assert_eq!(v["p"][0], TV_AUTH_TOKEN);
            }
            other => panic!("expected Json frame, got {other:?}"),
        }
        assert_eq!(frames[1], TvFrame::Heartbeat("~h~42".to_string()));
    }

    #[test]
    fn frame_handles_non_ascii_utf16_lengths() {
        let payload = r#"{"m":"note","p":["PT Bank — Tbk 🚀"]}"#;
        let encoded = encode_frame(payload);
        // 🚀 is 2 UTF-16 code units, 4 UTF-8 bytes.
        assert_eq!(encoded, format!("~m~{}~m~{payload}", payload.encode_utf16().count()));
        let decoded = decode_frames(&encoded);
        assert_eq!(decoded.len(), 1);
        assert!(matches!(&decoded[0], TvFrame::Json(v) if v["p"][0] == "PT Bank — Tbk 🚀"));
    }

    #[test]
    fn heartbeat_echo_matches_tradingview_format() {
        let raw = "~m~4~m~~h~7";
        let frames = decode_frames(raw);
        assert_eq!(frames, vec![TvFrame::Heartbeat("~h~7".to_string())]);
        assert_eq!(heartbeat_reply("~h~7"), "~m~4~m~~h~7");
    }

    #[test]
    fn decodes_timescale_update_and_du_series_bars() {
        let snapshot: Value = serde_json::from_str(
            r#"{
                "m": "timescale_update",
                "p": ["cs_abc", {
                    "sds_1": {
                        "s": [
                            {"i": 0, "v": [1733709600.0, 9950.0, 10025.0, 9925.0, 10000.0, 1250000.0]},
                            {"i": 1, "v": [1733709900.0, 10000.0, 10050.0, 9975.0, 10025.0, 840000.0]}
                        ]
                    }
                }]
            }"#,
        )
        .unwrap();
        let events = decode_events(&snapshot);
        assert_eq!(
            events,
            vec![TvEvent::SeriesUpdate(TvSeriesUpdate {
                session: "cs_abc".to_string(),
                series_id: "sds_1".to_string(),
                is_snapshot: true,
                bars: vec![
                    TvBar { open_time: 1_733_709_600_000, open: 9950.0, high: 10025.0, low: 9925.0, close: 10000.0, volume: 1_250_000.0 },
                    TvBar { open_time: 1_733_709_900_000, open: 10000.0, high: 10050.0, low: 9975.0, close: 10025.0, volume: 840_000.0 },
                ],
            })]
        );

        let du: Value = serde_json::from_str(
            r#"{
                "m": "du",
                "p": ["cs_abc", {
                    "sds_1": {
                        "s": [
                            {"i": 1, "v": [1733709900.0, 10000.0, 10075.0, 9975.0, 10050.0, 910000.0]}
                        ]
                    }
                }]
            }"#,
        )
        .unwrap();
        let events = decode_events(&du);
        assert_eq!(
            events,
            vec![TvEvent::SeriesUpdate(TvSeriesUpdate {
                session: "cs_abc".to_string(),
                series_id: "sds_1".to_string(),
                is_snapshot: false,
                bars: vec![TvBar { open_time: 1_733_709_900_000, open: 10000.0, high: 10075.0, low: 9975.0, close: 10050.0, volume: 910_000.0 }],
            })]
        );
    }

    #[test]
    fn decodes_symbol_resolved_delay_and_qsd_quote() {
        let resolved: Value = serde_json::from_str(
            r#"{
                "m": "symbol_resolved",
                "p": ["cs_1", "sds_sym_1", {"pro_name": "IDX:BBCA", "delay": 600, "data_status": "delayed_streaming", "pricescale": 1}]
            }"#,
        )
        .unwrap();
        assert_eq!(
            decode_events(&resolved),
            vec![TvEvent::SymbolResolved(TvSymbolMeta {
                session: "cs_1".to_string(),
                symbol: "IDX:BBCA".to_string(),
                delayed: true,
                delay_sec: 600,
                data_status: "delayed_streaming".to_string(),
                pricescale: Some(1),
            })]
        );

        let qsd: Value = serde_json::from_str(
            r#"{
                "m": "qsd",
                "p": ["qs_1", {"n": "IDX:BBCA", "s": "ok", "v": {"lp": 9975.0, "volume": 51200000.0, "ch": 125.0, "chp": 1.27, "lp_time": 1733710000}}]
            }"#,
        )
        .unwrap();
        assert_eq!(
            decode_events(&qsd),
            vec![TvEvent::QuoteData(TvQuote {
                symbol: "BBCA".to_string(),
                last: Some(9975.0),
                volume: Some(51_200_000.0),
                change: Some(125.0),
                change_pct: Some(1.27),
                lp_time: Some(1_733_710_000_000),
                ..Default::default()
            })]
        );

        // TradingView uses 1e+100 as an N/A sentinel for index volume in qsd.
        let idx_qsd: Value = serde_json::from_str(
            r#"{
                "m": "qsd",
                "p": ["qs_1", {"n": "IDX:COMPOSITE", "s": "ok", "v": {"lp": 5357.995, "volume": 1e+100}}]
            }"#,
        )
        .unwrap();
        assert_eq!(
            decode_events(&idx_qsd),
            vec![TvEvent::QuoteData(TvQuote {
                symbol: "COMPOSITE".to_string(),
                last: Some(5357.995),
                volume: None,
                ..Default::default()
            })]
        );
    }

    #[test]
    fn interval_mapping_covers_supported_timeframes() {
        for (muara, tv) in [
            ("1m", "1"),
            ("5m", "5"),
            ("15m", "15"),
            ("30m", "30"),
            ("1h", "60"),
            ("4h", "240"),
            ("1d", "1D"),
            ("1w", "1W"),
            ("1M", "1M"),
        ] {
            assert_eq!(tv_resolution(muara), Some(tv));
            assert!(interval_ms(muara).is_some());
        }
        assert_eq!(tv_resolution("2h"), None);
        assert_eq!(tv_resolution("3d"), None);
    }

    #[test]
    fn bundled_catalog_emits_stocks_and_indices_with_idr_and_decimals() {
        let all = products();
        assert!(all.len() >= 840, "expected full IDX catalog, got {}", all.len());
        let bbca = all.iter().find(|p| p.market == "idx:BBCA").expect("BBCA listed");
        assert_eq!(bbca.venue, "idx");
        assert_eq!(bbca.quote, "IDR");
        assert_eq!(bbca.class, Some("stock"));
        assert_eq!(bbca.price_decimals, Some(0));
        assert!(bbca.name.as_deref().unwrap_or("").contains("Central Asia"));

        let ihsg = all.iter().find(|p| p.market == "idx:COMPOSITE").expect("COMPOSITE listed");
        assert_eq!(ihsg.class, Some("index"));
        assert_eq!(ihsg.price_decimals, Some(2));

        let smc = all.iter().find(|p| p.market == "idx:IDXSMC_COM").expect("IDXSMC_COM listed");
        assert_eq!(smc.class, Some("index"));
    }

    #[test]
    fn wib_sessions_match_idx_schedule() {
        // 2026-12-07 is a Monday. UTC 02:30 = 09:30 WIB (Session 1).
        let mon_0000_utc = 20_794 * 86_400_000i64; // 2026-12-07 00:00:00 UTC
        assert_eq!(idx_session_at(mon_0000_utc + 2 * 3_600_000 + 30 * 60_000), IdxSession::Session1);
        // UTC 05:30 = 12:30 WIB (Monday LunchBreak)
        assert_eq!(idx_session_at(mon_0000_utc + 5 * 3_600_000 + 30 * 60_000), IdxSession::LunchBreak);
        // UTC 07:00 = 14:00 WIB (Monday Session 2)
        assert_eq!(idx_session_at(mon_0000_utc + 7 * 3_600_000), IdxSession::Session2);
        // UTC 08:55 = 15:55 WIB (PreClose)
        assert_eq!(idx_session_at(mon_0000_utc + 8 * 3_600_000 + 55 * 60_000), IdxSession::PreClose);
        // UTC 09:05 = 16:05 WIB (PostClose)
        assert_eq!(idx_session_at(mon_0000_utc + 9 * 3_600_000 + 5 * 60_000), IdxSession::PostClose);
        // UTC 10:00 = 17:00 WIB (Closed)
        assert_eq!(idx_session_at(mon_0000_utc + 10 * 3_600_000), IdxSession::Closed);

        // Friday 2026-12-11: UTC 04:45 = 11:45 WIB (Friday LunchBreak starts 11:30!)
        let fri_0000_utc = (20_794 + 4) * 86_400_000i64;
        assert_eq!(idx_session_at(fri_0000_utc + 4 * 3_600_000 + 45 * 60_000), IdxSession::LunchBreak);
        // Friday UTC 06:45 = 13:45 WIB (still LunchBreak until 14:00 WIB!)
        assert_eq!(idx_session_at(fri_0000_utc + 6 * 3_600_000 + 45 * 60_000), IdxSession::LunchBreak);
        // Friday UTC 07:05 = 14:05 WIB (Session 2)
        assert_eq!(idx_session_at(fri_0000_utc + 7 * 3_600_000 + 5 * 60_000), IdxSession::Session2);

        // Saturday 2026-12-12: Closed all day
        let sat_0000_utc = (20_794 + 5) * 86_400_000i64;
        assert_eq!(idx_session_at(sat_0000_utc + 3 * 3_600_000), IdxSession::Closed);
    }
}
