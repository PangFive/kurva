//! Who may add to the store, and how much. The server has no login and the owner
//! is whatever the client sends, so limits are held per caller address and on
//! the store's size, never on a number of owners a stranger could use up.
//! Deleting and stopping an alert are never refused: `allow_write`, which turns
//! an address away after a hundred and twenty writes in a minute, is asked of
//! edits and never of a stop or a trigger report.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::store::{json_size, StoreData};

const MIB: usize = 1024 * 1024;

/// The most the whole store may hold.
pub(crate) const MAX_STORE_BYTES: usize = 32 * MIB;
/// Above this no new owner is taken, which leaves the rest to those already there.
pub(crate) const NEW_OWNER_STORE_BYTES: usize = 24 * MIB;
/// The most one owner may hold, unless they are on this machine.
pub(crate) const MAX_OWNER_BYTES: usize = MIB;
/// How much one address may add within `RATE_WINDOW`.
pub(crate) const MAX_GROWTH_PER_IP: usize = 4 * MIB;
/// How many new owners one address may bring within `RATE_WINDOW`.
pub(crate) const MAX_NEW_OWNERS_PER_IP: usize = 10;
pub(crate) const RATE_WINDOW: Duration = Duration::from_secs(60 * 60);
/// Additions closer together than this are counted as one.
const GROWTH_SLOT: Duration = Duration::from_secs(60);
/// A backstop only; the byte limits are reached long before.
pub(crate) const MAX_STORE_OWNERS: usize = 50_000;
/// Named layouts per owner, besides the `default` one the page saves itself to.
pub(crate) const MAX_WORKSPACES_PER_OWNER: usize = 20;
/// Addresses whose use is held at once; the one longest unseen makes room for a new one.
pub(crate) const MAX_TRACKED_IPS: usize = 4_096;
/// Writes one address may make in `WRITE_WINDOW`, unless it is on this machine.
pub(crate) const MAX_WRITES_PER_WINDOW: u32 = 120;
pub(crate) const WRITE_WINDOW: Duration = Duration::from_secs(60);

/// What one request added against its address, to give back if its save fails.
#[derive(Clone, Debug)]
pub(crate) struct Charge {
    ip: IpAddr,
    /// The owner counted as new from this address, if this request is the one that brought them.
    joined: Option<String>,
    growth: usize,
}

/// Who is writing: the owner they name, and where they call from.
pub(crate) struct Caller {
    pub(crate) owner: String,
    ip: IpAddr,
    /// On this machine and not through the tunnel: not held to the limits of strangers.
    local: bool,
    /// What the request was charged, set by `Admission` once it takes the change.
    charged: Mutex<Option<Charge>>,
}

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let Some(&ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            return Err(refused(StatusCode::INTERNAL_SERVER_ERROR, "caller address unknown"));
        };
        Ok(Self {
            owner: crate::owner_id(&parts.headers),
            ip: rate_key(crate::admin::caller(&parts.headers, peer)),
            local: crate::admin::is_local(&parts.headers, peer),
            charged: Mutex::new(None),
        })
    }
}

/// How many leading bits of an IPv6 address name a caller: a /48 is what a
/// household or an office is handed, with 65,536 /64s to spread over, so a /64
/// would let one of them out of every limit.
const IPV6_CALLER_BITS: u32 = 48;

/// The address every per-address limit is counted under (new owners, bytes, writes,
/// server alerts and markets): an IPv4 caller by address, an IPv6 caller by its /48.
pub(crate) fn rate_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << (128 - IPV6_CALLER_BITS)))),
        v4 => v4,
    }
}

/// The answer to an address over its allowance of writes.
pub(crate) fn too_many_saves() -> Response {
    refused(StatusCode::TOO_MANY_REQUESTS, "too many saves from your address; try again in a minute")
}

fn refused(status: StatusCode, why: &str) -> Response {
    (status, Json(json!({ "error": why }))).into_response()
}

fn store_full() -> Response {
    refused(StatusCode::PAYLOAD_TOO_LARGE, "the server's store is full; delete something first")
}

#[derive(Default)]
struct Usage {
    /// New owners brought, and when.
    joined: Vec<(Instant, String)>,
    /// Bytes added, and when.
    grown: Vec<(Instant, usize)>,
    /// When it was first held, to tell it from an older one of the same address.
    born: u64,
}

impl Usage {
    fn grown_bytes(&self) -> usize {
        self.grown.iter().map(|(_, bytes)| bytes).sum()
    }

    fn grow(&mut self, now: Instant, bytes: usize) {
        match self.grown.last_mut() {
            Some((at, sum)) if now.duration_since(*at) < GROWTH_SLOT => *sum += bytes,
            _ => self.grown.push((now, bytes)),
        }
    }

    /// Forget what is older than the window. Says whether anything is left.
    fn expire(&mut self, now: Instant) -> bool {
        self.joined.retain(|(at, _)| now.duration_since(*at) < RATE_WINDOW);
        self.grown.retain(|(at, _)| now.duration_since(*at) < RATE_WINDOW);
        !self.joined.is_empty() || !self.grown.is_empty()
    }
}

/// The addresses in use, at most `MAX_TRACKED_IPS`: the one held longest makes
/// room for a new one, and a refused request holds none.
#[derive(Default)]
struct Tracked {
    by_ip: HashMap<IpAddr, Usage>,
    /// Addresses by when they were first held, oldest first; an entry whose
    /// `born` no longer matches is gone or replaced.
    order: VecDeque<(u64, IpAddr)>,
    births: u64,
}

impl Tracked {
    /// `ip`'s usage with expired entries dropped, if it holds any.
    fn live(&mut self, ip: IpAddr, now: Instant) -> Option<&Usage> {
        if !self.by_ip.get_mut(&ip)?.expire(now) {
            self.by_ip.remove(&ip);
            return None;
        }
        self.by_ip.get(&ip)
    }

    fn hold(&mut self, ip: IpAddr) -> &mut Usage {
        if !self.by_ip.contains_key(&ip) {
            while self.by_ip.len() >= MAX_TRACKED_IPS {
                let Some((born, oldest)) = self.order.pop_front() else { break };
                if self.by_ip.get(&oldest).is_some_and(|usage| usage.born == born) {
                    self.by_ip.remove(&oldest);
                }
            }
            if self.order.len() > 2 * MAX_TRACKED_IPS {
                let by_ip = &self.by_ip;
                self.order.retain(|(born, ip)| by_ip.get(ip).is_some_and(|usage| usage.born == *born));
            }
            self.births += 1;
            self.order.push_back((self.births, ip));
            self.by_ip.insert(ip, Usage { born: self.births, ..Usage::default() });
        }
        self.by_ip.get_mut(&ip).expect("held above")
    }
}

