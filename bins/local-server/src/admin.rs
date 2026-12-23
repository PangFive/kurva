//! The admin guard and the recorder's dashboard routes (`docs/recorder-api.md`).
//!
//! One password, from `MUARA_ADMIN_PASSWORD` (with an auth seam for future
//! OAuth/Google sign-in). A right answer mints a cookie token held in memory
//! only, so a restart logs every admin out. Wrong answers are counted per
//! resolved client IP (5 in 10 minutes) and globally (20 in 10 minutes), using
//! constant-time password comparison. A caller on this machine that did not come
//! through the tunnel is left out of the global count, so strangers cannot lock
//! the owner out.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::Sha1;
use tokio::sync::Mutex;

use crate::recorder::Config;
use crate::AppState;

type HmacSha1 = Hmac<Sha1>;

/// How long a login lasts.
const TOKEN_MS: i64 = 12 * 60 * 60 * 1000;
/// Wrong answers allowed per IP address in `TRY_WINDOW_MS`.
const TRY_LIMIT: usize = 5;
/// Wrong answers allowed globally across all callers in `TRY_WINDOW_MS`.
const GLOBAL_TRY_LIMIT: usize = 20;
const TRY_WINDOW_MS: i64 = 10 * 60 * 1000;
/// Maximum distinct IPs tracked in the rate-limit table.
const MAX_TRACKED_IPS: usize = 4_096;

/// Auth seam: today only password-backed memory sessions exist; future Google
/// sign-in plugs into `Admin::authorize` and `Admin::configured` cleanly.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMethod {
    Password,
}

struct RateLimiter {
    per_ip: HashMap<IpAddr, Vec<i64>>,
    global: Vec<i64>,
    per_ip_limit: usize,
    global_limit: usize,
    max_ips: usize,
}

impl RateLimiter {
    fn new(per_ip_limit: usize, global_limit: usize, max_ips: usize) -> Self {
        Self {
            per_ip: HashMap::new(),
            global: Vec::new(),
            per_ip_limit,
            global_limit,
            max_ips,
        }
    }

    fn sweep(&mut self, now: i64) {
        let cutoff = now - TRY_WINDOW_MS;
        self.global.retain(|at| *at > cutoff);
        self.per_ip.retain(|_, list| {
            list.retain(|at| *at > cutoff);
            !list.is_empty()
        });
    }

    /// Whether `who` may not try now. `local` callers ignore the global bucket.
    fn too_many(&mut self, who: IpAddr, local: bool, now: i64) -> bool {
        self.sweep(now);
        if !local && self.global.len() >= self.global_limit {
            return true;
        }
        self.per_ip.get(&who).is_some_and(|list| list.len() >= self.per_ip_limit)
    }

    fn note_failure(&mut self, who: IpAddr, local: bool, now: i64) {
        self.sweep(now);
        if !local {
            self.global.push(now);
        }
        if !self.per_ip.contains_key(&who) && self.per_ip.len() >= self.max_ips {
            if let Some(oldest_ip) = self
                .per_ip
                .iter()
                .min_by_key(|(_, list)| list.last().copied().unwrap_or(i64::MIN))
                .map(|(ip, _)| *ip)
            {
                self.per_ip.remove(&oldest_ip);
            }
        }
        self.per_ip.entry(who).or_default().push(now);
    }
}

/// What one password try came to.
#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Limited,
    Wrong,
    Right,
}

pub struct Admin {
    password: Option<String>,
    /// Per-process random key for constant-time, length-hiding password compare.
    mac_key: [u8; 32],
    tokens: Mutex<HashMap<String, i64>>,
    limiter: Mutex<RateLimiter>,
}

impl Admin {
    pub fn new(password: Option<String>) -> Arc<Self> {
        let mut mac_key = [0u8; 32];
        let _ = getrandom::fill(&mut mac_key);
        Arc::new(Admin {
            password: password.filter(|p| !p.is_empty()),
            mac_key,
            tokens: Mutex::new(HashMap::new()),
            limiter: Mutex::new(RateLimiter::new(TRY_LIMIT, GLOBAL_TRY_LIMIT, MAX_TRACKED_IPS)),
        })
    }

