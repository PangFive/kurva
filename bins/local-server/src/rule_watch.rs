//! The server's own watch on rule alerts (`server: true`, `kind: "rule"`), so
//! that they fire with no page open.
//!
//! One read of closed bars per (venue, symbol, timeframe) that has a rule to
//! weigh, shortly after each bar closes, serves every alert there. The newest
//! closed bar is weighed; a bar is told of once for each market of an alert
//! (`state.bars`), and one that closed before the alert was made is not news. No
//! bar is kept: they are read, weighed and dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use muara_core::rules::{Rule, EVAL_BARS};
use muara_core::studies::{StudyInputs, StudyKind};
use muara_core::{Candle, ChartTimeframe, Interval};
use muara_venues::kline::OwnedKline;
use muara_venues::{binance, bybit, MarketRef, Venue};
use serde_json::{json, Map, Value};
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};

use crate::alert_watch::{fit_log, Watcher};
use crate::alerts::{self, Feed, Kind, Watched};
use crate::recorder::now_ms;
use crate::recorder_engine as engine;
use crate::store::{CommitError, StoreData, StoreFile};

/// How long after a bar closes its bars are read, so the exchange has it whole.
const SETTLE_MS: i64 = 3_000;
/// Reads under way at once.
const IN_FLIGHT: usize = 4;
/// What a venue that says it is asked too often is left alone for, when it does not say.
const HOLD: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub(crate) struct Timings {
    /// How often the store is read for what to watch.
    resync: Duration,
    backoff_initial: Duration,
    backoff_max: Duration,
    /// The least time between two reads starting, so many feeds closing a bar
    /// together do not arrive at the exchange as one burst.
    pace: Duration,
    /// Every read goes to this instead of its exchange.
    rest: Option<String>,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            resync: Duration::from_secs(5),
            backoff_initial: Duration::from_millis(1500),
            backoff_max: engine::BACKOFF_MAX,
            pace: Duration::from_millis(150),
            rest: None,
        }
    }
}

// ------------------------------------------------------------------ when

/// The interval a feed's bars are read at; `None` for one the rules engine does
/// not read.
fn interval_of(feed: &Feed) -> Option<Interval> {
    feed.timeframe.and_then(|t| Interval::parse(ChartTimeframe::as_str(t)))
}

/// The first time after `now` that a bar of `interval` has closed and settled.
fn next_read(interval: Interval, now: i64) -> i64 {
    interval.end(interval.align(now - SETTLE_MS)) + SETTLE_MS
}

/// The open time of the newest bar that has closed as of `now`.
fn newest_closed(interval: Interval, now: i64) -> i64 {
    interval.align(interval.align(now) - 1)
}

// ------------------------------------------------------------------ the bars

/// A read that did not come to bars.
#[derive(Debug)]
struct Failed {
    why: String,
    /// The venue asked to be left alone this long.
    hold: Option<Duration>,
}

impl Failed {
    fn new(why: impl ToString) -> Self {
        Self { why: why.to_string(), hold: None }
    }
}

fn rest_of(venue: Venue) -> &'static str {
    match venue {
        Venue::BybitSpot | Venue::BybitPerp => bybit::REST,
        _ => binance::default_rest(venue),
    }
}

async fn get_klines(http: &reqwest::Client, url: &str, is_bybit: bool) -> Result<Vec<OwnedKline>, Failed> {
    let answer = http.get(url).send().await.map_err(|e| Failed::new(e.without_url()))?;
    let status = answer.status();
    let retry_after = answer.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()?.parse().ok()).map(Duration::from_secs);
    let body = answer.text().await.map_err(|e| Failed::new(e.without_url()))?;
    let read = if is_bybit { bybit::parse_klines(&body) } else { binance::parse_klines(&body) };
    if !status.is_success() {
        let said = read.err().map(|e| e.to_string()).unwrap_or_default();
        // Binance says so with 429 and 418, Bybit with 403.
        let limited = matches!(status.as_u16(), 403 | 418 | 429);
        return Err(Failed { why: format!("{status} {said}"), hold: limited.then(|| retry_after.unwrap_or(HOLD)) });
    }
    read.map_err(Failed::new)
}

fn candle(k: &OwnedKline) -> Result<Candle, Failed> {
    let number = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let price = |s: &str| number(s).ok_or_else(|| Failed::new(format!("a bar holds {s:?} for a number")));
    Ok(Candle {
        open_time: k.open_time,
        open: price(&k.open)?,
        high: price(&k.high)?,
        low: price(&k.low)?,
        close: price(&k.close)?,
        volume: price(&k.volume)?,
        taker_buy: k.taker_buy_volume.as_deref().and_then(number),
        quote_volume: k.quote_volume.as_deref().and_then(number),
    })
}

