//! The server's own watch on price alerts (`server: true`), so that they fire with
//! no page open.
//!
//! One trade socket per (venue, symbol) that has an alert to weigh, closed when
//! none does. A socket hands over, four times a second at most, the path its
//! prints took (`Window`); one task weighs it against each alert there (`Book`)
//! and writes what fired. No price or print is stored: an alert keeps only its
//! engine's state, without the last price.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use muara_core::rules::price::{PriceAlert, PriceState};
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;

use crate::admission::{MAX_OWNER_BYTES, MAX_STORE_BYTES};
use crate::alerts::{self, Feed, Kind};
use crate::dns::Doh;
use crate::recorder::{now_ms, PairConfig};
use crate::recorder_engine as engine;
use crate::store::{json_size, CommitError, StoreData, StoreFile};

/// How long `Watcher::stop` waits for the last states to be kept.
const STOP_WAIT: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub(crate) struct Timings {
    /// A symbol's prints are weighed no oftener than this.
    sample: Duration,
    /// How often the store is read for what to watch.
    resync: Duration,
    /// How often states that changed without a firing are written.
    persist: Duration,
    backoff_initial: Duration,
    backoff_max: Duration,
    /// A connection that lasted this long starts the backoff over.
    healthy_session: Duration,
    read_timeout: Duration,
    /// Every socket dials this instead of its exchange.
    url: Option<String>,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            sample: Duration::from_millis(250),
            resync: Duration::from_secs(5),
            persist: Duration::from_secs(60),
            backoff_initial: Duration::from_millis(1500),
            backoff_max: engine::BACKOFF_MAX,
            healthy_session: engine::HEALTHY_SESSION,
            read_timeout: engine::READ_TIMEOUT,
            url: None,
        }
    }
}

// ------------------------------------------------------------ what is watched

/// An owner and the alert's number.
type Key = (String, i64);

/// What makes a state belong to an alert: an edit, or a firing reported by
/// someone else, starts it afresh.
fn signature(alert: &Map<String, Value>) -> String {
    let field = |name| alert.get(name).unwrap_or(&Value::Null);
    json!([field("market"), field("condition"), field("price"), field("repeat"), field("triggeredAt")]).to_string()
}

/// A state as it is kept: without the last price, which is a price (not stored)
/// and is let go after a restart anyway, so no cross is told across the gap.
fn kept_form(state: PriceState) -> PriceState {
    PriceState { last: None, ..state }
}

fn stored_state(alert: &Map<String, Value>) -> PriceState {
    let Some(state) = alert.get("state").filter(|s| !s.is_null()) else { return PriceState::default() };
    muara_rules_wasm::read_price_state(&state.to_string()).map(kept_form).unwrap_or_default()
}

fn state_value(state: PriceState) -> Value {
    serde_json::from_str(&muara_rules_wasm::write_price_state(kept_form(state))).unwrap_or(Value::Null)
}

/// One price alert being weighed.
struct Held {
    alert: PriceAlert,
    sig: String,
    state: PriceState,
    /// What the store holds of `state`.
    kept: PriceState,
}

/// An alert that fired, to be written down.
struct Fire {
    key: Key,
    sig: String,
    price: f64,
    /// The state after the whole sample that fired it.
    state: PriceState,
    repeat: bool,
}

/// The alerts being weighed and what each remembers.
#[derive(Default)]
struct Book {
    held: BTreeMap<Key, Held>,
    by_feed: BTreeMap<Feed, Vec<Key>>,
}

