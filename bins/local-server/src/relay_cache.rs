//! What the relay routes (`/api/relay/*`) share: the public stream addresses, the
//! one POST relayed, a short memory of exchange answers, and the pacing of what a
//! browser may send up a relayed stream.
//!
//! The routes themselves live in `main.rs`; this module holds the parts that need
//! no server to test.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;

use crate::dns::Doh;

/// The relayed calls that are POSTs, by host and path, and what their body
/// must start with: Nado's candles, which refuse a page's own POST.
const REST_POST: [(&str, &str, &str); 1] = [("api.prod.nado.xyz", "/archive/v1", "{\"candlesticks\":")];
/// A relayed POST's body is a short query.
pub const MAX_POST: usize = 1024;
/// Upstream answers larger than this are refused: a kline page is a few hundred kilobytes.
pub const MAX_BODY: usize = 8 * 1024 * 1024;
/// What a browser may send up a relayed stream: Binance takes five messages a
/// second on a connection, and an address that keeps sending more is banned —
/// this server's, and with it every chart. Past this they wait.
pub const UP_PER_SECOND: usize = 5;
/// A subscribe frame is a few kilobytes at most.
pub const MAX_UP_MESSAGE: usize = 64 * 1024;

/// How long an exchange's answer is handed out again. A chart opening asks the
/// same candles as everyone opening it with it; two seconds is less than any
/// chart waits between its own refreshes.
const ANSWER_FOR: Duration = Duration::from_secs(2);
/// How long a refusal for asking too often (429, or Binance's 418) is handed out:
/// asking again at once only earns a longer ban.
const REFUSED_FOR: Duration = Duration::from_millis(500);
/// Calls kept at most.
const ANSWERS_KEPT: usize = 2_000;
/// What the kept answers may weigh together: a phone has about 1.9 GB to share.
pub const ANSWERS_BYTES: usize = 64 * 1024 * 1024;
/// An answer with a larger body is handed to whoever waited for it and not kept.
pub const MAX_KEPT_BODY: usize = 1024 * 1024;
/// Past this many locks, those no call holds or waits on are dropped.
const FLIGHTS_SWEPT_AT: usize = 64;

/// The public market streams, by venue or — where an exchange splits them over
/// several sockets — by socket. A `bullet:` address is a token call to make
/// first (see `dns`). WOOFi has none: its page reads recent trades instead.
pub fn stream_url(venue: &str) -> Option<&'static str> {
    Some(match venue {
        "binance-spot" => "wss://stream.binance.com:9443/ws",
        "binance-perp" => "wss://fstream.binance.com/market/ws",
        // The futures order book is on `public`, not `market`.
        "binance-perp-book" => "wss://fstream.binance.com/public/ws",
        "bybit-spot" => "wss://stream.bybit.com/v5/public/spot",
        "bybit-perp" => "wss://stream.bybit.com/v5/public/linear",
        "okx-business" => "wss://ws.okx.com/ws/v5/business",
        "okx-public" => "wss://ws.okx.com/ws/v5/public",
        "bitget" => "wss://ws.bitget.com/v2/ws/public",
        "hyperliquid" => "wss://api.hyperliquid.xyz/ws",
        "kraken-spot" => "wss://ws.kraken.com/v2",
        "kraken-perp" => "wss://futures.kraken.com/ws/v1",
        "lighter" => "wss://mainnet.zklighter.elliot.ai/stream",
        "gate-spot" => "wss://api.gateio.ws/ws/v4/",
        "gate-perp" => "wss://fx-ws.gateio.ws/v4/ws/usdt",
        "aster-spot" => "wss://sstream.asterdex.com/ws",
        "aster-perp" => "wss://fstream.asterdex.com/ws",
        "htx-spot" => "wss://api.huobi.pro/ws",
        "htx-perp" => "wss://api.hbdm.com/linear-swap-ws",
        "bitfinex-spot" | "bitfinex-perp" => "wss://api-pub.bitfinex.com/ws/2",
        "deribit-perp" => "wss://www.deribit.com/ws/api/v2",
        "coinbase-spot" => "wss://ws-feed.exchange.coinbase.com",
        "bitstamp-spot" | "bitstamp-perp" => "wss://ws.bitstamp.net",
        "bingx-spot" => "wss://open-api-ws.bingx.com/market",
        "bingx-perp" => "wss://open-api-swap.bingx.com/swap-market",
        "blofin-perp" => "wss://openapi.blofin.com/ws/public",
        "bitunix-perp" => "wss://fapi.bitunix.com/public/",
        "upbit-spot" => "wss://api.upbit.com/websocket/v1",
        "bithumb-spot" => "wss://ws-api.bithumb.com/websocket/v1",
        // A token first (see dns): KuCoin's sockets reach a page only this way.
        "kucoin-spot" => "bullet:https://api.kucoin.com/api/v1/bullet-public",
        "kucoin-perp" => "bullet:https://api-futures.kucoin.com/api/v1/bullet-public",
        "cryptocom-spot" | "cryptocom-perp" => "wss://stream.crypto.com/exchange/v1/market",
        "hashkey-spot" | "hashkey-perp" => "wss://stream-glb.hashkey.com/quote/ws/v1",
        "mexc-perp" => "wss://contract.mexc.com/edge",
        "poloniex-spot" => "wss://ws.poloniex.com/ws/public",
        "poloniex-perp" => "wss://ws.poloniex.com/ws/v3/public",
        _ => return None,
    })
}

