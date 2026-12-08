//! Server-side Indonesia Stock Exchange (IDX) feed backed by TradingView's
//! WebSocket protocol.
//!
//! Browsers cannot connect to TradingView's chart socket directly because it
//! enforces `Origin: https://www.tradingview.com`. This module maintains a
//! single shared persistent WebSocket connection per server, multiplexes chart
//! and quote sessions across viewers, enforces concurrency caps, caches bar
//! pages in memory, and serves `/api/idx/candles`, `/api/idx/latest`, and
//! `/api/idx/quote`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use muara_venues::idx::{
    decode_events, decode_frames, encode_msg, heartbeat_reply, idx_session_at, is_idx_active,
    resolve_symbol_spec, tv_resolution, tv_symbol, IdxSession, TvBar, TvEvent, TvFrame, TvQuote,
    TV_AUTH_TOKEN, TV_ORIGIN, TV_WS_URL,
};
use muara_venues::{MarketRef, Venue};

use crate::dns::Doh;
use crate::AppState;

const MAX_BARS: usize = 2_000;
const INITIAL_BAR_COUNT: usize = 600;
const MAX_STORED_BARS: usize = 10_000;
const MAX_ACTIVE_SERIES: usize = 32;
const MAX_CACHED_SERIES: usize = 128;
const MAX_QUOTE_SYMBOLS: usize = 64;
const LATEST_AT_MOST: usize = 24;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const MORE_TIMEOUT: Duration = Duration::from_secs(12);
const BACKOFF_SECS: [u64; 6] = [1, 2, 4, 8, 15, 30];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