#[derive(Default)]
pub(crate) struct Admission {
    tracked: Mutex<Tracked>,
    /// Writes of the current minute, by address.
    writes: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl Admission {
    /// Count one write from `ip`, and say whether it is within the minute's allowance.
    /// A refused write is counted too, so hammering gets no further. Callers on this
    /// machine are not asked.
    pub(crate) fn allow_write(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut writes = self.writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !writes.contains_key(&ip) && writes.len() >= MAX_TRACKED_IPS {
            writes.retain(|_, (at, _)| now.duration_since(*at) < WRITE_WINDOW);
            if writes.len() >= MAX_TRACKED_IPS {
                if let Some(oldest) = writes.iter().min_by_key(|(_, (at, _))| *at).map(|(ip, _)| *ip) {
                    writes.remove(&oldest);
                }
            }
        }
        let (since, count) = writes.entry(ip).or_insert((now, 0));
        if now.duration_since(*since) >= WRITE_WINDOW {
            (*since, *count) = (now, 0);
        }
        *count = count.saturating_add(1);
        *count <= MAX_WRITES_PER_WINDOW
    }

    /// A caller as `owner` from `ip` (through the tunnel), for other modules' tests.
    #[cfg(test)]
    pub(crate) fn caller_for_test(owner: &str, ip: &str) -> Caller {
        Caller { owner: owner.into(), ip: rate_key(ip.parse().unwrap()), local: false, charged: Mutex::new(None) }
    }

    /// A caller on this machine as `owner`, for other modules' tests.
    #[cfg(test)]
    pub(crate) fn local_caller_for_test(owner: &str) -> Caller {
        Caller { owner: owner.into(), ip: "127.0.0.1".parse().unwrap(), local: true, charged: Mutex::new(None) }
    }

    /// `allow_write` for `who`: a caller on this machine is never asked.
    pub(crate) fn allow_write_by(&self, who: &Caller) -> bool {
        who.local || self.allow_write(who.ip)
    }

    /// Make a change that may add data or a new owner, and refuse it if it goes
    /// over a limit. For use inside `StoreFile::commit`, which undoes a refused
    /// change; every route that can create an owner goes through here.
    ///
    /// Owners already there and callers on this machine are always taken.
    pub(crate) fn write<T>(
        &self,
        s: &mut StoreData,
        who: &Caller,
        change: impl FnOnce(&mut StoreData) -> Result<T, Response>,
    ) -> Result<T, Response> {
        let existed = s.has_owner(&who.owner);
        let before = s.owner_bytes(&who.owner);
        let out = change(s)?;
        let joined = !existed && s.has_owner(&who.owner);
        let after = s.owner_bytes(&who.owner);
        let growth = after.saturating_sub(before);
        if !joined && growth == 0 {
            return Ok(out);
        }
        let total = s.store_bytes_with(before, after);
        if total > MAX_STORE_BYTES {
            return Err(store_full());
        }
        if who.local {
            return Ok(out);
        }
        if joined {
            if total.saturating_sub(after) > NEW_OWNER_STORE_BYTES {
                return Err(store_full());
            }
            if s.owner_count() > MAX_STORE_OWNERS {
                return Err(refused(StatusCode::TOO_MANY_REQUESTS, "the server takes no more new users"));
            }
        }
        if after > MAX_OWNER_BYTES && growth > 0 {
            return Err(refused(StatusCode::PAYLOAD_TOO_LARGE, "your saved data is over 1 MB; delete something first"));
        }
        self.charge(who, joined, growth)?;
        Ok(out)
    }

    /// Count a new owner and `growth` bytes against the caller's address, or refuse both.
    /// What was counted is noted on `who`, to be given back by `refund`.
    fn charge(&self, who: &Caller, joined: bool, growth: usize) -> Result<(), Response> {
        let now = Instant::now();
        let mut tracked = self.tracked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let usage = tracked.live(who.ip, now);
        // An owner emptied and filled again is not another new owner.
        let new_owner = joined && !usage.is_some_and(|u| u.joined.iter().any(|(_, owner)| *owner == who.owner));
        if new_owner && usage.map_or(0, |u| u.joined.len()) >= MAX_NEW_OWNERS_PER_IP {
            return Err(refused(StatusCode::TOO_MANY_REQUESTS, "too many new users from your address; try again in an hour"));
        }
        if growth > 0 && usage.map_or(0, Usage::grown_bytes) + growth > MAX_GROWTH_PER_IP {
            return Err(refused(StatusCode::TOO_MANY_REQUESTS, "too much saved from your address; try again in an hour"));
        }
        if !new_owner && growth == 0 {
            return Ok(());
        }
        let usage = tracked.hold(who.ip);
        if new_owner {
            usage.joined.push((now, who.owner.clone()));
        }
        if growth > 0 {
            usage.grow(now, growth);
        }
        *who.charged.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Charge { ip: who.ip, joined: new_owner.then(|| who.owner.clone()), growth });
        Ok(())
    }

    /// Give back what `who`'s request was charged: its save failed, so it added nothing.
    pub(crate) fn refund(&self, who: &Caller) {
        let Some(charge) = who.charged.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return };
        let mut tracked = self.tracked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(usage) = tracked.by_ip.get_mut(&charge.ip) else { return };
        if let Some(owner) = charge.joined {
            if let Some(at) = usage.joined.iter().rposition(|(_, joined)| *joined == owner) {
                usage.joined.remove(at);
            }
        }
        let mut owed = charge.growth;
        for (_, bytes) in usage.grown.iter_mut().rev() {
            let back = owed.min(*bytes);
            *bytes -= back;
            owed -= back;
        }
        usage.grown.retain(|(_, bytes)| *bytes > 0);
    }

    /// An alert that fired is always stopped. Its log entry adds data, so where
    /// there is no room the oldest entries make way for it. `before` is the
    /// owner's size before the trigger.
    pub(crate) fn fit_trigger(&self, s: &mut StoreData, who: &Caller, before: usize) {
        let after = s.owner_bytes(&who.owner);
        let mut excess = after.saturating_sub(before);
        if who.local || excess == 0 {
            return;
        }
        if after <= MAX_OWNER_BYTES && s.store_bytes_with(before, after) <= MAX_STORE_BYTES && self.charge(who, false, excess).is_ok() {
            return;
        }
        if let Some(log) = s.alert_log.get_mut(&who.owner) {
            while excess > 0 {
                let Some(oldest) = log.pop() else { break };
                excess = excess.saturating_sub(json_size(&oldest) + 1);
            }
        }
    }
}

