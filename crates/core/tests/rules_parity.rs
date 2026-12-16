//! Parity: the reference's own code run beside ours on the same data. Upstream's
//! rules, crosses and price conditions are vendored under fixtures/; the page's
//! `fires` is there as the table it answered.

#[allow(dead_code)]
#[path = "fixtures/upstream_cross.rs"]
mod upstream_cross;
#[allow(dead_code)]
#[path = "fixtures/upstream_price.rs"]
mod upstream_price;
#[allow(dead_code)]
#[path = "fixtures/upstream_rules.rs"]
mod upstream_rules;

// What upstream's rules name under `crate::`.
mod format {
    pub use muara_core::format::{parse_number, plain};
}
mod sort {
    pub use muara_core::sort::insertion_sort_by;
}
mod studies {
    pub use muara_core::studies::{compute_study_with, parse_studies, ComputedStudy, StudyInputs, StudyKind, StudySpec};
}
mod indicators {
    pub use crate::upstream_cross::{cross_over, cross_under};
    pub use muara_core::indicators::{pivot_highs, pivot_lows, sma, Pivot, Series};
}
use muara_core::rules::price::{PriceCondition, REARM};
use muara_core::rules::Rule;
use muara_core::studies::{compute_study, parse_studies, StudyInputs};
use muara_core::Candle;
use std::collections::BTreeMap;

/// Hourly bars on a half-point grid, so prices touch and stand flat, with
/// volume spikes and buyers or turnover missing here and there.
fn market(n: usize) -> Vec<Candle> {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let mut close = 100.0;
    (0..n)
        .map(|i| {
            let open = close;
            let drift = if (i / 90) % 2 == 0 { 1 } else { -1 };
            close = f64::max(20.0, open + (next(9) as f64 - 4.0 + f64::from(drift) * 0.4).round() * 0.5);
            let flat = (400..406).contains(&i);
            if flat {
                close = open;
            }
            let volume = (5 + next(20) + if next(30) == 0 { 80 } else { 0 }) as f64;
            let wick = if flat { 0.0 } else { next(4) as f64 * 0.5 };
            Candle {
                open_time: i as i64 * 3_600_000,
                open,
                high: open.max(close) + wick,
                low: open.min(close) - wick,
                close,
                volume,
                quote_volume: (i % 3 == 0).then_some(volume * open),
                taker_buy: (i % 11 != 0).then_some((volume * next(11) as f64 / 10.0).round()),
            }
        })
        .collect()
}

const STUDIES: &str = "ema,sma:9,bb,keltner,ichimoku,rsi,stochrsi,macd,atr,volumedelta,volumedelta:1,cvd,cvd:2:0:5,vwap,vwap:0:1:2";

/// Both engines read `text`, write and name it alike, and fire on the same bars.
/// Ours' firings are answered, counted by operator.
fn same(text: &str, candles: &[Candle], tally: &mut BTreeMap<String, usize>) {
    let ours = Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let theirs = upstream_rules::Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {} {}", e.what, e.token));
    assert_eq!(ours.to_text(), theirs.to_text(), "{text}");
    assert_eq!(ours.describe(), theirs.describe(), "{text}");
    let studies = ours.compute(candles, &StudyInputs::default());
    let got = ours.evaluate(candles, &studies).unwrap();
    let want = theirs.evaluate(candles, &theirs.compute(candles, &StudyInputs::default())).unwrap();
    assert_eq!(got, want, "{text}");
    if ours.rows.len() == 1 {
        let op = text.split_whitespace().nth(1).unwrap().split(':').next().unwrap();
        *tally.entry(op.to_string()).or_default() += got.iter().filter(|b| **b).count();
    }
}

/// `market`'s bars with no buyers missing.
fn with_every_buyer(candles: &[Candle]) -> Vec<Candle> {
    candles.iter().map(|c| Candle { taker_buy: c.taker_buy.or(Some((c.volume * 0.7).round())), ..*c }).collect()
}

