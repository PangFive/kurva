//! The recorded order book served as the liquidity heatmap's history
//! (`GET /api/book-history`): a pair's day files folded into the chart's
//! interval, in the bytes `/api/feeds/liquidity-heatmap?format=bin` answers, so
//! the page reads either. It only reads: nothing is recorded here.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;

use muara_codec::heat;
use muara_codec::recfile::{self, Kind};
use muara_codec::varint::Reader;
use muara_core::time::DAY;

use crate::recorder::{day_name, now_ms, recordable_venue};
use crate::AppState;

/// The time between two recorded columns (`recorder_engine::BOOK_SAMPLE`): a
/// column's `k` counts these.
pub(crate) const SAMPLE_MS: i64 = 2_000;
/// Columns a page holds when none is asked for, and at the most: the feed's own.
const DEFAULT_LIMIT: usize = 240;
const MAX_LIMIT: usize = 900;
/// Day files one page reads at the most, the newest: past the longest retention.
const MAX_DAYS: i64 = 32;
/// Pages read at once; the rest wait, so a phone is not swamped.
static READS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize, Default)]
pub struct BookHistoryQuery {
    /// `venue:SYMBOL`, as the chart names it.
    pub market: Option<String>,
    pub interval: Option<String>,
    /// Where the page ends, in ms or seconds; unset: now.
    pub end: Option<i64>,
    pub limit: Option<usize>,
    /// `usd`: each level's worth; else its size in coins.
    pub unit: Option<String>,
    /// `1` or `true`: each column's book mid after its level count.
    pub mids: Option<String>,
}

/// The chart interval in ms, read as the feed history reads it: one it does not
/// know (1w among them) is an hour.
fn interval_ms(interval: &str) -> i64 {
    match interval {
        "1m" | "m1" => 60_000,
        "3m" | "m3" => 180_000,
        "5m" | "m5" => 300_000,
        "15m" | "m15" => 900_000,
        "30m" | "m30" => 1_800_000,
        "2h" | "h2" => 7_200_000,
        "4h" | "h4" => 14_400_000,
        "6h" | "h6" => 21_600_000,
        "12h" | "h12" => 43_200_000,
        "1d" | "d1" | "1D" => DAY,
        _ => 3_600_000,
    }
}

/// One page as it is sent.
struct Page {
    body: Vec<u8>,
    /// Every column asked for is here, all of them closed: the feed has nothing to add.
    full: bool,
    /// The column still filling, ms.
    open: i64,
}

/// What a page asks of one pair's day files.
struct Ask {
    interval: i64,
    end: Option<i64>,
    limit: usize,
    usd: bool,
    mids: bool,
    now: i64,
}

/// Whether the folder holds a book day this can read.
fn recorded(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_str().is_some_and(|n| n.ends_with(".tdc.gz") && !n.contains(".v1"))
        })
    })
}

/// A block's first column, read off its head without decoding it.
fn first_k(payload: &[u8]) -> Option<i64> {
    let mut r = Reader::new(payload);
    // `0, SIDED, count, k …`, or the older `count, k …`.
    if r.u()? == 0 {
        r.u()?;
        r.u()?;
    }
    i64::try_from(r.u()?).ok()
}

/// Hand each book block of a day file to `visit` with its step, one gzip member
/// at a time. A member still being appended, or a tail a crash left, ends the
/// walk: what came before it stands.
fn walk_book_blocks(path: &Path, mut visit: impl FnMut(f64, &[u8])) {
    let Ok(file) = File::open(path) else { return };
    let mut reader = BufReader::new(file);
    let mut raw = Vec::new();
    while reader.fill_buf().is_ok_and(|b| !b.is_empty()) {
        raw.clear();
        if flate2::bufread::GzDecoder::new(&mut reader).read_to_end(&mut raw).is_err() {
            break;
        }
        let Ok(blocks) = recfile::unpack_blocks(&raw) else { break };
        for (head, payload) in blocks {
            if head.kind == Kind::Book && head.step > 0.0 && head.step.is_finite() {
                visit(head.step, payload);
            }
        }
    }
}