// ------------------------------------------------------------------ Upstream reads of the feed routes

/// Reads of the data providers one address may start in a minute (a cache hit, or a read joined to one
/// already out, is not one), unless it is on this machine. The server reaches the providers from ONE
/// address for everybody, so what one stranger spends is taken from all.
pub(crate) const FEED_UPSTREAM_PER_MIN: u32 = 60;
/// What an address may start at once: a chart opening with its studies asks for a dozen different pages.
pub(crate) const FEED_UPSTREAM_BURST: u32 = 20;
/// Reads all addresses together may start in a minute: this is what the providers see.
pub(crate) const FEED_UPSTREAM_GLOBAL_PER_MIN: u32 = 300;
pub(crate) const FEED_UPSTREAM_GLOBAL_BURST: u32 = 60;

tokio::task_local! {
    /// Who the feed request being answered is from: `None` is a caller on this machine, who is not held to
    /// the limit. A read outside any request (a test, a job of the server's own) has no entry and is not asked.
    static UPSTREAM_CALLER: Option<IpAddr>;
}

impl Caller {
    /// The address the feed limits count this caller under; none for a caller on this machine.
    pub(crate) fn upstream_key(&self) -> Option<IpAddr> {
        (!self.local).then_some(self.ip)
    }
}

/// Run `answer` (a feed read) on behalf of `who`, so that the reads it starts upstream are counted against them.
pub(crate) async fn as_feed_caller<F: std::future::Future>(who: &Caller, answer: F) -> F::Output {
    UPSTREAM_CALLER.scope(who.upstream_key(), answer).await
}

/// The answer to a read over its allowance: the web client takes any `ok: false` as a failure and waits
/// before asking again (never as the end of the data).
#[derive(Debug)]
pub(crate) struct Busy {
    pub(crate) retry_after_secs: u64,
}

impl IntoResponse for Busy {
    fn into_response(self) -> Response {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(axum::http::header::RETRY_AFTER, self.retry_after_secs.to_string()), (axum::http::header::CACHE_CONTROL, "no-store".to_string())],
            Json(json!({ "ok": false, "reason": "busy, retry shortly" })),
        )
            .into_response()
    }
}

/// A bucket that holds up to `capacity` reads and gains `per_sec` of them each second.
#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn full(capacity: u32, now: Instant) -> Self {
        Self { tokens: f64::from(capacity), at: now }
    }

    fn refill(&mut self, now: Instant, per_sec: f64, capacity: u32) {
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * per_sec;
        self.tokens = (self.tokens + gained).min(f64::from(capacity));
        self.at = now;
    }

    /// Whole seconds until `cost` is there.
    fn wait_secs(&self, cost: f64, per_sec: f64) -> u64 {
        (((cost - self.tokens) / per_sec).ceil() as u64).max(1)
    }
}

#[derive(Default)]
struct Spent {
    by_ip: HashMap<IpAddr, Bucket>,
    global: Option<Bucket>,
}

/// Counts the reads of the data providers that feed requests start, per address and for all of them.
/// Both are token buckets, so a page opening gets its burst and a loop gets the rate. The map holds at most
/// `MAX_TRACKED_IPS` addresses and nothing that is no longer owed anything.
#[derive(Default)]
pub(crate) struct UpstreamLimiter {
    spent: Mutex<Spent>,
}

impl UpstreamLimiter {
    /// Count `cost` reads against the request being answered. A caller on this machine, and a read
    /// outside any request, are not counted.
    pub(crate) fn admit(&self, cost: u32) -> Result<(), Busy> {
        match UPSTREAM_CALLER.try_with(|who| *who) {
            Ok(Some(ip)) => self.admit_for(ip, cost, Instant::now()),
            _ => Ok(()),
        }
    }

    /// Count `cost` reads against `ip` (already through `rate_key`) and all addresses at `now`; refuse
    /// both or take both, and a refusal takes nothing.
    pub(crate) fn admit_for(&self, ip: IpAddr, cost: u32, now: Instant) -> Result<(), Busy> {
        let per_ip_rate = f64::from(FEED_UPSTREAM_PER_MIN) / 60.0;
        let global_rate = f64::from(FEED_UPSTREAM_GLOBAL_PER_MIN) / 60.0;
        let cost = f64::from(cost.max(1)).min(f64::from(FEED_UPSTREAM_BURST));
        let mut spent = self.spent.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut global = spent.global.unwrap_or_else(|| Bucket::full(FEED_UPSTREAM_GLOBAL_BURST, now));
        global.refill(now, global_rate, FEED_UPSTREAM_GLOBAL_BURST);
        spent.global = Some(global);
        if !spent.by_ip.contains_key(&ip) && spent.by_ip.len() >= MAX_TRACKED_IPS {
            Self::make_room(&mut spent.by_ip, now, per_ip_rate);
        }
        let mut mine = spent.by_ip.get(&ip).copied().unwrap_or_else(|| Bucket::full(FEED_UPSTREAM_BURST, now));
        mine.refill(now, per_ip_rate, FEED_UPSTREAM_BURST);
        if mine.tokens < cost {
            // Keep the refill, take nothing: an address that waits is not pushed further back.
            spent.by_ip.insert(ip, mine);
            return Err(Busy { retry_after_secs: mine.wait_secs(cost, per_ip_rate) });
        }
        if global.tokens < cost {
            // Nothing is held for it: an address that took nothing is the same as one never seen.
            return Err(Busy { retry_after_secs: global.wait_secs(cost, global_rate) });
        }
        mine.tokens -= cost;
        global.tokens -= cost;
        spent.by_ip.insert(ip, mine);
        spent.global = Some(global);
        Ok(())
    }

