//! The streams behind a ticked pair: Binance's and Bybit's public trade and book
//! sockets, turned into the three recorded kinds and written as append-only,
//! crash-safe day files (`muara_codec::recfile` v2 gzip members). A pair's
//! stream reconnects on its own, keeps bounded RAM by flushing chunks, rolls
//! forward at the UTC day change, and stops writing immediately when the disk
//! cap or free-space floor pauses recording.

use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use muara_codec::heat;
use muara_codec::orders;
use muara_codec::rawtrades::{self, RawTrade};
use muara_codec::recfile::{self, Header, Kind};
use muara_core::indicators::big_traders::{Aggregator, Trade};
use muara_core::time::DAY;

use crate::dns::Doh;
use crate::recorder::{day_name, now_ms, utc_day, PairConfig, Recorder};

/// How often a standing book is sampled into a column.
const BOOK_SAMPLE: Duration = Duration::from_secs(2);
/// How long without a book frame before the standing book is treated as stale
/// and no longer sampled as live.
const BOOK_STALE: Duration = Duration::from_secs(15);
/// Reconnect the book socket if no book update arrives for this many `book_stale`
/// intervals (catches dead/refused subscriptions whose pongs keep `last_rx` fresh).
const BOOK_STALE_RECONNECT_MULT: u32 = 4;
/// How often buffered blocks are flushed to disk.
const FLUSH_EVERY: Duration = Duration::from_secs(60);
/// Flush raw trades early once this many prints sit in memory (keeps per-pair RAM tiny).
const MAX_RAW_TRADES_BUFFER: usize = 2_000;
/// Flush book columns early once this many columns sit in memory (~60 KB).
const MAX_BOOK_COLUMNS_BUFFER: usize = 60;
/// Raw trades (and, apart, large orders) held while writes fail; the oldest are
/// dropped past it.
const MAX_PENDING_TRADES: usize = 20_000;
/// Book columns held while writes fail: half an hour of samples.
const MAX_PENDING_COLUMNS: usize = 900;
/// Maximum price levels retained per side in the sampled snapshot.
const MAX_BOOK_LEVELS: usize = 1_000;
/// Maximum price levels retained per side in `BookState.levels` so full diff
/// books cannot grow without bound.
const MAX_BOOK_STATE_LEVELS: usize = 5_000;
/// Longest wait between two attempts at one stream.
pub(crate) const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Initial wait before reconnecting after an error.
const BACKOFF_INITIAL: Duration = Duration::from_secs(1);
/// A session that stays connected at least this long resets the backoff.
pub(crate) const HEALTHY_SESSION: Duration = Duration::from_secs(30);
/// Silence timeout on any socket: a half-open connection is closed and redialled.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Bybit closes a socket the client has not spoken on for twenty seconds; the
/// socket library answers their ping frame, this is the JSON one they also want.
pub(crate) const BYBIT_PING_EVERY: Duration = Duration::from_secs(15);
pub(crate) const BYBIT_PING: &str = "{\"op\":\"ping\"}";
/// Quiet Binance markets can go silent; a periodic subscribe-list call elicits a
/// response so the read timeout distinguishes silence from a half-open socket.
pub(crate) const BINANCE_HEARTBEAT_EVERY: Duration = Duration::from_secs(25);
pub(crate) const BINANCE_HEARTBEAT: &str = "{\"method\":\"LIST_SUBSCRIPTIONS\",\"id\":0}";
/// Orders the aggregator remembers before joined ones are dropped.
const KEEP_ORDERS: usize = 4_096;

/// Monotonic sequence number for atomic temp file names.
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Runtime timings and optional local endpoints (overridden in unit tests).
#[derive(Clone)]
struct EngineTimings {
    book_sample: Duration,
    book_stale: Duration,
    flush_every: Duration,
    max_raw_trades_buffer: usize,
    max_book_columns_buffer: usize,
    max_pending_trades: usize,
    read_timeout: Duration,
    backoff_initial: Duration,
    backoff_max: Duration,
    healthy_session: Duration,
    ping_every: Duration,
    trade_url: Option<String>,
    book_url: Option<String>,
    binance_depth_rest_url: Option<String>,
}

impl Default for EngineTimings {
    fn default() -> Self {
        Self {
            book_sample: BOOK_SAMPLE,
            book_stale: BOOK_STALE,
            flush_every: FLUSH_EVERY,
            max_raw_trades_buffer: MAX_RAW_TRADES_BUFFER,
            max_book_columns_buffer: MAX_BOOK_COLUMNS_BUFFER,
            max_pending_trades: MAX_PENDING_TRADES,
            read_timeout: READ_TIMEOUT,
            backoff_initial: BACKOFF_INITIAL,
            backoff_max: BACKOFF_MAX,
            healthy_session: HEALTHY_SESSION,
            ping_every: BYBIT_PING_EVERY,
            trade_url: None,
            book_url: None,
            binance_depth_rest_url: None,
        }
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestHooks {
    pub book_sample: Duration,
    pub book_stale: Duration,
    pub flush_every: Duration,
    pub max_raw_trades_buffer: usize,
    pub max_pending_trades: usize,
    pub read_timeout: Duration,
    pub backoff_initial: Duration,
    pub healthy_session: Duration,
    pub trade_url: Option<String>,
    pub book_url: Option<String>,
    pub binance_depth_rest_url: Option<String>,
}

#[cfg(test)]
impl Default for TestHooks {
    fn default() -> Self {
        Self {
            book_sample: Duration::from_millis(50),
            book_stale: Duration::from_millis(200),
            flush_every: Duration::from_millis(120),
            max_raw_trades_buffer: MAX_RAW_TRADES_BUFFER,
            max_pending_trades: MAX_PENDING_TRADES,
            read_timeout: Duration::from_secs(5),
            backoff_initial: Duration::from_millis(30),
            healthy_session: Duration::from_millis(200),
            trade_url: None,
            book_url: None,
            binance_depth_rest_url: None,
        }
    }
}

fn timings_for(recorder: &Recorder) -> EngineTimings {
    #[cfg(test)]
    if let Some(h) = recorder.test_hooks() {
        return EngineTimings {
            book_sample: h.book_sample,
            book_stale: h.book_stale,
            flush_every: h.flush_every,
            max_raw_trades_buffer: h.max_raw_trades_buffer,
            max_book_columns_buffer: MAX_BOOK_COLUMNS_BUFFER,
            max_pending_trades: h.max_pending_trades,
            read_timeout: h.read_timeout,
            backoff_initial: h.backoff_initial,
            backoff_max: Duration::from_millis(500),
            healthy_session: h.healthy_session,
            ping_every: Duration::from_secs(60),
            trade_url: h.trade_url,
            book_url: h.book_url,
            binance_depth_rest_url: h.binance_depth_rest_url,
        };
    }
    let _ = recorder;
    EngineTimings::default()
}

/// The exchange a venue id names and whether its perpetuals: `binance-perp`
/// is Binance's futures streams, `bybit-spot` its spot ones. None when this
/// build has no stream for the venue.
pub(crate) fn stream_of(venue: &str) -> Option<(&str, bool)> {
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
pub(crate) fn is_bybit(venue: &str) -> bool {
    venue.split('-').next() == Some("bybit")
}

/// The streams of one pair, or none when the pair's venue cannot be recorded.
/// Both inner streams live in a `JoinSet` owned by the returned handle, so
/// stopping via the `watch::Sender` flushes and exits cleanly, and aborting the
/// outer handle immediately aborts both inner streams.
pub async fn spawn(
    recorder: Arc<Recorder>,
    pair: PairConfig,
) -> Option<(JoinHandle<()>, watch::Sender<bool>, Arc<AtomicI64>)> {
    let doh = recorder.doh()?;
    let venue = pair.venue.clone();
    let trades = pair.records(Kind::Trades) || pair.records(Kind::Orders);
    let book = pair.records(Kind::Book);
    if trades && stream_of(&venue).is_none() {
        tracing::warn!(venue = %venue, "no trade stream for this venue yet");
        return None;
    }
    if book && stream_of(pair.book_venue()).is_none() {
        tracing::warn!(venue = %pair.book_venue(), "no book stream for this venue yet");
        return None;
    }
    let folder = recorder.folder_path(&pair);
    let last_write = Arc::new(AtomicI64::new(0));
    let returned = Arc::clone(&last_write);
    let (stop_tx, stop_rx) = watch::channel(false);
    let timings = timings_for(&recorder);
    let task = tokio::spawn(async move {
        let mut set = JoinSet::new();
        if trades {
            let (folder, pair, doh, last, stop, t) = (
                folder.clone(),
                pair.clone(),
                doh.clone(),
                last_write.clone(),
                stop_rx.clone(),
                timings.clone(),
            );
            set.spawn(trade_stream(Arc::clone(&recorder), pair, doh, folder, last, stop, t));
        }
        if book {
            let book_venue = pair.book_venue().to_string();
            set.spawn(book_stream(
                Arc::clone(&recorder),
                pair,
                book_venue,
                doh,
                folder,
                last_write,
                stop_rx,
                timings,
            ));
        }
        while set.join_next().await.is_some() {}
    });
    Some((task, stop_tx, returned))
}

/// Write `bytes` to a temp file in the same directory and atomically rename it
/// over `path`, so readers never see a partially written or truncated file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("rec");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent_dir(dir);
    Ok(())
}

/// Fsync `dir` on Unix so a renamed directory entry survives a power cut.
fn sync_parent_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn day_file_path(folder: &Path, kind: Kind, day: i64) -> PathBuf {
    folder.join(kind.name()).join(format!("{}.tdc.gz", day_name(day)))
}

/// A reader that counts what was consumed and remembers a failure of the file
/// itself, so a disk error is never taken for a damaged tail and cut off.
struct Counted<R> {
    inner: R,
    pos: u64,
    failed: Option<std::io::ErrorKind>,
}

impl<R: BufRead> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Counted<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if let Err(e) = self.inner.fill_buf() {
            if e.kind() != std::io::ErrorKind::Interrupted {
                self.failed = Some(e.kind());
            }
            return Err(e);
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        self.pos += n as u64;
        self.inner.consume(n);
    }
}

/// Walk a day file's gzip members one at a time, handing each `MREC` block to
/// `visit`; only one member is held in memory. Returns the byte where the last
/// whole member ends: what follows it is a tail a crash left.
fn walk_members(reader: impl BufRead, mut visit: impl FnMut(Header, &[u8])) -> std::io::Result<u64> {
    let mut counted = Counted { inner: reader, pos: 0, failed: None };
    let mut raw = Vec::new();
    let mut valid_end = 0;
    while !counted.fill_buf()?.is_empty() {
        raw.clear();
        if flate2::bufread::GzDecoder::new(&mut counted).read_to_end(&mut raw).is_err() {
            if let Some(kind) = counted.failed {
                return Err(kind.into());
            }
            break;
        }
        let Ok(blocks) = recfile::unpack_blocks(&raw) else {
            // A valid prefix inside a damaged member is still read, but the member goes.
            for (header, payload) in recfile::unpack_blocks_salvage(&raw) {
                visit(header, payload);
            }
            break;
        };
        for (header, payload) in blocks {
            visit(header, payload);
        }
        valid_end = counted.pos;
    }
    Ok(valid_end)
}

/// If `path` ends in a truncated gzip member from a crash, cut it back to its
/// last whole member so appends and browser reads see a clean gzip stream.
fn salvage_file_if_needed(path: &Path) -> std::io::Result<()> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    let valid_end = walk_members(BufReader::new(file), |_, _| {})?;
    if valid_end < len {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(valid_end)?;
        file.sync_all()?;
    }
    Ok(())
}

/// Whether a day file was written by the version 1 recorder (one unframed block).
fn is_v1_file(path: &Path) -> std::io::Result<bool> {
    let mut head = [0u8; recfile::HEADER];
    let mut decoder = flate2::bufread::GzDecoder::new(BufReader::new(File::open(path)?));
    Ok(decoder.read_exact(&mut head).is_ok()
        && recfile::unpack_header(&head).is_ok_and(|h| h.version == recfile::VERSION))
}

/// Move a version 1 day file to `<day>.v1.tdc.gz`: a framed block appended to it
/// would be read as part of its single payload. Retention still prunes it.
fn set_aside_v1(path: &Path) -> std::io::Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let day = name.strip_suffix(".tdc.gz").unwrap_or(name);
    let mut aside = path.with_file_name(format!("{day}.v1.tdc.gz"));
    let mut n = 1;
    while aside.exists() {
        aside = path.with_file_name(format!("{day}.v1-{n}.tdc.gz"));
        n += 1;
    }
    std::fs::rename(path, &aside)?;
    if let Some(dir) = path.parent() {
        sync_parent_dir(dir);
    }
    Ok(())
}