/// Whether what a page sends up this venue's stream is paced: Binance's sockets are the
/// ones whose address is banned past five messages a second.
pub fn is_paced(venue: &str) -> bool {
    venue.starts_with("binance-")
}

/// Whether `url` and `body` are one of the POSTs relayed.
pub fn allowed_post(url: &reqwest::Url, body: &[u8]) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.query().is_none()
        && body.len() <= MAX_POST
        && REST_POST
            .iter()
            .any(|(host, path, start)| url.host_str() == Some(*host) && url.path() == *path && body.starts_with(start.as_bytes()))
}

/// How long an answer with `status` is handed out again; none for the rest, which are
/// only handed to whoever was already waiting for them.
fn lives(status: StatusCode) -> Option<Duration> {
    match status {
        StatusCode::OK => Some(ANSWER_FOR),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::IM_A_TEAPOT => Some(REFUSED_FOR),
        _ => None,
    }
}

/// An exchange's answer as it came: status, type and body.
#[derive(Clone)]
pub struct Kept {
    at: Instant,
    pub status: StatusCode,
    pub content_type: Option<String>,
    pub body: Bytes,
}

impl Kept {
    pub fn new(status: StatusCode, content_type: Option<String>, body: Bytes) -> Self {
        Self { at: Instant::now(), status, content_type, body }
    }

    /// The answer when the exchange could not be asked, or its answer not taken.
    pub fn bad_gateway(what: &str) -> Self {
        let body = serde_json::json!({ "error": what }).to_string();
        Self::new(StatusCode::BAD_GATEWAY, Some("application/json".into()), Bytes::from(body))
    }

    pub fn into_response(self) -> Response {
        let mut res = Response::new(Body::from(self.body));
        *res.status_mut() = self.status;
        let headers = res.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(ct) = self.content_type.and_then(|ct| HeaderValue::from_str(&ct).ok()) {
            headers.insert(header::CONTENT_TYPE, ct);
        }
        res
    }

    /// Still worth handing out at `now`.
    fn fresh(&self, now: Instant) -> bool {
        lives(self.status).is_some_and(|l| now.saturating_duration_since(self.at) < l)
    }

    /// What it weighs in memory, `key` included.
    fn cost(&self, key: &str) -> usize {
        key.len() + self.body.len() + self.content_type.as_ref().map_or(0, String::len) + 256
    }
}

/// The answers kept, by call: dropped when they go stale, and never more than a
/// number of calls and a weight in bytes.
struct Answers {
    map: HashMap<String, Kept>,
    bytes: usize,
    budget: usize,
    most: usize,
}

impl Answers {
    fn new(budget: usize, most: usize) -> Self {
        Self { map: HashMap::new(), bytes: 0, budget, most }
    }

    /// The fresh answer to `key`; a stale one is dropped on the way.
    fn get(&mut self, key: &str, now: Instant) -> Option<Kept> {
        if self.map.get(key)?.fresh(now) {
            return self.map.get(key).cloned();
        }
        self.remove(key);
        None
    }

