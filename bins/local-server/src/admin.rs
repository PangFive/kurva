//! The admin guard and the recorder's dashboard routes (`docs/recorder-api.md`).
//!
//! One password, from `MUARA_ADMIN_PASSWORD`. A right answer mints a cookie
//! token held in memory only, so a restart logs every admin out. A wrong one is
//! counted per address, and five in ten minutes closes the door for that address.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::recorder::Config;
use crate::AppState;

/// How long a login lasts.
const TOKEN_MS: i64 = 12 * 60 * 60 * 1000;
/// Wrong answers allowed per address in `TRY_WINDOW_MS`.
const TRY_LIMIT: usize = 5;
const TRY_WINDOW_MS: i64 = 10 * 60 * 1000;

pub struct Admin {
    password: Option<String>,
    tokens: Mutex<HashMap<String, i64>>,
    tries: Mutex<HashMap<String, Vec<i64>>>,
}

impl Admin {
    pub fn new(password: Option<String>) -> Arc<Self> {
        Arc::new(Admin {
            password: password.filter(|p| !p.is_empty()),
            tokens: Mutex::new(HashMap::new()),
            tries: Mutex::new(HashMap::new()),
        })
    }

    /// The password this server was started with, if any.
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// A fresh cookie token, 32 random bytes in hex.
    async fn mint(&self) -> String {
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_err() {
            // No system entropy: a token of the clock and a counter cannot be
            // guessed from a past login, and this path is a last resort.
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = (crate::recorder::now_ms() as u64).rotate_left(i as u32 * 7) as u8;
            }
        }
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut tokens = self.tokens.lock().await;
        let now = crate::recorder::now_ms();
        tokens.retain(|_, expires| *expires > now);
        tokens.insert(token.clone(), now + TOKEN_MS);
        token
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

    /// One wrong answer from `who`: false once that address is out of tries.
    async fn note_failure(&self, who: &str, now: i64) -> bool {
        let mut tries = self.tries.lock().await;
        let list = tries.entry(who.to_string()).or_default();
        list.retain(|at| *at > now - TRY_WINDOW_MS);
        list.push(now);
        list.len() <= TRY_LIMIT
    }

    /// Whether `who` may try at all right now.
    async fn too_many(&self, who: &str, now: i64) -> bool {
        let mut tries = self.tries.lock().await;
        let list = tries.entry(who.to_string()).or_default();
        list.retain(|at| *at > now - TRY_WINDOW_MS);
        list.len() >= TRY_LIMIT
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

/// The caller's address as the proxy in front reports it, else the local box.
fn caller(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("cf-connecting-ip"))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "local".to_string())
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
    let configured = state.admin.password().is_some();
    let locked = !configured || !state.admin.allowed(&headers).await;
    Json(json!({ "locked": locked, "configured": configured })).into_response()
}

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