/// The newest [`EVAL_BARS`] CLOSED bars of a market, oldest first.
async fn read_bars(http: &reqwest::Client, rest: Option<&str>, venue: Venue, symbol: &str, interval: Interval) -> Result<Vec<Candle>, Failed> {
    let market = MarketRef::new(venue, symbol).ok_or_else(|| Failed::new("not a market"))?;
    let is_bybit = matches!(venue, Venue::BybitSpot | Venue::BybitPerp);
    let base = rest.unwrap_or_else(|| rest_of(venue));
    let url = |end: Option<i64>, limit: usize| {
        let build = if is_bybit { bybit::klines_url } else { binance::klines_url };
        build(base, &market, interval, None, end, limit as u32)
    };
    let mut rows = get_klines(http, &url(None, EVAL_BARS), is_bybit).await?;
    let full = rows.len() >= EVAL_BARS;
    let now = now_ms();
    rows.retain(|k| interval.end(k.open_time) <= now);
    // The forming bar took one of the places: ask for the older one it pushed out.
    if let Some(first) = rows.first().map(|k| k.open_time).filter(|_| full && rows.len() < EVAL_BARS) {
        let mut older = get_klines(http, &url(Some(first - 1), EVAL_BARS - rows.len()), is_bybit).await?;
        older.retain(|k| k.open_time < first);
        older.append(&mut rows);
        rows = older;
    }
    rows.sort_by_key(|k| k.open_time);
    rows.dedup_by_key(|k| k.open_time);
    rows.iter().map(candle).collect()
}

// ------------------------------------------------------------------ weighing

/// Whether a rule reads a line made of taker volume: volume delta or CVD.
pub(crate) fn reads_flow(rule: &Rule) -> bool {
    rule.studies().iter().any(|s| matches!(s.kind, StudyKind::VolumeDelta | StudyKind::Cvd))
}

/// Whether `rule` fires on the newest of `bars`. A row on volume delta or CVD
/// does not where a bar has no taker volume: the engine would estimate the delta
/// from the bar's shape, and no one is woken for an estimate.
fn fires_now(rule: &Rule, bars: &[Candle]) -> bool {
    let studies = rule.compute(bars, &StudyInputs::default());
    let unknown = bars.iter().any(|c| c.taker_buy.is_none());
    let row_fires = |row: &muara_core::rules::Row| {
        let one = Rule { any: false, rows: vec![row.clone()] };
        !(unknown && reads_flow(&one)) && one.evaluate(bars, &studies).is_ok_and(|fired| fired.last() == Some(&true))
    };
    if rule.any { rule.rows.iter().any(row_fires) } else { !rule.rows.is_empty() && rule.rows.iter().all(row_fires) }
}

/// One rule alert to weigh on a feed, as the store has it.
struct Asked {
    owner: String,
    id: i64,
    sig: String,
    /// The feed's market as the alert names it.
    market: String,
    rule: Rule,
    /// The open time of the newest bar it was told of for this market.
    told: Option<i64>,
    created: i64,
}

/// What makes a reading belong to an alert: after an edit, what was weighed is
/// not written. A firing is not one, so each market of a watchlist has its own;
/// a restart clears `state`, which starts the alert afresh.
fn signature(alert: &Map<String, Value>) -> String {
    let field = |name| alert.get(name).unwrap_or(&Value::Null);
    json!([field("market"), field("markets"), field("timeframe"), field("rule"), field("repeat")]).to_string()
}

/// The open time of the newest bar `market` was told of. A lone `bar`, as kept
/// before each market had its own, stands for every market.
fn told_bar(alert: &Map<String, Value>, market: &str) -> Option<i64> {
    let state = alert.get("state")?;
    match state.get("bars") {
        Some(bars) => bars.get(market)?.as_i64(),
        None => state.get("bar")?.as_i64(),
    }
}

/// The `state` to keep once `fire` is written: the newest bar told for each market
/// the alert still names.
fn state_after(alert: &Value, fire: &Fire) -> Value {
    let Some(map) = alert.as_object() else { return Value::Null };
    let bars: Map<String, Value> = alerts::market_names(alert)
        .into_iter()
        .filter_map(|market| {
            let bar = if market == fire.market { Some(fire.bar) } else { told_bar(map, market) };
            Some((market.to_string(), json!(bar?)))
        })
        .collect();
    json!({ "bars": bars })
}

fn is_rule(alert: &Value) -> bool {
    alerts::kind_of(alert) == Some(Kind::Rule)
}

/// The alerts of `watched` that still want the bars of `feed`.
fn asked(s: &StoreData, feed: &Feed, watched: &[Watched]) -> Vec<Asked> {
    let timeframe = feed.timeframe.map(ChartTimeframe::as_str);
    watched
        .iter()
        .filter_map(|w| {
            let alert = s.alerts.get(&w.owner)?.iter().find(|a| alerts::id_of(a) == Some(w.id))?;
            // Stopped, or moved to another timeframe, since the list was made.
            if !(alerts::is_watched(alert) && is_rule(alert) && alert.get("timeframe").and_then(Value::as_str) == timeframe) {
                return None;
            }
            let market = alerts::market_names(alert)
                .into_iter()
                .find(|n| MarketRef::parse(n).is_some_and(|m| m.venue == feed.venue && m.symbol == feed.symbol))?
                .to_string();
            let map = alert.as_object()?;
            let rule = match muara_rules_wasm::read_rule(&map.get("rule")?.to_string()) {
                Ok(rule) => rule,
                Err(e) => {
                    tracing::warn!(id = w.id, "a server rule alert does not read: {}: {}", e.what, e.token);
                    return None;
                }
            };
            let created = map.get("createdAt").and_then(Value::as_i64).unwrap_or(0);
            let told = told_bar(map, &market);
            Some(Asked { owner: w.owner.clone(), id: w.id, sig: signature(map), market, rule, told, created })
        })
        .collect()
}