impl Book {
    /// Read what there is to watch off the store; says which feeds it takes.
    /// An alert seen for the first time takes up its stored state, one that was
    /// edited starts a fresh one, and one that is gone is forgotten.
    fn sync(&mut self, s: &StoreData) -> BTreeSet<Feed> {
        let mut held = BTreeMap::new();
        let mut by_feed: BTreeMap<Feed, Vec<Key>> = BTreeMap::new();
        for (feed, watched) in alerts::server_watches(s) {
            for w in watched.into_iter().filter(|w| w.kind == Kind::Price) {
                let Some(map) = s.alerts.get(&w.owner).and_then(|list| list.iter().find(|a| alerts::id_of(a) == Some(w.id))).and_then(Value::as_object) else { continue };
                let Ok(alert) = alerts::price_alert(map) else { continue };
                let (sig, stored) = (signature(map), stored_state(map));
                let key = (w.owner, w.id);
                let state = match self.held.remove(&key) {
                    None => stored,
                    Some(before) if before.sig != sig => PriceState::default(),
                    // Stopped and started again between two reads: the store's state was replaced.
                    Some(before) if before.kept != stored => stored,
                    Some(before) => before.state,
                };
                by_feed.entry(feed.clone()).or_default().push(key.clone());
                held.insert(key, Held { alert, sig, state, kept: stored });
            }
        }
        let feeds = by_feed.keys().cloned().collect();
        (self.held, self.by_feed) = (held, by_feed);
        feeds
    }

    /// A socket has connected: what was seen before it is not the price before the next.
    fn fresh_connection(&mut self, feed: &Feed) {
        for key in self.by_feed.get(feed).into_iter().flatten() {
            if let Some(held) = self.held.get_mut(key) {
                held.state.last = None;
            }
        }
    }

    /// Step every alert on `feed` through `prices`; the ones that fired.
    fn weigh(&mut self, feed: &Feed, prices: &[f64], now: i64) -> Vec<Fire> {
        let mut fires = Vec::new();
        for key in self.by_feed.get(feed).into_iter().flatten() {
            let Some(held) = self.held.get_mut(key) else { continue };
            let mut fired_on = None;
            for &price in prices {
                if held.alert.step(&mut held.state, price, now) {
                    fired_on.get_or_insert(price);
                }
            }
            if let Some(price) = fired_on {
                fires.push(Fire { key: key.clone(), sig: held.sig.clone(), price, state: held.state, repeat: held.alert.repeat });
            }
        }
        fires
    }

    /// `fire` is written, the alert now reading as `sig`. One that fired once is done with.
    fn told(&mut self, fire: &Fire, sig: String) {
        if !fire.repeat {
            self.held.remove(&fire.key);
        } else if let Some(held) = self.held.get_mut(&fire.key) {
            held.sig = sig;
            held.kept = kept_form(fire.state);
        }
    }

    /// The states the store does not hold yet, by owner.
    fn unsaved(&self) -> BTreeMap<String, Vec<(i64, String, PriceState)>> {
        let mut out: BTreeMap<String, Vec<(i64, String, PriceState)>> = BTreeMap::new();
        for ((owner, id), held) in &self.held {
            if kept_form(held.state) != held.kept {
                out.entry(owner.clone()).or_default().push((*id, held.sig.clone(), kept_form(held.state)));
            }
        }
        out
    }
}

/// The feeds to open and the ones to close, to go from `open` to `wanted`.
fn feed_changes<'a>(open: impl IntoIterator<Item = &'a Feed>, wanted: &BTreeSet<Feed>) -> (Vec<Feed>, Vec<Feed>) {
    let open: BTreeSet<&Feed> = open.into_iter().collect();
    let start = wanted.iter().filter(|f| !open.contains(f)).cloned().collect();
    let stop = open.into_iter().filter(|f| !wanted.contains(f)).cloned().collect();
    (start, stop)
}

// ------------------------------------------------------------------ writing

/// Where `owner`'s alert `id` is, if it is still the one weighed: there, running on
/// the server, and reading as `sig`.
fn still(s: &StoreData, owner: &str, id: i64, sig: &str) -> Option<usize> {
    s.alerts.get(owner)?.iter().position(|a| {
        alerts::id_of(a) == Some(id) && alerts::is_watched(a) && alerts::is_price_alert(a) && a.as_object().is_some_and(|m| signature(m) == sig)
    })
}

