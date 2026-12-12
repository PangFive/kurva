//! The streams behind a ticked pair: Binance's and Bybit's public trade and book
//! sockets, turned into the three recorded kinds and written as day files
//! (`muara_codec::recfile`). A pair's stream reconnects on its own, rolls at the
//! UTC day change, and stops writing while the disk cap pauses recording.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use muara_codec::heat;
use muara_codec::minutes::{self, Bar, MinuteRow};
use muara_codec::orders;
use muara_codec::recfile::{self, Header, Kind};
use muara_core::indicators::big_traders::{Aggregator, Trade};
use muara_core::time::DAY;

use crate::dns::Doh;
use crate::recorder::{day_name, now_ms, utc_day, PairConfig, Recorder};

/// How often a standing book is sampled into a column.
const BOOK_SAMPLE: Duration = Duration::from_secs(2);
/// How often what has been collected is written out. Each write rewrites the
/// day's file whole, so this stays at minutes, not seconds.
const FLUSH_EVERY: Duration = Duration::from_secs(120);
/// Longest wait between two attempts at one stream.
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Bybit close a socket the client has not spoken on for twenty seconds; the
/// socket library answers their ping frame, this is the JSON one they also want.
const PING_EVERY: Duration = Duration::from_secs(15);
const PING: &str = "{\"op\":\"ping\"}";
/// Orders the aggregator remembers before joined ones are dropped; more than a
/// day of bubbles on any market.
const KEEP_ORDERS: usize = 50_000;

/// The exchange a venue id names and whether its perpetuals: `binance-perp`
/// is Binance's futures streams, `bybit-spot` its spot ones. None when this
/// build has no stream for the venue.
fn stream_of(venue: &str) -> Option<(&str, bool)> {
    match venue.rsplit_once('-')? {
        ("binance", "spot") => Some(("binance", false)),
        ("binance", "perp") => Some(("binance", true)),
        ("bybit", "spot") => Some(("bybit", false)),
        ("bybit", "perp") => Some(("bybit", true)),
        _ => None,
    }
}

/// Whether `venue` names Bybit, whose frames carry the market in the topic and
/// take a subscribe frame first.
fn is_bybit(venue: &str) -> bool {
    venue.split('-').next() == Some("bybit")
}

/// The three streams of one pair, or none when the pair's venue cannot be recorded.
pub async fn spawn(recorder: Arc<Recorder>, pair: PairConfig) -> Option<(JoinHandle<()>, Arc<AtomicI64>)> {
    let doh = recorder.doh()?;
    let venue = pair.venue.clone();
    let trades = pair.records(Kind::Trades) || pair.records(Kind::Orders);
    let book = pair.records(Kind::Book);
    if trades && stream_of(&venue).is_none() {
        tracing::warn!(venue = %venue, "no trade stream for this venue yet");
        return None;
    }
    let folder = recorder.folder_path(&pair);
    let last_write = Arc::new(AtomicI64::new(0));
    let returned = Arc::clone(&last_write);
    let task = tokio::spawn(async move {
        let mut tasks = Vec::new();
        if trades {
            let (folder, pair, doh, last) = (folder.clone(), pair.clone(), doh.clone(), last_write.clone());
            tasks.push(tokio::spawn(trade_stream(Arc::clone(&recorder), pair, doh, folder, last)));
        }
        if book {
            let book_venue = pair.book_venue().to_string();
            tasks.push(tokio::spawn(book_stream(Arc::clone(&recorder), pair, book_venue, doh, folder, last_write.clone())));
        }
        for task in tasks {
            let _ = task.await;
        }
    });
    Some((task, returned))
}