    /// Free a place for a new address: first those back to a full bucket (they owe nothing, and are the
    /// same as an address never seen), then the one unseen longest.
    fn make_room(by_ip: &mut HashMap<IpAddr, Bucket>, now: Instant, per_sec: f64) {
        by_ip.retain(|_, b| {
            let mut b = *b;
            b.refill(now, per_sec, FEED_UPSTREAM_BURST);
            b.tokens < f64::from(FEED_UPSTREAM_BURST)
        });
        while by_ip.len() >= MAX_TRACKED_IPS {
            let Some(oldest) = by_ip.iter().min_by_key(|(_, b)| b.at).map(|(ip, _)| *ip) else { break };
            by_ip.remove(&oldest);
        }
    }

    /// How many addresses are held.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.spent.lock().unwrap_or_else(std::sync::PoisonError::into_inner).by_ip.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_door_tests::{scratch, serving_with_state};
    use crate::store::{load_store, MAX_ALERT_LOG_PER_OWNER};
    use serde_json::Value;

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
        async fn send(&self, method: reqwest::Method, path: &str, owner: &str, ip: Option<&str>, body: Option<Value>) -> (u16, Value) {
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

        async fn favourite(&self, owner: &str, ip: Option<&str>) -> (u16, Value) {
            self.send(reqwest::Method::PUT, "/account/favourites/BTCUSDT", owner, ip, None).await
        }

        async fn workspace(&self, id: &str, owner: &str, ip: Option<&str>, bytes: usize) -> (u16, Value) {
            let body = json!({ "name": id, "version": 0, "doc": "x".repeat(bytes) });
            self.send(reqwest::Method::PUT, &format!("/workspaces/{id}"), owner, ip, Some(body)).await
        }

        async fn seed_owners(&self, count: usize) {
            let mut s = self.state.store.lock().await;
            for i in 0..count {
                s.favourites.insert(format!("seeded-owner-{i:05}"), vec!["BTCUSDT".into()]);
            }
        }

        async fn has_owner(&self, owner: &str) -> bool {
            self.state.store.lock().await.has_owner(owner)
        }

        /// Have the file hold everything answered so far.
        async fn flush(&self) -> std::io::Result<()> {
            self.state.store_file.flush(&self.state.store).await
        }

        async fn health(&self) -> Value {
            self.send(reqwest::Method::GET, "/health", "health", None, None).await.1
        }
    }

    const STRANGER: Option<&str> = Some("203.0.113.7");

    #[tokio::test]
    async fn thousands_of_owners_do_not_lock_out_a_new_visitor() {
        let server = server("adm-many").await;
        server.seed_owners(5_000).await;
        assert_eq!(server.favourite("new-visitor", STRANGER).await.0, 204);
    }

    #[tokio::test]
    async fn a_caller_on_this_machine_is_always_admitted() {
        let server = server("adm-local").await;
        server.seed_owners(5_000).await;
        for i in 0..=MAX_NEW_OWNERS_PER_IP {
            assert_eq!(server.favourite(&format!("local-{i}"), None).await.0, 204);
        }
    }

    #[tokio::test]
    async fn an_address_brings_ten_new_owners_an_hour() {
        let server = server("adm-rate").await;
        for i in 0..MAX_NEW_OWNERS_PER_IP {
            assert_eq!(server.favourite(&format!("visitor-{i}"), STRANGER).await.0, 204);
        }
        let (status, body) = server.favourite("visitor-over", STRANGER).await;
        assert_eq!(status, 429);
        assert!(body["error"].is_string());
        assert!(!server.has_owner("visitor-over").await, "a refused change is undone");
        assert_eq!(server.workspace("mine", "visitor-0", STRANGER, 10).await.0, 201, "an owner already there writes on");
        assert_eq!(server.favourite("visitor-over", Some("198.51.100.2")).await.0, 204, "another address is its own");

        // Emptied and filled again is the same owner, not an eleventh.
        let remove = reqwest::Method::DELETE;
        assert_eq!(server.send(remove, "/account/favourites/BTCUSDT", "visitor-1", STRANGER, None).await.0, 204);
        assert_eq!(server.favourite("visitor-1", STRANGER).await.0, 204);
    }

    #[test]
    fn ipv6_callers_are_counted_by_their_48() {
        let key = |ip: &str| rate_key(ip.parse().unwrap());
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"), "two /64s of one /48 are one caller");
        assert_eq!(key("2001:db8:1:0::1"), key("2001:db8:1:ffff:ffff:ffff:ffff:ffff"));
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:2:2::1"), "two /48s are two callers");
        assert_ne!(key("2001:db8:1::1"), key("2001:db9:1::1"));
        assert_ne!(key("::ffff:203.0.113.1"), key("::ffff:203.0.113.2"), "IPv4 in IPv6 dress is still IPv4");
        assert_ne!(key("203.0.113.1"), key("203.0.113.2"), "IPv4 is counted by address");
    }

    #[tokio::test]
    async fn the_limits_of_an_address_are_shared_by_its_48() {
        let server = server("adm-48").await;
        let (a, b, other) = (Some("2001:db8:1:2::7"), Some("2001:db8:1:3::9"), Some("2001:db8:2:2::7"));
        // Ten new owners across two /64s of one /48 use up the one address's ten.
        for i in 0..MAX_NEW_OWNERS_PER_IP {
            assert_eq!(server.favourite(&format!("v6-{i}"), if i % 2 == 0 { a } else { b }).await.0, 204);
        }
        assert_eq!(server.favourite("v6-over", a).await.0, 429);
        assert_eq!(server.favourite("v6-over", b).await.0, 429, "the other /64 is the same caller");
        assert_eq!(server.favourite("v6-over", other).await.0, 204, "another /48 is its own");
    }

    #[tokio::test]
    async fn cancelling_or_closing_for_an_unknown_owner_creates_none() {
        let server = server("adm-training").await;
        for (method, path) in [
            (reqwest::Method::DELETE, "/training/orders/1"),
            (reqwest::Method::POST, "/training/positions/BTCUSDT/close"),
            (reqwest::Method::POST, "/training/positions/BTCUSDT/reverse"),
            (reqwest::Method::POST, "/training/reset"),
        ] {
            let (status, body) = server.send(method, path, "nobody-yet", STRANGER, None).await;
            assert_eq!(status, 200, "{path}");
            assert_eq!(body["wallet"], json!(100_000.0), "{path} still answers with a new account");
            assert!(!server.has_owner("nobody-yet").await, "{path} created an owner");
        }
    }