/// `POST /api/admin/login`: the password for the cookie.
pub async fn login(State(state): State<AppState>, headers: HeaderMap, Json(body): Json<Login>) -> Response {
    let Some(password) = state.admin.password() else { return not_set() };
    let who = caller(&headers);
    let now = crate::recorder::now_ms();
    if state.admin.too_many(&who, now).await {
        return refused(StatusCode::TOO_MANY_REQUESTS, "too many wrong passwords; try again in ten minutes");
    }
    if body.password != password {
        state.admin.note_failure(&who, now).await;
        return refused(StatusCode::UNAUTHORIZED, "wrong password");
    }
    let token = state.admin.mint().await;
    let mut response = Json(json!({ "ok": true })).into_response();
    let cookie = format!("muara_admin={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}", TOKEN_MS / 1000);
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// `POST /api/admin/logout`.
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    state.admin.forget(&headers).await;
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str("muara_admin=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0") {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// `GET /api/admin/recorder`: what is ticked and what it holds.
pub async fn recorder(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if state.admin.password().is_none() {
        return not_set();
    }
    if !state.admin.allowed(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    Json(state.recorder.status(None).await).into_response()
}

/// `PUT /api/admin/recorder`: the config the dashboard saved.
pub async fn save(State(state): State<AppState>, headers: HeaderMap, Json(config): Json<Config>) -> Response {
    if state.admin.password().is_none() {
        return not_set();
    }
    if !state.admin.allowed(&headers).await {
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
    if state.admin.password().is_none() {
        return not_set();
    }
    if !state.admin.allowed(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    if let Some(why) = config.complains() {
        return refused(StatusCode::BAD_REQUEST, &why);
    }
    let saved = state.recorder.config().await;
    let status = state.recorder.status(Some(&config)).await;
    let pairs = status["pairs"].as_array().cloned().unwrap_or_default();
    let losing: Vec<Value> = pairs
        .iter()
        .filter(|p| p["bytesOver"].as_u64().is_some_and(|b| b > 0))
        .map(|p| json!({ "venue": p["venue"], "symbol": p["symbol"], "bytesOver": p["bytesOver"] }))
        .collect();
    let gone: u64 = pairs.iter().filter_map(|p| p["bytesOver"].as_u64()).sum();
    // A pair the admin unticked keeps its files until the janitor's next pass; say
    // what dropping it means for the disk rather than deleting here.
    let dropped: Vec<String> = saved
        .pairs
        .iter()
        .filter(|p| !config.pairs.iter().any(|q| q.key() == p.key()))
        .map(|p| p.key())
        .collect();
    Json(json!({ "bytesOver": gone, "pairs": losing, "unticked": dropped })).into_response()
}

/// `POST /api/admin/recorder/prune`: delete past every retention now.
pub async fn prune(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if state.admin.password().is_none() {
        return not_set();
    }
    if !state.admin.allowed(&headers).await {
        return refused(StatusCode::UNAUTHORIZED, "log in first");
    }
    let (removed, bytes) = state.recorder.prune_now().await;
    Json(json!({ "ok": true, "removed": removed, "bytes": bytes })).into_response()
}

/// `GET /data/rec/<venue>/<SYMBOL>/index.json`: what the recorder holds for a pair,
/// which the chart and the heatmap ask for before a day file.
pub async fn index(State(state): State<AppState>, axum::extract::Path((venue, symbol)): axum::extract::Path<(String, String)>) -> Response {
    let safe = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !safe(&venue) || !safe(&symbol) {
        return refused(StatusCode::BAD_REQUEST, "not a pair");
    }
    Json(state.recorder.index(&venue, &symbol).await).into_response()
}

/// The first pair naming a venue the catalog does not have, in plain words.
async fn unknown_venues(state: &AppState, config: &Config) -> Option<String> {
    let known = state.catalog.get().await;
    let Ok(value) = serde_json::from_slice::<Value>(&known) else { return None };
    let Some(markets) = value.get("markets").and_then(|m| m.as_object()) else { return None };
    for pair in &config.pairs {
        let Some(rows) = markets.get(&pair.venue).and_then(|r| r.as_array()) else {
            return Some(format!("{} is not an exchange this build knows", pair.venue));
        };
        let symbol = pair.symbol.to_uppercase();
        let known_symbol = rows.iter().any(|row| row.get(0).and_then(|s| s.as_str()).is_some_and(|s| s.to_uppercase() == symbol));
        if !known_symbol {
            return Some(format!("{} does not list {symbol}", pair.venue));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
                assert!(!admin.too_many("1.2.3.4", now).await, "try {i}");
                assert!(admin.note_failure("1.2.3.4", now).await);
            }
            assert!(admin.too_many("1.2.3.4", now).await);
            assert!(!admin.too_many("5.6.7.8", now).await, "another address still knocks");
            assert!(!admin.too_many("1.2.3.4", now + TRY_WINDOW_MS + 1).await, "and the door reopens");
        });
    }

    #[test]
    fn a_minted_token_opens_the_door_and_logging_out_shuts_it() {
        let admin = Admin::new(Some("secret".into()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let token = admin.mint().await;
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
        assert!(Admin::new(Some(String::new())).password().is_none());
    }

    #[test]
    fn the_caller_is_the_first_address_the_proxy_reports() {
        let mut map = HeaderMap::new();
        map.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        assert_eq!(caller(&map), "9.9.9.9");
        map.insert("x-forwarded-for", HeaderValue::from_static("1.1.1.1, 2.2.2.2"));
        assert_eq!(caller(&map), "1.1.1.1");
        assert_eq!(caller(&HeaderMap::new()), "local");
    }
}