/// Write a firing: the alert stamped, its state kept, a row in its owner's log.
/// Answers what the alert reads as now; `Err` where it is no longer the one that fired.
fn commit_fire(s: &mut StoreData, fire: &Fire, now: i64) -> Result<String, ()> {
    let (owner, id) = (&fire.key.0, fire.key.1);
    let at = still(s, owner, id, &fire.sig).ok_or(())?;
    let before = s.owner_bytes(owner);
    let mut alert = s.alerts.get(owner).and_then(|list| list.get(at)).and_then(Value::as_object).cloned().ok_or(())?;
    let log: &[Value] = s.alert_log.get(owner).map_or(&[], Vec::as_slice);
    let row = alerts::stamp_trigger(&mut alert, log, id, &json!(fire.price), now);
    alert.insert("state".into(), state_value(fire.state));
    let sig = signature(&alert);
    // No address is kept for an alert set on this machine, which is not held to a stranger's limit.
    let local = !alert.contains_key("addr");
    *s.alerts.get_mut(owner).and_then(|list| list.get_mut(at)).ok_or(())? = Value::Object(alert);
    alerts::push_log(s, owner, row);
    if !local {
        fit_log(s, owner, before);
    }
    Ok(sig)
}

/// The rule `Admission::fit_trigger` holds a page's report to: where the row puts
/// the owner or the store over its size, the oldest rows make room for it.
pub(crate) fn fit_log(s: &mut StoreData, owner: &str, before: usize) {
    let after = s.owner_bytes(owner);
    let mut excess = after.saturating_sub(before);
    if excess == 0 || (after <= MAX_OWNER_BYTES && s.store_bytes_with(before, after) <= MAX_STORE_BYTES) {
        return;
    }
    if let Some(log) = s.alert_log.get_mut(owner) {
        while excess > 0 {
            let Some(oldest) = log.pop() else { break };
            excess = excess.saturating_sub(json_size(&oldest) + 1);
        }
    }
}

/// Write the states of one owner's alerts; answers those written. `Err` where
/// none of them is still the one weighed, so nothing is saved.
fn keep_states(s: &mut StoreData, owner: &str, rows: &[(i64, String, PriceState)]) -> Result<Vec<(i64, PriceState)>, ()> {
    let mut written = Vec::new();
    for (id, sig, state) in rows {
        let Some(at) = still(s, owner, *id, sig) else { continue };
        let Some(alert) = s.alerts.get_mut(owner).and_then(|list| list.get_mut(at)).and_then(Value::as_object_mut) else { continue };
        alert.insert("state".into(), state_value(*state));
        written.push((*id, *state));
    }
    if written.is_empty() {
        return Err(());
    }
    Ok(written)
}

// ------------------------------------------------------------------ the tasks

/// What a socket tells the watcher.
enum Heard {
    Connected(Feed),
    Prices(Feed, Vec<f64>),
}

/// The path prints took since the last sample: the first, each turn of the range
/// in the order it was reached, and the latest. A level touched and left again
/// between two samples is so still seen, without weighing every print.
#[derive(Default)]
struct Window {
    path: Vec<f64>,
    high: f64,
    low: f64,
    last: f64,
    /// Whether the path's end is a new high or a new low; neither for the first print.
    rising: Option<bool>,
}

impl Window {
    fn push(&mut self, price: f64) {
        if !(price.is_finite() && price > 0.0) {
            return;
        }
        self.last = price;
        if self.path.is_empty() {
            (self.high, self.low) = (price, price);
            self.path.push(price);
            return;
        }
        let rising = if price > self.high {
            self.high = price;
            true
        } else if price < self.low {
            self.low = price;
            false
        } else {
            return;
        };
        match self.path.last_mut().filter(|_| self.rising == Some(rising)) {
            // Further the same way: only where it got to matters.
            Some(end) => *end = price,
            None => self.path.push(price),
        }
        self.rising = Some(rising);
    }

    /// The path, and a fresh window after it; `None` where nothing was printed.
    fn take(&mut self) -> Option<Vec<f64>> {
        let Self { mut path, last, .. } = std::mem::take(self);
        if *path.last()? != last {
            path.push(last);
        }
        Some(path)
    }
}