/// A rule that fired, to be written down.
struct Fire {
    owner: String,
    id: i64,
    sig: String,
    market: String,
    /// The open time of the bar it fired on.
    bar: i64,
    close: f64,
}

/// What the newest of `bars` (closed, oldest first) says to each alert.
fn weigh(asked: Vec<Asked>, interval: Interval, bars: &[Candle]) -> Vec<Fire> {
    let Some(newest) = bars.last() else { return Vec::new() };
    asked
        .into_iter()
        .filter(|a| a.told.is_none_or(|told| newest.open_time > told) && interval.end(newest.open_time) >= a.created)
        .filter(|a| fires_now(&a.rule, bars))
        .map(|a| Fire { owner: a.owner, id: a.id, sig: a.sig, market: a.market, bar: newest.open_time, close: newest.close })
        .collect()
}

// ------------------------------------------------------------------ writing

/// Where the alert that fired is, if it is still the one weighed and this market
/// has not been told of this bar.
fn still(s: &StoreData, fire: &Fire) -> Option<usize> {
    s.alerts.get(&fire.owner)?.iter().position(|a| {
        alerts::id_of(a) == Some(fire.id)
            && alerts::is_watched(a)
            && is_rule(a)
            && a.as_object().is_some_and(|m| signature(m) == fire.sig && told_bar(m, &fire.market).is_none_or(|told| fire.bar > told))
    })
}

/// Write a firing: the alert stamped, the market's bar remembered, a row in its
/// owner's log.
fn commit_fire(s: &mut StoreData, fire: &Fire, now: i64) -> Result<(), ()> {
    let owner = fire.owner.as_str();
    let at = still(s, fire).ok_or(())?;
    let before = s.owner_bytes(owner);
    let stored = s.alerts.get(owner).and_then(|list| list.get(at)).ok_or(())?;
    let state = state_after(stored, fire);
    let mut alert = stored.as_object().cloned().ok_or(())?;
    let log: &[Value] = s.alert_log.get(owner).map_or(&[], Vec::as_slice);
    let mut row = alerts::stamp_trigger(&mut alert, log, fire.id, &json!(fire.close), now);
    row["market"] = json!(fire.market);
    alert.insert("state".into(), state);
    // No address is kept for an alert set on this machine, which is not held to a stranger's limit.
    let local = !alert.contains_key("addr");
    *s.alerts.get_mut(owner).and_then(|list| list.get_mut(at)).ok_or(())? = Value::Object(alert);
    alerts::push_log(s, owner, row);
    if !local {
        fit_log(s, owner, before);
    }
    Ok(())
}

async fn tell(store: &Arc<Mutex<StoreData>>, file: &StoreFile, fire: Fire) {
    let now = now_ms();
    match file.commit_any(store, &fire.owner, |s| commit_fire(s, &fire, now)).await {
        // Refused: edited, stopped or deleted since it was read.
        Ok(()) | Err(CommitError::Refused(())) => {}
        Err(CommitError::Save(e)) => tracing::error!(error = %e, "a server alert fired and could not be written down"),
    }
}

// ------------------------------------------------------------------ the task

/// One feed being read.
struct Plan {
    watched: Vec<Watched>,
    /// When it is read next.
    due: i64,
    backoff: Duration,
    /// The task reading it now.
    reading: Option<tokio::task::Id>,
    /// The open time of the newest bar weighed.
    weighed: Option<i64>,
    /// Whether it was said that its bars have no taker volume.
    said_no_flow: bool,
}

/// Match the plans to the rule alerts there are to weigh. A feed new to it is
/// read at once. `odd` are the feeds already said to be of no readable timeframe.
fn sync(plans: &mut BTreeMap<Feed, Plan>, odd: &mut BTreeSet<Feed>, s: &StoreData, backoff: Duration, now: i64) {
    let mut wanted = alerts::server_watches(s);
    wanted.retain(|feed, watched| {
        watched.retain(|w| w.kind == Kind::Rule);
        if watched.is_empty() {
            return false;
        }
        let read = interval_of(feed).is_some();
        if !read && odd.insert(feed.clone()) {
            tracing::warn!(venue = feed.venue.id(), symbol = %feed.symbol, timeframe = feed.timeframe.map(ChartTimeframe::as_str), "server rule alerts on a timeframe the rules engine does not read are not weighed");
        }
        read
    });
    plans.retain(|feed, _| wanted.contains_key(feed));
    for (feed, watched) in wanted {
        match plans.get_mut(&feed) {
            Some(plan) => plan.watched = watched,
            None => {
                plans.insert(feed, Plan { watched, due: now, backoff, reading: None, weighed: None, said_no_flow: false });
            }
        }
    }
}