type SeriesKey = (String, &'static str);

#[derive(Clone, Debug, Default)]
struct DelayMeta {
    delayed: bool,
    delay_sec: i64,
    data_status: String,
}

struct SeriesEntry {
    session_id: Option<String>,
    bars: BTreeMap<i64, TvBar>,
    ready: bool,
    exhausted: bool,
    error: Option<String>,
    requested_bars: usize,
    last_used_ms: i64,
    updated_ms: i64,
    loading_more: bool,
    oldest_before_more: Option<i64>,
    waiters: Vec<oneshot::Sender<Result<(), String>>>,
}

impl SeriesEntry {
    fn new(now: i64) -> Self {
        Self {
            session_id: None,
            bars: BTreeMap::new(),
            ready: false,
            exhausted: false,
            error: None,
            requested_bars: 0,
            last_used_ms: now,
            updated_ms: 0,
            loading_more: false,
            oldest_before_more: None,
            waiters: Vec::new(),
        }
    }

    fn wake_all(&mut self, result: Result<(), String>) {
        for tx in self.waiters.drain(..) {
            let _ = tx.send(result.clone());
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteSnapshot {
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
    pub delayed: bool,
    pub delay_sec: i64,
    pub data_status: String,
    pub session: &'static str,
}

struct QuoteEntry {
    quote: TvQuote,
    last_used_ms: i64,
}

struct SharedState {
    series: HashMap<SeriesKey, SeriesEntry>,
    by_session: HashMap<String, SeriesKey>,
    quotes: HashMap<String, QuoteEntry>,
    quote_order: Vec<String>,
    meta: HashMap<String, DelayMeta>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            series: HashMap::new(),
            by_session: HashMap::new(),
            quotes: HashMap::new(),
            quote_order: Vec::new(),
            meta: HashMap::new(),
        }
    }

    /// TradingView delays a feed per exchange, not per symbol: a symbol not yet
    /// resolved on a chart takes the delay any other IDX symbol reported.
    fn delay_for(&self, symbol: &str) -> DelayMeta {
        match self.meta.get(symbol) {
            Some(m) if m.delayed => m.clone(),
            own => self
                .meta
                .values()
                .filter(|m| m.delayed)
                .max_by_key(|m| m.delay_sec)
                .cloned()
                .or_else(|| own.cloned())
                .unwrap_or_default(),
        }
    }
}

enum Cmd {
    EnsureSeries {
        key: SeriesKey,
        bar_count: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    RequestMore {
        key: SeriesKey,
        count: usize,
        reply: oneshot::Sender<Result<(), String>>,
    },
    EnsureQuotes {
        symbols: Vec<String>,
    },
}

pub struct IdxFeed {
    state: Arc<StdMutex<SharedState>>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
}

pub struct BarsResult {
    pub rows: Vec<[f64; 6]>,
    pub delayed: bool,
    pub delay_sec: i64,
    pub data_status: String,
}

impl IdxFeed {
    pub fn start(doh: Arc<Doh>) -> Arc<Self> {
        let state = Arc::new(StdMutex::new(SharedState::new()));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let feed = Arc::new(Self {
            state: Arc::clone(&state),
            cmd_tx,
        });
        tokio::spawn(run_driver(doh, state, cmd_rx));
        feed
    }

    fn normalize_symbol(raw: &str) -> Option<String> {
        let up = raw.trim().to_ascii_uppercase();
        MarketRef::new(Venue::Idx, &up).map(|m| m.symbol)
    }

    /// Fetches OHLCV bars for an IDX symbol at `interval`, oldest first,
    /// preserving exact TradingView timestamps without synthesizing break bars.
    pub async fn bars(
        &self,
        raw_symbol: &str,
        interval: &str,
        start: Option<i64>,
        end: Option<i64>,
        limit: usize,
    ) -> Result<BarsResult, String> {
        let symbol = Self::normalize_symbol(raw_symbol).ok_or_else(|| "invalid IDX symbol".to_string())?;
        let res = tv_resolution(interval).ok_or_else(|| format!("unsupported IDX interval: {interval}"))?;
        let limit = limit.clamp(1, MAX_BARS);
        let key: SeriesKey = (symbol.clone(), res);

        let _ = self.cmd_tx.send(Cmd::EnsureQuotes {
            symbols: vec![symbol.clone()],
        });

        let need_initial = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = now_ms();
            if let Some(entry) = st.series.get_mut(&key) {
                entry.last_used_ms = now;
                let ttl = if is_idx_active(now) { 10_000 } else { 120_000 };
                let fresh_cached = entry.ready && (entry.session_id.is_some() || now - entry.updated_ms < ttl);
                !fresh_cached
            } else {
                true
            }
        };

        if need_initial {
            let (tx, rx) = oneshot::channel();
            let ask = limit.max(INITIAL_BAR_COUNT).min(MAX_BARS);
            let _ = self.cmd_tx.send(Cmd::EnsureSeries {
                key: key.clone(),
                bar_count: ask,
                reply: tx,
            });
            match tokio::time::timeout(FETCH_TIMEOUT, rx).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => return Err(e),
                Ok(Err(_)) => return Err("IDX feed driver closed".to_string()),
                Err(_) => return Err("timed out waiting for TradingView IDX history".to_string()),
            }
        }

        // If caller asked for bars older than what we currently hold, page back via request_more_data.
        for _ in 0..2 {
            let need_more = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = st.series.get(&key) else {
                    break;
                };
                if entry.exhausted || entry.bars.len() >= MAX_STORED_BARS || entry.session_id.is_none() {
                    false
                } else {
                    let count_matching = entry
                        .bars
                        .keys()
                        .filter(|&&t| start.is_none_or(|s| t >= s) && end.is_none_or(|e| t <= e))
                        .count();
                    let need_older_than = match (start, end) {
                        (Some(s), _) => entry.bars.keys().next().is_some_and(|&oldest| oldest > s),
                        (None, Some(e)) => count_matching < limit && entry.bars.keys().next().is_some_and(|&oldest| oldest <= e || count_matching == 0),
                        (None, None) => entry.bars.len() < limit,
                    };
                    need_older_than && count_matching < limit
                }
            };
            if !need_more {
                break;
            }
            let (tx, rx) = oneshot::channel();
            let more_count = limit.clamp(300, 1000);
            let _ = self.cmd_tx.send(Cmd::RequestMore {
                key: key.clone(),
                count: more_count,
                reply: tx,
            });
            match tokio::time::timeout(MORE_TIMEOUT, rx).await {
                Ok(Ok(Ok(()))) => {}
                _ => break,
            }
        }

        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let meta = st.delay_for(&symbol);
        let Some(entry) = st.series.get(&key) else {
            return Ok(BarsResult {
                rows: Vec::new(),
                delayed: meta.delayed,
                delay_sec: meta.delay_sec,
                data_status: meta.data_status,
            });
        };
        if let Some(err) = &entry.error {
            if entry.bars.is_empty() {
                return Err(err.clone());
            }
        }
        let mut rows: Vec<[f64; 6]> = entry
            .bars
            .values()
            .filter(|b| start.is_none_or(|s| b.open_time >= s) && end.is_none_or(|e| b.open_time <= e))
            .map(|b| b.as_row())
            .collect();
        if start.is_some() {
            rows.truncate(limit);
        } else if rows.len() > limit {
            rows.drain(..rows.len() - limit);
        }
        Ok(BarsResult {
            rows,
            delayed: meta.delayed,
            delay_sec: meta.delay_sec,
            data_status: meta.data_status,
        })
    }

    /// Returns the last 2 bars for each requested symbol at `interval`.
    pub async fn latest(
        &self,
        symbols_csv: &str,
        interval: &str,
    ) -> Result<(HashMap<String, Vec<[f64; 6]>>, bool), String> {
        let res = tv_resolution(interval).ok_or_else(|| format!("unsupported IDX interval: {interval}"))?;
        let mut syms: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for raw in symbols_csv.split(',') {
            if syms.len() >= LATEST_AT_MOST {
                break;
            }
            if let Some(sym) = Self::normalize_symbol(raw) {
                if seen.insert(sym.clone()) {
                    syms.push(sym);
                }
            }
        }
        if syms.is_empty() {
            return Ok((HashMap::new(), false));
        }

        let _ = self.cmd_tx.send(Cmd::EnsureQuotes { symbols: syms.clone() });

        let mut pending = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = now_ms();
            for sym in &syms {
                let key: SeriesKey = (sym.clone(), res);
                let ready = st
                    .series
                    .get_mut(&key)
                    .map(|e| {
                        e.last_used_ms = now;
                        e.ready && e.session_id.is_some()
                    })
                    .unwrap_or(false);
                if !ready {
                    let (tx, rx) = oneshot::channel();
                    let _ = self.cmd_tx.send(Cmd::EnsureSeries {
                        key,
                        bar_count: 50,
                        reply: tx,
                    });
                    pending.push(rx);
                }
            }
        }

        if !pending.is_empty() {
            let waits = pending
                .into_iter()
                .map(|rx| tokio::time::timeout(Duration::from_secs(10), rx));
            let _ = futures_util::future::join_all(waits).await;
        }

        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = HashMap::with_capacity(syms.len());
        let mut any_delayed = false;
        for sym in syms {
            let meta = st.delay_for(&sym);
            if meta.delayed {
                any_delayed = true;
            }
            let key: SeriesKey = (sym.clone(), res);
            if let Some(entry) = st.series.get(&key) {
                let n = entry.bars.len();
                let tail: Vec<[f64; 6]> = entry
                    .bars
                    .values()
                    .skip(n.saturating_sub(2))
                    .map(|b| b.as_row())
                    .collect();
                if !tail.is_empty() {
                    out.insert(sym, tail);
                }
            }
        }
        Ok((out, any_delayed))
    }

    /// Returns cached live quotes (`qsd`) + delay metadata for requested symbols.
    pub async fn quotes(&self, symbols_csv: &str) -> HashMap<String, QuoteSnapshot> {
        let mut syms = Vec::new();
        let mut seen = HashSet::new();
        for raw in symbols_csv.split(',') {
            if syms.len() >= LATEST_AT_MOST {
                break;
            }
            if let Some(sym) = Self::normalize_symbol(raw) {
                if seen.insert(sym.clone()) {
                    syms.push(sym);
                }
            }
        }
        if syms.is_empty() {
            return HashMap::new();
        }
        let missing_any = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            syms.iter().any(|s| !st.quotes.contains_key(s))
        };
        let _ = self.cmd_tx.send(Cmd::EnsureQuotes { symbols: syms.clone() });
        if missing_any {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }

        let now = now_ms();
        let session = session_label(idx_session_at(now));
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = HashMap::new();
        for sym in syms {
            let meta = st.delay_for(&sym);
            let q = st.quotes.get(&sym).map(|e| &e.quote);
            out.insert(
                sym.clone(),
                QuoteSnapshot {
                    symbol: sym,
                    last: q.and_then(|q| q.last),
                    open: q.and_then(|q| q.open),
                    high: q.and_then(|q| q.high),
                    low: q.and_then(|q| q.low),
                    prev_close: q.and_then(|q| q.prev_close),
                    volume: q.and_then(|q| q.volume),
                    change: q.and_then(|q| q.change),
                    change_pct: q.and_then(|q| q.change_pct),
                    lp_time: q.and_then(|q| q.lp_time),
                    delayed: meta.delayed || q.and_then(|q| q.delayed) == Some(true),
                    delay_sec: meta.delay_sec,
                    data_status: meta.data_status,
                    session,
                },
            );
        }
        out
    }
}