    #[tokio::test]
    async fn an_owner_with_nothing_left_is_pruned_on_save() {
        let server = server("adm-prune").await;
        assert_eq!(server.favourite("brief-owner", STRANGER).await.0, 204);
        let remove = reqwest::Method::DELETE;
        assert_eq!(server.send(remove, "/account/favourites/BTCUSDT", "brief-owner", STRANGER, None).await.0, 204);
        assert!(!server.has_owner("brief-owner").await);
        server.flush().await.unwrap();
        let saved = load_store(&server.dir.join("muara-store.json")).unwrap();
        assert!(!saved.has_owner("brief-owner"));
    }

    #[tokio::test]
    async fn the_twenty_first_workspace_is_rejected() {
        let server = server("adm-workspaces").await;
        for i in 0..MAX_WORKSPACES_PER_OWNER {
            assert_eq!(server.workspace(&format!("l-{i}"), "layout-owner", STRANGER, 10).await.0, 201);
        }
        let (status, body) = server.workspace("l-over", "layout-owner", STRANGER, 10).await;
        assert_eq!(status, 429);
        assert!(body["error"].is_string());
        assert_eq!(server.workspace("default", "layout-owner", STRANGER, 10).await.0, 201, "the page's own save is not one of them");
        assert_eq!(server.workspace("l-0", "layout-owner", STRANGER, 12).await.0, 200, "one already there still saves");
    }

    #[tokio::test]
    async fn an_owner_off_this_machine_holds_one_megabyte() {
        let server = server("adm-owner-bytes").await;
        assert_eq!(server.workspace("a", "heavy-owner", STRANGER, 600 * 1024).await.0, 201);
        let (status, body) = server.workspace("b", "heavy-owner", STRANGER, 600 * 1024).await;
        assert_eq!(status, 413);
        assert!(body["error"].is_string());
        assert_eq!(server.state.store.lock().await.workspaces["heavy-owner"].len(), 1);
        assert_eq!(server.workspace("a", "home-owner", None, 2 * MIB - 4096).await.0, 201);
    }

    #[tokio::test]
    async fn an_address_adds_four_megabytes_an_hour() {
        let server = server("adm-growth").await;
        for i in 0..4 {
            assert_eq!(server.workspace("a", &format!("bulk-{i}"), STRANGER, 1000 * 1024).await.0, 201);
        }
        assert_eq!(server.workspace("a", "bulk-4", STRANGER, 1000 * 1024).await.0, 429);
        assert!(!server.has_owner("bulk-4").await);
    }

    #[tokio::test]
    async fn a_full_store_still_serves_those_already_there() {
        let server = server("adm-full").await;
        assert_eq!(server.favourite("old-owner", STRANGER).await.0, 204);
        let filler = |megabytes: usize| vec![json!({ "id": "big", "source": "x".repeat(megabytes * MIB) })];
        {
            let mut s = server.state.store.lock().await;
            s.scripts.insert("filler".into(), filler(25));
            s.recount_bytes();
        }

        let (status, body) = server.favourite("late-owner", STRANGER).await;
        assert_eq!(status, 413, "above 24 MB no new owner is taken");
        assert!(body["error"].is_string());
        assert_eq!(server.workspace("a", "old-owner", STRANGER, 100).await.0, 201, "an owner there writes up to 32 MB");

        {
            let mut s = server.state.store.lock().await;
            s.scripts.insert("filler".into(), filler(33));
            s.recount_bytes();
        }
        assert_eq!(server.workspace("b", "old-owner", STRANGER, 100).await.0, 413);
        assert_eq!(server.workspace("b", "home-owner", None, 100).await.0, 413, "the store's size holds for everyone");
        let remove = reqwest::Method::DELETE;
        assert_eq!(server.send(remove.clone(), "/account/favourites/BTCUSDT", "old-owner", STRANGER, None).await.0, 204);
        assert_eq!(server.send(remove, "/scripts/big", "filler", STRANGER, None).await.0, 204);
        assert_eq!(server.workspace("b", "old-owner", STRANGER, 100).await.0, 201, "room again after a delete");
    }

    #[tokio::test]
    async fn an_alert_stops_even_with_no_room_for_its_log_entry() {
        let server = server("adm-trigger").await;
        {
            let mut s = server.state.store.lock().await;
            let alert = json!({ "id": 1, "market": "BTCUSDT", "active": true, "message": "m".repeat(8 * 1024) });
            s.alerts.insert("logger".into(), vec![alert]);
            let entry = json!({ "id": 1, "message": "o".repeat(16 * 1024) });
            s.alert_log.insert("logger".into(), vec![entry; MAX_ALERT_LOG_PER_OWNER / 5]);
        }
        let before = server.state.store.lock().await.owner_bytes("logger");
        assert!(before > MAX_OWNER_BYTES);
        let patch = reqwest::Method::PATCH;
        let (status, body) = server.send(patch.clone(), "/alerts/1", "logger", STRANGER, Some(json!({ "triggered": { "value": 1.0 } }))).await;
        assert_eq!(status, 200);
        assert_eq!(body["alert"]["active"], json!(false));
        assert!(server.state.store.lock().await.owner_bytes("logger") <= before, "over budget, the log must not grow");
        let stop = Some(json!({ "active": false }));
        assert_eq!(server.send(patch, "/alerts/1", "logger", STRANGER, stop).await.0, 200);
    }

