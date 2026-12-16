//! Alerts as JSON in and out, over `muara_core::rules`: what the browser calls
//! through wasm-bindgen and the local server calls natively, so both read and
//! weigh an alert alike.
//!
//! A module of its own rather than part of the chart engine: only a reader with
//! an alert needs it, and no chart waits for it.
//!
//! ```text
//! rule        {"v":1,"any":false,"rows":[{"source":"rsi:14/rsi","op":"crossing_down","target":"30"}],"timeframe":"15m"}
//! price alert {"v":1,"condition":"crossing_up","level":75000,"repeat":true}
//! price state {"last":74990.5,"armed":true,"firedAt":null,"done":false,"pending":"up"}     "" is a fresh one
//! ```
//!
//! `timeframe` (an exchange interval: `1m` … `1d`, `1w`, `1M`) is the one the
//! rule is to be read at; [`validate`] with it refuses a rule that can NEVER fire
//! there: a line that holds too little in [`EVAL_BARS`] bars even where they start
//! on a turn of its period (a daily VWAP on daily bars, an EMA of 1000 to cross).
//! A rule that is silent only where the bars open inside a period (a monthly VWAP
//! on 15 minute bars: the first month is cut short) is taken, and the answer says
//! `"partial":true`, `"reason"` and `"partialRows":[{"row","line","period","reason"}]`
//! (all three left out when not partial). Without a `timeframe` only what needs
//! none is checked. `pending` is a cross held back
//! by the 60 s gap between firings, `"up"` or `"down"`; left out when none.
//!
//! Fields not known are ignored; a `v` not known is refused. Every answer is
//! `{"ok":true,…}` or `{"ok":false,"error":{"what":…,"token":…}}`.
//!
//! Bars are a flat array of [`COLUMNS`] columns of `n` numbers each, oldest
//! first and CLOSED bars only: open time (ms), open, high, low, close, volume,
//! taker buys, turnover. The last two are -1 (or NaN) where not known. Give the
//! same [`EVAL_BARS`] bars on every side, so both weigh the same lines: more are
//! cut to the newest [`EVAL_BARS`] here too.
//!
//! [`evaluate`] and [`preview`] say whether the rule could be judged on the bars
//! they were given: `"judgeable":false` and `"blind":[{"row":…,"line":…}]` when a
//! line it reads holds no value over them, so it cannot fire however long it waits.

use muara_core::rules::catalog::{self, Input, RunningTotal};
use muara_core::rules::price::{Cross, PriceAlert, PriceCondition, PriceState};
use muara_core::rules::{Row, Rule, RuleError, EVAL_BARS};
use muara_core::studies::StudyInputs;
use muara_core::timeframe::Interval;
use muara_core::Candle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

/// The version of the JSON read and written here.
pub const VERSION: u32 = 1;
/// Columns of the flat bar array.
pub const COLUMNS: usize = 8;

/// Why something was not read: what is wrong, and the part it is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub what: String,
    pub token: String,
}

impl Refusal {
    fn new(what: &str, token: impl ToString) -> Self {
        Self { what: what.to_string(), token: token.to_string() }
    }
}

impl From<RuleError> for Refusal {
    fn from(e: RuleError) -> Self {
        Self::new(e.what, e.token)
    }
}

#[derive(Deserialize, Serialize)]
struct RuleJson {
    v: u32,
    #[serde(default)]
    any: bool,
    rows: Vec<RowJson>,
    /// The interval the rule is to be read at, if said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeframe: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct RowJson {
    source: String,
    op: String,
    target: String,
}