fn session_label(s: IdxSession) -> &'static str {
    match s {
        IdxSession::PreOpen => "pre_open",
        IdxSession::Session1 => "session_1",
        IdxSession::LunchBreak => "lunch_break",
        IdxSession::Session2 => "session_2",
        IdxSession::PreClose => "pre_close",
        IdxSession::PostClose => "post_close",
        IdxSession::Closed => "closed",
    }
}

// ------------------------------------------------------------------ Shared TradingView WS driver

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_session_id(prefix: &str) -> String {
    let n = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{n:08x}")
}

fn register_cmd_before_connect(state: &StdMutex<SharedState>, cmd: Cmd) {
    let now = now_ms();
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    match cmd {
        Cmd::EnsureSeries {
            key,
            bar_count,
            reply,
        } => {
            let entry = st.series.entry(key).or_insert_with(|| SeriesEntry::new(now));
            entry.last_used_ms = now;
            entry.requested_bars = entry.requested_bars.max(bar_count);
            entry.error = None;
            entry.waiters.push(reply);
        }
        Cmd::RequestMore { key, count, reply } => {
            let entry = st.series.entry(key).or_insert_with(|| SeriesEntry::new(now));
            entry.last_used_ms = now;
            entry.requested_bars = (entry.requested_bars + count).min(MAX_STORED_BARS);
            entry.waiters.push(reply);
        }
        Cmd::EnsureQuotes { symbols } => {
            for sym in symbols {
                if let Some(q) = st.quotes.get_mut(&sym) {
                    q.last_used_ms = now;
                } else {
                    st.quotes.insert(
                        sym.clone(),
                        QuoteEntry {
                            quote: TvQuote {
                                symbol: sym.clone(),
                                ..Default::default()
                            },
                            last_used_ms: now,
                        },
                    );
                    st.quote_order.push(sym);
                }
            }
        }
    }
}

