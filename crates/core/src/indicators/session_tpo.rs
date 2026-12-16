//! Session profiles laid over the candles: one block profile per session (a UTC
//! day, week or month) that starts at the session's first bar and grows to the
//! right, with the session's volume or delta profile growing to the left from
//! the same place.
//!
//! The chart's own bars are the TPO periods (or are folded into longer ones),
//! each row of a profile counts the periods that touched it, and the value area
//! follows the rule the common charting platforms use: start from the row most
//! periods touched, and take the larger neighbour a row at a time. What is
//! worked out here is only numbers; `muara-render` places them.

use crate::indicators::live_flow::{row_key, uncovered, uncovered_volume, COVERED_SHARE};
pub use crate::indicators::live_flow::Coverage;
use crate::time::DAY;
use crate::{Candle, ChartTimeframe};

/// More rows than this in one session means a row size that was set far too fine.
const MAX_ROWS: i64 = 4_000;


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
}

impl Period {
    pub fn timeframe(self) -> ChartTimeframe {
        match self {
            Self::Day => ChartTimeframe::D1,
            Self::Week => ChartTimeframe::W1,
            Self::Month => ChartTimeframe::Mo1,
        }
    }

    /// How long a session typically is, for the width a profile is given before enough sessions have closed to measure one.
    pub fn nominal_ms(self) -> i64 {
        match self {
            Self::Day => DAY,
            Self::Week => 7 * DAY,
            Self::Month => 30 * DAY,
        }
    }
}

/// What grows to the left of a session's blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Off,
    Volume,
    Delta,
}

/// Where the volume by price comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Per-price buy/sell from footprint rows / live tape (delta comes only from real rows);
    /// uncovered volume is completed from bars as a labelled estimate.
    Footprint,
    /// Explicit bar estimate: each bar's volume spread over the rows it touched, split by its
    /// buyers where reported, else bought if it closed up, sold if down; labelled as estimated.
    Bars,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub period: Period,
    /// How many sessions to show, the forming one included.
    pub sessions: usize,
    /// Ticks a row covers, or 0 to fit about `rows_target` rows to a typical session.
    pub row_ticks: f64,
    pub rows_target: f64,
    /// Percent of a profile's weight its value area holds.
    pub value_area: f64,
    /// The length of a TPO period when it is not the chart's own bar, if the bars fold into it.
    pub block_ms: Option<i64>,
    pub side: Side,
    pub source: Source,
}

impl Default for Options {
    fn default() -> Self {
        Self { period: Period::Day, sessions: 10, row_ticks: 0.0, rows_target: 100.0, value_area: 70.0, block_ms: None, side: Side::Delta, source: Source::Footprint }
    }
}

/// One bar of the footprint the chart holds: its levels as `(price, bought, sold)`.
#[derive(Clone, Copy, Debug)]
pub struct Flow<'a> {
    pub time: i64,
    pub levels: &'a [(f64, f64, f64)],
}

/// Volume by price over a session, rows counted from the shared price grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub r_min: i64,
    /// Real per-price bought volume per row (or bar-estimated when `coverage.estimated_source` is true).
    pub buy: Vec<f64>,
    /// Real per-price sold volume per row (or bar-estimated when `coverage.estimated_source` is true).
    pub sell: Vec<f64>,
    /// Total volume per row (real per-price volume plus estimated volume from uncovered bars).
    pub total: Vec<f64>,
    pub max_total: f64,
    pub max_delta: f64,
    pub sum_buy: f64,
    pub sum_sell: f64,
    pub sum_total: f64,
    pub poc: i64,
    pub va_lo: i64,
    pub va_hi: i64,
    pub poc_price: f64,
    pub vah: f64,
    pub val: f64,
    /// Bar-count and volume coverage of real per-price data.
    pub coverage: Coverage,
}

/// Order of `Session::touch`.
pub const TOUCH_KEYS: [&str; 6] = ["tpoc", "tvah", "tval", "vpoc", "vvah", "vval"];

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub start: i64,
    pub first: i64,
    pub last: i64,
    pub periods: usize,
    pub r_min: i64,
    pub r_max: i64,
    /// Periods that touched each row, from `r_min`.
    pub count: Vec<i64>,
    /// Which periods (indexes within the session) touched each row.
    pub per: Vec<Vec<usize>>,
    pub max_count: i64,
    pub poc: i64,
    pub va_lo: i64,
    pub va_hi: i64,
    pub tpoc: f64,
    pub tvah: f64,
    pub tval: f64,
    pub developing: bool,
    pub volume: Option<Volume>,
    /// When price first came back to each level after the session closed, in `TOUCH_KEYS` order.
    pub touch: [Option<i64>; 6],
    /// What it was worked out from, to take it again while that stands.
    key: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profiles {
    pub row: f64,
    pub row_ticks: f64,
    pub block_ms: i64,
    /// Typical periods in a closed session: the width a profile is laid out against.
    pub median_periods: f64,
    pub max_total: f64,
    pub max_delta: f64,
    pub sessions: Vec<Session>,
    /// The bars' length and options it was built with.
    built: (i64, Options),
}

struct Block {
    time: i64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { (v[m - 1] + v[m]) / 2.0 }
}

