//! Alerts: what `/api/alerts` keeps, what makes one valid, and the limits on
//! those the server watches with no page open (`server: true`).
//!
//! An alert is a JSON object with unknown fields kept. `kind` says what it
//! weighs; absent or "price" is a level on the live price.
//!
//! ```text
//! price   {market, price, condition, repeat?}      `price` may be sent as
//!                                                  {"v":1,"condition":"crossing_up","level":75000,"repeat":true}
//!                                                  and is kept as the three fields
//! rule    {market | markets, timeframe, rule}      rule as `muara_rules_wasm::read_rule` reads it
//! script  {market, timeframe, script:{src,inputs}} a Frost Script with an alert()
//! ```
//!
//! The server weighs price alerts (`alert_watch`) and rule alerts (`rule_watch`);
//! a script alert is a page's own, and `server: true` on one is refused.
//!
//! `state` is the watcher's own memory of an alert and `addr` what a server
//! alert is counted under, a keyed hash of the caller's address (`AddrKey`): no
//! client sets either, and `addr` is never answered.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::Path as FsPath;

use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use muara_core::rules::price::{PriceAlert, EVERY_TIME_GAP_MS};
use muara_core::{ChartTimeframe, Interval};
use muara_venues::{MarketRef, Venue};
use serde_json::{json, Map, Value};
use sha1::Sha1;

use crate::admission::{rate_key, Caller};
use crate::store::{
    backup_path, json_exceeds_depth, now_ms, rewrite_store_and_backup, StoreData, MAX_ALERT_BYTES, MAX_ALERT_LOG_PER_OWNER,
    MAX_JSON_DEPTH, MAX_OTHER_ALERTS_PER_OWNER, MAX_PRICE_ALERTS_PER_OWNER,
};
use crate::{bad_depth_response, owner_id, save, save_added, save_by, AppState};

/// Active server price alerts one owner holds.
pub(crate) const MAX_SERVER_PRICE_PER_OWNER: usize = 50;
/// Active server rule and script alerts one owner holds.
pub(crate) const MAX_SERVER_STUDY_PER_OWNER: usize = 20;
/// Markets weighed for one owner's active server rule and script alerts: what a
/// watchlist costs the server is its markets, not its one alert.
pub(crate) const MAX_SERVER_MARKETS_PER_OWNER: usize = 60;
/// Active server alerts of one address, whatever owners it names.
pub(crate) const MAX_SERVER_PER_IP: usize = 100;
/// Markets weighed for the active server rule and script alerts of one address,
/// whatever owners it names: four addresses to fill the server's.
pub(crate) const MAX_SERVER_MARKETS_PER_IP: usize = 150;
/// Active server price alerts on the whole server. A caller on this machine is not held to it.
pub(crate) const MAX_SERVER_PRICE_TOTAL: usize = 3_000;
/// Markets weighed for active server rule and script alerts, on the whole server.
/// A caller on this machine is not held to it, so strangers filling it never lock out the owner.
pub(crate) const MAX_SERVER_SUBSCRIPTIONS: usize = 600;
/// Markets one rule alert names.
pub(crate) const MAX_WATCHLIST: usize = 50;
/// What `PATCH /api/alerts/{id}` reads of a body: a patch is under `MAX_ALERT_BYTES`
/// once parsed, and a stop is a few bytes.
pub(crate) const MAX_PATCH_BODY: usize = 32 * 1024;
/// Days an owner may go unheard from before their server alerts are stopped.
pub(crate) const SERVER_ALERT_IDLE_DAYS: i64 = 30;
/// An owner's last visit is noted no oftener than this, so a busy page writes nothing.
const SEEN_STEP_MS: i64 = 60 * 60 * 1000;
/// How often the server alerts of absent owners are looked for.
const EXPIRY_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// The longest timeframe name kept for an alert only a page weighs.
const MAX_TIMEFRAME_CHARS: usize = 16;

/// Protected alert keys that cannot be overwritten or injected via `PATCH /api/alerts/{id}`.
///
/// Note on PATCH behaviour: by design, `PATCH /api/alerts/{id}` accepts and merges any
/// *unprotected* key (`market`, `price`, `startPrice`, `condition`, `message`, `style`,
/// `active`, and arbitrary client/rule fields) so new alert types round-trip without
/// server schema lockstep. Only the server-managed identity, ownership, lifecycle,
/// watcher and log keys listed here are blocked from being patched.
const PROTECTED_ALERT_PATCH_KEYS: &[&str] = &[
    "id",
    "owner",
    "createdAt",
    "log",
    "triggered",
    "triggeredAt",
    "triggerPrice",
    "state",
    "addr",
];

/// The keys that say what an alert watches: a patch of one is validated, and a
/// change to one starts the watcher's `state` afresh.
const CONTENT_KEYS: &[&str] = &["kind", "server", "market", "markets", "rule", "price", "condition", "repeat", "script", "timeframe"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Price,
    Rule,
    Script,
}

/// `None` for a kind of a page's own, which the server keeps and does not read.
pub(crate) fn kind_of(alert: &Value) -> Option<Kind> {
    match alert.get("kind").and_then(Value::as_str) {
        None | Some("") | Some("price") => Some(Kind::Price),
        Some("rule") => Some(Kind::Rule),
        Some("script") => Some(Kind::Script),
        Some(_) => None,
    }
}

/// Which of an owner's two buckets an alert is counted in.
pub(crate) fn is_price_alert(alert: &Value) -> bool {
    kind_of(alert) == Some(Kind::Price)
}

fn is_server(alert: &Value) -> bool {
    alert.get("server").and_then(Value::as_bool) == Some(true)
}

fn is_active(alert: &Value) -> bool {
    alert.get("active").and_then(Value::as_bool) == Some(true)
}

/// Whether an alert is one the server watches now, and so counts to its caps.
pub(crate) fn is_watched(alert: &Value) -> bool {
    is_server(alert) && is_active(alert)
}

pub(crate) fn id_of(alert: &Value) -> Option<i64> {
    alert.get("id").and_then(Value::as_i64)
}

/// The markets an alert names: its watchlist, else its market.
pub(crate) fn market_names(alert: &Value) -> Vec<&str> {
    alert.as_object().map(names_in).unwrap_or_default()
}

fn names_in(alert: &Map<String, Value>) -> Vec<&str> {
    match alert.get("markets").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list.iter().filter_map(Value::as_str).collect(),
        _ => alert.get("market").and_then(Value::as_str).into_iter().collect(),
    }
}

/// The venues the server has a watcher for.
fn served_venue(venue: Venue) -> bool {
    matches!(venue, Venue::BinanceSpot | Venue::BinancePerp | Venue::BybitSpot | Venue::BybitPerp)
}

/// The price alert a stored or sent alert asks for.
pub(crate) fn price_alert(alert: &Map<String, Value>) -> Result<PriceAlert, String> {
    let body = match alert.get("price") {
        Some(sent @ Value::Object(_)) => sent.to_string(),
        level => {
            let repeat = match alert.get("repeat") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("repeat must be true or false".into()),
            };
            json!({ "v": 1, "condition": alert.get("condition"), "level": level, "repeat": repeat }).to_string()
        }
    };
    muara_rules_wasm::read_price_alert(&body).map_err(|e| format!("price: {}: {}", e.what, e.token))
}

fn check_script(script: Option<&Value>) -> Result<(), String> {
    let src = script
        .and_then(|s| s.get("src"))
        .and_then(Value::as_str)
        .ok_or("script must be {\"src\": text, \"inputs\": numbers}")?;
    match script.and_then(|s| s.get("inputs")) {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) if list.len() <= muara_frost_script::MAX_INPUTS && list.iter().all(Value::is_number) => {}
        Some(_) => return Err(format!("script.inputs must be at most {} numbers", muara_frost_script::MAX_INPUTS)),
    }
    let described = muara_frost_script::describe(src).map_err(|e| format!("script: {e}"))?;
    if described.alerts == 0 {
        return Err("script: it has no alert(condition, \"Text\") to be told of".into());
    }
    Ok(())
}

/// Check an alert as it would be kept, and write it the one way: a price sent as
/// price JSON becomes `price`, `condition` and `repeat`, a watchlist names each
/// market once and `market` is its first. The error is the 400's text.
fn validate(alert: &mut Map<String, Value>) -> Result<(), String> {
    let server = match alert.get("server") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("server must be true or false".into()),
    };
    if !matches!(alert.get("kind"), None | Some(Value::Null | Value::String(_))) {
        return Err("kind must be text".into());
    }
    let kind = match alert.get("kind").and_then(Value::as_str) {
        None | Some("") | Some("price") => Kind::Price,
        Some("rule") => Kind::Rule,
        Some("script") => Kind::Script,
        Some(_) if server => return Err("server alerts: kind must be price, rule or script".into()),
        Some(_) => return Ok(()),
    };
    if server && kind == Kind::Script {
        return Err("server script alerts are not available yet".into());
    }

    let listed = match alert.get("markets") {
        None => None,
        Some(Value::Null) => {
            alert.remove("markets");
            None
        }
        Some(Value::Array(list)) => {
            let mut names: Vec<String> = Vec::new();
            for market in list {
                let name = market.as_str().ok_or("markets must be a list of venue:SYMBOL")?;
                if !names.iter().any(|n| n == name) {
                    names.push(name.to_string());
                }
                if names.len() > MAX_WATCHLIST {
                    return Err(format!("a watchlist alert names at most {MAX_WATCHLIST} markets"));
                }
            }
            if names.is_empty() {
                return Err("markets must name at least one market".into());
            }
            if names.len() > 1 && kind != Kind::Rule {
                return Err("only a rule alert may name more than one market".into());
            }
            Some(names)
        }
        Some(_) => return Err("markets must be a list of venue:SYMBOL".into()),
    };
    // A price alert only a page weighs keeps whatever name its page knows the market by.
    let check_names = server || kind != Kind::Price || listed.is_some();
    if let Some(names) = listed {
        alert.insert("market".into(), json!(names[0]));
        alert.insert("markets".into(), json!(names));
    }
    if check_names {
        let unnamed = || "market must be venue:SYMBOL, such as bybit-perp:BTCUSDT".to_string();
        let names = names_in(alert);
        if names.is_empty() {
            return Err(unnamed());
        }
        for name in names {
            let market = MarketRef::parse(name).ok_or_else(unnamed)?;
            if server && !served_venue(market.venue) {
                return Err("server alerts: Binance or Bybit only".into());
            }
        }
    }

    let bybit_only = names_in(alert).iter().all(|n| MarketRef::parse(n).is_some_and(|m| matches!(m.venue, Venue::BybitSpot | Venue::BybitPerp)));
    match kind {
        Kind::Price => {
            let read = price_alert(alert)?;
            if alert.get("price").is_some_and(Value::is_object) {
                alert.insert("repeat".into(), json!(read.repeat));
            }
            alert.insert("price".into(), json!(read.level));
            alert.insert("condition".into(), json!(read.condition.as_str()));
        }
        Kind::Rule | Kind::Script => {
            let timeframe = alert.get("timeframe").and_then(Value::as_str).filter(|t| !t.is_empty() && t.len() <= MAX_TIMEFRAME_CHARS);
            if server && timeframe.and_then(ChartTimeframe::parse).is_none() {
                return Err("server alerts: timeframe must be 1m or longer, such as 15m or 4h".into());
            }
            if timeframe.is_none() {
                return Err("timeframe is required, such as 15m or 4h".into());
            }
            if kind == Kind::Rule {
                let rule = alert.get("rule").filter(|r| r.is_object()).ok_or("rule must be a rule object")?;
                let (rule, _) = muara_rules_wasm::read_rule_at(&rule.to_string()).map_err(|e| format!("rule: {}: {}", e.what, e.token))?;
                // The engine reads exchange intervals only; a page folds longer timeframes itself.
                let interval = timeframe.and_then(Interval::parse);
                if server && interval.is_none() {
                    return Err("server alerts: a rule is weighed on 1m 5m 15m 30m 1h 2h 4h 6h 12h 1d 1w or 1M bars".into());
                }
                // Refuses a rule that can never fire; one that is silent part of the time is taken.
                rule.alert_check(interval).map_err(|e| format!("rule: {}: {}", e.what, e.token))?;
                // Its rows would never fire there: the delta of such a bar is only estimated.
                if server && bybit_only && crate::rule_watch::reads_flow(&rule) {
                    return Err("server alerts: Bybit sends no taker volume, so a rule on volume delta or CVD is not weighed there".into());
                }
            } else {
                check_script(alert.get("script"))?;
            }
        }
    }
    Ok(())
}

