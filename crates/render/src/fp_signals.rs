//! The footprint's signals, and the zones and lines under its cells, worked out
//! as the reference works them out: over the bars on screen and the sixty
//! before them, each bar's rows merged to the step shown and counted in the
//! unit shown, the candles' highs and lows read from the whole chart.
//!
//! - Absorption: the bottom or top quarter of the rows (one to three) took one
//!   side half again the other, busy against the bar's average row, and the bar
//!   closed away from them, past the zone.
//! - Exhaustion: a bar breaks the last ten bars' extreme on almost nothing at
//!   its outermost row.
//! - Bar divergence: a real body one way, the delta the other.
//! - Trapped traders: a bar in the last three broke the ten before it with delta
//!   behind it, and this one is the first to close back past its far side.
//! - Divergence: price makes a higher high (lower low) at a five-bar pivot
//!   while the cumulative delta, run from the window's first bar, makes a lower
//!   high (higher low), the two pivots at most forty bars apart.

use crate::color::Color;
use crate::footprint::{self, Bar, Config, Unit};
use crate::paint::{Align, Baseline, Frame, Rect};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Extras {
    pub signals: bool,
    pub naked_poc: bool,
    /// The signals drawn, by Kind::bit; the reference starts with all but bar divergence.
    pub kinds: u8,
}

/// Every signal but bar divergence, as the reference starts.
pub const DEFAULT_KINDS: u8 = 1 | 2 | 4 | 16;

/// The bars before the first on screen that the signals and the lines read.
pub const BEFORE: usize = 60;

/// One row of a bar: its price span, what was bought and sold there in the
/// unit shown, how many trades, and coins a trade.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Row {
    pub low: f64,
    pub high: f64,
    pub buy: f64,
    pub sell: f64,
    pub count: f64,
    pub avg: f64,
}

/// A bar's rows and what they come to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Analysis {
    pub rows: Vec<Row>,
    /// Bought and sold, in the unit shown.
    pub volume: f64,
    pub delta: f64,
    /// The busiest row, the lowest where two tie.
    pub poc: usize,
    /// The value area's lowest and highest rows.
    pub va: (usize, usize),
    /// Per row: 1 bought into the row beneath, 2 sold into the row above, 4 and 8
    /// part of a stacked run of those, 16 trades three times the bar's average size.
    pub flags: Vec<u8>,
    /// Stacked runs: first row, last row, the buyers'.
    pub runs: Vec<(usize, usize, bool)>,
}

/// A bar's rows on `step`, counted in the unit `cfg` shows, and what they come to.
pub fn analyse(bar: &Bar, step: f64, cfg: &Config) -> Option<Analysis> {
    if bar.levels.is_empty() || !(step > 0.0) {
        return None;
    }
    let step = footprint::own_step(bar, step, cfg.grid);
    // Per row: low, coins bought, coins sold, USD bought, USD sold, buy trades, sell trades.
    let mut merged: Vec<[f64; 7]> = Vec::with_capacity(bar.levels.len());
    for (i, &(price, buy, sell)) in bar.levels.iter().enumerate() {
        let at = footprint::row_low(bar, price, step);
        let (bu, su, bc, sc) = bar.level_extra.get(i).copied().unwrap_or((buy * price, sell * price, 0.0, 0.0));
        match merged.iter_mut().rev().find(|r| (r[0] - at).abs() < step * 1e-6) {
            Some(r) => {
                for (k, v) in [buy, sell, bu, su, bc, sc].into_iter().enumerate() {
                    r[k + 1] += v;
                }
            }
            None => merged.push([at, buy, sell, bu, su, bc, sc]),
        }
    }
    merged.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let rows: Vec<Row> = merged
        .iter()
        .map(|r| {
            let (buy, sell) = match cfg.unit {
                Unit::Coin => (r[1], r[2]),
                Unit::Usd => (r[3], r[4]),
                Unit::Trades => (r[5], r[6]),
            };
            let count = r[5] + r[6];
            Row { low: r[0], high: r[0] + step, buy, sell, count, avg: if count > 0.0 { (r[1] + r[2]) / count } else { 0.0 } }
        })
        .collect();
    let l = rows.len();
    let volume: f64 = rows.iter().map(|r| r.buy + r.sell).sum();
    let bought: f64 = rows.iter().map(|r| r.buy).sum();
    let coins: f64 = merged.iter().map(|r| r[1] + r[2]).sum();
    let trades: f64 = rows.iter().map(|r| r.count).sum();
    let total = |t: usize| rows[t].buy + rows[t].sell;
    // The first row busier than every one before it.
    let mut poc = 0;
    let mut most = 0.0;
    for t in 0..l {
        if total(t) > most {
            most = total(t);
            poc = t;
        }
    }
    // The value area, grown a row at a time from the point of control, upwards where the two sides tie.
    let share = if cfg.va_pct > 0.0 && cfg.va_pct <= 100.0 { cfg.va_pct / 100.0 } else { 0.7 };
    let (mut lo, mut hi) = (poc, poc);
    let mut held = total(poc);
    while held < volume * share && (lo > 0 || hi + 1 < l) {
        let below = if lo > 0 { total(lo - 1) } else { -1.0 };
        let above = if hi + 1 < l { total(hi + 1) } else { -1.0 };
        if above >= below {
            hi += 1;
            held += total(hi);
        } else {
            lo -= 1;
            held += total(lo);
        }
    }
    let average = if trades > 0.0 { coins / trades } else { 0.0 };
    let k = cfg.imbalance_ratio;
    let mut flags = vec![0u8; l];
    for t in 0..l {
        let r = rows[t];
        if t > 0 && r.buy > 0.0 && r.buy >= cfg.imbalance_min && r.buy >= k * rows[t - 1].sell {
            flags[t] |= 1;
        }
        if t + 1 < l && r.sell > 0.0 && r.sell >= cfg.imbalance_min && r.sell >= k * rows[t + 1].buy {
            flags[t] |= 2;
        }
        if average > 0.0 && r.count > 0.0 && r.avg >= 3.0 * average {
            flags[t] |= 16;
        }
    }
    let mut runs = Vec::new();
    for (bit, mark, buyers) in [(1u8, 4u8, true), (2, 8, false)] {
        let mut run = 0;
        for n in 0..=l {
            if n < l && flags[n] & bit != 0 {
                run += 1;
            } else {
                if run >= cfg.stacked_rows && run > 0 {
                    for f in &mut flags[n - run..n] {
                        *f |= mark;
                    }
                    runs.push((n - run, n - 1, buyers));
                }
                run = 0;
            }
        }
    }
    Some(Analysis { rows, volume, delta: 2.0 * bought - volume, poc, va: (lo, hi), flags, runs })
}

