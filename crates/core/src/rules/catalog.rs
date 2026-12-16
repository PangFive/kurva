//! What a rule row can read and compare, for a form that builds rows without
//! knowing the engine's words: the sources with their inputs, the conditions,
//! and the token templates they are put together with.
//!
//! A template holds `{name}` where the input of that name goes:
//! `rsi:{length}/rsi` with its default is `rsi:14/rsi`. A row is three words,
//! the source's, the condition's and one of the condition's [`Target`]s.

use super::{MAX_BARS, MAX_LEVEL, MAX_PIVOT, MIN_SHARE};
use crate::format::plain;
use crate::studies::{definition, VWAP_ANCHORS};

/// One input of a template.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub name: &'static str,
    pub label: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    /// `(value, label)` where the input is a choice rather than a quantity.
    pub options: Vec<(u32, &'static str)>,
}

/// Whether a source adds up from the first bar it is given with no reset. Such
/// a line is read only rising, falling, in divergence, or against another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RunningTotal {
    No,
    Always,
    /// Where the input of this name has this value.
    When(&'static str, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Stable and unique: a bar field, or `study/line`.
    pub id: String,
    pub label: &'static str,
    pub group: &'static str,
    pub token: String,
    pub inputs: Vec<Input>,
    pub running_total: RunningTotal,
}

/// A form the row's third word can take.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// `value`, `source` (another source's token), `average`, `channel` (each
    /// bound a number or a source's token), `percent`, `bars` or `pivots`.
    pub kind: &'static str,
    pub token: &'static str,
    pub inputs: Vec<Input>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub id: &'static str,
    pub label: &'static str,
    /// The condition's word: its id, with an input after a colon for a move.
    pub token: &'static str,
    pub inputs: Vec<Input>,
    /// Weighed against a number or another source; otherwise the third word is
    /// a setting of the condition.
    pub needs_target: bool,
    /// Read only off a study's line, not a bar field.
    pub needs_study: bool,
    pub targets: Vec<Target>,
}

fn input(name: &'static str, label: &'static str, default: f64, min: f64, max: f64, step: f64) -> Input {
    Input { name, label, default, min, max, step, options: Vec::new() }
}

fn study_label(name: &str) -> &'static str {
    match name {
        "length" => "Length",
        "mult" => "Multiplier",
        "atr" => "ATR length",
        "conversion" => "Conversion length",
        "base" => "Base length",
        "span" => "Span length",
        "shift" => "Shift",
        "rsi" => "RSI length",
        "stoch" => "Stochastic length",
        "k" => "%K smoothing",
        "d" => "%D smoothing",
        "fast" => "Fast length",
        "slow" => "Slow length",
        "signal" => "Signal length",
        "reset" => "Reset",
        "smooth" => "Average length",
        "anchor" => "Anchor",
        "band1" => "Band width",
        _ => "Input",
    }
}

/// An input of a study as its definition bounds it.
fn study_input(kind: &str, name: &str) -> Input {
    let p = definition(kind).and_then(|d| d.params.iter().find(|p| p.name == name)).expect("a catalogued input is its study's");
    let mut out = input(p.name, study_label(p.name), p.default, p.min, p.max, p.step);
    let anchors = VWAP_ANCHORS.iter().enumerate().map(|(i, a)| (i as u32, *a));
    match name {
        "anchor" => out.options = anchors.collect(),
        // A level is weighed against a total that resets, so that is what a new row starts with.
        "reset" => {
            out.default = 1.0;
            out.options = std::iter::once((0, "Never")).chain(anchors.map(|(i, a)| (i + 1, a))).collect();
        }
        // 0 draws no line at all, so a row that reads it needs more.
        "smooth" => (out.default, out.min) = (9.0, 1.0),
        "band1" => out.min = 0.1,
        _ => {}
    }
    out
}

/// A study's line: the inputs a form asks for, and those the line is only there with.
fn line(kind: &str, key: &str, label: &'static str, group: &'static str, asked: &[&str], fixed: &[(&str, f64)]) -> Source {
    let params = definition(kind).map_or(&[][..], |d| d.params);
    let written = params.iter().rposition(|p| asked.contains(&p.name) || fixed.iter().any(|(n, _)| *n == p.name)).map_or(0, |i| i + 1);
    let mut token = kind.to_string();
    for p in &params[..written] {
        token.push(':');
        if asked.contains(&p.name) {
            token += &format!("{{{}}}", p.name);
        } else {
            token += &plain(fixed.iter().find(|(n, _)| *n == p.name).map_or(p.default, |(_, v)| *v));
        }
    }
    Source { id: format!("{kind}/{key}"), label, group, token: format!("{token}/{key}"), inputs: asked.iter().map(|name| study_input(kind, name)).collect(), running_total: RunningTotal::No }
}