/// One day file's bytes, rebuilt from what is held in memory and written whole.
fn save_day(folder: &Path, kind: Kind, day: i64, decimals: u8, step: f64, payload: &[u8], last: &AtomicI64) -> std::io::Result<()> {
    let dir = folder.join(kind.name());
    std::fs::create_dir_all(&dir)?;
    let bytes = recfile::pack(Header { kind, decimals, base_time: day * DAY, step }, payload);
    let mut gz = Vec::with_capacity(bytes.len() / 2 + 64);
    let mut encoder = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::fast());
    encoder.write_all(&bytes)?;
    encoder.finish()?;
    std::fs::write(dir.join(format!("{}.tdc.gz", day_name(day))), gz)?;
    last.store(now_ms(), Ordering::Relaxed);
    Ok(())
}

/// The book as it stood at one instant: bids and asks with their sizes in coins.
#[derive(Default)]
struct Snapshot {
    bids: Vec<(f64, f64)>,
    asks: Vec<(f64, f64)>,
}

impl Snapshot {
    fn mid(&self) -> f64 {
        match (self.bids.iter().map(|(p, _)| *p).fold(f64::NEG_INFINITY, f64::max), self.asks.iter().map(|(p, _)| *p).fold(f64::INFINITY, f64::min)) {
            (bid, ask) if bid.is_finite() && ask.is_finite() => (bid + ask) / 2.0,
            (bid, _) if bid.is_finite() => bid,
            (_, ask) if ask.is_finite() => ask,
            _ => 0.0,
        }
    }

    /// The price step a day's columns use: about a percent of the price either
    /// side of the middle row.
    fn step_for(mid: f64) -> f64 {
        if mid > 0.0 {
            10f64.powf(mid.log10().floor() - 4.0)
        } else {
            1.0
        }
    }

    /// The column at `k`: the book summed into `heat::ROWS` rows of `step` around
    /// the middle row, the middle row's bids kept apart.
    fn column(&self, k: i64, step: f64) -> heat::Column {
        let mid = self.mid();
        let base = (mid / step).floor() as i64 - heat::MID as i64;
        let mut sums = vec![0f64; heat::ROWS];
        let mut bid_side = 0f64;
        for (side, levels) in [(true, &self.bids), (false, &self.asks)] {
            for (price, qty) in levels {
                let row = (price / step).floor() as i64 - base;
                let Some(row) = usize::try_from(row).ok().filter(|r| *r < heat::ROWS) else { continue };
                sums[row] += qty;
                if row == heat::MID && side {
                    bid_side += qty;
                }
            }
        }
        let q: Vec<u32> = sums.iter().map(|s| heat::quantize(*s)).collect();
        heat::Column { k, base, q, bid: heat::quantize(bid_side) }
    }
}

/// A day of book columns.
struct BookDay {
    day: i64,
    step: f64,
    columns: Vec<heat::Column>,
    dirty: bool,
}

impl BookDay {
    fn flush(&mut self, folder: &Path, last: &AtomicI64) {
        if !self.dirty || self.columns.is_empty() {
            return;
        }
        let payload = heat::encode(&self.columns);
        // A price's own decimals: the step already says how fine a row is, and
        // the reader only needs it for labels.
        let decimals = (-self.step.log10().floor()).max(0.0).min(8.0) as u8;
        if save_day(folder, Kind::Book, self.day, decimals, self.step, &payload, last).is_ok() {
            self.dirty = false;
        }
    }
}

/// A day of footprint minutes and of bubbles, both fed by the same trade stream.
struct TradeDay {
    day: i64,
    decimals: u8,
    /// The level width prices are recorded at (`minutes::level_for`), fixed for the day.
    step: f64,
    rows: BTreeMap<u32, Bar>,
    orders: Vec<Trade>,
    aggregator: Aggregator,
    floor: f64,
    dirty_trades: bool,
    dirty_orders: bool,
    last_price: f64,
}

impl TradeDay {
    fn new(day: i64, floor: f64) -> Self {
        TradeDay {
            day,
            decimals: 0,
            step: 0.0,
            rows: BTreeMap::new(),
            orders: Vec::new(),
            aggregator: Aggregator::new(KEEP_ORDERS, 1.0),
            floor,
            dirty_trades: false,
            dirty_orders: false,
            last_price: 0.0,
        }
    }