/// The bars the signals and the lines read: on screen, `first` to `last`, and
/// the sixty before from `from`; the candles from ten before that.
#[derive(Clone, Debug, Default)]
pub struct Window {
    pub from: usize,
    pub first: usize,
    pub last: usize,
    /// The bar the candles start at.
    pub base: usize,
    pub open: Vec<f64>,
    pub high: Vec<f64>,
    pub low: Vec<f64>,
    pub close: Vec<f64>,
    /// Each bar's rows from `from` to `last`, None where it has none.
    pub bars: Vec<Option<Analysis>>,
}

impl Window {
    pub fn at(&self, i: usize) -> Option<&Analysis> {
        if i < self.from || i > self.last {
            return None;
        }
        self.bars.get(i - self.from)?.as_ref()
    }

    fn candle(&self, v: &[f64], i: usize) -> f64 {
        i.checked_sub(self.base).and_then(|k| v.get(k)).copied().unwrap_or(f64::NAN)
    }
    pub fn high(&self, i: usize) -> f64 {
        self.candle(&self.high, i)
    }
    pub fn low(&self, i: usize) -> f64 {
        self.candle(&self.low, i)
    }
    pub fn open(&self, i: usize) -> f64 {
        self.candle(&self.open, i)
    }
    pub fn close(&self, i: usize) -> f64 {
        self.candle(&self.close, i)
    }

    /// The highest high of the ten bars before `i`.
    fn top_before(&self, i: usize) -> f64 {
        (i.saturating_sub(10)..i).map(|j| self.high(j)).fold(f64::NEG_INFINITY, f64::max)
    }

    /// The lowest low of the ten bars before `i`.
    fn floor_before(&self, i: usize) -> f64 {
        (i.saturating_sub(10)..i).map(|j| self.low(j)).fold(f64::INFINITY, f64::min)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Absorption,
    Exhaustion,
    BarDivergence,
    Trapped,
    Divergence,
}

impl Kind {
    /// Its switch in the settings: absorption, trapped traders, divergence, bar divergence, exhaustion.
    pub fn bit(self) -> u8 {
        match self {
            Self::Absorption => 1,
            Self::Trapped => 2,
            Self::Divergence => 4,
            Self::BarDivergence => 8,
            Self::Exhaustion => 16,
        }
    }