/// One feed's trades for as long as it is watched, dialled again when it drops.
async fn watch_feed(feed: Feed, doh: Arc<Doh>, heard: mpsc::Sender<Heard>, timings: Timings) {
    let venue = feed.venue.id();
    let Some((exchange, perp)) = engine::stream_of(venue) else { return };
    let (url, subscribe) = engine::trade_endpoint(exchange, perp, &feed.symbol);
    let url = timings.url.clone().unwrap_or(url);
    let Ok(pair) = serde_json::from_value::<PairConfig>(json!({ "venue": venue, "symbol": feed.symbol })) else { return };
    let mut backoff = timings.backoff_initial;
    loop {
        let mut window = Window::default();
        let mut connected = None;
        let Err(why) = read_socket(&feed, &pair, &doh, &url, subscribe.as_deref(), &heard, &timings, &mut window, &mut connected).await;
        if let Some(prices) = window.take() {
            let _ = heard.send(Heard::Prices(feed.clone(), prices)).await;
        }
        if heard.is_closed() {
            return;
        }
        if connected.is_some_and(|at: Instant| at.elapsed() >= timings.healthy_session) {
            backoff = timings.backoff_initial;
        }
        tracing::warn!(venue, symbol = %feed.symbol, retry_ms = backoff.as_millis() as u64, "alert price stream stopped: {why}");
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(timings.backoff_max);
    }
}

/// One connection, until it breaks: the answer is why.
#[allow(clippy::too_many_arguments)]
async fn read_socket(
    feed: &Feed,
    pair: &PairConfig,
    doh: &Doh,
    url: &str,
    subscribe: Option<&str>,
    heard: &mpsc::Sender<Heard>,
    timings: &Timings,
    window: &mut Window,
    connected: &mut Option<Instant>,
) -> Result<Infallible, String> {
    let closed = |_| "the watcher stopped".to_string();
    let bybit = engine::is_bybit(&pair.venue);
    // The handshake has no limit of its own, and a network that swallows it would hold the feed for good.
    let dial = tokio::time::timeout(timings.read_timeout, doh.connect_ws(url)).await;
    let mut socket = dial.map_err(|_| "connecting timed out".to_string())?.map_err(|e| e.to_string())?;
    if let Some(frame) = subscribe {
        socket.send(Message::text(frame)).await.map_err(|e| e.to_string())?;
    }
    *connected = Some(Instant::now());
    heard.send(Heard::Connected(feed.clone())).await.map_err(closed)?;
    let mut last_rx = Instant::now();
    let mut sample = tokio::time::interval(timings.sample);
    let mut ping = tokio::time::interval(engine::BYBIT_PING_EVERY);
    let mut heartbeat = tokio::time::interval(engine::BINANCE_HEARTBEAT_EVERY);
    for timer in [&mut sample, &mut ping, &mut heartbeat] {
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    }
    loop {
        tokio::select! {
            _ = sample.tick() => {
                if let Some(prices) = window.take() {
                    heard.send(Heard::Prices(feed.clone(), prices)).await.map_err(closed)?;
                }
            }
            _ = ping.tick(), if bybit => {
                socket.send(Message::text(engine::BYBIT_PING)).await.map_err(|_| "the ping failed".to_string())?;
            }
            _ = heartbeat.tick(), if !bybit => {
                socket.send(Message::text(engine::BINANCE_HEARTBEAT)).await.map_err(|_| "the heartbeat failed".to_string())?;
            }
            _ = tokio::time::sleep_until(last_rx + timings.read_timeout) => return Err("the stream went silent".into()),
            frame = socket.next() => {
                let frame = frame.ok_or("the stream closed")?.map_err(|e| format!("the stream broke: {e}"))?;
                last_rx = Instant::now();
                let Message::Text(text) = frame else { continue };
                if let Some(why) = engine::bybit_error(text.as_str()).filter(|_| bybit) {
                    return Err(why);
                }
                for print in engine::parse_trades(pair, text.as_str()) {
                    window.push(print.price);
                }
            }
        }
    }
}

async fn tell(book: &mut Book, store: &Arc<Mutex<StoreData>>, file: &StoreFile, fire: Fire) {
    let now = now_ms();
    match file.commit_any(store, &fire.key.0, |s| commit_fire(s, &fire, now)).await {
        Ok(sig) => book.told(&fire, sig),
        // Edited, stopped or deleted since it was read: read again at the next look.
        Err(CommitError::Refused(())) => {
            book.held.remove(&fire.key);
        }
        Err(CommitError::Save(e)) => {
            tracing::error!(error = %e, "a server alert fired and could not be written down");
            book.held.remove(&fire.key);
        }
    }
}