/// What makes two alerts of one owner the same one: kind, markets and what is
/// weighed there. `None` for a kind the server does not read.
fn signature(alert: &Value) -> Option<(Kind, Vec<&str>, String)> {
    let kind = kind_of(alert)?;
    let mut markets = market_names(alert);
    markets.sort_unstable();
    let repeat = alert.get("repeat").and_then(Value::as_bool) == Some(true);
    let timeframe = alert.get("timeframe").and_then(Value::as_str).unwrap_or("");
    let null = Value::Null;
    let field = |name| alert.get(name).unwrap_or(&null);
    let weighed = match kind {
        Kind::Price => format!("{} {:?} {repeat}", field("condition"), field("price").as_f64()),
        Kind::Rule => {
            let rule = field("rule").to_string();
            let rule = muara_rules_wasm::read_rule(&rule).map_or(rule, |r| r.to_text());
            format!("{timeframe} {repeat} {rule}")
        }
        Kind::Script => {
            let script = field("script");
            let inputs: Vec<f64> = script.get("inputs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect();
            format!("{timeframe} {repeat} {inputs:?} {}", script.get("src").unwrap_or(&null))
        }
    };
    Some((kind, markets, weighed))
}

/// Whether `owner` already has this alert running.
fn set_already(s: &StoreData, owner: &str, id: i64, next: &Value) -> bool {
    let Some(asked) = signature(next) else { return false };
    s.alerts.get(owner).into_iter().flatten().any(|a| id_of(a) != Some(id) && is_active(a) && signature(a).as_ref() == Some(&asked))
}

/// The server cap that `next`, alert `id` of `owner` asked for from `addr`
/// (`None` on this machine), would go over.
///
/// A rule or script alert costs the server one subscription per market it names,
/// so those are counted per owner and per address as well as on the whole server.
/// A caller on this machine is held to the owner's alert counts but not to the
/// address and server caps: its alerts count, and strangers cannot fill them against it.
fn over_server_cap(s: &StoreData, owner: &str, id: i64, next: &Value, addr: Option<&str>) -> Option<String> {
    let price = is_price_alert(next);
    let others = |a: &&Value| id_of(a) != Some(id) && is_watched(a);
    let mine = s.alerts.get(owner).into_iter().flatten().filter(others).filter(|a| is_price_alert(a) == price).count();
    let (most, what) = if price { (MAX_SERVER_PRICE_PER_OWNER, "price") } else { (MAX_SERVER_STUDY_PER_OWNER, "rule and script") };
    if mine >= most {
        return Some(format!("server alert limit reached: {most} server {what} alerts per owner"));
    }
    let addr = addr?;
    let all = || s.alerts.values().flatten().filter(others);
    if all().filter(|a| a.get("addr").and_then(Value::as_str) == Some(addr)).count() >= MAX_SERVER_PER_IP {
        return Some(format!("server alert limit reached: {MAX_SERVER_PER_IP} server alerts per address"));
    }
    if price {
        if all().filter(|a| is_price_alert(a)).count() >= MAX_SERVER_PRICE_TOTAL {
            return Some(format!("server alert limit reached: {MAX_SERVER_PRICE_TOTAL} server price alerts on this server"));
        }
    } else {
        let asked = market_names(next).len();
        let markets = |alerts: &mut dyn Iterator<Item = &Value>| alerts.filter(|a| !is_price_alert(a)).map(|a| market_names(a).len()).sum::<usize>();
        let of_owner = markets(&mut s.alerts.get(owner).into_iter().flatten().filter(others));
        if of_owner + asked > MAX_SERVER_MARKETS_PER_OWNER {
            return Some(format!("server alert limit reached: {MAX_SERVER_MARKETS_PER_OWNER} rule and script markets per owner"));
        }
        let of_addr = markets(&mut all().filter(|a| a.get("addr").and_then(Value::as_str) == Some(addr)));
        if of_addr + asked > MAX_SERVER_MARKETS_PER_IP {
            return Some(format!("server alert limit reached: {MAX_SERVER_MARKETS_PER_IP} rule and script markets per address"));
        }
        let held = markets(&mut all());
        if held + asked > MAX_SERVER_SUBSCRIPTIONS {
            return Some(format!("server alert limit reached: {MAX_SERVER_SUBSCRIPTIONS} rule and script markets on this server"));
        }
    }
    None
}

/// Whether a market a server alert names is one the server can watch: its symbol
/// is of the shape a Binance or Bybit symbol has, and where the server holds that
/// venue's list, in it. With no list yet (offline, or not fetched) the shape alone is asked.
const MAX_SERVER_SYMBOL_CHARS: usize = 30;

/// `^[A-Z0-9][A-Z0-9_-]{1,29}$`: also the dated futures (`BTCUSDT_241227`) and `*_PERP`
/// names the exchanges list. A dash passes this shape (`BTC-27DEC24`), but `MarketRef::parse`
/// in crates/venues refuses a symbol with one before it gets here, for now.
fn server_symbol_shape(symbol: &str) -> bool {
    let bytes = symbol.as_bytes();
    (2..=MAX_SERVER_SYMBOL_CHARS).contains(&bytes.len())
        && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit())
        && bytes[1..].iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

async fn check_markets(state: &AppState, alert: &Map<String, Value>) -> Result<(), String> {
    if alert.get("server").and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    for name in names_in(alert) {
        let Some(market) = MarketRef::parse(name) else { continue };
        if !served_venue(market.venue) {
            continue;
        }
        if !server_symbol_shape(&market.symbol) {
            return Err(format!("server alerts: {name} is not a market symbol such as BTCUSDT"));
        }
        // A listing newer than the list held is looked for, once in a while, before it is refused.
        if state.catalog.lists_or_refetch(market.venue, &market.symbol).await == Some(false) {
            return Err(format!("server alerts: {name} is not a market the exchange lists"));
        }
    }
    Ok(())
}

fn count_under(alert: &mut Value, addr: Option<&str>) {
    if let Some(map) = alert.as_object_mut() {
        match addr {
            Some(addr) => map.insert("addr".into(), json!(addr)),
            None => map.remove("addr"),
        };
    }
}

/// An alert as its owner reads it.
fn answered(mut alert: Value) -> Value {
    if let Some(map) = alert.as_object_mut() {
        map.remove("addr");
    }
    alert
}

/// Where the secret of `AddrKey` is kept in the data directory. A dotfile, which
/// `/data` does not serve.
const KEY_FILE: &str = ".alert-key";

/// The server's secret for counting a caller's address without keeping it.
pub(crate) struct AddrKey([u8; 32]);

impl AddrKey {
    /// Read the secret in `data_dir`, or make one the first time.
    pub(crate) fn load_or_create(data_dir: &FsPath) -> io::Result<Self> {
        let path = data_dir.join(KEY_FILE);
        match std::fs::read(&path) {
            Ok(bytes) => match <[u8; 32]>::try_from(bytes.as_slice()) {
                Ok(key) => {
                    keep_private(&path);
                    return Ok(Self(key));
                }
                Err(_) => tracing::warn!(path = %path.display(), "alert key is not 32 bytes; making a new one"),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| io::Error::other(format!("system randomness unavailable: {e}")))?;
        std::fs::create_dir_all(data_dir)?;
        write_key(&path, &key, || Ok(()))?;
        Ok(Self(key))
    }

    /// What stands for `ip` in the store: one tag for a whole IPv6 /48 (`rate_key`).
    fn tag(&self, ip: IpAddr) -> String {
        let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(&self.0).expect("HMAC takes any key size");
        mac.update(rate_key(ip).to_string().as_bytes());
        let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        format!("h1:{hex}")
    }
}

/// Make the key file readable by its owner alone, also when it was made before that was asked.
fn keep_private(path: &FsPath) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(path = %path.display(), error = %e, "could not make the alert key private");
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Put `key` at `path` whole or not at all: written and synced beside it, then
/// renamed over it, so a failure leaves what was there as it was, never a short file.
/// `before_rename` is where a test fails the write.
fn write_key(path: &FsPath, key: &[u8; 32], before_rename: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(key)?;
        file.sync_all()?;
        drop(file);
        keep_private(&tmp);
        before_rename()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        if let Ok(dir) = std::fs::File::open(dir) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

/// Replace every address still held in the clear with its tag. Says whether any was.
fn tag_plain_addrs(s: &mut StoreData, key: &AddrKey) -> bool {
    let mut found = false;
    for alert in s.alerts.values_mut().flatten() {
        let Some(ip) = alert.get("addr").and_then(Value::as_str).and_then(|a| a.parse::<IpAddr>().ok()) else { continue };
        alert["addr"] = json!(key.tag(ip));
        found = true;
    }
    found
}

/// Whether `bytes` holds an `"addr"` that is not a tag (`h1:…`): a plain address,
/// which only a store from before addresses were hashed has. Read as text, not parsed.
fn holds_plain_addr(bytes: &[u8]) -> bool {
    const KEY: &[u8] = b"\"addr\"";
    let mut from = 0;
    while let Some(at) = bytes[from..].windows(KEY.len()).position(|w| w == KEY) {
        let mut i = from + at + KEY.len();
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i) == Some(&b':') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            // A string that is not a tag. Anything else is no address held in the clear.
            if bytes.get(i) == Some(&b'"') && !bytes[i + 1..].starts_with(b"h1:") {
                return true;
            }
        }
        from = i.max(from + at + 1);
    }
    false
}

/// Take plain addresses out of the store just loaded from `path`, and out of its
/// file and backup. The backup is parsed only if it reads as holding one.
pub(crate) fn hide_stored_addrs(s: &mut StoreData, key: &AddrKey, path: &FsPath) {
    let held = tag_plain_addrs(s, key);
    let backed_up = std::fs::read(backup_path(path))
        .ok()
        .filter(|bytes| holds_plain_addr(bytes))
        .and_then(|bytes| serde_json::from_slice::<StoreData>(&bytes).ok())
        .is_some_and(|mut old| tag_plain_addrs(&mut old, key));
    if held || backed_up {
        if let Err(e) = rewrite_store_and_backup(path, s) {
            tracing::warn!(path = %path.display(), error = %e, "could not rewrite the store without plain addresses; the next save will try");
        } else {
            s.recount_bytes();
        }
    }
}

/// What server alerts are counted under: the tag of the caller's address. `None`
/// on this machine, which is not held to a stranger's limit.
pub(crate) struct Origin(Option<String>);

impl FromRequestParts<AppState> for Origin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let Some(&ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            return Err(refused(StatusCode::INTERNAL_SERVER_ERROR, "caller address unknown"));
        };
        if crate::admin::is_local(&parts.headers, peer) {
            return Ok(Self(None));
        }
        Ok(Self(Some(state.addr_key.tag(crate::admin::caller(&parts.headers, peer)))))
    }
}

/// Where a watcher reads: a price alert has no timeframe.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Feed {
    pub(crate) venue: Venue,
    pub(crate) symbol: String,
    pub(crate) timeframe: Option<ChartTimeframe>,
}

/// One alert to weigh on a feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Watched {
    pub(crate) owner: String,
    pub(crate) id: i64,
    pub(crate) kind: Kind,
}

/// The active server alerts, by the feed each is weighed on: the least a watcher
/// has to subscribe to. A watchlist is listed under each of its markets.
pub(crate) fn server_watches(s: &StoreData) -> BTreeMap<Feed, Vec<Watched>> {
    let mut out: BTreeMap<Feed, Vec<Watched>> = BTreeMap::new();
    for (owner, alerts) in &s.alerts {
        for alert in alerts.iter().filter(|a| is_watched(a)) {
            let (Some(id), Some(kind)) = (id_of(alert), kind_of(alert)) else { continue };
            let timeframe = match kind {
                Kind::Price => None,
                Kind::Rule | Kind::Script => match alert.get("timeframe").and_then(Value::as_str).and_then(ChartTimeframe::parse) {
                    Some(timeframe) => Some(timeframe),
                    None => continue,
                },
            };
            for market in market_names(alert).into_iter().filter_map(MarketRef::parse).filter(|m| served_venue(m.venue)) {
                let feed = Feed { venue: market.venue, symbol: market.symbol, timeframe };
                out.entry(feed).or_default().push(Watched { owner: owner.clone(), id, kind });
            }
        }
    }
    for watched in out.values_mut() {
        watched.sort_unstable_by_key(|w| w.id);
    }
    out
}

// ------------------------------------------------- owners who stay away

/// Milliseconds an owner may go unheard from.
const IDLE_MS: i64 = SERVER_ALERT_IDLE_DAYS * 24 * 60 * 60 * 1000;

/// What the log says of an alert stopped for it.
fn idle_stop_message() -> String {
    format!("stopped: owner inactive {SERVER_ALERT_IDLE_DAYS} days")
}

/// Whether `owner` has a server alert running.
fn holds_watched(s: &StoreData, owner: &str) -> bool {
    s.alerts.get(owner).is_some_and(|list| list.iter().any(is_watched))
}

/// Note that `owner` was heard from, if they have a server alert running and the
/// last note is an hour old or missing: a request that reads or writes as them
/// is how they are known to be there. Coarse on purpose, so a busy page saves nothing.
pub(crate) async fn note_seen(state: &AppState, owner: &str) {
    note_seen_at(state, owner, now_ms()).await;
}

/// Whether a note made at `at` is out of date as of `now`: an hour old, or dated
/// ahead of `now` (the clock went back), which would otherwise hold every later note off.
fn seen_note_due(at: i64, now: i64) -> bool {
    at > now || now - at >= SEEN_STEP_MS
}

async fn note_seen_at(state: &AppState, owner: &str, now: i64) {
    let due = {
        let s = state.store.lock().await;
        holds_watched(&s, owner) && s.last_seen.get(owner).is_none_or(|at| seen_note_due(*at, now))
    };
    if due {
        let noted = state
            .store_file
            .commit(&state.store, owner, |s| {
                s.last_seen.insert(owner.to_string(), now);
                Ok::<(), ()>(())
            })
            .await;
        drop(noted);
    }
}

/// A log entry id from `want` up that no entry of `log` has: a trigger logged at
/// `now` and an idle stop at `now + 1` do not meet.
fn fresh_log_id(log: &[Value], taken: &[i64], want: i64) -> i64 {
    let mut id = want;
    while taken.contains(&id) || log.iter().any(|e| e.get("id").and_then(Value::as_i64) == Some(id)) {
        id += 1;
    }
    id
}

// ------------------------------------------------------------- a trigger

/// Put `entry` at the head of `owner`'s log, the oldest falling off past the cap.
pub(crate) fn push_log(s: &mut StoreData, owner: &str, entry: Value) {
    let log = s.alert_log.entry(owner.to_string()).or_default();
    log.insert(0, entry);
    log.truncate(MAX_ALERT_LOG_PER_OWNER);
}

/// Mark `alert`, number `id`, as fired at `now` on `value`, and make the row
/// `log` is to have of it. One that fires every time keeps running; any other stops.
/// A page's report and the server's watcher both fire an alert through this.
pub(crate) fn stamp_trigger(alert: &mut Map<String, Value>, log: &[Value], id: i64, value: &Value, now: i64) -> Value {
    if !is_repeat(alert) {
        alert.insert("active".into(), json!(false));
    }
    alert.insert("triggeredAt".into(), json!(now));
    alert.insert("triggerPrice".into(), value.clone());
    json!({
        "id": fresh_log_id(log, &[], now),
        "alertId": id,
        "market": alert.get("market").cloned().unwrap_or(json!("")),
        "condition": alert.get("condition").cloned().unwrap_or(json!("crossing")),
        "price": alert.get("price").cloned().unwrap_or(json!(0.0)),
        "message": alert.get("message").cloned().unwrap_or(Value::Null),
        "time": now,
        "value": value,
        "startPrice": alert.get("startPrice").cloned().unwrap_or(Value::Null),
    })
}