    /// The name its pill carries, which way it points included.
    pub fn label(self, bull: bool) -> &'static str {
        match self {
            Self::Absorption => "Absorption",
            Self::Exhaustion => "Exhaustion",
            Self::BarDivergence => "Bar divergence",
            Self::Trapped => {
                if bull {
                    "Trapped shorts"
                } else {
                    "Trapped longs"
                }
            }
            Self::Divergence => {
                if bull {
                    "Bull divergence"
                } else {
                    "Bear divergence"
                }
            }
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Absorption => "ABS",
            Self::Exhaustion => "EXH",
            Self::BarDivergence => "B-DIV",
            Self::Trapped => "TRAP",
            Self::Divergence => "DIV",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Signal {
    pub kind: Kind,
    /// The bar it is named on, by its index on the chart.
    pub index: usize,
    /// Bullish: the buyers' side.
    pub bull: bool,
    /// The box it marks: the bar, its low and its high.
    pub zone: Option<(usize, f64, f64)>,
    /// A divergence's earlier pivot: its bar and price; `price` is the later one's.
    pub from: Option<(usize, f64)>,
    pub price: f64,
}

/// The signals in the window, in the order the reference finds them.
pub fn signals(w: &Window, kinds: u8) -> Vec<Signal> {
    let mut out = Vec::new();
    let (e, last) = (w.from, w.last);
    let on = |k: Kind| kinds & k.bit() != 0;
    let quarter = |n: usize| ((0.25 * n as f64).round() as usize).clamp(1, 3);
    for o in (e + 1).max(11)..=last {
        let Some(bar) = w.at(o).filter(|b| b.rows.len() >= 3) else { continue };
        let h = &bar.rows;
        let u = h.len();
        let c = quarter(u);
        let (high, low, close, open) = (w.high(o), w.low(o), w.close(o), w.open(o));
        let range = if high - low != 0.0 && (high - low).is_finite() { high - low } else { 1.0 };
        let place = (close - low) / range;
        let row = bar.volume / u as f64;
        let (mut bb, mut bs, mut tb, mut ts) = (0.0, 0.0, 0.0, 0.0);
        for t in 0..c {
            bb += h[t].buy;
            bs += h[t].sell;
            tb += h[u - 1 - t].buy;
            ts += h[u - 1 - t].sell;
        }
        let c_f = c as f64;
        if on(Kind::Absorption) {
            if bs >= 1.5 * bb && (bs + bb) / c_f >= 1.2 * row && place >= 0.55 && close > h[c - 1].high {
                out.push(Signal { kind: Kind::Absorption, index: o, bull: true, zone: Some((o, h[0].low, h[c - 1].high)), from: None, price: h[0].low });
            }
            if tb >= 1.5 * ts && (tb + ts) / c_f >= 1.2 * row && place <= 0.45 && close < h[u - c].low {
                out.push(Signal { kind: Kind::Absorption, index: o, bull: false, zone: Some((o, h[u - c].low, h[u - 1].high)), from: None, price: h[u - 1].high });
            }
        }
        if on(Kind::Exhaustion) && u >= 4 {
            if high > w.top_before(o) && h[u - 1].buy + h[u - 1].sell <= 0.12 * row {
                out.push(Signal { kind: Kind::Exhaustion, index: o, bull: false, zone: Some((o, h[u - 1].low, h[u - 1].high)), from: None, price: h[u - 1].high });
            }
            if low < w.floor_before(o) && h[0].buy + h[0].sell <= 0.12 * row {
                out.push(Signal { kind: Kind::Exhaustion, index: o, bull: true, zone: Some((o, h[0].low, h[0].high)), from: None, price: h[0].low });
            }
        }
        if on(Kind::BarDivergence) && bar.volume != 0.0 && bar.volume.is_finite() {
            let share = bar.delta / bar.volume;
            let body = (close - open).abs() / range;
            if close > open && share <= -0.08 && body >= 0.3 {
                out.push(Signal { kind: Kind::BarDivergence, index: o, bull: false, zone: None, from: None, price: high });
            } else if close < open && share >= 0.08 && body >= 0.3 {
                out.push(Signal { kind: Kind::BarDivergence, index: o, bull: true, zone: None, from: None, price: low });
            }
        }
        if on(Kind::Trapped) {
            for back in 1..=3 {
                let Some(s) = o.checked_sub(back).filter(|s| *s >= e && *s >= 11) else { continue };
                let Some(caught) = w.at(s).filter(|b| !b.rows.is_empty()) else { continue };
                let r = &caught.rows;
                let n = r.len();
                let d = quarter(n);
                let (top, foot) = (w.high(s), w.low(s));
                if top > w.top_before(s) && caught.delta > 0.0 && close < foot {
                    if !(s + 1..o).any(|m| w.close(m) < foot) {
                        out.push(Signal { kind: Kind::Trapped, index: o, bull: false, zone: Some((s, r[n - d].low, r[n - 1].high)), from: None, price: top });
                        break;
                    }
                } else if foot < w.floor_before(s) && caught.delta < 0.0 && close > top && !(s + 1..o).any(|m| w.close(m) > top) {
                    out.push(Signal { kind: Kind::Trapped, index: o, bull: true, zone: Some((s, r[0].low, r[d - 1].high)), from: None, price: foot });
                    break;
                }
            }
        }
    }
    if on(Kind::Divergence) && last > e {
        let mut run = 0.0;
        let cvd: Vec<f64> = (e..=last)
            .map(|t| {
                run += w.at(t).map_or(0.0, |b| b.delta);
                run
            })
            .collect();
        let mut peak: Option<(usize, f64, f64)> = None;
        let mut trough: Option<(usize, f64, f64)> = None;
        let mut l = e + 2;
        while l + 2 <= last {
            let (hi, lo, c) = (w.high(l), w.low(l), cvd[l - e]);
            if hi >= w.high(l - 1) && hi >= w.high(l - 2) && hi > w.high(l + 1) && hi > w.high(l + 2) {
                if let Some((at, price, was)) = peak.filter(|p| l - p.0 <= 40) {
                    if hi > price && c < was {
                        out.push(Signal { kind: Kind::Divergence, index: l, bull: false, zone: None, from: Some((at, price)), price: hi });
                    }
                }
                peak = Some((l, hi, c));
            }
            if lo <= w.low(l - 1) && lo <= w.low(l - 2) && lo < w.low(l + 1) && lo < w.low(l + 2) {
                if let Some((at, price, was)) = trough.filter(|p| l - p.0 <= 40) {
                    if lo < price && c > was {
                        out.push(Signal { kind: Kind::Divergence, index: l, bull: true, zone: None, from: Some((at, price)), price: lo });
                    }
                }
                trough = Some((l, lo, c));
            }
            l += 1;
        }
    }
    out
}

/// The rows at a bar's bottom or top a signal reads: a quarter of them, one to three.
fn quarter(n: usize) -> usize {
    ((0.25 * n as f64).round() as usize).clamp(1, 3)
}

/// What a signal stands on, for a list that says it in words.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Why {
    /// The flow it rests on: the selling or buying absorbed, the trapped side's
    /// at the break, the volume at an exhausted edge, or how far the cumulative
    /// delta moved over a divergence's swing.
    pub amount: f64,
    /// A share: of the bar's own selling or buying (absorption), of an average
    /// row (exhaustion), the delta of the volume (bar divergence).
    pub share: f64,
    /// The bar it reaches back to: the trapped traders' bar, or a divergence's earlier pivot.
    pub back: Option<usize>,
}

/// The numbers behind `s`, read from the same window it was found in.
pub fn explain(w: &Window, s: &Signal) -> Why {
    let Some(bar) = w.at(s.index) else { return Why::default() };
    let h = &bar.rows;
    let u = h.len();
    if u == 0 {
        return Why::default();
    }
    let c = quarter(u);
    let bought = (bar.volume + bar.delta) / 2.0;
    let sold = (bar.volume - bar.delta) / 2.0;
    let of = |part: f64, whole: f64| if whole > 0.0 { part / whole } else { 0.0 };
    match s.kind {
        Kind::Absorption if s.bull => {
            let amount: f64 = h[..c].iter().map(|r| r.sell).sum();
            Why { amount, share: of(amount, sold), back: None }
        }
        Kind::Absorption => {
            let amount: f64 = h[u - c..].iter().map(|r| r.buy).sum();
            Why { amount, share: of(amount, bought), back: None }
        }
        Kind::Exhaustion => {
            let edge = if s.bull { h[0] } else { h[u - 1] };
            let amount = edge.buy + edge.sell;
            Why { amount, share: of(amount, bar.volume / u as f64), back: None }
        }
        Kind::BarDivergence => Why { amount: bar.delta, share: of(bar.delta, bar.volume), back: None },
        Kind::Trapped => {
            let Some((caught, _, _)) = s.zone else { return Why::default() };
            let Some(r) = w.at(caught).map(|a| &a.rows).filter(|r| !r.is_empty()) else { return Why::default() };
            let d = quarter(r.len());
            let amount: f64 = if s.bull { r[..d].iter().map(|x| x.sell).sum() } else { r[r.len() - d..].iter().map(|x| x.buy).sum() };
            Why { amount, share: 0.0, back: Some(caught) }
        }
        Kind::Divergence => {
            let Some((from, _)) = s.from else { return Why::default() };
            let amount: f64 = (from + 1..=s.index).map(|t| w.at(t).map_or(0.0, |b| b.delta)).sum();
            Why { amount, share: 0.0, back: Some(from) }
        }
    }
}

/// What the side panel says of one bar, as the reference's card lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    pub volume: f64,
    pub delta: f64,
    pub buy: f64,
    pub sell: f64,
    pub trades: f64,
    /// Coins a trade.
    pub avg: f64,
    pub poc: f64,
    pub va_low: f64,
    pub va_high: f64,
    pub buy_imbalances: usize,
    pub sell_imbalances: usize,
    pub big_cells: usize,
    /// Both sides traded at its top row, and at its bottom.
    pub unfinished_top: bool,
    pub unfinished_bottom: bool,
}

pub fn facts(a: &Analysis) -> Facts {
    let rows = &a.rows;
    let Some((first, last)) = rows.first().zip(rows.last()) else { return Facts::default() };
    let trades: f64 = rows.iter().map(|r| r.count).sum();
    let coins: f64 = rows.iter().map(|r| r.avg * r.count).sum();
    let count = |bit: u8| a.flags.iter().filter(|f| *f & bit != 0).count();
    Facts {
        volume: a.volume,
        delta: a.delta,
        buy: (a.volume + a.delta) / 2.0,
        sell: (a.volume - a.delta) / 2.0,
        trades,
        avg: if trades > 0.0 { coins / trades } else { 0.0 },
        poc: (rows[a.poc].low + rows[a.poc].high) / 2.0,
        va_low: rows[a.va.0].low,
        va_high: rows[a.va.1].high,
        buy_imbalances: count(1),
        sell_imbalances: count(2),
        big_cells: count(16),
        unfinished_top: last.buy > 0.0 && last.sell > 0.0,
        unfinished_bottom: first.buy > 0.0 && first.sell > 0.0,
    }
}

/// A stacked-imbalance zone: the bar it starts at, its price span, its rows, the
/// buyers' or the sellers', and the first later bar to trade back into it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub index: usize,
    pub low: f64,
    pub high: f64,
    pub rows: usize,
    pub buyers: bool,
    pub filled: Option<usize>,
}