/// The wider columns from `first` to `last` that the day files hold, each with
/// the step of its own day. Only the blocks that can reach them are decoded.
fn columns(dir: &Path, interval: i64, first: i64, last: i64) -> BTreeMap<i64, (heat::Column, f64)> {
    let by = interval / SAMPLE_MS;
    let (from, to) = (first * interval, (last + 1) * interval);
    let mut out = BTreeMap::new();
    let mut take = |step: f64, payload: &[u8]| {
        let Some(cols) = heat::decode(payload) else { return };
        for c in heat::fold(&cols, by) {
            if (first..=last).contains(&c.k) {
                out.insert(c.k, (c, step));
            }
        }
    };
    let last_day = (to - 1).div_euclid(DAY);
    let first_day = from.div_euclid(DAY).max(last_day - MAX_DAYS + 1);
    for day in first_day..=last_day {
        // Blocks are in time order: one is past use once the next starts at or before the page.
        let mut held: Option<(f64, Vec<u8>)> = None;
        walk_book_blocks(&dir.join(format!("{}.tdc.gz", day_name(day))), |step, payload| {
            let Some(start) = first_k(payload).map(|k| k.saturating_mul(SAMPLE_MS)) else { return };
            if let Some((step, before)) = held.take() {
                if start > from {
                    take(step, &before);
                }
            }
            if start < to {
                held = Some((step, payload.to_vec()));
            }
        });
        if let Some((step, payload)) = held {
            take(step, &payload);
        }
    }
    out
}

/// One page of a pair's recorded book, or none where it has no book on disk.
fn read(dir: &Path, ask: &Ask) -> Option<Page> {
    if !recorded(dir) {
        return None;
    }
    let interval = ask.interval;
    let open = ask.now.div_euclid(interval);
    let last = ask.end.map_or(open, |end| end.div_euclid(interval).min(open));
    let first = last - ask.limit as i64 + 1;
    let cols = if first >= 0 { columns(dir, interval, first, last) } else { BTreeMap::new() };

    // Days can differ in step: all go onto the widest, so their rows add up.
    let step = cols.values().map(|(_, s)| *s).fold(0.0, f64::max);
    let full = cols.len() == ask.limit && last < open;
    let mut body = Vec::new();
    let mut put = |x: f64| body.extend_from_slice(&x.to_le_bytes());
    put(step);
    let mut levels: Vec<(i64, f64)> = Vec::with_capacity(heat::ROWS);
    for (k, (col, own)) in &cols {
        levels.clear();
        for r in 0..heat::ROWS {
            let (bid, ask_size) = col.sides(r);
            let size = bid + ask_size;
            if size <= 0.0 {
                continue;
            }
            // The row's middle says which wide row it falls in.
            let row = (((col.base + r as i64) as f64 + 0.5) * own / step).floor() as i64;
            match levels.last_mut() {
                Some(last) if last.0 == row => last.1 += size,
                _ => levels.push((row, size)),
            }
        }
        if levels.is_empty() {
            continue;
        }
        put((k * interval) as f64);
        put(levels.len() as f64);
        if ask.mids {
            // The price was in the middle row; its bids' share says how far up it.
            let (bid, ask_size) = col.sides(heat::MID);
            let share = if bid + ask_size > 0.0 { bid / (bid + ask_size) } else { 0.5 };
            put(((col.base + heat::MID as i64) as f64 + share) * own);
        }
        for &(row, size) in &levels {
            let price = row as f64 * step;
            put(price);
            // Worth at the row's own price: the engine divides by it to have the size back.
            put(if ask.usd { size * price } else { size });
        }
    }
    Some(Page { body, full, open: open * interval })
}