    /// The password this server was started with, if any.
    #[cfg(test)]
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// Auth seam: whether any admin authentication provider is configured.
    pub fn configured(&self) -> bool {
        self.password.is_some()
    }

    /// Constant-time, length-hiding comparison of `candidate` against the
    /// configured admin password using HMAC-SHA1 with a per-process random key.
    fn password_matches(&self, candidate: &str) -> bool {
        let Some(expected) = self.password.as_deref() else {
            return false;
        };
        ct_hmac_eq(&self.mac_key, candidate.as_bytes(), expected.as_bytes())
    }

    /// A fresh cookie token, 32 random bytes in hex. Returns an error if OS
    /// randomness is unavailable (never falls back to clock-based tokens).
    async fn mint(&self) -> Result<String, &'static str> {
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_err() {
            return Err("system randomness unavailable");
        }
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut tokens = self.tokens.lock().await;
        let now = crate::recorder::now_ms();
        tokens.retain(|_, expires| *expires > now);
        tokens.insert(token.clone(), now + TOKEN_MS);
        Ok(token)
    }

    /// Auth seam: whether `headers` carries a valid admin session.
    pub async fn authorize(&self, headers: &HeaderMap) -> bool {
        self.allowed(headers).await
    }

    /// Whether `headers` carries a live token.
    async fn allowed(&self, headers: &HeaderMap) -> bool {
        let Some(token) = cookie(headers, "muara_admin") else { return false };
        let mut tokens = self.tokens.lock().await;
        let now = crate::recorder::now_ms();
        match tokens.get(&token) {
            Some(expires) if *expires > now => true,
            _ => {
                tokens.remove(&token);
                false
            }
        }
    }

    async fn forget(&self, headers: &HeaderMap) {
        if let Some(token) = cookie(headers, "muara_admin") {
            self.tokens.lock().await.remove(&token);
        }
    }

    /// One try at the password. The limit check, the comparison and the count of
    /// a failure happen under one lock, so a burst of guesses cannot all pass the
    /// check before any of them is counted.
    async fn attempt(&self, who: IpAddr, local: bool, candidate: &str, now: i64) -> Attempt {
        let mut limiter = self.limiter.lock().await;
        if limiter.too_many(who, local, now) {
            return Attempt::Limited;
        }
        if !self.password_matches(candidate) {
            limiter.note_failure(who, local, now);
            return Attempt::Wrong;
        }
        Attempt::Right
    }
}