    fn remove(&mut self, key: &str) {
        if let Some(kept) = self.map.remove(key) {
            self.bytes = self.bytes.saturating_sub(kept.cost(key));
        }
    }

    /// Every answer gone stale.
    fn sweep(&mut self, now: Instant) {
        let stale: Vec<String> = self.map.iter().filter(|(_, k)| !k.fresh(now)).map(|(key, _)| key.clone()).collect();
        for key in stale {
            self.remove(&key);
        }
    }

    /// Keeps `kept` under `key`: the stale go first, then the oldest, until it fits.
    /// An answer with a body past `MAX_KEPT_BODY`, or one never handed out again, is not kept.
    fn put(&mut self, key: String, kept: Kept, now: Instant) {
        if kept.body.len() > MAX_KEPT_BODY || lives(kept.status).is_none() {
            return;
        }
        self.remove(&key);
        self.sweep(now);
        let cost = kept.cost(&key);
        if cost > self.budget {
            return;
        }
        while !self.map.is_empty() && (self.bytes + cost > self.budget || self.map.len() >= self.most) {
            let Some(oldest) = self.map.iter().min_by_key(|(_, k)| k.at).map(|(key, _)| key.clone()) else { break };
            self.remove(&oldest);
        }
        self.bytes += cost;
        self.map.insert(key, kept);
    }
}

/// One call in flight: its lock, and the answer it ended with for those who waited on it.
type Flight = Arc<tokio::sync::Mutex<Option<(u64, Kept)>>>;

/// Recent answers by call, and one lock per call in flight.
pub struct Relay {
    /// The client for the relayed POST: it follows no redirect, so an allowed
    /// host cannot send the server on to another.
    pub post_http: reqwest::Client,
    answers: Mutex<Answers>,
    flights: Mutex<HashMap<String, Flight>>,
    /// Counts the callers coming in and the calls ending, to tell who waited for which.
    turn: AtomicU64,
}

impl Relay {
    pub fn new(doh: &Arc<Doh>) -> anyhow::Result<Arc<Self>> {
        let post_http = reqwest::Client::builder()
            .dns_resolver(doh.public_resolver())
            .user_agent("muara-local/0.9.1")
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Arc::new(Self::with_client(post_http)))
    }

    fn with_client(post_http: reqwest::Client) -> Self {
        Self::with_limits(post_http, ANSWERS_BYTES, ANSWERS_KEPT)
    }

    fn with_limits(post_http: reqwest::Client, budget: usize, most: usize) -> Self {
        Self { post_http, answers: Mutex::new(Answers::new(budget, most)), flights: Mutex::new(HashMap::new()), turn: AtomicU64::new(0) }
    }

    /// The answer to `key` — a call's URL, and its body when it has one. Within
    /// two seconds of an OK, everyone asking the same gets it again (within half a
    /// second of a 429 or 418, that); whoever asks while the call is out waits for it
    /// and gets whatever it ended with, a failure too, so the exchange is asked once.
    /// `fetch` runs only when nothing fresh is kept.
    pub async fn through<F, Fut>(&self, key: String, fetch: F) -> Kept
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Kept>,
    {
        let came = self.turn.fetch_add(1, Ordering::SeqCst);
        if let Some(kept) = self.recent(&key) {
            return kept;
        }
        let flight = self.flights.lock().map(|mut f| f.entry(key.clone()).or_default().clone()).unwrap_or_default();
        let mut last = flight.lock().await;
        let kept = match self.recent(&key) {
            Some(kept) => kept,
            // The call this one waited for ended after it came: its answer is this one's too.
            None => match last.as_ref().filter(|(ended, _)| *ended > came) {
                Some((_, kept)) => kept.clone(),
                None => {
                    let kept = fetch().await;
                    self.keep(key, kept.clone());
                    *last = (kept.body.len() <= MAX_KEPT_BODY).then(|| (self.turn.fetch_add(1, Ordering::SeqCst), kept.clone()));
                    kept
                }
            },
        };
        // The last one out of the call forgets its answer.
        if Arc::strong_count(&flight) <= 2 {
            *last = None;
        }
        drop(last);
        self.sweep_flights();
        kept
    }

    fn recent(&self, key: &str) -> Option<Kept> {
        self.answers.lock().ok()?.get(key, Instant::now())
    }

    fn keep(&self, key: String, kept: Kept) {
        if let Ok(mut answers) = self.answers.lock() {
            answers.put(key, kept, Instant::now());
        }
    }

    /// Locks no call holds or waits on any more.
    fn sweep_flights(&self) {
        if let Ok(mut flights) = self.flights.lock() {
            if flights.len() > FLIGHTS_SWEPT_AT {
                flights.retain(|_, f| Arc::strong_count(f) > 1);
            }
        }
    }
}