async fn run_driver(
    doh: Arc<Doh>,
    state: Arc<StdMutex<SharedState>>,
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
) {
    // Stay dormant until the first IDX request arrives.
    let Some(first) = cmd_rx.recv().await else {
        return;
    };
    register_cmd_before_connect(&state, first);

    let mut attempt: usize = 0;

    loop {
        match doh.connect_ws_with_origin(TV_WS_URL, Some(TV_ORIGIN)).await {
            Ok(ws) => {
                tracing::info!("connected to TradingView IDX feed");
                let had_traffic = drive_connection(ws, &state, &mut cmd_rx).await;
                if had_traffic {
                    attempt = 0;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, attempt, "TradingView IDX websocket connect failed");
            }
        }

        // Clear live session ids; cached bars stay intact and pending subscriptions
        // will be re-established right after reconnect.
        {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.by_session.clear();
            for entry in st.series.values_mut() {
                entry.session_id = None;
                entry.loading_more = false;
            }
        }

        let wait = Duration::from_secs(BACKOFF_SECS[attempt.min(BACKOFF_SECS.len() - 1)]);
        attempt = attempt.saturating_add(1);
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                cmd = cmd_rx.recv() => match cmd {
                    Some(c) => register_cmd_before_connect(&state, c),
                    None => return,
                }
            }
        }
    }
}

async fn send_text<S>(tx: &mut S, text: String) -> bool
where
    S: SinkExt<WsMsg> + Unpin,
{
    tx.send(WsMsg::Text(text.into())).await.is_ok()
}

async fn subscribe_series_frames<S>(
    tx: &mut S,
    cs_id: &str,
    symbol: &str,
    res: &str,
    bar_count: usize,
) -> bool
where
    S: SinkExt<WsMsg> + Unpin,
{
    let frames = [
        encode_msg("chart_create_session", json!([cs_id, ""])),
        encode_msg("switch_timezone", json!([cs_id, "Etc/UTC"])),
        encode_msg("resolve_symbol", json!([cs_id, "sds_sym_1", resolve_symbol_spec(symbol)])),
        encode_msg(
            "create_series",
            json!([cs_id, "sds_1", "s1", "sds_sym_1", res, bar_count, ""]),
        ),
    ];
    for frame in frames {
        if !send_text(tx, frame).await {
            return false;
        }
    }
    true
}