/// Every stacked-imbalance zone in the window, oldest first, as the chart draws them.
pub fn zones(w: &Window) -> Vec<Zone> {
    let mut out = Vec::new();
    for l in w.from..=w.last {
        let Some(a) = w.at(l) else { continue };
        for &(from, to, buyers) in &a.runs {
            let (low, high) = (a.rows[from].low, a.rows[to].high);
            let filled = (l + 1..=w.last).find(|&t| if buyers { w.low(t) <= high } else { w.high(t) >= low });
            out.push(Zone { index: l, low, high, rows: to - from + 1, buyers, filled });
        }
    }
    out
}

/// What the chart lends the painter: a bar's middle by its index, and the scale.
pub struct View<'a> {
    pub plot: Rect,
    pub x: &'a dyn Fn(usize) -> f32,
    pub y: &'a dyn Fn(f64) -> f32,
    pub bar_spacing: f32,
    /// A candle in each slot, which narrows the cells.
    pub candle: bool,
    pub bull: Color,
    pub bear: Color,
    /// The theme's text colour, for the unfinished auctions.
    pub text: Color,
    /// A character's width at the pills' 11 px.
    pub char_width: f32,
}

impl View<'_> {
    fn slot(&self, i: usize) -> footprint::Slot {
        footprint::slot_for((self.x)(i), self.bar_spacing, self.candle)
    }
}

/// A line from a bar's cells to the right edge: where, at what price, from which bar,
/// and whether no later bar on screen has traded through it.
struct Line {
    x0: f32,
    y: f32,
    price: f64,
    index: usize,
    open: bool,
}