/// When the next message up may go: at most `UP_PER_SECOND` in any second.
#[derive(Default)]
pub struct Pace {
    sent: VecDeque<Instant>,
}

impl Pace {
    /// How long to wait before sending one more, noting it as sent then.
    pub fn wait(&mut self, now: Instant) -> Duration {
        while self.sent.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1)) {
            self.sent.pop_front();
        }
        let at = if self.sent.len() < UP_PER_SECOND { now } else { self.sent.pop_front().map_or(now, |t| t + Duration::from_secs(1)) };
        self.sent.push_back(at);
        at.saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn ok(body: &'static str) -> Kept {
        Kept::new(StatusCode::OK, Some("application/json".into()), Bytes::from_static(body.as_bytes()))
    }

    fn relay() -> Relay {
        Relay::with_client(reqwest::Client::new())
    }

    fn kept_at(status: StatusCode, body_len: usize, at: Instant) -> Kept {
        Kept { at, status, content_type: None, body: Bytes::from(vec![b'x'; body_len]) }
    }

    #[tokio::test]
    async fn two_concurrent_identical_gets_reach_the_exchange_once() {
        let relay = relay();
        let calls = AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(60)).await;
            ok("[1]")
        };
        let (a, b) = tokio::join!(relay.through("GET https://x.example/klines".into(), fetch), relay.through("GET https://x.example/klines".into(), fetch));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the second waited for the first's answer");
        assert_eq!((a.body, b.body), (Bytes::from_static(b"[1]"), Bytes::from_static(b"[1]")));
        relay.through("GET https://x.example/klines".into(), fetch).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "a call inside the two seconds is answered from memory");
        relay.through("GET https://x.example/klines?limit=2".into(), fetch).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "another URL is another call");
    }

    #[tokio::test]
    async fn an_answer_that_is_not_ok_is_not_kept() {
        let relay = relay();
        let calls = AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Kept::new(StatusCode::SERVICE_UNAVAILABLE, None, Bytes::from_static(b"busy"))
        };
        assert_eq!(relay.through("k".into(), fetch).await.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(relay.through("k".into(), fetch).await.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "a failure is not handed out again later");
    }

    #[tokio::test]
    async fn waiters_of_a_failed_fetch_get_the_failure_without_asking_again() {
        let relay = relay();
        let calls = AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(60)).await;
            Kept::new(StatusCode::BAD_GATEWAY, None, Bytes::from_static(b"down"))
        };
        let key = || "GET https://x.example/down".to_string();
        let (a, b, c) = tokio::join!(relay.through(key(), fetch), relay.through(key(), fetch), relay.through(key(), fetch));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the two that waited were handed the failure");
        assert!([&a, &b, &c].iter().all(|k| k.status == StatusCode::BAD_GATEWAY && k.body == Bytes::from_static(b"down")));
        relay.through(key(), fetch).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "a caller after it asks the exchange afresh");
        assert!(relay.flights.lock().unwrap().values().all(|f| f.try_lock().map(|l| l.is_none()).unwrap_or(false)), "no failed answer is left held");
    }

    #[tokio::test]
    async fn a_refusal_for_asking_too_often_is_remembered_for_half_a_second() {
        let relay = relay();
        let calls = AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Kept::new(StatusCode::TOO_MANY_REQUESTS, None, Bytes::from_static(b"slow down"))
        };
        assert_eq!(relay.through("k".into(), fetch).await.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(relay.through("k".into(), fetch).await.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the second is told the same without asking");
        let teapot = || async { Kept::new(StatusCode::IM_A_TEAPOT, None, Bytes::new()) };
        relay.through("ban".into(), teapot).await;
        assert!(relay.recent("ban").is_some(), "Binance's 418 too");
        let t0 = Instant::now();
        let mut answers = Answers::new(ANSWERS_BYTES, ANSWERS_KEPT);
        answers.put("k".into(), kept_at(StatusCode::TOO_MANY_REQUESTS, 4, t0), t0);
        assert!(answers.get("k", t0 + Duration::from_millis(400)).is_some());
        assert!(answers.get("k", t0 + Duration::from_millis(600)).is_none(), "after half a second the exchange is asked again");
    }

    #[test]
    fn stale_answers_are_dropped_long_before_the_count_cap() {
        let t0 = Instant::now();
        let mut answers = Answers::new(ANSWERS_BYTES, ANSWERS_KEPT);
        for i in 0..50 {
            answers.put(format!("GET https://x.example/{i}"), kept_at(StatusCode::OK, 100, t0), t0);
        }
        assert_eq!(answers.map.len(), 50);
        let later = t0 + Duration::from_secs(3);
        answers.put("GET https://x.example/new".into(), kept_at(StatusCode::OK, 100, later), later);
        assert_eq!(answers.map.len(), 1, "keeping one sweeps the expired, with 50 of 2,000 held");
        assert_eq!(answers.bytes, answers.map.iter().map(|(k, v)| v.cost(k)).sum::<usize>(), "the bytes held follow");
        let much_later = later + Duration::from_secs(3);
        assert!(answers.get("GET https://x.example/new", much_later).is_none(), "a read of a stale answer drops it");
        assert_eq!((answers.map.len(), answers.bytes), (0, 0));
    }

    #[test]
    fn the_byte_budget_evicts_the_oldest() {
        let t0 = Instant::now();
        let one = kept_at(StatusCode::OK, 1000, t0).cost("a");
        let mut answers = Answers::new(one * 3, ANSWERS_KEPT);
        for (i, key) in ["a", "b", "c"].into_iter().enumerate() {
            let at = t0 + Duration::from_millis(i as u64);
            answers.put(key.into(), kept_at(StatusCode::OK, 1000, at), at);
        }
        assert_eq!(answers.map.len(), 3);
        let at = t0 + Duration::from_millis(10);
        answers.put("d".into(), kept_at(StatusCode::OK, 1000, at), at);
        assert!(!answers.map.contains_key("a"), "the oldest went to make room");
        assert!(["b", "c", "d"].iter().all(|k| answers.map.contains_key(*k)));
        assert!(answers.bytes <= answers.budget);
        let big = t0 + Duration::from_millis(20);
        answers.put("e".into(), kept_at(StatusCode::OK, 2500, big), big);
        assert!(answers.map.contains_key("e") && answers.bytes <= answers.budget, "a heavier one pushes out as many as it needs");
        assert!(!answers.map.contains_key("b") && !answers.map.contains_key("c"));
        let mut tiny = Answers::new(10, ANSWERS_KEPT);
        tiny.put("a".into(), kept_at(StatusCode::OK, 1000, t0), t0);
        assert!(tiny.map.is_empty(), "one heavier than the whole budget is not kept");
    }

    #[test]
    fn the_count_cap_evicts_the_oldest() {
        let t0 = Instant::now();
        let mut answers = Answers::new(ANSWERS_BYTES, 2);
        for (i, key) in ["a", "b", "c"].into_iter().enumerate() {
            let at = t0 + Duration::from_millis(i as u64);
            answers.put(key.into(), kept_at(StatusCode::OK, 10, at), at);
        }
        assert_eq!(answers.map.len(), 2);
        assert!(!answers.map.contains_key("a"));
    }

    #[tokio::test]
    async fn a_body_over_a_megabyte_is_answered_but_not_kept() {
        let relay = relay();
        let calls = AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Kept::new(StatusCode::OK, None, Bytes::from(vec![b'x'; MAX_KEPT_BODY + 1]))
        };
        assert_eq!(relay.through("big".into(), fetch).await.body.len(), MAX_KEPT_BODY + 1);
        assert_eq!(relay.through("big".into(), fetch).await.body.len(), MAX_KEPT_BODY + 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "it was never kept");
        assert_eq!(relay.answers.lock().unwrap().bytes, 0);
        let edge = kept_at(StatusCode::OK, MAX_KEPT_BODY, Instant::now());
        let mut answers = Answers::new(ANSWERS_BYTES, ANSWERS_KEPT);
        answers.put("edge".into(), edge, Instant::now());
        assert_eq!(answers.map.len(), 1, "exactly a megabyte is kept");
    }

    #[test]
    fn only_binance_streams_are_paced() {
        for venue in ["binance-spot", "binance-perp", "binance-perp-book"] {
            assert!(is_paced(venue), "{venue}");
        }
        for venue in ["bybit-perp", "okx-public", "kucoin-spot", "aster-perp", "hyperliquid", "notbinance-spot"] {
            assert!(!is_paced(venue), "{venue}");
        }
    }

    #[test]
    fn a_relayed_stream_sends_up_at_most_five_messages_a_second() {
        let mut pace = Pace::default();
        let t0 = Instant::now();
        assert!((0..5).all(|_| pace.wait(t0).is_zero()), "a page's first frames go at once");
        assert_eq!(pace.wait(t0), Duration::from_secs(1), "the sixth waits for the first to be a second old");
        assert_eq!(pace.wait(t0), Duration::from_secs(1));
        let later = t0 + Duration::from_secs(3);
        assert!(pace.wait(later).is_zero(), "a quiet stream sends again at once");
        let mut flood = Pace::default();
        let waits: Vec<Duration> = (0..20).map(|_| flood.wait(t0)).collect();
        assert_eq!(waits[19], Duration::from_secs(3), "twenty at once go five a second: the last three seconds on");
    }

    #[test]
    fn the_one_relayed_post_is_nados_candles_and_nothing_else() {
        let url = |u: &str| reqwest::Url::parse(u).unwrap();
        let nado = url("https://api.prod.nado.xyz/archive/v1");
        assert!(allowed_post(&nado, br#"{"candlesticks":{"product_id":2,"granularity":60,"limit":500}}"#));
        assert!(!allowed_post(&nado, br#"{"orders":{"sender":"0x"}}"#), "only candles");
        assert!(!allowed_post(&url("https://api.prod.nado.xyz/gateway/v1/execute"), br#"{"candlesticks":{}}"#), "another path");
        assert!(!allowed_post(&url("https://api.prod.nado.xyz/archive/v2"), br#"{"candlesticks":{}}"#), "another path");
        assert!(!allowed_post(&url("https://evil.example/archive/v1"), br#"{"candlesticks":{}}"#), "another host");
        assert!(!allowed_post(&url("http://api.prod.nado.xyz/archive/v1"), br#"{"candlesticks":{}}"#), "https only");
        assert!(!allowed_post(&url("https://api.prod.nado.xyz:8443/archive/v1"), br#"{"candlesticks":{}}"#), "no other ports");
        assert!(!allowed_post(&url("https://api.prod.nado.xyz/archive/v1?x=1"), br#"{"candlesticks":{}}"#), "no query");
        assert!(!allowed_post(&nado, b""), "an empty body");
        let long = format!("{{\"candlesticks\":{}}}", " ".repeat(MAX_POST));
        assert!(!allowed_post(&nado, long.as_bytes()), "a body past the cap");
    }

    #[test]
    fn stream_addresses_of_the_new_exchanges() {
        assert_eq!(stream_url("kucoin-perp"), Some("bullet:https://api-futures.kucoin.com/api/v1/bullet-public"));
        assert_eq!(stream_url("kucoin-spot"), Some("bullet:https://api.kucoin.com/api/v1/bullet-public"));
        assert_eq!(stream_url("poloniex-perp"), Some("wss://ws.poloniex.com/ws/v3/public"));
        assert_eq!(stream_url("bitunix-perp"), Some("wss://fapi.bitunix.com/public/"));
        assert_eq!(stream_url("mexc-perp"), Some("wss://contract.mexc.com/edge"));
        assert_eq!(stream_url("cryptocom-spot"), stream_url("cryptocom-perp"));
        assert_eq!(stream_url("binance-perp-book"), Some("wss://fstream.binance.com/public/ws"));
        assert_eq!(stream_url("woofi-perp"), None, "its trades are polled by the page");
        assert_eq!(stream_url("nado-perp"), None, "its socket is opened by the page");
        assert_eq!(stream_url("wss://anything"), None);
    }
}