async fn drive_connection(
    ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    state: &StdMutex<SharedState>,
    cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
) -> bool {
    let (mut ws_tx, mut ws_rx) = ws.split();
    let qs_id = next_session_id("qs_muara");
    let mut subscribed_quotes: HashSet<String> = HashSet::new();

    // Handshake init: unauthenticated token + locale + shared quote session.
    let init_frames = [
        encode_msg("set_auth_token", json!([TV_AUTH_TOKEN])),
        encode_msg("set_locale", json!(["en", "US"])),
        encode_msg("quote_create_session", json!([&qs_id])),
        encode_msg(
            "quote_set_fields",
            json!([
                &qs_id,
                "lp",
                "ch",
                "chp",
                "volume",
                "open_price",
                "high_price",
                "low_price",
                "prev_close_price",
                "lp_time",
                "data_status",
                "delay",
                "pricescale",
                "minmov"
            ]),
        ),
    ];
    for frame in init_frames {
        if !send_text(&mut ws_tx, frame).await {
            return false;
        }
    }

    // Re-subscribe any series/quotes that were requested before connect or before a drop.
    let (to_sub_series, to_sub_quotes): (Vec<(SeriesKey, String, usize)>, Vec<String>) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut series_list: Vec<(SeriesKey, usize, i64, bool)> = st
            .series
            .iter()
            .map(|(k, e)| {
                (
                    k.clone(),
                    e.requested_bars.clamp(50, MAX_BARS),
                    e.last_used_ms,
                    !e.waiters.is_empty(),
                )
            })
            .collect();
        series_list.sort_by(|a, b| b.3.cmp(&a.3).then(b.2.cmp(&a.2)));
        let mut out_series = Vec::new();
        for (key, count, _, _) in series_list.into_iter().take(MAX_ACTIVE_SERIES) {
            let cs_id = next_session_id("cs_muara");
            if let Some(entry) = st.series.get_mut(&key) {
                entry.session_id = Some(cs_id.clone());
                entry.ready = false;
                entry.error = None;
            }
            st.by_session.insert(cs_id.clone(), key.clone());
            out_series.push((key, cs_id, count));
        }
        let quotes: Vec<String> = st.quote_order.iter().rev().take(MAX_QUOTE_SYMBOLS).cloned().collect();
        (out_series, quotes)
    };

    if !to_sub_quotes.is_empty() {
        let mut params = vec![json!(&qs_id)];
        for s in &to_sub_quotes {
            subscribed_quotes.insert(s.clone());
            params.push(json!(tv_symbol(s)));
        }
        if !send_text(&mut ws_tx, encode_msg("quote_add_symbols", Value::Array(params.clone()))).await {
            return false;
        }
        if !send_text(&mut ws_tx, encode_msg("quote_fast_symbols", Value::Array(params))).await {
            return false;
        }
    }

    for ((sym, res), cs_id, count) in to_sub_series {
        if !subscribe_series_frames(&mut ws_tx, &cs_id, &sym, res, count).await {
            return false;
        }
    }

    let mut had_traffic = false;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    return had_traffic;
                };
                if !handle_cmd(cmd, state, &qs_id, &mut subscribed_quotes, &mut ws_tx).await {
                    return had_traffic;
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(WsMsg::Text(text))) => {
                        had_traffic = true;
                        let frames = decode_frames(text.as_str());
                        for frame in frames {
                            match frame {
                                TvFrame::Heartbeat(hb) => {
                                    if !send_text(&mut ws_tx, heartbeat_reply(&hb)).await {
                                        return had_traffic;
                                    }
                                }
                                TvFrame::Json(val) => {
                                    apply_events(state, decode_events(&val));
                                }
                                TvFrame::Raw(_) => {}
                            }
                        }
                    }
                    Some(Ok(WsMsg::Ping(p))) => {
                        had_traffic = true;
                        if ws_tx.send(WsMsg::Pong(p)).await.is_err() {
                            return had_traffic;
                        }
                    }
                    Some(Ok(WsMsg::Pong(_) | WsMsg::Binary(_) | WsMsg::Frame(_))) => {
                        had_traffic = true;
                    }
                    Some(Ok(WsMsg::Close(_))) | Some(Err(_)) | None => {
                        return had_traffic;
                    }
                }
            }
        }
    }
}

