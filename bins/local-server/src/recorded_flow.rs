//! The recorder's raw trades and big orders read back as history
//! (`GET /api/recorded/orderflow`, `GET /api/recorded/large-trades`): a pair's
//! day files folded into the rows the history feed's own routes answer, so the
//! page reads either. It only reads: nothing is recorded here.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use muara_codec::recfile::{self, Header, Kind};
use muara_codec::varint::Reader;
use muara_codec::{orders, rawtrades};
use muara_core::indicators::big_traders::{Aggregator, Trade};
use muara_core::time::DAY;

use crate::recorder::{now_ms, parse_day, recordable_venue};
use crate::AppState;

/// Bars one order-flow page holds at the most: the feed's own page.
const MAX_BARS: i64 = 1_000;
/// Price rows one order-flow page holds at the most; past it the oldest bars are left for the next page.
const MAX_LEVELS: usize = 200_000;
/// Large trades one page holds at the most: the feed's own page.
const MAX_ROWS: usize = 2_000;
/// Day files one page reads at the most, so one request never folds a month of prints.
const MAX_DAYS: usize = 5;
/// The longest quiet between two recorded prints still taken for an unbroken stream,
/// where the venue's trade ids do not count up (Bybit).
const TRADE_GAP_MS: i64 = 10_000;
/// The same for big trades, which are sparse by nature.
const LARGE_GAP_MS: i64 = 120_000;
/// The floor of a pair that is no longer in the config: the recorder's default.
const DEFAULT_FLOOR: f64 = 10_000.0;
/// Pages read at once; the rest wait, so a phone is not swamped.
static READS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize, Default)]
pub struct FlowQuery {
    /// `venue:SYMBOL`, as the chart names it.
    pub market: Option<String>,
    pub interval: Option<String>,
    /// The span asked for, in ms or seconds. Unset: the newest page.
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// A row's width in price: the history feed's, so both sets of rows line up.
    pub step: Option<f64>,
}

#[derive(Deserialize, Default)]
pub struct LargeQuery {
    pub market: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// The smallest trade, in dollars.
    pub min: Option<f64>,
    /// The smallest trade, in coins.
    #[serde(rename = "minQty")]
    pub min_qty: Option<f64>,
}

fn epoch_ms(v: i64) -> i64 {
    if v > 100_000_000_000 { v } else { v.saturating_mul(1000) }
}

fn interval_ms(interval: &str) -> Option<i64> {
    Some(match interval {
        "1m" => 60_000,
        "3m" => 180_000,
        "5m" => 300_000,
        "15m" => 900_000,
        "30m" => 1_800_000,
        "1h" => 3_600_000,
        "2h" => 7_200_000,
        "4h" => 14_400_000,
        "6h" => 21_600_000,
        "12h" => 43_200_000,
        "1d" | "1D" => DAY,
        _ => return None,
    })
}

/// `venue:SYMBOL` as the recorder's pair folder under `root`, for the exact venue and symbol asked.
fn pair_of(root: &Path, market: &str) -> Option<(String, String, PathBuf)> {
    let (venue, symbol) = market.split_once(':')?;
    let symbol = symbol.to_ascii_uppercase();
    let plain = (1..=40).contains(&symbol.len()) && symbol.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (recordable_venue(venue) && plain).then(|| (venue.to_string(), symbol.clone(), root.join(venue).join(&symbol)))
}

/// The day files of one kind, oldest first. A moved-aside `.v1` day is an older format and is left out.
fn day_files(pair: &Path, kind: Kind) -> BTreeMap<i64, PathBuf> {
    let Ok(entries) = std::fs::read_dir(pair.join(kind.name())) else { return BTreeMap::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let day = parse_day(name.to_str()?.strip_suffix(".tdc.gz")?)?;
            Some((day, e.path()))
        })
        .collect()
}