/// The open lines nearest `last`, the newer first where two are as near, none
/// within 6 px of one kept, `keep` at most.
fn nearest(mut lines: Vec<Line>, last: f64, keep: usize) -> Vec<Line> {
    lines.retain(|l| l.open && l.price.is_finite());
    lines.sort_by(|a, b| (a.price - last).abs().total_cmp(&(b.price - last).abs()).then(b.index.cmp(&a.index)));
    let mut kept: Vec<Line> = Vec::new();
    for line in lines {
        if kept.len() >= keep {
            break;
        }
        if !kept.iter().any(|k| (k.y - line.y).abs() < 6.0) {
            kept.push(line);
        }
    }
    kept
}

/// Under the cells: stacked-imbalance zones running right until a bar trades
/// back into them, the unfinished auctions, and the naked points of control.
pub fn paint_under(f: &mut Frame, view: &View<'_>, w: &Window, cfg: &Config, extras: Extras) {
    let zones = cfg.stacked_zones && cfg.imbalance;
    if !(zones || cfg.unfinished || extras.naked_poc) || w.bars.is_empty() {
        return;
    }
    let plot = view.plot;
    let right = plot.right();
    let opacity = cfg.opacity.clamp(0.0, 1.0);
    // The left edge of the first later bar on screen that `through` says trades through, else the right edge.
    let until = |l: usize, through: &dyn Fn(usize) -> bool| (l + 1..=w.last).find(|i| through(*i)).map_or(right, |i| (view.x)(i) - view.bar_spacing / 2.0);
    let (mut unfinished, mut naked) = (Vec::new(), Vec::new());
    for l in w.from..=w.last {
        let Some(a) = w.at(l).filter(|a| !a.rows.is_empty()) else { continue };
        let rows = &a.rows;
        let s = view.slot(l);
        let n = plot.x.max(s.cells + s.cells_width);
        if zones {
            for &(from, to, buyers) in &a.runs {
                let (lo, hi) = (rows[from].low, rows[to].high);
                let end = until(l, &|t| if buyers { w.low(t) <= hi } else { w.high(t) >= lo });
                if end <= n {
                    continue;
                }
                let (top, foot) = ((view.y)(hi), (view.y)(lo));
                let ink = if buyers { cfg.buy_color } else { cfg.sell_color };
                f.rect(n, top, end - n, foot - top, ink.with_alpha((0.1 * opacity * 255.0) as u8));
                f.stroke_rect(n + 0.5, top.round() + 0.5, end - n - 1.0, ((foot - top).round() - 1.0).max(1.0), 1.0, ink.with_alpha((0.55 * opacity * 255.0) as u8));
            }
        }
        if cfg.unfinished {
            let (top, foot) = (rows[rows.len() - 1], rows[0]);
            let mut push = |price: f64, through: &dyn Fn(usize) -> bool| {
                let end = until(l, through);
                if end > n {
                    unfinished.push(Line { x0: n, y: (view.y)(price).round() + 0.5, price, index: l, open: end >= right });
                }
            };
            let (high, low) = (w.high(l), w.low(l));
            if top.buy > 0.0 && top.sell > 0.0 {
                push(high, &|t| w.high(t) > high);
            }
            if foot.buy > 0.0 && foot.sell > 0.0 {
                push(low, &|t| w.low(t) < low);
            }
        }
        if extras.naked_poc && l < w.last {
            let price = (rows[a.poc].low + rows[a.poc].high) / 2.0;
            if !(l + 1..=w.last).any(|e| w.low(e) <= price && w.high(e) >= price) {
                naked.push(Line { x0: n, y: (view.y)(price).round() + 0.5, price, index: l, open: true });
            }
        }
    }
    let last = w.close(w.last);
    let keep = |per: f32, least: usize, most: usize| ((plot.h / per).round() as usize).clamp(least, most);
    for line in nearest(unfinished, last, keep(90.0, 3, 8)) {
        f.dashed_line(line.x0, line.y, right, line.y, 1.0, view.text.with_alpha(178), 4.0, 3.0);
    }
    for line in nearest(naked, last, keep(120.0, 2, 6)) {
        f.hline(line.x0, right, line.y, 1.0, footprint::ACCENT.with_alpha(204));
    }
}