/// The whole number of ticks nearest `x` among 1, 2, 2.5, 5 times a power of ten, on a log scale.
pub fn nice_ticks(x: f64) -> f64 {
    if x.is_nan() || x <= 1.0 {
        return 1.0;
    }
    let (mut best, mut best_err, mut p) = (1.0_f64, f64::INFINITY, 1.0_f64);
    while p <= 1e9 {
        for m in [1.0, 2.0, 2.5, 5.0] {
            let c = m * p;
            if c.fract() != 0.0 {
                continue;
            }
            let err = (c / x).ln().abs();
            if err < best_err {
                best_err = err;
                best = c;
            }
        }
        if p > x * 10.0 {
            break;
        }
        p *= 10.0;
    }
    best
}

fn row_lo(low: f64, row: f64) -> i64 {
    (low / row + 1e-7).floor() as i64
}

/// The top row a bar reaches: a high that sits exactly on a row's lower edge does not count that row.
fn row_hi(high: f64, row: f64, lo: i64) -> i64 {
    lo.max((high / row - 1e-7).ceil() as i64 - 1)
}

/// The row with the most weight (the one nearest the middle on a tie), and the range around it that holds at least `pct`
/// percent of the total: the larger immediate neighbour is taken a row at a time (ties upward) until `>= pct%`.
pub fn value_area(weights: &[f64], pct: f64) -> (usize, usize, usize) {
    if weights.is_empty() {
        return (0, 0, 0);
    }
    let poc = crate::value_area::poc_centered(weights);
    let (lo, hi) = crate::value_area::value_area(weights, poc, pct / 100.0);
    (poc, lo, hi)
}

struct Rows {
    r_min: i64,
    count: Vec<i64>,
    per: Vec<Vec<usize>>,
}

/// How many periods touched each row of the shared grid, and which.
fn session_rows(lows: &[f64], highs: &[f64], row: f64) -> Option<Rows> {
    let n = lows.len().min(highs.len());
    if n == 0 || !(row > 0.0) {
        return None;
    }
    let (mut r_min, mut r_max) = (i64::MAX, i64::MIN);
    for j in 0..n {
        let lo = row_lo(lows[j], row);
        r_min = r_min.min(lo);
        r_max = r_max.max(row_hi(highs[j], row, lo));
    }
    if r_max - r_min + 1 > MAX_ROWS {
        return None;
    }
    let len = (r_max - r_min + 1) as usize;
    let mut count = vec![0_i64; len];
    let mut per = vec![Vec::new(); len];
    for j in 0..n {
        let lo = row_lo(lows[j], row);
        for r in lo..=row_hi(highs[j], row, lo) {
            count[(r - r_min) as usize] += 1;
            per[(r - r_min) as usize].push(j);
        }
    }
    Some(Rows { r_min, count, per })
}

fn finish_volume(r_min: i64, buy: Vec<f64>, sell: Vec<f64>, total: Vec<f64>, row: f64, pct: f64, coverage: Coverage) -> Option<Volume> {
    let max_total = total.iter().copied().fold(0.0, f64::max);
    if !(max_total > 0.0) {
        return None;
    }
    let max_delta = buy.iter().zip(&sell).map(|(b, s)| (b - s).abs()).fold(0.0, f64::max);
    let (poc, lo, hi) = value_area(&total, pct);
    let sum_buy: f64 = buy.iter().sum();
    let sum_sell: f64 = sell.iter().sum();
    let sum_total: f64 = total.iter().sum();
    Some(Volume {
        r_min,
        sum_buy,
        sum_sell,
        sum_total,
        max_total,
        max_delta,
        poc: r_min + poc as i64,
        va_lo: r_min + lo as i64,
        va_hi: r_min + hi as i64,
        poc_price: ((r_min + poc as i64) as f64 + 0.5) * row,
        vah: ((r_min + hi as i64) as f64 + 1.0) * row,
        val: (r_min + lo as i64) as f64 * row,
        buy,
        sell,
        total,
        coverage,
    })
}