/// Each block of one kind in a day file, one gzip member at a time, until `visit` says stop.
/// A member still being appended, or a tail a crash left, ends the walk: what came before stands.
fn walk(path: &Path, kind: Kind, visit: &mut impl FnMut(Header, &[u8]) -> bool) -> bool {
    let Ok(file) = File::open(path) else { return true };
    let mut reader = BufReader::new(file);
    let mut raw = Vec::new();
    while reader.fill_buf().is_ok_and(|b| !b.is_empty()) {
        raw.clear();
        if flate2::bufread::GzDecoder::new(&mut reader).read_to_end(&mut raw).is_err() {
            break;
        }
        let Ok(blocks) = recfile::unpack_blocks(&raw) else { break };
        for (head, payload) in blocks {
            if head.kind == kind && !visit(head, payload) {
                return false;
            }
        }
    }
    true
}

/// A trades or orders block's first time, read off its head without decoding it.
fn first_time(head: &Header, payload: &[u8]) -> Option<i64> {
    let mut r = Reader::new(payload);
    if head.kind == Kind::Trades {
        // `format, count, [price scale, qty scale], dt …`
        let format = r.u8()?;
        r.u()?;
        if format == 1 {
            r.u8()?;
            r.u8()?;
        }
        head.base_time.checked_add(r.i()?)
    } else {
        // `count, dt …`
        r.u()?;
        head.base_time.checked_add(i64::try_from(r.u()?).ok()?)
    }
}

/// The blocks of these day files (oldest first) that can hold a record from `from` to `to`, with the
/// one before and the one after, which say whether the stream was running across the span's ends.
fn blocks_between<'a>(files: impl Iterator<Item = &'a PathBuf>, kind: Kind, from: i64, to: i64, mut take: impl FnMut(Header, &[u8])) {
    let mut held: Option<(Header, Vec<u8>)> = None;
    let mut past = false;
    for path in files {
        let more = walk(path, kind, &mut |head, payload| {
            let Some(start) = first_time(&head, payload) else { return true };
            if let Some((h, p)) = held.take() {
                // A block is past use once the next starts before the span.
                if start >= from {
                    take(h, &p);
                }
            }
            if past {
                return false;
            }
            past = start >= to;
            held = Some((head, payload.to_vec()));
            true
        });
        if !more {
            break;
        }
    }
    if let Some((h, p)) = held {
        take(h, &p);
    }
}

/// The stretches of time the records run through without a break.
#[derive(Default)]
struct Cover {
    start: i64,
    last: Option<i64>,
    spans: Vec<(i64, i64)>,
}

impl Cover {
    /// `broken`: records were lost, or may have been, between the last one and this.
    fn push(&mut self, time: i64, broken: impl FnOnce(i64) -> bool) {
        match self.last {
            None => self.start = time,
            // A late print appended after newer ones says nothing about the stream.
            Some(last) if time < last => return,
            Some(last) if broken(last) => {
                self.spans.push((self.start, last));
                self.start = time;
            }
            Some(_) => {}
        }
        self.last = Some(time);
    }

    fn finish(mut self) -> Vec<(i64, i64)> {
        if let Some(last) = self.last {
            self.spans.push((self.start, last));
        }
        self.spans
    }
}

/// A row width near a hundredth of a percent of the price, on the 1-2-5 ladder.
fn default_step(price: f64, decimals: u8) -> f64 {
    let raw = (price * 1e-4).max(10f64.powi(-i32::from(decimals.min(8))));
    let pow = 10f64.powi(raw.log10().floor() as i32);
    let m = raw / pow;
    let nice = if m <= 1.000_001 { 1.0 } else if m <= 2.000_001 { 2.0 } else if m <= 5.000_001 { 5.0 } else { 10.0 };
    nice * pow
}

fn rounded(v: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (v * k).round() / k
}

/// One price row: coins bought and sold, their dollars, and the prints of each.
type Sums = [f64; 6];

struct FlowAsk {
    interval: i64,
    from: Option<i64>,
    to: i64,
    step: Option<f64>,
    /// The venue's trade ids count up by one, so a jump is a loss (Binance).
    counted_ids: bool,
}