/// Constant-time byte comparison via HMAC-SHA1 with `key` so neither content
/// nor length leaks through timing.
fn ct_hmac_eq(key: &[u8; 32], a: &[u8], b: &[u8]) -> bool {
    let mut ma = HmacSha1::new_from_slice(key).expect("HMAC takes any key size");
    ma.update(a);
    let da = ma.finalize().into_bytes();

    let mut mb = HmacSha1::new_from_slice(key).expect("HMAC takes any key size");
    mb.update(b);
    let db = mb.finalize().into_bytes();

    let mut diff = 0u8;
    for (&x, &y) in da.iter().zip(db.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

/// Resolve the real caller IP: trust `cf-connecting-ip` ONLY when the TCP peer
/// is loopback (cloudflared on-device), and never trust `X-Forwarded-For`.
pub(crate) fn caller(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    if is_loopback(peer) {
        if let Some(ip) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .and_then(|s| s.parse::<IpAddr>().ok())
        {
            return ip;
        }
    }
    peer.ip()
}

/// Whether the caller is on this machine and did not come through the tunnel:
/// cloudflared also connects from loopback but always names `cf-connecting-ip`.
pub(crate) fn is_local(headers: &HeaderMap, peer: SocketAddr) -> bool {
    is_loopback(peer) && !headers.contains_key("cf-connecting-ip")
}

/// Whether the peer is this machine: `127.0.0.1` also when a dual-stack socket
/// reports it as `::ffff:127.0.0.1`.
fn is_loopback(peer: SocketAddr) -> bool {
    peer.ip().to_canonical().is_loopback()
}

/// Whether this request arrived over HTTPS through the local tunnel proxy.
fn is_https(headers: &HeaderMap, peer: SocketAddr) -> bool {
    if !is_loopback(peer) {
        return false;
    }
    if headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
    {
        return true;
    }
    headers
        .get("cf-visitor")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("\"https\""))
}

fn session_cookie(token: &str, max_age: i64, secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("muara_admin={token}; Path=/; HttpOnly; SameSite=Strict{sec}; Max-Age={max_age}")
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn refused(status: StatusCode, why: &str) -> Response {
    (status, Json(json!({ "error": why }))).into_response()
}

fn not_set() -> Response {
    refused(StatusCode::SERVICE_UNAVAILABLE, "admin password not set")
}

/// `GET /api/admin/session`: whether this browser is logged in, and whether the
/// server has a password at all.
pub async fn session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let configured = state.admin.configured();
    let locked = !configured || !state.admin.authorize(&headers).await;
    Json(json!({ "locked": locked, "configured": configured })).into_response()
}

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

/// `POST /api/admin/login`: the password for the cookie.
pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    let who = caller(&headers, peer);
    let now = crate::recorder::now_ms();
    match state.admin.attempt(who, is_local(&headers, peer), &body.password, now).await {
        Attempt::Limited => return refused(StatusCode::TOO_MANY_REQUESTS, "too many wrong passwords; try again in ten minutes"),
        Attempt::Wrong => return refused(StatusCode::UNAUTHORIZED, "wrong password"),
        Attempt::Right => {}
    }
    let token = match state.admin.mint().await {
        Ok(token) => token,
        Err(why) => return refused(StatusCode::INTERNAL_SERVER_ERROR, why),
    };
    let mut response = Json(json!({ "ok": true })).into_response();
    let cookie = session_cookie(&token, TOKEN_MS / 1000, is_https(&headers, peer));
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// `POST /api/admin/logout`.
pub async fn logout(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    state.admin.forget(&headers).await;
    let mut response = Json(json!({ "ok": true })).into_response();
    let cookie = session_cookie("", 0, is_https(&headers, peer));
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// `GET /api/admin/recorder`: what is ticked and what it holds.
pub async fn recorder(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    Json(state.recorder.status(None).await).into_response()
}

/// `PUT /api/admin/recorder`: the config the dashboard saved.
pub async fn save(State(state): State<AppState>, headers: HeaderMap, Json(config): Json<Config>) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    if let Some(why) = unknown_venues(&state, &config).await {
        return refused(StatusCode::BAD_REQUEST, &why);
    }
    match state.recorder.save(config).await {
        Ok(saved) => Json(json!({ "ok": true, "config": saved })).into_response(),
        Err(why) => refused(StatusCode::BAD_REQUEST, &why),
    }
}

/// `POST /api/admin/recorder/preview`: what a config would delete, before it is saved.
pub async fn preview(State(state): State<AppState>, headers: HeaderMap, Json(config): Json<Config>) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    if let Some(why) = config.complains() {
        return refused(StatusCode::BAD_REQUEST, &why);
    }
    let saved = state.recorder.config().await;
    let status = state.recorder.status(Some(&config)).await;
    let pairs = status["pairs"].as_array().cloned().unwrap_or_default();
    let unlisted = status["unlisted"].as_array().cloned().unwrap_or_default();
    let losing: Vec<Value> = pairs
        .iter()
        .chain(unlisted.iter())
        .filter(|p| p["bytesOver"].as_u64().is_some_and(|b| b > 0))
        .map(|p| json!({ "venue": p["venue"], "symbol": p["symbol"], "bytesOver": p["bytesOver"] }))
        .collect();
    let gone: u64 = pairs
        .iter()
        .chain(unlisted.iter())
        .filter_map(|p| p["bytesOver"].as_u64())
        .sum();
    let dropped: Vec<String> = saved
        .pairs
        .iter()
        .filter(|p| !config.pairs.iter().any(|q| q.key() == p.key()))
        .map(|p| p.key())
        .collect();
    Json(json!({ "bytesOver": gone, "pairs": losing, "unticked": dropped, "unlisted": unlisted })).into_response()
}