fn is_repeat(alert: &Map<String, Value>) -> bool {
    alert.get("repeat").and_then(Value::as_bool) == Some(true)
}

/// Whether an alert that fires every time fired under `EVERY_TIME_GAP_MS` ago, so
/// that a second report of it is the same firing: two tabs saw one cross.
fn told_just_now(alert: &Value, now: i64) -> bool {
    let repeats = alert.as_object().is_some_and(is_repeat);
    repeats && alert.get("triggeredAt").and_then(Value::as_i64).is_some_and(|at| now.abs_diff(at) < EVERY_TIME_GAP_MS.unsigned_abs())
}

/// Stop `owner`'s running server alerts, each with a log entry saying why. Says how many.
fn stop_idle(s: &mut StoreData, owner: &str, now: i64) -> usize {
    let why = idle_stop_message();
    let mut entries: Vec<Value> = Vec::new();
    let mut ids: Vec<i64> = Vec::new();
    let held: &[Value] = s.alert_log.get(owner).map_or(&[], Vec::as_slice);
    for alert in s.alerts.get_mut(owner).into_iter().flatten().filter(|a| is_watched(a)) {
        let Some(map) = alert.as_object_mut() else { continue };
        map.insert("active".into(), json!(false));
        let id = fresh_log_id(held, &ids, now);
        ids.push(id);
        entries.push(json!({
            "id": id,
            "alertId": map.get("id").cloned().unwrap_or(Value::Null),
            "market": map.get("market").cloned().unwrap_or_else(|| json!("")),
            "condition": map.get("condition").cloned().unwrap_or_else(|| json!("crossing")),
            "price": map.get("price").cloned().unwrap_or_else(|| json!(0.0)),
            "message": why,
            "time": now,
            "value": Value::Null,
            "startPrice": map.get("startPrice").cloned().unwrap_or(Value::Null),
        }));
    }
    let stopped = entries.len();
    if stopped > 0 {
        let log = s.alert_log.entry(owner.to_string()).or_default();
        for entry in entries {
            log.insert(0, entry);
        }
        log.truncate(MAX_ALERT_LOG_PER_OWNER);
    }
    stopped
}

/// Stop the server alerts of owners not heard from for `SERVER_ALERT_IDLE_DAYS`
/// as of `now`: stopped, not deleted, so the owner finds them again. An owner with
/// alerts from before anyone was noted starts their days now. Says how many alerts stopped.
pub(crate) async fn expire_idle(state: &AppState, now: i64) -> usize {
    let (idle, unnoted) = {
        let s = state.store.lock().await;
        let (mut idle, mut unnoted) = (Vec::new(), Vec::new());
        for (owner, list) in &s.alerts {
            if !list.iter().any(is_watched) {
                continue;
            }
            match s.last_seen.get(owner) {
                None => unnoted.push(owner.clone()),
                Some(at) if *at > now => unnoted.push(owner.clone()),
                Some(at) if now - at >= IDLE_MS => idle.push(owner.clone()),
                Some(_) => {}
            }
        }
        (idle, unnoted)
    };
    // A note dated ahead of now (the clock went back) counts as seen now: it is made again as of
    // now, and the days run from there, instead of from a time that has not come.
    for owner in unnoted {
        note_seen_at(state, &owner, now).await;
    }
    let mut stopped = 0;
    for owner in idle {
        let done = state
            .store_file
            .commit(&state.store, &owner, |s| {
                // Back since the look: left as it is.
                if s.last_seen.get(&owner).is_some_and(|at| now - at < IDLE_MS) {
                    return Ok::<usize, ()>(0);
                }
                Ok(stop_idle(s, &owner, now))
            })
            .await;
        if let Ok(count @ 1..) = done {
            tracing::info!(alerts = count, "stopped server alerts of an owner not heard from for {SERVER_ALERT_IDLE_DAYS} days");
            stopped += count;
        }
    }
    stopped
}

/// `expire_idle` at start and every hour after.
pub(crate) fn keep_expiring(state: AppState) {
    tokio::spawn(async move {
        loop {
            expire_idle(&state, now_ms()).await;
            tokio::time::sleep(EXPIRY_EVERY).await;
        }
    });
}

// ------------------------------------------------------------------ routes

fn refused(status: StatusCode, why: &str) -> Response {
    (status, Json(json!({ "error": why }))).into_response()
}

fn bucket_full(is_price: bool) -> Response {
    let why = if is_price {
        format!("price alert limit reached ({MAX_PRICE_ALERTS_PER_OWNER} per owner)")
    } else {
        format!("non-price alert limit reached ({MAX_OTHER_ALERTS_PER_OWNER} per owner)")
    };
    refused(StatusCode::TOO_MANY_REQUESTS, &why)
}

fn twin_refused() -> Response {
    refused(StatusCode::CONFLICT, "this alert is set already")
}

fn alert_too_large() -> Response {
    refused(StatusCode::PAYLOAD_TOO_LARGE, "alert exceeds 16 KB limit")
}

fn json_byte_len(v: &Value) -> Option<usize> {
    serde_json::to_vec(v).ok().map(|b| b.len())
}

/// `validate`, off the async threads: a script is compiled to be checked, and that
/// is not done with a lock held or a request's thread held up.
async fn validated(mut alert: Map<String, Value>) -> Result<Map<String, Value>, Response> {
    match tokio::task::spawn_blocking(move || validate(&mut alert).map(|()| alert)).await {
        Ok(Ok(alert)) => Ok(alert),
        Ok(Err(why)) => Err(refused(StatusCode::BAD_REQUEST, &why)),
        Err(_) => Err(refused(StatusCode::INTERNAL_SERVER_ERROR, "the alert could not be checked")),
    }
}

pub(crate) async fn list(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let owner = owner_id(&headers);
    let answer = {
        let s = state.store.lock().await;
        let alerts: Vec<Value> = s.alerts.get(&owner).into_iter().flatten().cloned().map(answered).collect();
        let log = s.alert_log.get(&owner).cloned().unwrap_or_default();
        json!({ "alerts": alerts, "log": log })
    };
    note_seen(&state, &owner).await;
    Json(answer)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    who: Caller,
    Origin(addr): Origin,
    Json(body): Json<Value>,
) -> Response {
    let Some(body_obj) = body.as_object() else {
        return refused(StatusCode::BAD_REQUEST, "alert must be a JSON object");
    };
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    if json_byte_len(&body).is_none_or(|n| n > MAX_ALERT_BYTES) {
        return alert_too_large();
    }

    let now = now_ms();
    let mut map = body_obj.clone();
    for key in ["owner", "log", "state", "addr"] {
        map.remove(key);
    }
    let at_price = map.remove("atPrice");
    map.entry("market").or_insert_with(|| json!(""));
    map.entry("condition").or_insert_with(|| json!("crossing"));
    map.entry("price").or_insert_with(|| json!(0.0));
    map.entry("message").or_insert(Value::Null);
    if let Some(ap) = at_price {
        map.insert("startPrice".into(), ap);
    } else {
        map.entry("startPrice").or_insert(Value::Null);
    }
    map.entry("style").or_insert_with(|| json!({}));
    map.insert("active".into(), json!(true));
    map.insert("createdAt".into(), json!(now));
    map.insert("triggeredAt".into(), Value::Null);
    map.insert("triggerPrice".into(), Value::Null);
    let mut map = match validated(map).await {
        Ok(map) => map,
        Err(answer) => return answer,
    };
    if let Err(why) = check_markets(&state, &map).await {
        return refused(StatusCode::BAD_REQUEST, &why);
    }

    let owner = who.owner.clone();
    let saved = save_added(&state, &who, |s| {
        let id = s.next_id.max(1);
        map.insert("id".into(), json!(id));
        let mut a = Value::Object(map);
        if set_already(s, &owner, id, &a) {
            return Err(twin_refused());
        }
        let new_is_price = is_price_alert(&a);
        if let Some(existing) = s.alerts.get(&owner) {
            let count = existing.iter().filter(|x| is_price_alert(x) == new_is_price).count();
            let limit = if new_is_price {
                MAX_PRICE_ALERTS_PER_OWNER
            } else {
                MAX_OTHER_ALERTS_PER_OWNER
            };
            if count >= limit {
                return Err(bucket_full(new_is_price));
            }
        }
        if is_server(&a) {
            if let Some(why) = over_server_cap(s, &owner, id, &a, addr.as_deref()) {
                return Err(refused(StatusCode::TOO_MANY_REQUESTS, &why));
            }
            count_under(&mut a, addr.as_deref());
        }
        if json_byte_len(&a).is_none_or(|n| n > MAX_ALERT_BYTES) {
            return Err(alert_too_large());
        }
        s.next_id = id + 1;
        s.alerts.entry(owner).or_default().insert(0, a.clone());
        Ok(a)
    })
    .await;
    match saved {
        Ok(alert) => (StatusCode::CREATED, Json(json!({ "alert": answered(alert) }))).into_response(),
        Err(answer) => answer,
    }
}

/// The alert `body` makes of `old`: its unprotected keys laid over it.
fn merged(old: &Map<String, Value>, body: &Map<String, Value>) -> Map<String, Value> {
    let mut candidate = old.clone();
    for (k, v) in body {
        if PROTECTED_ALERT_PATCH_KEYS.contains(&k.as_str()) {
            continue;
        }
        if k == "atPrice" {
            candidate.insert("startPrice".into(), v.clone());
        } else {
            candidate.insert(k.clone(), v.clone());
        }
    }
    // A new market replaces the watchlist that named the old one.
    if body.contains_key("market") && !body.contains_key("markets") {
        candidate.remove("markets");
    }
    candidate
}

/// The alert `id` of `owner` as it is now, with what a patch `body` of it would
/// make of it checked: `None` where there is nothing to check, the alert is gone,
/// or the patch edits nothing that is read. Errors are the 400 to answer.
async fn prepare(state: &AppState, owner: &str, id: i64, body: &Map<String, Value>) -> Result<Option<(Value, Map<String, Value>)>, Response> {
    let old = state.store.lock().await.alerts.get(owner).and_then(|list| list.iter().find(|a| id_of(a) == Some(id))).cloned();
    let Some(old) = old else { return Ok(None) };
    let Some(old_map) = old.as_object() else { return Ok(None) };
    let candidate = merged(old_map, body);
    let reactivated = !is_active(&old) && candidate.get("active").and_then(Value::as_bool) == Some(true);
    let edited = CONTENT_KEYS.iter().any(|k| body.contains_key(*k));
    let server = candidate.get("server").and_then(Value::as_bool) == Some(true);
    if !(edited || (reactivated && server)) {
        return Ok(None);
    }
    let checked = validated(candidate).await?;
    check_markets(state, &checked).await.map_err(|why| refused(StatusCode::BAD_REQUEST, &why))?;
    Ok(Some((old, checked)))
}

pub(crate) async fn patch(
    State(state): State<AppState>,
    who: Caller,
    Origin(addr): Origin,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> Response {
    let Some(body_obj) = body.as_object() else {
        return refused(StatusCode::BAD_REQUEST, "alert patch must be a JSON object");
    };
    if json_exceeds_depth(&body, MAX_JSON_DEPTH) {
        return bad_depth_response().into_response();
    }
    if json_byte_len(&body).is_none_or(|n| n > MAX_ALERT_BYTES) {
        return alert_too_large();
    }

    // Validate `triggered` payload upfront: `triggered.value` must be a finite number
    // so an arbitrary JSON blob cannot inflate the alert past the 16 KB cap.
    let trigger_val = if let Some(trig) = body_obj.get("triggered").filter(|v| !v.is_null()) {
        let Some(trig_obj) = trig.as_object() else {
            return refused(StatusCode::BAD_REQUEST, "triggered must be a JSON object");
        };
        match trig_obj.get("value") {
            None => Some(json!(0.0)),
            Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
                Some(n) => Some(json!(n)),
                None => return refused(StatusCode::BAD_REQUEST, "triggered.value must be a finite number"),
            },
        }
    } else {
        None
    };

    // A patch that solely stops/deactivates an alert is never rejected by the 16 KB cap.
    let is_deactivate_only = !body_obj.is_empty()
        && body_obj
            .iter()
            .all(|(k, v)| k == "active" && v.as_bool() == Some(false));

    // An edit counts against its address's writes a minute, here where the body is
    // read and before a script is compiled for it. A stop and a trigger report never
    // do, so an address that has used its writes can still stop its alerts.
    if trigger_val.is_none() && !is_deactivate_only && !state.admission.allow_write_by(&who) {
        return crate::admission::too_many_saves();
    }
    // What the patch would make of the alert, checked before any lock is taken: a
    // script is compiled to be checked, which no request may do with the store held.
    let prepared = if trigger_val.is_none() {
        match prepare(&state, &who.owner, id, body_obj).await {
            Ok(prepared) => prepared,
            Err(answer) => return answer,
        }
    } else {
        None
    };
    apply_patch(&state, &who, addr.as_deref(), Patch { id, body: body_obj, trigger: trigger_val, prepared, stop_only: is_deactivate_only }).await
}

/// `owner`'s alert `id`, if it is there and not running.
async fn stopped_already(state: &AppState, owner: &str, id: i64) -> Option<Value> {
    let s = state.store.lock().await;
    s.alerts.get(owner)?.iter().find(|a| id_of(a) == Some(id)).filter(|a| !is_active(a)).cloned()
}

/// What `patch` has read and checked of a request.
struct Patch<'a> {
    id: i64,
    body: &'a Map<String, Value>,
    /// The trigger report's `value`, if the request is one.
    trigger: Option<Value>,
    /// The alert as `prepare` found it, with what the patch makes of it, checked.
    prepared: Option<(Value, Map<String, Value>)>,
    /// The body does nothing but stop the alert.
    stop_only: bool,
}