/// One page of recorded order flow, or none where no day of the span was recorded.
fn read_flow(pair: &Path, ask: &FlowAsk) -> Option<Value> {
    let files = day_files(pair, Kind::Trades);
    let iv = ask.interval;
    let from = ask.from.unwrap_or_else(|| ask.to.saturating_sub(MAX_BARS * iv)).max(0);
    if from > ask.to {
        return None;
    }
    let in_span: Vec<i64> = files.range(from.div_euclid(DAY)..=ask.to.div_euclid(DAY)).map(|(d, _)| *d).collect();
    let newest = *in_span.last()?;
    let last = ask.to.min((newest + 1) * DAY - 1).div_euclid(iv);
    let mut first = from.div_euclid(iv).max(last - MAX_BARS + 1);
    if in_span.len() > MAX_DAYS {
        first = first.max((in_span[in_span.len() - MAX_DAYS] * DAY).div_euclid(iv));
    }
    let (w0, w1) = (first * iv, (last + 1) * iv);

    let mut bars: BTreeMap<i64, BTreeMap<i64, Sums>> = BTreeMap::new();
    let mut levels = 0usize;
    let mut kept_from = first;
    let mut step = ask.step.filter(|s| s.is_finite() && *s >= 1e-10);
    let mut cover = Cover::default();
    let mut last_id: Option<u64> = None;
    let days = (w0 - 3_600_000).max(0).div_euclid(DAY)..=w1.div_euclid(DAY);
    blocks_between(files.range(days).map(|(_, p)| p), Kind::Trades, w0, w1, |head, payload| {
        let Ok(trades) = rawtrades::decode(payload, head.base_time) else { return };
        for t in trades {
            let id = if ask.counted_ids { t.id.parse::<u64>().ok() } else { None };
            cover.push(t.time, |prev| match (last_id, id) {
                (Some(a), Some(b)) => b > a.saturating_add(1),
                _ => t.time - prev > TRADE_GAP_MS,
            });
            last_id = last_id.max(id);
            let bar = t.time.div_euclid(iv);
            if bar < kept_from || bar > last || !(t.price > 0.0 && t.qty > 0.0) {
                continue;
            }
            let step = *step.get_or_insert_with(|| default_step(t.price, head.decimals));
            let row = (t.price / step + 1e-7).floor() as i64;
            let sums = bars.entry(bar).or_default().entry(row).or_insert_with(|| {
                levels += 1;
                [0.0; 6]
            });
            let side = usize::from(!t.buy);
            sums[side] += t.qty;
            sums[2 + side] += t.qty * t.price;
            sums[4 + side] += 1.0;
            while levels > MAX_LEVELS && bars.len() > 1 {
                if let Some((gone, rows)) = bars.pop_first() {
                    levels -= rows.len();
                    kept_from = gone + 1;
                }
            }
        }
    });

    let spans = cover.finish();
    let step = step.unwrap_or(1.0);
    let digits = (-step.log10()).ceil().max(0.0) as i32 + 2;
    let mut partial = Vec::new();
    let out: Vec<Value> = bars
        .into_iter()
        .map(|(bar, rows)| {
            let open = bar * iv;
            // Whole only if the stream was already running before the bar and still was at its close.
            if !spans.iter().any(|&(a, b)| a < open && b >= open + iv) {
                partial.push(open);
            }
            let rows: Vec<Value> = rows
                .into_iter()
                .map(|(row, s)| {
                    json!([
                        rounded(row as f64 * step, digits),
                        rounded((row + 1) as f64 * step, digits),
                        rounded(s[0], 8),
                        rounded(s[1], 8),
                        rounded(s[2], 4),
                        rounded(s[3], 4),
                        s[4],
                        s[5]
                    ])
                })
                .collect();
            json!({ "t": open, "levels": rows })
        })
        .collect();
    let served = kept_from * iv;
    let more = served > from && in_span.first().is_some_and(|d| *d <= (served - 1).div_euclid(DAY));
    let oldest = out.first().and_then(|b| b["t"].as_i64());
    Some(json!({
        "ok": true,
        "source": "recorded",
        "instrument": "recorded",
        "intervalMs": iv,
        "step": step,
        "oldest": oldest,
        "at": now_ms(),
        "from": served,
        "next": more.then(|| served - 1),
        "end": !more,
        "partial": partial,
        "bars": out,
    }))
}