#[derive(Deserialize)]
struct PriceJson {
    v: u32,
    condition: String,
    level: f64,
    #[serde(default)]
    repeat: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct StateJson {
    last: Option<f64>,
    armed: bool,
    fired_at: Option<i64>,
    done: bool,
    /// `"up"` or `"down"`: a cross the gap held back. Not written when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
}

impl Default for StateJson {
    fn default() -> Self {
        PriceState::default().into()
    }
}

impl From<PriceState> for StateJson {
    fn from(s: PriceState) -> Self {
        Self { last: s.last, armed: s.armed, fired_at: s.fired_at, done: s.done, pending: s.pending.map(|c| c.as_str().to_string()) }
    }
}

impl From<StateJson> for PriceState {
    fn from(s: StateJson) -> Self {
        // What is not "up" or "down" is not a cross held, so it is let go.
        Self { last: s.last, armed: s.armed, fired_at: s.fired_at, done: s.done, pending: s.pending.as_deref().and_then(Cross::parse) }
    }
}

fn version(v: u32) -> Result<(), Refusal> {
    if v == VERSION { Ok(()) } else { Err(Refusal::new("a version this engine does not read", v)) }
}

/// A rule off its JSON, and the interval it is to be read at if it says.
pub fn read_rule_at(text: &str) -> Result<(Rule, Option<Interval>), Refusal> {
    let j: RuleJson = serde_json::from_str(text).map_err(|e| Refusal::new("not a rule", e))?;
    version(j.v)?;
    let timeframe = j.timeframe.as_deref().map(|t| Interval::parse(t).ok_or_else(|| Refusal::new("not a timeframe an alert reads", t))).transpose()?;
    let rows: Vec<[&str; 3]> = j.rows.iter().map(|r| [r.source.as_str(), r.op.as_str(), r.target.as_str()]).collect();
    Ok((Rule::from_rows(&rows, j.any)?, timeframe))
}

/// A rule off its JSON.
pub fn read_rule(text: &str) -> Result<Rule, Refusal> {
    read_rule_at(text).map(|(rule, _)| rule)
}

/// A price alert off its JSON.
pub fn read_price_alert(text: &str) -> Result<PriceAlert, Refusal> {
    let j: PriceJson = serde_json::from_str(text).map_err(|e| Refusal::new("not a price alert", e))?;
    version(j.v)?;
    let condition = PriceCondition::parse(&j.condition).ok_or_else(|| Refusal::new("not a price condition", &j.condition))?;
    if !(j.level.is_finite() && j.level > 0.0) {
        return Err(Refusal::new("a price is above 0", j.level));
    }
    Ok(PriceAlert { condition, level: j.level, repeat: j.repeat })
}

/// A price alert's state off what was kept of it; empty is a fresh one.
pub fn read_price_state(text: &str) -> Result<PriceState, Refusal> {
    if text.trim().is_empty() {
        return Ok(PriceState::default());
    }
    serde_json::from_str::<StateJson>(text).map(PriceState::from).map_err(|e| Refusal::new("not a price alert's state", e))
}

/// The state as it is kept.
pub fn write_price_state(state: PriceState) -> String {
    json!(StateJson::from(state)).to_string()
}

/// Bars off the flat array.
pub fn bars_of(columns: &[f64]) -> Result<Vec<Candle>, Refusal> {
    if !columns.len().is_multiple_of(COLUMNS) {
        return Err(Refusal::new("bars are eight columns of one length", columns.len()));
    }
    let n = columns.len() / COLUMNS;
    let col = |k: usize, i: usize| columns[k * n + i];
    let known = |v: f64| (v >= 0.0).then_some(v);
    let bars: Vec<Candle> = (0..n)
        .map(|i| Candle { open_time: col(0, i) as i64, open: col(1, i), high: col(2, i), low: col(3, i), close: col(4, i), volume: col(5, i), taker_buy: known(col(6, i)), quote_volume: known(col(7, i)) })
        .collect();
    if let Some(w) = bars.windows(2).find(|w| w[1].open_time <= w[0].open_time) {
        return Err(Refusal::new("bars are oldest first, each once", w[1].open_time));
    }
    Ok(bars)
}

/// What a rule weighed over some bars came to.
struct Weighed {
    rule: Rule,
    /// The bars weighed: the newest [`EVAL_BARS`] of those given.
    bars: Vec<Candle>,
    /// Open times of the bars it fires on.
    fired: Vec<i64>,
    /// `(row, line)` for each line it reads that holds no value over them.
    blind: Vec<(String, String)>,
}

impl Weighed {
    /// `"judgeable"` and `"blind"`: whether every line it reads held a value.
    fn judged(&self) -> Value {
        let blind: Vec<Value> = self.blind.iter().map(|(row, line)| json!({ "row": row, "line": line })).collect();
        json!({ "judgeable": blind.is_empty(), "blind": blind })
    }
}

fn weigh(rule: &str, columns: &[f64]) -> Result<Weighed, Refusal> {
    let rule = read_rule(rule)?;
    let mut bars = bars_of(columns)?;
    // As the server and the page both do: the newest bars of a window, not all of a long one.
    bars.drain(..bars.len().saturating_sub(EVAL_BARS));
    let studies = rule.compute(&bars, &StudyInputs::default());
    let fired = rule.evaluate(&bars, &studies)?.into_iter().zip(&bars).filter(|(f, _)| *f).map(|(_, c)| c.open_time).collect();
    let blind = rule.blind(&bars, &studies);
    Ok(Weighed { rule, bars, fired, blind })
}

fn answer(result: Result<Value, Refusal>) -> String {
    match result {
        Ok(mut v) => {
            v["ok"] = Value::Bool(true);
            v.to_string()
        }
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// Whether a rule reads and makes a good alert: then its key (equal rules have
/// one), its title and the rule written the one way, which reads again as itself.
///
/// Refused besides what does not read: a total with no reset (CVD) weighed against a
/// level, an average, a channel or a percent; and, when the rule says the `timeframe`
/// it is read at, a line that holds no value in [`EVAL_BARS`] bars of it.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn validate(rule: &str) -> String {
    answer(read_rule_at(rule).and_then(|(r, timeframe)| {
        let partial = r.alert_check(timeframe)?;
        let rows = r.rows.iter().map(|row| {
            let [source, op, target] = row.tokens();
            RowJson { source, op, target }
        });
        let timeframe = timeframe.map(|t| t.as_str().to_string());
        let mut out = json!({ "key": r.to_text(), "title": r.describe(), "rule": RuleJson { v: VERSION, any: r.any, rows: rows.collect(), timeframe } });
        // Only said when true, so an answer without it reads as before.
        if let Some(first) = partial.first() {
            out["partial"] = Value::Bool(true);
            out["reason"] = Value::String(first.reason());
            out["partialRows"] = partial.iter().map(|p| json!({ "row": p.row, "line": p.line, "period": p.period, "reason": p.reason() })).collect();
        }
        Ok(out)
    }))
}

/// A rule in words: its title, and each row in the order given. Only read, not
/// judged as an alert ([`validate`] does that).
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn describe_rule(rule: &str) -> String {
    answer(read_rule(rule).map(|r| json!({ "title": r.describe(), "rows": r.rows.iter().map(Row::describe).collect::<Vec<_>>() })))
}

/// A figure of the catalogue: whole ones written without a point.
fn figure(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() <= 1e15 { json!(v as i64) } else { json!(v) }
}

fn inputs(list: &[Input]) -> Vec<Value> {
    list.iter()
        .map(|i| {
            let mut out = json!({ "name": i.name, "label": i.label, "default": figure(i.default), "min": figure(i.min), "max": figure(i.max), "step": figure(i.step) });
            if !i.options.is_empty() {
                out["options"] = i.options.iter().map(|(value, label)| json!({ "value": value, "label": label })).collect();
            }
            out
        })
        .collect()
}

/// What a row can be made of ([`muara_core::rules::catalog`]): the `sources`
/// with their inputs and token templates, the `ops` with the forms their third
/// word takes. A `{name}` in a `token` is where the input of that name goes.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn rule_catalog() -> String {
    let sources: Vec<Value> = catalog::sources()
        .iter()
        .map(|s| {
            let mut out = json!({ "id": s.id, "label": s.label, "group": s.group, "token": s.token, "params": inputs(&s.inputs) });
            match s.running_total {
                RunningTotal::No => {}
                RunningTotal::Always => out["runningTotal"] = Value::Bool(true),
                RunningTotal::When(name, value) => out["runningTotalWhen"] = json!({ name: figure(value) }),
            }
            out
        })
        .collect();
    let ops: Vec<Value> = catalog::conditions()
        .iter()
        .map(|c| {
            let targets: Vec<Value> = c.targets.iter().map(|t| json!({ "kind": t.kind, "token": t.token, "params": inputs(&t.inputs) })).collect();
            json!({ "id": c.id, "label": c.label, "token": c.token, "params": inputs(&c.inputs), "needsTarget": c.needs_target, "needsStudy": c.needs_study, "targets": targets })
        })
        .collect();
    json!({ "v": VERSION, "sources": sources, "ops": ops, "targets": "number or any source" }).to_string()
}

/// Whether the rule fires on the newest of the bars (`fired`), with that bar's
/// open time and close. Telling a bar once is the caller's. Of more than
/// [`EVAL_BARS`] bars the newest are weighed (`bars` says how many); `judgeable` is
/// false, with the `blind` rows, when a line it reads holds no value over them.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn evaluate(rule: &str, bars: &[f64]) -> String {
    answer(weigh(rule, bars).map(|w| {
        let newest = w.bars.last();
        let mut out = json!({
            "key": w.rule.to_text(),
            "title": w.rule.describe(),
            "bars": w.bars.len(),
            "fired": newest.is_some_and(|c| w.fired.last() == Some(&c.open_time)),
            "time": newest.map(|c| c.open_time),
            "close": newest.map(|c| c.close),
        });
        out.as_object_mut().expect("an object").extend(w.judged().as_object().expect("an object").clone());
        out
    }))
}