/// Over the cells: the points of control's migration, then the signals, each
/// boxed where it happened and named in a pill under its bar (the buyers'
/// side) or over it (the sellers'), a small triangle where the cells are too
/// narrow for a word.
pub fn paint_over(f: &mut Frame, view: &View<'_>, w: &Window, cfg: &Config, extras: Extras) {
    if cfg.poc_migration {
        for e in w.first.max(w.from + 1)..=w.last {
            let (Some(was), Some(now)) = (w.at(e - 1).filter(|a| !a.rows.is_empty()), w.at(e).filter(|a| !a.rows.is_empty())) else { continue };
            let mid = |a: &Analysis| (a.rows[a.poc].low + a.rows[a.poc].high) / 2.0;
            let (from, to) = (mid(was), mid(now));
            let ink = if to >= from { cfg.buy_color } else { cfg.sell_color };
            f.line((view.x)(e - 1), (view.y)(from), (view.x)(e), (view.y)(to), 1.5, ink.with_alpha(230));
        }
    }
    if !extras.signals || extras.kinds == 0 {
        return;
    }
    let mut stacked: HashMap<(usize, bool), u32> = HashMap::new();
    for s in signals(w, extras.kinds) {
        if s.index < w.first {
            continue;
        }
        let ink = if s.bull { view.bull } else { view.bear };
        let x = (view.x)(s.index);
        if let Some((at, low, high)) = s.zone.filter(|z| z.0 >= w.first) {
            let slot = view.slot(at);
            let (left, wide) = (f.snap(slot.cells), slot.cells_width);
            let (top, foot) = ((view.y)(high), (view.y)(low));
            if s.kind == Kind::Absorption {
                ellipse(f, left + wide / 2.0, (top + foot) / 2.0, wide / 2.0 + 3.0, ((foot - top) / 2.0 + 3.0).max(6.0), 1.5, ink);
            } else {
                f.stroke_rect(left - 1.5, top - 1.5, wide + 3.0, foot - top + 3.0, 1.5, ink);
            }
        }
        if let (Kind::Divergence, Some((at, price))) = (s.kind, s.from) {
            f.dashed_line((view.x)(at), (view.y)(price), x, (view.y)(s.price), 1.5, ink.with_alpha(230), 5.0, 3.0);
        }
        let n = stacked.entry((s.index, s.bull)).or_insert(0);
        *n += 1;
        let k = (*n - 1) as f32 * 18.0;
        let y = if s.bull { (view.y)(w.low(s.index)) + 8.0 + k } else { (view.y)(w.high(s.index)) - 8.0 - k };
        if view.slot(s.index).cells_width < 26.0 {
            if s.bull {
                f.triangle((x, y - 4.0), (x + 4.0, y + 3.0), (x - 4.0, y + 3.0), ink);
            } else {
                f.triangle((x, y + 4.0), (x + 4.0, y - 3.0), (x - 4.0, y - 3.0), ink);
            }
            continue;
        }
        let label = s.kind.label(s.bull);
        let wide = label.chars().count() as f32 * view.char_width + 10.0;
        let top = if s.bull { y } else { y - 17.0 };
        rounded(f, x - wide / 2.0, top, wide, 17.0, 4.0, ink);
        f.text(x, top + 9.0, label, Color { r: 0xff, g: 0xff, b: 0xff, a: 0xff }, Align::Center, Baseline::Middle, 11.0, None, Some(view.plot));
        f.weigh_last(600);
    }
}

/// An ellipse's outline, `width` thick, centred on its path.
fn ellipse(f: &mut Frame, cx: f32, cy: f32, rx: f32, ry: f32, width: f32, color: Color) {
    let steps = 48;
    let (inner, outer) = (-width / 2.0, width / 2.0);
    let at = |k: usize, grow: f32| {
        let a = std::f32::consts::TAU * k as f32 / steps as f32;
        (cx + (rx + grow) * a.cos(), cy + (ry + grow) * a.sin())
    };
    for k in 0..steps {
        let (a0, a1, b0, b1) = (at(k, inner), at(k + 1, inner), at(k, outer), at(k + 1, outer));
        f.triangle(a0, b0, b1, color);
        f.triangle(a0, b1, a1, color);
    }
}