struct LargeAsk {
    from: i64,
    to: i64,
    min_usd: f64,
    min_qty: f64,
}

/// The newest `MAX_ROWS` large trades of the span, keyed by time and place among its millisecond.
#[derive(Default)]
struct Rows {
    rows: BTreeMap<(i64, u32), Trade>,
    time: i64,
    nth: u32,
    cut: bool,
}

impl Rows {
    /// Every order goes through here, kept or not, so a row's id is the same whatever was asked.
    fn push(&mut self, o: Trade, keep: bool) {
        self.nth = if o.time == self.time { self.nth + 1 } else { 0 };
        self.time = o.time;
        if keep {
            self.rows.insert((o.time, self.nth.min(999)), o);
            if self.rows.len() > MAX_ROWS {
                self.rows.pop_first();
                self.cut = true;
            }
        }
    }
}

/// One page of recorded large trades, or none where no day of the span was recorded.
fn read_large(pair: &Path, ask: &LargeAsk) -> Option<Value> {
    let orders_files = day_files(pair, Kind::Orders);
    let trades_files = day_files(pair, Kind::Trades);
    let span = ask.from.div_euclid(DAY)..=ask.to.div_euclid(DAY);
    let mut days: Vec<i64> = orders_files.range(span.clone()).chain(trades_files.range(span)).map(|(d, _)| *d).collect();
    days.sort_unstable();
    days.dedup();
    if days.is_empty() {
        return None;
    }
    let older_days = days.len() > MAX_DAYS;
    let days = &days[days.len().saturating_sub(MAX_DAYS)..];

    let fits = |o: &Trade| {
        o.time >= ask.from && o.time <= ask.to && o.price * o.qty >= ask.min_usd && o.qty >= ask.min_qty
    };
    let mut rows = Rows::default();
    let mut cover = Cover::default();
    // Joins the raw prints per taker order on the fly from the stored per-tick trades.
    let mut joiner = Aggregator::new(4_096, 1.0);
    let gap = |time: i64| move |prev: i64| time - prev > LARGE_GAP_MS;
    let (from, to) = (ask.from.saturating_sub(LARGE_GAP_MS), ask.to.saturating_add(1));
    for &day in days {
        if let Some(path) = trades_files.get(&day) {
            blocks_between(std::iter::once(path), Kind::Trades, from, to, |head, payload| {
                let Ok(block) = rawtrades::decode(payload, head.base_time) else { return };
                for t in block {
                    cover.push(t.time, gap(t.time));
                    joiner.push(t.time, t.price, t.qty, t.buy);
                    for o in joiner.take_closed() {
                        rows.push(o, fits(&o));
                    }
                }
            });
        } else if let Some(path) = orders_files.get(&day) {
            if let Some(o) = joiner.flush_open() {
                rows.push(o, fits(&o));
            }
            blocks_between(std::iter::once(path), Kind::Orders, from, to, |head, payload| {
                let Ok(block) = orders::decode(payload, u32::from(head.decimals), head.base_time) else { return };
                for o in block {
                    cover.push(o.time, gap(o.time));
                    rows.push(o, fits(&o));
                }
            });
        }
    }
    if let Some(o) = joiner.flush_open() {
        rows.push(o, fits(&o));
    }

    // Where the page was filled it starts at its oldest row; where older days were left, at the first day read.
    let served = match rows.rows.keys().next() {
        Some(&(time, _)) if rows.cut => time,
        _ if older_days => (days[0] * DAY).max(ask.from),
        _ => ask.from,
    };
    let next = if rows.cut && served > ask.from && served < ask.to {
        // The same millisecond again: the page may have cut through it, and the ids tell the repeats.
        Some(served)
    } else {
        (served > ask.from && older_days).then(|| served - 1)
    };
    let covered: Vec<[i64; 2]> = cover
        .finish()
        .into_iter()
        .map(|(a, b)| [a.max(served), b.min(ask.to)])
        .filter(|[a, b]| a <= b)
        .collect();
    let list: Vec<Value> = rows
        .rows
        .iter()
        .map(|(&(time, nth), o)| {
            json!({
                // Below zero, so never one of the feed's own ids.
                "id": -(time.saturating_mul(1000) + i64::from(nth)),
                "turnoverTime": time,
                "price": o.price,
                "baseVol": rounded(o.qty, 8),
                "volUsd": rounded(o.price * o.qty, 4),
                "side": if o.buy { 2 } else { 1 },
                "turnoverNumber": o.trades,
            })
        })
        .collect();
    Some(json!({
        "ok": true,
        "source": "recorded",
        "instrument": "recorded",
        "from": served,
        "next": next,
        "covered": covered,
        "list": list,
    }))
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn not_recorded() -> Response {
    answer(StatusCode::NOT_FOUND, json!({ "ok": false, "reason": "not recorded" }))
}

/// Runs one read off the async threads, `READS` at a time.
async fn read_page(read: impl FnOnce() -> Option<Value> + Send + 'static) -> Response {
    let Ok(_turn) = READS.acquire().await else { return not_recorded() };
    match tokio::task::spawn_blocking(read).await {
        Ok(Some(page)) => answer(StatusCode::OK, page),
        Ok(None) => not_recorded(),
        Err(e) => {
            tracing::warn!(error = %e, "reading the recording failed");
            answer(StatusCode::INTERNAL_SERVER_ERROR, json!({ "ok": false, "reason": "the recording could not be read" }))
        }
    }
}

/// `GET /api/recorded/orderflow`: see `docs/recorder-api.md`.
pub async fn orderflow(State(state): State<AppState>, Query(q): Query<FlowQuery>) -> Response {
    let Some((venue, _, pair)) = q.market.as_deref().and_then(|m| pair_of(&state.recorder.root(), m)) else {
        return not_recorded();
    };
    let Some(interval) = interval_ms(q.interval.as_deref().unwrap_or("1h")) else {
        return answer(StatusCode::BAD_REQUEST, json!({ "ok": false, "reason": "unsupported interval" }));
    };
    let ask = FlowAsk {
        interval,
        from: q.from.filter(|v| *v > 0).map(epoch_ms),
        to: q.to.filter(|v| *v > 0).map_or_else(now_ms, epoch_ms).min(now_ms()),
        step: q.step,
        counted_ids: venue.starts_with("binance"),
    };
    read_page(move || read_flow(&pair, &ask)).await
}

/// `GET /api/recorded/large-trades`: see `docs/recorder-api.md`.
pub async fn large_trades(State(state): State<AppState>, Query(q): Query<LargeQuery>) -> Response {
    let Some((_, _, pair)) = q.market.as_deref().and_then(|m| pair_of(&state.recorder.root(), m)) else {
        return not_recorded();
    };
    let min_qty = q.min_qty.filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0);
    let min_usd = match q.min.filter(|v| v.is_finite()) {
        Some(m) => m.max(0.0),
        None if min_qty > 0.0 => 0.0,
        None => DEFAULT_FLOOR,
    };
    let to = q.to.filter(|v| *v > 0).map_or_else(now_ms, epoch_ms).min(now_ms());
    let ask = LargeAsk {
        from: q.from.filter(|v| *v > 0).map_or_else(|| to.saturating_sub(DAY), epoch_ms).min(to),
        to,
        min_usd,
        min_qty,
    };
    read_page(move || read_large(&pair, &ask)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_door_tests::{scratch, serving_with_state};
    use crate::recorder::day_name;
    use muara_codec::rawtrades::RawTrade;
    use std::io::Write;

    const HOUR: i64 = 3_600_000;

    /// The start of an hour two days ago: past, closed, inside any retention.
    fn past_hour() -> i64 {
        (now_ms() - 2 * DAY).div_euclid(DAY) * DAY + 10 * HOUR
    }

    /// One block appended to a day file as the recorder writes it: an `MREC` v2 block in its own gzip member.
    fn append(pair: &Path, kind: Kind, day: i64, payload: &[u8]) {
        let dir = pair.join(kind.name());
        std::fs::create_dir_all(&dir).unwrap();
        let head = Header { version: recfile::VERSION_FRAMED, kind, decimals: 1, base_time: day * DAY, step: 0.0 };
        let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{}.tdc.gz", day_name(day)))).unwrap();
        let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        gz.write_all(&recfile::pack_block(head, payload)).unwrap();
        gz.finish().unwrap();
    }

    fn write_trades(pair: &Path, trades: &[RawTrade]) {
        let day = trades[0].time.div_euclid(DAY);
        append(pair, Kind::Trades, day, &rawtrades::encode(trades, day * DAY).unwrap());
    }

    fn write_orders(pair: &Path, rows: &[Trade]) {
        let day = rows[0].time.div_euclid(DAY);
        append(pair, Kind::Orders, day, &orders::encode(rows, 1, day * DAY).unwrap());
    }

    fn print(time: i64, price: f64, qty: f64, buy: bool, id: u64) -> RawTrade {
        RawTrade { time, price, qty, buy, id: id.to_string(), aggregated: false }
    }

    async fn get(addr: std::net::SocketAddr, path: &str) -> (StatusCode, Value) {
        let res = reqwest::get(format!("http://{addr}/api/recorded/{path}")).await.unwrap();
        let status = res.status();
        (status, res.json().await.unwrap())
    }

    #[tokio::test]
    async fn recorded_prints_are_answered_in_the_feeds_rows() {
        let dir = scratch("recorded-flow");
        let (addr, state) = serving_with_state(&dir, "").await;
        let pair = state.recorder.root().join("binance-perp/BTCUSDT");
        let t = past_hour();
        // One print before the first minute, the first minute whole, then ids jump inside the second.
        write_trades(&pair, &[print(t - 500, 100.0, 1.0, true, 1)]);
        write_trades(
            &pair,
            &[print(t + 1_000, 101.0, 2.0, true, 2), print(t + 2_000, 104.9, 3.0, false, 3), print(t + 50_000, 105.0, 0.5, true, 4)],
        );
        write_trades(&pair, &[print(t + 61_000, 105.0, 1.0, false, 5), print(t + 62_000, 105.0, 1.0, false, 9)]);
        write_trades(&pair, &[print(t + 120_500, 110.0, 1.0, true, 10)]);
        let (status, body) = get(addr, &format!("orderflow?market=binance-perp:btcusdt&interval=1m&from={t}&to={}&step=5", t + 179_999)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["source"], "recorded");
        assert_eq!(body["intervalMs"], 60_000);
        assert_eq!(body["oldest"], t);
        assert_eq!(body["next"], Value::Null);
        let bars = body["bars"].as_array().unwrap();
        assert_eq!(bars.len(), 3);
        // `[lo, hi, buy, sell, buyUsd, sellUsd, buyCnt, sellCnt]`, lowest row first, as the feed sends.
        assert_eq!(bars[0]["t"], t);
        assert_eq!(
            bars[0]["levels"],
            json!([[100.0, 105.0, 2.0, 3.0, 202.0, 314.7, 1.0, 1.0], [105.0, 110.0, 0.5, 0.0, 52.5, 0.0, 1.0, 0.0]])
        );
        // The second minute lost ids 6 to 8, and the third has not been seen to close.
        assert_eq!(body["partial"], json!([t + 60_000, t + 120_000]));

        // With no step named, one is taken from the price.
        let (_, own) = get(addr, &format!("orderflow?market=binance-perp:BTCUSDT&interval=1m&from={t}&to={}", t + 59_999)).await;
        assert_eq!(own["step"], 0.1, "no finer than the market's own decimals");
    }

    #[tokio::test]
    async fn a_quiet_stretch_breaks_a_stream_without_counted_ids() {
        let dir = scratch("recorded-flow-gap");
        let (addr, state) = serving_with_state(&dir, "").await;
        let pair = state.recorder.root().join("bybit-perp/BTCUSDT");
        let t = past_hour();
        let at = |s: i64| print(t + s * 1000, 100.0, 1.0, true, 7);
        let mut trades: Vec<RawTrade> = (-5..=60).step_by(5).map(at).collect();
        trades.extend([at(90), at(125)]);
        write_trades(&pair, &trades);
        let (_, body) = get(addr, &format!("orderflow?market=bybit-perp:BTCUSDT&interval=1m&from={t}&to={}&step=5", t + 119_999)).await;
        assert_eq!(body["partial"], json!([t + 60_000]), "{body}");
    }

    #[tokio::test]
    async fn only_recorded_pairs_and_days_are_answered() {
        let dir = scratch("recorded-flow-none");
        let (addr, state) = serving_with_state(&dir, "").await;
        let t = past_hour();
        write_trades(&state.recorder.root().join("binance-perp/BTCUSDT"), &[print(t, 100.0, 1.0, true, 1)]);
        let span = format!("from={t}&to={}", t + 59_999);
        for market in ["bybit-perp:BTCUSDT", "binance-spot:BTCUSDT", "binance-perp:ETHUSDT", "okx-perp:BTCUSDT", "binance-perp:../x", "BTCUSDT"] {
            for path in ["orderflow?interval=1m&", "large-trades?"] {
                let (status, body) = get(addr, &format!("{path}market={market}&{span}")).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{market} {path}");
                assert_eq!(body, json!({ "ok": false, "reason": "not recorded" }));
            }
        }
        // A recorded pair, on a day nothing was recorded.
        let before = format!("market=binance-perp:BTCUSDT&from={}&to={}", t - 3 * DAY, t - 2 * DAY);
        assert_eq!(get(addr, &format!("orderflow?interval=1m&{before}")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get(addr, &format!("large-trades?{before}")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get(addr, &format!("orderflow?interval=1w&market=binance-perp:BTCUSDT&{span}")).await.0, StatusCode::BAD_REQUEST);
        assert!(!state.recorder.root().join("bybit-perp").exists(), "a read makes nothing on disk");
    }

    #[tokio::test]
    async fn an_order_flow_page_is_capped_in_bars_and_pages_back() {
        let dir = scratch("recorded-flow-cap");
        let (addr, state) = serving_with_state(&dir, "").await;
        // From midnight, so all of it is one day's file.
        let t = past_hour() - 10 * HOUR;
        let trades: Vec<RawTrade> = (0..1_200).map(|i| print(t + i * 60_000, 100.0, 1.0, true, i as u64 + 1)).collect();
        write_trades(&state.recorder.root().join("binance-perp/BTCUSDT"), &trades[..800]);
        write_trades(&state.recorder.root().join("binance-perp/BTCUSDT"), &trades[800..]);
        let to = t + 1_200 * 60_000 - 1;
        let base = "orderflow?market=binance-perp:BTCUSDT&interval=1m&step=5";
        let (_, page) = get(addr, &format!("{base}&from={t}&to={to}")).await;
        let bars = page["bars"].as_array().unwrap();
        assert_eq!(bars.len(), 1_000);
        let next = page["next"].as_i64().expect("older bars are left");
        assert_eq!(next, bars[0]["t"].as_i64().unwrap() - 1);
        let (_, older) = get(addr, &format!("{base}&from={t}&to={next}")).await;
        let rest = older["bars"].as_array().unwrap();
        assert_eq!(rest.len(), 200);
        assert_eq!(rest[0]["t"], t);
        assert_eq!(older["next"], Value::Null);
        // Only the first and the newest bar lack a print on one side; the cut between blocks and pages breaks nothing.
        assert_eq!(older["partial"], json!([t]));
        assert_eq!(page["partial"], json!([t + 1_199 * 60_000]));
    }

    #[tokio::test]
    async fn large_trades_come_from_orders_or_the_raw_prints_in_the_feeds_rows() {
        let dir = scratch("recorded-large");
        let (addr, state) = serving_with_state(&dir, "").await;
        let pair = state.recorder.root().join("bybit-spot/BTCUSDT");
        let t = past_hour();
        let order = |time, price, qty, buy, trades| Trade { time, price, qty, buy, trades };
        write_orders(&pair, &[order(t, 100.0, 200.0, true, 3), order(t, 100.0, 150.0, false, 1), order(t + 30_000, 100.0, 500.0, false, 2)]);
        write_orders(&pair, &[order(t + 600_000, 100.0, 120.0, true, 1)]);
        let base = format!("large-trades?market=bybit-spot:BTCUSDT&from={t}&to={}", t + 900_000);
        let (status, body) = get(addr, &base).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = body["list"].as_array().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(
            list[0],
            json!({ "id": -(t * 1000), "turnoverTime": t, "price": 100.0, "baseVol": 200.0, "volUsd": 20000.0, "side": 2, "turnoverNumber": 3 })
        );
        assert_eq!(list[1]["id"], -(t * 1000 + 1));
        assert_eq!(body["covered"], json!([[t, t + 30_000], [t + 600_000, t + 600_000]]), "ten quiet minutes are not covered");
        assert_eq!(body["next"], Value::Null);
        // A floor in dollars or in coins, and a row's id stays what it was.
        let (_, big) = get(addr, &format!("{base}&min=18000")).await;
        assert_eq!(big["list"].as_array().unwrap().len(), 2);
        let (_, coins) = get(addr, &format!("{base}&minQty=300")).await;
        assert_eq!(coins["list"][0]["turnoverTime"], t + 30_000);

        // A day with prints and no orders: joined per taker order, over the requested floor (default $10k).
        let raw = state.recorder.root().join("binance-spot/BTCUSDT");
        write_trades(&raw, &[print(t, 100.0, 80.0, true, 1), print(t + 2, 100.0, 40.0, true, 2), print(t + 1_000, 100.0, 1.0, false, 3), print(t + 2_000, 100.0, 30.0, true, 4)]);
        let (_, joined) = get(addr, &format!("large-trades?market=binance-spot:BTCUSDT&from={t}&to={}", t + 5_000)).await;
        let list = joined["list"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{joined}");
        assert_eq!((list[0]["baseVol"].clone(), list[0]["turnoverNumber"].clone()), (json!(120.0), json!(2)));
        // Lowering min below $10k recalculates from stored per-tick trades.
        let (_, smaller) = get(addr, &format!("large-trades?market=binance-spot:BTCUSDT&from={t}&to={}&min=2500", t + 5_000)).await;
        assert_eq!(smaller["list"].as_array().unwrap().len(), 2, "{smaller}");
    }

    #[tokio::test]
    async fn a_large_trade_page_keeps_the_newest_and_pages_back() {
        let dir = scratch("recorded-large-cap");
        let (addr, state) = serving_with_state(&dir, "").await;
        let t = past_hour();
        let rows: Vec<Trade> = (0..2_500).map(|i| Trade { time: t + i * 10, price: 100.0, qty: 200.0, buy: true, trades: 1 }).collect();
        write_orders(&state.recorder.root().join("bybit-perp/BTCUSDT"), &rows);
        let base = "large-trades?market=bybit-perp:BTCUSDT";
        let (_, page) = get(addr, &format!("{base}&from={t}&to={}", t + 100_000)).await;
        let list = page["list"].as_array().unwrap();
        assert_eq!(list.len(), MAX_ROWS);
        assert_eq!(list.last().unwrap()["turnoverTime"], t + 2_499 * 10);
        let next = page["next"].as_i64().unwrap();
        assert_eq!(next, list[0]["turnoverTime"].as_i64().unwrap());
        assert_eq!(page["covered"][0][0], next, "nothing older than the page is claimed");
        let (_, older) = get(addr, &format!("{base}&from={t}&to={next}")).await;
        let rest = older["list"].as_array().unwrap();
        assert_eq!(rest.len(), 501, "the millisecond at the cut is sent again, with the same id");
        assert_eq!(rest.last().unwrap()["id"], list[0]["id"]);
        assert_eq!(older["next"], Value::Null);
    }
}