/// Write every state that changed, one commit an owner.
async fn keep(book: &mut Book, store: &Arc<Mutex<StoreData>>, file: &StoreFile) {
    for (owner, rows) in book.unsaved() {
        match file.commit_any(store, &owner, |s| keep_states(s, &owner, &rows)).await {
            Ok(written) => {
                for (id, state) in written {
                    if let Some(held) = book.held.get_mut(&(owner.clone(), id)) {
                        held.kept = state;
                    }
                }
            }
            Err(CommitError::Refused(())) => {}
            Err(CommitError::Save(e)) => tracing::warn!(error = %e, "could not keep the state of server alerts"),
        }
    }
}

async fn run(store: Arc<Mutex<StoreData>>, file: Arc<StoreFile>, doh: Arc<Doh>, timings: Timings, mut stop: oneshot::Receiver<()>) {
    // Dropped with this task, which closes every socket.
    let mut sockets = JoinSet::new();
    let mut open: BTreeMap<Feed, AbortHandle> = BTreeMap::new();
    let mut book = Book::default();
    let (hear, mut heard) = mpsc::channel(256);
    let mut resync = tokio::time::interval(timings.resync);
    let mut persist = tokio::time::interval_at(Instant::now() + timings.persist, timings.persist);
    resync.set_missed_tick_behavior(MissedTickBehavior::Delay);
    persist.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = resync.tick() => {
                let wanted = book.sync(&*store.lock().await);
                while sockets.try_join_next().is_some() {}
                // A socket task that ended by itself is opened again.
                open.retain(|_, task| !task.is_finished());
                let (start, end) = feed_changes(open.keys(), &wanted);
                for feed in end {
                    if let Some(task) = open.remove(&feed) {
                        task.abort();
                    }
                }
                for feed in start {
                    let task = sockets.spawn(watch_feed(feed.clone(), Arc::clone(&doh), hear.clone(), timings.clone()));
                    open.insert(feed, task);
                }
            }
            _ = persist.tick() => keep(&mut book, &store, &file).await,
            Some(said) = heard.recv() => match said {
                Heard::Connected(feed) => book.fresh_connection(&feed),
                Heard::Prices(feed, prices) => {
                    for fire in book.weigh(&feed, &prices, now_ms()) {
                        tell(&mut book, &store, &file, fire).await;
                    }
                }
            },
        }
    }
    keep(&mut book, &store, &file).await;
}

/// The running watcher.
pub(crate) struct Watcher {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Watcher {
    /// A watcher's task, and what tells it to stop.
    pub(crate) fn new(stop: oneshot::Sender<()>, task: JoinHandle<()>) -> Self {
        Self { stop, task }
    }