/// Where ours differs from upstream on purpose. The owner's decision: a rule
/// weighs delta only from real buy and sell figures. Upstream weighs a delta
/// estimated from the bar's shape where the buyers are not reported; ours holds
/// no value there, so it is blind and does not fire. Answers whether the two
/// came to different firings.
fn weighs_no_estimate(text: &str, candles: &[Candle]) -> bool {
    let ours = Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let studies = ours.compute(candles, &StudyInputs::default());
    assert!(candles.last().is_some_and(|c| c.taker_buy.is_none()), "the newest bar is one without its buyers");
    assert!(!ours.blind(candles, &studies).is_empty(), "{text} is not reported blind");
    let got = ours.evaluate(candles, &studies).unwrap();
    assert!(candles.iter().zip(&got).all(|(c, fired)| c.taker_buy.is_some() || !fired), "{text} fired on an estimate");
    let theirs = upstream_rules::Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {} {}", e.what, e.token));
    got != theirs.evaluate(candles, &theirs.compute(candles, &StudyInputs::default())).unwrap()
}

#[test]
fn every_operator_fires_as_upstream_fires_it() {
    // Some bars have no buyers. The delta and CVD lines are compared on the
    // same bars with none missing, and on these by `weighs_no_estimate`.
    let gapped = market(1200);
    let whole = with_every_buyer(&gapped);
    // Every line a rule may read, with levels taken from the line's own spread.
    let mut lines: Vec<(String, bool, [f64; 3])> = Vec::new();
    let candles = &gapped;
    let reads_delta = |source: &str| source.starts_with("volumedelta") || source.starts_with("cvd");
    let spread = |values: Vec<f64>| {
        let mut v = values;
        v.sort_by(f64::total_cmp);
        [v[v.len() / 4], v[v.len() / 2], v[v.len() * 3 / 4]].map(|x| (x * 100.0).round() / 100.0)
    };
    for (name, of) in [("open", 0), ("high", 1), ("low", 2), ("close", 3), ("volume", 4), ("quote", 5)] {
        let values = candles.iter().map(|c| [c.open, c.high, c.low, c.close, c.volume, c.quote_volume.unwrap_or(c.volume * c.close)][of]).collect();
        lines.push((name.to_string(), false, spread(values)));
    }
    for spec in parse_studies(STUDIES, 32) {
        let bars = if reads_delta(&spec.id()) { &whole } else { candles };
        for line in compute_study(&spec, bars).lines {
            if line.key != "lagging" {
                lines.push((format!("{}/{}", spec.id(), line.key), true, spread(line.values.into_iter().flatten().collect())));
            }
        }
    }
    assert_eq!(lines.len(), 44, "every readable line, and the six bar fields");

    let mut tally = BTreeMap::new();
    let mut rules = 0;
    let (mut delta_rules, mut unlike) = (0, 0);
    for (source, is_line, [low, mid, high]) in &lines {
        let mut texts = Vec::new();
        for op in ["crossing", "crossing_up", "crossing_down", "greater", "less"] {
            for target in [mid.to_string(), "ema:20/ema".into(), "1.2x10".into()] {
                texts.push(format!("{source} {op} {target}"));
            }
        }
        for op in ["entering", "exiting"] {
            texts.push(format!("{source} {op} {low}..{high}"));
            texts.push(format!("{source} {op} bb:20:2/upper..bb:20:2/lower"));
        }
        for text in ["moving_up:5 0.5", "moving_down:5 0.5", "rising 2", "falling 2"] {
            texts.push(format!("{source} {text}"));
        }
        if *is_line {
            for op in ["bull_div", "bear_div", "hidden_bull_div", "hidden_bear_div"] {
                texts.push(format!("{source} {op} 3:3:60"));
            }
        }
        for text in texts {
            if reads_delta(source) {
                same(&text, &whole, &mut tally);
                unlike += usize::from(weighs_no_estimate(&text, candles));
                delta_rules += 1;
            } else {
                same(&text, candles, &mut tally);
            }
            rules += 1;
        }
    }
    for text in [
        "rsi:14/rsi less 40 & volume greater 1.5x20",
        "rsi:14/rsi greater 70 | rsi:14/rsi less 30",
        "ema:9/ema crossing_up ema:21/ema & close greater ema:200/ema & rsi/rsi greater 50 & macd/histogram rising 2",
    ] {
        same(text, candles, &mut tally);
        rules += 1;
    }
    assert_eq!(tally.len(), 15, "{tally:?}");
    assert!(tally.values().all(|n| *n > 0), "{tally:?}");
    assert_eq!((rules, delta_rules), (1167, 135), "five delta lines, 27 rules each");
    assert!(unlike > 0, "upstream fires on an estimate somewhere, and ours does not");
    println!("{rules} rules alike; {delta_rules} of them read delta or CVD, compared where every bar has its buyers (where some have none ours is blind, and {unlike} of those fire unlike upstream); firings by operator: {tally:?}");
}

