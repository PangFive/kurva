//! Session profiles laid over the candles: one block profile per session (a UTC
//! day, week or month) that starts at the session's first bar and grows to the
//! right, with the session's volume or delta profile growing to the left from
//! the same place.
//!
//! The chart's own bars are the TPO periods (or are folded into longer ones),
//! each row of a profile counts the periods that touched it, and the value area
//! follows the rule the common charting platforms use: start from the row most
//! periods touched, and take the larger neighbour a row at a time. What is
//! worked out here is only numbers; `tradoor-render` places them.

use crate::time::DAY;
use crate::{Candle, ChartTimeframe};

/// More rows than this in one session means a row size that was set far too fine.
const MAX_ROWS: i64 = 4_000;
/// A flow recording has to span this share of a session's bars to stand for the session.
const COVERAGE: f64 = 0.9;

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
    /// The footprint the chart holds, where it spans the session; the bars where it does not.
    Footprint,
    /// Each bar's volume spread over the rows it touched, bought if it closed up, sold if down.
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
    pub buy: Vec<f64>,
    pub sell: Vec<f64>,
    pub total: Vec<f64>,
    pub max_total: f64,
    pub max_delta: f64,
    pub sum_buy: f64,
    pub sum_sell: f64,
    pub poc: i64,
    pub va_lo: i64,
    pub va_hi: i64,
    pub poc_price: f64,
    pub vah: f64,
    pub val: f64,
    /// Read from the footprint, not estimated from the bars.
    pub from_footprint: bool,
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
}