/// A filled rectangle with round corners.
fn rounded(f: &mut Frame, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    let r = r.min(w / 2.0).min(h / 2.0);
    f.rect(x + r, y, w - 2.0 * r, h, color);
    f.rect(x, y + r, r, h - 2.0 * r, color);
    f.rect(x + w - r, y + r, r, h - 2.0 * r, color);
    let quarter = std::f32::consts::FRAC_PI_2;
    for (cx, cy, from) in [(x + r, y + r, 2.0 * quarter), (x + w - r, y + r, 3.0 * quarter), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, quarter)] {
        let steps = 5;
        for k in 0..steps {
            let (t0, t1) = (from + quarter * k as f32 / steps as f32, from + quarter * (k + 1) as f32 / steps as f32);
            f.triangle((cx, cy), (cx + r * t0.cos(), cy + r * t0.sin()), (cx + r * t1.cos(), cy + r * t1.sin()), color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window over `bars` as (open, high, low, close, rows of (low, bought, sold)), on rows of 1.
    fn window(bars: &[(f64, f64, f64, f64, Vec<(f64, f64, f64)>)]) -> Window {
        let cfg = Config::default();
        let last = bars.len() - 1;
        Window {
            from: 0,
            first: 0,
            last,
            base: 0,
            open: bars.iter().map(|b| b.0).collect(),
            high: bars.iter().map(|b| b.1).collect(),
            low: bars.iter().map(|b| b.2).collect(),
            close: bars.iter().map(|b| b.3).collect(),
            bars: bars.iter().map(|b| analyse(&Bar { time: 0, levels: b.4.clone(), ..Default::default() }, 1.0, &cfg)).collect(),
        }
    }

    fn quiet() -> (f64, f64, f64, f64, Vec<(f64, f64, f64)>) {
        (100.0, 101.0, 100.0, 100.5, vec![(100.0, 1.0, 1.0)])
    }

    #[test]
    fn a_trap_is_sprung_once_by_the_first_bar_through_it_and_named_there() {
        // Twelve quiet bars, a breakout to a new high on buying, then three bars closing under its low.
        let mut bars: Vec<_> = (0..12).map(|_| quiet()).collect();
        bars.push((101.0, 105.0, 102.0, 104.5, vec![(102.0, 5.0, 1.0), (103.0, 5.0, 1.0), (104.0, 5.0, 1.0)]));
        for _ in 0..3 {
            bars.push((101.5, 102.0, 100.0, 100.5, vec![(100.0, 1.0, 2.0), (101.0, 1.0, 2.0), (102.0, 0.0, 1.0)]));
        }
        let traps: Vec<Signal> = signals(&window(&bars), 2).into_iter().filter(|s| s.kind == Kind::Trapped).collect();
        assert_eq!(traps.len(), 1, "one trap, not one per bar closing through it: {traps:?}");
        assert_eq!((traps[0].index, traps[0].zone.map(|z| z.0), traps[0].bull), (13, Some(12), false), "the breakout bar caught, the next bar sprang it: trapped longs");
        assert_eq!(traps[0].zone.map(|z| (z.1, z.2)), Some((104.0, 105.0)), "the top quarter of its rows, one of three, to the row's top");
    }

    #[test]
    fn sellers_absorbed_at_the_lows_of_a_bar_that_closed_past_the_zone() {
        let mut bars: Vec<_> = (0..12).map(|_| quiet()).collect();
        let rows = vec![(100.0, 2.0, 10.0), (101.0, 1.0, 1.0), (102.0, 1.0, 1.0), (103.0, 1.0, 1.0), (104.0, 1.0, 1.0)];
        bars.push((101.0, 105.0, 100.0, 104.5, rows.clone()));
        let s = signals(&window(&bars), 1);
        assert!(s.iter().any(|s| s.kind == Kind::Absorption && s.bull && s.index == 12 && s.zone == Some((12, 100.0, 101.0))), "{s:?}");
        // Closed inside the zone's top row: not past it, no absorption.
        bars[12].3 = 100.9;
        assert!(signals(&window(&bars), 1).iter().all(|s| s.kind != Kind::Absorption));
    }

    #[test]
    fn no_signal_before_the_twelfth_bar_or_on_fewer_than_three_rows() {
        let up = (100.0, 104.0, 100.0, 103.0, vec![(100.0, 1.0, 5.0), (101.0, 1.0, 5.0), (102.0, 1.0, 5.0)]);
        let early = signals(&window(&[up.clone()]), 31);
        assert!(early.is_empty(), "bar 0 is never read: {early:?}");
        let mut bars: Vec<_> = (0..11).map(|_| quiet()).collect();
        bars.push(up.clone());
        assert!(signals(&window(&bars), 8).iter().any(|s| s.kind == Kind::BarDivergence && !s.bull && s.index == 11));
        bars[11].4.truncate(2);
        assert!(signals(&window(&bars), 8).is_empty(), "two rows are not enough");
    }

    #[test]
    fn a_higher_high_on_a_lower_cvd_is_a_divergence() {
        let mk = |h: f64, d: f64| (h - 2.0, h, h - 3.0, h - 1.0, vec![(h - 3.0, d.max(0.0), (-d).max(0.0))]);
        let highs = [10.0, 11.0, 15.0, 11.0, 10.0, 11.0, 12.0, 16.0, 12.0, 11.0];
        let deltas = [1.0, 1.0, 5.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
        let bars: Vec<_> = highs.iter().zip(deltas).map(|(h, d)| mk(*h, d)).collect();
        let s = signals(&window(&bars), 4);
        assert!(s.iter().any(|s| s.kind == Kind::Divergence && !s.bull && s.index == 7 && s.from.map(|o| o.0) == Some(2)), "{s:?}");
    }

    #[test]
    fn a_signal_says_what_it_stands_on() {
        // The absorption above: ten sold at the bottom row of twelve sold in all.
        let mut bars: Vec<_> = (0..12).map(|_| quiet()).collect();
        bars.push((101.0, 105.0, 100.0, 104.5, vec![(100.0, 2.0, 10.0), (101.0, 1.0, 1.0), (102.0, 1.0, 1.0), (103.0, 1.0, 1.0), (104.0, 1.0, 1.0)]));
        let w = window(&bars);
        let s = signals(&w, 1).into_iter().find(|s| s.kind == Kind::Absorption).expect("absorption");
        let why = explain(&w, &s);
        assert_eq!((why.amount, (why.share * 100.0).round()), (10.0, 71.0), "ten of the fourteen sold, in the bottom row: {why:?}");
        // The trap above: the breakout bar's top row bought five, sprung a bar later.
        let mut bars: Vec<_> = (0..12).map(|_| quiet()).collect();
        bars.push((101.0, 105.0, 102.0, 104.5, vec![(102.0, 5.0, 1.0), (103.0, 5.0, 1.0), (104.0, 5.0, 1.0)]));
        bars.push((101.5, 102.0, 100.0, 100.5, vec![(100.0, 1.0, 2.0), (101.0, 1.0, 2.0), (102.0, 0.0, 1.0)]));
        let w = window(&bars);
        let s = signals(&w, 2).into_iter().find(|s| s.kind == Kind::Trapped).expect("trap");
        assert_eq!(explain(&w, &s), Why { amount: 5.0, share: 0.0, back: Some(12) });
        // The divergence above: delta from the earlier pivot's next bar to the later pivot.
        let mk = |h: f64, d: f64| (h - 2.0, h, h - 3.0, h - 1.0, vec![(h - 3.0, d.max(0.0), (-d).max(0.0))]);
        let highs = [10.0, 11.0, 15.0, 11.0, 10.0, 11.0, 12.0, 16.0, 12.0, 11.0];
        let deltas = [1.0, 1.0, 5.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
        let w = window(&highs.iter().zip(deltas).map(|(h, d)| mk(*h, d)).collect::<Vec<_>>());
        let s = signals(&w, 4).into_iter().find(|s| s.kind == Kind::Divergence).expect("divergence");
        assert_eq!(explain(&w, &s), Why { amount: -5.0, share: 0.0, back: Some(2) }, "bars 3 to 7, a delta of one sold each");
    }

    #[test]
    fn a_stacked_zone_stays_open_until_a_later_bar_trades_back_into_it() {
        // Three rows each bought three times the row beneath sold: a buying stack from 101 to 104.
        let stack = (100.0, 104.0, 100.0, 103.5, vec![(100.0, 0.0, 1.0), (101.0, 6.0, 1.0), (102.0, 6.0, 1.0), (103.0, 6.0, 1.0)]);
        let above = (105.0, 107.0, 104.5, 106.0, vec![(104.0, 1.0, 1.0)]);
        let w = window(&[stack.clone(), above.clone()]);
        let z = zones(&w);
        assert_eq!(z.len(), 1, "{z:?}");
        assert_eq!((z[0].index, z[0].low, z[0].high, z[0].rows, z[0].buyers, z[0].filled), (0, 101.0, 104.0, 3, true, None));
        let back = (104.0, 104.5, 103.0, 103.5, vec![(103.0, 1.0, 1.0)]);
        assert_eq!(zones(&window(&[stack, above, back]))[0].filled, Some(2), "the bar whose low reached the zone's top");
    }

    /// The signals on a recorded file, one per line, for comparing with the
    /// reference's own: `FP_FIXTURE=<file> cargo test -p muara-render fp_fixture -- --ignored --nocapture`.
    /// The file: a first line `merge unit from first last`, then a bar a line,
    /// `open high low close` and its rows as `;low,buy,sell,buyUsd,sellUsd,buyTrades,sellTrades`.
    #[test]
    #[ignore = "reads a recorded file"]
    fn fp_fixture() {
        let Ok(path) = std::env::var("FP_FIXTURE") else { return };
        let text = std::fs::read_to_string(path).expect("the fixture");
        let mut lines = text.lines();
        let head: Vec<String> = lines.next().expect("a head").split_whitespace().map(String::from).collect();
        let merge: f64 = head[0].parse().unwrap();
        let unit = Unit::parse(&head[1]);
        let (from, first, last): (usize, usize, usize) = (head[2].parse().unwrap(), head[3].parse().unwrap(), head[4].parse().unwrap());
        let cfg = Config { unit, grid: 5.0, ..Config::default() };
        let mut w = Window { from, first, last, base: 0, ..Default::default() };
        for (i, line) in lines.enumerate() {
            let mut parts = line.split(';');
            let ohlc: Vec<f64> = parts.next().unwrap().split_whitespace().map(|v| v.parse().unwrap()).collect();
            w.open.push(ohlc[0]);
            w.high.push(ohlc[1]);
            w.low.push(ohlc[2]);
            w.close.push(ohlc[3]);
            if i < from || i > last {
                continue;
            }
            let (mut levels, mut extra, mut own) = (Vec::new(), Vec::new(), 0.0_f64);
            for row in parts.filter(|p| !p.is_empty()) {
                let v: Vec<f64> = row.split(',').map(|x| x.parse().unwrap()).collect();
                levels.push((v[0], v[1], v[2]));
                extra.push((v[3], v[4], v[5], v[6]));
                own = v[7];
            }
            let bar = Bar { time: 0, levels, level_extra: extra, max_delta: 0.0, min_delta: 0.0, step: own };
            w.bars.push(analyse(&bar, 5.0 * merge, &cfg));
        }
        for s in signals(&w, 31) {
            let zone = s.zone.map_or("- - -".to_string(), |(at, lo, hi)| format!("{at} {lo:.2} {hi:.2}"));
            let from = s.from.map_or("-".to_string(), |(at, _)| at.to_string());
            println!("SIG {:?} {} {} {zone} {from}", s.kind, s.index, if s.bull { 1 } else { -1 });
        }
        let list = |v: &[f64]| v.iter().map(|x| format!("{x}")).collect::<Vec<_>>().join(",");
        for t in w.from..=w.last {
            let Some(a) = w.at(t) else { continue };
            let flags = a.flags.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",");
            let runs = a.runs.iter().map(|(f, l, b)| format!("{f}-{l}-{}", u8::from(*b))).collect::<Vec<_>>().join(";");
            let lows: Vec<f64> = a.rows.iter().map(|r| r.low).collect();
            let highs: Vec<f64> = a.rows.iter().map(|r| r.high).collect();
            println!(
                "ANA {{\"t\":{t},\"rows\":{},\"poc\":{},\"va\":[{},{}],\"flags\":\"{flags}\",\"runs\":\"{runs}\",\"volume\":{},\"delta\":{},\"lows\":[{}],\"highs\":[{}]}}",
                a.rows.len(),
                a.poc,
                a.va.0,
                a.va.1,
                a.volume,
                a.delta,
                list(&lows),
                list(&highs)
            );
        }
    }

    #[test]
    fn the_rows_count_in_the_unit_shown_and_the_first_busiest_is_the_poc() {
        let bar = Bar { time: 0, levels: vec![(100.0, 2.0, 1.0), (101.0, 1.0, 2.0)], level_extra: vec![(200.0, 100.0, 4.0, 2.0), (101.0, 202.0, 1.0, 1.0)], ..Default::default() };
        let coin = analyse(&bar, 1.0, &Config::default()).unwrap();
        assert_eq!((coin.poc, coin.volume, coin.delta), (0, 6.0, 0.0), "two rows of 3: the lower is the point of control");
        let usd = analyse(&bar, 1.0, &Config { unit: Unit::Usd, ..Config::default() }).unwrap();
        assert_eq!((usd.volume, usd.poc), (603.0, 1));
        let trades = analyse(&bar, 1.0, &Config { unit: Unit::Trades, ..Config::default() }).unwrap();
        assert_eq!((trades.volume, trades.rows[0].avg), (8.0, 0.5));
    }
}