/// The session's volume by price, a bar at a time:
/// - In `Source::Footprint`, `buy` and `sell` (and therefore row delta) come ONLY from real
///   per-price footprint rows; uncovered bar volume is added ONLY to `total` as a labelled estimate.
/// - In `Source::Bars`, the user explicitly asked for bar-estimated buy/sell split, flagged via
///   `coverage.estimated_source = true`.
fn volume_from_bars(bars: &[Candle], flow: &[&Flow<'_>], row: f64, pct: f64, source: Source) -> Option<Volume> {
    // Footprint levels are lower edges of their rows, so they floor into the same rows the estimate is spread over.
    let round = |p: f64| row_key(p, row);
    let priced = |l: &&(f64, f64, f64)| l.0.is_finite() && l.0 > 0.0;
    let (mut r_min, mut r_max) = (i64::MAX, i64::MIN);
    for b in bars.iter().filter(|b| b.volume > 0.0) {
        let lo = row_lo(b.low, row);
        r_min = r_min.min(lo);
        r_max = r_max.max(row_hi(b.high, row, lo));
    }
    if source == Source::Footprint {
        for l in flow.iter().flat_map(|f| f.levels).filter(priced) {
            r_min = r_min.min(round(l.0));
            r_max = r_max.max(round(l.0));
        }
    }
    if r_min > r_max || r_max - r_min + 1 > MAX_ROWS {
        return None;
    }
    let len = (r_max - r_min + 1) as usize;
    let (mut buy, mut sell, mut total) = (vec![0.0; len], vec![0.0; len], vec![0.0; len]);
    let held = |f: &Flow<'_>, buy: &mut [f64], sell: &mut [f64], total: &mut [f64]| {
        let mut had = (0.0, 0.0);
        for &(price, bought, sold) in f.levels.iter().filter(priced) {
            let k = (round(price) - r_min) as usize;
            let bought = if bought.is_finite() && bought > 0.0 { bought } else { 0.0 };
            let sold = if sold.is_finite() && sold > 0.0 { sold } else { 0.0 };
            buy[k] += bought;
            sell[k] += sold;
            total[k] += bought + sold;
            had = (had.0 + bought, had.1 + sold);
        }
        had
    };
    let mut at = 0;
    let mut bars_covered = 0usize;
    let mut volume_covered = 0.0f64;
    let mut volume_total = 0.0f64;
    for (i, b) in bars.iter().enumerate() {
        let next = bars.get(i + 1).map_or(i64::MAX, |n| n.open_time);
        let (mut had_buy, mut had_sell) = (0.0, 0.0);
        if source == Source::Footprint {
            while let Some(f) = flow.get(at).filter(|f| f.time < next) {
                let had = held(f, &mut buy, &mut sell, &mut total);
                volume_covered += had.0 + had.1;
                volume_total += had.0 + had.1;
                // A row before the first bar has no bar to be part of.
                if f.time >= b.open_time {
                    (had_buy, had_sell) = (had_buy + had.0, had_sell + had.1);
                }
                at += 1;
            }
            // A bar counts as covered only where real per-price rows hold nearly all (>= 90%) of its volume.
            let held = had_buy + had_sell;
            if held > 0.0 && (!(b.volume > 0.0 && b.volume.is_finite()) || held >= b.volume * COVERED_SHARE) {
                bars_covered += 1;
            }
        }
        if !(b.volume > 0.0 && b.volume.is_finite()) {
            continue;
        }
        let lo = row_lo(b.low, row);
        let hi = row_hi(b.high, row, lo);
        let rows = (hi - lo + 1) as f64;
        match source {
            Source::Footprint => {
                let rest = uncovered_volume(b.volume, had_buy, had_sell);
                if !(rest > 0.0) {
                    continue;
                }
                let share = rest / rows;
                for r in lo..=hi {
                    let k = (r - r_min) as usize;
                    total[k] += share;
                }
                volume_total += rest;
            }
            Source::Bars => {
                let up = if b.close > b.open { 1.0 } else if b.close < b.open { 0.0 } else { 0.5 };
                let (bought, sold) = uncovered(b.volume, b.taker_buy, up);
                if !(bought + sold > 0.0) {
                    continue;
                }
                let buy_share = bought / rows;
                let sell_share = sold / rows;
                for r in lo..=hi {
                    let k = (r - r_min) as usize;
                    buy[k] += buy_share;
                    sell[k] += sell_share;
                    total[k] += buy_share + sell_share;
                }
                volume_total += bought + sold;
            }
        }
    }
    let coverage = Coverage {
        bars_covered,
        bars_total: bars.len(),
        volume_covered,
        volume_total,
        estimated_source: source == Source::Bars,
    };
    finish_volume(r_min, buy, sell, total, row, pct, coverage)
}

/// A word of `value` folded into `hash`.
fn mix(hash: u64, value: u64) -> u64 {
    (hash.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95)
}