    /// One print of the exchange's: its time, price, coins and the taker's side.
    fn push(&mut self, time: i64, price: f64, qty: f64, buy: bool) {
        if price > 0.0 && qty > 0.0 {
            self.last_price = price;
        }
        let minute = (time.rem_euclid(DAY) / 60_000) as u32;
        let step = if self.step > 0.0 { self.step } else { minutes::level_for(price, i32::from(self.decimals)) };
        let level = (price / step).floor() as i64;
        self.rows.entry(minute).or_default().add(level, qty, buy);
        self.dirty_trades = true;
        self.aggregator.push(time, price, qty, buy);
        for order in self.aggregator.take_closed() {
            if order.qty * order.price >= self.floor {
                self.orders.push(order);
                self.dirty_orders = true;
            }
        }
    }

    /// The decimals the day's prices are read at, and the level width that follows
    /// from them: what the page would draw, to the last digit the venue sends.
    fn note_price(&mut self, digits: u8, price: f64) {
        let was = self.decimals;
        self.decimals = self.decimals.max(digits.min(8));
        if self.step <= 0.0 || self.decimals != was {
            self.step = minutes::level_for(price, i32::from(self.decimals));
        }
    }

    fn flush(&mut self, folder: &Path, last: &AtomicI64, trades: bool, bubbles: bool) {
        if trades && self.dirty_trades {
            let rows: Vec<MinuteRow> = self.rows.iter().map(|(minute, bar)| MinuteRow { minute: *minute, bar: bar.clone() }).collect();
            if let Ok(payload) = minutes::encode_rows(&rows) {
                if save_day(folder, Kind::Trades, self.day, self.decimals, self.step, &payload, last).is_ok() {
                    self.dirty_trades = false;
                }
            }
        }
        if bubbles && self.dirty_orders {
            if let Ok(payload) = orders::encode(&self.orders, u32::from(self.decimals), self.day * DAY) {
                if save_day(folder, Kind::Orders, self.day, self.decimals, 0.0, &payload, last).is_ok() {
                    self.dirty_orders = false;
                }
            }
        }
    }
}

/// Decimals of a price string: `100000.5` is one, `0.000123` is six.
fn digits(price: &str) -> u8 {
    price.split_once('.').map_or(0, |(_, frac)| frac.len().min(8) as u8)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key)?.as_str()?.parse::<f64>().ok()
}