/// `POST /api/admin/recorder/prune`: delete past every retention now.
pub async fn prune(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    let (removed, bytes) = state.recorder.prune_now().await;
    Json(json!({ "ok": true, "removed": removed, "bytes": bytes })).into_response()
}

/// `GET /api/admin/options-recorder`: separate Options snapshot + Dealer Flow recorder status.
pub async fn options_recorder(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    let book_assets = crate::options_feed::OptionsStore::book_optionable_assets(&state.recorder).await;
    Json(state.options.recorder_status(book_assets).await).into_response()
}

/// `PUT /api/admin/options-recorder`: save independent Options recorder config (separate from orderbook data).
pub async fn save_options_recorder(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(config): Json<crate::options_feed::OptionsRecorderConfig>,
) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    match state.options.save_recorder_config(config).await {
        Ok(saved) => Json(json!({ "ok": true, "config": saved })).into_response(),
        Err(why) => refused(StatusCode::BAD_REQUEST, &why),
    }
}

/// `POST /api/admin/options-recorder/prune`: prune expired Options snapshots and Dealer Flow contracts.
pub async fn prune_options_recorder(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.admin.configured() {
        return not_set();
    }
    if !state.admin.authorize(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    let (removed, bytes) = state.options.prune_history().await;
    Json(json!({ "ok": true, "removed": removed, "bytes": bytes })).into_response()
}

/// `GET /data/rec/<venue>/<SYMBOL>/index.json`: what the recorder holds for a pair,
/// which the chart and the heatmap ask for before a day file.
pub async fn index(State(state): State<AppState>, axum::extract::Path((venue, symbol)): axum::extract::Path<(String, String)>) -> Response {
    if !safe_segment(&venue) || !safe_segment(&symbol) {
        return refused(StatusCode::BAD_REQUEST, "not a pair");
    }
    Json(state.recorder.index(&venue, &symbol).await).into_response()
}

/// The first pair naming a venue (or `bookVenue`) or symbol the catalog does not have, in plain words.
async fn unknown_venues(state: &AppState, config: &Config) -> Option<String> {
    let wire = state.catalog.wire().await;
    let Ok(value) = serde_json::from_slice::<Value>(&wire.json) else { return None };
    let Some(markets) = value.get("markets").and_then(|m| m.as_object()) else { return None };
    unknown_venues_in(markets, config)
}

fn unknown_venues_in(markets: &serde_json::Map<String, Value>, config: &Config) -> Option<String> {
    for pair in &config.pairs {
        let Some(rows) = markets.get(&pair.venue).and_then(|r| r.as_array()) else {
            return Some(format!("{} is not an exchange this build knows", pair.venue));
        };
        let symbol = pair.symbol.to_uppercase();
        let known_symbol = rows
            .iter()
            .any(|row| row.get(0).and_then(|s| s.as_str()).is_some_and(|s| s.to_uppercase() == symbol));
        if !known_symbol {
            return Some(format!("{} does not list {symbol}", pair.venue));
        }
        if pair.kinds.contains(&crate::recorder::RecordKind::Book) {
            let book_venue = pair.book_venue();
            if book_venue != pair.venue {
                let Some(book_rows) = markets.get(book_venue).and_then(|r| r.as_array()) else {
                    return Some(format!("{book_venue} is not an exchange this build knows"));
                };
                let known_book_symbol = book_rows
                    .iter()
                    .any(|row| row.get(0).and_then(|s| s.as_str()).is_some_and(|s| s.to_uppercase() == symbol));
                if !known_book_symbol {
                    return Some(format!("{book_venue} does not list {symbol}"));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn peer(s: &str) -> SocketAddr {
        SocketAddr::new(ip(s), 12345)
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        let cookie = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
        if !cookie.is_empty() {
            map.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        }
        map
    }

    #[test]
    fn a_cookie_is_found_beside_others() {
        assert_eq!(cookie(&headers(&[("a", "1"), ("muara_admin", "deadbeef")]), "muara_admin").as_deref(), Some("deadbeef"));
        assert_eq!(cookie(&headers(&[("other", "1")]), "muara_admin"), None);
        assert_eq!(cookie(&HeaderMap::new(), "muara_admin"), None);
    }

    #[test]
    fn five_wrong_answers_close_the_door_for_that_address_only() {
        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let now = 1_000_000;
            for i in 0..TRY_LIMIT {
                assert_eq!(admin.attempt(ip("1.2.3.4"), false, "guess", now).await, Attempt::Wrong, "try {i}");
            }
            assert_eq!(admin.attempt(ip("1.2.3.4"), false, "secret", now).await, Attempt::Limited);
            assert_eq!(admin.attempt(ip("5.6.7.8"), false, "secret", now).await, Attempt::Right, "another address still knocks");
            assert_eq!(admin.attempt(ip("1.2.3.4"), false, "secret", now + TRY_WINDOW_MS + 1).await, Attempt::Right, "and the door reopens");
        });
    }

    #[test]
    fn a_minted_token_opens_the_door_and_logging_out_shuts_it() {
        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let token = admin.mint().await.unwrap();
            assert_eq!(token.len(), 64);
            let map = headers(&[("muara_admin", &token)]);
            assert!(admin.allowed(&map).await);
            admin.forget(&map).await;
            assert!(!admin.allowed(&map).await);
        });
    }

    #[test]
    fn a_server_without_a_password_locks_everything() {
        let admin = Admin::new(None);
        assert_eq!(admin.password(), None);
        assert!(!admin.configured());
        assert!(Admin::new(Some(String::new())).password().is_none());
    }

    #[test]
    fn spoofed_x_forwarded_for_does_not_bypass_rate_limit() {
        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let now = 1_000_000;
            // Attacker behind cloudflared (loopback peer) rotates X-Forwarded-For on every try.
            for i in 0..TRY_LIMIT {
                let mut map = HeaderMap::new();
                map.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
                map.insert("x-forwarded-for", HeaderValue::from_str(&format!("10.0.0.{i}, 9.9.9.9")).unwrap());
                let who = caller(&map, peer("127.0.0.1"));
                assert_eq!(who, ip("9.9.9.9"), "X-Forwarded-For must be ignored");
                assert_eq!(admin.attempt(who, false, "guess", now).await, Attempt::Wrong);
            }
            let mut next = HeaderMap::new();
            next.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
            next.insert("x-forwarded-for", HeaderValue::from_static("10.0.0.99, 9.9.9.9"));
            assert_eq!(admin.attempt(caller(&next, peer("127.0.0.1")), false, "guess", now).await, Attempt::Limited, "still rate-limited despite spoofed XFF");
        });
    }

    #[test]
    fn cf_connecting_ip_is_trusted_only_from_loopback_peer() {
        let mut map = HeaderMap::new();
        map.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        assert_eq!(caller(&map, peer("127.0.0.1")), ip("9.9.9.9"));
        assert_eq!(caller(&map, peer("::1")), ip("9.9.9.9"));
        // Direct non-loopback peer spoofing cf-connecting-ip: MUST use socket peer IP!
        assert_eq!(caller(&map, peer("203.0.113.5")), ip("203.0.113.5"));
        // Garbage cf-connecting-ip on loopback falls back to peer IP.
        map.insert("cf-connecting-ip", HeaderValue::from_static("not-an-ip"));
        assert_eq!(caller(&map, peer("127.0.0.1")), ip("127.0.0.1"));
    }

    #[test]
    fn a_v4_mapped_loopback_peer_is_this_machine() {
        // A dual-stack socket reports 127.0.0.1 as ::ffff:127.0.0.1.
        let mapped = peer("::ffff:127.0.0.1");
        assert!(is_local(&HeaderMap::new(), mapped), "the machine itself, over a dual-stack socket");
        let mut tunneled = HeaderMap::new();
        tunneled.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        assert!(!is_local(&tunneled, mapped), "the tunnel names its caller");
        assert_eq!(caller(&tunneled, mapped), ip("9.9.9.9"), "and is believed when it connects from loopback");
        assert_eq!(caller(&HeaderMap::new(), mapped), ip("::ffff:127.0.0.1"));
        // Only the machine's own address is canonicalized to loopback.
        assert!(!is_local(&HeaderMap::new(), peer("::ffff:203.0.113.5")));
        let mut spoof = HeaderMap::new();
        spoof.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        assert_eq!(caller(&spoof, peer("::ffff:203.0.113.5")), ip("::ffff:203.0.113.5"), "a stranger's header is not believed");
    }

    #[test]
    fn global_failure_bucket_trips_across_distinct_ips() {
        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let now = 2_000_000;
            for i in 0..GLOBAL_TRY_LIMIT {
                let addr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, (i as u8) + 1));
                assert_eq!(admin.attempt(addr, false, "guess", now).await, Attempt::Wrong, "before global cap at {i}");
            }
            let fresh = ip("203.0.113.200");
            assert_eq!(admin.attempt(fresh, false, "secret", now).await, Attempt::Limited, "global bucket trips even for a brand-new IP");
            assert_eq!(admin.attempt(fresh, false, "secret", now + TRY_WINDOW_MS + 1).await, Attempt::Right, "reopens after window");
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_concurrent_burst_gets_no_more_than_the_limit() {
        let admin = Admin::new(Some("secret".into()));
        let tries: Vec<_> = (0..100)
            .map(|_| {
                let admin = Arc::clone(&admin);
                tokio::spawn(async move { admin.attempt(ip("1.2.3.4"), false, "guess", 1_000).await })
            })
            .collect();
        let mut wrong = 0;
        for one in tries {
            wrong += usize::from(one.await.unwrap() == Attempt::Wrong);
        }
        assert_eq!(wrong, TRY_LIMIT);
    }

    #[test]
    fn a_local_admin_is_not_locked_out_by_strangers_but_still_has_its_own_limit() {
        let mut tunneled = HeaderMap::new();
        tunneled.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        assert!(!is_local(&tunneled, peer("127.0.0.1")));
        assert!(!is_local(&HeaderMap::new(), peer("203.0.113.5")));
        assert!(is_local(&HeaderMap::new(), peer("127.0.0.1")));

        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let now = 3_000_000;
            for i in 0..GLOBAL_TRY_LIMIT {
                let addr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, (i as u8) + 1));
                admin.attempt(addr, false, "guess", now).await;
            }
            assert_eq!(admin.attempt(ip("127.0.0.1"), true, "secret", now).await, Attempt::Right);
            for _ in 0..TRY_LIMIT {
                assert_eq!(admin.attempt(ip("127.0.0.1"), true, "guess", now).await, Attempt::Wrong);
            }
            assert_eq!(admin.attempt(ip("127.0.0.1"), true, "secret", now).await, Attempt::Limited);
        });
    }

    #[test]
    fn constant_time_password_compare_handles_equal_unequal_and_different_lengths() {
        let admin = Admin::new(Some("correct-horse-battery-staple".into()));
        assert!(admin.password_matches("correct-horse-battery-staple"));
        assert!(!admin.password_matches("correct-horse-battery-staplX"));
        assert!(!admin.password_matches("short"));
        assert!(!admin.password_matches(""));
        assert!(!admin.password_matches("correct-horse-battery-staple-extra"));
    }

    #[test]
    fn rate_limit_map_drops_stale_entries_and_stays_capped() {
        let mut limiter = RateLimiter::new(TRY_LIMIT, 1000, 4);
        let now = 5_000_000;
        for i in 1..=10u8 {
            limiter.note_failure(IpAddr::V4(Ipv4Addr::new(1, 1, 1, i)), false, now + i64::from(i));
            assert!(limiter.per_ip.len() <= 4, "map never exceeds cap");
        }
        assert_eq!(limiter.per_ip.len(), 4);
        // Checking an unseen IP must not allocate a map entry.
        assert!(!limiter.too_many(ip("8.8.8.8"), false, now + 20));
        assert_eq!(limiter.per_ip.len(), 4);
        // After the window expires, stale entries are dropped.
        assert!(!limiter.too_many(ip("8.8.8.8"), false, now + TRY_WINDOW_MS + 100));
        assert!(limiter.per_ip.is_empty(), "all stale entries purged");
    }

    #[test]
    fn https_sets_secure_cookie_attribute() {
        let mut map = HeaderMap::new();
        assert!(!is_https(&map, peer("127.0.0.1")));
        assert!(!session_cookie("abc", 60, false).contains("; Secure"));

        map.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(is_https(&map, peer("127.0.0.1")));
        assert!(!is_https(&map, peer("203.0.113.1")), "non-loopback proxy header not trusted");
        assert!(session_cookie("abc", 60, true).contains("; Secure"));

        let mut cf = HeaderMap::new();
        cf.insert("cf-visitor", HeaderValue::from_static(r#"{"scheme":"https"}"#));
        assert!(is_https(&cf, peer("127.0.0.1")));
    }

    #[test]
    fn index_path_validation_rejects_dot_dot_and_hidden_segments() {
        assert!(safe_segment("binance-perp"));
        assert!(safe_segment("BTCUSDT"));
        assert!(safe_segment("BTC.USDT_1"));
        for bad in ["", ".", "..", "a..b", ".hidden", "../etc", "a/b", "BTC USDT"] {
            assert!(!safe_segment(bad), "{bad} must be rejected");
        }
    }

    #[test]
    fn unknown_venues_validates_book_venue_and_symbol() {
        use crate::recorder::{KindRetention, PairConfig, RecordKind, Retention};
        let wire: Value = json!({
            "binance-perp": [["BTCUSDT", "BTC", "USDT", 1], ["ONLYBINANCEUSDT", "ONLY", "USDT", 4]],
            "bybit-spot": [["BTCUSDT", "BTC", "USDT", 1]],
        });
        let markets = wire.as_object().unwrap();

        let make_cfg = |symbol: &str, book_venue: Option<&str>, kinds: Vec<RecordKind>| Config {
            pairs: vec![PairConfig {
                venue: "binance-perp".into(),
                symbol: symbol.into(),
                kinds,
                book_venue: book_venue.map(String::from),
                floor: 10_000.0,
                retention: None,
                kind_retention: KindRetention::default(),
            }],
            retention: Retention::OneWeek,
            kind_retention: KindRetention::default(),
        };

        // Listed on both venue and book_venue: accepted.
        assert_eq!(unknown_venues_in(markets, &make_cfg("BTCUSDT", Some("bybit-spot"), vec![RecordKind::Book])), None);
        // Listed on binance-perp, NOT listed on bybit-spot: rejected when book is ticked.
        let err = unknown_venues_in(markets, &make_cfg("ONLYBINANCEUSDT", Some("bybit-spot"), vec![RecordKind::Book])).unwrap();
        assert!(err.contains("bybit-spot") && err.contains("ONLYBINANCEUSDT"), "{err}");
        // Unknown book_venue exchange: rejected when book is ticked.
        let err = unknown_venues_in(markets, &make_cfg("BTCUSDT", Some("ghost-spot"), vec![RecordKind::Book])).unwrap();
        assert!(err.contains("ghost-spot"), "{err}");
        // Book not ticked: book_venue is not required to list the symbol.
        assert_eq!(unknown_venues_in(markets, &make_cfg("ONLYBINANCEUSDT", Some("bybit-spot"), vec![RecordKind::Trades])), None);
    }
}