/// Append to a day file through `write`, and cut the file back to where it was
/// if that does not finish: a partial gzip member hides every later one.
fn append_member(path: &Path, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> std::io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    let before = file.metadata()?.len();
    let result = write(&mut file);
    drop(file);
    if result.is_err() {
        // A handle opened for appending may not truncate (Windows): open another.
        let cut = OpenOptions::new().write(true).open(path).and_then(|f| {
            f.set_len(before)?;
            f.sync_all()
        });
        if let Err(e) = cut {
            tracing::warn!(error = %e, "could not cut a partial recorder block");
        }
    }
    result
}

/// Compress one `MREC` v2 block into a self-contained gzip member and append it
/// crash-safely to `<folder>/<kind>/<YYYY-MM-DD>.tdc.gz`. Returns bytes written.
fn append_block_sync(
    folder: &Path,
    header: Header,
    payload: &[u8],
    checked_paths: &mut HashSet<PathBuf>,
) -> std::io::Result<u64> {
    let path = day_file_path(folder, header.kind, header.base_time / DAY);
    let block = recfile::pack_block(header, payload);
    let mut gz = Vec::with_capacity(block.len() / 2 + 64);
    let mut encoder = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::fast());
    encoder.write_all(&block)?;
    encoder.finish()?;

    let written = gz.len() as u64;
    // The first touch of a file that is already there: move an old format aside,
    // or cut the tail a crash left.
    if !checked_paths.contains(&path) && path.exists() {
        if is_v1_file(&path)? {
            set_aside_v1(&path)?;
        } else {
            salvage_file_if_needed(&path)?;
        }
    }
    if !path.exists() {
        write_atomic(&path, &gz)?;
        checked_paths.insert(path);
        return Ok(written);
    }
    let appended = append_member(&path, |file| {
        file.write_all(&gz)?;
        file.sync_data()
    });
    if let Err(e) = appended {
        checked_paths.remove(&path);
        return Err(e);
    }
    checked_paths.insert(path);
    Ok(written)
}

/// Offload compression and crash-safe block append onto a blocking thread so
/// the async runtime never stalls on disk or gzip work.
async fn append_block(
    recorder: &Recorder,
    folder: &Path,
    header: Header,
    payload: Vec<u8>,
    last: &AtomicI64,
    checked: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
) -> bool {
    if recorder.paused() {
        return false;
    }
    let folder = folder.to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        let mut guard = checked.lock().unwrap_or_else(|e| e.into_inner());
        append_block_sync(&folder, header, &payload, &mut guard)
    })
    .await;
    match res {
        Ok(Ok(written)) => {
            last.store(now_ms(), Ordering::Relaxed);
            recorder.note_written(written);
            true
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "failed to write recorder block");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "recorder writer task panicked");
            false
        }
    }
}

/// Another module's test writes a book day exactly as the recorder does.
#[cfg(test)]
pub(crate) fn write_book_day(folder: &Path, day: i64, step: f64, columns: &[heat::Column]) {
    let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Book, decimals: 2, base_time: day * DAY, step };
    append_block_sync(folder, header, &heat::encode(columns), &mut HashSet::new()).unwrap();
}

/// Every valid block of a day file on disk (v1 or v2, crash tails skipped).
#[cfg(test)]
fn read_day_blocks(folder: &Path, kind: Kind, day: i64) -> Vec<(Header, Vec<u8>)> {
    let mut blocks = Vec::new();
    if let Ok(file) = File::open(day_file_path(folder, kind, day)) {
        let _ = walk_members(BufReader::new(file), |header, payload| {
            if header.kind == kind {
                blocks.push((header, payload.to_vec()));
            }
        });
    }
    blocks
}

/// Keep `buffer` within `cap` by letting its oldest go, a tenth at a time.
/// Returns how many went.
fn trim<T>(buffer: &mut Vec<T>, cap: usize) -> u64 {
    if buffer.len() <= cap {
        return 0;
    }
    let gone = (buffer.len() - cap + cap / 10).min(buffer.len());
    buffer.drain(..gone);
    gone as u64
}

/// The book as it stood at one instant: bids and asks with their sizes in coins.
#[derive(Default)]
struct Snapshot {
    bids: Vec<(f64, f64)>,
    asks: Vec<(f64, f64)>,
}

impl Snapshot {
    fn is_empty(&self) -> bool {
        self.bids.is_empty() && self.asks.is_empty()
    }

    fn mid(&self) -> f64 {
        match (
            self.bids.iter().map(|(p, _)| *p).fold(f64::NEG_INFINITY, f64::max),
            self.asks.iter().map(|(p, _)| *p).fold(f64::INFINITY, f64::min),
        ) {
            (bid, ask) if bid.is_finite() && ask.is_finite() => (bid + ask) / 2.0,
            (bid, _) if bid.is_finite() => bid,
            (_, ask) if ask.is_finite() => ask,
            _ => 0.0,
        }
    }

    /// The price step a new day's columns use, taken from how far this book
    /// reaches: the smallest 1, 2 or 5 of a power of ten that fits its farther
    /// side into half the rows less one (the floors of a price and of the mid can
    /// differ by a row more than their distance), and never finer than the
    /// closest two levels (the price tick, as far as the book shows it). The
    /// reach counts for at most 10 % of the mid, so one far order does not
    /// coarsen the whole day; what lies beyond the rows is clipped. A day already
    /// on disk keeps the step it began with.
    fn day_step(&self) -> f64 {
        let mid = self.mid();
        if !(mid > 0.0 && mid.is_finite()) {
            return 1.0;
        }
        let mut prices: Vec<f64> = self.bids.iter().chain(&self.asks).map(|(p, _)| *p).collect();
        prices.sort_by(f64::total_cmp);
        let half = (mid - prices[0]).max(prices[prices.len() - 1] - mid).min(0.10 * mid);
        // One price alone has no reach to go by.
        if !(half > 0.0) {
            return 10f64.powf(mid.log10().floor() - 4.0);
        }
        // Rounded to the book's own 1e-8, so a tick of 0.1 is not 0.100000000006.
        let tick = prices
            .windows(2)
            .map(|w| ((w[1] - w[0]) * BookState::SCALE).round() / BookState::SCALE)
            .filter(|gap| *gap > 0.0)
            .reduce(f64::min)
            .unwrap_or(0.0);
        let want = (2.0 * half / (heat::ROWS - 2) as f64).max(tick);
        let power = want.log10().floor() as i32;
        // Divided, not multiplied by a negative power: 2 / 10^4 is exactly 0.0002.
        let nice = |n: f64| if power < 0 { n / 10f64.powi(-power) } else { n * 10f64.powi(power) };
        [1.0, 2.0, 5.0]
            .into_iter()
            .map(nice)
            .find(|step| *step >= want * (1.0 - 1e-9))
            .unwrap_or_else(|| nice(10.0))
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

/// Unflushed chunk of book columns for one UTC day. Flushed chunks are cleared
/// from memory after appending so per-pair RAM stays bounded (~60 KB).
struct BookDay {
    day: i64,
    step: f64,
    decimals: u8,
    last_k: i64,
    columns: Vec<heat::Column>,
    /// The last write failed: retry on the flush tick, not on every sample.
    failing: bool,
}

impl BookDay {
    /// Inspect an existing day file (if any) only to preserve the day's `step`,
    /// `decimals`, and last written `k` — without keeping the whole day in RAM.
    fn open_or_new(folder: &Path, day: i64, default_step: f64, catalog_decimals: Option<u8>) -> Self {
        let mut step = default_step;
        let mut decimals = catalog_decimals.unwrap_or_else(|| (-default_step.log10().floor()).max(0.0).min(8.0) as u8);
        let mut last_k = i64::MIN;
        let mut first: Option<Header> = None;
        let mut tail = Vec::new();
        if let Ok(file) = File::open(day_file_path(folder, Kind::Book, day)) {
            let _ = walk_members(BufReader::new(file), |header, payload| {
                if header.kind == Kind::Book {
                    first.get_or_insert(header);
                    tail.clear();
                    tail.extend_from_slice(payload);
                }
            });
        }
        if let Some(first) = first {
            if first.step > 0.0 {
                step = first.step;
            }
            decimals = first.decimals;
        }
        if let Some(c) = heat::decode(&tail).as_ref().and_then(|cols| cols.last()) {
            last_k = c.k;
        }
        BookDay { day, step, decimals, last_k, columns: Vec::new(), failing: false }
    }

    /// Buffer one column, keeping at most `cap`. Returns how many were dropped.
    fn push(&mut self, col: heat::Column, cap: usize) -> u64 {
        if col.k <= self.last_k {
            return 0;
        }
        self.last_k = col.k;
        self.columns.push(col);
        trim(&mut self.columns, cap)
    }

    async fn flush(
        &mut self,
        recorder: &Recorder,
        key: &str,
        folder: &Path,
        last: &AtomicI64,
        checked: &Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    ) {
        if self.columns.is_empty() {
            return;
        }
        if recorder.paused() {
            recorder.note_dropped(key, self.columns.len() as u64);
            self.columns.clear();
            return;
        }
        let payload = heat::encode(&self.columns);
        let header = Header {
            version: recfile::VERSION_FRAMED,
            kind: Kind::Book,
            decimals: self.decimals,
            base_time: self.day * DAY,
            step: self.step,
        };
        self.failing = !append_block(recorder, folder, header, payload, last, Arc::clone(checked)).await;
        if !self.failing {
            self.columns.clear();
        }
    }
}

/// Unflushed raw trades and large taker orders (bubbles) for one UTC day.
/// Both vectors are cleared after each flush so RAM stays strictly bounded.
struct TradeDay {
    day: i64,
    decimals: u8,
    raw_trades: Vec<RawTrade>,
    orders: Vec<Trade>,
    aggregator: Aggregator,
    floor: f64,
    /// The last write failed: retry on the flush tick, not on every print.
    failing: bool,
}

impl TradeDay {
    fn new(day: i64, floor: f64, catalog_decimals: Option<u8>) -> Self {
        TradeDay {
            day,
            decimals: catalog_decimals.unwrap_or(0),
            raw_trades: Vec::new(),
            orders: Vec::new(),
            aggregator: Aggregator::new(KEEP_ORDERS, 1.0),
            floor,
            failing: false,
        }
    }

    /// One raw print: appended to `raw_trades` and fed into the large-order
    /// aggregator. Each buffer keeps at most `cap`; returns how many were dropped.
    fn push(&mut self, print: &Print, want_trades: bool, want_orders: bool, cap: usize) -> u64 {
        self.decimals = self.decimals.max(print.digits.min(8));
        if want_trades {
            self.raw_trades.push(RawTrade {
                time: print.time,
                price: print.price,
                qty: print.qty,
                buy: print.buy,
                id: print.id.clone(),
                aggregated: print.aggregated,
            });
        }
        if want_orders {
            self.aggregator.push(print.time, print.price, print.qty, print.buy);
            for order in self.aggregator.take_closed() {
                if order.qty * order.price >= self.floor {
                    self.push_order(order);
                }
            }
        }
        trim(&mut self.raw_trades, cap) + trim(&mut self.orders, cap)
    }

    /// Take out the order still taking fills, held to the pair's floor: before a
    /// day is closed for good.
    fn close_open_order(&mut self) {
        if let Some(order) = self.aggregator.flush_open() {
            if order.qty * order.price >= self.floor {
                self.push_order(order);
            }
        }
    }

    /// Records not yet on disk.
    fn pending(&self) -> u64 {
        (self.raw_trades.len() + self.orders.len()) as u64
    }

    fn push_order(&mut self, order: Trade) {
        if self.orders.last().is_some_and(|last| order.time < last.time) {
            let pos = self.orders.partition_point(|o| o.time <= order.time);
            self.orders.insert(pos, order);
        } else {
            self.orders.push(order);
        }
    }

    async fn flush(
        &mut self,
        recorder: &Recorder,
        key: &str,
        folder: &Path,
        last: &AtomicI64,
        want_trades: bool,
        want_orders: bool,
        checked: &Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    ) {
        if recorder.paused() {
            recorder.note_dropped(key, self.pending());
            self.raw_trades.clear();
            self.orders.clear();
            return;
        }
        self.failing = false;
        if want_trades && !self.raw_trades.is_empty() {
            let base = self.day * DAY;
            match rawtrades::encode(&self.raw_trades, base) {
                Ok(payload) => {
                    let header = Header {
                        version: recfile::VERSION_FRAMED,
                        kind: Kind::Trades,
                        decimals: self.decimals,
                        base_time: base,
                        step: 0.0,
                    };
                    if append_block(recorder, folder, header, payload, last, Arc::clone(checked)).await {
                        self.raw_trades.clear();
                    } else {
                        self.failing = true;
                    }
                }
                Err(e) => {
                    tracing::warn!(pair = %key, error = %e, dropped = self.raw_trades.len(), "raw trades encode failed; dropping batch");
                    recorder.note_dropped(key, self.raw_trades.len() as u64);
                    self.raw_trades.clear();
                }
            }
        }
        if want_orders && !self.orders.is_empty() {
            let base = self.day * DAY;
            match orders::encode(&self.orders, u32::from(self.decimals), base) {
                Ok(payload) => {
                    let header = Header {
                        version: recfile::VERSION_FRAMED,
                        kind: Kind::Orders,
                        decimals: self.decimals,
                        base_time: base,
                        step: 0.0,
                    };
                    if append_block(recorder, folder, header, payload, last, Arc::clone(checked)).await {
                        self.orders.clear();
                    } else {
                        self.failing = true;
                    }
                }
                Err(e) => {
                    tracing::warn!(pair = %key, error = %e, dropped = self.orders.len(), "orders encode failed; dropping batch");
                    recorder.note_dropped(key, self.orders.len() as u64);
                    self.orders.clear();
                }
            }
        }
    }
}

/// Append a late print belonging to an earlier UTC day directly to that day's
/// file as a new compressed block — never truncating or rewriting yesterday.
#[allow(clippy::too_many_arguments)]
async fn append_late_print(
    recorder: &Recorder,
    key: &str,
    folder: &Path,
    print_day: i64,
    print: &Print,
    floor: f64,
    decimals: u8,
    want_trades: bool,
    want_orders: bool,
    last: &AtomicI64,
    checked: &Arc<std::sync::Mutex<HashSet<PathBuf>>>,
) {
    if recorder.paused() {
        let mut count = 0u64;
        if want_trades {
            count += 1;
        }
        if want_orders && print.price * print.qty >= floor {
            count += 1;
        }
        recorder.note_dropped(key, count);
        return;
    }
    let base = print_day * DAY;
    let dec = decimals.max(print.digits.min(8));
    if want_trades {
        let raw = [RawTrade {
            time: print.time,
            price: print.price,
            qty: print.qty,
            buy: print.buy,
            id: print.id.clone(),
            aggregated: print.aggregated,
        }];
        match rawtrades::encode(&raw, base) {
            Ok(payload) => {
                let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Trades, decimals: dec, base_time: base, step: 0.0 };
                if !append_block(recorder, folder, header, payload, last, Arc::clone(checked)).await {
                    recorder.note_dropped(key, 1);
                }
            }
            Err(_) => recorder.note_dropped(key, 1),
        }
    }
    if want_orders && print.price * print.qty >= floor {
        let order = [Trade { time: print.time, price: print.price, qty: print.qty, buy: print.buy, trades: 1 }];
        match orders::encode(&order, u32::from(dec), base) {
            Ok(payload) => {
                let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Orders, decimals: dec, base_time: base, step: 0.0 };
                if !append_block(recorder, folder, header, payload, last, Arc::clone(checked)).await {
                    recorder.note_dropped(key, 1);
                }
            }
            Err(_) => recorder.note_dropped(key, 1),
        }
    }
}