/// Weigh what a read brought and say when the feed is read again.
async fn heard(plan: &mut Plan, feed: &Feed, read: Result<Vec<Candle>, Failed>, store: &Arc<Mutex<StoreData>>, file: &StoreFile, timings: &Timings) {
    let Some(interval) = interval_of(feed) else { return };
    let venue = feed.venue.id();
    let why = match read {
        Err(failed) => failed.why,
        Ok(bars) => match bars.last().map(|c| c.open_time) {
            None => "no closed bar was sent".to_string(),
            Some(newest) => {
                let missed = plan.weighed.map_or(0, |last| bars.iter().filter(|c| c.open_time > last && c.open_time < newest).count());
                if missed > 0 {
                    tracing::warn!(venue, symbol = %feed.symbol, timeframe = interval.as_str(), missed, "bars closed while they could not be read; only the newest is weighed");
                }
                plan.weighed = Some(newest);
                let asked = asked(&*store.lock().await, feed, &plan.watched);
                if !plan.said_no_flow && bars.iter().any(|c| c.taker_buy.is_none()) && asked.iter().any(|a| reads_flow(&a.rule)) {
                    plan.said_no_flow = true;
                    tracing::warn!(venue, symbol = %feed.symbol, "no taker volume here: rows on volume delta and CVD do not fire");
                }
                for fire in weigh(asked, interval, &bars) {
                    tell(store, file, fire).await;
                }
                if newest >= newest_closed(interval, now_ms()) {
                    plan.backoff = timings.backoff_initial;
                    plan.due = next_read(interval, now_ms());
                    return;
                }
                "the bar just closed is not there yet".to_string()
            }
        },
    };
    let now = now_ms();
    plan.due = next_read(interval, now).min(now + plan.backoff.as_millis() as i64);
    tracing::warn!(venue, symbol = %feed.symbol, timeframe = interval.as_str(), retry_ms = plan.due - now, "server rule alerts could not be weighed: {why}");
    plan.backoff = (plan.backoff * 2).min(timings.backoff_max);
}

async fn run(store: Arc<Mutex<StoreData>>, file: Arc<StoreFile>, http: reqwest::Client, timings: Timings, mut stop: oneshot::Receiver<()>) {
    let mut plans: BTreeMap<Feed, Plan> = BTreeMap::new();
    let mut odd = BTreeSet::new();
    // By the host asked, which a venue's limit is on.
    let mut holds: BTreeMap<&'static str, i64> = BTreeMap::new();
    // Dropped with this task, which ends every read.
    let mut reads: JoinSet<Result<Vec<Candle>, Failed>> = JoinSet::new();
    let mut resync = tokio::time::interval(timings.resync);
    resync.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut next_start = Instant::now();
    loop {
        let now = now_ms();
        let next = plans
            .iter()
            .filter(|(_, p)| p.reading.is_none() && reads.len() < IN_FLIGHT)
            .map(|(feed, p)| (p.due.max(holds.get(rest_of(feed.venue)).copied().unwrap_or(0)), feed))
            .min();
        // Looked at again within a second whatever is due, so a clock that is set does not strand a feed.
        let wait = next.map_or(1000, |(at, _)| (at - now).clamp(0, 1000));
        let wait = Duration::from_millis(wait as u64).max(next_start.saturating_duration_since(Instant::now()));
        let next = next.map(|(at, feed)| (at, feed.clone()));
        tokio::select! {
            _ = &mut stop => break,
            _ = resync.tick() => sync(&mut plans, &mut odd, &*store.lock().await, timings.backoff_initial, now_ms()),
            Some(done) = reads.join_next_with_id() => {
                let (task, read) = match done {
                    Ok((task, read)) => (task, read),
                    Err(e) => (e.id(), Err(Failed::new(format!("the read ended early: {e}")))),
                };
                // A feed dropped since, or dropped and taken up again, has no use for it.
                if let Some((feed, plan)) = plans.iter_mut().find(|(_, p)| p.reading == Some(task)) {
                    plan.reading = None;
                    if let Some(hold) = read.as_ref().err().and_then(|f| f.hold) {
                        holds.insert(rest_of(feed.venue), now_ms() + hold.as_millis() as i64);
                    }
                    heard(plan, feed, read, &store, &file, &timings).await;
                }
            }
            _ = tokio::time::sleep(wait) => {
                let Some((at, feed)) = next else { continue };
                if at > now_ms() {
                    continue;
                }
                let (Some(interval), Some(plan)) = (interval_of(&feed), plans.get_mut(&feed)) else { continue };
                let (http, rest) = (http.clone(), timings.rest.clone());
                let task = reads.spawn(async move { read_bars(&http, rest.as_deref(), feed.venue, &feed.symbol, interval).await });
                plan.reading = Some(task.id());
                next_start = Instant::now() + timings.pace;
            }
        }
    }
}