/// The look back: the open times of every bar of these the rule would have fired on
/// (the newest [`EVAL_BARS`] of them, as [`evaluate`]), and `judgeable` as it has it.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn preview(rule: &str, bars: &[f64]) -> String {
    answer(weigh(rule, bars).map(|w| {
        let mut out = json!({ "key": w.rule.to_text(), "title": w.rule.describe(), "bars": w.bars.len(), "from": w.bars.first().map(|c| c.open_time), "fired": w.fired });
        out.as_object_mut().expect("an object").extend(w.judged().as_object().expect("an object").clone());
        out
    }))
}

/// One price tick of a price alert: whether it `fired`, and the `state` to keep
/// for the next. `now` is epoch milliseconds.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn price_step(alert: &str, state: &str, price: f64, now: f64) -> String {
    answer(read_price_alert(alert).and_then(|alert| {
        let mut state = read_price_state(state)?;
        let fired = alert.step(&mut state, price, now as i64);
        Ok(json!({ "fired": fired, "state": StateJson::from(state) }))
    }))
}

/// Closed bars to give [`evaluate`] and [`preview`].
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn eval_bars() -> u32 {
    EVAL_BARS as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    /// Hourly bars with these closes, as the flat array.
    fn columns(closes: &[f64]) -> Vec<f64> {
        let mut f = Vec::new();
        for k in 0..COLUMNS {
            f.extend(closes.iter().enumerate().map(|(i, c)| match k {
                0 => 3_600_000.0 * i as f64,
                5 => 1.0,
                6 | 7 => -1.0,
                _ => *c,
            }));
        }
        f
    }

    const CROSS: &str = r#"{"v":1,"rows":[{"source":"close","op":"crossing_down","target":"10"}],"colour":"red"}"#;

    #[test]
    fn a_rule_is_read_and_written_the_one_way_unknown_fields_ignored() {
        let got = read(&validate(r#"{"v":1,"any":true,"name":"mine","rows":[{"source":"rsi/rsi","op":"crossing_down","target":"30.0","note":1},{"source":"volume","op":"greater","target":"2x20"}]}"#));
        assert_eq!((got["ok"].as_bool(), got["key"].as_str()), (Some(true), Some("rsi:14/rsi crossing_down 30 | volume greater 2x20")));
        assert_eq!(got["title"], "RSI 14 Crossing Down 30 or Volume Greater Than 2× average of 20");
        assert_eq!(got["rule"], json!({ "v": 1, "any": true, "rows": [{ "source": "rsi:14/rsi", "op": "crossing_down", "target": "30" }, { "source": "volume", "op": "greater", "target": "2x20" }] }));
        // What it writes reads back as itself.
        assert_eq!(read(&validate(&got["rule"].to_string()))["key"], got["key"]);
    }

    #[test]
    fn what_is_wrong_is_said() {
        let why = |text: &str| {
            let got = read(&validate(text));
            assert_eq!(got["ok"], false, "{text}");
            got["error"]["what"].as_str().unwrap().to_string()
        };
        assert_eq!(why("close greater 1"), "not a rule");
        assert_eq!(why(r#"{"rows":[]}"#), "not a rule");
        assert_eq!(why(r#"{"v":2,"rows":[]}"#), "a version this engine does not read");
        assert_eq!(why(r#"{"v":1,"rows":[]}"#), "a rule is 1 to 4 rows");
        assert_eq!(why(r#"{"v":1,"rows":[{"source":"funding/funding","op":"greater","target":"0"}]}"#), "a rule cannot read this study");
        assert_eq!(why(r#"{"v":1,"rows":[{"source":"madeup:3/x","op":"greater","target":"0"}]}"#), "not a study, or its inputs are out of range");
    }

    #[test]
    fn evaluate_reads_the_newest_bar_and_preview_every_one() {
        let bars = columns(&[11.0, 12.0, 9.0, 8.0, 11.0]);
        let back = read(&preview(CROSS, &bars));
        assert_eq!((back["fired"].clone(), back["bars"].as_u64(), back["from"].as_i64()), (json!([7_200_000]), Some(5), Some(0)));
        let now = read(&evaluate(CROSS, &bars));
        assert_eq!((now["fired"].as_bool(), now["time"].as_i64(), now["close"].as_f64()), (Some(false), Some(14_400_000), Some(11.0)));
        // The same bars up to the one it fired on.
        assert_eq!(read(&evaluate(CROSS, &columns(&[11.0, 12.0, 9.0])))["fired"], true);
        let none = read(&evaluate(CROSS, &[]));
        assert_eq!((none["ok"].as_bool(), none["fired"].as_bool(), none["time"].is_null()), (Some(true), Some(false), true));
    }

    #[test]
    fn bars_that_are_not_bars_are_refused() {
        assert_eq!(read(&evaluate(CROSS, &[1.0; 7]))["error"]["what"], "bars are eight columns of one length");
        let mut bars = columns(&[1.0, 2.0]);
        bars[1] = 0.0;
        assert_eq!(read(&preview(CROSS, &bars))["error"]["what"], "bars are oldest first, each once");
        let mut bars = columns(&[10.0, 20.0]);
        (bars[12], bars[14]) = (f64::NAN, 500.0);
        let read = bars_of(&bars).unwrap();
        assert_eq!((read[0].taker_buy, read[0].quote_volume, read[1].quote_volume), (None, Some(500.0), None));
    }

    #[test]
    fn a_price_alert_steps_from_the_state_it_wrote() {
        let alert = r#"{"v":1,"condition":"crossing_up","level":100,"repeat":true,"note":"x"}"#;
        let mut state = String::new();
        let mut tick = |price: f64, now: f64| {
            let got = read(&price_step(alert, &state, price, now));
            assert_eq!(got["ok"], true);
            state = got["state"].to_string();
            got["fired"].as_bool().unwrap()
        };
        assert!(!tick(99.0, 1_000.0));
        assert!(tick(101.0, 2_000.0), "fires");
        assert!(!tick(99.9, 3_000.0) && !tick(101.0, 100_000.0), "not back by 0.2%");
        assert!(!tick(99.0, 4_000.0) && !tick(101.0, 30_000.0), "back, but within 60 s");
        assert!(!tick(99.0, 61_000.0) && tick(101.0, 62_000.0), "after both");
        assert_eq!(read(&state), json!({ "last": 101.0, "armed": false, "firedAt": 62_000, "done": false }));
        assert_eq!(write_price_state(read_price_state(&state).unwrap()), state);
        assert_eq!(read_price_state("{}").unwrap(), PriceState::default());
        for bad in [r#"{"v":1,"condition":"above","level":1}"#, r#"{"v":1,"condition":"less","level":0}"#, r#"{"v":9,"condition":"less","level":1}"#] {
            assert_eq!(read(&price_step(bad, "", 1.0, 0.0))["ok"], false, "{bad}");
        }
        assert_eq!(read(&price_step(alert, "nonsense", 1.0, 0.0))["ok"], false);
    }

    /// Hourly bars on the 3rd of January 1970, with these closes, as the flat array.
    fn columns_from_the_third(closes: &[f64]) -> Vec<f64> {
        let mut f = columns(closes);
        let n = closes.len();
        for t in &mut f[..n] {
            *t += 2.0 * 86_400_000.0;
        }
        f
    }

    fn row(source: &str, op: &str, target: &str, timeframe: Option<&str>) -> String {
        json!({ "v": 1, "rows": [{ "source": source, "op": op, "target": target }], "timeframe": timeframe }).to_string()
    }

    // M1
    #[test]
    fn a_rule_is_refused_for_a_timeframe_it_can_never_fire_at_and_told_partial_where_it_is_silent_for_a_part() {
        let monthly = |tf| read(&validate(&row("close", "crossing_up", "vwap:2/vwap", tf)));
        // 1000 bars of 15m open inside a month: taken, but silent while the first is cut short.
        let got = monthly(Some("15m"));
        assert_eq!(got["ok"], true);
        assert_eq!(got["partial"], true);
        assert_eq!(got["reason"], "this line has no value for part of each month; the alert stays silent then");
        assert_eq!(got["partialRows"], json!([{ "row": "close crossing_up vwap:2:1:0:0/vwap", "line": "vwap:2:1:0:0/vwap", "period": "month", "reason": got["reason"] }]));
        // Whole where the window holds the month: no `partial` at all.
        let whole = monthly(Some("1h"));
        assert_eq!((whole["ok"].clone(), whole.get("partial"), whole.get("reason"), whole.get("partialRows")), (json!(true), None, None, None));
        // A month on monthly bars is never held.
        let never = monthly(Some("1M"));
        assert_eq!(never["ok"], false);
        assert_eq!(never["error"]["what"], "this VWAP anchor needs shorter bars than this timeframe");
        assert_eq!(never["error"]["token"], "close crossing_up vwap:2:1:0:0/vwap");
        // Without a timeframe, as before; with one it is written back, so it is checked the same again.
        let plain = monthly(None);
        assert_eq!((plain["ok"].clone(), plain["rule"].get("timeframe"), plain.get("partial")), (json!(true), None, None));
        let at = monthly(Some("15m"));
        assert_eq!(at["rule"]["timeframe"], "15m");
        let again = read(&validate(&at["rule"].to_string()));
        assert_eq!((again["key"].clone(), again["partial"].clone()), (at["key"].clone(), json!(true)));
        assert_eq!(read(&validate(&row("close", "crossing_up", "vwap:0/vwap", Some("1d"))))["ok"], false, "a session is no longer than the bar");
        assert_eq!(read(&validate(&row("close", "crossing_up", "vwap:0/vwap", Some("1m"))))["partial"], true);
        assert_eq!(read(&validate(&row("rsi/rsi", "less", "30", Some("1m"))))["ok"], true);
        let odd = read(&validate(&row("rsi/rsi", "less", "30", Some("7m"))));
        assert_eq!((odd["ok"].clone(), odd["error"]["what"].clone()), (json!(false), json!("not a timeframe an alert reads")));
        // A line with too few values for the row can never fire, at any timeframe.
        for tf in ["1m", "1h", "1d"] {
            let got = read(&validate(&row("close", "crossing_up", "ema:1000/ema", Some(tf))));
            assert_eq!((got["ok"].clone(), got["error"]["what"].clone()), (json!(false), json!("this line needs more history than an alert reads at this timeframe")), "{tf}");
            assert_eq!(read(&validate(&row("close", "crossing_up", "ema:999/ema", Some(tf))))["ok"], true, "{tf}");
        }
    }

    // F3
    #[test]
    fn a_rule_is_not_judgeable_while_the_newest_bars_lack_what_a_cross_needs() {
        // Five hourly bars: an EMA of 5 holds one value, a cross needs two.
        let rule = row("ema:5/ema", "crossing_up", "100", None);
        for got in [read(&evaluate(&rule, &columns(&[10.0; 5]))), read(&preview(&rule, &columns(&[10.0; 5])))] {
            assert_eq!(got["judgeable"], false);
            assert_eq!(got["blind"], json!([{ "row": "ema:5/ema crossing_up 100", "line": "ema:5/ema" }]));
        }
        assert_eq!(read(&evaluate(&rule, &columns(&[10.0; 6])))["judgeable"], true);
    }

    // F5
    #[test]
    fn minus_zero_and_zero_are_one_key() {
        let key = |t: &str| read(&validate(&row("close", "greater", t, None)))["key"].clone();
        assert_eq!(key("-0"), key("0"));
        assert_eq!(key("-0"), json!("close greater 0"));
    }

    // F4
    #[test]
    fn a_once_alert_does_not_fire_on_a_cross_held_by_an_every_time_state() {
        let alert = r#"{"v":1,"condition":"crossing_up","level":100,"repeat":false}"#;
        let carried = r#"{"last":null,"armed":true,"firedAt":0,"done":false,"pending":"up"}"#;
        let first = read(&price_step(alert, carried, 100.4, 61_000.0));
        assert_eq!((first["ok"].clone(), first["fired"].clone()), (json!(true), json!(false)));
        let second = read(&price_step(alert, &first["state"].to_string(), 100.5, 62_000.0));
        assert_eq!(second["fired"], false);
        assert_eq!(second["state"].get("pending"), None);
    }

    #[test]
    fn evaluate_and_preview_say_when_a_line_holds_nothing_over_the_bars() {
        // 1000 hourly bars from the 3rd of January: a year's VWAP holds nothing.
        let bars = columns_from_the_third(&(0..1000).map(|i| 10.0 + (i % 9) as f64).collect::<Vec<_>>());
        let blind_rule = row("close", "crossing_up", "vwap:3/vwap", None);
        let fine_rule = row("close", "crossing_up", "vwap:0/vwap", None);
        for got in [read(&evaluate(&blind_rule, &bars)), read(&preview(&blind_rule, &bars))] {
            assert_eq!(got["ok"], true);
            assert_eq!(got["judgeable"], false);
            assert_eq!(got["blind"], json!([{ "row": "close crossing_up vwap:3:1:0:0/vwap", "line": "vwap:3:1:0:0/vwap" }]));
        }
        for got in [read(&evaluate(&fine_rule, &bars)), read(&preview(&fine_rule, &bars))] {
            assert_eq!((got["judgeable"].clone(), got["blind"].clone()), (json!(true), json!([])));
        }
        let none = read(&evaluate(&blind_rule, &[]));
        assert_eq!((none["judgeable"].clone(), none["blind"].clone()), (json!(true), json!([])), "no bars: nothing blind");
        assert_eq!(read(&evaluate(CROSS, &columns(&[11.0, 12.0, 9.0])))["judgeable"], true);
    }

    // M2
    #[test]
    fn a_total_with_no_reset_is_refused_against_a_level_but_not_rising() {
        for (source, op, target) in [("cvd/cvd", "greater", "0"), ("cvd/cvd", "entering", "-5..5"), ("volumedelta:1/cvd", "less", "100"), ("cvd/cvd", "greater", "2x20")] {
            let got = read(&validate(&row(source, op, target, None)));
            assert_eq!(got["ok"], false, "{source} {op} {target}");
            assert!(got["error"]["what"].as_str().unwrap().contains("session or daily reset"), "{got}");
        }
        for (source, op, target) in [("cvd/cvd", "rising", "3"), ("cvd/cvd", "falling", "3"), ("cvd/cvd", "bull_div", "3:3:60"), ("cvd:1/cvd", "greater", "0"), ("cvd:0:0:5/cvd", "crossing_up", "cvd:0:0:5/ema")] {
            assert_eq!(read(&validate(&row(source, op, target, None)))["ok"], true, "{source} {op} {target}");
        }
    }

    // M3
    #[test]
    fn a_cross_inside_the_gap_is_held_in_the_state_and_told_after_it() {
        let alert = r#"{"v":1,"condition":"crossing_up","level":100,"repeat":true}"#;
        let state = std::cell::RefCell::new(String::new());
        let tick = |price: f64, now: f64| {
            let got = read(&price_step(alert, &state.borrow(), price, now));
            assert_eq!(got["ok"], true);
            *state.borrow_mut() = got["state"].to_string();
            got["fired"].as_bool().unwrap()
        };
        assert!(!tick(99.0, 0.0));
        assert!(tick(100.1, 1_000.0));
        assert!(!tick(99.7, 10_000.0));
        assert!(!tick(100.3, 20_000.0));
        assert_eq!(read(&state.borrow())["pending"], "up");
        assert!(tick(100.6, 61_000.0), "the review's trace: told after the gap");
        assert_eq!(read(&state.borrow()), json!({ "last": 100.6, "armed": false, "firedAt": 61_000, "done": false }), "none held: not written");

        // Held, then the price goes back: not told.
        let state = std::cell::RefCell::new(String::new());
        let tick = |price: f64, now: f64| {
            let got = read(&price_step(alert, &state.borrow(), price, now));
            *state.borrow_mut() = got["state"].to_string();
            got["fired"].as_bool().unwrap()
        };
        tick(99.0, 0.0);
        tick(100.1, 1_000.0);
        tick(99.7, 10_000.0);
        tick(100.3, 20_000.0);
        assert!(!tick(99.8, 50_000.0));
        assert_eq!(read(&state.borrow()).get("pending"), None);
        assert!(!tick(99.9, 61_000.0));

        // States kept before the field was there read as before; what it does not know is let go.
        assert_eq!(read_price_state(r#"{"last":1.0,"armed":true,"firedAt":null,"done":false}"#).unwrap().pending, None);
        assert_eq!(read_price_state(r#"{"pending":"down"}"#).unwrap().pending, Some(Cross::Down));
        assert_eq!(read_price_state(r#"{"pending":"sideways"}"#).unwrap().pending, None);
        assert_eq!(write_price_state(read_price_state(r#"{"pending":"up"}"#).unwrap()), r#"{"armed":true,"done":false,"firedAt":null,"last":null,"pending":"up"}"#);
    }

    // L1
    #[test]
    fn what_validate_writes_it_reads_again_and_what_cannot_be_written_back_is_refused() {
        let mut taken = 0;
        for target in ["1e14", "999999999999999", "123456789012345.67", "123456789012345.5", "0.000000000001", "1e-12", "0.1", "0", "-0.5", "1.5e3", "99999999.99999999"] {
            let got = read(&validate(&row("close", "greater", target, None)));
            assert_eq!(got["ok"], true, "{target}: {got}");
            let again = read(&validate(&got["rule"].to_string()));
            assert_eq!((again["ok"].clone(), again["key"].clone(), again["rule"].clone()), (json!(true), got["key"].clone(), got["rule"].clone()), "{target}");
            taken += 1;
        }
        for target in ["1e15", "1e20", "-1e15", "1e300", "1e-13", "0.0000000000001", "1e-300"] {
            assert_eq!(read(&validate(&row("close", "greater", target, None)))["ok"], false, "{target}");
        }
        for (op, target) in [("moving_up:5", "1e-9"), ("moving_up:5", "0.000000001"), ("moving_down:5", "99999999999999"), ("greater", "1e-9x20"), ("entering", "-1e14..1e14")] {
            let got = read(&validate(&row("close", op, target, None)));
            assert_eq!(got["ok"], true, "{op} {target}");
            assert_eq!(read(&validate(&got["rule"].to_string()))["rule"], got["rule"]);
        }
        for (op, target) in [("moving_up:5", "1e-10"), ("moving_up:5", "1e-300"), ("moving_up:5", "1e16"), ("greater", "1e-10x20"), ("greater", "1e-300x20"), ("entering", "0..1e15")] {
            assert_eq!(read(&validate(&row("close", op, target, None)))["ok"], false, "{op} {target}");
        }
        assert_eq!(taken, 11);
    }

    // L2
    #[test]
    fn more_bars_than_a_window_are_cut_to_its_newest() {
        let closes: Vec<f64> = (0..3000).map(|i| 50.0 + 30.0 * ((i as f64) / 7.0).sin() + ((i * 7) % 5) as f64).collect();
        let all = columns(&closes);
        let tail: Vec<f64> = (0..COLUMNS).flat_map(|k| all[k * 3000 + 2000..(k + 1) * 3000].to_vec()).collect();
        for rule in [r#"{"v":1,"rows":[{"source":"rsi:14/rsi","op":"crossing_down","target":"40"}]}"#, r#"{"v":1,"rows":[{"source":"close","op":"crossing_down","target":"50"}]}"#] {
            let (long, short) = (read(&evaluate(rule, &all)), read(&evaluate(rule, &tail)));
            assert_eq!((long["bars"].as_u64(), long["time"].as_i64()), (Some(EVAL_BARS as u64), Some(3_600_000 * 2999)));
            assert_eq!(long["fired"], short["fired"]);
            let (long, short) = (read(&preview(rule, &all)), read(&preview(rule, &tail)));
            assert_eq!((long["bars"].as_u64(), long["from"].as_i64()), (Some(1000), Some(3_600_000 * 2000)));
            assert_eq!(long, short);
            assert!(!short["fired"].as_array().unwrap().is_empty(), "the window fires: {rule}");
        }
        // What is cut is still read: bars out of order anywhere are refused.
        let mut bad = all.clone();
        bad[5] = 0.0;
        assert_eq!(read(&evaluate(CROSS, &bad))["ok"], false);
    }

    /// A template with each input's default in its place, as a form would fill it.
    fn filled(part: &Value) -> String {
        part["params"].as_array().unwrap().iter().fold(part["token"].as_str().unwrap().to_string(), |token, p| token.replace(&format!("{{{}}}", p["name"].as_str().unwrap()), &p["default"].to_string()))
    }

    fn assert_alert(source: &str, op: &str, target: &str) {
        let got = read(&validate(&row(source, op, target, Some("1h"))));
        assert_eq!(got["ok"], true, "{source} {op} {target}: {got}");
    }

    #[test]
    fn every_catalogued_source_makes_an_alert_with_its_defaults() {
        let catalog = read(&rule_catalog());
        assert_eq!((catalog["v"].as_u64(), catalog["targets"].as_str()), (Some(1), Some("number or any source")));
        let sources = catalog["sources"].as_array().unwrap();
        let mut ids = Vec::new();
        for source in sources {
            let token = filled(source);
            assert!(!token.contains('{'), "{token}");
            if source["runningTotal"] == true {
                assert_alert(&token, "rising", "3");
                assert_eq!(read(&validate(&row(&token, "greater", "0", Some("1h"))))["ok"], false, "{token}");
            } else {
                assert_alert(&token, "greater", "0");
            }
            ids.push(source["id"].as_str().unwrap());
        }
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!((ids.len(), count), (32, 32), "each once");
        let cvd = sources.iter().find(|s| s["id"] == "cvd/ema").unwrap();
        assert_eq!((cvd["token"].as_str(), filled(cvd).as_str()), (Some("cvd:{reset}:0:{smooth}/ema"), "cvd:1:0:9/ema"));
        assert_eq!(cvd["runningTotalWhen"], json!({ "reset": 0 }));
    }

    #[test]
    fn every_catalogued_condition_parses_with_each_form_of_its_target() {
        let catalog = read(&rule_catalog());
        for op in catalog["ops"].as_array().unwrap() {
            assert_eq!(filled(op).split(':').next(), op["id"].as_str());
            for target in op["targets"].as_array().unwrap() {
                let word = if target["kind"] == "source" { "ema:21/ema".to_string() } else { filled(target) };
                assert_alert("rsi:14/rsi", &filled(op), &word);
            }
            // A study only where the catalogue says so.
            let target = &op["targets"][0];
            assert_eq!(read(&validate(&row("close", &filled(op), &filled(target), Some("1h"))))["ok"].as_bool(), Some(op["needsStudy"] == false), "{}", op["id"]);
        }
        assert_eq!(catalog["ops"].as_array().unwrap().len(), 15);
    }

    #[test]
    fn a_rule_is_told_in_words_row_by_row() {
        let got = read(&describe_rule(r#"{"v":1,"any":true,"rows":[{"source":"volume","op":"greater","target":"2x20"},{"source":"rsi/rsi","op":"crossing_down","target":"30"}]}"#));
        assert_eq!(got, json!({ "ok": true, "title": "Volume Greater Than 2× average of 20 or RSI 14 Crossing Down 30", "rows": ["Volume Greater Than 2× average of 20", "RSI 14 Crossing Down 30"] }));
        assert_eq!(read(&describe_rule("close greater 1"))["ok"], false);
    }
}