/// Three flat bars round a smoothed line a hair apart: the cross lands where
/// upstream's own lands it.
#[test]
fn a_hair_between_two_lines_crosses_as_upstream() {
    let candles = market(3);
    let k = 99.944_984_091_595_12;
    let text = "stochrsi/k crossing_down stochrsi/d";
    let ours = Rule::parse(text).unwrap();
    let mut studies = ours.compute(&candles, &StudyInputs::default());
    for line in &mut studies[0].lines {
        line.values = if line.key == "k" { vec![Some(99.9), Some(k), Some(98.17)] } else { vec![Some(97.6), Some(k + 1e-13), Some(99.35)] };
    }
    let got = ours.evaluate(&candles, &studies).unwrap();
    assert_eq!(got, upstream_rules::Rule::parse(text).unwrap().evaluate(&candles, &studies).unwrap());
    assert_eq!(got, [false, false, true]);
}

#[test]
fn what_upstream_refuses_is_refused() {
    for text in ["", "rsi:14/rsi crossing", "price greater 3", "rsi:0/rsi less 30", "rsi:14/rsi exiting 30", "close moving_up 5", "close bull_div 5:5:60", "volume greater 0x20", "moon/x greater 1", "oi/close greater 1", "close greater 1 & close less 2 | close less 3"] {
        assert!(upstream_rules::Rule::parse(text).is_err() && Rule::parse(text).is_err(), "{text:?}");
    }
    // Ours alone refuses these: upstream names what it cannot read, we name what we can.
    for text in ["funding/funding greater 0", "keylevels/x greater 1", "ichimoku/lagging greater 1", "vwap:0:1:0:0:0:-1/vwap greater 1"] {
        assert!(upstream_rules::Rule::parse(text).is_ok() && Rule::parse(text).is_err(), "{text:?}");
    }
}

#[test]
fn price_conditions_answer_as_upstream_and_the_page() {
    assert_eq!(REARM, upstream_price::REARM);
    let prices = [98.0, 99.8, 99.999, 100.0, 100.001, 100.2, 102.0];
    for name in ["crossing", "crossing_up", "crossing_down", "greater", "less"] {
        let ours = PriceCondition::parse(name).unwrap();
        for level in [100.0, 0.00012, 50_000.0] {
            let scale = level / 100.0;
            for cur in prices.map(|p| p * scale) {
                assert_eq!(ours.rearms(level, cur), upstream_price::rearms(name, level, cur), "{name} {level} {cur}");
                for prev in prices.map(|p| Some(p * scale)).into_iter().chain([None]) {
                    assert_eq!(ours.fires(level, prev, cur), upstream_price::fires(name, level, prev, cur), "{name} {level} {prev:?} {cur}");
                }
            }
        }
    }
    let mut rows = 0;
    for row in include_str!("fixtures/page_fires.txt").lines().filter(|l| !l.starts_with('#')) {
        let mut parts = row.split_whitespace();
        let condition = PriceCondition::parse(parts.next().unwrap()).unwrap();
        let prev = parts.next().unwrap().parse::<f64>().ok();
        let got: String = prices.iter().map(|&cur| if condition.fires(100.0, prev, cur) { '1' } else { '0' }).collect();
        assert_eq!(got, parts.next().unwrap(), "{row}");
        rows += 1;
    }
    assert_eq!(rows, 40);
}