    #[tokio::test]
    async fn a_failing_disk_keeps_what_was_answered_and_health_says_so() {
        let server = server("adm-save-fails").await;
        assert_eq!(server.favourite("disk-owner", None).await.0, 204);
        server.flush().await.unwrap();
        assert_eq!(server.health().await["store"], json!("ok"));
        let path = server.dir.join("muara-store.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(crate::store::backup_path(&path)).ok();
        std::fs::create_dir(&path).unwrap();

        // Answered from memory: the disk is the flusher's trouble, not the route's.
        assert_eq!(server.send(reqwest::Method::PUT, "/account/favourites/ETHUSDT", "disk-owner", None, None).await.0, 204);
        assert_eq!(server.favourite("other-owner", None).await.0, 204);
        let remove = reqwest::Method::DELETE;
        assert_eq!(server.send(remove, "/account/favourites/BTCUSDT", "disk-owner", None, None).await.0, 204);
        let (_, listed) = server.send(reqwest::Method::GET, "/account/favourites", "disk-owner", None, None).await;
        assert_eq!(listed["kinds"], json!(["ETHUSDT"]), "memory holds what was answered");
        assert!(server.has_owner("other-owner").await);

        assert!(server.flush().await.is_err());
        assert_eq!(server.health().await["store"], json!("failing"));
        assert_eq!(server.health().await["ok"], json!(true), "the server still serves");

        // The disk comes back: the next save has all of it.
        std::fs::remove_dir(&path).unwrap();
        server.flush().await.unwrap();
        assert_eq!(server.health().await["store"], json!("ok"));
        let saved = load_store(&path).unwrap();
        assert_eq!(saved.favourites["disk-owner"], ["ETHUSDT"]);
        assert!(saved.has_owner("other-owner"));
    }

    // ---- no-op writes, refunds, bounds, rate ----

    #[tokio::test]
    async fn routes_that_change_nothing_do_not_rewrite_the_store() {
        let server = server("adm-noop").await;
        assert_eq!(server.favourite("steady", STRANGER).await.0, 204);
        assert_eq!(server.workspace("a", "steady", STRANGER, 10).await.0, 201);
        server.flush().await.unwrap();
        let path = server.dir.join("muara-store.json");
        let (writes, modified) = (server.state.store_file.writes(), std::fs::metadata(&path).unwrap().modified().unwrap());

        let remove = reqwest::Method::DELETE;
        let nothing: [(reqwest::Method, &str); 9] = [
            (reqwest::Method::PUT, "/account/favourites/BTCUSDT"),
            (remove.clone(), "/account/favourites/ETHUSDT"),
            (remove.clone(), "/workspaces/missing"),
            (remove.clone(), "/drawings/42"),
            (remove.clone(), "/scripts/fs1"),
            (remove.clone(), "/journal/42"),
            (remove.clone(), "/alerts/42"),
            (remove.clone(), "/alerts?which=all"),
            (remove, "/alerts/log"),
        ];
        for (method, route) in nothing {
            let (status, _) = server.send(method, route, "steady", STRANGER, None).await;
            assert!(status == 200 || status == 204, "{route} -> {status}");
        }
        let scope = "/drawings?market=BTCUSDT&timeframe=1h";
        assert_eq!(server.send(reqwest::Method::DELETE, scope, "steady", STRANGER, None).await.0, 200);
        assert_eq!(server.send(reqwest::Method::POST, "/alerts/restart", "steady", STRANGER, None).await.0, 200);
        assert_eq!(server.state.store_file.writes(), writes, "nothing was saved");
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), modified, "the file was not rewritten");