async fn handle_cmd<S>(
    cmd: Cmd,
    state: &StdMutex<SharedState>,
    qs_id: &str,
    subscribed_quotes: &mut HashSet<String>,
    ws_tx: &mut S,
) -> bool
where
    S: SinkExt<WsMsg> + Unpin,
{
    let now = now_ms();
    match cmd {
        Cmd::EnsureSeries {
            key,
            bar_count,
            reply,
        } => {
            let mut evicted: Vec<String> = Vec::new();
            let to_subscribe: Option<(String, usize)> = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = st.series.get_mut(&key) {
                    entry.last_used_ms = now;
                    if entry.session_id.is_some() {
                        if entry.ready {
                            let _ = reply.send(Ok(()));
                        } else {
                            entry.waiters.push(reply);
                        }
                        None
                    } else {
                        // Cached bars exist but session was evicted; re-subscribe.
                        let cs_id = next_session_id("cs_muara");
                        let ask = bar_count.max(entry.requested_bars).clamp(50, MAX_BARS);
                        entry.session_id = Some(cs_id.clone());
                        entry.ready = false;
                        entry.error = None;
                        entry.requested_bars = ask;
                        entry.waiters.push(reply);
                        st.by_session.insert(cs_id.clone(), key.clone());
                        evicted = enforce_series_cap(&mut st, &key);
                        Some((cs_id, ask))
                    }
                } else {
                    let cs_id = next_session_id("cs_muara");
                    let ask = bar_count.clamp(50, MAX_BARS);
                    let mut entry = SeriesEntry::new(now);
                    entry.session_id = Some(cs_id.clone());
                    entry.requested_bars = ask;
                    entry.waiters.push(reply);
                    st.series.insert(key.clone(), entry);
                    st.by_session.insert(cs_id.clone(), key.clone());
                    evicted = enforce_series_cap(&mut st, &key);
                    Some((cs_id, ask))
                }
            };

            for old_cs in evicted {
                let _ = send_text(ws_tx, encode_msg("remove_series", json!([&old_cs, "sds_1"]))).await;
                if !send_text(ws_tx, encode_msg("chart_delete_session", json!([&old_cs]))).await {
                    return false;
                }
            }
            if let Some((cs_id, ask)) = to_subscribe {
                if !subscribe_series_frames(ws_tx, &cs_id, &key.0, key.1, ask).await {
                    return false;
                }
            }
            true
        }
        Cmd::RequestMore { key, count, reply } => {
            let req: Option<(String, usize)> = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = st.series.get_mut(&key) else {
                    let _ = reply.send(Ok(()));
                    return true;
                };
                entry.last_used_ms = now;
                if entry.exhausted || entry.bars.len() >= MAX_STORED_BARS {
                    let _ = reply.send(Ok(()));
                    return true;
                }
                let Some(cs_id) = entry.session_id.clone() else {
                    let _ = reply.send(Ok(()));
                    return true;
                };
                entry.waiters.push(reply);
                if entry.loading_more {
                    None
                } else {
                    entry.loading_more = true;
                    entry.oldest_before_more = entry.bars.keys().next().copied();
                    entry.requested_bars = (entry.requested_bars + count).min(MAX_STORED_BARS);
                    Some((cs_id, count))
                }
            };
            if let Some((cs_id, count)) = req {
                if !send_text(ws_tx, encode_msg("request_more_data", json!([cs_id, "sds_1", count]))).await {
                    return false;
                }
            }
            true
        }
        Cmd::EnsureQuotes { symbols } => {
            let mut to_add = Vec::new();
            let mut to_remove = Vec::new();
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                for sym in symbols {
                    if let Some(q) = st.quotes.get_mut(&sym) {
                        q.last_used_ms = now;
                    } else {
                        st.quotes.insert(
                            sym.clone(),
                            QuoteEntry {
                                quote: TvQuote {
                                    symbol: sym.clone(),
                                    ..Default::default()
                                },
                                last_used_ms: now,
                            },
                        );
                        st.quote_order.push(sym.clone());
                    }
                    if subscribed_quotes.insert(sym.clone()) {
                        to_add.push(sym);
                    }
                }
                while subscribed_quotes.len() > MAX_QUOTE_SYMBOLS {
                    let oldest = st
                        .quotes
                        .iter()
                        .filter(|(s, _)| subscribed_quotes.contains(*s))
                        .min_by_key(|(_, q)| q.last_used_ms)
                        .map(|(s, _)| s.clone());
                    let Some(old) = oldest else { break };
                    subscribed_quotes.remove(&old);
                    to_remove.push(old);
                }
            }
            if !to_remove.is_empty() {
                let mut params = vec![json!(qs_id)];
                for s in to_remove {
                    params.push(json!(tv_symbol(&s)));
                }
                if !send_text(ws_tx, encode_msg("quote_remove_symbols", Value::Array(params))).await {
                    return false;
                }
            }
            if !to_add.is_empty() {
                let mut params = vec![json!(qs_id)];
                for s in to_add {
                    params.push(json!(tv_symbol(&s)));
                }
                if !send_text(ws_tx, encode_msg("quote_add_symbols", Value::Array(params.clone()))).await {
                    return false;
                }
                if !send_text(ws_tx, encode_msg("quote_fast_symbols", Value::Array(params))).await {
                    return false;
                }
            }
            true
        }
    }
}

fn enforce_series_cap(st: &mut SharedState, keep: &SeriesKey) -> Vec<String> {
    let mut evicted_sessions = Vec::new();
    while st.by_session.len() > MAX_ACTIVE_SERIES {
        let victim = st
            .series
            .iter()
            .filter(|(k, e)| *k != keep && e.session_id.is_some() && e.waiters.is_empty())
            .min_by_key(|(_, e)| e.last_used_ms)
            .map(|(k, _)| k.clone());
        let Some(vkey) = victim else {
            break;
        };
        if let Some(entry) = st.series.get_mut(&vkey) {
            if let Some(cs) = entry.session_id.take() {
                st.by_session.remove(&cs);
                evicted_sessions.push(cs);
            }
            entry.loading_more = false;
        }
    }
    // Trim cold cached series beyond MAX_CACHED_SERIES.
    while st.series.len() > MAX_CACHED_SERIES {
        let cold = st
            .series
            .iter()
            .filter(|(k, e)| *k != keep && e.session_id.is_none() && e.waiters.is_empty())
            .min_by_key(|(_, e)| e.last_used_ms)
            .map(|(k, _)| k.clone());
        match cold {
            Some(k) => {
                st.series.remove(&k);
            }
            None => break,
        }
    }
    evicted_sessions
}

