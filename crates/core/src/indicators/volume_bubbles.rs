//! Volume Bubble Delta: a bubble on each price bin of each bar that traded
//! enough, as large as the square root of the bin's volume over the largest
//! bin's in the scaling window, in one of two modes:
//!
//! * Volume: a bin is drawn when its volume (bought plus sold) reaches the
//!   threshold share of the window's largest bin volume.
//! * Delta: a bin is drawn when its delta (bought less sold) reaches the
//!   threshold share of the window's largest absolute delta; the bubble is a
//!   pie of its bought and sold shares, still sized by its volume.
//!
//! The window is the bars on screen, each bar's UTC day or week, or the last
//! `lookback` bars up to the last one on screen. Its largest is of every price
//! in it, or, as the reference weighs it, of the prices on screen alone, so
//! that zooming in on prices shows more bubbles. Bars and bins just off screen
//! whose bubble could reach in are drawn and counted too.

use std::ops::Range;

use crate::time::DAY;

/// One bar's bins: its open time and `(price, bought, sold)` a level.
#[derive(Clone, Copy, Debug)]
pub struct BarBins<'a> {
    pub time: i64,
    pub levels: &'a [(f64, f64, f64)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Volume,
    Delta,
}

/// What a bubble is sized against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    /// The bars and prices on screen.
    Visible,
    /// The bar's UTC day.
    Daily,
    /// The bar's week, Monday 00:00 UTC on.
    Weekly,
    /// The last this many bars up to the last bar on screen.
    Lookback(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub mode: Mode,
    /// The largest bubble's radius, in pixels.
    pub size: f64,
    /// Percent of the window's largest a bin must reach.
    pub threshold: f64,
    pub scale: Scale,
    /// The window's largest of the prices on screen alone (the reference's way), not of every price.
    pub screen_prices: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { mode: Mode::Volume, size: 25.0, threshold: 30.0, scale: Scale::Visible, screen_prices: false }
    }
}

/// A bin drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bubble {
    /// Index into the bars.
    pub bar: usize,
    pub price: f64,
    pub buy: f64,
    pub sell: f64,
    /// In pixels.
    pub radius: f64,
}

/// The largest bin volume and the largest absolute bin delta.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Peak {
    pub volume: f64,
    pub delta: f64,
}

/// A bin's bought and sold, where both are numbers no less than zero and their sum is finite.
fn sides(&(price, buy, sell): &(f64, f64, f64)) -> Option<(f64, f64, f64)> {
    (price.is_finite() && buy.is_finite() && sell.is_finite() && buy >= 0.0 && sell >= 0.0 && (buy + sell).is_finite()).then_some((price, buy, sell))
}