        assert_eq!(server.favourite("steady", STRANGER).await.0, 204);
        assert_eq!(server.state.store_file.writes(), writes, "the same favourite again is still nothing");
        assert_eq!(server.send(reqwest::Method::PUT, "/account/favourites/ETHUSDT", "steady", STRANGER, None).await.0, 204);
        server.flush().await.unwrap();
        assert_eq!(server.state.store_file.writes(), writes + 1, "a new one is saved");
    }

    /// A change that adds data, in the way of one that the store cannot keep: a value nested past what a load reads.
    fn too_deep(owner: &str, bytes: usize) -> impl FnOnce(&mut StoreData) -> Result<(), Response> + '_ {
        move |s| {
            let mut deep = json!(1);
            for _ in 0..110 {
                deep = json!([deep]);
            }
            s.scripts.insert(owner.to_string(), vec![json!({ "id": "x", "source": "x".repeat(bytes), "deep": deep })]);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_change_the_store_cannot_keep_gives_back_what_the_address_was_charged() {
        let server = server("adm-refund").await;
        // Twelve new users, each a change that is undone: none of them counts against the address.
        for i in 0..MAX_NEW_OWNERS_PER_IP + 2 {
            let owner = format!("doomed-{i}");
            let who = caller(&owner, "203.0.113.7");
            let answer = crate::save_added(&server.state, &who, too_deep(&owner, 10)).await;
            assert_eq!(answer.unwrap_err().status(), 500, "{i}");
            assert!(!server.has_owner(&owner).await);
        }
        // Nor do the megabytes: five of them would be over its four.
        for i in 0..5 {
            let who = caller("heavy", "203.0.113.7");
            let answer = crate::save_added(&server.state, &who, too_deep("heavy", 900 * 1024)).await;
            assert_eq!(answer.unwrap_err().status(), 500, "{i}");
        }
        assert_eq!(server.workspace("a", "heavy", STRANGER, 900 * 1024).await.0, 201, "the address has all its allowance");
        assert_eq!(server.favourite("fresh", STRANGER).await.0, 204);
        let used = server.state.admission.tracked.lock().unwrap();
        let held = used.by_ip.values().map(|usage| (usage.joined.len(), usage.grown_bytes())).collect::<Vec<_>>();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].0, 2, "only the two that were kept");
        assert!(held[0].1 < 1024 * 1024, "{held:?}");
    }

    fn caller(owner: &str, ip: &str) -> Caller {
        Caller { owner: owner.into(), ip: rate_key(ip.parse().unwrap()), local: false, charged: Mutex::new(None) }
    }

    #[test]
    fn the_addresses_held_are_bounded_and_a_refusal_holds_none() {
        let admission = Admission::default();
        let ip = |n: usize| format!("10.{}.{}.{}", n / 65536, (n / 256) % 256, n % 256);
        for n in 0..MAX_TRACKED_IPS + 1_000 {
            admission.charge(&caller("o", &ip(n)), true, 10).unwrap();
        }
        {
            let tracked = admission.tracked.lock().unwrap();
            assert_eq!(tracked.by_ip.len(), MAX_TRACKED_IPS);
            assert!(tracked.order.len() <= 2 * MAX_TRACKED_IPS + 1);
            assert!(!tracked.by_ip.contains_key(&"10.0.0.0".parse().unwrap()), "the longest held made room");
            assert!(tracked.by_ip.contains_key(&ip(MAX_TRACKED_IPS + 999).parse().unwrap()), "the newest is held");
        }
        // Over its limit at once: refused, and not held.
        let big = caller("big", "198.51.100.1");
        assert!(admission.charge(&big, false, MAX_GROWTH_PER_IP + 1).is_err());
        let crowd = caller("crowd", "198.51.100.2");
        for i in 0..=MAX_NEW_OWNERS_PER_IP {
            let visitor = Caller { owner: format!("v{i}"), ..caller("v", "198.51.100.2") };
            assert_eq!(admission.charge(&visitor, true, 0).is_ok(), i < MAX_NEW_OWNERS_PER_IP);
        }
        drop(crowd);
        let tracked = admission.tracked.lock().unwrap();
        assert!(!tracked.by_ip.contains_key(&"198.51.100.1".parse().unwrap()), "a refused address is not entered");
        assert_eq!(tracked.by_ip[&"198.51.100.2".parse().unwrap()].joined.len(), MAX_NEW_OWNERS_PER_IP);
    }

    #[test]
    fn what_is_older_than_the_window_is_forgotten_as_the_address_is_met() {
        let admission = Admission::default();
        let long_ago = Instant::now().checked_sub(RATE_WINDOW + Duration::from_secs(5)).unwrap();
        let who = caller("again", "203.0.113.50");
        {
            let mut tracked = admission.tracked.lock().unwrap();
            let usage = tracked.hold(who.ip);
            usage.grown.push((long_ago, MAX_GROWTH_PER_IP));
            usage.joined.extend((0..MAX_NEW_OWNERS_PER_IP).map(|i| (long_ago, format!("old-{i}"))));
        }
        // All of it is past, so a new owner and the whole allowance are taken again.
        assert!(admission.charge(&who, true, MAX_GROWTH_PER_IP).is_ok());
        let tracked = admission.tracked.lock().unwrap();
        let usage = &tracked.by_ip[&who.ip];
        assert_eq!((usage.joined.len(), usage.grown_bytes()), (1, MAX_GROWTH_PER_IP));
    }

    #[tokio::test]
    async fn an_address_saves_a_hundred_and_twenty_times_a_minute() {
        let server = server("adm-rate-writes").await;
        for i in 0..MAX_WRITES_PER_WINDOW {
            assert_eq!(server.favourite("busy", STRANGER).await.0, 204, "{i}");
        }
        let (status, body) = server.favourite("busy", STRANGER).await;
        assert_eq!(status, 429);
        assert!(body["error"].as_str().unwrap().contains("too many saves"), "{body}");
        assert_eq!(server.send(reqwest::Method::GET, "/account/favourites", "busy", STRANGER, None).await.0, 200, "reading is free");
        assert_eq!(server.favourite("busy", Some("198.51.100.77")).await.0, 204, "another address is its own");
        for i in 0..MAX_WRITES_PER_WINDOW + 10 {
            assert_eq!(server.favourite("home", None).await.0, 204, "this machine is not held to it: {i}");
        }
        assert_eq!(server.send(reqwest::Method::POST, "/presence", "busy", STRANGER, None).await.0, 200, "a route that saves nothing is not counted");
    }

    #[test]
    fn the_write_counts_are_bounded_and_reset_each_minute() {
        let admission = Admission::default();
        for n in 0..MAX_TRACKED_IPS + 500 {
            assert!(admission.allow_write(format!("172.{}.{}.{}", 16 + n / 65536, (n / 256) % 256, n % 256).parse().unwrap()));
        }
        assert!(admission.writes.lock().unwrap().len() <= MAX_TRACKED_IPS);
        let ip: IpAddr = "203.0.113.99".parse().unwrap();
        for _ in 0..MAX_WRITES_PER_WINDOW {
            assert!(admission.allow_write(ip));
        }
        assert!(!admission.allow_write(ip));
        admission.writes.lock().unwrap().get_mut(&ip).unwrap().0 = Instant::now().checked_sub(WRITE_WINDOW + Duration::from_secs(1)).unwrap();
        assert!(admission.allow_write(ip), "a new minute");
    }

    #[tokio::test]
    async fn an_order_that_opens_nothing_takes_no_new_owner_s_place() {
        let server = server("adm-order").await;
        for i in 0..MAX_NEW_OWNERS_PER_IP + 2 {
            let body = json!({ "symbol": "BTCUSDT", "side": "buy", "qty": 0 });
            let (status, answer) = server.send(reqwest::Method::POST, "/training/orders", &format!("looker-{i}"), STRANGER, Some(body)).await;
            assert_eq!(status, 200, "{i}");
            assert_eq!(answer["wallet"], json!(100_000.0), "answered with a new account");
            assert!(!server.has_owner(&format!("looker-{i}")).await);
        }
        assert_eq!(server.favourite("real-visitor", STRANGER).await.0, 204, "the address still has all its new users");
    }

    #[tokio::test]
    async fn closing_for_an_owner_with_nothing_to_close_takes_no_id_and_writes_nothing() {
        let server = server("adm-close").await;
        let next_id = server.state.store.lock().await.next_id;
        let writes = server.state.store_file.writes();
        let close = |owner: &'static str| server.send(reqwest::Method::POST, "/training/positions/BTCUSDT/close", owner, STRANGER, None);
        assert_eq!(close("nobody-yet").await.0, 200);
        server.state.store.lock().await.training.insert("trader".into(), crate::store::TrainingAccount { run: 2, ..Default::default() });
        assert_eq!(close("trader").await.0, 200, "an account with no position");
        assert_eq!(server.state.store.lock().await.next_id, next_id, "no id was used");
        assert_eq!(server.state.store_file.writes(), writes);
    }
}

#[cfg(test)]
mod upstream_limit_tests {
    use super::*;

    fn addr(n: usize) -> IpAddr {
        format!("10.{}.{}.{}", (n >> 16) & 255, (n >> 8) & 255, n & 255).parse().unwrap()
    }

    /// Reads `ip` may start right now at `now`, with nothing taken back after.
    fn spend_all(limiter: &UpstreamLimiter, ip: IpAddr, now: Instant) -> u32 {
        let mut taken = 0;
        while limiter.admit_for(ip, 1, now).is_ok() {
            taken += 1;
            assert!(taken <= 10_000, "a bucket must run dry");
        }
        taken
    }

    #[test]
    fn one_address_over_its_burst_is_turned_away_and_another_is_not() {
        let limiter = UpstreamLimiter::default();
        let now = Instant::now();
        assert_eq!(spend_all(&limiter, addr(1), now), FEED_UPSTREAM_BURST);
        let busy = limiter.admit_for(addr(1), 1, now).unwrap_err();
        assert_eq!(busy.retry_after_secs, 1, "one read a second comes back");
        assert!(limiter.admit_for(addr(2), 1, now).is_ok(), "another address is held to its own bucket");
        // The rate: a minute later it has the burst back, a second later one read.
        assert!(limiter.admit_for(addr(1), 1, now + Duration::from_secs(1)).is_ok());
        assert!(limiter.admit_for(addr(1), 1, now + Duration::from_secs(1)).is_err());
        assert_eq!(spend_all(&limiter, addr(1), now + Duration::from_secs(61)), FEED_UPSTREAM_BURST);
    }