fn apply_events(state: &StdMutex<SharedState>, events: Vec<TvEvent>) {
    if events.is_empty() {
        return;
    }
    let now = now_ms();
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    for ev in events {
        match ev {
            TvEvent::SeriesUpdate(upd) => {
                let Some(key) = st.by_session.get(&upd.session).cloned() else {
                    continue;
                };
                if let Some(entry) = st.series.get_mut(&key) {
                    for bar in upd.bars {
                        entry.bars.insert(bar.open_time, bar);
                    }
                    entry.updated_ms = now;
                }
            }
            TvEvent::SeriesCompleted { session, .. } => {
                let Some(key) = st.by_session.get(&session).cloned() else {
                    continue;
                };
                if let Some(entry) = st.series.get_mut(&key) {
                    if entry.loading_more {
                        let new_oldest = entry.bars.keys().next().copied();
                        if new_oldest == entry.oldest_before_more {
                            entry.exhausted = true;
                        }
                        entry.loading_more = false;
                        entry.oldest_before_more = None;
                    }
                    entry.ready = true;
                    entry.updated_ms = now;
                    entry.wake_all(Ok(()));
                }
            }
            TvEvent::SymbolResolved(meta) => {
                let sym = st
                    .by_session
                    .get(&meta.session)
                    .map(|(s, _)| s.clone())
                    .unwrap_or_else(|| meta.symbol.strip_prefix("IDX:").unwrap_or(&meta.symbol).to_ascii_uppercase());
                if !sym.is_empty() {
                    st.meta.insert(
                        sym,
                        DelayMeta {
                            delayed: meta.delayed,
                            delay_sec: meta.delay_sec,
                            data_status: meta.data_status,
                        },
                    );
                }
            }
            TvEvent::QuoteData(q) => {
                // A quote saying "streaming" does not undo the delay the chart
                // session reported for the same symbol.
                if q.delayed == Some(true) {
                    st.meta.entry(q.symbol.clone()).or_default().delayed = true;
                }
                let entry = st.quotes.entry(q.symbol.clone()).or_insert_with(|| QuoteEntry {
                    quote: TvQuote {
                        symbol: q.symbol.clone(),
                        ..Default::default()
                    },
                    last_used_ms: now,
                });
                if q.last.is_some() { entry.quote.last = q.last; }
                if q.open.is_some() { entry.quote.open = q.open; }
                if q.high.is_some() { entry.quote.high = q.high; }
                if q.low.is_some() { entry.quote.low = q.low; }
                if q.prev_close.is_some() { entry.quote.prev_close = q.prev_close; }
                if q.volume.is_some() { entry.quote.volume = q.volume; }
                if q.change.is_some() { entry.quote.change = q.change; }
                if q.change_pct.is_some() { entry.quote.change_pct = q.change_pct; }
                if q.lp_time.is_some() { entry.quote.lp_time = q.lp_time; }
                if q.delayed.is_some() { entry.quote.delayed = q.delayed; }
            }
            TvEvent::SeriesError { session, message } => {
                let Some(key) = st.by_session.get(&session).cloned() else {
                    continue;
                };
                if let Some(entry) = st.series.get_mut(&key) {
                    entry.error = Some(message.clone());
                    entry.loading_more = false;
                    entry.ready = true;
                    entry.wake_all(Err(message));
                }
            }
            TvEvent::Other => {}
        }
    }
}

// ------------------------------------------------------------------ Axum HTTP handlers