/// The largest bin over `bars` with a price from `low` to `high`.
pub fn peak(bars: &[BarBins<'_>], low: f64, high: f64) -> Peak {
    let mut p = Peak::default();
    for bar in bars {
        for (price, buy, sell) in bar.levels.iter().filter_map(sides) {
            if price < low || price > high {
                continue;
            }
            p.volume = p.volume.max(buy + sell);
            p.delta = p.delta.max((buy - sell).abs());
        }
    }
    p
}

/// The UTC day or week (Monday on) a time in milliseconds falls in.
pub(crate) fn period(time: i64, weekly: bool) -> Range<i64> {
    let day = time.div_euclid(DAY);
    let first = if weekly { day - (day + 3).rem_euclid(7) } else { day };
    let days = if weekly { 7 } else { 1 };
    first * DAY..(first + days) * DAY
}

/// The bubbles of the bars in `shown` (bars oldest first), the prices on
/// screen running from `low` to `high`, both already widened by a bubble's
/// reach.
pub fn build(bars: &[BarBins<'_>], shown: Range<usize>, low: f64, high: f64, o: &Options) -> Vec<Bubble> {
    let shown = shown.start.min(bars.len())..shown.end.min(bars.len());
    if shown.is_empty() || !(o.size > 0.0) {
        return Vec::new();
    }
    let share = if o.threshold.is_finite() { o.threshold.clamp(0.0, 100.0) / 100.0 } else { 0.0 };
    // The prices the window's largest is looked for among.
    let (weigh_low, weigh_high) = if o.screen_prices { (low, high) } else { (f64::NEG_INFINITY, f64::INFINITY) };
    let whole = peak(&bars[shown.clone()], weigh_low, weigh_high);
    let mut periods: Vec<(Range<i64>, Peak)> = Vec::new();
    let mut out = Vec::new();
    for i in shown.clone() {
        let bar = &bars[i];
        let max = match o.scale {
            Scale::Visible => whole,
            Scale::Daily | Scale::Weekly => {
                let span = period(bar.time, o.scale == Scale::Weekly);
                match periods.iter().find(|(r, _)| *r == span) {
                    Some((_, p)) => *p,
                    None => {
                        let from = bars.partition_point(|b| b.time < span.start);
                        let to = bars.partition_point(|b| b.time < span.end);
                        let p = peak(&bars[from..to], weigh_low, weigh_high);
                        periods.push((span, p));
                        p
                    }
                }
            }
            Scale::Lookback(n) => {
                if i == shown.start {
                    let end = shown.end;
                    periods.push((0..0, peak(&bars[end.saturating_sub(n.max(1))..end], weigh_low, weigh_high)));
                }
                periods[0].1
            }
        };
        if !(max.volume > 0.0) {
            continue;
        }
        let floor = match o.mode {
            Mode::Volume => share * max.volume,
            Mode::Delta => share * max.delta,
        };
        for (price, buy, sell) in bar.levels.iter().filter_map(sides) {
            if price < low || price > high {
                continue;
            }
            let total = buy + sell;
            let kept = match o.mode {
                Mode::Volume => floor <= total,
                Mode::Delta => (buy - sell).abs() >= floor,
            };
            if !kept {
                continue;
            }
            let radius = (total / max.volume).sqrt() * o.size;
            if radius.is_finite() && radius >= 0.0 {
                out.push(Bubble { bar: i, price, buy, sell, radius });
            }
        }
    }
    out
}

/// The first bar whose bins weigh in on the bubbles of the bars in `shown`:
/// the first shown on a scale of the bars on screen; the first of its UTC day
/// or week on a daily or weekly scale; the first of the lookback, where that
/// is further back. Bars binned two ways are put on one grid from here on, so
/// how far the chart is zoomed in does not change the grid they are weighed on.
pub fn reach_start(bars: &[BarBins<'_>], shown: Range<usize>, scale: Scale) -> usize {
    let shown = shown.start.min(bars.len())..shown.end.min(bars.len());
    if shown.is_empty() {
        return shown.start;
    }
    match scale {
        Scale::Visible => shown.start,
        Scale::Daily | Scale::Weekly => {
            let span = period(bars[shown.start].time, scale == Scale::Weekly);
            bars.partition_point(|b| b.time < span.start)
        }
        Scale::Lookback(n) => shown.end.saturating_sub(n.max(1)).min(shown.start),
    }
}

/// Levels joined into rows `bin` wide, each at its row's floor: finer bins put
/// on a coarser grid, so bars binned two ways can be weighed against each other.
pub fn regroup(levels: &[(f64, f64, f64)], bin: f64) -> Vec<(f64, f64, f64)> {
    let mut out: Vec<(f64, f64, f64)> = Vec::new();
    for &(price, buy, sell) in levels {
        let row = (price / bin + 1e-9).floor() * bin;
        match out.iter_mut().find(|r| (r.0 - row).abs() < bin * 1e-6) {
            Some(r) => {
                r.1 += buy;
                r.2 += sell;
            }
            None => out.push((row, buy, sell)),
        }
    }
    out
}

/// A bubble's figure as the reference writes it: rounded, then in thousands
/// (K), millions (M), billions (B) or trillions (T), whole where it comes out whole.
pub fn label(value: f64) -> String {
    let v = value.round();
    if v == 0.0 {
        return "0".to_string();
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let a = v.abs();
    let k = ((a.log10() / 3.0) as i64).clamp(0, 4);
    let scaled = (a / 1000f64.powi(k as i32)).round();
    let unit = ["", "K", "M", "B", "T"][k as usize];
    format!("{sign}{scaled:.0}{unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(time: i64, levels: &[(f64, f64, f64)]) -> (i64, Vec<(f64, f64, f64)>) {
        (time, levels.to_vec())
    }

    fn view(bars: &[(i64, Vec<(f64, f64, f64)>)]) -> Vec<BarBins<'_>> {
        bars.iter().map(|(t, l)| BarBins { time: *t, levels: l }).collect()
    }

    #[test]
    fn volume_mode_keeps_bins_over_the_threshold_of_the_largest_sized_by_the_square_root() {
        let held = [bar(0, &[(100.0, 60.0, 40.0), (101.0, 10.0, 15.0), (102.0, 20.0, 5.0)]), bar(60, &[(100.0, 30.0, 6.0)])];
        let bars = view(&held);
        let o = Options { size: 20.0, threshold: 30.0, ..Options::default() };
        let out = build(&bars, 0..2, 0.0, 1000.0, &o);
        // The largest bin is 100; 30% of it is 30: 25 is left out, 36 kept.
        let got: Vec<(usize, f64, f64)> = out.iter().map(|b| (b.bar, b.price, b.radius)).collect();
        assert_eq!(got, vec![(0, 100.0, 20.0), (1, 100.0, 0.36f64.sqrt() * 20.0)]);
    }

    #[test]
    fn delta_mode_weighs_the_delta_but_sizes_by_the_volume() {
        let held = [bar(0, &[(100.0, 50.0, 50.0), (101.0, 40.0, 0.0), (102.0, 5.0, 25.0)])];
        let bars = view(&held);
        let o = Options { mode: Mode::Delta, size: 10.0, threshold: 50.0, scale: Scale::Visible, screen_prices: false };
        let out = build(&bars, 0..1, 0.0, 1000.0, &o);
        // The largest delta is 40, so 20 is the floor: 0 is out, 40 and -20 in; the largest volume is 100.
        let got: Vec<(f64, f64)> = out.iter().map(|b| (b.price, b.radius)).collect();
        assert_eq!(got, vec![(101.0, 0.4f64.sqrt() * 10.0), (102.0, 0.3f64.sqrt() * 10.0)]);
    }

    #[test]
    fn only_the_prices_on_screen_count_toward_the_largest() {
        let held = [bar(0, &[(100.0, 10.0, 0.0), (500.0, 1000.0, 0.0)])];
        let bars = view(&held);
        let out = build(&bars, 0..1, 50.0, 150.0, &Options { size: 10.0, screen_prices: true, ..Options::default() });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].radius, 10.0, "the off-screen 1000 neither shows nor shrinks the 10");
        // Weighed against every price instead, the 1000 off screen is the largest: not shown, but the 10 is a hundredth of it.
        let all = build(&bars, 0..1, 50.0, 150.0, &Options { size: 10.0, threshold: 0.0, ..Options::default() });
        assert_eq!((all.len(), all[0].radius), (1, 0.01f64.sqrt() * 10.0));
    }

    #[test]
    fn a_daily_window_weighs_each_bar_against_its_own_day_on_screen_or_not() {
        let held = [bar(DAY - 60, &[(100.0, 100.0, 0.0)]), bar(DAY, &[(100.0, 10.0, 0.0)]), bar(DAY + 60, &[(100.0, 40.0, 0.0)])];
        let bars = view(&held);
        let o = Options { size: 10.0, threshold: 0.0, scale: Scale::Daily, ..Options::default() };
        let out = build(&bars, 2..3, 0.0, 1000.0, &o);
        assert_eq!(out[0].radius, 10.0, "40 is its day's largest; the 100 of the day before does not count");
        let visible = build(&bars, 1..3, 0.0, 1000.0, &Options { scale: Scale::Visible, ..o });
        assert_eq!(visible.iter().map(|b| b.radius).collect::<Vec<_>>(), vec![0.25f64.sqrt() * 10.0, 10.0]);
        let back = build(&bars, 2..3, 0.0, 1000.0, &Options { scale: Scale::Lookback(3), ..o });
        assert_eq!(back[0].radius, 0.4f64.sqrt() * 10.0, "three bars back reach the 100");
    }

    #[test]
    fn finer_bins_join_onto_a_coarser_grid_floor_to_floor() {
        let joined = regroup(&[(100.0, 1.0, 2.0), (102.5, 3.0, 0.0), (105.0, 0.5, 0.5), (107.5, 0.0, 1.0)], 5.0);
        assert_eq!(joined, vec![(100.0, 4.0, 2.0), (105.0, 0.5, 1.5)]);
    }

    #[test]
    fn the_bars_weighed_reach_back_to_the_scale_s_own_start_however_far_in_the_chart_is() {
        let held = [bar(DAY - 60, &[]), bar(DAY, &[]), bar(DAY + 60, &[]), bar(DAY + 120, &[]), bar(DAY + 180, &[])];
        let bars = view(&held);
        // Zoomed in on the last bar: its day still began at the second.
        assert_eq!(reach_start(&bars, 4..5, Scale::Daily), 1);
        assert_eq!(reach_start(&bars, 2..5, Scale::Daily), 1, "zoomed out within the day: the same");
        assert_eq!(reach_start(&bars, 4..5, Scale::Visible), 4);
        assert_eq!(reach_start(&bars, 4..5, Scale::Lookback(3)), 2);
        assert_eq!(reach_start(&bars, 1..5, Scale::Lookback(2)), 1, "the shown bars are weighed too");
        // 1970-01-02 (a Friday) is in the week that began on Monday 29 December 1969, before the first bar.
        assert_eq!(reach_start(&bars, 4..5, Scale::Weekly), 0);
    }

    #[test]
    fn a_week_starts_on_monday() {
        // 1970-01-01 was a Thursday: its week began on Monday 29 December 1969.
        assert_eq!(period(0, true), -3 * DAY..4 * DAY);
        assert_eq!(period(4 * DAY, true), 4 * DAY..11 * DAY);
        assert_eq!(period(DAY + 5, false), DAY..2 * DAY);
    }

    #[test]
    fn a_figure_is_rounded_then_put_in_thousands() {
        assert_eq!((label(0.4), label(25.6), label(1543.0), label(1_500_000.0), label(-2400.0)), ("0".into(), "26".into(), "2K".into(), "2M".into(), "-2K".into()));
    }
}