/// Every source a row can read, in the order a form lists them.
pub fn sources() -> Vec<Source> {
    let field = |id: &str, label, group| Source { id: id.to_string(), label, group, token: id.to_string(), inputs: Vec::new(), running_total: RunningTotal::No };
    let mut out = vec![
        field("close", "Close", "Price"),
        field("open", "Open", "Price"),
        field("high", "High", "Price"),
        field("low", "Low", "Price"),
        field("volume", "Volume", "Volume"),
        field("quote", "Quote volume", "Volume"),
    ];
    let mut study = |kind: &str, group, asked: &[&str], fixed: &[(&str, f64)], lines: &[(&str, &'static str)]| {
        out.extend(lines.iter().map(|(key, label)| line(kind, key, label, group, asked, fixed)));
    };
    study("ema", "Trend", &["length"], &[], &[("ema", "EMA")]);
    study("sma", "Trend", &["length"], &[], &[("sma", "SMA")]);
    study("vwap", "Trend", &["anchor"], &[], &[("vwap", "VWAP")]);
    study("vwap", "Trend", &["anchor", "band1"], &[], &[("upper1", "VWAP upper band"), ("lower1", "VWAP lower band")]);
    study("bb", "Trend", &["length", "mult"], &[], &[("upper", "Bollinger upper"), ("basis", "Bollinger basis"), ("lower", "Bollinger lower")]);
    study("keltner", "Trend", &["length", "mult", "atr"], &[], &[("upper", "Keltner upper"), ("basis", "Keltner basis"), ("lower", "Keltner lower")]);
    // The lagging line looks ahead of its bar, so no rule reads it.
    study("ichimoku", "Trend", &["conversion", "base", "span", "shift"], &[], &[("conversion", "Ichimoku conversion"), ("base", "Ichimoku base"), ("leadA", "Ichimoku lead A"), ("leadB", "Ichimoku lead B")]);
    study("rsi", "Momentum", &["length"], &[], &[("rsi", "RSI")]);
    study("stochrsi", "Momentum", &["rsi", "stoch", "k", "d"], &[], &[("k", "Stochastic RSI %K"), ("d", "Stochastic RSI %D")]);
    study("macd", "Momentum", &["fast", "slow", "signal"], &[], &[("macd", "MACD line"), ("signal", "MACD signal"), ("histogram", "MACD histogram")]);
    study("atr", "Volatility", &["length"], &[], &[("atr", "ATR")]);
    study("volumedelta", "Delta", &[], &[("view", 0.0)], &[("histogram", "Volume delta")]);
    study("volumedelta", "Delta", &[], &[("view", 1.0)], &[("cvd", "Volume delta, added up")]);
    study("cvd", "Delta", &["reset"], &[], &[("cvd", "CVD")]);
    study("cvd", "Delta", &["reset", "smooth"], &[], &[("ema", "CVD average")]);
    for source in &mut out {
        source.running_total = match source.id.as_str() {
            "volumedelta/cvd" => RunningTotal::Always,
            "cvd/cvd" | "cvd/ema" => RunningTotal::When("reset", 0.0),
            _ => RunningTotal::No,
        };
    }
    out
}

/// Every condition a row can weigh its source with.
pub fn conditions() -> Vec<Condition> {
    let bars = MAX_BARS as f64;
    let pivot = MAX_PIVOT as f64;
    let level = || {
        vec![
            Target { kind: "value", token: "{value}", inputs: vec![input("value", "Value", 0.0, -MAX_LEVEL, MAX_LEVEL, 0.01)] },
            Target { kind: "source", token: "{source}", inputs: Vec::new() },
            Target { kind: "average", token: "{times}x{length}", inputs: vec![input("times", "Times the average", 2.0, MIN_SHARE, MAX_LEVEL, 0.1), input("length", "Average of bars", 20.0, 1.0, bars, 1.0)] },
        ]
    };
    let channel = || vec![Target { kind: "channel", token: "{low}..{high}", inputs: vec![input("low", "Lower bound", 30.0, -MAX_LEVEL, MAX_LEVEL, 0.01), input("high", "Upper bound", 70.0, -MAX_LEVEL, MAX_LEVEL, 0.01)] }];
    let percent = || vec![Target { kind: "percent", token: "{percent}", inputs: vec![input("percent", "Percent", 1.0, MIN_SHARE, MAX_LEVEL, 0.1)] }];
    let rise = || vec![Target { kind: "bars", token: "{bars}", inputs: vec![input("bars", "Bars", 3.0, 1.0, bars, 1.0)] }];
    let pivots = || {
        vec![Target { kind: "pivots", token: "{left}:{right}:{span}", inputs: vec![input("left", "Pivot bars left", 5.0, 1.0, pivot, 1.0), input("right", "Pivot bars right", 5.0, 1.0, pivot, 1.0), input("span", "Most bars between pivots", 60.0, 1.0, bars, 1.0)] }]
    };
    let plain_one = |id: &'static str, label, needs_target, targets| Condition { id, label, token: id, inputs: Vec::new(), needs_target, needs_study: false, targets };
    let moved = |id, label, token| Condition { id, label, token, inputs: vec![input("bars", "Within bars", 12.0, 1.0, bars, 1.0)], needs_target: false, needs_study: false, targets: percent() };
    let divergence = |id, label| Condition { needs_study: true, ..plain_one(id, label, false, pivots()) };
    vec![
        plain_one("crossing", "Crossing", true, level()),
        plain_one("crossing_up", "Crossing up", true, level()),
        plain_one("crossing_down", "Crossing down", true, level()),
        plain_one("greater", "Greater than", true, level()),
        plain_one("less", "Less than", true, level()),
        plain_one("entering", "Entering channel", true, channel()),
        plain_one("exiting", "Exiting channel", true, channel()),
        moved("moving_up", "Moving up by percent", "moving_up:{bars}"),
        moved("moving_down", "Moving down by percent", "moving_down:{bars}"),
        plain_one("rising", "Rising", false, rise()),
        plain_one("falling", "Falling", false, rise()),
        divergence("bull_div", "Bullish divergence"),
        divergence("bear_div", "Bearish divergence"),
        divergence("hidden_bull_div", "Hidden bullish divergence"),
        divergence("hidden_bear_div", "Hidden bearish divergence"),
    ]
}