    #[test]
    fn a_turned_away_read_takes_nothing_and_a_heavy_read_waits_for_what_it_costs() {
        let limiter = UpstreamLimiter::default();
        let now = Instant::now();
        assert_eq!(spend_all(&limiter, addr(1), now), FEED_UPSTREAM_BURST);
        let busy = limiter.admit_for(addr(1), 3, now).unwrap_err();
        assert_eq!(busy.retry_after_secs, 3, "a read of three waits for three");
        // Hammering while empty does not push the wait further.
        for _ in 0..100 {
            assert!(limiter.admit_for(addr(1), 3, now).is_err());
        }
        assert!(limiter.admit_for(addr(1), 3, now + Duration::from_secs(3)).is_ok());
    }

    #[test]
    fn many_addresses_together_cannot_pass_the_global_budget() {
        let limiter = UpstreamLimiter::default();
        let now = Instant::now();
        let mut taken = 0;
        let mut turned_away = None;
        for n in 0..200 {
            // Each address stays far inside its own allowance.
            for _ in 0..FEED_UPSTREAM_BURST / 2 {
                match limiter.admit_for(addr(n), 1, now) {
                    Ok(()) => taken += 1,
                    Err(busy) => turned_away = Some(busy),
                }
            }
        }
        assert_eq!(taken, FEED_UPSTREAM_GLOBAL_BURST, "all of them together get the global burst and no more");
        let busy = turned_away.expect("the global budget ran out");
        assert!(busy.retry_after_secs >= 1);
        // A new address is turned away too, until the global bucket refills (five a second).
        assert!(limiter.admit_for(addr(9_999), 1, now).is_err());
        assert!(limiter.admit_for(addr(9_999), 1, now + Duration::from_secs(1)).is_ok());
        // Over the minute, the rate is the global one, not the sum of the addresses'.
        let later = now + Duration::from_secs(60);
        let mut more = 0;
        for n in 0..200 {
            if limiter.admit_for(addr(n), 1, later).is_ok() {
                more += 1;
            }
        }
        assert_eq!(more, FEED_UPSTREAM_GLOBAL_BURST, "a minute later the global bucket is full again, not past it");
    }

    #[test]
    fn a_read_an_address_is_turned_away_from_leaves_the_global_budget_alone() {
        let limiter = UpstreamLimiter::default();
        let now = Instant::now();
        assert_eq!(spend_all(&limiter, addr(1), now), FEED_UPSTREAM_BURST);
        for _ in 0..1_000 {
            assert!(limiter.admit_for(addr(1), 1, now).is_err());
        }
        let others = (2..).take_while(|n| limiter.admit_for(addr(*n), 1, now).is_ok()).count();
        assert_eq!(others as u32, FEED_UPSTREAM_GLOBAL_BURST - FEED_UPSTREAM_BURST, "only the reads that went upstream were taken from it");
    }

    #[test]
    fn the_addresses_held_stay_bounded_and_idle_ones_are_let_go() {
        let limiter = UpstreamLimiter::default();
        let mut now = Instant::now();
        // Far more addresses than may be held, each a minute apart so the global bucket never limits them.
        for n in 0..(MAX_TRACKED_IPS + 500) {
            now += Duration::from_secs(60);
            limiter.admit_for(addr(n), 1, now).unwrap();
            assert!(limiter.held() <= MAX_TRACKED_IPS, "{} held at address {n}", limiter.held());
        }
        // One that is still spent is kept over the idle ones that went back to full.
        now += Duration::from_secs(60);
        assert_eq!(spend_all(&limiter, addr(1_000_000), now), FEED_UPSTREAM_BURST);
        for n in 0..MAX_TRACKED_IPS {
            now += Duration::from_secs(60);
            limiter.admit_for(addr(2_000_000 + n), 1, now).unwrap();
        }
        assert!(limiter.held() <= MAX_TRACKED_IPS);
    }

    #[test]
    fn with_every_address_still_owing_the_one_unseen_longest_makes_room() {
        let base = Instant::now();
        let mut held: HashMap<IpAddr, Bucket> = (0..MAX_TRACKED_IPS).map(|n| (addr(n), Bucket { tokens: 0.0, at: base + Duration::from_millis(n as u64) })).collect();
        // Still empty a moment after the last one was seen, so none of them is idle.
        UpstreamLimiter::make_room(&mut held, base + Duration::from_millis(MAX_TRACKED_IPS as u64), 1.0);
        assert_eq!(held.len(), MAX_TRACKED_IPS - 1);
        assert!(!held.contains_key(&addr(0)), "the one unseen longest was let go");
        assert!(held.contains_key(&addr(1)) && held.contains_key(&addr(MAX_TRACKED_IPS - 1)));
    }

    #[tokio::test]
    async fn only_a_request_from_a_stranger_is_counted() {
        let limiter = UpstreamLimiter::default();
        let stranger = Admission::caller_for_test("someone", "198.51.100.1");
        let mut local = Admission::caller_for_test("someone", "127.0.0.1");
        local.local = true;
        assert_eq!(stranger.upstream_key(), Some("198.51.100.1".parse().unwrap()));
        assert_eq!(local.upstream_key(), None);
        let limiter = &limiter;
        let spend = |who: Caller| async move {
            as_feed_caller(&who, async {
                let mut taken = 0;
                while limiter.admit(1).is_ok() && taken < 1_000 {
                    taken += 1;
                }
                taken
            })
            .await
        };
        assert_eq!(spend(stranger).await, FEED_UPSTREAM_BURST);
        assert_eq!(spend(local).await, 1_000, "a caller on this machine is never asked");
        assert!(limiter.admit(1).is_ok(), "a read outside any request is never asked");
    }

    #[tokio::test]
    async fn busy_answers_429_with_retry_after_and_a_body_the_page_takes_as_a_failure() {
        let res = Busy { retry_after_secs: 7 }.into_response();
        assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(res.headers().get("retry-after").and_then(|v| v.to_str().ok()), Some("7"));
        let body: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(body, json!({ "ok": false, "reason": "busy, retry shortly" }));
    }
}