#[derive(Deserialize)]
pub struct IdxCandlesQuery {
    pub symbol: String,
    pub interval: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct IdxLatestQuery {
    pub symbols: String,
    pub interval: String,
}

#[derive(Deserialize)]
pub struct IdxQuoteQuery {
    pub symbols: String,
}

/// `GET /api/idx/candles?symbol=BBCA&interval=5m&start=&end=&limit=500`
pub async fn candles(State(state): State<AppState>, Query(q): Query<IdxCandlesQuery>) -> Response {
    match state
        .idx
        .bars(&q.symbol, &q.interval, q.start, q.end, q.limit.unwrap_or(500))
        .await
    {
        Ok(res) => {
            let mut resp = Json(res.rows).into_response();
            let h = resp.headers_mut();
            h.insert(
                "x-idx-delayed",
                HeaderValue::from_static(if res.delayed { "true" } else { "false" }),
            );
            if let Ok(v) = HeaderValue::from_str(&res.delay_sec.to_string()) {
                h.insert("x-idx-delay-sec", v);
            }
            if !res.data_status.is_empty() {
                if let Ok(v) = HeaderValue::from_str(&res.data_status) {
                    h.insert("x-idx-data-status", v);
                }
            }
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=5"),
            );
            resp
        }
        Err(msg) => (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response(),
    }
}

/// `GET /api/idx/latest?symbols=BBCA,COMPOSITE&interval=5m`
pub async fn latest(State(state): State<AppState>, Query(q): Query<IdxLatestQuery>) -> Response {
    match state.idx.latest(&q.symbols, &q.interval).await {
        Ok((map, delayed)) => {
            let mut resp = Json(map).into_response();
            let h = resp.headers_mut();
            h.insert(
                "x-idx-delayed",
                HeaderValue::from_static(if delayed { "true" } else { "false" }),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            resp
        }
        Err(msg) => (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response(),
    }
}

/// `GET /api/idx/quote?symbols=BBCA,COMPOSITE`
pub async fn quote(State(state): State<AppState>, Query(q): Query<IdxQuoteQuery>) -> Response {
    let map = state.idx.quotes(&q.symbols).await;
    ([(header::CACHE_CONTROL, "no-cache")], Json(map)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use muara_venues::idx::{TvSeriesUpdate, TvSymbolMeta};

    #[test]
    fn apply_events_merges_snapshot_du_delay_and_quote() {
        let state = StdMutex::new(SharedState::new());
        let key: SeriesKey = ("BBCA".to_string(), "5");
        let (tx, mut rx) = oneshot::channel();
        {
            let mut st = state.lock().unwrap();
            let mut entry = SeriesEntry::new(1000);
            entry.session_id = Some("cs_test_1".to_string());
            entry.waiters.push(tx);
            st.series.insert(key.clone(), entry);
            st.by_session.insert("cs_test_1".to_string(), key.clone());
        }

        apply_events(
            &state,
            vec![
                TvEvent::SymbolResolved(TvSymbolMeta {
                    session: "cs_test_1".to_string(),
                    symbol: "IDX:BBCA".to_string(),
                    delayed: true,
                    delay_sec: 600,
                    data_status: "delayed_streaming".to_string(),
                    pricescale: Some(1),
                }),
                TvEvent::SeriesUpdate(TvSeriesUpdate {
                    session: "cs_test_1".to_string(),
                    series_id: "sds_1".to_string(),
                    is_snapshot: true,
                    bars: vec![
                        TvBar { open_time: 1_733_709_600_000, open: 9950.0, high: 10000.0, low: 9925.0, close: 9975.0, volume: 1000.0 },
                    ],
                }),
                TvEvent::SeriesCompleted {
                    session: "cs_test_1".to_string(),
                    series_id: "sds_1".to_string(),
                    update_mode: "streaming".to_string(),
                },
                TvEvent::SeriesUpdate(TvSeriesUpdate {
                    session: "cs_test_1".to_string(),
                    series_id: "sds_1".to_string(),
                    is_snapshot: false,
                    bars: vec![
                        TvBar { open_time: 1_733_709_600_000, open: 9950.0, high: 10025.0, low: 9925.0, close: 10025.0, volume: 1500.0 },
                    ],
                }),
            ],
        );

        assert!(matches!(rx.try_recv(), Ok(Ok(()))));
        let st = state.lock().unwrap();
        let meta = st.delay_for("BBCA");
        assert!(meta.delayed);
        assert_eq!(meta.delay_sec, 600);
        let bar = st.series.get(&key).unwrap().bars.get(&1_733_709_600_000).unwrap();
        assert_eq!(bar.close, 10025.0);
        assert_eq!(bar.volume, 1500.0);
    }

    #[test]
    fn series_cap_evicts_least_recently_used_active_session() {
        let mut st = SharedState::new();
        for i in 0..=MAX_ACTIVE_SERIES {
            let key: SeriesKey = (format!("SYM{i}"), "5");
            let cs = format!("cs_{i}");
            let mut entry = SeriesEntry::new(i as i64);
            entry.session_id = Some(cs.clone());
            st.series.insert(key.clone(), entry);
            st.by_session.insert(cs, key);
        }
        let keep = (format!("SYM{MAX_ACTIVE_SERIES}"), "5");
        let evicted = enforce_series_cap(&mut st, &keep);
        assert_eq!(evicted, vec!["cs_0".to_string()]);
        assert_eq!(st.by_session.len(), MAX_ACTIVE_SERIES);
        assert!(st.series.get(&("SYM0".to_string(), "5")).unwrap().session_id.is_none());
    }
}