/// Significant decimals of a price string: `100000.5` is one, `67000.01000000` is two,
/// `67000.00000000` is zero, `0.000123` is six.
fn digits(price: &str) -> u8 {
    price.split_once('.').map_or(0, |(_, frac)| frac.trim_end_matches('0').len().min(8) as u8)
}

/// If a Bybit text frame reports a refused request (`{"success":false,…}`),
/// return a human-readable error message.
pub(crate) fn bybit_error(text: &str) -> Option<String> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    if value.get("success").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let msg = value
        .get("ret_msg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let op = value
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (op, msg) {
        (Some(op), Some(msg)) => Some(format!("bybit {op} refused: {msg}")),
        (None, Some(msg)) => Some(format!("bybit refused: {msg}")),
        (Some(op), None) => Some(format!("bybit {op} refused")),
        (None, None) => Some("bybit request refused".to_string()),
    }
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key)?.as_str()?.parse::<f64>().ok()
}

fn trade_id(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Sleep for `dur` unless `stop` becomes true first. Returns true if stopped.
async fn sleep_or_stop(dur: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    if *stop.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(dur) => false,
        res = stop.changed() => res.is_err() || *stop.borrow(),
    }
}

/// Resolves once `stop` is raised (or its sender is gone): raced against every
/// slow call, so a stop never waits for the network before buffers are flushed.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// The trade socket of a venue and the frame that subscribes on it. Binance spot
/// has every print (`@trade`); its futures publish only aggregates (`@aggTrade`).
pub(crate) fn trade_endpoint(exchange: &str, perp: bool, symbol: &str) -> (String, Option<String>) {
    let lower = symbol.to_lowercase();
    let subscribe = || Some(format!("{{\"op\":\"subscribe\",\"args\":[\"publicTrade.{symbol}\"]}}"));
    match (exchange, perp) {
        ("binance", true) => (format!("wss://fstream.binance.com/market/stream?streams={lower}@aggTrade"), None),
        ("binance", false) => (format!("wss://stream.binance.com:9443/stream?streams={lower}@trade"), None),
        (_, true) => ("wss://stream.bybit.com/v5/public/linear".to_string(), subscribe()),
        (_, false) => ("wss://stream.bybit.com/v5/public/spot".to_string(), subscribe()),
    }
}

/// One pair's trades, reconnecting until the task is stopped.
async fn trade_stream(
    recorder: Arc<Recorder>,
    pair: PairConfig,
    doh: Arc<Doh>,
    folder: PathBuf,
    last: Arc<AtomicI64>,
    mut stop: watch::Receiver<bool>,
    timings: EngineTimings,
) {
    let want_trades = pair.records(Kind::Trades);
    let want_orders = pair.records(Kind::Orders);
    let floor = pair.floor;
    let mut backoff = timings.backoff_initial;
    let checked = Arc::new(std::sync::Mutex::new(HashSet::new()));
    let catalog_dec = recorder.price_decimals(&pair.venue, &pair.symbol);
    let mut day = TradeDay::new(utc_day(now_ms()), floor, catalog_dec);
    loop {
        if *stop.borrow() {
            break;
        }
        if recorder.paused() {
            if sleep_or_stop(Duration::from_secs(30).min(timings.backoff_max), &mut stop).await {
                break;
            }
            continue;
        }
        let outcome = trade_once(
            &recorder,
            &pair,
            &doh,
            &folder,
            &last,
            want_trades,
            want_orders,
            floor,
            &mut day,
            &mut stop,
            &timings,
            &checked,
        )
        .await;
        let key = pair.key();
        day.flush(&recorder, &key, &folder, &last, want_trades, want_orders, &checked).await;
        if *stop.borrow() {
            break;
        }
        match outcome {
            Ok(()) => {
                recorder.set_stream_error(&key, "trades", None);
                backoff = timings.backoff_initial;
            }
            Err((why, healthy)) => {
                tracing::warn!(pair = %key, "trade stream stopped: {why}");
                recorder.set_stream_error(&key, "trades", Some(why));
                if healthy {
                    backoff = timings.backoff_initial;
                } else {
                    backoff = (backoff * 2).min(timings.backoff_max);
                }
            }
        }
        if sleep_or_stop(backoff, &mut stop).await {
            break;
        }
    }
    let key = pair.key();
    day.close_open_order();
    day.flush(&recorder, &key, &folder, &last, want_trades, want_orders, &checked).await;
    recorder.note_dropped(&key, day.pending());
    recorder.set_stream_error(&key, "trades", None);
}