fn refused(status: StatusCode, reason: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "ok": false, "reason": reason }))).into_response()
}

/// The pair folder `market` names under `root`, if it can name one.
fn book_dir(root: &Path, market: &str) -> Option<PathBuf> {
    let (venue, symbol) = market.split_once(':')?;
    let symbol = symbol.to_ascii_uppercase();
    let plain = (1..=40).contains(&symbol.len()) && symbol.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (recordable_venue(venue) && plain).then(|| root.join(venue).join(symbol).join(Kind::Book.name()))
}

/// `GET /api/book-history`: see `docs/recorder-api.md`.
pub async fn route(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<BookHistoryQuery>) -> Response {
    let not_recorded = || refused(StatusCode::NOT_FOUND, "this market's book is not recorded");
    let Some(dir) = q.market.as_deref().and_then(|m| book_dir(&state.recorder.root(), m)) else {
        return not_recorded();
    };
    let accept = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).map(str::to_string);
    let ask = Ask {
        interval: interval_ms(q.interval.as_deref().unwrap_or("1h")),
        end: q.end.filter(|v| *v > 0).map(|v| if v > 10_000_000_000 { v } else { v * 1000 }),
        limit: q.limit.unwrap_or(DEFAULT_LIMIT).clamp(2, MAX_LIMIT),
        usd: q.unit.as_deref().is_some_and(|u| u.eq_ignore_ascii_case("usd")),
        mids: q.mids.as_deref().is_some_and(|m| matches!(m, "1" | "true")),
        now: now_ms(),
    };
    let interval = ask.interval;
    let Ok(_turn) = READS.acquire().await else { return not_recorded() };
    match tokio::task::spawn_blocking(move || {
        let page = read(&dir, &ask)?;
        let (enc, body) = crate::feeds::compress_for_accept(accept.as_deref(), &page.body);
        Some((page.full, page.open, enc, body))
    })
    .await
    {
        Ok(Some((full, open, enc, body))) => {
            let mut resp = (
                [
                    (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (header::VARY, "Accept-Encoding".to_string()),
                    (HeaderName::from_static("x-book-interval-ms"), interval.to_string()),
                    (HeaderName::from_static("x-book-open"), open.to_string()),
                    (HeaderName::from_static("x-book-full"), u8::from(full).to_string()),
                ],
                body,
            )
                .into_response();
            if let Some(enc) = enc {
                if let Ok(val) = HeaderValue::from_str(enc) {
                    resp.headers_mut().insert(header::CONTENT_ENCODING, val);
                }
            }
            resp
        }
        Ok(None) => not_recorded(),
        Err(e) => {
            tracing::warn!(error = %e, "reading the recorded book failed");
            refused(StatusCode::INTERNAL_SERVER_ERROR, "the recorded book could not be read")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_door_tests::{scratch, serving_with_state};
    use crate::recorder_engine::write_book_day;
    use serde_json::Value;

    const HOUR: i64 = 3_600_000;

    /// A column at `time` with `levels` of `(row, coins)` above a middle row at `mid_row`.
    fn column(time: i64, mid_row: i64, levels: &[(i64, f64)]) -> heat::Column {
        let base = mid_row - heat::MID as i64;
        let mut q = vec![0u32; heat::ROWS];
        for &(row, size) in levels {
            q[(row - base) as usize] = heat::quantize(size);
        }
        heat::Column { k: time / SAMPLE_MS, base, q, bid: 0 }
    }

    /// `step`, then each column as `(time, mid, levels)`.
    fn parse(body: &[u8]) -> (f64, Vec<(i64, f64, Vec<(f64, f64)>)>) {
        let v: Vec<f64> = body.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect();
        let (mut i, mut cols) = (1, Vec::new());
        while i < v.len() {
            let n = v[i + 1] as usize;
            let levels = v[i + 3..i + 3 + 2 * n].chunks_exact(2).map(|p| (p[0], p[1])).collect();
            cols.push((v[i] as i64, v[i + 2], levels));
            i += 3 + 2 * n;
        }
        (v[0], cols)
    }

    fn near(a: f64, b: f64) -> bool {
        (a / b - 1.0).abs() < 0.03
    }

    /// The start of an hour two days ago: past, closed, inside any retention.
    fn past_hour() -> i64 {
        (now_ms() - 2 * DAY).div_euclid(DAY) * DAY + 10 * HOUR
    }

    #[tokio::test]
    async fn a_recorded_day_is_answered_folded_in_the_feeds_layout() {
        let dir = scratch("book-history");
        let (addr, state) = serving_with_state(&dir, "").await;
        let folder = state.recorder.root().join("bybit-perp/BTCUSDT");
        let t = past_hour();
        // Three samples in the first minute, in two blocks, and one in the third.
        let a = column(t, 3000, &[(2999, 1.0), (3001, 2.0)]);
        let b = column(t + 2_000, 3000, &[(2999, 4.0), (3001, 5.0)]);
        let c = column(t + 58_000, 3000, &[(2999, 7.0), (3001, 8.0)]);
        let d = column(t + 120_000, 3000, &[(2990, 3.0)]);
        write_book_day(&folder, t / DAY, 20.0, &[a, b]);
        write_book_day(&folder, t / DAY, 20.0, &[c, d]);

        let url = format!("http://{addr}/api/book-history?market=bybit-perp:btcusdt&interval=1m&limit=3&end={}&mids=1", t + 179_999);
        let res = reqwest::get(&url).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "application/octet-stream");
        assert_eq!(res.headers()["x-book-interval-ms"], "60000");
        assert_eq!(res.headers()["x-book-full"], "0", "the middle minute was not recorded");
        let body = res.bytes().await.unwrap();
        let (step, cols) = parse(&body);
        assert_eq!(step, 20.0);
        assert_eq!(cols.iter().map(|c| c.0).collect::<Vec<_>>(), vec![t, t + 120_000]);
        // The first minute is the book as it stood at its last sample.
        let levels = &cols[0].2;
        assert_eq!(levels.iter().map(|l| l.0).collect::<Vec<_>>(), vec![2999.0 * 20.0, 3001.0 * 20.0]);
        assert!(near(levels[0].1, 7.0) && near(levels[1].1, 8.0), "{levels:?}");
        assert_eq!(cols[0].1, 3000.5 * 20.0, "an empty middle row: the mid halfway up it");

        // Byte for byte what the feed's writer makes of the same columns.
        let feed = json!({ "step": step, "cols": cols.iter().map(|(t, mid, levels)| json!({
            "t": t, "mid": mid, "levels": levels.iter().map(|(p, v)| json!([p, v])).collect::<Vec<Value>>(),
        })).collect::<Vec<_>>() });
        assert_eq!(&body[..], &crate::feeds::heatmap_bytes(&feed, true)[..]);

        // Dollars are the size at the row's price; no mids unless asked.
        let url = format!("http://{addr}/api/book-history?market=bybit-perp:BTCUSDT&interval=1m&limit=3&end={}&unit=usd", t + 179_999);
        let body = reqwest::get(&url).await.unwrap().bytes().await.unwrap();
        let v: Vec<f64> = body.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!((v[1], v[2], v[3]), (t as f64, 2.0, 2999.0 * 20.0));
        assert!(near(v[4], 7.0 * 2999.0 * 20.0), "{}", v[4]);

        // A page wholly recorded needs nothing of the feed; end may be in seconds.
        let url = format!("http://{addr}/api/book-history?market=bybit-perp:BTCUSDT&interval=1m&limit=2&end={}", (t + 119_000) / 1000);
        assert_eq!(reqwest::get(&url).await.unwrap().headers()["x-book-full"], "0");
        write_book_day(&folder, t / DAY, 20.0, &[column(t + 180_000, 3000, &[(2999, 1.0)])]);
        let url = format!("http://{addr}/api/book-history?market=bybit-perp:BTCUSDT&interval=1m&limit=2&end={}", t + 239_999);
        assert_eq!(reqwest::get(&url).await.unwrap().headers()["x-book-full"], "1");

        // Older than the recording: recorded, but no columns.
        let url = format!("http://{addr}/api/book-history?market=bybit-perp:BTCUSDT&interval=1m&limit=3&end={}", t - DAY);
        let res = reqwest::get(&url).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.bytes().await.unwrap().len(), 8, "the step alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_unrecorded_pair_or_a_bad_market_is_refused() {
        let dir = scratch("book-history-none");
        let (addr, state) = serving_with_state(&dir, "").await;
        // Trades alone, and an old-format day moved aside, are no book to read.
        let folder = state.recorder.root().join("bybit-perp/ETHUSDT");
        std::fs::create_dir_all(folder.join("trades")).unwrap();
        std::fs::create_dir_all(folder.join("book")).unwrap();
        std::fs::write(folder.join("book/2026-12-01.v1.tdc.gz"), b"x").unwrap();
        for market in ["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT", "okx-perp:BTCUSDT", "bybit-perp:..", "bybit-perp", ""] {
            let res = reqwest::get(format!("http://{addr}/api/book-history?market={market}&interval=1m")).await.unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{market}");
            let v: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(v["ok"], false);
            assert!(v["reason"].as_str().is_some_and(|r| !r.is_empty()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn days_of_different_steps_are_put_onto_the_wider_rows() {
        let dir = scratch("book-history-steps").join("book");
        let t = past_hour();
        // Yesterday's narrow $1 rows, today's $20 ones.
        let old = column(t, 60_000, &[(59_990, 1.0), (59_995, 2.0), (60_005, 4.0)]);
        let new = column(t + DAY, 3000, &[(2999, 5.0)]);
        write_book_day(dir.parent().unwrap(), t / DAY, 1.0, &[old]);
        write_book_day(dir.parent().unwrap(), t / DAY + 1, 20.0, &[new]);
        let ask = Ask { interval: DAY, end: Some(t + DAY), limit: 2, usd: false, mids: true, now: now_ms() };
        let (step, cols) = parse(&read(&dir, &ask).unwrap().body);
        assert_eq!(step, 20.0);
        assert_eq!(cols.len(), 2);
        // $59 990 and $59 995 share the row from $59 980; $60 005 is in the one from $60 000.
        let levels = &cols[0].2;
        assert_eq!(levels.iter().map(|l| l.0).collect::<Vec<_>>(), vec![59_980.0, 60_000.0]);
        assert!(near(levels[0].1, 3.0) && near(levels[1].1, 4.0), "{levels:?}");
        assert_eq!(cols[0].1, 60_000.5, "the mid stays where its own day's rows put it");
        assert_eq!(cols[1].2.len(), 1);
        assert_eq!(cols[1].2[0].0, 2999.0 * 20.0);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_tail_still_being_written_leaves_what_came_before() {
        let dir = scratch("book-history-tail");
        let t = past_hour();
        write_book_day(&dir, t / DAY, 20.0, &[column(t, 3000, &[(2999, 1.0)])]);
        let file = dir.join("book").join(format!("{}.tdc.gz", day_name(t / DAY)));
        let mut bytes = std::fs::read(&file).unwrap();
        let half = bytes[..bytes.len() / 2].to_vec();
        bytes.extend_from_slice(&half);
        std::fs::write(&file, bytes).unwrap();
        let ask = Ask { interval: 60_000, end: Some(t + 59_999), limit: 2, usd: false, mids: false, now: now_ms() };
        let page = read(&dir.join("book"), &ask).unwrap();
        assert_eq!(page.body.len(), 8 * 5, "step, time, count, one level");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