/// Make the patch of an alert, the alert being as `prepared` found it. Where it
/// has changed since, the patch was checked against another alert and is not
/// made: 409, and the caller tries again.
async fn apply_patch(state: &AppState, who: &Caller, addr: Option<&str>, patch: Patch<'_>) -> Response {
    let Patch { id, body: body_obj, trigger: trigger_val, prepared, stop_only: is_deactivate_only } = patch;
    let owner = who.owner.clone();
    let change = |s: &mut StoreData| {
        let not_found = || refused(StatusCode::NOT_FOUND, "alert not found");
        let Some(list) = s.alerts.get(&owner) else { return Err(not_found()) };
        let Some(idx) = list.iter().position(|x| id_of(x) == Some(id)) else {
            return Err(not_found());
        };
        let old = list[idx].clone();
        let mut next = old.clone();
        let mut log_entry = None;
        if let Some(val) = &trigger_val {
            let now = now_ms();
            // A trigger on an already-inactive alert, or a second report of one firing,
            // is a no-op returning the current alert.
            if !is_active(&old) || told_just_now(&old, now) {
                return Err(Json(json!({ "alert": answered(old), "log": Value::Null })).into_response());
            }
            if let Some(obj) = next.as_object_mut() {
                let log: &[Value] = s.alert_log.get(&owner).map_or(&[], Vec::as_slice);
                log_entry = Some(stamp_trigger(obj, log, id, val, now));
            }
        } else if let Some(obj) = old.as_object() {
            let mut candidate = merged(obj, body_obj);
            let reactivated = !is_active(&old) && candidate.get("active").and_then(Value::as_bool) == Some(true);
            let edited = CONTENT_KEYS.iter().any(|k| body_obj.contains_key(*k));
            let server = candidate.get("server").and_then(Value::as_bool) == Some(true);
            if edited || (reactivated && server) {
                match prepared.as_ref().filter(|(was, _)| *was == old) {
                    // Checked before the locks, for this very alert.
                    Some((_, checked)) => candidate = checked.clone(),
                    // The alert changed since it was checked, or was not there to be: not checked here, with
                    // the store held, where a script would be compiled. The caller tries again.
                    None => return Err(refused(StatusCode::CONFLICT, "changed, retry")),
                }
            }
            let changed = CONTENT_KEYS.iter().any(|k| old.get(*k) != candidate.get(*k));
            if changed || reactivated {
                candidate.remove("state");
            }
            // Started again, it is as if it had never fired.
            if reactivated {
                candidate.insert("triggeredAt".into(), Value::Null);
            }
            if !server {
                candidate.remove("addr");
                candidate.remove("state");
            }
            next = Value::Object(candidate);
            if (edited || reactivated) && is_active(&next) && set_already(s, &owner, id, &next) {
                return Err(twin_refused());
            }
            let new_is_price = is_price_alert(&next);
            if new_is_price != is_price_alert(&old) {
                let target_count = list.iter().filter(|x| is_price_alert(x) == new_is_price).count();
                let limit = if new_is_price {
                    MAX_PRICE_ALERTS_PER_OWNER
                } else {
                    MAX_OTHER_ALERTS_PER_OWNER
                };
                if target_count >= limit {
                    return Err(bucket_full(new_is_price));
                }
            }
            // The server's caps are asked only of a patch that gives it more to watch.
            let more = is_watched(&next)
                && (!is_watched(&old) || is_price_alert(&old) != new_is_price || market_names(&next).len() > market_names(&old).len());
            if more {
                if let Some(why) = over_server_cap(s, &owner, id, &next, addr) {
                    return Err(refused(StatusCode::TOO_MANY_REQUESTS, &why));
                }
                count_under(&mut next, addr);
            }
            if !is_deactivate_only && json_byte_len(&next).is_none_or(|n| n > MAX_ALERT_BYTES) {
                return Err(alert_too_large());
            }
        }
        if let Some(slot) = s.alerts.get_mut(&owner).and_then(|list| list.get_mut(idx)) {
            *slot = next.clone();
        }
        if let Some(le) = &log_entry {
            push_log(s, &owner, le.clone());
        }
        Ok((next, log_entry))
    };
    // Stopping an alert, by hand or because it fired, is never refused.
    let saved = if trigger_val.is_some() {
        save_by(state, who, |s| {
            let before = s.owner_bytes(&who.owner);
            let out = change(s)?;
            state.admission.fit_trigger(s, who, before);
            Ok(out)
        })
        .await
    } else if is_deactivate_only {
        // Stopping what is stopped changes nothing: answered here, without a commit
        // (which copies the owner's whole data under the store lock to find that out).
        if let Some(alert) = stopped_already(state, &owner, id).await {
            note_seen(state, &owner).await;
            return Json(json!({ "alert": answered(alert), "log": Value::Null })).into_response();
        }
        save(state, &who.owner, change).await
    } else {
        save_added(state, who, change).await
    };
    match saved {
        Ok((alert, log)) => Json(json!({ "alert": answered(alert), "log": log })).into_response(),
        Err(answer) => answer,
    }
}

pub(crate) async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<i64>) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        if let Some(list) = s.alerts.get_mut(&owner) {
            list.retain(|a| id_of(a) != Some(id));
        }
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(answer) => answer,
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct ClearQuery {
    which: Option<String>,
}

/// Delete the owner's alerts that `?which=` names: `active`, `stopped` or `all`.
/// Anything else is refused, so a request that says less never deletes more.
pub(crate) async fn clear(State(state): State<AppState>, headers: HeaderMap, Query(asked): Query<ClearQuery>) -> Response {
    let named: fn(&Value) -> bool = match asked.which.as_deref() {
        Some("active") => is_active,
        Some("stopped") => |a| !is_active(a),
        Some("all") => |_| true,
        _ => return refused(StatusCode::BAD_REQUEST, "which must be active, stopped or all"),
    };
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        let mut deleted = 0;
        if let Some(list) = s.alerts.get_mut(&owner) {
            let held = list.len();
            list.retain(|a| !named(a));
            deleted = held - list.len();
        }
        Ok(deleted)
    })
    .await;
    match saved {
        Ok(deleted) => Json(json!({ "deleted": deleted })).into_response(),
        Err(answer) => answer,
    }
}