struct Block {
    time: i64,
    open: f64,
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

/// The row with the most weight (the one nearest the middle on a tie), and the range around it that holds `pct` of the total:
/// the larger neighbour is taken a row at a time, the upper one on a tie that is not nearer the middle, and the area stops
/// before a row that would take it past the target.
pub fn value_area(weights: &[f64], pct: f64) -> (usize, usize, usize) {
    let n = weights.len();
    if n == 0 {
        return (0, 0, 0);
    }
    let total: f64 = weights.iter().sum();
    let mid = (n as f64 - 1.0) / 2.0;
    let mut poc = 0;
    let mut best = f64::NEG_INFINITY;
    for (i, &w) in weights.iter().enumerate() {
        if w > best || (w == best && (i as f64 - mid).abs() < (poc as f64 - mid).abs()) {
            best = w;
            poc = i;
        }
    }
    let (mut lo, mut hi) = (poc, poc);
    let mut held = weights[poc];
    let target = total * pct / 100.0;
    loop {
        let up = if hi + 1 < n { weights[hi + 1] } else { -1.0 };
        let down = if lo >= 1 { weights[lo - 1] } else { -1.0 };
        if up < 0.0 && down < 0.0 {
            break;
        }
        let go_up = up > down || (up == down && hi - poc <= poc - lo);
        if held + if go_up { up } else { down } > target {
            break;
        }
        if go_up {
            hi += 1;
            held += up;
        } else {
            lo -= 1;
            held += down;
        }
    }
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

fn finish_volume(r_min: i64, buy: Vec<f64>, sell: Vec<f64>, row: f64, pct: f64, from_footprint: bool) -> Option<Volume> {
    let total: Vec<f64> = buy.iter().zip(&sell).map(|(b, s)| b + s).collect();
    let max_total = total.iter().copied().fold(0.0, f64::max);
    if !(max_total > 0.0) {
        return None;
    }
    let max_delta = buy.iter().zip(&sell).map(|(b, s)| (b - s).abs()).fold(0.0, f64::max);
    let (poc, lo, hi) = value_area(&total, pct);
    Some(Volume {
        r_min,
        sum_buy: buy.iter().sum(),
        sum_sell: sell.iter().sum(),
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
        from_footprint,
    })
}

/// Each bar's volume spread evenly over the rows it touched: bought if it closed up, sold if down, half and half if flat.
fn volume_from_blocks(blocks: &[Block], row: f64, pct: f64) -> Option<Volume> {
    if blocks.is_empty() {
        return None;
    }
    let (mut r_min, mut r_max) = (i64::MAX, i64::MIN);
    for b in blocks {
        let lo = row_lo(b.low, row);
        r_min = r_min.min(lo);
        r_max = r_max.max(row_hi(b.high, row, lo));
    }
    if r_max - r_min + 1 > MAX_ROWS {
        return None;
    }
    let len = (r_max - r_min + 1) as usize;
    let (mut buy, mut sell) = (vec![0.0; len], vec![0.0; len]);
    for b in blocks {
        if !(b.volume > 0.0) {
            continue;
        }
        let lo = row_lo(b.low, row);
        let hi = row_hi(b.high, row, lo);
        let per = b.volume / (hi - lo + 1) as f64;
        let up = if b.close > b.open { 1.0 } else if b.close < b.open { 0.0 } else { 0.5 };
        for r in lo..=hi {
            let k = (r - r_min) as usize;
            buy[k] += per * up;
            sell[k] += per * (1.0 - up);
        }
    }
    finish_volume(r_min, buy, sell, row, pct, false)
}

/// Levels `(price, bought, sold)` put on the grid: a level goes to the row its price is nearest.
fn volume_from_levels(levels: &[(f64, f64, f64)], row: f64, pct: f64) -> Option<Volume> {
    if levels.is_empty() {
        return None;
    }
    let round = |p: f64| (p / row + 0.5).floor() as i64;
    let r_min = levels.iter().map(|l| round(l.0)).min()?;
    let r_max = levels.iter().map(|l| round(l.0)).max()?;
    if r_max - r_min + 1 > MAX_ROWS {
        return None;
    }
    let len = (r_max - r_min + 1) as usize;
    let (mut buy, mut sell) = (vec![0.0; len], vec![0.0; len]);
    for &(price, bought, sold) in levels {
        let k = (round(price) - r_min) as usize;
        buy[k] += if bought.is_nan() { 0.0 } else { bought };
        sell[k] += if sold.is_nan() { 0.0 } else { sold };
    }
    finish_volume(r_min, buy, sell, row, pct, true)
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
    let plain = |c: &Candle| Block { time: c.open_time, open: c.open, high: c.high, low: c.low, close: c.close, volume: c.volume };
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

    let skip = groups.len().saturating_sub(options.sessions.max(1));
    let mut sessions = Vec::new();
    for (g, &(start, a, b)) in groups.iter().enumerate().skip(skip) {
        let blk = &blocks[a..b];
        let Some(rows) = session_rows(&lows[a..b], &highs[a..b], row) else { continue };
        let counts: Vec<f64> = rows.count.iter().map(|c| *c as f64).collect();
        let (poc, lo, hi) = value_area(&counts, options.value_area);
        let end = tf.end(start);
        let developing = g == last;
        let in_session = |t: i64| t >= start && t < end;
        let volume = if options.side == Side::Off {
            None
        } else {
            let held = flow.iter().filter(|f| in_session(f.time) && !f.levels.is_empty()).collect::<Vec<_>>();
            let bars_in = bars.iter().filter(|c| in_session(c.open_time)).count().max(1);
            let recorded = options.source == Source::Footprint && held.len() as f64 >= COVERAGE * bars_in as f64;
            let from_flow = recorded.then(|| {
                let levels: Vec<(f64, f64, f64)> = held.iter().flat_map(|f| f.levels.iter().copied()).collect();
                volume_from_levels(&levels, row, options.value_area)
            });
            from_flow.flatten().or_else(|| volume_from_blocks(blk, row, options.value_area))
        };
        let r_min = rows.r_min;
        let r_max = r_min + counts.len() as i64 - 1;
        let tpoc = ((r_min + poc as i64) as f64 + 0.5) * row;
        let tvah = ((r_min + hi as i64) as f64 + 1.0) * row;
        let tval = (r_min + lo as i64) as f64 * row;
        let mut touch = [None; 6];
        if !developing {
            let from = times.partition_point(|t| *t < end);
            let mut levels = vec![tpoc, tvah, tval];
            if let Some(v) = &volume {
                levels.extend([v.poc_price, v.vah, v.val]);
            }
            for (k, price) in levels.into_iter().enumerate() {
                touch[k] = touch_hit(&times, &highs, &lows, from, price);
            }
        }
        sessions.push(Session {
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
            touch,
        });
    }
    if sessions.is_empty() {
        return None;
    }
    let closed: Vec<f64> = sessions.iter().filter(|s| !s.developing).map(|s| s.periods as f64).collect();
    let median_periods = if closed.is_empty() { options.period.nominal_ms() as f64 / block_ms as f64 } else { median(&closed) };
    let max_total = sessions.iter().filter_map(|s| s.volume.as_ref()).map(|v| v.max_total).fold(0.0, f64::max);
    let max_delta = sessions.iter().filter_map(|s| s.volume.as_ref()).map(|v| v.max_delta).fold(0.0, f64::max);
    Some(Profiles { row, row_ticks, block_ms, median_periods: median_periods.max(1.0), max_total, max_delta, sessions })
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
        assert_eq!(value_area(&[5.0, 5.0, 5.0, 5.0], 70.0), (1, 1, 2));
    }

    #[test]
    fn value_area_grows_toward_the_heavier_neighbour_and_stops_short_of_the_target() {
        // total 20, target 70% = 14: poc 6 (index 2), then 5 (index 1) = 11, then 4 (index 3) would make 15, so it stops.
        assert_eq!(value_area(&[1.0, 5.0, 6.0, 4.0, 4.0], 70.0), (2, 1, 2));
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
        let p = build(&bars, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let v = p.sessions[0].volume.as_ref().unwrap();
        assert!(!v.from_footprint);
        assert!((v.sum_buy + v.sum_sell - 24.0 * 10.0).abs() < 1e-6);
        assert!((v.sum_buy - v.sum_sell).abs() < 1e-6, "twelve up bars and twelve down bars of the same size");
        assert!(v.va_lo <= v.poc && v.poc <= v.va_hi);
    }

    #[test]
    fn a_footprint_stands_for_a_session_only_where_it_spans_it() {
        let bars = hourly(2);
        let levels = [(100.0, 4.0, 1.0), (105.0, 1.0, 3.0)];
        let day0: Vec<Flow> = bars.iter().filter(|c| c.open_time < 20_001 * DAY).map(|c| Flow { time: c.open_time, levels: &levels }).collect();
        let options = Options { row_ticks: 5.0, ..Options::default() };
        let p = build(&bars, HOUR, 1.0, &day0, &options).unwrap();
        let (first, second) = (p.sessions[0].volume.as_ref().unwrap(), p.sessions[1].volume.as_ref().unwrap());
        assert!(first.from_footprint, "every bar of the first day has levels");
        assert_eq!(first.sum_buy, 24.0 * 5.0);
        assert_eq!(first.sum_sell, 24.0 * 4.0);
        assert!(!second.from_footprint, "the second day has none, so it is estimated");
        // asking for the bars' estimate ignores the footprint
        let p = build(&bars, HOUR, 1.0, &day0, &Options { source: Source::Bars, ..options }).unwrap();
        assert!(!p.sessions[0].volume.as_ref().unwrap().from_footprint);
        // and nothing is built when the side profile is off
        let p = build(&bars, HOUR, 1.0, &day0, &Options { side: Side::Off, ..Options::default() }).unwrap();
        assert!(p.sessions.iter().all(|s| s.volume.is_none()));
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
                assert!(held as f64 <= (total as f64 * 0.7).max(s.max_count as f64), "the value area holds no more than its share");
                let v = s.volume.as_ref().unwrap();
                assert!(v.va_lo <= v.poc && v.poc <= v.va_hi);
                assert!(v.val <= v.poc_price && v.poc_price <= v.vah, "{} {} {}", v.val, v.poc_price, v.vah);
            }
        }
    }
}