/// Watch the server's rule alerts until `Watcher::stop`.
pub(crate) fn spawn(store: Arc<Mutex<StoreData>>, file: Arc<StoreFile>, http: reqwest::Client, timings: Timings) -> Watcher {
    let (stop, stopped) = oneshot::channel();
    Watcher::new(stop, tokio::spawn(run(store, file, http, timings, stopped)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Query, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;

    use super::*;

    const MINUTE: i64 = 60_000;

    fn feed(venue: Venue, symbol: &str, timeframe: ChartTimeframe) -> Feed {
        Feed { venue, symbol: symbol.into(), timeframe: Some(timeframe) }
    }

    fn btc() -> Feed {
        feed(Venue::BybitPerp, "BTCUSDT", ChartTimeframe::M1)
    }

    fn row(source: &str, op: &str, target: &str) -> Value {
        json!({ "source": source, "op": op, "target": target })
    }

    /// A stored server rule alert: the close above 100 on Bybit's BTCUSDT, 1m.
    fn alert(id: i64, repeat: bool) -> Value {
        json!({ "id": id, "server": true, "active": true, "kind": "rule", "market": "bybit-perp:BTCUSDT", "timeframe": "1m",
            "rule": { "v": 1, "rows": [row("close", "greater", "100")] }, "repeat": repeat, "message": "over", "createdAt": 0,
            "condition": "crossing", "price": 0.0, "triggeredAt": null })
    }

    fn holding(owner: &str, alerts: impl IntoIterator<Item = Value>) -> StoreData {
        let mut s = StoreData::new();
        s.alerts.insert(owner.into(), alerts.into_iter().collect());
        s
    }

    fn bar(open_time: i64, close: f64, taker_buy: Option<f64>) -> Candle {
        Candle { open_time, open: close, high: close + 1.0, low: close - 1.0, close, volume: 10.0, taker_buy, quote_volume: None }
    }

    /// Weigh `bars` for what the store asks of `feed`, and write what fired.
    fn cycle(s: &mut StoreData, feed: &Feed, bars: &[Candle], now: i64) -> usize {
        let watched = alerts::server_watches(s).remove(feed).unwrap_or_default();
        let fires = weigh(asked(s, feed, &watched), Interval::M1, bars);
        fires.iter().filter(|f| commit_fire(s, f, now).is_ok()).count()
    }

    #[test]
    fn a_read_is_due_just_after_each_close() {
        let close = 1_800_000_000_000 / MINUTE * MINUTE;
        assert_eq!(next_read(Interval::M1, close - 20_000), close + SETTLE_MS, "mid bar");
        assert_eq!(next_read(Interval::M1, close), close + SETTLE_MS, "at the close");
        assert_eq!(next_read(Interval::M1, close + SETTLE_MS - 1), close + SETTLE_MS, "not settled yet");
        assert_eq!(next_read(Interval::M1, close + SETTLE_MS), close + MINUTE + SETTLE_MS, "the one after");
        let hour = Interval::H1.align(close);
        assert_eq!(next_read(Interval::H1, hour + 30 * MINUTE), hour + 60 * MINUTE + SETTLE_MS);
        // A month and a week close on their calendar turns.
        let month = Interval::Mo1.align(close);
        assert_eq!(next_read(Interval::Mo1, month + 1000 * MINUTE), Interval::Mo1.end(month) + SETTLE_MS);
        assert_eq!(next_read(Interval::W1, close), Interval::W1.end(Interval::W1.align(close)) + SETTLE_MS);
        assert_eq!(newest_closed(Interval::M1, close), close - MINUTE);
        assert_eq!(newest_closed(Interval::M1, close + 59_000), close - MINUTE);
        assert_eq!(newest_closed(Interval::Mo1, month + MINUTE), Interval::Mo1.align(month - 1));
    }

    #[test]
    fn a_bar_is_told_once_and_a_repeating_alert_waits_for_the_next_true_one() {
        let mut s = holding("o", [alert(1, true)]);
        s.alerts.insert("else".into(), vec![with(alert(1, false), "active", json!(false))]);
        let other = s.alerts["else"].clone();
        assert_eq!(cycle(&mut s, &btc(), &[bar(0, 99.0, None)], 70_000), 0, "not true");
        assert_eq!(cycle(&mut s, &btc(), &[bar(0, 99.0, None), bar(MINUTE, 101.0, None)], 130_000), 1);
        assert_eq!(cycle(&mut s, &btc(), &[bar(0, 99.0, None), bar(MINUTE, 101.0, None)], 131_000), 0, "the same bar");
        assert_eq!(cycle(&mut s, &btc(), &[bar(MINUTE, 101.0, None), bar(2 * MINUTE, 102.0, None)], 190_000), 1);
        let kept = &s.alerts["o"][0];
        let told = json!({ "bars": { "bybit-perp:BTCUSDT": 2 * MINUTE } });
        assert_eq!((kept["active"].clone(), kept["triggeredAt"].clone(), kept["state"].clone()), (json!(true), json!(190_000), told));
        assert_eq!(s.alert_log["o"].len(), 2);
        assert_eq!(
            s.alert_log["o"][0],
            json!({ "id": 190_000, "alertId": 1, "market": "bybit-perp:BTCUSDT", "condition": "crossing", "price": 0.0, "message": "over", "time": 190_000, "value": 102.0, "startPrice": null })
        );
        assert_eq!(s.alerts["else"], other, "another owner's is untouched");
        assert!(!s.alert_log.contains_key("else"));
    }

    fn with(mut body: Value, key: &str, value: Value) -> Value {
        body[key] = value;
        body
    }

    /// A rule alert on a watchlist of Bybit's BTCUSDT and ETHUSDT.
    fn watchlist(repeat: bool) -> Value {
        with(alert(1, repeat), "markets", json!(["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT"]))
    }

    fn logged_markets(s: &StoreData) -> Vec<&str> {
        s.alert_log["o"].iter().rev().map(|row| row["market"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_repeating_watchlist_alert_tells_each_market_once_a_bar() {
        let mut s = holding("o", [watchlist(true)]);
        let eth = feed(Venue::BybitPerp, "ETHUSDT", ChartTimeframe::M1);
        let first = [bar(MINUTE, 101.0, None)];
        assert_eq!(cycle(&mut s, &btc(), &first, 130_000), 1);
        assert_eq!(cycle(&mut s, &eth, &first, 130_100), 1, "the other market, on the same bar");
        assert_eq!(cycle(&mut s, &btc(), &first, 131_000), 0, "told already");
        assert_eq!(cycle(&mut s, &eth, &first, 131_100), 0, "told already");
        assert_eq!(logged_markets(&s), ["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT"]);

        let second = [bar(2 * MINUTE, 102.0, None)];
        assert_eq!(cycle(&mut s, &eth, &second, 190_000), 1);
        assert_eq!(s.alerts["o"][0]["state"], json!({ "bars": { "bybit-perp:BTCUSDT": MINUTE, "bybit-perp:ETHUSDT": 2 * MINUTE } }));
        assert_eq!(cycle(&mut s, &btc(), &second, 190_100), 1);
        assert_eq!(s.alert_log["o"].len(), 4);
    }

    #[test]
    fn markets_weighed_before_either_is_written_are_both_told_but_neither_twice() {
        let mut s = holding("o", [watchlist(true)]);
        let eth = feed(Venue::BybitPerp, "ETHUSDT", ChartTimeframe::M1);
        let mut watches = alerts::server_watches(&s);
        let mut fires = Vec::new();
        for f in [btc(), eth] {
            let watched = watches.remove(&f).unwrap();
            fires.extend(weigh(asked(&s, &f, &watched), Interval::M1, &[bar(MINUTE, 101.0, None)]));
        }
        assert_eq!(fires.len(), 2);
        for fire in &fires {
            assert_eq!(commit_fire(&mut s, fire, 130_000), Ok(()), "{}", fire.market);
            assert_eq!(commit_fire(&mut s, fire, 130_000), Err(()), "{}", fire.market);
        }
        assert_eq!(logged_markets(&s), ["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT"]);
    }

    #[test]
    fn a_lone_told_bar_stands_for_every_market_and_a_dropped_market_is_forgotten() {
        let eth = feed(Venue::BybitPerp, "ETHUSDT", ChartTimeframe::M1);
        let mut s = holding("o", [with(watchlist(true), "state", json!({ "bar": MINUTE }))]);
        for f in [btc(), eth.clone()] {
            assert_eq!(cycle(&mut s, &f, &[bar(MINUTE, 101.0, None)], 130_000), 0, "{}", f.symbol);
        }
        assert_eq!(cycle(&mut s, &btc(), &[bar(2 * MINUTE, 101.0, None)], 190_000), 1);
        assert_eq!(s.alerts["o"][0]["state"], json!({ "bars": { "bybit-perp:BTCUSDT": 2 * MINUTE, "bybit-perp:ETHUSDT": MINUTE } }));

        let held = json!({ "bars": { "bybit-perp:XRPUSDT": MINUTE, "bybit-perp:ETHUSDT": MINUTE } });
        let mut s = holding("o", [with(watchlist(true), "state", held)]);
        assert_eq!(cycle(&mut s, &eth, &[bar(2 * MINUTE, 101.0, None)], 190_000), 1);
        assert_eq!(s.alerts["o"][0]["state"], json!({ "bars": { "bybit-perp:ETHUSDT": 2 * MINUTE } }));
    }

    #[test]
    fn a_once_alert_stops_at_the_first_market_and_the_row_names_it() {
        let watch = with(with(alert(1, false), "markets", json!(["bybit-perp:BTCUSDT", "bybit-perp:ETHUSDT"])), "market", json!("bybit-perp:BTCUSDT"));
        let mut s = holding("o", [watch]);
        let eth = feed(Venue::BybitPerp, "ETHUSDT", ChartTimeframe::M1);
        assert_eq!(cycle(&mut s, &eth, &[bar(MINUTE, 101.0, None)], 130_000), 1);
        assert_eq!(cycle(&mut s, &btc(), &[bar(MINUTE, 101.0, None)], 130_100), 0, "stopped");
        assert_eq!(s.alert_log["o"].len(), 1);
        assert_eq!(s.alert_log["o"][0]["market"], json!("bybit-perp:ETHUSDT"));
        assert_eq!(s.alerts["o"][0]["active"], json!(false));
    }

    #[test]
    fn a_firing_of_an_alert_that_changed_since_is_not_written() {
        let s = holding("o", [alert(1, false)]);
        let watched = alerts::server_watches(&s).remove(&btc()).unwrap();
        let fire = weigh(asked(&s, &btc(), &watched), Interval::M1, &[bar(MINUTE, 101.0, None)]).remove(0);
        for (key, value) in [
            ("rule", json!({ "v": 1, "rows": [row("close", "greater", "200")] })),
            ("timeframe", json!("5m")),
            ("market", json!("bybit-perp:ETHUSDT")),
            ("markets", json!(["bybit-perp:ETHUSDT"])),
            ("repeat", json!(true)),
            ("active", json!(false)),
            ("server", json!(false)),
            ("state", json!({ "bar": MINUTE })),
            ("state", json!({ "bars": { "bybit-perp:BTCUSDT": MINUTE } })),
        ] {
            let mut changed = holding("o", [with(alert(1, false), key, value)]);
            let before = changed.alerts.clone();
            assert_eq!(commit_fire(&mut changed, &fire, 130_000), Err(()), "{key}");
            assert_eq!(changed.alerts, before);
            assert!(changed.alert_log.is_empty());
        }
        assert_eq!(commit_fire(&mut StoreData::new(), &fire, 130_000), Err(()), "deleted");
    }

    #[test]
    fn a_bar_that_closed_before_the_alert_was_made_is_not_told() {
        let mut s = holding("o", [with(alert(1, false), "createdAt", json!(5 * MINUTE + 1))]);
        assert_eq!(cycle(&mut s, &btc(), &[bar(4 * MINUTE, 101.0, None)], 5 * MINUTE + 100), 0);
        assert_eq!(cycle(&mut s, &btc(), &[bar(5 * MINUTE, 101.0, None)], 6 * MINUTE + 3_000), 1);
    }

    #[test]
    fn a_delta_row_does_not_fire_on_bars_with_no_taker_volume() {
        let delta = row("volumedelta:0/histogram", "greater", "0");
        let ruled = |any: bool, rows: Vec<Value>| muara_rules_wasm::read_rule(&json!({ "v": 1, "any": any, "rows": rows }).to_string()).unwrap();
        // Closing at its high, the bar would be estimated as all buying.
        let estimated = [Candle { close: 101.0, high: 101.0, ..bar(0, 100.0, None) }];
        let known = [bar(0, 100.0, Some(8.0))];
        let alone = ruled(false, vec![delta.clone()]);
        assert!(reads_flow(&alone));
        assert!(!fires_now(&alone, &estimated));
        assert!(fires_now(&alone, &known));
        assert!(!fires_now(&alone, &[bar(0, 100.0, Some(2.0))]), "more sold than bought");
        // The rows beside it are weighed as ever.
        let over = row("close", "greater", "1");
        assert!(fires_now(&ruled(true, vec![delta.clone(), over.clone()]), &estimated));
        assert!(!fires_now(&ruled(false, vec![delta, over.clone()]), &estimated));
        assert!(!reads_flow(&ruled(false, vec![over])));
    }

    #[test]
    fn only_rule_alerts_on_a_readable_timeframe_are_planned() {
        let price = json!({ "id": 2, "server": true, "active": true, "market": "bybit-perp:BTCUSDT", "condition": "crossing_up", "price": 1.0 });
        let folded = with(alert(3, false), "timeframe", json!("2d"));
        let script = with(alert(4, false), "kind", json!("script"));
        let s = holding("o", [alert(1, false), price, folded, script]);
        let (mut plans, mut odd) = (BTreeMap::new(), BTreeSet::new());
        sync(&mut plans, &mut odd, &s, Duration::from_secs(1), 7);
        assert_eq!(plans.keys().collect::<Vec<_>>(), [&btc()]);
        assert_eq!(plans[&btc()].watched.iter().map(|w| w.id).collect::<Vec<_>>(), [1]);
        assert_eq!(plans[&btc()].due, 7, "a new feed is read at once");
        assert_eq!(odd.len(), 1);
        // An alert moved to another timeframe is not weighed on the old one's bars.
        let moved = holding("o", [with(alert(1, false), "timeframe", json!("5m"))]);
        assert!(asked(&moved, &btc(), &plans[&btc()].watched).is_empty());
        sync(&mut plans, &mut odd, &StoreData::new(), Duration::from_secs(1), 8);
        assert!(plans.is_empty());
    }

    // ---- against a stand-in for the exchanges ----

    #[derive(Clone)]
    struct Exchange {
        hits: Arc<AtomicUsize>,
        /// Answer this many reads with a failure first.
        fail: usize,
    }

    /// One-minute bars up to the one forming now; the newest closed one is at 101, the rest at 99.
    fn mock_bars(asked: &HashMap<String, String>, end_key: &str) -> Vec<(i64, f64)> {
        let forming = Interval::M1.align(now_ms());
        let end = asked.get(end_key).and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
        let limit: usize = asked["limit"].parse().unwrap();
        (0..1500)
            .map(|i| (forming - i * MINUTE, if i == 1 { 101.0 } else { 99.0 }))
            .filter(|(open, _)| *open <= end)
            .take(limit)
            .collect()
    }

    async fn bybit_klines(State(exchange): State<Exchange>, Query(asked): Query<HashMap<String, String>>) -> impl IntoResponse {
        assert_eq!((asked["category"].as_str(), asked["interval"].as_str()), ("linear", "1"));
        if exchange.hits.fetch_add(1, Ordering::SeqCst) < exchange.fail {
            return (StatusCode::INTERNAL_SERVER_ERROR, "no".to_string());
        }
        // Newest first, as Bybit sends them.
        let list: Vec<Value> = mock_bars(&asked, "end").into_iter().map(|(t, c)| json!([t.to_string(), "99", "102", "98", c.to_string(), "10", "990"])).collect();
        (StatusCode::OK, json!({ "retCode": 0, "retMsg": "OK", "result": { "list": list } }).to_string())
    }

    async fn binance_klines(Query(asked): Query<HashMap<String, String>>) -> String {
        let mut rows: Vec<Value> = mock_bars(&asked, "endTime").into_iter().map(|(t, c)| json!([t, "99", "102", "98", c.to_string(), "10", t + MINUTE - 1, "990", 5, "6", "594", "0"])).collect();
        rows.reverse();
        Value::from(rows).to_string()
    }

    async fn exchange(fail: usize) -> (String, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/v5/market/kline", get(bybit_klines))
            .route("/fapi/v1/klines", get(binance_klines))
            .with_state(Exchange { hits: Arc::clone(&hits), fail });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, hits)
    }

    #[tokio::test]
    async fn a_thousand_closed_bars_are_read_from_either_exchange() {
        let (url, hits) = exchange(0).await;
        let http = reqwest::Client::new();
        for venue in [Venue::BybitPerp, Venue::BinancePerp] {
            let before = now_ms();
            let bars = read_bars(&http, Some(&url), venue, "BTCUSDT", Interval::M1).await.unwrap();
            assert_eq!(bars.len(), EVAL_BARS, "{}", venue.id());
            assert!(bars.windows(2).all(|w| w[1].open_time - w[0].open_time == MINUTE), "oldest first, each once");
            let newest = bars.last().unwrap();
            assert!(newest.open_time + MINUTE <= now_ms() && newest.open_time >= newest_closed(Interval::M1, before), "the forming bar is dropped");
            let taker = (venue == Venue::BinancePerp).then_some(6.0);
            assert_eq!((newest.taker_buy, newest.quote_volume), (taker, Some(990.0)));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2, "Bybit: the thousand, then the one the forming bar pushed out");
    }

    #[tokio::test]
    async fn a_failed_read_is_tried_again_and_one_cycle_makes_one_log_row() {
        let dir = crate::open_door_tests::scratch("rule-watch");
        let (url, hits) = exchange(2).await;
        let store = Arc::new(Mutex::new(holding("o", [alert(1, false)])));
        let file = Arc::new(StoreFile::new(dir.join("muara-store.json")));
        let timings = Timings {
            resync: Duration::from_millis(30),
            backoff_initial: Duration::from_millis(30),
            backoff_max: Duration::from_millis(100),
            pace: Duration::from_millis(1),
            rest: Some(url),
        };
        let watcher = spawn(Arc::clone(&store), Arc::clone(&file), reqwest::Client::new(), timings);
        for _ in 0..500 {
            if !store.lock().await.alert_log.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let after = hits.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(hits.load(Ordering::SeqCst), after, "with its only alert stopped there is nothing to read");
        watcher.stop().await;

        let s = store.lock().await;
        assert_eq!(s.alert_log["o"].len(), 1);
        assert_eq!(s.alert_log["o"][0]["value"], json!(101.0));
        assert_eq!(s.alerts["o"][0]["active"], json!(false));
        assert!(s.alerts["o"][0]["state"]["bars"]["bybit-perp:BTCUSDT"].is_i64());
        assert!(after >= 4, "two failures, then the bars and the older one: {after}");
        drop(s);
        file.flush(&store).await.unwrap();
        assert_eq!(crate::store::load_store(&dir.join("muara-store.json")).unwrap().alert_log["o"].len(), 1, "written to the file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