    /// Close the sockets and keep what the alerts remember.
    pub(crate) async fn stop(self) {
        let _ = self.stop.send(());
        if tokio::time::timeout(STOP_WAIT, self.task).await.is_err() {
            tracing::warn!("the alert watcher was slow to stop");
        }
    }
}

/// Watch the server's price alerts until `Watcher::stop`.
pub(crate) fn spawn(store: Arc<Mutex<StoreData>>, file: Arc<StoreFile>, doh: Arc<Doh>, timings: Timings) -> Watcher {
    let (stop, stopped) = oneshot::channel();
    Watcher { stop, task: tokio::spawn(run(store, file, doh, timings, stopped)) }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use muara_venues::Venue;
    use tokio::net::TcpListener;

    use super::*;

    fn feed(venue: Venue, symbol: &str) -> Feed {
        Feed { venue, symbol: symbol.into(), timeframe: None }
    }

    fn btc() -> Feed {
        feed(Venue::BybitPerp, "BTCUSDT")
    }

    /// A stored server price alert, crossing up `level` on Bybit's BTCUSDT.
    fn alert(id: i64, level: f64, repeat: bool) -> Value {
        json!({ "id": id, "server": true, "active": true, "market": "bybit-perp:BTCUSDT", "condition": "crossing_up", "price": level, "repeat": repeat, "message": "up there", "triggeredAt": null })
    }

    fn holding(owner: &str, alerts: impl IntoIterator<Item = Value>) -> StoreData {
        let mut s = StoreData::new();
        s.alerts.insert(owner.into(), alerts.into_iter().collect());
        s
    }

    fn synced(s: &StoreData) -> Book {
        let mut book = Book::default();
        book.sync(s);
        book
    }

    #[test]
    fn only_what_changed_is_opened_and_closed() {
        let (a, b, c) = (btc(), feed(Venue::BinanceSpot, "ETHUSDT"), feed(Venue::BinancePerp, "BTCUSDT"));
        let wanted = BTreeSet::from([b.clone(), c.clone()]);
        assert_eq!(feed_changes([&a, &b], &wanted), (vec![c.clone()], vec![a.clone()]));
        assert_eq!(feed_changes([&b, &c], &wanted), (vec![], vec![]));
        assert_eq!(feed_changes([&a], &BTreeSet::new()), (vec![], vec![a]));
    }

    #[test]
    fn only_running_server_price_alerts_are_watched() {
        let mut page = alert(2, 100.0, false);
        page["server"] = json!(false);
        let mut stopped = alert(3, 100.0, false);
        stopped["active"] = json!(false);
        let rule = json!({ "id": 4, "server": true, "active": true, "kind": "rule", "market": "bybit-spot:ETHUSDT", "timeframe": "1m" });
        let mut book = Book::default();
        assert_eq!(book.sync(&holding("o", [alert(1, 100.0, false), page, stopped, rule])), BTreeSet::from([btc()]));
        assert_eq!(book.held.keys().collect::<Vec<_>>(), [&("o".to_string(), 1)]);
    }

    #[test]
    fn a_window_keeps_each_turn_of_the_range_and_ends_on_the_latest_print() {
        let mut window = Window::default();
        assert_eq!(window.take(), None);
        for price in [100.0, 101.0, 102.0, 101.5, 99.0, f64::NAN, 98.0, 103.0, 100.5] {
            window.push(price);
        }
        assert_eq!(window.take(), Some(vec![100.0, 102.0, 98.0, 103.0, 100.5]));
        assert_eq!(window.take(), None, "a fresh window after");
        window.push(5.0);
        assert_eq!(window.take(), Some(vec![5.0]));

        // Up through the level and back within one sample is still a cross.
        let mut book = synced(&holding("o", [alert(1, 100.0, false)]));
        for price in [99.0, 100.2, 99.5] {
            window.push(price);
        }
        let fires = book.weigh(&btc(), &window.take().unwrap(), 1_000);
        assert_eq!(fires.iter().map(|f| f.price).collect::<Vec<_>>(), [100.2]);
    }

    #[test]
    fn a_state_is_taken_up_from_the_store_and_an_edit_starts_it_afresh() {
        let mut held_back = alert(1, 100.0, true);
        held_back["state"] = json!({ "last": 90.0, "armed": false, "firedAt": 1_000, "done": false });
        let mut s = holding("o", [held_back]);
        let mut book = synced(&s);
        let state = book.held[&("o".to_string(), 1)].state;
        assert_eq!((state.armed, state.fired_at, state.last), (false, Some(1_000), None), "the last price is not carried over");
        assert!(book.weigh(&btc(), &[99.9, 101.0], 2_000).is_empty(), "it is not armed");
        book.sync(&s);
        assert_eq!(book.held[&("o".to_string(), 1)].state.last, Some(101.0), "the same alert keeps its state between looks");
        book.fresh_connection(&btc());
        assert_eq!(book.held[&("o".to_string(), 1)].state.last, None);

        // Edited, the store has dropped `state` and the signature is another.
        let edited = s.alerts.get_mut("o").unwrap()[0].as_object_mut().unwrap();
        edited.remove("state");
        edited.insert("price".into(), json!(200.0));
        book.sync(&s);
        assert_eq!(book.held[&("o".to_string(), 1)].state, PriceState::default());
        assert_eq!(book.weigh(&btc(), &[199.0, 201.0], 3_000).len(), 1);

        s.alerts.clear();
        assert!(book.sync(&s).is_empty());
        assert!(book.held.is_empty());
    }

    #[test]
    fn a_once_alert_fires_once_and_is_stopped() {
        let mut s = holding("o", [alert(1, 100.0, false)]);
        let other = alert(1, 100.0, false);
        s.alerts.insert("else".into(), vec![other.clone()]);
        let mut book = synced(&s);
        book.held.remove(&("else".to_string(), 1));
        let mut fires = book.weigh(&btc(), &[99.0, 101.0, 99.0, 102.0], 5_000);
        assert_eq!(fires.len(), 1);
        let fire = fires.remove(0);
        let sig = commit_fire(&mut s, &fire, 5_000).unwrap();
        book.told(&fire, sig);
        assert!(book.held.is_empty());

        let kept = &s.alerts["o"][0];
        assert_eq!((kept["active"].clone(), kept["triggeredAt"].clone(), kept["triggerPrice"].clone()), (json!(false), json!(5_000), json!(101.0)));
        assert_eq!((kept["state"]["done"].clone(), kept["state"]["last"].clone()), (json!(true), Value::Null), "no price is kept");
        let log = &s.alert_log["o"];
        assert_eq!(log.len(), 1);
        assert_eq!(
            log[0],
            json!({ "id": 5_000, "alertId": 1, "market": "bybit-perp:BTCUSDT", "condition": "crossing_up", "price": 100.0, "message": "up there", "time": 5_000, "value": 101.0, "startPrice": null })
        );
        assert_eq!(s.alerts["else"][0], other, "another owner's is untouched");
        assert!(!s.alert_log.contains_key("else"));
        assert_eq!(commit_fire(&mut s, &fire, 6_000), Err(()), "stopped is stopped");
        assert_eq!(s.alert_log["o"].len(), 1);
    }

    #[test]
    fn an_every_time_alert_stays_and_waits_its_minute() {
        let mut s = holding("o", [alert(1, 100.0, true)]);
        let mut book = synced(&s);
        let mut fire_at = |s: &mut StoreData, prices: &[f64], now| {
            let fires = book.weigh(&btc(), prices, now);
            let count = fires.len();
            for fire in fires {
                let sig = commit_fire(s, &fire, now).unwrap();
                book.told(&fire, sig);
            }
            book.sync(s);
            count
        };
        assert_eq!(fire_at(&mut s, &[99.0, 101.0], 10_000), 1);
        assert_eq!(s.alerts["o"][0]["active"], json!(true));
        // Its own firing changes `triggeredAt`, which is not taken for an edit.
        assert_eq!(fire_at(&mut s, &[99.0, 101.0], 20_000), 0, "inside the gap");
        assert_eq!(fire_at(&mut s, &[99.0, 101.0], 75_000), 1);
        assert_eq!(s.alert_log["o"].len(), 2);
    }

    #[test]
    fn a_firing_of_an_alert_that_changed_since_is_not_written() {
        let mut s = holding("o", [alert(1, 100.0, false)]);
        let mut book = synced(&s);
        let fire = book.weigh(&btc(), &[99.0, 101.0], 5_000).remove(0);
        for (key, value) in [("price", json!(150.0)), ("active", json!(false)), ("server", json!(false)), ("triggeredAt", json!(4_000))] {
            let mut changed = holding("o", [alert(1, 100.0, false)]);
            changed.alerts.get_mut("o").unwrap()[0][key] = value;
            let before = changed.alerts.clone();
            assert_eq!(commit_fire(&mut changed, &fire, 5_000), Err(()), "{key}");
            assert_eq!(changed.alerts, before);
            assert!(changed.alert_log.is_empty());
        }
        s.alerts.clear();
        assert_eq!(commit_fire(&mut s, &fire, 5_000), Err(()), "deleted");
    }

    #[test]
    fn a_stranger_s_log_does_not_grow_past_their_size() {
        let mut stranger = alert(1, 100.0, true);
        stranger["addr"] = json!("h1:abc");
        let mut s = holding("o", [stranger]);
        let filler = "x".repeat(MAX_OWNER_BYTES / 4);
        s.alert_log.insert("o".into(), (0..4).map(|id| json!({ "id": id, "message": filler })).collect());
        let mut book = synced(&s);
        let fire = book.weigh(&btc(), &[99.0, 101.0], 5_000).remove(0);
        commit_fire(&mut s, &fire, 5_000).unwrap();
        assert_eq!(s.alert_log["o"].iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>(), [5_000, 0, 1, 2], "the oldest made room");
    }

    #[test]
    fn a_state_is_written_once_and_only_when_it_is_more_than_a_price() {
        let mut waiting = alert(1, 100.0, true);
        waiting["state"] = json!({ "last": null, "armed": false, "firedAt": 1_000, "done": false });
        let mut s = holding("o", [waiting, alert(2, 500.0, false)]);
        let mut book = synced(&s);
        assert!(book.weigh(&btc(), &[100.05], 2_000).is_empty());
        assert!(book.unsaved().is_empty(), "a new last price is nothing to write");
        assert!(book.weigh(&btc(), &[99.0], 3_000).is_empty());
        let unsaved = book.unsaved();
        assert_eq!(unsaved.keys().collect::<Vec<_>>(), ["o"]);
        let written = keep_states(&mut s, "o", &unsaved["o"]).unwrap();
        assert_eq!(written.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1]);
        assert_eq!(s.alerts["o"][0]["state"], json!({ "last": null, "armed": true, "firedAt": 1_000, "done": false }));
        assert!(s.alerts["o"][1].get("state").is_none());

        s.alerts.get_mut("o").unwrap()[0]["price"] = json!(300.0);
        assert_eq!(keep_states(&mut s, "o", &unsaved["o"]), Err(()), "edited since");
    }