/// One pair's trades, reconnecting until the task is stopped.
async fn trade_stream(recorder: Arc<Recorder>, pair: PairConfig, doh: Arc<Doh>, folder: PathBuf, last: Arc<AtomicI64>) {
    let want_trades = pair.records(Kind::Trades);
    let want_orders = pair.records(Kind::Orders);
    let floor = pair.floor;
    let mut backoff = Duration::from_secs(1);
    loop {
        if recorder.paused() {
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        match trade_once(&pair, &doh, &folder, &last, want_trades, want_orders, floor).await {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(why) => {
                tracing::warn!(pair = %pair.key(), "trade stream stopped: {why}");
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
        tokio::time::sleep(backoff).await;
    }
}

/// One connection's worth of a pair's trades, until it breaks or the day rolls.
async fn trade_once(pair: &PairConfig, doh: &Doh, folder: &Path, last: &AtomicI64, want_trades: bool, want_orders: bool, floor: f64) -> Result<(), String> {
    let symbol = pair.symbol.to_uppercase();
    let (exchange, perp) = stream_of(&pair.venue).ok_or_else(|| format!("no trade stream for {}", pair.venue))?;
    let lower = symbol.to_lowercase();
    let subscribe = || Some(format!("{{\"op\":\"subscribe\",\"args\":[\"publicTrade.{symbol}\"]}}"));
    let (url, subscribe) = match (exchange, perp) {
        ("binance", true) => (format!("wss://fstream.binance.com/stream?streams={lower}@aggTrade"), None),
        ("binance", false) => (format!("wss://stream.binance.com:9443/stream?streams={lower}@aggTrade"), None),
        ("bybit", true) => ("wss://stream.bybit.com/v5/public/linear".to_string(), subscribe()),
        ("bybit", false) => ("wss://stream.bybit.com/v5/public/spot".to_string(), subscribe()),
        _ => return Err(format!("no trade stream for {}", pair.venue)),
    };
    let mut socket = doh.connect_ws(&url).await.map_err(|e| e.to_string())?;
    if let Some(frame) = subscribe {
        socket.send(Message::text(frame)).await.map_err(|e| e.to_string())?;
    }
    let mut day = TradeDay::new(utc_day(now_ms()), floor);
    let mut flush = tokio::time::interval(FLUSH_EVERY);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = flush.tick() => day.flush(folder, last, want_trades, want_orders),
            _ = ping.tick(), if is_bybit(&pair.venue) => {
                if socket.send(Message::text(PING)).await.is_err() {
                    return Err("the ping failed".to_string());
                }
            }
            frame = socket.next() => {
                let Some(frame) = frame else { return Err("the stream closed".to_string()) };
                let Ok(frame) = frame else { return Err("the stream broke".to_string()) };
                let Message::Text(text) = frame else { continue };
                for print in parse_trades(pair, text.as_str()) {
                    if utc_day(print.time) != day.day {
                        day.flush(folder, last, want_trades, want_orders);
                        day = TradeDay::new(utc_day(print.time), floor);
                    }
                    day.note_price(print.digits, print.price);
                    day.push(print.time, print.price, print.qty, print.buy);
                }
            }
        }
    }
}

/// One print out of a stream frame, before it goes into the day.
struct Print {
    time: i64,
    price: f64,
    qty: f64,
    buy: bool,
    digits: u8,
}

/// The prints in one text frame: Binance's `aggTrade` or Bybit's `publicTrade`.
fn parse_trades(pair: &PairConfig, text: &str) -> Vec<Print> {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let symbol = pair.symbol.to_uppercase();
    if is_bybit(&pair.venue) {
        let Some(rows) = value.get("data").and_then(|d| d.as_array()) else { return Vec::new() };
        return rows
            .iter()
            .filter(|row| row.get("s").and_then(|s| s.as_str()).is_some_and(|s| s == symbol))
            .filter_map(|row| Some(Print {
                time: row.get("T")?.as_i64()?,
                price: number(row, "p")?,
                qty: number(row, "v")?,
                buy: row.get("S").and_then(|s| s.as_str())? == "Buy",
                digits: digits(row.get("p")?.as_str()?),
            }))
            .collect();
    }
    let data = value.get("data").unwrap_or(&value);
    if data.get("e").and_then(|e| e.as_str()) != Some("aggTrade") {
        return Vec::new();
    }
    let Some(price_text) = data.get("p").and_then(|p| p.as_str()) else { return Vec::new() };
    let (Some(price), Some(qty), Some(time)) = (price_text.parse::<f64>().ok(), number(data, "q"), data.get("T").and_then(|t| t.as_i64())) else { return Vec::new() };
    vec![Print { time, price, qty, buy: data.get("m").and_then(|m| m.as_bool()) != Some(true), digits: digits(price_text) }]
}

/// One pair's book, sampled into columns, reconnecting until stopped.
async fn book_stream(recorder: Arc<Recorder>, pair: PairConfig, book_venue: String, doh: Arc<Doh>, folder: PathBuf, last: Arc<AtomicI64>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if recorder.paused() {
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        match book_once(&pair, &book_venue, &doh, &folder, &last).await {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(why) => {
                tracing::warn!(pair = %pair.key(), venue = %book_venue, "book stream stopped: {why}");
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
        tokio::time::sleep(backoff).await;
    }
}

async fn book_once(pair: &PairConfig, venue: &str, doh: &Doh, folder: &Path, last: &AtomicI64) -> Result<(), String> {
    let symbol = pair.symbol.to_uppercase();
    let (exchange, perp) = stream_of(venue).ok_or_else(|| format!("no book stream for {venue}"))?;
    let lower = symbol.to_lowercase();
    let depth = "200";
    let subscribe = || Some(format!("{{\"op\":\"subscribe\",\"args\":[\"orderbook.{depth}.{symbol}\"]}}"));
    let (url, subscribe) = match (exchange, perp) {
        ("binance", true) => (format!("wss://fstream.binance.com/stream?streams={lower}@depth20@100ms"), None),
        ("binance", false) => (format!("wss://stream.binance.com:9443/stream?streams={lower}@depth20@100ms"), None),
        ("bybit", true) => ("wss://stream.bybit.com/v5/public/linear".to_string(), subscribe()),
        ("bybit", false) => ("wss://stream.bybit.com/v5/public/spot".to_string(), subscribe()),
        _ => return Err(format!("no book stream for {venue}")),
    };
    let mut socket = doh.connect_ws(&url).await.map_err(|e| e.to_string())?;
    if let Some(frame) = subscribe {
        socket.send(Message::text(frame)).await.map_err(|e| e.to_string())?;
    }
    let mut book: BTreeMap<i64, f64> = BTreeMap::new();
    let mut day: Option<BookDay> = None;
    let mut tick = tokio::time::interval(BOOK_SAMPLE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut flush = tokio::time::interval(FLUSH_EVERY);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut book_now = Snapshot::default();
    loop {
        tokio::select! {
            _ = flush.tick() => {
                if let Some(day) = day.as_mut() {
                    day.flush(folder, last);
                }
            }
            _ = ping.tick(), if is_bybit(venue) => {
                if socket.send(Message::text(PING)).await.is_err() {
                    return Err("the ping failed".to_string());
                }
            }
            _ = tick.tick() => {
                if book.is_empty() {
                    continue;
                }
                let mid = book_now.mid();
                let step = Snapshot::step_for(mid);
                let now = now_ms();
                let today = utc_day(now);
                let day = day.get_or_insert_with(|| BookDay { day: today, step, columns: Vec::new(), dirty: false });
                if day.day != today {
                    day.flush(folder, last);
                    *day = BookDay { day: today, step, columns: Vec::new(), dirty: false };
                }
                let k = now / BOOK_SAMPLE.as_millis() as i64;
                if day.columns.last().is_some_and(|c| c.k >= k) {
                    continue;
                }
                day.columns.push(book_now.column(k, day.step));
                day.dirty = true;
            }
            frame = socket.next() => {
                let Some(frame) = frame else { return Err("the stream closed".to_string()) };
                let Ok(frame) = frame else { return Err("the stream broke".to_string()) };
                let Message::Text(text) = frame else { continue };
                apply_book(venue, text.as_str(), &mut book, &mut book_now);
            }
        }
    }
}

/// A book frame into `levels` (price ticks to coins) and the `snapshot` the
/// sampler reads: Binance sends all twenty levels every time, Bybit a snapshot
/// then changes to it.
fn apply_book(venue: &str, text: &str, levels: &mut BTreeMap<i64, f64>, snapshot: &mut Snapshot) {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return };
    let scale = 1e8;
    let key = |price: f64| (price * scale).round() as i64;
    if is_bybit(venue) {
        let Some(data) = value.get("data") else { return };
        let delta = value.get("type").and_then(|t| t.as_str()) == Some("delta");
        if !delta {
            levels.clear();
        }
        let mut apply = |side: &Value, into_bids: bool| {
            let Some(rows) = side.as_array() else { return };
            for row in rows {
                let Some(price) = row.get(0).and_then(|p| p.as_str()).and_then(|p| p.parse::<f64>().ok()) else { continue };
                let Some(qty) = row.get(1).and_then(|q| q.as_str()).and_then(|q| q.parse::<f64>().ok()) else { continue };
                let at = key(price);
                let at = if into_bids { -at } else { at };
                if qty <= 0.0 {
                    levels.remove(&at);
                } else {
                    levels.insert(at, qty);
                }
            }
        };
        apply(&data["b"], true);
        apply(&data["a"], false);
        let bids: Vec<(f64, f64)> = levels.range(..0).rev().take(256).map(|(k, q)| (-(*k as f64) / scale, *q)).collect();
        let asks: Vec<(f64, f64)> = levels.range(1..).take(256).map(|(k, q)| ((*k as f64) / scale, *q)).collect();
        *snapshot = Snapshot { bids, asks };
        return;
    }
    let data = value.get("data").unwrap_or(&value);
    let rows = |side: &Value| -> Vec<(f64, f64)> {
        side.as_array().map(|rows| rows.iter().filter_map(|row| Some((row.get(0)?.as_str()?.parse().ok()?, row.get(1)?.as_str()?.parse().ok()?))).collect()).unwrap_or_default()
    };
    *snapshot = Snapshot { bids: rows(&data["bids"]), asks: rows(&data["asks"]) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(venue: &str, symbol: &str) -> PairConfig {
        PairConfig { venue: venue.into(), symbol: symbol.into(), kinds: vec![crate::recorder::RecordKind::Trades], book_venue: None, floor: 10_000.0, retention: None }
    }

    #[test]
    fn a_binance_agg_trade_is_one_print_on_the_takers_side() {
        let frame = r#"{"stream":"btcusdt@aggTrade","data":{"e":"aggTrade","p":"100000.5","q":"0.25","T":1765000000123,"m":true}}"#;
        let prints = parse_trades(&pair("binance-perp", "btcusdt"), frame);
        assert_eq!(prints.len(), 1);
        assert_eq!(prints[0].price, 100_000.5);
        assert_eq!(prints[0].qty, 0.25);
        assert_eq!(prints[0].time, 1_765_000_000_123);
        assert!(!prints[0].buy, "m:true is the buyer resting, so the taker sold");
        assert_eq!(prints[0].digits, 1);
    }

    #[test]
    fn a_venue_names_its_exchange_and_market() {
        assert_eq!(stream_of("binance-perp"), Some(("binance", true)));
        assert_eq!(stream_of("binance-spot"), Some(("binance", false)));
        assert_eq!(stream_of("bybit-spot"), Some(("bybit", false)));
        assert_eq!(stream_of("kucoin-spot"), None, "no stream here yet");
        assert_eq!(stream_of("binance"), None, "the catalogue names a market type too");
    }

    #[test]
    fn a_bybit_trade_frame_keeps_only_this_market() {
        let frame = r#"{"topic":"publicTrade.BTCUSDT","type":"snapshot","data":[{"T":1765000000000,"s":"BTCUSDT","S":"Buy","v":"0.01","p":"100000"},{"T":1765000000001,"s":"ETHUSDT","S":"Sell","v":"1","p":"3000"}]}"#;
        let prints = parse_trades(&pair("bybit-perp", "btcusdt"), frame);
        assert_eq!(prints.len(), 1);
        assert!(prints[0].buy);
        assert_eq!(prints[0].digits, 0);
    }

    #[test]
    fn subscribe_replies_and_other_events_are_no_prints() {
        assert!(parse_trades(&pair("binance-perp", "btcusdt"), r#"{"result":null,"id":1}"#).is_empty());
        assert!(parse_trades(&pair("bybit-perp", "btcusdt"), r#"{"success":true}"#).is_empty());
        assert!(parse_trades(&pair("binance-perp", "btcusdt"), "not json").is_empty());
    }

    #[test]
    fn a_book_column_puts_bids_under_the_middle_and_asks_over_it() {
        let snapshot = Snapshot { bids: vec![(99.0, 5.0), (100.0, 2.0)], asks: vec![(101.0, 3.0), (100.0, 1.0)] };
        let step = Snapshot::step_for(snapshot.mid());
        let column = snapshot.column(7, step);
        assert_eq!(column.k, 7);
        let mid_price = snapshot.mid();
        let row = (mid_price / step).floor() as i64 - column.base;
        assert_eq!(row, heat::MID as i64);
        assert_eq!(heat::size_of(column.bid).round(), 2.0);
        assert_eq!(heat::size_of(column.q[heat::MID]).round(), 3.0);
    }

    #[test]
    fn the_step_keeps_a_column_window_at_about_a_percent_of_the_price() {
        for price in [0.0001234, 2.5, 100.0, 100_000.0] {
            let step = Snapshot::step_for(price);
            let window = step * heat::ROWS as f64;
            assert!(window / price > 0.005 && window / price < 0.05, "price {price} step {step}");
        }
    }

    #[test]
    fn a_bybit_snapshot_then_delta_changes_the_book() {
        let mut levels = BTreeMap::new();
        let mut snapshot = Snapshot::default();
        apply_book("bybit", r#"{"topic":"orderbook.500.BTCUSDT","type":"snapshot","data":{"b":[["100","2"]],"a":[["101","3"]]}}"#, &mut levels, &mut snapshot);
        assert_eq!(snapshot.bids, vec![(100.0, 2.0)]);
        apply_book("bybit", r#"{"topic":"orderbook.500.BTCUSDT","type":"delta","data":{"b":[["100","0"]],"a":[["101","1"]]}}"#, &mut levels, &mut snapshot);
        assert!(snapshot.bids.is_empty(), "a zero size leaves the book");
        assert_eq!(snapshot.asks, vec![(101.0, 1.0)]);
        apply_book("bybit", r#"{"topic":"orderbook.500.BTCUSDT","type":"snapshot","data":{"b":[],"a":[["102","4"]]}}"#, &mut levels, &mut snapshot);
        assert_eq!(snapshot.asks, vec![(102.0, 4.0)]);
    }

    #[test]
    fn a_binance_depth_frame_replaces_the_snapshot() {
        let mut levels = BTreeMap::new();
        let mut snapshot = Snapshot::default();
        apply_book("binance", r#"{"stream":"btcusdt@depth20@100ms","data":{"lastUpdateId":8,"bids":[["100","1.5"]],"asks":[["101","2.5"]]}}"#, &mut levels, &mut snapshot);
        assert_eq!(snapshot.bids, vec![(100.0, 1.5)]);
        assert_eq!(snapshot.mid(), 100.5);
        apply_book("binance", r#"{"data":{"bids":[["99","1"]],"asks":[["102","1"]]}}"#, &mut levels, &mut snapshot);
        assert_eq!(snapshot.bids, vec![(99.0, 1.0)], "every frame is the whole top twenty");
    }

    #[test]
    fn a_trade_day_turns_prints_into_a_footprint() {
        let mut day = TradeDay::new(1, 10_000.0);
        day.note_price(2, 50_000.0);
        for i in 0..4 {
            day.push(60_000 + i * 2, 50_000.0, 0.05, true);
        }
        let row = day.rows.get(&1).expect("one minute");
        assert_eq!(row.trades, 4);
        let level = (50_000.0 / minutes::level_for(50_000.0, 2)).floor() as i64;
        let (buy, sell) = row.levels.get(&level).copied().expect("a level");
        assert!((buy - 0.2).abs() < 1e-9, "bought {buy}");
        assert_eq!(sell, 0.0);
        let payload = minutes::encode_rows(&[MinuteRow { minute: 1, bar: row.clone() }]).unwrap();
        assert!(!payload.is_empty());
    }

    #[test]
    fn a_pair_whose_venue_has_no_stream_records_no_trades() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("muara-rec-spawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let recorder = Recorder::load(&dir, u64::MAX);
        let spawned = rt.block_on(spawn(Arc::clone(&recorder), pair("kucoin-spot", "BTC-USDT")));
        assert!(spawned.is_none(), "no DoH, no stream");
        let _ = std::fs::remove_dir_all(&dir);
    }
}