/// One connection's worth of a pair's trades, until it breaks, pauses, or stops.
#[allow(clippy::too_many_arguments)]
async fn trade_once(
    recorder: &Recorder,
    pair: &PairConfig,
    doh: &Doh,
    folder: &Path,
    last: &AtomicI64,
    want_trades: bool,
    want_orders: bool,
    floor: f64,
    day: &mut TradeDay,
    stop: &mut watch::Receiver<bool>,
    timings: &EngineTimings,
    checked: &Arc<std::sync::Mutex<HashSet<PathBuf>>>,
) -> Result<(), (String, bool)> {
    let symbol = pair.symbol.to_uppercase();
    let (exchange, perp) = stream_of(&pair.venue).ok_or_else(|| (format!("no trade stream for {}", pair.venue), false))?;
    let (url, subscribe) = trade_endpoint(exchange, perp, &symbol);
    let url = timings.trade_url.clone().unwrap_or(url);
    let mut socket = tokio::select! {
        _ = stopped(stop) => return Ok(()),
        socket = doh.connect_ws(&url) => socket.map_err(|e| (e.to_string(), false))?,
    };
    if let Some(frame) = subscribe {
        socket.send(Message::text(frame)).await.map_err(|e| (e.to_string(), false))?;
    }
    let key = pair.key();
    let connected_at = Instant::now();
    let mut last_rx = Instant::now();
    let mut flush = tokio::time::interval(timings.flush_every);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping = tokio::time::interval(timings.ping_every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut binance_hb = tokio::time::interval(BINANCE_HEARTBEAT_EVERY);
    binance_hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let healthy = |since: Instant| since.elapsed() >= timings.healthy_session;
    loop {
        if *stop.borrow() || recorder.paused() {
            return Ok(());
        }
        let silence_deadline = last_rx + timings.read_timeout;
        tokio::select! {
            res = stop.changed() => {
                if res.is_err() || *stop.borrow() {
                    return Ok(());
                }
            }
            _ = flush.tick() => {
                day.flush(recorder, &key, folder, last, want_trades, want_orders, checked).await;
                if recorder.paused() {
                    return Ok(());
                }
            }
            _ = ping.tick(), if is_bybit(&pair.venue) => {
                if socket.send(Message::text(BYBIT_PING)).await.is_err() {
                    return Err(("the ping failed".to_string(), healthy(connected_at)));
                }
            }
            _ = binance_hb.tick(), if !is_bybit(&pair.venue) => {
                if socket.send(Message::text(BINANCE_HEARTBEAT)).await.is_err() {
                    return Err(("the heartbeat failed".to_string(), healthy(connected_at)));
                }
            }
            _ = tokio::time::sleep_until(silence_deadline) => {
                return Err(("the stream went silent".to_string(), healthy(connected_at)));
            }
            frame = socket.next() => {
                let Some(frame) = frame else { return Err(("the stream closed".to_string(), healthy(connected_at))) };
                let Ok(frame) = frame else { return Err(("the stream broke".to_string(), healthy(connected_at))) };
                last_rx = Instant::now();
                let Message::Text(text) = frame else { continue };
                if is_bybit(&pair.venue) {
                    if let Some(why) = bybit_error(text.as_str()) {
                        return Err((why, false));
                    }
                }
                let prints = parse_trades(pair, text.as_str());
                if !prints.is_empty() {
                    recorder.set_stream_error(&key, "trades", None);
                }
                for print in prints {
                    if recorder.paused() {
                        recorder.note_dropped(&key, day.pending());
                        day.raw_trades.clear();
                        day.orders.clear();
                        return Ok(());
                    }
                    let print_day = utc_day(print.time);
                    if print_day > day.day {
                        day.close_open_order();
                        day.flush(recorder, &key, folder, last, want_trades, want_orders, checked).await;
                        recorder.note_dropped(&key, day.pending());
                        let catalog_dec = recorder.price_decimals(&pair.venue, &pair.symbol).or(Some(day.decimals));
                        *day = TradeDay::new(print_day, floor, catalog_dec);
                    } else if print_day < day.day {
                        append_late_print(
                            recorder,
                            &key,
                            folder,
                            print_day,
                            &print,
                            floor,
                            day.decimals,
                            want_trades,
                            want_orders,
                            last,
                            checked,
                        )
                        .await;
                        continue;
                    }
                    let dropped = day.push(&print, want_trades, want_orders, timings.max_pending_trades);
                    recorder.note_dropped(&key, dropped);
                    if !day.failing && day.raw_trades.len() >= timings.max_raw_trades_buffer {
                        day.flush(recorder, &key, folder, last, want_trades, want_orders, checked).await;
                        if recorder.paused() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

/// One print out of a stream frame, before it goes into the day.
pub(crate) struct Print {
    time: i64,
    pub(crate) price: f64,
    qty: f64,
    buy: bool,
    digits: u8,
    id: String,
    /// The exchange sent several fills as one (Binance futures).
    aggregated: bool,
}

/// The prints in one text frame: Binance's spot `trade` or futures `aggTrade`,
/// or Bybit's `publicTrade`.
pub(crate) fn parse_trades(pair: &PairConfig, text: &str) -> Vec<Print> {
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
                id: trade_id(row, "i"),
                aggregated: false,
            }))
            .collect();
    }
    let data = value.get("data").unwrap_or(&value);
    let perp = stream_of(&pair.venue).is_some_and(|(_, perp)| perp);
    let (event, id_key) = if perp { ("aggTrade", "a") } else { ("trade", "t") };
    if data.get("e").and_then(|e| e.as_str()) != Some(event) {
        return Vec::new();
    }
    let Some(price_text) = data.get("p").and_then(|p| p.as_str()) else { return Vec::new() };
    let (Some(price), Some(qty), Some(time)) = (
        price_text.parse::<f64>().ok(),
        number(data, "q"),
        data.get("T").and_then(|t| t.as_i64()),
    ) else {
        return Vec::new();
    };
    vec![Print {
        time,
        price,
        qty,
        buy: data.get("m").and_then(|m| m.as_bool()) != Some(true),
        digits: digits(price_text),
        id: trade_id(data, id_key),
        aggregated: perp,
    }]
}

/// Local order book state (price ticks → coin size) with optional Binance
/// `lastUpdateId` tracking for diff-stream + REST snapshot synchronization.
#[derive(Default)]
struct BookState {
    levels: BTreeMap<i64, f64>,
    snapshot: Snapshot,
    last_update_id: Option<u64>,
    synced_snapshot: bool,
}

impl BookState {
    const SCALE: f64 = 1e8;

    fn key(price: f64) -> i64 {
        (price * Self::SCALE).round() as i64
    }

    fn apply_side(&mut self, side: Option<&Value>, into_bids: bool) {
        let Some(rows) = side.and_then(|v| v.as_array()) else { return };
        for row in rows {
            let Some(price) = row.get(0).and_then(|p| p.as_str()).and_then(|p| p.parse::<f64>().ok()) else { continue };
            let Some(qty) = row.get(1).and_then(|q| q.as_str()).and_then(|q| q.parse::<f64>().ok()) else { continue };
            if !(price > 0.0 && price.is_finite()) {
                continue;
            }
            let at = Self::key(price);
            if at <= 0 {
                continue;
            }
            let at = if into_bids { -at } else { at };
            if qty <= 0.0 {
                self.levels.remove(&at);
            } else {
                self.levels.insert(at, qty);
            }
        }
    }

    /// Keep at most `MAX_BOOK_STATE_LEVELS` best levels per side so full-depth
    /// diff books cannot grow `levels` without bound.
    fn trim_levels(&mut self) {
        if self.levels.len() <= MAX_BOOK_STATE_LEVELS {
            return;
        }
        if let Some((&cutoff_bid, _)) = self.levels.range(..0).nth(MAX_BOOK_STATE_LEVELS) {
            let stale: Vec<i64> = self.levels.range(cutoff_bid..0).map(|(&k, _)| k).collect();
            for k in stale {
                self.levels.remove(&k);
            }
        }
        if let Some((&cutoff_ask, _)) = self.levels.range(1..).nth(MAX_BOOK_STATE_LEVELS) {
            self.levels.split_off(&cutoff_ask);
        }
    }

    fn rebuild_snapshot(&mut self) {
        self.trim_levels();
        let bids: Vec<(f64, f64)> = self
            .levels
            .range(..0)
            .take(MAX_BOOK_LEVELS)
            .map(|(k, q)| (-(*k as f64) / Self::SCALE, *q))
            .collect();
        let asks: Vec<(f64, f64)> = self
            .levels
            .range(1..)
            .take(MAX_BOOK_LEVELS)
            .map(|(k, q)| ((*k as f64) / Self::SCALE, *q))
            .collect();
        self.snapshot = Snapshot { bids, asks };
    }

    /// Seed the local book from a Binance REST depth snapshot (`lastUpdateId`, `bids`, `asks`).
    fn apply_binance_rest_snapshot(&mut self, text: &str) -> bool {
        let Ok(value) = serde_json::from_str::<Value>(text) else { return false };
        let bids = value.get("bids").or_else(|| value.get("b"));
        let asks = value.get("asks").or_else(|| value.get("a"));
        if bids.is_none() && asks.is_none() {
            return false;
        }
        self.levels.clear();
        self.apply_side(bids, true);
        self.apply_side(asks, false);
        self.last_update_id = value.get("lastUpdateId").and_then(|u| u.as_u64());
        self.synced_snapshot = true;
        self.rebuild_snapshot();
        !self.snapshot.is_empty()
    }
}

/// Apply one WebSocket book frame (`bybit` snapshot/delta or `binance` diff/snapshot).
/// Returns `(applied, needs_resync)`.
fn apply_book_state(venue: &str, text: &str, state: &mut BookState) -> (bool, bool) {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return (false, false) };
    if is_bybit(venue) {
        let Some(data) = value.get("data") else { return (false, false) };
        if data.get("b").is_none() && data.get("a").is_none() {
            return (false, false);
        }
        let delta = value.get("type").and_then(|t| t.as_str()) == Some("delta")
            && data.get("u").and_then(|u| u.as_u64()) != Some(1);
        if !delta {
            state.levels.clear();
        }
        state.apply_side(data.get("b"), true);
        state.apply_side(data.get("a"), false);
        state.rebuild_snapshot();
        return (!state.snapshot.is_empty(), false);
    }

    let data = value.get("data").unwrap_or(&value);
    let event = data.get("e").and_then(|e| e.as_str());
    let bids_val = data.get("bids").or_else(|| data.get("b"));
    let asks_val = data.get("asks").or_else(|| data.get("a"));
    if bids_val.is_none() && asks_val.is_none() {
        return (false, false);
    }

    if event == Some("depthUpdate") {
        let first_u = data.get("U").and_then(|v| v.as_u64());
        let final_u = data.get("u").and_then(|v| v.as_u64());
        let prev_u = data.get("pu").and_then(|v| v.as_u64());
        if state.synced_snapshot {
            if let (Some(last_id), Some(u)) = (state.last_update_id, final_u) {
                if u <= last_id {
                    return (false, false);
                }
                if let Some(pu) = prev_u {
                    // Binance futures sequence check: pu must link to previous u (or bridge lastUpdateId).
                    if pu != last_id && first_u.is_none_or(|fu| fu > last_id + 1) {
                        return (false, true);
                    }
                } else if let Some(fu) = first_u {
                    if fu > last_id + 1 {
                        return (false, true);
                    }
                }
            }
        }
        state.apply_side(bids_val, true);
        state.apply_side(asks_val, false);
        if let Some(u) = final_u {
            state.last_update_id = Some(u);
        }
        state.rebuild_snapshot();
        return (!state.snapshot.is_empty(), false);
    }

    // Full partial-book snapshot frame (e.g. depth20@100ms, spot `bids`/`asks` or futures `b`/`a`).
    state.levels.clear();
    state.apply_side(bids_val, true);
    state.apply_side(asks_val, false);
    state.last_update_id = data.get("lastUpdateId").and_then(|v| v.as_u64());
    state.rebuild_snapshot();
    (!state.snapshot.is_empty(), false)
}

async fn fetch_binance_depth_snapshot(doh: &Arc<Doh>, url: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .dns_resolver(doh.resolver())
        .user_agent("muara-local/0.9.1")
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

/// Seed `state` from the REST depth snapshot at `url`. `Ok(false)` when stopped
/// while waiting for it; `Err` when there is no usable snapshot.
async fn seed_depth(
    doh: &Arc<Doh>,
    url: Option<&str>,
    state: &mut BookState,
    stop: &mut watch::Receiver<bool>,
) -> Result<bool, ()> {
    let Some(url) = url else { return Err(()) };
    let body = tokio::select! {
        _ = stopped(stop) => return Ok(false),
        body = fetch_binance_depth_snapshot(doh, url) => body,
    };
    match body {
        Some(body) if state.apply_binance_rest_snapshot(&body) => Ok(true),
        _ => Err(()),
    }
}

/// One pair's book, sampled into columns, reconnecting until stopped.
#[allow(clippy::too_many_arguments)]
async fn book_stream(
    recorder: Arc<Recorder>,
    pair: PairConfig,
    book_venue: String,
    doh: Arc<Doh>,
    folder: PathBuf,
    last: Arc<AtomicI64>,
    mut stop: watch::Receiver<bool>,
    timings: EngineTimings,
) {
    let mut backoff = timings.backoff_initial;
    let checked = Arc::new(std::sync::Mutex::new(HashSet::new()));
    let mut day: Option<BookDay> = None;
    loop {
        if *stop.borrow() {
            break;
        }
        if recorder.paused() {
            if sleep_or_stop(Duration::from_secs(30).min(timings.backoff_max), &mut stop).await {
                break;
            }
            continue;
        }
        let outcome = book_once(
            &recorder,
            &pair,
            &book_venue,
            &doh,
            &folder,
            &last,
            &mut day,
            &mut stop,
            &timings,
            &checked,
        )
        .await;
        let key = pair.key();
        if let Some(day) = day.as_mut() {
            day.flush(&recorder, &key, &folder, &last, &checked).await;
        }
        if *stop.borrow() {
            break;
        }
        match outcome {
            Ok(()) => {
                recorder.set_stream_error(&key, "book", None);
                backoff = timings.backoff_initial;
            }
            Err((why, healthy)) => {
                tracing::warn!(pair = %key, venue = %book_venue, "book stream stopped: {why}");
                recorder.set_stream_error(&key, "book", Some(why));
                if healthy {
                    backoff = timings.backoff_initial;
                } else {
                    backoff = (backoff * 2).min(timings.backoff_max);
                }
            }
        }
        if sleep_or_stop(backoff, &mut stop).await {
            break;
        }
    }
    let key = pair.key();
    if let Some(day) = day.as_mut() {
        day.flush(&recorder, &key, &folder, &last, &checked).await;
        recorder.note_dropped(&key, day.columns.len() as u64);
    }
    recorder.set_stream_error(&key, "book", None);
}

#[allow(clippy::too_many_arguments)]
async fn book_once(
    recorder: &Recorder,
    pair: &PairConfig,
    venue: &str,
    doh: &Arc<Doh>,
    folder: &Path,
    last: &AtomicI64,
    day: &mut Option<BookDay>,
    stop: &mut watch::Receiver<bool>,
    timings: &EngineTimings,
    checked: &Arc<std::sync::Mutex<HashSet<PathBuf>>>,
) -> Result<(), (String, bool)> {
    let symbol = pair.symbol.to_uppercase();
    let (exchange, perp) = stream_of(venue).ok_or_else(|| (format!("no book stream for {venue}"), false))?;
    let lower = symbol.to_lowercase();
    let depth = "1000";
    let subscribe = || Some(format!("{{\"op\":\"subscribe\",\"args\":[\"orderbook.{depth}.{symbol}\"]}}"));
    let (url, subscribe, rest_snapshot_url) = if let Some(override_url) = timings.book_url.clone() {
        (
            override_url,
            if is_bybit(venue) { subscribe() } else { None },
            timings.binance_depth_rest_url.clone(),
        )
    } else {
        match (exchange, perp) {
            ("binance", true) => (
                format!("wss://fstream.binance.com/public/stream?streams={lower}@depth@100ms"),
                None,
                Some(format!("https://fapi.binance.com/fapi/v1/depth?symbol={symbol}&limit=1000")),
            ),
            ("binance", false) => (
                format!("wss://stream.binance.com:9443/stream?streams={lower}@depth@100ms"),
                None,
                Some(format!("https://api.binance.com/api/v3/depth?symbol={symbol}&limit=1000")),
            ),
            ("bybit", true) => ("wss://stream.bybit.com/v5/public/linear".to_string(), subscribe(), None),
            ("bybit", false) => ("wss://stream.bybit.com/v5/public/spot".to_string(), subscribe(), None),
            _ => return Err((format!("no book stream for {venue}"), false)),
        }
    };

    let mut socket = tokio::select! {
        _ = stopped(stop) => return Ok(()),
        socket = doh.connect_ws(&url) => socket.map_err(|e| (e.to_string(), false))?,
    };
    if let Some(frame) = subscribe {
        socket.send(Message::text(frame)).await.map_err(|e| (e.to_string(), false))?;
    }

    let mut state = BookState::default();
    let mut last_book_update: Option<Instant> = None;
    // A snapshot was refetched and no diff has linked to it yet.
    let mut resynced = false;
    // Binance sends diffs only: without the snapshot there is no book to sample.
    if exchange == "binance" {
        match seed_depth(doh, rest_snapshot_url.as_deref(), &mut state, stop).await {
            Ok(true) => last_book_update = Some(Instant::now()),
            Ok(false) => return Ok(()),
            Err(()) => return Err(("no depth snapshot".to_string(), false)),
        }
    }
    let key = pair.key();

    let connected_at = Instant::now();
    let mut last_rx = Instant::now();
    let mut tick = tokio::time::interval(timings.book_sample);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut flush = tokio::time::interval(timings.flush_every);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping = tokio::time::interval(timings.ping_every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut binance_hb = tokio::time::interval(BINANCE_HEARTBEAT_EVERY);
    binance_hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let healthy = |since: Instant| since.elapsed() >= timings.healthy_session;
    loop {
        if *stop.borrow() || recorder.paused() {
            return Ok(());
        }
        let silence_deadline = last_rx + timings.read_timeout;
        let book_deadline = last_book_update.unwrap_or(connected_at) + timings.book_stale * BOOK_STALE_RECONNECT_MULT;
        tokio::select! {
            res = stop.changed() => {
                if res.is_err() || *stop.borrow() {
                    return Ok(());
                }
            }
            _ = flush.tick() => {
                if let Some(day) = day.as_mut() {
                    day.flush(recorder, &key, folder, last, checked).await;
                }
                if recorder.paused() {
                    return Ok(());
                }
            }
            _ = ping.tick(), if is_bybit(venue) => {
                if socket.send(Message::text(BYBIT_PING)).await.is_err() {
                    return Err(("the ping failed".to_string(), healthy(connected_at)));
                }
            }
            _ = binance_hb.tick(), if !is_bybit(venue) => {
                if socket.send(Message::text(BINANCE_HEARTBEAT)).await.is_err() {
                    return Err(("the heartbeat failed".to_string(), healthy(connected_at)));
                }
            }
            _ = tokio::time::sleep_until(silence_deadline) => {
                return Err(("the stream went silent".to_string(), healthy(connected_at)));
            }
            _ = tokio::time::sleep_until(book_deadline) => {
                let was_healthy = last_book_update.is_some() && healthy(connected_at);
                return Err(("no book updates received".to_string(), was_healthy));
            }
            _ = tick.tick() => {
                if recorder.paused() {
                    return Ok(());
                }
                // Never sample an empty or stale book as live.
                if state.snapshot.is_empty() || last_book_update.is_none_or(|at| at.elapsed() >= timings.book_stale) {
                    continue;
                }
                if !(state.snapshot.mid() > 0.0) {
                    continue;
                }
                let now = now_ms();
                let today = utc_day(now);
                let cat_dec = recorder.price_decimals(venue, &pair.symbol);
                let day = day.get_or_insert_with(|| BookDay::open_or_new(folder, today, state.snapshot.day_step(), cat_dec));
                if today > day.day {
                    day.flush(recorder, &key, folder, last, checked).await;
                    recorder.note_dropped(&key, day.columns.len() as u64);
                    *day = BookDay::open_or_new(folder, today, state.snapshot.day_step(), cat_dec);
                } else if today < day.day {
                    continue;
                }
                let sample_ms = timings.book_sample.as_millis().max(1) as i64;
                let k = now / sample_ms;
                let dropped = day.push(state.snapshot.column(k, day.step), MAX_PENDING_COLUMNS);
                recorder.note_dropped(&key, dropped);
                if !day.failing && day.columns.len() >= timings.max_book_columns_buffer {
                    day.flush(recorder, &key, folder, last, checked).await;
                    if recorder.paused() {
                        return Ok(());
                    }
                }
            }
            frame = socket.next() => {
                let Some(frame) = frame else { return Err(("the stream closed".to_string(), healthy(connected_at))) };
                let Ok(frame) = frame else { return Err(("the stream broke".to_string(), healthy(connected_at))) };
                last_rx = Instant::now();
                let Message::Text(text) = frame else { continue };
                if is_bybit(venue) {
                    if let Some(why) = bybit_error(text.as_str()) {
                        return Err((why, false));
                    }
                }
                let (applied, needs_resync) = apply_book_state(venue, text.as_str(), &mut state);
                if applied {
                    last_book_update = Some(Instant::now());
                    resynced = false;
                    recorder.set_stream_error(&key, "book", None);
                } else if needs_resync {
                    // Unhealthy on purpose: the backoff keeps snapshot requests apart.
                    if resynced {
                        return Err(("the depth snapshot did not close the gap".to_string(), false));
                    }
                    match seed_depth(doh, rest_snapshot_url.as_deref(), &mut state, stop).await {
                        Ok(true) => {
                            last_book_update = Some(Instant::now());
                            resynced = true;
                        }
                        Ok(false) => return Ok(()),
                        Err(()) => return Err(("the depth resync failed".to_string(), false)),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::net::TcpListener;
    use crate::recorder::{Config, KindRetention, RecordKind, Retention};

    fn pair(venue: &str, symbol: &str) -> PairConfig {
        PairConfig {
            venue: venue.into(),
            symbol: symbol.into(),
            kinds: vec![RecordKind::Trades],
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        }
    }

    fn cfg(pairs: Vec<PairConfig>, retention: Retention) -> Config {
        Config { pairs, retention, kind_retention: KindRetention::default() }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muara-rec-eng-{tag}-{}-{}", std::process::id(), TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Decode all raw trades across every block in a day file on disk.
    fn load_raw_trades(folder: &Path, day: i64) -> Vec<RawTrade> {
        let mut all = Vec::new();
        for (h, payload) in read_day_blocks(folder, Kind::Trades, day) {
            all.extend(rawtrades::decode(&payload, h.base_time).unwrap());
        }
        all
    }

    /// Decode all book columns across every block in a day file on disk.
    fn load_book_columns(folder: &Path, day: i64) -> Vec<heat::Column> {
        let mut all = Vec::new();
        for (_, payload) in read_day_blocks(folder, Kind::Book, day) {
            all.extend(heat::decode(&payload).unwrap());
        }
        all
    }

    #[test]
    fn a_binance_agg_trade_is_one_print_with_trade_id_on_the_takers_side() {
        let frame = r#"{"stream":"btcusdt@aggTrade","data":{"e":"aggTrade","a":987654,"p":"100000.5","q":"0.25","T":1765000000123,"m":true}}"#;
        let prints = parse_trades(&pair("binance-perp", "btcusdt"), frame);
        assert_eq!(prints.len(), 1);
        assert_eq!(prints[0].price, 100_000.5);
        assert_eq!(prints[0].qty, 0.25);
        assert_eq!(prints[0].time, 1_765_000_000_123);
        assert!(!prints[0].buy, "m:true is the buyer resting, so the taker sold");
        assert_eq!(prints[0].digits, 1);
        assert_eq!(prints[0].id, "987654");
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
    fn a_bybit_trade_frame_keeps_only_this_market_and_preserves_id() {
        let frame = r#"{"topic":"publicTrade.BTCUSDT","type":"snapshot","data":[{"T":1765000000000,"s":"BTCUSDT","S":"Buy","v":"0.01","p":"100000","i":"uuid-abc-1"},{"T":1765000000001,"s":"ETHUSDT","S":"Sell","v":"1","p":"3000","i":"uuid-2"}]}"#;
        let prints = parse_trades(&pair("bybit-perp", "btcusdt"), frame);
        assert_eq!(prints.len(), 1);
        assert!(prints[0].buy);
        assert_eq!(prints[0].digits, 0);
        assert_eq!(prints[0].id, "uuid-abc-1");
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
        let step = snapshot.day_step();
        let column = snapshot.column(7, step);
        assert_eq!(column.k, 7);
        let mid_price = snapshot.mid();
        let row = (mid_price / step).floor() as i64 - column.base;
        assert_eq!(row, heat::MID as i64);
        assert_eq!(heat::size_of(column.bid).round(), 2.0);
        assert_eq!(heat::size_of(column.q[heat::MID]).round(), 3.0);
    }

    /// A book of `levels` either side of `mid`, both counted in ticks of
    /// `1 / per_unit`: one a tick from the middle, then every `every` ticks.
    fn book_of_ticks(mid: i64, per_unit: f64, levels: i64, every: i64) -> Snapshot {
        let side = |sign: i64| {
            (0..levels).map(|i| ((mid + sign * (1 + i * every)) as f64 / per_unit, 1.0)).collect::<Vec<_>>()
        };
        Snapshot { bids: side(-1), asks: side(1) }
    }

    /// Every level of `book` has a row in a column of `step`.
    fn all_levels_fit(book: &Snapshot, step: f64) -> bool {
        let base = book.column(0, step).base;
        book.bids.iter().chain(&book.asks).all(|(p, _)| (0..heat::ROWS as i64).contains(&((p / step).floor() as i64 - base)))
    }

    #[test]
    fn a_deep_fine_ticked_book_takes_the_step_that_fits_its_reach() {
        // BTC at 44 700, every 0.1 filled, 1000 levels a side: ±100.
        let book = book_of_ticks(447_000, 10.0, 1_000, 1);
        assert_eq!(book.day_step(), 1.0);
        assert!(all_levels_fit(&book, 1.0));
        // Five levels a side reach half a dollar: the tick holds the step up.
        assert_eq!(book_of_ticks(447_000, 10.0, 5, 1).day_step(), 0.1);
    }

    #[test]
    fn a_thin_book_spread_wide_takes_a_wider_step() {
        // 0.5 with a 0.0001 tick, a level every 7 ticks out to ±8 %.
        let mut book = book_of_ticks(5_000, 10_000.0, 58, 7);
        book.bids.push((0.4998, 1.0));
        let step = book.day_step();
        assert_eq!(step, 0.0005);
        assert!(all_levels_fit(&book, step));
        assert!(step * heat::MID as f64 / 0.5 >= 0.08);
    }

    #[test]
    fn one_far_order_counts_as_a_tenth_of_the_mid() {
        let near = |far: f64| Snapshot { bids: vec![(0.4999, 1.0)], asks: vec![(0.5001, 1.0), (far, 1.0)] };
        assert_eq!(near(5.0).day_step(), 0.0005);
        assert_eq!(near(5.0).day_step(), near(0.55).day_step());
    }

    #[test]
    fn the_farthest_level_is_inside_the_window() {
        // Mid 10 000.5, the far ask 127.6 over it: at a step of 1 that is 128 rows up.
        let book = Snapshot { bids: vec![(10_000.4, 1.0)], asks: vec![(10_000.6, 1.0), (10_128.1, 7.0)] };
        let step = book.day_step();
        assert_eq!(step, 2.0);
        let column = book.column(0, step);
        let row = (10_128.1 / step).floor() as i64 - column.base;
        assert!(row < heat::ROWS as i64);
        assert_eq!(heat::size_of(column.q[row as usize]).round(), 7.0);
        assert!(all_levels_fit(&book, step));
    }

    #[test]
    fn a_book_with_no_reach_takes_the_old_step() {
        assert_eq!(Snapshot::default().day_step(), 1.0);
        let lone = Snapshot { bids: vec![(0.5, 1.0)], asks: Vec::new() };
        assert_eq!(lone.day_step(), 10f64.powf(-5.0));
    }

    #[test]
    fn a_day_keeps_the_step_it_began_with() {
        let dir = tmp_dir("first-step");
        let day = utc_day(now_ms());
        let deep = book_of_ticks(447_000, 10.0, 1_000, 1);
        let first = BookDay::open_or_new(&dir, day, deep.day_step(), Some(1));
        assert_eq!(first.step, 1.0);
        write_book_day(&dir, day, first.step, &[deep.column(1, first.step)]);
        let wider = book_of_ticks(447_000, 10.0, 1_000, 10);
        assert_eq!(wider.day_step(), 10.0);
        let again = BookDay::open_or_new(&dir, day, wider.day_step(), Some(1));
        assert_eq!((again.step, again.last_k), (1.0, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_day_begun_with_the_old_narrow_step_keeps_it_and_reads_back() {
        let dir = tmp_dir("old-step");
        let day = utc_day(now_ms());
        let snapshot = Snapshot { bids: vec![(59_999.0, 2.0)], asks: vec![(60_001.0, 3.0)] };
        let old = snapshot.column(10, 1.0);
        let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Book, decimals: 1, base_time: day * DAY, step: 1.0 };
        append_block_sync(&dir, header, &heat::encode(std::slice::from_ref(&old)), &mut HashSet::new()).unwrap();
        let book = BookDay::open_or_new(&dir, day, snapshot.day_step(), Some(1));
        assert_eq!((book.step, book.last_k), (1.0, 10), "not the step a new day would take");
        assert_eq!(load_book_columns(&dir, day), vec![old]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reader_of_the_book_counts_time_in_the_same_samples() {
        assert_eq!(BOOK_SAMPLE.as_millis() as i64, crate::book_history::SAMPLE_MS);
    }

    #[test]
    fn a_bybit_snapshot_then_delta_changes_the_book() {
        let mut state = BookState::default();
        assert_eq!(
            apply_book_state("bybit-perp", r#"{"topic":"orderbook.1000.BTCUSDT","type":"snapshot","data":{"b":[["100","2"]],"a":[["101","3"]]}}"#, &mut state),
            (true, false)
        );
        assert_eq!(state.snapshot.bids, vec![(100.0, 2.0)]);
        assert_eq!(
            apply_book_state("bybit-perp", r#"{"topic":"orderbook.1000.BTCUSDT","type":"delta","data":{"b":[["100","0"]],"a":[["101","1"]]}}"#, &mut state),
            (true, false)
        );
        assert!(state.snapshot.bids.is_empty(), "a zero size leaves the book");
        assert_eq!(state.snapshot.asks, vec![(101.0, 1.0)]);
        assert_eq!(
            apply_book_state("bybit-perp", r#"{"topic":"orderbook.1000.BTCUSDT","type":"snapshot","data":{"b":[],"a":[["102","4"]]}}"#, &mut state),
            (true, false)
        );
        assert_eq!(state.snapshot.asks, vec![(102.0, 4.0)]);
    }

    #[test]
    fn a_binance_depth_fixture_populates_levels_and_writes_a_book_column() {
        // Futures REST snapshot + depthUpdate diff stream using b/a keys.
        let mut state = BookState::default();
        assert!(state.apply_binance_rest_snapshot(
            r#"{"lastUpdateId":100,"bids":[["99990.0","4.0"],["99980.0","2.5"]],"asks":[["100010.0","3.0"],["100020.0","1.5"]]}"#
        ));
        let (applied, resync) = apply_book_state(
            "binance-perp",
            r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1765000000100,"s":"BTCUSDT","U":101,"u":102,"pu":100,"b":[["99990.0","5.5"],["99980.0","0"]],"a":[["100010.0","3.5"]]}}"#,
            &mut state,
        );
        assert!(applied && !resync);
        assert_eq!(state.snapshot.bids, vec![(99_990.0, 5.5)]);
        assert_eq!(state.snapshot.asks, vec![(100_010.0, 3.5), (100_020.0, 1.5)]);

        let step = state.snapshot.day_step();
        let col = state.snapshot.column(42, step);
        let dir = tmp_dir("binance-book");
        let mut checked = HashSet::new();
        let payload = heat::encode(&[col.clone()]);
        let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Book, decimals: 1, base_time: 10 * DAY, step };
        append_block_sync(&dir, header, &payload, &mut checked).unwrap();
        let back = load_book_columns(&dir, 10);
        assert_eq!(back, vec![col]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn appended_raw_trade_blocks_round_trip_and_survive_crash_truncated_tail() {
        let dir = tmp_dir("raw-crash");
        let day = 20_000;
        let base = day * DAY;
        let b1 = vec![
            RawTrade { time: base + 100, price: 67_123.45, qty: 0.25, buy: true, id: "1001".into(), aggregated: false },
            RawTrade { time: base + 105, price: 67_123.5, qty: 1.5, buy: false, id: "1002".into(), aggregated: false },
        ];
        let b2 = vec![
            RawTrade { time: base + 200, price: 67_124.0, qty: 0.001, buy: true, id: "bybit-uuid-9".into(), aggregated: false },
        ];
        let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Trades, decimals: 2, base_time: base, step: 0.0 };
        let mut checked = HashSet::new();
        append_block_sync(&dir, header, &rawtrades::encode(&b1, base).unwrap(), &mut checked).unwrap();
        append_block_sync(&dir, header, &rawtrades::encode(&b2, base).unwrap(), &mut checked).unwrap();

        let back = load_raw_trades(&dir, day);
        let expected: Vec<RawTrade> = b1.iter().chain(b2.iter()).cloned().collect();
        assert_eq!(back, expected);

        // Simulate a mid-write crash by appending garbage partial gzip bytes to the file.
        let path = day_file_path(&dir, Kind::Trades, day);
        let mut corrupt = OpenOptions::new().append(true).open(&path).unwrap();
        corrupt.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0xde, 0xad]).unwrap();
        drop(corrupt);

        // Salvaging recovers both earlier complete blocks intact, and a subsequent append succeeds.
        let mut fresh_checked = HashSet::new();
        let b3 = vec![RawTrade { time: base + 300, price: 67_125.0, qty: 2.0, buy: false, id: "1003".into(), aggregated: false }];
        append_block_sync(&dir, header, &rawtrades::encode(&b3, base).unwrap(), &mut fresh_checked).unwrap();
        let recovered = load_raw_trades(&dir, day);
        let all_expected: Vec<RawTrade> = expected.into_iter().chain(b3).collect();
        assert_eq!(recovered, all_expected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pair_whose_venue_has_no_stream_records_no_trades() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tmp_dir("spawn");
        let recorder = Recorder::load(&dir, u64::MAX);
        let spawned = rt.block_on(spawn(Arc::clone(&recorder), pair("kucoin-spot", "BTC-USDT")));
        assert!(spawned.is_none(), "no DoH, no stream");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Spawn a local WS server that tracks currently open connections and runs `handler`
    /// on each accepted WebSocket.
    async fn fake_ws<F, Fut>(handler: F) -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>)
    where
        F: Fn(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, usize) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let active = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let (active_c, total_c) = (Arc::clone(&active), Arc::clone(&total));
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let conn_no = total_c.fetch_add(1, Ordering::SeqCst);
                let active_inner = Arc::clone(&active_c);
                let handler = Arc::clone(&handler);
                active_inner.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    if let Ok(ws) = tokio_tungstenite::accept_async(sock).await {
                        handler(ws, conn_no).await;
                    }
                    active_inner.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (url, active, total)
    }

    /// How a fake snapshot server answers its n-th request (from 0).
    #[derive(Clone, Copy)]
    enum Depth {
        /// A snapshot at `lastUpdateId` 1.
        Ok,
        Fail,
        Hang,
    }

    /// A local stand-in for Binance's `GET /depth`, counting its requests.
    async fn fake_depth(answer: impl Fn(usize) -> Depth + Send + Sync + 'static) -> (String, Arc<AtomicUsize>) {
        use axum::http::StatusCode;
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        let answer = Arc::new(answer);
        let app = axum::Router::new().route(
            "/depth",
            axum::routing::get(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                let answer = Arc::clone(&answer);
                async move {
                    match answer(n) {
                        Depth::Ok => (StatusCode::OK, r#"{"lastUpdateId":1,"bids":[["100000","1.0"]],"asks":[["100001","1.0"]]}"#),
                        Depth::Fail => (StatusCode::INTERNAL_SERVER_ERROR, ""),
                        Depth::Hang => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            (StatusCode::INTERNAL_SERVER_ERROR, "")
                        }
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/depth", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, requests)
    }

    /// A spot `depthUpdate` for the ids `first..=last`.
    fn diff(first: u64, last: u64) -> Message {
        Message::text(format!(r#"{{"e":"depthUpdate","U":{first},"u":{last},"b":[["100000","2.0"]],"a":[["100001","3.0"]]}}"#))
    }

    fn book_pair() -> PairConfig {
        PairConfig { kinds: vec![RecordKind::Book], ..pair("binance-spot", "BTCUSDT") }
    }

    async fn book_recorder(dir: &Path, book_url: String, depth_url: String, flush_every: Duration) -> Arc<Recorder> {
        let recorder = Recorder::load(dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            book_url: Some(book_url),
            binance_depth_rest_url: Some(depth_url),
            flush_every,
            book_stale: Duration::from_secs(5),
            ..TestHooks::default()
        });
        recorder.save(cfg(vec![book_pair()], Retention::OneWeek)).await.unwrap();
        recorder
    }

    #[tokio::test]
    async fn a_binance_book_without_its_snapshot_reconnects_and_samples_nothing() {
        let dir = tmp_dir("no-snapshot");
        let (book_url, _, connections) = fake_ws(|mut ws, _| async move {
            for i in 2..200 {
                if ws.send(diff(i, i)).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let (depth_url, _) = fake_depth(|_| Depth::Fail).await;
        let recorder = book_recorder(&dir, book_url, depth_url, Duration::from_millis(60)).await;

        tokio::time::sleep(Duration::from_millis(400)).await;
        recorder.stop_all().await;
        assert!(connections.load(Ordering::SeqCst) >= 2, "it dials again");
        let columns = load_book_columns(&recorder.folder_path(&book_pair()), utc_day(now_ms()));
        assert!(columns.is_empty(), "diffs without a snapshot are no book: {}", columns.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_failed_resync_backs_off_instead_of_asking_again_for_every_diff() {
        let dir = tmp_dir("resync-fail");
        // Every diff is far past the snapshot: a gap.
        let (book_url, _, _) = fake_ws(|mut ws, _| async move {
            for i in 0..100u64 {
                if ws.send(diff(1_000 + i * 10, 1_001 + i * 10)).await.is_err() {
                    break;
                }
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let (depth_url, requests) = fake_depth(|n| if n == 0 { Depth::Ok } else { Depth::Fail }).await;
        let recorder = book_recorder(&dir, book_url, depth_url, Duration::from_millis(60)).await;

        tokio::time::sleep(Duration::from_millis(600)).await;
        recorder.stop_all().await;
        let asked = requests.load(Ordering::SeqCst);
        assert!((2..=12).contains(&asked), "{asked} snapshot requests in 600 ms");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_stop_during_a_slow_resync_still_writes_the_buffered_columns() {
        let dir = tmp_dir("slow-resync");
        let (book_url, _, _) = fake_ws(|mut ws, _| async move {
            let _ = ws.send(diff(2, 2)).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = ws.send(diff(900, 901)).await;
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let (depth_url, requests) = fake_depth(|n| if n == 0 { Depth::Ok } else { Depth::Hang }).await;
        let recorder = book_recorder(&dir, book_url, depth_url, Duration::from_secs(60)).await;

        for _ in 0..80 {
            if requests.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(requests.load(Ordering::SeqCst), 2, "the resync is waiting");
        let folder = recorder.folder_path(&book_pair());
        // The flush tick that fires as the stream opens may have written a first column.
        let written = load_book_columns(&folder, utc_day(now_ms())).len();
        tokio::time::timeout(Duration::from_secs(3), recorder.stop_all()).await.expect("a stop does not wait for the snapshot");
        let after = load_book_columns(&folder, utc_day(now_ms())).len();
        assert!(after > written, "the columns held in memory are written: {written} then {after}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deep_book_keeps_the_best_thousand_levels_of_each_side() {
        let rows = |prices: std::ops::RangeInclusive<u32>| prices.map(|p| format!(r#"["{p}","1"]"#)).collect::<Vec<_>>().join(",");
        let mut state = BookState::default();
        assert!(state.apply_binance_rest_snapshot(&format!(r#"{{"lastUpdateId":1,"bids":[{}],"asks":[{}]}}"#, rows(1..=1_500), rows(2_001..=3_500))));
        let Snapshot { bids, asks } = &state.snapshot;
        assert_eq!((bids.len(), bids[0].0, bids[999].0), (1_000, 1_500.0, 501.0));
        assert_eq!((asks.len(), asks[0].0, asks[999].0), (1_000, 2_001.0, 3_000.0));
        assert_eq!(state.snapshot.mid(), 1_750.5);
    }

    #[test]
    fn a_binance_spot_print_is_one_trade_with_its_own_id_and_futures_are_marked_aggregated() {
        let spot = r#"{"stream":"btcusdt@trade","data":{"e":"trade","t":12345,"p":"100000.5","q":"0.25","T":1765000000123,"m":false}}"#;
        let prints = parse_trades(&pair("binance-spot", "btcusdt"), spot);
        assert_eq!(prints.len(), 1);
        assert_eq!((prints[0].id.as_str(), prints[0].aggregated, prints[0].buy), ("12345", false, true));
        let agg = r#"{"e":"aggTrade","a":7,"p":"1","q":"1","T":1,"m":false}"#;
        assert!(parse_trades(&pair("binance-spot", "btcusdt"), agg).is_empty(), "spot records prints, not aggregates");
        assert!(parse_trades(&pair("binance-perp", "btcusdt"), agg)[0].aggregated);
        assert!(trade_endpoint("binance", false, "BTCUSDT").0.ends_with("?streams=btcusdt@trade"));
        assert!(trade_endpoint("binance", true, "BTCUSDT").0.ends_with("?streams=btcusdt@aggTrade"));
    }

    #[test]
    fn a_write_that_fails_halfway_leaves_no_partial_member_behind() {
        let dir = tmp_dir("partial");
        let day = 20_000;
        let base = day * DAY;
        let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Trades, decimals: 0, base_time: base, step: 0.0 };
        let print = |id: &str| RawTrade { time: base + 1, price: 1.0, qty: 1.0, buy: true, id: id.into(), aggregated: false };
        let block = |id: &str| rawtrades::encode(&[print(id)], base).unwrap();
        let mut checked = HashSet::new();
        append_block_sync(&dir, header, &block("1"), &mut checked).unwrap();
        let path = day_file_path(&dir, Kind::Trades, day);
        let before = std::fs::metadata(&path).unwrap().len();

        // The disk fills up after a few bytes of the member are down.
        let failed = append_member(&path, |file| {
            file.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0x00])?;
            Err(std::io::Error::other("injected: disk full"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), before, "cut back to where it was");

        append_block_sync(&dir, header, &block("2"), &mut checked).unwrap();
        let ids: Vec<String> = load_raw_trades(&dir, day).into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["1", "2"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_v1_day_file_is_moved_aside_before_the_first_framed_block() {
        let dir = tmp_dir("v1-v2");
        let day = 20_000;
        let base = day * DAY;
        let path = day_file_path(&dir, Kind::Trades, day);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let v1 = Header { version: recfile::VERSION, kind: Kind::Trades, decimals: 1, base_time: base, step: 0.0 };
        let gzip = |bytes: &[u8]| {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        let old = gzip(&recfile::pack(v1, b"minute rows"));
        std::fs::write(&path, &old).unwrap();

        let header = Header { version: recfile::VERSION_FRAMED, ..v1 };
        let new = vec![RawTrade { time: base + 5, price: 2.0, qty: 1.0, buy: false, id: "9".into(), aggregated: true }];
        append_block_sync(&dir, header, &rawtrades::encode(&new, base).unwrap(), &mut HashSet::new()).unwrap();

        // Read the day file whole, as the browser does.
        let mut whole = Vec::new();
        flate2::read::MultiGzDecoder::new(File::open(&path).unwrap()).read_to_end(&mut whole).unwrap();
        let blocks = recfile::unpack_blocks(&whole).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0.version, recfile::VERSION_FRAMED);
        assert_eq!(rawtrades::decode(blocks[0].1, base).unwrap(), new);
        let aside = path.with_file_name(format!("{}.v1.tdc.gz", day_name(day)));
        assert_eq!(std::fs::read(aside).unwrap(), old, "the old day is kept untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_open_order_is_written_when_the_stream_stops() {
        let dir = tmp_dir("open-order");
        let (trade_url, _, _) = fake_ws(|mut ws, _| async move {
            let now = now_ms();
            // A lot-sized print, then one large order that nothing closes.
            for (id, qty, at) in [(1, "0.001", now - 2_000), (2, "5", now - 1_000)] {
                let frame = format!(r#"{{"e":"aggTrade","a":{id},"p":"100000","q":"{qty}","T":{at},"m":false}}"#);
                let _ = ws.send(Message::text(frame)).await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks { trade_url: Some(trade_url), ..TestHooks::default() });
        let p = PairConfig { kinds: vec![RecordKind::Orders], ..pair("binance-perp", "BTCUSDT") };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        recorder.stop_all().await;

        let mut written = Vec::new();
        for day in [utc_day(now_ms()) - 1, utc_day(now_ms())] {
            for (h, payload) in read_day_blocks(&recorder.folder_path(&p), Kind::Orders, day) {
                written.extend(orders::decode(&payload, u32::from(h.decimals), h.base_time).unwrap());
            }
        }
        assert_eq!(written.iter().map(|o| o.qty).collect::<Vec<_>>(), [5.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prints_that_cannot_be_written_are_capped_and_counted() {
        let dir = tmp_dir("dropped");
        let (trade_url, _, _) = fake_ws(|mut ws, _| async move {
            let now = now_ms();
            for id in 0..100 {
                let frame = format!(r#"{{"e":"aggTrade","a":{id},"p":"100","q":"1","T":{now},"m":false}}"#);
                let _ = ws.send(Message::text(frame)).await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            max_raw_trades_buffer: 5,
            max_pending_trades: 20,
            flush_every: Duration::from_secs(60),
            ..TestHooks::default()
        });
        let p = pair("binance-perp", "BTCUSDT");
        // A file where the kind's folder goes: every write fails.
        let folder = recorder.folder_path(&p);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("trades"), b"in the way").unwrap();
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let dropped = recorder.status(None).await["pairs"][0]["dropped"].as_u64().unwrap();
        assert!((80..100).contains(&dropped), "{dropped} of 100 dropped with room for 20");
        recorder.stop_all().await;
        assert_eq!(recorder.dropped(&p.key()), 100, "what was still held at the stop is lost too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_book_day_resumes_from_the_last_column_on_disk() {
        let dir = tmp_dir("resume");
        let day = 20_000;
        let mut checked = HashSet::new();
        for k in [5, 9] {
            let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Book, decimals: 3, base_time: day * DAY, step: 0.5 };
            let column = heat::Column { k, base: 0, q: vec![0; heat::ROWS], bid: 0 };
            append_block_sync(&dir, header, &heat::encode(&[column]), &mut checked).unwrap();
        }
        let book = BookDay::open_or_new(&dir, day, 1.0, None);
        assert_eq!((book.step, book.decimals, book.last_k), (0.5, 3, 9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unticking_a_pair_stops_both_trade_and_book_streams() {
        let dir = tmp_dir("untick");
        let (trade_url, trade_active, _) = fake_ws(|mut ws, _| async move {
            let now = now_ms();
            let frame = format!(r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":1,"p":"100000.0","q":"0.1","T":{now},"m":false}}}}"#);
            let _ = ws.send(Message::text(frame)).await;
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let (book_url, book_active, _) = fake_ws(|mut ws, _| async move {
            let frame = r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","U":1,"u":2,"b":[["100000","2.0"]],"a":[["100001","3.0"]]}}"#;
            let _ = ws.send(Message::text(frame)).await;
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        let (depth_url, _) = fake_depth(|_| Depth::Ok).await;
        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            book_url: Some(book_url),
            binance_depth_rest_url: Some(depth_url),
            ..TestHooks::default()
        });

        let p = PairConfig {
            venue: "binance-perp".into(),
            symbol: "BTCUSDT".into(),
            kinds: vec![RecordKind::Trades, RecordKind::Book],
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        for _ in 0..40 {
            if trade_active.load(Ordering::SeqCst) == 1 && book_active.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(trade_active.load(Ordering::SeqCst), 1, "trade stream connected");
        assert_eq!(book_active.load(Ordering::SeqCst), 1, "book stream connected");
        tokio::time::sleep(Duration::from_millis(120)).await;

        // Untick the pair — BOTH streams must flush and disconnect.
        let unticked = PairConfig { kinds: vec![], ..p.clone() };
        recorder.save(cfg(vec![unticked], Retention::OneWeek)).await.unwrap();

        for _ in 0..40 {
            if trade_active.load(Ordering::SeqCst) == 0 && book_active.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(trade_active.load(Ordering::SeqCst), 0, "trade stream must stop when unticked");
        assert_eq!(book_active.load(Ordering::SeqCst), 0, "book stream must stop when unticked");

        let today = utc_day(now_ms());
        assert!(!load_raw_trades(&recorder.folder_path(&p), today).is_empty(), "raw trades flushed on stop");
        assert!(!load_book_columns(&recorder.folder_path(&p), today).is_empty(), "book column flushed on stop");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_simulated_reconnect_keeps_earlier_data_of_the_day() {
        let dir = tmp_dir("reconnect");
        let today = utc_day(now_ms());
        let t1 = today * DAY + 60_000;
        let t2 = today * DAY + 2 * 60_000;
        let (trade_url, _, total_conns) = fake_ws(move |mut ws, conn_no| async move {
            if conn_no == 0 {
                let frame = format!(r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":10,"p":"50000.0","q":"0.5","T":{t1},"m":false}}}}"#);
                let _ = ws.send(Message::text(frame)).await;
                let _ = ws.close(None).await;
            } else {
                let frame = format!(r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":11,"p":"50001.0","q":"0.75","T":{t2},"m":true}}}}"#);
                let _ = ws.send(Message::text(frame)).await;
                while let Some(Ok(_)) = ws.next().await {}
            }
        })
        .await;

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            ..TestHooks::default()
        });
        let p = pair("binance-perp", "BTCUSDT");
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        for _ in 0..60 {
            if total_conns.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(total_conns.load(Ordering::SeqCst) >= 2, "stream reconnected");
        tokio::time::sleep(Duration::from_millis(120)).await;
        recorder.stop_all().await;

        let trades = load_raw_trades(&recorder.folder_path(&p), today);
        let ids: Vec<&str> = trades.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["10", "11"], "both pre-reconnect and post-reconnect raw prints are preserved");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_late_print_from_yesterday_does_not_truncate_yesterday() {
        let dir = tmp_dir("late");
        let today = utc_day(now_ms());
        let yesterday = today - 1;
        let p = pair("binance-perp", "BTCUSDT");
        let folder = dir.join("rec").join(p.folder());

        // Seed yesterday's file with an existing raw trade block.
        let seed_trade = RawTrade { time: yesterday * DAY + 10 * 60_000, price: 50_000.0, qty: 1.0, buy: true, id: "500".into(), aggregated: false };
        let header = Header { version: recfile::VERSION_FRAMED, kind: Kind::Trades, decimals: 1, base_time: yesterday * DAY, step: 0.0 };
        append_block_sync(&folder, header, &rawtrades::encode(&[seed_trade.clone()], yesterday * DAY).unwrap(), &mut HashSet::new()).unwrap();

        let t_late = yesterday * DAY + 20 * 60_000;
        let t_today = today * DAY + 5 * 60_000;
        let (trade_url, _, _) = fake_ws(move |mut ws, _| async move {
            let f1 = format!(r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":501,"p":"50000.0","q":"0.25","T":{t_late},"m":false}}}}"#);
            let f2 = format!(r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":600,"p":"50100.0","q":"0.5","T":{t_today},"m":false}}}}"#);
            let _ = ws.send(Message::text(f1)).await;
            let _ = ws.send(Message::text(f2)).await;
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            ..TestHooks::default()
        });
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        recorder.stop_all().await;

        let y_trades = load_raw_trades(&folder, yesterday);
        let y_ids: Vec<&str> = y_trades.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(y_ids, vec!["500", "501"], "yesterday keeps trade 500 AND appends late trade 501");

        let t_trades = load_raw_trades(&folder, today);
        let t_ids: Vec<&str> = t_trades.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(t_ids, vec!["600"], "today was not rolled backwards");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_stale_book_is_not_sampled_as_live() {
        let dir = tmp_dir("stale");
        let (book_url, _, _) = fake_ws(|mut ws, _| async move {
            let frame = r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","U":1,"u":2,"b":[["100000","2.0"]],"a":[["100001","3.0"]]}}"#;
            let _ = ws.send(Message::text(frame)).await;
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        let (depth_url, _) = fake_depth(|_| Depth::Ok).await;
        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            book_sample: Duration::from_millis(40),
            book_stale: Duration::from_millis(180),
            flush_every: Duration::from_millis(80),
            read_timeout: Duration::from_secs(5),
            book_url: Some(book_url),
            binance_depth_rest_url: Some(depth_url),
            ..TestHooks::default()
        });
        let p = PairConfig {
            venue: "binance-perp".into(),
            symbol: "BTCUSDT".into(),
            kinds: vec![RecordKind::Book],
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        tokio::time::sleep(Duration::from_millis(260)).await;
        let today = utc_day(now_ms());
        let count_after_stale = load_book_columns(&recorder.folder_path(&p), today).len();
        assert!(count_after_stale >= 1, "at least one fresh column was written before going stale");

        tokio::time::sleep(Duration::from_millis(260)).await;
        recorder.stop_all().await;
        let count_later = load_book_columns(&recorder.folder_path(&p), today).len();
        assert_eq!(count_later, count_after_stale, "frozen book must not be sampled while stale");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cap_reached_mid_stream_stops_writing_within_one_flush() {
        let dir = tmp_dir("cap-mid");
        let today = utc_day(now_ms());
        let (trade_url, _, _) = fake_ws(move |mut ws, _| async move {
            for i in 0..200u64 {
                let ts = today * DAY + (i as i64) * 100;
                let frame = format!(
                    r#"{{"stream":"btcusdt@aggTrade","data":{{"e":"aggTrade","a":{i},"p":"100000.{m}","q":"0.{q}","T":{ts},"m":false}}}}"#,
                    m = i % 10,
                    q = (i % 9) + 1
                );
                if ws.send(Message::text(frame)).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        // Tiny cap: one flush of 10 raw trades (~100 bytes gzipped) crosses the 80-byte cap.
        let recorder = Recorder::load(&dir, 80);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            flush_every: Duration::from_millis(50),
            max_raw_trades_buffer: 10,
            ..TestHooks::default()
        });
        let p = pair("binance-perp", "BTCUSDT");
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        for _ in 0..40 {
            if recorder.paused() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(recorder.paused(), "recorder must pause immediately when cap is crossed mid-stream");
        let size_when_paused = std::fs::metadata(day_file_path(&recorder.folder_path(&p), Kind::Trades, today)).unwrap().len();

        // Wait while the upstream keeps trying to send; disk file must NOT grow further.
        tokio::time::sleep(Duration::from_millis(250)).await;
        recorder.stop_all().await;
        let size_later = std::fs::metadata(day_file_path(&recorder.folder_path(&p), Kind::Trades, today)).unwrap().len();
        assert_eq!(size_later, size_when_paused, "no further bytes written after cap paused mid-stream");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn free_space_floor_pauses_recording_even_when_under_cap() {
        let dir = tmp_dir("free-floor");
        let recorder = Recorder::load(&dir, 64 * 1024 * 1024);
        recorder.set_free_floor(1_000_000);
        recorder.set_free_override(Some(500_000));
        assert!(recorder.paused(), "free disk below floor must pause recording");
        recorder.set_free_override(Some(1_100_000));
        assert!(recorder.paused(), "hysteresis keeps paused until 25% above floor");
        recorder.set_free_override(Some(1_300_000));
        assert!(!recorder.paused(), "resumes once free space recovers past hysteresis");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn price_decimals_are_loaded_from_catalogue_wire_json() {
        let dir = tmp_dir("cat-dec");
        let recorder = Recorder::load(&dir, u64::MAX);
        let wire = br#"{"markets":{"binance-perp":[["BTCUSDT","BTC","USDT",1,1e9,100000.0],["PEPEUSDT","PEPE","USDT",7,1e8,0.00001]]}}"#;
        recorder.load_decimals_from_wire(wire);
        assert_eq!(recorder.price_decimals("binance-perp", "btcusdt"), Some(1));
        assert_eq!(recorder.price_decimals("binance-perp", "PEPEUSDT"), Some(7));
        assert_eq!(recorder.price_decimals("bybit-perp", "BTCUSDT"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn saved_config_does_not_record_when_admin_password_is_unset() {
        let dir = tmp_dir("nopass");
        let (trade_url, _, total_conns) = fake_ws(|mut ws, _| async move {
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        let p = pair("binance-perp", "BTCUSDT");
        std::fs::create_dir_all(dir.join("rec")).unwrap();
        let config = cfg(vec![p], Retention::OneWeek);
        std::fs::write(dir.join("rec/config.json"), serde_json::to_vec(&config).unwrap()).unwrap();

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            ..TestHooks::default()
        });
        recorder.start_saved(false).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(total_conns.load(Ordering::SeqCst), 0, "no stream may start when admin password is unset");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bybit_refused_subscription_sets_error_in_status_and_reconnects_with_backoff() {
        let dir = tmp_dir("bybit-refused");
        let (book_url, _, total_conns) = fake_ws(|mut ws, _| async move {
            // Wait for Bybit subscribe frame, then answer with success:false and keep socket open.
            if let Some(Ok(_)) = ws.next().await {
                let _ = ws
                    .send(Message::text(r#"{"success":false,"ret_msg":"handler not found,topic:orderbook.1000.NOPEUSDT","op":"subscribe"}"#))
                    .await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            book_url: Some(book_url),
            backoff_initial: Duration::from_millis(25),
            book_stale: Duration::from_secs(5),
            ..TestHooks::default()
        });
        let p = PairConfig {
            venue: "binance-perp".into(),
            symbol: "NOPEUSDT".into(),
            kinds: vec![RecordKind::Book],
            book_venue: Some("bybit-spot".into()),
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        for _ in 0..40 {
            if total_conns.load(Ordering::SeqCst) >= 2 && recorder.stream_error(&p.key()).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let status = recorder.status(None).await;
        let err = status["pairs"][0]["error"].as_str().unwrap_or("");
        assert!(err.contains("handler not found"), "expected refused error in status, got: {status}");
        assert!(total_conns.load(Ordering::SeqCst) >= 2, "must reconnect after refused subscription");
        recorder.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bybit_refused_trade_subscription_sets_error_in_status_and_reconnects_with_backoff() {
        let dir = tmp_dir("bybit-trade-refused");
        let (trade_url, _, total_conns) = fake_ws(|mut ws, _| async move {
            // Wait for Bybit publicTrade subscribe frame, then answer with success:false and keep socket open.
            if let Some(Ok(Message::Text(sub))) = ws.next().await {
                assert!(sub.contains("publicTrade.NOPEUSDT"), "unexpected subscribe frame: {sub}");
                let _ = ws
                    .send(Message::text(r#"{"success":false,"ret_msg":"handler not found,topic:publicTrade.NOPEUSDT","op":"subscribe"}"#))
                    .await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            trade_url: Some(trade_url),
            backoff_initial: Duration::from_millis(25),
            ..TestHooks::default()
        });
        let p = PairConfig {
            venue: "bybit-perp".into(),
            symbol: "NOPEUSDT".into(),
            kinds: vec![RecordKind::Trades],
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        for _ in 0..40 {
            if total_conns.load(Ordering::SeqCst) >= 2 && recorder.stream_error(&p.key()).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let status = recorder.status(None).await;
        let err = status["pairs"][0]["error"].as_str().unwrap_or("");
        assert!(err.contains("handler not found"), "expected refused trade error in status, got: {status}");
        assert!(total_conns.load(Ordering::SeqCst) >= 2, "must reconnect trade stream after refused subscription");
        recorder.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn silent_book_with_pongs_reconnects_after_stale_multiple() {
        let dir = tmp_dir("book-pongs-only");
        let (book_url, _, total_conns) = fake_ws(|mut ws, _| async move {
            // Answer subscribe with success:true, then send periodic pongs but NO book updates.
            if let Some(Ok(_)) = ws.next().await {
                let _ = ws.send(Message::text(r#"{"success":true,"op":"subscribe"}"#)).await;
            }
            for _ in 0..30 {
                if ws.send(Message::text(r#"{"success":true,"ret_msg":"pong","op":"ping"}"#)).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await;

        let recorder = Recorder::load(&dir, u64::MAX);
        recorder.set_doh(Doh::new().unwrap());
        recorder.set_test_hooks(TestHooks {
            book_url: Some(book_url),
            book_sample: Duration::from_millis(20),
            book_stale: Duration::from_millis(50),
            read_timeout: Duration::from_secs(10),
            backoff_initial: Duration::from_millis(20),
            ..TestHooks::default()
        });
        let p = PairConfig {
            venue: "bybit-spot".into(),
            symbol: "BTCUSDT".into(),
            kinds: vec![RecordKind::Book],
            book_venue: None,
            floor: 10_000.0,
            retention: None,
            kind_retention: KindRetention::default(),
        };
        recorder.save(cfg(vec![p.clone()], Retention::OneWeek)).await.unwrap();

        // 4 * 50ms = 200ms per connection; wait up to 800ms for reconnect + status error.
        for _ in 0..32 {
            if total_conns.load(Ordering::SeqCst) >= 2 && recorder.stream_error(&p.key()).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(total_conns.load(Ordering::SeqCst) >= 2, "must reconnect when no book updates arrive despite pongs");
        let status = recorder.status(None).await;
        let err = status["pairs"][0]["error"].as_str().unwrap_or("");
        assert!(err.contains("no book updates"), "expected stale book error in status, got: {status}");
        recorder.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn book_state_levels_stays_capped_per_side_keeping_best_levels() {
        let mut state = BookState::default();
        let rows = |prices: std::ops::RangeInclusive<u32>| {
            prices.map(|p| format!(r#"["{p}","1.0"]"#)).collect::<Vec<_>>().join(",")
        };
        let frame = format!(
            r#"{{"lastUpdateId":1,"bids":[{}],"asks":[{}]}}"#,
            rows(1..=6_500),
            rows(10_001..=16_500),
        );
        assert!(state.apply_binance_rest_snapshot(&frame));
        let bid_count = state.levels.range(..0).count();
        let ask_count = state.levels.range(1..).count();
        assert_eq!(bid_count, MAX_BOOK_STATE_LEVELS, "bids must be capped at {MAX_BOOK_STATE_LEVELS}");
        assert_eq!(ask_count, MAX_BOOK_STATE_LEVELS, "asks must be capped at {MAX_BOOK_STATE_LEVELS}");
        // Best bids are 6500 down to 1501; worst kept bid is 1501.
        let best_bid = -(*state.levels.range(..0).next().unwrap().0 as f64) / BookState::SCALE;
        let worst_bid = -(*state.levels.range(..0).next_back().unwrap().0 as f64) / BookState::SCALE;
        assert_eq!((best_bid, worst_bid), (6_500.0, 1_501.0));
        // Best asks are 10001 up to 15000; worst kept ask is 15000.
        let best_ask = (*state.levels.range(1..).next().unwrap().0 as f64) / BookState::SCALE;
        let worst_ask = (*state.levels.range(1..).next_back().unwrap().0 as f64) / BookState::SCALE;
        assert_eq!((best_ask, worst_ask), (10_001.0, 15_000.0));
    }

    #[test]
    fn digits_trims_trailing_zeros_from_padded_spot_prices() {
        assert_eq!(digits("67000.01000000"), 2);
        assert_eq!(digits("67000.00000000"), 0);
        assert_eq!(digits("100000.5"), 1);
        assert_eq!(digits("0.00012300"), 6);
        assert_eq!(digits("100000"), 0);

        // Binance spot @trade frame with 8-digit zero-padded price stores 2 decimals, not 8.
        let spot = r#"{"stream":"btcusdt@trade","data":{"e":"trade","t":1,"p":"67000.01000000","q":"0.1","T":1765000000123,"m":false}}"#;
        let prints = parse_trades(&pair("binance-spot", "btcusdt"), spot);
        assert_eq!(prints[0].digits, 2);

        // Catalogue decimals are preserved when a print has fewer significant digits.
        let mut day = TradeDay::new(20_000, 10_000.0, Some(2));
        let round_spot = r#"{"stream":"btcusdt@trade","data":{"e":"trade","t":2,"p":"67000.00000000","q":"0.1","T":1765000000124,"m":false}}"#;
        let round_prints = parse_trades(&pair("binance-spot", "btcusdt"), round_spot);
        assert_eq!(round_prints[0].digits, 0);
        day.push(&round_prints[0], true, false, 100);
        assert_eq!(day.decimals, 2);
    }

    #[tokio::test]
    async fn orders_encode_error_counts_dropped_and_clears_buffer() {
        let dir = tmp_dir("orders-enc-err");
        let recorder = Recorder::load(&dir, u64::MAX);
        let p = PairConfig { kinds: vec![RecordKind::Orders], ..pair("binance-perp", "BTCUSDT") };
        let key = p.key();
        let folder = recorder.folder_path(&p);
        let day_no = 20_000;
        let mut day = TradeDay::new(day_no, 0.0, Some(2));
        // Order with timestamp BEFORE day_no * DAY causes orders::encode to return Err(NotAscending).
        day.orders.push(Trade { time: day_no * DAY - 500, price: 67_000.0, qty: 1.0, buy: true, trades: 1 });
        day.orders.push(Trade { time: day_no * DAY + 100, price: 67_001.0, qty: 2.0, buy: false, trades: 2 });
        let last = AtomicI64::new(0);
        let checked = Arc::new(std::sync::Mutex::new(HashSet::new()));

        day.flush(&recorder, &key, &folder, &last, false, true, &checked).await;
        assert!(day.orders.is_empty(), "orders must be cleared after encode error, not stuck in memory");
        assert_eq!(recorder.dropped(&key), 2, "both failed-to-encode orders must be counted as dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn data_cleared_on_pause_is_counted_via_note_dropped() {
        let dir = tmp_dir("pause-drop");
        let recorder = Recorder::load(&dir, 64 * 1024 * 1024);
        // Trigger pause via free space floor.
        recorder.set_free_floor(1_000_000);
        recorder.set_free_override(Some(100));
        assert!(recorder.paused());

        let p = PairConfig { kinds: vec![RecordKind::Book, RecordKind::Trades, RecordKind::Orders], ..pair("binance-perp", "BTCUSDT") };
        let key = p.key();
        let folder = recorder.folder_path(&p);
        let last = AtomicI64::new(0);
        let checked = Arc::new(std::sync::Mutex::new(HashSet::new()));

        // BookDay::flush while paused drops & counts buffered columns.
        let mut bday = BookDay {
            day: 20_000,
            step: 1.0,
            decimals: 1,
            last_k: 0,
            columns: vec![
                heat::Column { k: 1, base: 0, q: vec![0; heat::ROWS], bid: 0 },
                heat::Column { k: 2, base: 0, q: vec![0; heat::ROWS], bid: 0 },
            ],
            failing: false,
        };
        bday.flush(&recorder, &key, &folder, &last, &checked).await;
        assert!(bday.columns.is_empty());
        assert_eq!(recorder.dropped(&key), 2);

        // TradeDay::flush while paused drops & counts buffered raw_trades + orders.
        let mut tday = TradeDay::new(20_000, 0.0, Some(1));
        tday.raw_trades.push(RawTrade { time: 20_000 * DAY + 1, price: 100.0, qty: 1.0, buy: true, id: "1".into(), aggregated: false });
        tday.raw_trades.push(RawTrade { time: 20_000 * DAY + 2, price: 100.5, qty: 1.0, buy: false, id: "2".into(), aggregated: false });
        tday.orders.push(Trade { time: 20_000 * DAY + 1, price: 100.0, qty: 1.0, buy: true, trades: 1 });
        tday.flush(&recorder, &key, &folder, &last, true, true, &checked).await;
        assert!(tday.raw_trades.is_empty() && tday.orders.is_empty());
        assert_eq!(recorder.dropped(&key), 5, "2 book + 2 trades + 1 order = 5 dropped on pause");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