    // ---- over a socket ----

    /// A local stand-in for Bybit: counts the sockets open now, and answers each
    /// subscribe with one print per price of `tape`, 30 ms apart.
    async fn fake_trades(tape: &'static [f64]) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let active = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&active);
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let active = Arc::clone(&counted);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else { return };
                    let Some(Ok(Message::Text(frame))) = ws.next().await else { return };
                    assert!(frame.as_str().contains("publicTrade.BTCUSDT"), "{frame}");
                    active.fetch_add(1, Ordering::SeqCst);
                    for (i, price) in tape.iter().enumerate() {
                        let print = json!({ "topic": "publicTrade.BTCUSDT", "data": [{ "T": now_ms(), "s": "BTCUSDT", "S": "Buy", "p": price.to_string(), "v": "1", "i": i.to_string() }] });
                        if ws.send(Message::text(print.to_string())).await.is_err() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    // Held until the other side goes.
                    while matches!(ws.next().await, Some(Ok(_))) {}
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (url, active)
    }

    async fn until(mut holds: impl FnMut() -> bool) {
        for _ in 0..500 {
            if holds() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it did not come to that");
    }

    #[tokio::test]
    async fn prints_crossing_a_level_make_one_log_row_and_the_socket_closes() {
        let dir = crate::open_door_tests::scratch("alert-watch");
        let (url, open) = fake_trades(&[99.0, 101.0, 99.0, 102.0, 98.0, 103.0]).await;
        let store = Arc::new(Mutex::new(holding("o", [alert(1, 100.0, false)])));
        let file = Arc::new(StoreFile::new(dir.join("muara-store.json")));
        let timings = Timings {
            url: Some(url),
            sample: Duration::from_millis(20),
            resync: Duration::from_millis(40),
            persist: Duration::from_millis(50),
            ..Timings::default()
        };
        let watcher = spawn(Arc::clone(&store), Arc::clone(&file), Doh::new().unwrap(), timings);

        until(|| open.load(Ordering::SeqCst) == 1).await;
        // With its only alert fired there is nothing left to watch.
        until(|| open.load(Ordering::SeqCst) == 0).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        watcher.stop().await;

        let s = store.lock().await;
        assert_eq!(s.alert_log["o"].len(), 1);
        assert_eq!(s.alert_log["o"][0]["value"], json!(101.0));
        assert_eq!(s.alerts["o"][0]["active"], json!(false));
        drop(s);
        file.flush(&store).await.unwrap();
        assert_eq!(crate::store::load_store(&dir.join("muara-store.json")).unwrap().alert_log["o"].len(), 1, "written to the file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