/// What a session is made from: its bars, its footprint rows, and whether it still grows.
fn session_key(bars: &[Candle], flow: &[&Flow<'_>], developing: bool) -> u64 {
    let mut h = mix(0, u64::from(developing));
    for b in bars {
        for v in [b.open_time as u64, b.open.to_bits(), b.high.to_bits(), b.low.to_bits(), b.close.to_bits(), b.volume.to_bits(), b.taker_buy.map_or(u64::MAX, f64::to_bits)] {
            h = mix(h, v);
        }
    }
    for f in flow {
        h = mix(h, f.time as u64);
        for &(price, buy, sell) in f.levels {
            h = mix(mix(mix(h, price.to_bits()), buy.to_bits()), sell.to_bits());
        }
    }
    h
}

/// The time of the first bar from `from` on that traded through `price`.
pub fn touch_hit(times: &[i64], highs: &[f64], lows: &[f64], from: usize, price: f64) -> Option<i64> {
    let n = times.len().min(highs.len()).min(lows.len());
    (from..n).find(|&j| lows[j] <= price && highs[j] >= price).map(|j| times[j])
}

fn blocks_of(bars: &[Candle], chart_ms: i64, want: Option<i64>) -> (Vec<Block>, i64) {
    let ms = match want {
        Some(w) if w > chart_ms && w % chart_ms == 0 => w,
        _ => chart_ms,
    };
    let plain = |c: &Candle| Block { time: c.open_time, high: c.high, low: c.low, close: c.close, volume: c.volume };
    if ms == chart_ms {
        return (bars.iter().map(plain).collect(), ms);
    }
    let mut out: Vec<Block> = Vec::new();
    for c in bars {
        let key = c.open_time.div_euclid(ms) * ms;
        match out.last_mut() {
            Some(b) if b.time == key => {
                b.high = b.high.max(c.high);
                b.low = b.low.min(c.low);
                b.close = c.close;
                b.volume += c.volume;
            }
            _ => out.push(Block { time: key, ..plain(c) }),
        }
    }
    (out, ms)
}

fn span(blocks: &[Block]) -> f64 {
    let high = blocks.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
    let low = blocks.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    high - low
}

/// Profiles for the last `options.sessions` sessions the bars hold. `chart_ms` is the bars' own length, `tick` the price tick.
pub fn build(bars: &[Candle], chart_ms: i64, tick: f64, flow: &[Flow<'_>], options: &Options) -> Option<Profiles> {
    build_reusing(bars, chart_ms, tick, flow, options, None)
}

/// `build`, taking from `previous` each session whose bars and footprint rows stand as they did: on a
/// live tick only the forming session is worked out again. `flow` is oldest first.
pub fn build_reusing(bars: &[Candle], chart_ms: i64, tick: f64, flow: &[Flow<'_>], options: &Options, previous: Option<&Profiles>) -> Option<Profiles> {
    if bars.is_empty() || chart_ms <= 0 || !(tick > 0.0) {
        return None;
    }
    let (blocks, block_ms) = blocks_of(bars, chart_ms, options.block_ms);
    let tf = options.period.timeframe();
    // (session start, first block, one past the last block)
    let mut groups: Vec<(i64, usize, usize)> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        let start = tf.align(b.time);
        match groups.last_mut() {
            Some(g) if g.0 == start => g.2 = i + 1,
            _ => groups.push((start, i, i + 1)),
        }
    }
    // A first session the bars do not reach the start of would be drawn as a whole one.
    if groups.first().is_some_and(|g| blocks[g.1].time - g.0 > block_ms) {
        groups.remove(0);
    }
    if groups.is_empty() {
        return None;
    }
    let last = groups.len() - 1;
    let spans: Vec<f64> = groups[..last].iter().rev().take(20).map(|g| span(&blocks[g.1..g.2])).filter(|s| *s > 0.0).collect();
    let typical = if spans.is_empty() { span(&blocks[groups[last].1..groups[last].2]) } else { median(&spans) };
    let row_ticks = if options.row_ticks > 0.0 {
        options.row_ticks.round().max(1.0)
    } else if typical > 0.0 {
        nice_ticks(typical / options.rows_target.max(1.0) / tick)
    } else {
        1.0
    };
    let row = row_ticks * tick;
    let times: Vec<i64> = blocks.iter().map(|b| b.time).collect();
    let highs: Vec<f64> = blocks.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = blocks.iter().map(|b| b.low).collect();
    let previous = previous.filter(|p| p.row == row && p.built.0 == chart_ms && p.built.1 == *options);

    let skip = groups.len().saturating_sub(options.sessions.max(1));
    let mut sessions = Vec::new();
    for (g, &(start, a, b)) in groups.iter().enumerate().skip(skip) {
        let blk = &blocks[a..b];
        let end = tf.end(start);
        let developing = g == last;
        let between = |t: i64| t >= start && t < end;
        let own = &bars[bars.partition_point(|c| c.open_time < start)..bars.partition_point(|c| c.open_time < end)];
        let held: Vec<&Flow<'_>> = if options.side != Side::Off && options.source == Source::Footprint {
            flow[flow.partition_point(|f| f.time < start)..].iter().take_while(|f| between(f.time)).filter(|f| !f.levels.is_empty()).collect()
        } else {
            Vec::new()
        };
        let key = session_key(own, &held, developing);
        if let Some(kept) = previous.and_then(|p| p.sessions.iter().find(|s| s.start == start && s.key == key)) {
            let mut session = kept.clone();
            session.touch = touches(&session, &times, &highs, &lows, end);
            sessions.push(session);
            continue;
        }
        let Some(rows) = session_rows(&lows[a..b], &highs[a..b], row) else { continue };
        let counts: Vec<f64> = rows.count.iter().map(|c| *c as f64).collect();
        let (poc, lo, hi) = value_area(&counts, options.value_area);
        let volume = if options.side == Side::Off { None } else { volume_from_bars(own, &held, row, options.value_area, options.source) };
        let r_min = rows.r_min;
        let r_max = r_min + counts.len() as i64 - 1;
        let tpoc = ((r_min + poc as i64) as f64 + 0.5) * row;
        let tvah = ((r_min + hi as i64) as f64 + 1.0) * row;
        let tval = (r_min + lo as i64) as f64 * row;
        let mut session = Session {
            start,
            first: blk[0].time,
            last: blk[blk.len() - 1].time,
            periods: blk.len(),
            r_min,
            r_max,
            max_count: rows.count.iter().copied().max().unwrap_or(0),
            count: rows.count,
            per: rows.per,
            poc: r_min + poc as i64,
            va_lo: r_min + lo as i64,
            va_hi: r_min + hi as i64,
            tpoc,
            tvah,
            tval,
            developing,
            volume,
            touch: [None; 6],
            key,
        };
        session.touch = touches(&session, &times, &highs, &lows, end);
        sessions.push(session);
    }
    if sessions.is_empty() {
        return None;
    }
    let closed: Vec<f64> = sessions.iter().filter(|s| !s.developing).map(|s| s.periods as f64).collect();
    let median_periods = if closed.is_empty() { options.period.nominal_ms() as f64 / block_ms as f64 } else { median(&closed) };
    let max_total = sessions.iter().filter_map(|s| s.volume.as_ref()).map(|v| v.max_total).fold(0.0, f64::max);
    let max_delta = sessions.iter().filter_map(|s| s.volume.as_ref()).map(|v| v.max_delta).fold(0.0, f64::max);
    Some(Profiles { row, row_ticks, block_ms, median_periods: median_periods.max(1.0), max_total, max_delta, sessions, built: (chart_ms, options.clone()) })
}

/// When price first came back to each of a closed session's levels, in `TOUCH_KEYS` order.
fn touches(s: &Session, times: &[i64], highs: &[f64], lows: &[f64], end: i64) -> [Option<i64>; 6] {
    let mut touch = [None; 6];
    if !s.developing {
        let from = times.partition_point(|t| *t < end);
        let side = s.volume.as_ref().map(|v| [v.poc_price, v.vah, v.val]);
        for (k, price) in [s.tpoc, s.tvah, s.tval].into_iter().chain(side.into_iter().flatten()).enumerate() {
            touch[k] = touch_hit(times, highs, lows, from, price);
        }
    }
    touch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::HOUR;

    fn bar(time: i64, low: f64, high: f64, up: bool, volume: f64) -> Candle {
        let (open, close) = if up { (low, high) } else { (high, low) };
        Candle { open_time: time, open, high, low, close, volume, quote_volume: None, taker_buy: None }
    }

    /// `days` UTC days of hourly bars, each ranging 100 to 130 with a different peak so the days differ.
    fn hourly(days: i64) -> Vec<Candle> {
        let base = 20_000 * DAY;
        (0..days * 24)
            .map(|i| {
                let day = i / 24;
                let low = 100.0 + (i % 5) as f64 * 5.0;
                bar(base + i * HOUR, low, low + 10.0 + day as f64, i % 2 == 0, 10.0)
            })
            .collect()
    }

    #[test]
    fn value_area_prefers_the_row_nearest_the_middle_on_ties() {
        assert_eq!(value_area(&[5.0, 5.0, 5.0, 5.0], 70.0), (1, 1, 3));
    }

    #[test]
    fn value_area_grows_toward_the_heavier_neighbour_until_at_least_target() {
        // total 100, target 70: poc 40 (index 1), then 25 (index 2) = 65, then 25 (index 0) = 90 >= 70.
        assert_eq!(value_area(&[25.0, 40.0, 25.0, 10.0], 70.0), (1, 0, 2));
        // total 20, target 70% = 14: poc 6 (index 2), then 5 (index 1) = 11, then 4 (index 3) = 15 >= 14.
        assert_eq!(value_area(&[1.0, 5.0, 6.0, 4.0, 4.0], 70.0), (2, 1, 3));
        // a flat profile holds the whole of itself at 100%
        assert_eq!(value_area(&[3.0, 3.0, 3.0], 100.0), (1, 0, 2));
        assert_eq!(value_area(&[], 70.0), (0, 0, 0));
    }

    #[test]
    fn a_bar_counts_in_every_row_it_touches_and_a_high_on_an_edge_does_not_count_the_next() {
        let rows = session_rows(&[100.0, 105.0], &[120.0, 110.0], 10.0).unwrap();
        // row 10 = [100,110), row 11 = [110,120): bar 0 reaches 120 exactly, which is row 11's top edge, so it ends in row 11
        assert_eq!(rows.r_min, 10);
        assert_eq!(rows.count, vec![2, 1]);
        assert_eq!(rows.per[0], vec![0, 1]);
        assert_eq!(rows.per[1], vec![0]);
    }

    #[test]
    fn row_ticks_are_a_round_number_near_the_ask() {
        assert_eq!(nice_ticks(37.0), 50.0);
        assert_eq!(nice_ticks(0.5), 1.0);
        assert_eq!(nice_ticks(2.2), 2.0);
        assert_eq!(nice_ticks(f64::NAN), 1.0);
    }

    #[test]
    fn only_the_last_sessions_asked_for_are_built_and_the_last_is_developing() {
        let bars = hourly(4);
        let options = Options { sessions: 2, row_ticks: 5.0, ..Options::default() };
        let p = build(&bars, HOUR, 1.0, &[], &options).unwrap();
        assert_eq!(p.sessions.len(), 2);
        assert!(!p.sessions[0].developing && p.sessions[1].developing);
        assert_eq!(p.sessions[0].periods, 24);
        assert_eq!(p.row, 5.0);
        assert_eq!(p.median_periods, 24.0);
        let s = &p.sessions[0];
        assert!(s.tval <= s.tpoc && s.tpoc <= s.tvah);
        assert_eq!(s.count[(s.poc - s.r_min) as usize], s.max_count);
    }

    #[test]
    fn a_first_session_the_bars_do_not_reach_the_start_of_is_left_out() {
        let mut bars = hourly(3);
        bars.drain(..6); // the first day now starts at 06:00
        let p = build(&bars, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        assert_eq!(p.sessions.len(), 2);
        assert_eq!(p.sessions[0].start, 20_001 * DAY);
    }

    #[test]
    fn the_row_size_fits_about_the_target_rows_to_a_typical_closed_session() {
        let bars = hourly(5);
        let p = build(&bars, HOUR, 1.0, &[], &Options { rows_target: 8.0, ..Options::default() }).unwrap();
        // the closed days span 30, 31, 32 and 33, median 31.5: about 3.9 per row, and the nearest round number is 5
        assert_eq!(p.row_ticks, 5.0);
    }

    #[test]
    fn the_estimated_profile_holds_all_the_volume_and_follows_the_candle_colour() {
        let bars = hourly(2);
        // Under default Source::Footprint with no footprint, volume is completed from bars while delta stays 0.
        let p = build(&bars, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert!(!v.coverage.has_real_delta() && !v.coverage.estimated_source);
        assert_eq!((v.coverage.bars_covered, v.coverage.bars_total), (0, 24));
        assert!((v.sum_total - 24.0 * 10.0).abs() < 1e-6);
        assert_eq!((v.sum_buy, v.sum_sell, v.max_delta), (0.0, 0.0, 0.0));
        assert!(v.va_lo <= v.poc && v.poc <= v.va_hi);
        // Explicitly picking Source::Bars estimates buy/sell by candle colour and flags estimated_source.
        let p = build(&bars, HOUR, 1.0, &[], &Options { row_ticks: 5.0, source: Source::Bars, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert!(v.coverage.estimated_source);
        assert!((v.sum_buy + v.sum_sell - 24.0 * 10.0).abs() < 1e-6);
        assert!((v.sum_buy - v.sum_sell).abs() < 1e-6, "twelve up bars and twelve down bars of the same size");
        assert!(v.va_lo <= v.poc && v.poc <= v.va_hi);
    }

    #[test]
    fn a_footprint_stands_for_a_session_only_where_it_spans_it() {
        let bars = hourly(2);
        // the levels hold each bar's whole volume of ten
        let levels = [(100.0, 4.0, 1.0), (105.0, 2.0, 3.0)];
        let day0: Vec<Flow> = bars.iter().filter(|c| c.open_time < 20_001 * DAY).map(|c| Flow { time: c.open_time, levels: &levels }).collect();
        let options = Options { row_ticks: 5.0, ..Options::default() };
        let p = build(&bars, HOUR, 1.0, &day0, &options).unwrap();
        let (first, second) = (p.sessions[0].volume.as_ref().unwrap(), p.sessions[1].volume.as_ref().unwrap());
        assert_eq!((first.coverage.bars_covered, first.coverage.bars_total), (24, 24));
        assert!((first.coverage.volume_share() - 1.0).abs() < 1e-9, "every bar of the first day has full levels");
        assert_eq!(first.sum_buy, 24.0 * 6.0);
        assert_eq!(first.sum_sell, 24.0 * 4.0);
        assert!(!second.coverage.has_real_delta(), "the second day has no footprint, so zero real delta");
        assert_eq!((second.coverage.bars_covered, second.coverage.bars_total, second.max_delta), (0, 24, 0.0));
        assert!((second.sum_total - 240.0).abs() < 1e-9);
        // asking for the bars' estimate ignores the footprint and marks estimated_source
        let p = build(&bars, HOUR, 1.0, &day0, &Options { source: Source::Bars, ..options }).unwrap();
        let bars_vol = p.sessions[0].volume.as_ref().unwrap();
        assert!(bars_vol.coverage.estimated_source && !bars_vol.coverage.has_real_delta());
        // and nothing is built when the side profile is off
        let p = build(&bars, HOUR, 1.0, &day0, &Options { side: Side::Off, ..Options::default() }).unwrap();
        assert!(p.sessions.iter().all(|s| s.volume.is_none()));
    }

    #[test]
    fn only_what_the_footprint_misses_is_estimated_and_by_the_real_buyers() {
        let mut bars = hourly(2);
        for (i, b) in bars.iter_mut().enumerate() {
            b.taker_buy = Some((i % 7) as f64);
        }
        let taken: f64 = bars.iter().take(24).map(|c| c.taker_buy.unwrap()).sum();
        let options = Options { row_ticks: 5.0, ..Options::default() };
        // Under Source::Footprint with no footprint rows, taker_buy never invents per-price delta.
        let p = build(&bars, HOUR, 1.0, &[], &options).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert_eq!((v.sum_buy, v.sum_sell, v.max_delta), (0.0, 0.0, 0.0));
        assert!((v.sum_total - 240.0).abs() < 1e-9);
        assert_eq!((v.coverage.bars_covered, v.coverage.bars_total), (0, 24));
        assert_eq!(v.coverage.volume_covered, 0.0);
        // Under explicit Source::Bars, taker_buy splits the bar estimate and is flagged estimated_source.
        let pb = build(&bars, HOUR, 1.0, &[], &Options { source: Source::Bars, ..options }).unwrap();
        let vb = pb.sessions[0].volume.as_ref().unwrap();
        assert!(vb.coverage.estimated_source);
        assert!((vb.sum_buy - taken).abs() < 1e-9 && (vb.sum_sell - (240.0 - taken)).abs() < 1e-9);
        // Twelve bars with full rows (3 buy, 7 sell), one with 1 buy coin: delta comes ONLY from those 13 rows,
        // while uncovered volume completes total volume to 240 and is reflected in coverage.
        let full = [(100.0, 3.0, 7.0)];
        let coin = [(100.0, 1.0, 0.0)];
        let flow: Vec<Flow> = bars.iter().take(13).enumerate().map(|(i, c)| Flow { time: c.open_time, levels: if i == 12 { &coin } else { &full } }).collect();
        let p = build(&bars, HOUR, 1.0, &flow, &options).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert!((v.sum_buy - 37.0).abs() < 1e-9, "12*3 + 1 real bought, got {}", v.sum_buy);
        assert!((v.sum_sell - 84.0).abs() < 1e-9, "12*7 real sold, got {}", v.sum_sell);
        assert!((v.sum_total - 240.0).abs() < 1e-9, "total volume stays 240, got {}", v.sum_total);
        assert_eq!((v.coverage.bars_covered, v.coverage.bars_total), (12, 24), "the one-coin bar holds 1 of 10, under 90%, so it is not a covered bar");
        assert!((v.coverage.volume_covered - 121.0).abs() < 1e-9);
        assert!((v.coverage.volume_share() - 121.0 / 240.0).abs() < 1e-9);
    }

    #[test]
    fn no_footprint_with_taker_buy_leaves_zero_delta_and_keeps_bar_volume() {
        let base = 20_000 * DAY;
        let bars = vec![
            Candle { open_time: base, open: 100.0, high: 110.0, low: 100.0, close: 108.0, volume: 50.0, quote_volume: None, taker_buy: Some(40.0) },
            Candle { open_time: base + HOUR, open: 108.0, high: 115.0, low: 105.0, close: 106.0, volume: 30.0, quote_volume: None, taker_buy: Some(5.0) },
        ];
        let p = build(&bars, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert!(v.buy.iter().zip(&v.sell).all(|(b, s)| *b == 0.0 && *s == 0.0), "every row delta must be 0");
        assert_eq!(v.max_delta, 0.0);
        assert!((v.total.iter().sum::<f64>() - 80.0).abs() < 1e-9, "bar volume preserved");
        assert_eq!((v.coverage.bars_covered, v.coverage.bars_total), (0, 2));
        assert_eq!(v.coverage.volume_covered, 0.0);
        assert!((v.coverage.volume_total - 80.0).abs() < 1e-9);
    }

    #[test]
    fn one_of_two_bars_covered_reports_covered_delta_only_and_coverage_share() {
        let base = 20_000 * DAY;
        let bars = vec![
            Candle { open_time: base, open: 100.0, high: 110.0, low: 100.0, close: 108.0, volume: 40.0, quote_volume: None, taker_buy: Some(30.0) },
            Candle { open_time: base + HOUR, open: 108.0, high: 120.0, low: 110.0, close: 112.0, volume: 60.0, quote_volume: None, taker_buy: Some(55.0) },
        ];
        let levels = [(100.0, 25.0, 5.0), (105.0, 2.0, 8.0)];
        let flow = [Flow { time: base, levels: &levels }];
        let p = build(&bars, HOUR, 1.0, &flow, &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        // Bar 0 covered: row 20 (100) delta = +20, row 21 (105) delta = -6; bar 1 uncovered: all other rows delta = 0.
        let row_delta = |price: f64| {
            let k = ((price / 5.0 + 0.5).floor() as i64 - v.r_min) as usize;
            v.buy[k] - v.sell[k]
        };
        assert!((row_delta(100.0) - 20.0).abs() < 1e-9);
        assert!((row_delta(105.0) - (-6.0)).abs() < 1e-9);
        assert!((row_delta(110.0)).abs() < 1e-9);
        assert!((row_delta(115.0)).abs() < 1e-9);
        assert!((v.sum_buy - v.sum_sell - 14.0).abs() < 1e-9);
        assert!((v.sum_total - 100.0).abs() < 1e-9);
        assert_eq!((v.coverage.bars_covered, v.coverage.bars_total), (1, 2));
        assert!((v.coverage.volume_covered - 40.0).abs() < 1e-9);
        assert!((v.coverage.volume_share() - 0.4).abs() < 1e-9);
        assert!((v.coverage.estimated_pct() - 60.0).abs() < 1e-9);
    }

    #[test]
    fn a_footprint_level_goes_to_the_row_its_lower_edge_floors_into_with_the_estimate() {
        let base = 20_000 * DAY;
        let candle = |t: i64| Candle { open_time: t, open: 100.0, high: 110.0, low: 100.0, close: 108.0, volume: 10.0, quote_volume: None, taker_buy: None };
        let bars = vec![candle(base), candle(base + HOUR)];
        // 103 sits in row [100, 105) = row 20, the row the estimate of an uncovered bar starts in (a nearest-row
        // rounding would have put the ten coins in row 21).
        let levels = [(103.0, 10.0, 0.0)];
        let flow = [Flow { time: base, levels: &levels }];
        let p = build(&bars, HOUR, 1.0, &flow, &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        let k = |row: i64| (row - v.r_min) as usize;
        assert!((v.buy[k(20)] - 10.0).abs() < 1e-9, "real coins in row 20, got {:?}", v.buy);
        assert_eq!(v.buy[k(21)], 0.0, "none in row 21");
        // row 20: 10 real + 5 of the uncovered bar; row 21: 5 of the uncovered bar
        assert!((v.total[k(20)] - 15.0).abs() < 1e-9 && (v.total[k(21)] - 5.0).abs() < 1e-9, "{:?}", v.total);
        assert_eq!(v.poc, 20);
    }

    #[test]
    fn a_bar_counts_as_covered_only_where_the_rows_hold_nine_tenths_of_it() {
        let base = 20_000 * DAY;
        let bars = vec![Candle { open_time: base, open: 100.0, high: 110.0, low: 100.0, close: 108.0, volume: 10.0, quote_volume: None, taker_buy: None }];
        let options = Options { row_ticks: 5.0, ..Options::default() };
        let one = [(100.0, 1.0, 0.0)];
        let p = build(&bars, HOUR, 1.0, &[Flow { time: base, levels: &one }], &options).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert_eq!(v.coverage.bars_covered, 0, "1 coin of 10 is not a covered bar");
        assert!(v.coverage.has_real_delta() && (v.coverage.volume_share() - 0.1).abs() < 1e-9, "its volume still counts, exactly");
        let nine = [(100.0, 6.0, 3.0)];
        let p = build(&bars, HOUR, 1.0, &[Flow { time: base, levels: &nine }], &options).unwrap();
        assert_eq!(p.sessions[0].volume.as_ref().unwrap().coverage.bars_covered, 1, "9 of 10 is");
    }

    #[test]
    fn a_session_is_taken_again_only_while_its_bars_and_rows_stand() {
        let mut bars = hourly(3);
        let options = Options { row_ticks: 5.0, ..Options::default() };
        let first = build(&bars, HOUR, 1.0, &[], &options).unwrap();
        let last = bars.len() - 1;
        bars[last].volume += 5.0;
        let again = build_reusing(&bars, HOUR, 1.0, &[], &options, Some(&first)).unwrap();
        assert_eq!(again, build(&bars, HOUR, 1.0, &[], &options).unwrap());
        assert_eq!(again.sessions[..2], first.sessions[..2]);
        assert_ne!(again.sessions[2], first.sessions[2]);
        bars[0].volume += 5.0;
        let levels = [(100.0, 1.0, 1.0)];
        let flow = [Flow { time: bars[24].open_time, levels: &levels }];
        let edited = build_reusing(&bars, HOUR, 1.0, &flow, &options, Some(&again)).unwrap();
        assert_eq!(edited, build(&bars, HOUR, 1.0, &flow, &options).unwrap(), "a closed session's bar or row changed");
    }

    #[test]
    fn a_level_is_touched_by_the_first_bar_after_the_session_that_trades_through_it() {
        let times = [0, 1, 2, 3];
        let highs = [10.0, 12.0, 20.0, 30.0];
        let lows = [5.0, 8.0, 15.0, 25.0];
        assert_eq!(touch_hit(&times, &highs, &lows, 1, 16.0), Some(2));
        assert_eq!(touch_hit(&times, &highs, &lows, 1, 50.0), None);
        assert_eq!(touch_hit(&times, &highs, &lows, 3, 6.0), None);
    }

    #[test]
    fn bars_fold_into_a_longer_period_only_where_it_divides_evenly() {
        let bars = hourly(1);
        let (blocks, ms) = blocks_of(&bars, HOUR, Some(4 * HOUR));
        assert_eq!((blocks.len(), ms), (6, 4 * HOUR));
        assert_eq!(blocks[0].volume, 40.0);
        let (blocks, ms) = blocks_of(&bars, HOUR, Some(HOUR + 1));
        assert_eq!((blocks.len(), ms), (24, HOUR));
        let (_, ms) = blocks_of(&bars, HOUR, Some(HOUR / 2));
        assert_eq!(ms, HOUR);
    }

    #[test]
    fn a_row_size_far_too_fine_builds_nothing_instead_of_a_million_rows() {
        let bars = hourly(2);
        assert!(build(&bars, HOUR, 0.0001, &[], &Options { row_ticks: 1.0, ..Options::default() }).is_none());
    }
    #[test]
    fn the_levels_of_every_session_keep_their_order_over_noisy_bars() {
        let mut seed = 12_345_u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let base = 20_000 * DAY;
        let mut price = 1000.0;
        let bars: Vec<Candle> = (0..24 * 9)
            .map(|i| {
                let open = price;
                price += (next() - 0.5) * 40.0;
                let high = open.max(price) + next() * 15.0;
                let low = open.min(price) - next() * 15.0;
                Candle { open_time: base + i * HOUR, open, high, low, close: price, volume: 1.0 + next() * 100.0, quote_volume: None, taker_buy: None }
            })
            .collect();
        for ticks in [0.0, 1.0, 5.0, 25.0] {
            let p = build(&bars, HOUR, 0.5, &[], &Options { row_ticks: ticks, ..Options::default() }).unwrap();
            for s in &p.sessions {
                assert!(s.r_min <= s.va_lo && s.va_lo <= s.poc && s.poc <= s.va_hi && s.va_hi <= s.r_max);
                assert!(s.tval <= s.tpoc && s.tpoc <= s.tvah, "{} {} {}", s.tval, s.tpoc, s.tvah);
                let lo = (s.va_lo - s.r_min) as usize;
                let hi = (s.va_hi - s.r_min) as usize;
                let (held, total): (i64, i64) = (s.count[lo..=hi].iter().sum(), s.count.iter().sum());
                assert!(held as f64 + 1e-9 >= total as f64 * 0.7, "the value area holds at least its share");
                let v = s.volume.as_ref().unwrap();
                assert!(v.va_lo <= v.poc && v.poc <= v.va_hi);
                assert!(v.val <= v.poc_price && v.poc_price <= v.vah, "{} {} {}", v.val, v.poc_price, v.vah);
            }
        }
    }
}