/// Start every stopped alert again. One that no longer reads as valid, that would
/// go over a cap, or that is running already as another, stays stopped and is
/// counted `skipped`. Nothing is saved when nothing starts.
pub(crate) async fn restart(State(state): State<AppState>, who: Caller, Origin(addr): Origin) -> Response {
    let owner = who.owner.clone();
    let stopped: Vec<Value> = {
        let s = state.store.lock().await;
        s.alerts.get(&owner).into_iter().flatten().filter(|a| a.get("active").and_then(Value::as_bool) == Some(false)).cloned().collect()
    };
    // Each is checked as it would be kept, before any lock: a script is compiled for it.
    let checked = tokio::task::spawn_blocking(move || {
        stopped
            .into_iter()
            .filter_map(|old| {
                let mut next = old.as_object()?.clone();
                next.insert("active".into(), json!(true));
                next.insert("triggeredAt".into(), Value::Null);
                next.remove("state");
                validate(&mut next).ok()?;
                Some((id_of(&old)?, old, next))
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let mut ready: BTreeMap<i64, (Value, Value)> = BTreeMap::new();
    for (id, old, next) in checked {
        if check_markets(&state, &next).await.is_ok() {
            ready.insert(id, (old, Value::Object(next)));
        }
    }
    let saved = save_added(&state, &who, |s| {
        let (mut restarted, mut skipped) = (0, 0);
        for i in 0..s.alerts.get(&owner).map_or(0, Vec::len) {
            let current = s.alerts[&owner][i].clone();
            if current.get("active").and_then(Value::as_bool) != Some(false) {
                continue;
            }
            let id = id_of(&current).unwrap_or(0);
            let Some((_, next)) = ready.get(&id).filter(|(was, _)| *was == current) else {
                skipped += 1;
                continue;
            };
            let mut next = next.clone();
            if set_already(s, &owner, id, &next) {
                skipped += 1;
                continue;
            }
            if is_server(&next) {
                if over_server_cap(s, &owner, id, &next, addr.as_deref()).is_some() {
                    skipped += 1;
                    continue;
                }
                count_under(&mut next, addr.as_deref());
            }
            if let Some(list) = s.alerts.get_mut(&owner) {
                list[i] = next;
                restarted += 1;
            }
        }
        Ok((restarted, skipped))
    })
    .await;
    match saved {
        Ok((restarted, skipped)) => Json(json!({ "restarted": restarted, "skipped": skipped })).into_response(),
        Err(answer) => answer,
    }
}

pub(crate) async fn clear_log(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let owner = owner_id(&headers);
    let saved = save(&state, &owner, |s| {
        s.alert_log.remove(&owner);
        Ok(())
    })
    .await;
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(answer) => answer,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_door_tests::{scratch, serving_with_state};
    use reqwest::Method;

    const SCRIPT: &str = "alert(close > 100, \"up\")";
    const STRANGER: Option<&str> = Some("203.0.113.9");

    struct Server {
        base: String,
        dir: std::path::PathBuf,
        state: crate::AppState,
        client: reqwest::Client,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn server(tag: &str) -> Server {
        let dir = scratch(tag);
        let (addr, state) = serving_with_state(&dir, "").await;
        Server { base: format!("http://{addr}/api"), dir, state, client: reqwest::Client::new() }
    }

    impl Server {
        /// A request as `owner`, from `ip` through the tunnel, or from this machine.
        async fn send(&self, method: Method, path: &str, owner: &str, ip: Option<&str>, body: Option<Value>) -> (u16, Value) {
            let mut request = self.client.request(method, format!("{}{path}", self.base)).header("x-muara-owner", owner);
            if let Some(ip) = ip {
                request = request.header("cf-connecting-ip", ip);
            }
            if let Some(body) = body {
                request = request.json(&body);
            }
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            (status, response.json().await.unwrap_or(Value::Null))
        }

        async fn create(&self, owner: &str, body: Value) -> (u16, Value) {
            self.send(Method::POST, "/alerts", owner, None, Some(body)).await
        }

        async fn patch(&self, owner: &str, id: i64, body: Value) -> (u16, Value) {
            self.send(Method::PATCH, &format!("/alerts/{id}"), owner, None, Some(body)).await
        }

        /// Have the file hold everything answered so far.
        async fn flush(&self) {
            self.state.store_file.flush(&self.state.store).await.unwrap();
        }

        /// Put alerts straight into the store, as `owner`'s.
        async fn seed(&self, owner: &str, alerts: impl IntoIterator<Item = Value>) {
            let mut s = self.state.store.lock().await;
            s.next_id = s.next_id.max(1_000_000);
            s.alerts.entry(owner.into()).or_default().extend(alerts);
        }
    }

    fn price(level: f64) -> Value {
        json!({ "server": true, "market": "bybit-perp:BTCUSDT", "condition": "crossing_up", "price": level })
    }

    fn rule_rows(target: &str) -> Value {
        json!({ "v": 1, "rows": [{ "source": "rsi:14/rsi", "op": "crossing_down", "target": target }] })
    }

    fn rule(target: &str) -> Value {
        json!({ "server": true, "kind": "rule", "market": "binance-perp:BTCUSDT", "timeframe": "1m", "rule": rule_rows(target) })
    }

    /// A page's own: the server weighs no script.
    fn script() -> Value {
        json!({ "server": false, "kind": "script", "market": "binance-spot:ETHUSDT", "timeframe": "4h", "script": { "name": "mine", "src": SCRIPT, "inputs": [] } })
    }

    fn with(mut body: Value, key: &str, value: Value) -> Value {
        body[key] = value;
        body
    }

    /// A stored alert, running.
    fn kept(id: i64, mut body: Value) -> Value {
        body["id"] = json!(id);
        body["active"] = json!(true);
        body
    }

    #[tokio::test]
    async fn each_kind_is_read_and_comes_back() {
        let server = server("alerts-kinds").await;
        let sent = json!({ "server": true, "kind": "price", "market": "bybit-spot:BTCUSDT", "price": { "v": 1, "condition": "less", "level": 75000, "repeat": true } });
        let (status, body) = server.create("kinds", sent).await;
        assert_eq!(status, 201, "{body}");
        let alert = &body["alert"];
        assert_eq!((alert["price"].clone(), alert["condition"].clone(), alert["repeat"].clone()), (json!(75000.0), json!("less"), json!(true)));
        assert!(alert.get("addr").is_none());

        assert_eq!(server.create("kinds", price(10.0)).await.0, 201);
        let watch = with(rule("30"), "markets", json!(["bybit-perp:ETHUSDT", "binance-perp:BTCUSDT", "bybit-perp:ETHUSDT"]));
        let (status, body) = server.create("kinds", watch).await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["alert"]["markets"], json!(["bybit-perp:ETHUSDT", "binance-perp:BTCUSDT"]), "each once");
        assert_eq!(body["alert"]["market"], json!("bybit-perp:ETHUSDT"));
        assert_eq!(body["alert"]["rule"], rule_rows("30"));
        let (status, body) = server.create("kinds", script()).await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["alert"]["script"], script()["script"]);

        // A browser-only rule may name any venue.
        let page = with(with(rule("31"), "server", json!(false)), "market", json!("okx-perp:BTCUSDT"));
        assert_eq!(server.create("kinds", page).await.0, 201);

        let (_, listed) = server.send(Method::GET, "/alerts", "kinds", None, None).await;
        assert_eq!(listed["alerts"].as_array().unwrap().len(), 5);
        server.flush().await;
        let saved = crate::store::load_store(&server.dir.join("muara-store.json")).unwrap();
        assert_eq!(saved.alerts["kinds"].len(), 5);
        assert_eq!(saved.alerts["kinds"][1]["script"]["src"], json!(SCRIPT));
    }

    #[tokio::test]
    async fn what_does_not_read_is_refused_with_why() {
        let server = server("alerts-invalid").await;
        let bad = [
            (with(rule("30"), "rule", json!({ "v": 1, "rows": [] })), "rule:"),
            (with(rule("30"), "rule", json!("close greater 1")), "rule must be"),
            (with(price(1.0), "price", json!(0)), "price:"),
            (with(price(1.0), "price", json!({ "v": 1, "condition": "above", "level": 5 })), "price:"),
            (with(price(1.0), "condition", json!("above")), "price:"),
            (with(price(1.0), "repeat", json!("yes")), "repeat"),
            (with(script(), "script", json!({ "src": "plot(close" })), "script:"),
            (with(script(), "script", json!({ "src": "plot(close)" })), "script: it has no alert"),
            (with(script(), "script", json!({ "src": SCRIPT, "inputs": ["a"] })), "script.inputs"),
            (with(script(), "script", Value::Null), "script must be"),
            (with(price(1.0), "market", json!("BTCUSDT")), "market must be"),
            (with(price(1.0), "server", json!("yes")), "server must be"),
            (with(price(1.0), "kind", json!("mine")), "server alerts: kind"),
            (with(price(1.0), "markets", json!(["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT"])), "only a rule alert"),
            (with(rule("30"), "markets", json!((0..51).map(|i| format!("bybit-perp:C{i}USDT")).collect::<Vec<_>>())), "a watchlist alert"),
            (with(rule("30"), "markets", json!([])), "markets must name"),
        ];
        for (body, why) in bad {
            let (status, answer) = server.create("invalid", body.clone()).await;
            assert_eq!(status, 400, "{body} -> {answer}");
            assert!(answer["error"].as_str().unwrap().starts_with(why), "{body} -> {answer}");
        }

        // A patch is held to the same, and changes nothing when refused.
        let (_, body) = server.create("invalid", price(5.0)).await;
        let id = body["alert"]["id"].as_i64().unwrap();
        assert_eq!(server.patch("invalid", id, json!({ "price": -1 })).await.0, 400);
        assert_eq!(server.patch("invalid", id, json!({ "market": "okx-perp:BTCUSDT" })).await.0, 400);
        assert_eq!(server.patch("invalid", id, json!({ "kind": "rule" })).await.0, 400);
        let (_, listed) = server.send(Method::GET, "/alerts", "invalid", None, None).await;
        assert_eq!(listed["alerts"], json!([body["alert"]]));
    }

    #[tokio::test]
    async fn the_server_watches_binance_and_bybit_from_one_minute_up() {
        let server = server("alerts-venues").await;
        for market in ["okx-perp:BTCUSDT", "hyperliquid-perp:BTCUSDT"] {
            let (status, body) = server.create("venues", with(price(1.0), "market", json!(market))).await;
            assert_eq!((status, body["error"].clone()), (400, json!("server alerts: Binance or Bybit only")));
            let listed = with(rule("30"), "markets", json!(["bybit-perp:BTCUSDT", market]));
            assert_eq!(server.create("venues", listed).await.0, 400);
        }
        for (i, market) in ["binance-perp:BTCUSDT", "binance-spot:BTCUSDT", "bybit-perp:BTCUSDT", "bybit-spot:BTCUSDT"].into_iter().enumerate() {
            assert_eq!(server.create("venues", with(price(1.0 + i as f64), "market", json!(market))).await.0, 201);
        }
        assert_eq!(server.create("venues", rule("30")).await.0, 201, "1m is served");
        for timeframe in [json!("30s"), json!("1x"), Value::Null] {
            assert_eq!(server.create("venues", with(rule("31"), "timeframe", timeframe.clone())).await.0, 400, "{timeframe}");
        }
        // A page's own alert moved to the server is checked then.
        let page = with(with(price(9.0), "server", json!(false)), "market", json!("okx-perp:BTCUSDT"));
        let (status, body) = server.create("venues", page).await;
        assert_eq!(status, 201);
        let id = body["alert"]["id"].as_i64().unwrap();
        assert_eq!(server.patch("venues", id, json!({ "server": true })).await.0, 400);
    }

    #[tokio::test]
    async fn the_same_alert_is_set_once() {
        let server = server("alerts-twins").await;
        let (status, first) = server.create("twins", price(100.0)).await;
        assert_eq!(status, 201);
        let id = first["alert"]["id"].as_i64().unwrap();
        // The same level sent as price JSON, and by a page alone, is the same alert.
        let as_json = with(price(0.0), "price", json!({ "v": 1, "condition": "crossing_up", "level": 100 }));
        assert_eq!(server.create("twins", as_json).await.0, 409);
        assert_eq!(server.create("twins", with(price(100.0), "server", json!(false))).await.0, 409);
        assert_eq!(server.create("other-twins", price(100.0)).await.0, 201, "another owner's own");
        assert_eq!(server.create("twins", with(price(100.0), "repeat", json!(true))).await.0, 201);

        let two = |a: &str, b: &str| {
            let rows: Vec<Value> = [a, b].iter().map(|t| rule_rows(t)["rows"][0].clone()).collect();
            with(rule("30"), "rule", json!({ "v": 1, "rows": rows }))
        };
        assert_eq!(server.create("twins", two("30", "70")).await.0, 201);
        assert_eq!(server.create("twins", two("70", "30.0")).await.0, 409, "rows in another order");
        assert_eq!(server.create("twins", with(two("30", "70"), "timeframe", json!("5m"))).await.0, 201);
        assert_eq!(server.create("twins", script()).await.0, 201);
        assert_eq!(server.create("twins", script()).await.0, 409);

        // A stopped one does not stand in the way; starting it again would make two.
        assert_eq!(server.patch("twins", id, json!({ "active": false })).await.0, 200);
        let (status, second) = server.create("twins", price(100.0)).await;
        assert_eq!(status, 201);
        assert_eq!(server.patch("twins", id, json!({ "active": true })).await.0, 409);
        let (_, restarted) = server.send(Method::POST, "/alerts/restart", "twins", None, None).await;
        assert_eq!(restarted, json!({ "restarted": 0, "skipped": 1 }));
        // Editing one into another is refused too.
        let id2 = second["alert"]["id"].as_i64().unwrap();
        assert_eq!(server.patch("twins", id2, json!({ "repeat": true })).await.0, 409);
    }

    #[tokio::test]
    async fn an_owner_has_fifty_server_prices_and_twenty_rules() {
        let server = server("alerts-owner-caps").await;
        server.seed("owner", (0..49).map(|i| kept(i, price(1000.0 + i as f64)))).await;
        server.seed("owner", (100..119).map(|i| kept(i, rule(&i.to_string())))).await;
        assert_eq!(server.create("owner", price(1.0)).await.0, 201);
        let (status, body) = server.create("owner", price(2.0)).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 50 server price alerts per owner")));
        assert_eq!(server.create("owner", rule("4")).await.0, 201);
        let (status, body) = server.create("owner", rule("5")).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 20 server rule and script alerts per owner")));
        assert_eq!(server.create("owner", with(price(2.0), "server", json!(false))).await.0, 201, "a page's own is not one of them");

        // At the cap: editing, stopping and deleting still work, and make room.
        assert_eq!(server.patch("owner", 0, json!({ "price": 5000.0 })).await.0, 200);
        assert_eq!(server.patch("owner", 0, json!({ "active": false })).await.0, 200);
        assert_eq!(server.create("owner", price(2.5)).await.0, 201);
        assert_eq!(server.patch("owner", 0, json!({ "active": true })).await.0, 429, "no room to start it again");
        let (_, restarted) = server.send(Method::POST, "/alerts/restart", "owner", None, None).await;
        assert_eq!(restarted, json!({ "restarted": 0, "skipped": 1 }));
        assert_eq!(server.send(Method::DELETE, "/alerts/1", "owner", None, None).await.0, 204);
        assert_eq!(server.patch("owner", 0, json!({ "active": true })).await.0, 200);
    }

    #[tokio::test]
    async fn an_address_has_a_hundred_server_alerts_across_owners() {
        let server = server("alerts-ip-cap").await;
        let tag = server.state.addr_key.tag(STRANGER.unwrap().parse().unwrap());
        for owner in ["ip-one", "ip-two"] {
            server.seed(owner, (0..50).map(|i| kept(i, with(price(1000.0 + i as f64), "addr", json!(tag))))).await;
        }
        let create = |owner: &'static str, ip, level| server.send(Method::POST, "/alerts", owner, ip, Some(price(level)));
        let (status, body) = create("ip-three", STRANGER, 1.0).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 100 server alerts per address")));
        assert_eq!(create("ip-three", Some("198.51.100.4"), 1.0).await.0, 201, "another address is its own");
        assert_eq!(create("ip-home", None, 1.0).await.0, 201, "this machine is not held to it");
        assert_eq!(server.send(Method::DELETE, "/alerts?which=all", "ip-one", STRANGER, None).await.0, 200);
        let (status, body) = create("ip-three", STRANGER, 2.0).await;
        assert_eq!(status, 201);
        assert!(body["alert"].get("addr").is_none(), "an address is never answered");
        let s = server.state.store.lock().await;
        assert_eq!(s.alerts["ip-three"][0]["addr"], json!(tag));
    }

    #[tokio::test]
    async fn the_whole_server_has_its_own_caps() {
        let server = server("alerts-global-caps").await;
        for owner in 0..60 {
            let from = owner * 50;
            server.seed(&format!("price-{owner}"), (from..from + 50).map(|i| kept(i, price(1.0 + i as f64)))).await;
        }
        let stranger = |owner: &'static str, body: Value| server.send(Method::POST, "/alerts", owner, STRANGER, Some(body));
        let (status, body) = stranger("late", price(0.5)).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 3000 server price alerts on this server")));

        let markets: Vec<String> = (0..50).map(|i| format!("bybit-perp:C{i}USDT")).collect();
        for owner in 0..12 {
            let watch = with(rule("30"), "markets", json!(&markets[..if owner == 11 { 49 } else { 50 }]));
            server.seed(&format!("rule-{owner}"), [kept(10_000 + owner, watch)]).await;
        }
        let two = with(rule("30"), "markets", json!(&markets[..2]));
        let (status, body) = stranger("late", two).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 600 rule and script markets on this server")));
        let (status, body) = stranger("late", rule("31")).await;
        assert_eq!(status, 201, "the 600th market: {body}");
        let id = body["alert"]["id"].as_i64().unwrap();
        assert_eq!(stranger("later", rule("30")).await.0, 429);
        // Growing a watchlist is asked; stopping and deleting never are.
        let grow = server.send(Method::PATCH, "/alerts/10011", "rule-11", STRANGER, Some(json!({ "markets": &markets[..50] })));
        assert_eq!(grow.await.0, 429);
        assert_eq!(server.patch("rule-0", 10_000, json!({ "active": false })).await.0, 200);
        assert_eq!(server.send(Method::DELETE, &format!("/alerts/{id}"), "late", None, None).await.0, 204);
        assert_eq!(server.send(Method::DELETE, "/alerts/0", "price-0", None, None).await.0, 204);
        assert_eq!(stranger("late", price(0.5)).await.0, 201);
    }

    #[tokio::test]
    async fn strangers_filling_the_server_never_lock_out_this_machine() {
        let server = server("alerts-global-local").await;
        for owner in 0..60 {
            let from = owner * 50;
            server.seed(&format!("price-{owner}"), (from..from + 50).map(|i| kept(i, price(1.0 + i as f64)))).await;
        }
        let markets: Vec<String> = (0..50).map(|i| format!("bybit-perp:C{i}USDT")).collect();
        for owner in 0..12 {
            server.seed(&format!("rule-{owner}"), [kept(10_000 + owner, with(rule("30"), "markets", json!(&markets)))]).await;
        }
        let stranger = |body: Value| server.send(Method::POST, "/alerts", "outsider", STRANGER, Some(body));
        assert_eq!(stranger(price(0.5)).await.0, 429);
        assert_eq!(stranger(rule("30")).await.0, 429);
        // This machine is asked neither, though what it sets still counts.
        assert_eq!(server.create("home", price(0.5)).await.0, 201);
        let (status, body) = server.create("home", with(rule("30"), "markets", json!(&markets[..10]))).await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(server.create("home", rule("31")).await.0, 201);
        let s = server.state.store.lock().await;
        let held: usize = s.alerts.values().flatten().filter(|a| is_watched(a) && !is_price_alert(a)).map(|a| market_names(a).len()).sum();
        assert_eq!(held, 600 + 10 + 1, "the machine's own alerts are counted");
    }

    #[tokio::test]
    async fn twelve_big_watchlists_from_one_address_stop_at_its_own_cap_long_before_the_server_s() {
        let server = server("alerts-ip-markets").await;
        let markets: Vec<String> = (0..50).map(|i| format!("bybit-perp:C{i}USDT")).collect();
        let watch = |owner: usize| (format!("watcher-{owner}"), with(rule("30"), "markets", json!(&markets)));
        let mut made = 0;
        let mut last = (0, Value::Null);
        for owner in 0..12 {
            let (name, body) = watch(owner);
            last = server.send(Method::POST, "/alerts", &name, STRANGER, Some(body)).await;
            if last.0 == 201 {
                made += 1;
            }
        }
        assert_eq!(made, MAX_SERVER_MARKETS_PER_IP / MAX_WATCHLIST, "three of fifty markets fill 150");
        assert_eq!((last.0, last.1["error"].clone()), (429, json!("server alert limit reached: 150 rule and script markets per address")));
        let held: usize = server.state.store.lock().await.alerts.values().flatten().map(|a| market_names(a).len()).sum();
        assert!(held <= MAX_SERVER_MARKETS_PER_IP, "one address holds {held} of the server's {MAX_SERVER_SUBSCRIPTIONS}");
        const { assert!(MAX_SERVER_MARKETS_PER_IP < MAX_SERVER_SUBSCRIPTIONS / 2) };

        // Another address, and this machine, are not shut out by it.
        let (name, body) = watch(20);
        assert_eq!(server.send(Method::POST, "/alerts", &name, Some("198.51.100.20"), Some(body)).await.0, 201);
        let (name, body) = watch(21);
        assert_eq!(server.send(Method::POST, "/alerts", &name, None, Some(body)).await.0, 201);
    }

    #[tokio::test]
    async fn one_owner_holds_sixty_markets_of_rules_and_scripts() {
        let server = server("alerts-owner-markets").await;
        let markets: Vec<String> = (0..50).map(|i| format!("bybit-perp:C{i}USDT")).collect();
        let first = with(rule("30"), "markets", json!(&markets));
        assert_eq!(server.send(Method::POST, "/alerts", "wide", STRANGER, Some(first)).await.0, 201);
        let second = with(rule("31"), "markets", json!(&markets));
        let (status, body) = server.send(Method::POST, "/alerts", "wide", STRANGER, Some(second)).await;
        assert_eq!((status, body["error"].clone()), (429, json!("server alert limit reached: 60 rule and script markets per owner")));
        let ten = with(rule("32"), "markets", json!(&markets[..10]));
        assert_eq!(server.send(Method::POST, "/alerts", "wide", STRANGER, Some(ten)).await.0, 201, "ten more make sixty");
        assert_eq!(server.send(Method::POST, "/alerts", "wide", STRANGER, Some(rule("34"))).await.0, 429);
        // Growing a watchlist past it is asked too; this machine is not held to it.
        let grow = json!({ "markets": &markets[..11] });
        let (_, listed) = server.send(Method::GET, "/alerts", "wide", None, None).await;
        let small = listed["alerts"].as_array().unwrap().iter().find(|a| a["markets"].as_array().unwrap().len() == 10).unwrap()["id"].as_i64().unwrap();
        assert_eq!(server.send(Method::PATCH, &format!("/alerts/{small}"), "wide", STRANGER, Some(grow)).await.0, 429);
        let big = with(rule("33"), "markets", json!(&markets));
        assert_eq!(server.create("wide", big).await.0, 201, "this machine's own are not held to it");
    }

    #[test]
    fn the_shape_of_a_server_symbol() {
        for ok in ["BTCUSDT", "1000PEPEUSDT", "BTCUSDT_241227", "BTCUSD_PERP", "BTC-27DEC24", "AB", &"A".repeat(30)] {
            assert!(server_symbol_shape(ok), "{ok}");
        }
        for bad in ["", "A", "_BTC", "-BTC", "btcusdt", "BTC.USDT", "BTC USDT", &"A".repeat(31)] {
            assert!(!server_symbol_shape(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_server_alert_names_only_markets_the_exchange_lists() {
        let server = server("alerts-symbols").await;
        let sent = |market: &str| with(price(1.0), "market", json!(market));
        // With no list held, the shape of the symbol is what is asked.
        let too_long = format!("binance-perp:{}", "A".repeat(31));
        for market in ["binance-perp:A", too_long.as_str(), "bybit-perp:_USDT", "bybit-perp:btcusdt", "bybit-perp:BTC.USDT", "bybit-spot:"] {
            let (status, body) = server.create("shape", sent(market)).await;
            assert_eq!(status, 400, "{market} -> {body}");
        }
        assert_eq!(server.create("shape", sent("binance-perp:C0USDT")).await.0, 201);
        // Dated futures and `*_PERP` names pass where no list is held to say otherwise.
        for market in ["binance-perp:BTCUSDT_241227", "bybit-perp:BTCUSDT_27DEC24", "binance-perp:BTCUSD_PERP", &format!("bybit-perp:{}", "B".repeat(30))] {
            let (status, body) = server.create("shape", sent(market)).await;
            assert_eq!(status, 201, "{market} -> {body}");
        }
        // With one, the market must be in it.
        server.state.catalog.hold_for_test(Venue::BybitPerp, &["BTCUSDT", "ETHUSDT"]).await;
        let (status, body) = server.create("shape", sent("bybit-perp:NOPEUSDT")).await;
        assert_eq!(status, 400);
        assert!(body["error"].as_str().unwrap().contains("not a market the exchange lists"), "{body}");
        assert_eq!(server.create("shape", sent("bybit-perp:ETHUSDT")).await.0, 201);
        let listed = with(rule("30"), "markets", json!(["bybit-perp:BTCUSDT", "bybit-perp:NOPEUSDT"]));
        assert_eq!(server.create("shape", listed).await.0, 400, "one market of a watchlist is enough");
        assert_eq!(server.create("shape", with(sent("bybit-perp:NOPEUSDT"), "server", json!(false))).await.0, 201, "a page's own is not the server's to check");
        // An edit is held to it as well, and so is starting a stopped one.
        let (_, made) = server.create("shape", sent("bybit-perp:BTCUSDT")).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        assert_eq!(server.patch("shape", id, json!({ "market": "bybit-perp:NOPEUSDT" })).await.0, 400);
        assert_eq!(server.patch("shape", id, json!({ "market": "bybit-perp:ETHUSDT" })).await.0, 409, "twin of the one set above");
    }

    #[tokio::test]
    async fn a_client_never_sets_the_watcher_s_state() {
        let server = server("alerts-state").await;
        let forged = with(with(price(100.0), "state", json!({ "done": true })), "addr", json!("192.0.2.1"));
        let (status, body) = server.create("state", forged).await;
        assert_eq!(status, 201);
        assert!(body["alert"].get("state").is_none() && body["alert"].get("addr").is_none());
        let id = body["alert"]["id"].as_i64().unwrap();
        let held = json!({ "last": 99.0, "armed": true, "firedAt": null, "done": false });
        server.state.store.lock().await.alerts.get_mut("state").unwrap()[0]["state"] = held.clone();

        let (status, body) = server.patch("state", id, json!({ "state": { "done": true }, "addr": "192.0.2.1", "message": "hi" })).await;
        assert_eq!(status, 200);
        assert_eq!(body["alert"]["state"], held, "a patch of anything else leaves it");
        assert!(body["alert"].get("addr").is_none());
        assert!(server.state.store.lock().await.alerts["state"][0].get("addr").is_none());

        let (_, body) = server.patch("state", id, json!({ "price": 101.0 })).await;
        assert!(body["alert"].get("state").is_none(), "an edited alert starts afresh");
    }

    #[tokio::test]
    async fn clearing_deletes_only_what_which_names() {
        let server = server("alerts-clear").await;
        let stopped = |id| {
            let mut alert = kept(id, price(id as f64));
            alert["active"] = json!(false);
            alert
        };
        server.seed("clear", [kept(1, price(1.0)), stopped(2), kept(3, price(3.0)), stopped(4), stopped(5)]).await;
        server.seed("bystander", [kept(6, price(6.0)), stopped(7)]).await;
        let clear = |query: &'static str| server.send(Method::DELETE, query, "clear", None, None);
        let ids = |owner: &'static str| {
            let server = &server;
            async move { server.state.store.lock().await.alerts.get(owner).into_iter().flatten().filter_map(id_of).collect::<Vec<_>>() }
        };

        for query in ["/alerts", "/alerts?which=", "/alerts?which=Stopped", "/alerts?which=everything"] {
            assert_eq!(clear(query).await.0, 400, "{query}");
        }
        assert_eq!(ids("clear").await, [1, 2, 3, 4, 5], "a refused clear deletes nothing");

        assert_eq!(clear("/alerts?which=stopped").await, (200, json!({ "deleted": 3 })));
        assert_eq!(ids("clear").await, [1, 3]);
        server.seed("clear", [stopped(8)]).await;
        assert_eq!(clear("/alerts?which=active").await, (200, json!({ "deleted": 2 })));
        assert_eq!(ids("clear").await, [8]);
        server.seed("clear", [kept(9, price(9.0))]).await;
        assert_eq!(clear("/alerts?which=all").await, (200, json!({ "deleted": 2 })));
        assert_eq!(ids("clear").await, [0i64; 0]);
        assert_eq!(ids("bystander").await, [6, 7], "another owner's are left");
    }

    #[tokio::test]
    async fn the_store_never_holds_a_caller_s_address() {
        let server = server("alerts-addr").await;
        let callers = ["203.0.113.9", "2001:db8:1:2:aaaa::1", "2001:db8:1:3:bbbb::2", "2001:db8:2:3::1"];
        for (i, ip) in callers.into_iter().enumerate() {
            let (status, body) = server.send(Method::POST, "/alerts", "addr", Some(ip), Some(price(1.0 + i as f64))).await;
            assert_eq!(status, 201, "{body}");
            assert!(body["alert"].get("addr").is_none());
            let id = body["alert"]["id"].as_i64().unwrap();
            let (status, body) = server.send(Method::PATCH, &format!("/alerts/{id}"), "addr", Some(ip), Some(json!({ "price": 100.0 + i as f64 }))).await;
            assert_eq!(status, 200, "{body}");
            assert!(body["alert"].get("addr").is_none());
            server.flush().await;
        }
        let (_, listed) = server.send(Method::GET, "/alerts", "addr", None, None).await;
        assert!(!listed.to_string().contains("addr\":"), "{listed}");

        let path = server.dir.join("muara-store.json");
        for file in [path.clone(), backup_path(&path)] {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(!text.contains("203.0.113") && !text.contains("2001:db8"), "{}: {text}", file.display());
        }
        // Newest first: one tag for the two /64s of a /48, another for the next /48.
        let saved = crate::store::load_store(&path).unwrap();
        let tags: Vec<&str> = saved.alerts["addr"].iter().rev().map(|a| a["addr"].as_str().unwrap()).collect();
        assert!(tags.iter().all(|t| t.len() == 43 && t.starts_with("h1:")), "{tags:?}");
        assert_eq!(tags[1], tags[2]);
        assert!(tags[0] != tags[1] && tags[1] != tags[3], "{tags:?}");

        // The secret is kept for the next start, and is not served.
        assert_eq!(std::fs::read(server.dir.join(KEY_FILE)).unwrap().len(), 32);
        let again = AddrKey::load_or_create(&server.dir).unwrap();
        assert_eq!(again.tag(callers[0].parse().unwrap()), tags[0]);
        let key_url = format!("{}/data/{KEY_FILE}", server.base.trim_end_matches("/api"));
        assert_eq!(server.client.get(key_url).send().await.unwrap().status().as_u16(), 404);
    }

    #[test]
    fn plain_addresses_are_hashed_on_load() {
        let dir = scratch("alerts-addr-migrate");
        let key = AddrKey::load_or_create(&dir).unwrap();
        let path = dir.join("muara-store.json");
        let mut s = StoreData::new();
        s.alerts.insert("a".into(), vec![kept(1, with(price(1.0), "addr", json!("203.0.113.9")))]);
        let plain = serde_json::to_vec(&s).unwrap();
        let clean = || {
            for file in [path.clone(), backup_path(&path)] {
                let text = std::fs::read_to_string(&file).unwrap();
                assert!(!text.contains("203.0.113"), "{}: {text}", file.display());
            }
        };
        let tag = json!(key.tag("203.0.113.9".parse().unwrap()));

        std::fs::write(&path, &plain).unwrap();
        let mut loaded = crate::store::load_store(&path).unwrap();
        hide_stored_addrs(&mut loaded, &key, &path);
        assert_eq!(loaded.alerts["a"][0]["addr"], tag);
        assert_eq!(crate::store::load_store(&path).unwrap().alerts["a"][0]["addr"], tag);
        clean();

        // Already hashed: left as it is. A backup that alone still holds one is rewritten.
        std::fs::write(backup_path(&path), &plain).unwrap();
        let mut loaded = crate::store::load_store(&path).unwrap();
        hide_stored_addrs(&mut loaded, &key, &path);
        assert_eq!(loaded.alerts["a"][0]["addr"], tag);
        clean();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restart_checks_and_dedupes_every_kind_and_saves_only_what_starts() {
        let server = server("alerts-restart").await;
        let stopped = |id: i64, mut alert: Value| {
            alert["id"] = json!(id);
            alert["active"] = json!(false);
            alert
        };
        let page = |level: f64| with(with(price(level), "server", json!(false)), "market", json!("okx-perp:BTCUSDT"));
        let broken_rule = with(rule("30"), "rule", json!({ "v": 1, "rows": [] }));
        let broken_script = with(script(), "script", json!({ "src": "plot(close)" }));
        server
            .seed("again", [
                stopped(1, price(1.0)),
                stopped(2, broken_rule),
                stopped(3, broken_script),
                kept(4, page(7.0)),
                stopped(5, page(7.0)),
                stopped(6, rule("30")),
                stopped(7, script()),
            ])
            .await;
        let (status, answer) = server.send(Method::POST, "/alerts/restart", "again", STRANGER, None).await;
        assert_eq!((status, answer), (200, json!({ "restarted": 3, "skipped": 3 })), "valid server alerts and none that is broken or a twin");
        let s = server.state.store.lock().await;
        let active = |id: i64| s.alerts["again"].iter().find(|a| id_of(a) == Some(id)).map(is_active);
        assert_eq!([1, 2, 3, 4, 5, 6, 7].map(active), [true, false, false, true, false, true, true].map(Some));
        let tag = server.state.addr_key.tag(STRANGER.unwrap().parse().unwrap());
        assert_eq!(s.alerts["again"].iter().find(|a| id_of(a) == Some(1)).unwrap()["addr"], json!(tag), "counted under the caller's address");
    }

    #[tokio::test]
    async fn restart_with_nothing_to_start_writes_nothing() {
        let server = server("alerts-restart-noop").await;
        assert_eq!(server.create("steady", price(1.0)).await.0, 201);
        server.flush().await;
        let before = server.state.store_file.writes();
        let (status, answer) = server.send(Method::POST, "/alerts/restart", "steady", None, None).await;
        assert_eq!((status, answer), (200, json!({ "restarted": 0, "skipped": 0 })));
        assert_eq!(server.state.store_file.writes(), before);
    }

    #[tokio::test]
    async fn an_edit_does_not_wait_for_a_save_in_progress() {
        let server = server("alerts-patch-locks").await;
        let (_, made) = server.create("quick", script()).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        // The disk is busy with a save: the store's write lock is held.
        let held = server.state.store_file.hold_for_test().await;
        let timeout = std::time::Duration::from_secs(5);
        let broken = json!({ "script": { "src": "plot(close", "inputs": [] } });
        let (status, body) = tokio::time::timeout(timeout, server.patch("quick", id, broken)).await.expect("refused without waiting for the save");
        assert_eq!(status, 400, "{body}");
        assert!(body["error"].as_str().unwrap().starts_with("script:"), "{body}");
        // A valid edit is kept in memory and answered; the file follows.
        let edit = json!({ "script": { "src": "alert(close > 200, \"up\")", "inputs": [] } });
        assert_eq!(tokio::time::timeout(timeout, server.patch("quick", id, edit)).await.expect("answered without waiting for the save").0, 200);
        assert!(server.state.store_file.has_unsaved());
        drop(held);
        server.flush().await;
        let saved = crate::store::load_store(&server.dir.join("muara-store.json")).unwrap();
        assert!(saved.alerts["quick"][0]["script"]["src"].as_str().unwrap().contains("200"));
    }

    #[tokio::test]
    async fn stopping_an_alert_that_is_stopped_writes_nothing() {
        let server = server("alerts-stop-noop").await;
        let (_, made) = server.create("stops", price(1.0)).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        assert_eq!(server.patch("stops", id, json!({ "active": false })).await.0, 200);
        server.flush().await;
        let before = server.state.store_file.writes();
        assert_eq!(server.patch("stops", id, json!({ "active": false })).await.0, 200, "answered as before");
        assert_eq!(server.send(Method::DELETE, "/alerts/9999", "stops", None, None).await.0, 204);
        assert_eq!(server.send(Method::DELETE, "/alerts?which=active", "stops", None, None).await.0, 200);
        assert_eq!(server.send(Method::DELETE, "/alerts/log", "stops", None, None).await.0, 204);
        assert_eq!(server.state.store_file.writes(), before);
        assert_eq!(server.patch("stops", id, json!({ "message": "now different" })).await.0, 200);
        server.flush().await;
        assert_eq!(server.state.store_file.writes(), before + 1, "a real change is saved");
    }

    #[test]
    fn a_plain_address_is_found_without_parsing_the_store() {
        let plain = br#"{"alerts":{"a":[{"id":1,"addr":"203.0.113.9"}]}}"#;
        let spaced = b"{\n  \"alerts\": {\"a\": [{\"addr\"  :\t\"2001:db8::1\"}]}}";
        let tagged = br#"{"alerts":{"a":[{"id":1,"addr":"h1:0123"},{"id":2,"addr":null}]}}"#;
        let none = br#"{"alerts":{"a":[{"id":1,"message":"the addr is \"x\""}]}}"#;
        assert!(holds_plain_addr(plain) && holds_plain_addr(spaced));
        assert!(!holds_plain_addr(tagged) && !holds_plain_addr(none) && !holds_plain_addr(b""));
        // A backup with none is read once and left, not parsed into a store.
        let dir = scratch("alerts-addr-skip");
        let key = AddrKey::load_or_create(&dir).unwrap();
        let path = dir.join("muara-store.json");
        let mut s = StoreData::new();
        s.alerts.insert("a".into(), vec![kept(1, price(1.0))]);
        std::fs::write(&path, serde_json::to_vec(&s).unwrap()).unwrap();
        std::fs::write(backup_path(&path), b"{ not json, and no address in it").unwrap();
        let mut loaded = crate::store::load_store(&path).unwrap();
        hide_stored_addrs(&mut loaded, &key, &path);
        assert_eq!(std::fs::read(backup_path(&path)).unwrap(), b"{ not json, and no address in it", "the backup is not rewritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_key_write_never_leaves_a_short_or_empty_key() {
        let dir = scratch("alerts-key-atomic");
        let path = dir.join(KEY_FILE);
        let key = [7u8; 32];
        // A first key that fails before it is in place leaves no file at all, and no temp.
        let failed = write_key(&path, &key, || Err(io::Error::other("simulated crash")));
        assert!(failed.is_err());
        assert!(!path.exists(), "no empty or partial key file");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no temp file left");
        // A key that is there and not usable is not truncated by a new one that fails.
        std::fs::write(&path, b"short").unwrap();
        assert!(write_key(&path, &key, || Err(io::Error::other("simulated crash"))).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"short", "what was there is as it was");
        // And the new one replaces it whole.
        let made = AddrKey::load_or_create(&dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
        assert_eq!(AddrKey::load_or_create(&dir).unwrap().0, made.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watchers_are_given_each_feed_once() {
        let mut s = StoreData::new();
        let watch = with(rule("30"), "markets", json!(["binance-perp:BTCUSDT", "bybit-perp:ETHUSDT"]));
        let mut stopped = kept(6, price(3.0));
        stopped["active"] = json!(false);
        s.alerts.insert("a".into(), vec![
            kept(2, price(1.0)),
            kept(3, watch),
            kept(4, with(price(1.0), "server", json!(false))),
            stopped,
            kept(7, with(price(1.0), "market", json!("okx-perp:BTCUSDT"))),
            kept(8, with(script(), "server", json!(true))),
        ]);
        s.alerts.insert("b".into(), vec![kept(1, price(2.0)), kept(5, rule("70"))]);

        let feeds: Vec<(&str, String, Option<&str>, Vec<(i64, Kind)>)> = server_watches(&s)
            .into_iter()
            .map(|(f, w)| (f.venue.id(), f.symbol, f.timeframe.map(ChartTimeframe::as_str), w.iter().map(|w| (w.id, w.kind)).collect()))
            .collect();
        let feed = |venue, symbol: &str, timeframe, watched: &[(i64, Kind)]| (venue, symbol.to_string(), timeframe, watched.to_vec());
        assert_eq!(feeds, vec![
            feed("binance-spot", "ETHUSDT", Some("4h"), &[(8, Kind::Script)]),
            feed("binance-perp", "BTCUSDT", Some("1m"), &[(3, Kind::Rule), (5, Kind::Rule)]),
            feed("bybit-perp", "BTCUSDT", None, &[(1, Kind::Price), (2, Kind::Price)]),
            feed("bybit-perp", "ETHUSDT", Some("1m"), &[(3, Kind::Rule)]),
        ]);
    }

    // ---- a stop is never refused; edits are counted where the body is read ----

    #[tokio::test]
    async fn a_stop_and_a_trigger_report_go_through_after_a_hundred_and_twenty_writes() {
        let server = server("alerts-stop-rate").await;
        let make = |level: f64| server.send(Method::POST, "/alerts", "busy", STRANGER, Some(price(level)));
        let ids: Vec<i64> = {
            let mut ids = Vec::new();
            for level in [1.0, 2.0, 3.0] {
                ids.push(make(level).await.1["alert"]["id"].as_i64().unwrap());
            }
            ids
        };
        let ip = rate_key(STRANGER.unwrap().parse().unwrap());
        for _ in 0..crate::admission::MAX_WRITES_PER_WINDOW + 5 {
            server.state.admission.allow_write(ip);
        }
        let patch = |id: i64, body: Value| {
            let server = &server;
            async move { server.send(Method::PATCH, &format!("/alerts/{id}"), "busy", STRANGER, Some(body)).await }
        };

        let (status, body) = patch(ids[0], json!({ "active": false })).await;
        assert_eq!(status, 200, "a stop is never refused: {body}");
        assert_eq!(body["alert"]["active"], json!(false));
        let (status, body) = patch(ids[1], json!({ "triggered": { "value": 2.5 } })).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["alert"]["active"], json!(false), "a trigger report stops it");

        let (status, body) = patch(ids[2], json!({ "message": "an edit" })).await;
        assert_eq!(status, 429, "an edit is counted: {body}");
        assert!(body["error"].as_str().unwrap().contains("too many saves"), "{body}");
        assert_eq!(server.state.store.lock().await.alerts["busy"].iter().find(|a| id_of(a) == Some(ids[2])).unwrap()["message"], Value::Null);
        assert_eq!(make(4.0).await.0, 429, "so is a new alert");
        // This machine is never asked, and another address has its own allowance.
        assert_eq!(server.patch("busy", ids[2], json!({ "message": "mine" })).await.0, 200);
        let other = server.send(Method::PATCH, &format!("/alerts/{}", ids[2]), "busy", Some("198.51.100.4"), Some(json!({ "message": "other" }))).await;
        assert_eq!(other.0, 200);
    }

    /// Have alert `id` of `owner` last fire `ago` milliseconds before now.
    async fn fired_ago(server: &Server, owner: &str, id: i64, ago: i64) {
        let mut s = server.state.store.lock().await;
        let alert = s.alerts.get_mut(owner).unwrap().iter_mut().find(|a| id_of(a) == Some(id)).unwrap();
        alert["triggeredAt"] = json!(now_ms() - ago);
    }

    #[tokio::test]
    async fn an_every_time_alert_keeps_running_and_logs_one_firing_a_minute() {
        let server = server("alerts-repeat").await;
        let (_, made) = server.create("again", with(price(1.0), "repeat", json!(true))).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        let report = |value: f64| server.patch("again", id, json!({ "triggered": { "value": value } }));
        let logged = || async { server.state.store.lock().await.alert_log.get("again").map_or(0, Vec::len) };

        let (status, body) = report(2.0).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!((body["alert"]["active"].clone(), body["alert"]["triggerPrice"].clone()), (json!(true), json!(2.0)));
        assert!(body["alert"]["triggeredAt"].is_i64());
        assert_eq!((body["log"]["alertId"].as_i64(), body["log"]["value"].clone()), (Some(id), json!(2.0)));
        assert_eq!(logged().await, 1);

        // Another tab reports the same firing.
        let (status, second) = report(3.0).await;
        assert_eq!(status, 200, "{second}");
        assert_eq!(second["log"], Value::Null);
        assert_eq!(second["alert"], body["alert"], "nothing of it moved");
        assert_eq!(logged().await, 1);

        fired_ago(&server, "again", id, EVERY_TIME_GAP_MS + 1_000).await;
        let (status, third) = report(4.0).await;
        assert_eq!(status, 200, "{third}");
        assert_eq!((third["alert"]["active"].clone(), third["log"]["value"].clone()), (json!(true), json!(4.0)));
        assert_eq!(logged().await, 2);
    }

    #[tokio::test]
    async fn a_once_alert_stops_at_its_trigger() {
        let server = server("alerts-once").await;
        let (_, made) = server.create("once", price(1.0)).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        let (status, body) = server.patch("once", id, json!({ "triggered": { "value": 2.0 } })).await;
        assert_eq!((status, body["alert"]["active"].clone(), body["log"]["value"].clone()), (200, json!(false), json!(2.0)), "{body}");
        fired_ago(&server, "once", id, EVERY_TIME_GAP_MS + 1_000).await;
        let (_, again) = server.patch("once", id, json!({ "triggered": { "value": 3.0 } })).await;
        assert_eq!(again["log"], Value::Null, "stopped is stopped");
        assert_eq!(server.state.store.lock().await.alert_log["once"].len(), 1);
    }

    #[tokio::test]
    async fn a_patch_reads_at_most_thirty_two_kilobytes() {
        let server = server("alerts-patch-body").await;
        let (_, made) = server.create("padded", price(1.0)).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        let send = |padding: usize| {
            let body = format!("{{\"active\":false}}{}", " ".repeat(padding));
            server
                .client
                .patch(format!("{}/alerts/{id}", server.base))
                .header("x-muara-owner", "padded")
                .header("content-type", "application/json")
                .body(body)
                .send()
        };
        assert_eq!(send(100 * 1024).await.unwrap().status().as_u16(), 413, "read no further than the limit");
        assert_eq!(send(10 * 1024).await.unwrap().status().as_u16(), 200);
    }

    #[tokio::test]
    async fn an_alert_that_changed_since_it_was_checked_is_not_patched_but_asked_to_retry() {
        let server = server("alerts-race").await;
        let (_, made) = server.create("racer", script()).await;
        let id = made["alert"]["id"].as_i64().unwrap();
        let who = crate::admission::Admission::caller_for_test("racer", "203.0.113.9");
        let body = json!({ "script": { "src": "alert(close > 300, \"up\")", "inputs": [] } });
        let body = body.as_object().unwrap();
        let patch = |prepared| Patch { id, body, trigger: None, prepared, stop_only: false };

        let prepared = prepare(&server.state, "racer", id, body).await.ok().unwrap();
        assert!(prepared.is_some());
        // Between the check and the change, the alert is edited by someone else.
        server.state.store.lock().await.alerts.get_mut("racer").unwrap()[0]["message"] = json!("changed under it");

        let answer = apply_patch(&server.state, &who, None, patch(prepared)).await;
        assert_eq!(answer.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(answer.into_body(), 1024).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({ "error": "changed, retry" }));
        assert!(server.state.store.lock().await.alerts["racer"][0]["script"]["src"].as_str().unwrap().contains("100"), "not patched");

        // Retried, it is checked against the alert as it is now, and made.
        let prepared = prepare(&server.state, "racer", id, body).await.ok().unwrap();
        assert_eq!(apply_patch(&server.state, &who, None, patch(prepared)).await.status(), StatusCode::OK);
        let s = server.state.store.lock().await;
        assert!(s.alerts["racer"][0]["script"]["src"].as_str().unwrap().contains("300"));
        assert_eq!(s.alerts["racer"][0]["message"], json!("changed under it"));
    }

    // ---- server alerts of owners who stay away ----

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    fn running(id: i64, body: Value) -> Value {
        kept(id, body)
    }

    #[tokio::test]
    async fn the_server_alerts_of_an_owner_unheard_from_for_thirty_days_are_stopped_not_deleted() {
        let server = server("alerts-idle").await;
        let page = with(with(price(7.0), "server", json!(false)), "market", json!("okx-perp:BTCUSDT"));
        server.seed("away", [running(1, price(1.0)), running(2, rule("30")), running(3, page)]).await;
        server.seed("back", [running(4, price(4.0))]).await;
        server.seed("stopped-already", [with(running(5, price(5.0)), "active", json!(false))]).await;
        let t0 = 1_800_000_000_000;

        // Alerts from before anyone was noted: their days start now, none stops.
        assert_eq!(expire_idle(&server.state, t0).await, 0);
        {
            let s = server.state.store.lock().await;
            assert_eq!((s.last_seen["away"], s.last_seen["back"]), (t0, t0));
            assert!(!s.last_seen.contains_key("stopped-already"), "nothing of theirs runs on the server");
        }
        assert_eq!(expire_idle(&server.state, t0 + 29 * DAY_MS).await, 0, "inside the days");

        // One comes back on day 29; the other does not.
        note_seen_at(&server.state, "back", t0 + 29 * DAY_MS).await;
        assert_eq!(expire_idle(&server.state, t0 + SERVER_ALERT_IDLE_DAYS * DAY_MS).await, 2, "the owner's two server alerts, not the page's own");
        let s = server.state.store.lock().await;
        let active = |owner: &str, id: i64| s.alerts[owner].iter().find(|a| id_of(a) == Some(id)).map(is_active);
        assert_eq!([active("away", 1), active("away", 2), active("away", 3), active("back", 4)], [Some(false), Some(false), Some(true), Some(true)]);
        let log = &s.alert_log["away"];
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|e| e["message"] == json!("stopped: owner inactive 30 days")));
        let mut logged: Vec<i64> = log.iter().map(|e| e["alertId"].as_i64().unwrap()).collect();
        logged.sort_unstable();
        assert_eq!(logged, [1, 2]);
        assert!(!s.alert_log.contains_key("back"));
        drop(s);

        // Stopped alerts are not looked at again: only the one who came back on day 29 and then left is.
        assert_eq!(expire_idle(&server.state, t0 + 90 * DAY_MS).await, 1);
        assert_eq!(server.state.store.lock().await.alert_log["away"].len(), 2);
        assert_eq!(expire_idle(&server.state, t0 + 91 * DAY_MS).await, 0);
        // The owner can start them again, as with any stopped alert.
        let (status, answer) = server.send(Method::POST, "/alerts/restart", "away", None, None).await;
        assert_eq!((status, answer["restarted"].as_i64()), (200, Some(2)));
    }

    #[tokio::test]
    async fn an_owner_is_noted_as_seen_once_an_hour_by_what_they_read_or_write() {
        let server = server("alerts-seen").await;
        server.seed("known", [running(1, price(1.0))]).await;
        server.seed("plain", [running(2, with(price(2.0), "server", json!(false)))]).await;
        let seen = |owner: &'static str| {
            let server = &server;
            async move { server.state.store.lock().await.last_seen.get(owner).copied() }
        };
        let t0 = 1_800_000_000_000;
        let hour = 60 * 60 * 1000;
        note_seen_at(&server.state, "known", t0).await;
        note_seen_at(&server.state, "known", t0 + hour / 2).await;
        assert_eq!(seen("known").await, Some(t0), "not twice within the hour");
        note_seen_at(&server.state, "known", t0 + hour).await;
        assert_eq!(seen("known").await, Some(t0 + hour));
        note_seen_at(&server.state, "plain", t0).await;
        note_seen_at(&server.state, "nobody", t0).await;
        assert_eq!((seen("plain").await, seen("nobody").await), (None, None), "only owners with a server alert running are noted");
        server.flush().await;
        assert_eq!(crate::store::load_store(&server.dir.join("muara-store.json")).unwrap().last_seen["known"], t0 + hour);

        // Reading their alerts, and any write of theirs, notes them, as of now.
        let old = now_ms() - 2 * hour;
        server.state.store.lock().await.last_seen.insert("known".into(), old);
        assert_eq!(server.send(Method::GET, "/alerts", "known", None, None).await.0, 200);
        let after_read = seen("known").await.unwrap();
        assert!(after_read > old + hour, "{after_read} vs {old}");
        server.state.store.lock().await.last_seen.insert("known".into(), old);
        assert_eq!(server.send(Method::PUT, "/account/favourites/BTCUSDT", "known", None, None).await.0, 204);
        assert!(seen("known").await.unwrap() > old + hour, "a write of any kind");
    }

    #[tokio::test]
    async fn a_note_dated_ahead_of_now_is_seen_now_and_does_not_hold_later_notes_off() {
        let server = server("alerts-clock-back").await;
        server.seed("ahead", [running(1, price(1.0))]).await;
        let seen = || async { server.state.store.lock().await.last_seen.get("ahead").copied() };
        let t0 = 1_800_000_000_000;
        let ahead = t0 + 100 * DAY_MS;

        // The phone's clock went back: the note is made again as of now, not waited out.
        server.state.store.lock().await.last_seen.insert("ahead".into(), ahead);
        note_seen_at(&server.state, "ahead", t0).await;
        assert_eq!(seen().await, Some(t0));

        // For expiry the owner counts as seen now, and the days run from there.
        server.state.store.lock().await.last_seen.insert("ahead".into(), ahead);
        assert_eq!(expire_idle(&server.state, t0).await, 0);
        assert_eq!(seen().await, Some(t0), "made again as of now");
        assert_eq!(expire_idle(&server.state, t0 + 29 * DAY_MS).await, 0);
        assert_eq!(expire_idle(&server.state, t0 + SERVER_ALERT_IDLE_DAYS * DAY_MS).await, 1);
    }

    #[tokio::test]
    async fn an_idle_stop_logs_under_an_id_no_other_entry_has() {
        let server = server("alerts-log-ids").await;
        server.seed("away", [running(1, price(1.0)), running(2, rule("30"))]).await;
        let t0 = 1_800_000_000_000;
        let stop_at = t0 + SERVER_ALERT_IDLE_DAYS * DAY_MS;
        {
            // A trigger was logged in the very millisecond the stops will be, and the next.
            let mut s = server.state.store.lock().await;
            s.last_seen.insert("away".into(), t0);
            s.alert_log.insert("away".into(), vec![json!({ "id": stop_at, "alertId": 9 }), json!({ "id": stop_at + 1, "alertId": 9 })]);
        }
        assert_eq!(expire_idle(&server.state, stop_at).await, 2);
        let s = server.state.store.lock().await;
        let mut ids: Vec<i64> = s.alert_log["away"].iter().map(|e| e["id"].as_i64().unwrap()).collect();
        assert_eq!(ids.len(), 4);
        ids.sort_unstable();
        assert_eq!(ids, [stop_at, stop_at + 1, stop_at + 2, stop_at + 3], "none shared");
    }

    #[tokio::test]
    async fn stopping_an_alert_that_is_stopped_answers_without_a_commit() {
        let server = server("alerts-stop-stopped").await;
        let own = |level: f64| with(price(level), "server", json!(false));
        server.seed("quiet", [with(kept(1, own(1.0)), "active", json!(false)), kept(2, own(2.0))]).await;
        let commits = || server.state.store_file.commit_attempts();
        let before = commits();

        let (status, body) = server.patch("quiet", 1, json!({ "active": false })).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!((body["alert"]["id"].as_i64(), body["alert"]["active"].clone(), body["log"].clone()), (Some(1), json!(false), Value::Null));
        assert_eq!(commits(), before, "nothing to commit for an alert already stopped");

        // A running one is stopped, and that is a commit.
        let (status, body) = server.patch("quiet", 2, json!({ "active": false })).await;
        assert_eq!((status, body["alert"]["active"].clone()), (200, json!(false)), "{body}");
        assert_eq!(commits(), before + 1);
        assert!(server.state.store_file.has_unsaved());
        // Stopped now, so again it asks nothing; and an alert that is not there is still 404.
        assert_eq!(server.patch("quiet", 2, json!({ "active": false })).await.0, 200);
        assert_eq!(commits(), before + 1);
        assert_eq!(server.patch("quiet", 99, json!({ "active": false })).await.0, 404);
    }

    // ---- started again, and refused ----

    /// A stopped alert that has fired, with what its watcher remembered.
    fn fired(id: i64, mut body: Value) -> Value {
        body["id"] = json!(id);
        body["active"] = json!(false);
        body["triggeredAt"] = json!(1_700_000_000_000_i64);
        body["state"] = json!({ "bar": 1_699_999_940_000_i64 });
        body
    }

    async fn stored(server: &Server, owner: &str, id: i64) -> Value {
        server.state.store.lock().await.alerts[owner].iter().find(|a| id_of(a) == Some(id)).cloned().unwrap()
    }

    #[tokio::test]
    async fn an_alert_started_again_by_a_patch_starts_fresh() {
        let server = server("alerts-again-patch").await;
        let page = with(with(price(7.0), "server", json!(false)), "market", json!("okx-perp:BTCUSDT"));
        server.seed("again-owner", [fired(1, with(rule("30"), "repeat", json!(true))), fired(2, price(1.0)), fired(3, page)]).await;

        // A stopped alert edited but not started keeps when it fired.
        assert_eq!(server.patch("again-owner", 1, json!({ "message": "later" })).await.0, 200);
        assert_eq!(stored(&server, "again-owner", 1).await["triggeredAt"], json!(1_700_000_000_000_i64));
        for id in [1, 2, 3] {
            let (status, body) = server.patch("again-owner", id, json!({ "active": true })).await;
            assert_eq!((status, body["alert"]["triggeredAt"].clone()), (200, Value::Null), "{body}");
            let kept = stored(&server, "again-owner", id).await;
            assert_eq!((kept["triggeredAt"].clone(), kept.get("state")), (Value::Null, None), "{id}");
        }
    }

    #[tokio::test]
    async fn alerts_started_again_all_at_once_start_fresh() {
        let server = server("alerts-again-all").await;
        server.seed("again-owner", [fired(1, rule("30")), fired(2, price(1.0))]).await;
        let (status, answer) = server.send(Method::POST, "/alerts/restart", "again-owner", None, None).await;
        assert_eq!((status, answer), (200, json!({ "restarted": 2, "skipped": 0 })));
        for id in [1, 2] {
            let kept = stored(&server, "again-owner", id).await;
            assert_eq!((kept["active"].clone(), kept["triggeredAt"].clone(), kept.get("state")), (json!(true), Value::Null, None), "{id}");
        }
    }

    #[tokio::test]
    async fn a_rule_that_can_never_fire_at_its_timeframe_is_refused() {
        let server = server("alerts-never").await;
        let over_vwap = |anchor: &str| json!({ "v": 1, "rows": [{ "source": "close", "op": "crossing_up", "target": format!("vwap:{anchor}/vwap") }] });
        let ruled = |timeframe: &str, anchor: &str| with(with(rule("30"), "timeframe", json!(timeframe)), "rule", over_vwap(anchor));

        // A daily VWAP on daily bars holds nothing, on the server or in a page.
        let engine = muara_rules_wasm::read_rule(&over_vwap("0").to_string()).unwrap().alert_check(Some(Interval::D1)).unwrap_err();
        for server_side in [true, false] {
            let (status, body) = server.create("never", with(ruled("1d", "0"), "server", json!(server_side))).await;
            assert_eq!((status, body["error"].clone()), (400, json!(format!("rule: {}: {}", engine.what, engine.token))));
        }
        // One that is silent only part of the time is taken.
        let partial = muara_rules_wasm::read_rule(&over_vwap("2").to_string()).unwrap().alert_check(Some(Interval::M15)).unwrap();
        assert!(!partial.is_empty());
        let (status, body) = server.create("never", ruled("15m", "2")).await;
        assert_eq!(status, 201, "{body}");
        // An edit is held to the same.
        let id = body["alert"]["id"].as_i64().unwrap();
        let (status, body) = server.patch("never", id, json!({ "timeframe": "1M" })).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(stored(&server, "never", id).await["timeframe"], json!("15m"));

        // The server weighs exchange intervals; a page folds the longer ones itself.
        assert_eq!(server.create("never", with(rule("31"), "timeframe", json!("2d"))).await.0, 400);
        assert_eq!(server.create("never", with(with(rule("31"), "timeframe", json!("2d")), "server", json!(false))).await.0, 201);
    }

    #[tokio::test]
    async fn a_delta_rule_is_not_set_where_no_taker_volume_is_sent() {
        let server = server("alerts-delta").await;
        let delta = with(rule("30"), "rule", json!({ "v": 1, "rows": [{ "source": "volumedelta:0/histogram", "op": "greater", "target": "0" }] }));
        for market in ["bybit-perp:BTCUSDT", "bybit-spot:BTCUSDT"] {
            let (status, body) = server.create("delta", with(delta.clone(), "market", json!(market))).await;
            assert_eq!(status, 400, "{body}");
            assert!(body["error"].as_str().unwrap().contains("taker volume"), "{body}");
        }
        assert_eq!(server.create("delta", delta.clone()).await.0, 201, "Binance sends it");
        let mixed = with(delta.clone(), "markets", json!(["bybit-perp:ETHUSDT", "binance-perp:ETHUSDT"]));
        assert_eq!(server.create("delta", mixed).await.0, 201, "it can fire on one of them");
        let page = with(with(delta, "market", json!("bybit-perp:BTCUSDT")), "server", json!(false));
        assert_eq!(server.create("delta", page).await.0, 201, "a page's own is the page's to weigh");
    }

    #[tokio::test]
    async fn the_server_takes_no_script_alert_yet() {
        let server = server("alerts-no-script").await;
        let why = json!("server script alerts are not available yet");
        let (status, body) = server.create("script-owner", with(script(), "server", json!(true))).await;
        assert_eq!((status, body["error"].clone()), (400, why.clone()));
        let (status, body) = server.create("script-owner", script()).await;
        assert_eq!(status, 201, "{body}");
        let id = body["alert"]["id"].as_i64().unwrap();
        let (status, body) = server.patch("script-owner", id, json!({ "server": true })).await;
        assert_eq!((status, body["error"].clone()), (400, why));
        // One kept from before is not started again, and is still stopped by hand.
        let old = with(script(), "server", json!(true));
        server.seed("old-owner", [fired(7, old.clone()), kept(8, old)]).await;
        assert_eq!(server.patch("old-owner", 7, json!({ "active": true })).await.0, 400);
        assert_eq!(server.patch("old-owner", 8, json!({ "active": false })).await.0, 200);
        let (_, restarted) = server.send(Method::POST, "/alerts/restart", "old-owner", None, None).await;
        assert_eq!(restarted, json!({ "restarted": 0, "skipped": 2 }));
    }
}
