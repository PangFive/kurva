//! The fixed range volume profile (the `vprofile` drawing): volume, buys and
//! sells by price between two times, its value area and its VWAP; and the live
//! trade tape laid over a footprint row, which the profiles read.
//!
//! The chart's own bars say how much traded: each is made of the finer candles
//! the page fetched where they reach, and of what those leave out, so a candle
//! fetched a while ago never stands for the bar it has become. Who traded at
//! which price comes from the footprint row of a bar, then from the separate
//! order-flow feed, then from the candles' own buyers.

use std::collections::{BTreeMap, BTreeSet};

use muara_core::indicators::live_flow::{row_key, uncovered_volume, BarFlow, Coverage, Level, LiveFlow, Print, COVERED_SHARE};
use muara_core::time::HOUR;
use muara_core::value_area::{poc_centered, value_area};
use muara_core::{Candle, ChartTimeframe};

use crate::chart::FrvpFlowBar;
use crate::color::Color;
use crate::drawings::{DrawingStyle, Placed, VolumeProfileData, VpGrouping, VpProfileType, VpRow};
use crate::footprint;
use crate::paint::{Align, Baseline, Frame, Rect};
use crate::theme::Theme;

/// The most price rows one profile is cut into.
pub(crate) const MAX_VP_ROWS: usize = 2_000;

/// What a profile is worked out from.
pub(crate) struct Input<'a> {
    /// The chart's bars, oldest first, the forming one last.
    pub bars: &'a [Candle],
    /// The forming bar's open time.
    pub live_from: Option<i64>,
    /// The two times of the drawing, earlier first, and where they stand in bars.
    pub times: (i64, i64),
    pub slots: (f64, f64),
    /// When the last bar ends.
    pub last_end: i64,
    pub footprint: &'a [footprint::Bar],
    pub sub_1m: &'a [Candle],
    pub sub_5m: &'a [Candle],
    pub flow: &'a [FrvpFlowBar],
    pub tick: f64,
}

/// A candle of the range, its `[start, end)` time span within `[from, to)`, and
/// the index into `fp_bars` if its chart bar had a non-empty footprint row.
struct Piece {
    candle: Candle,
    start: i64,
    end: i64,
    fp_idx: Option<usize>,
}

/// A chart bar with a non-empty footprint row, its end time, the row, and whether
/// the row holds nearly all (`>= COVERED_SHARE`, 90%) of the bar's volume.
type FpBar<'a> = (Candle, i64, &'a footprint::Bar, bool);

/// Merge `[start, end)` intervals into sorted, disjoint spans.
fn merge_spans(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.retain(|&(a, b)| b > a);
    spans.sort_unstable();
    spans.dedup_by(|next, last| {
        let joins = next.0 <= last.1;
        if joins {
            last.1 = last.1.max(next.1);
        }
        joins
    });
    spans
}

/// Milliseconds of `[a, b)` covered by sorted, disjoint `spans`.
fn overlap_ms(a: i64, b: i64, spans: &[(i64, i64)]) -> i64 {
    if b <= a || spans.is_empty() {
        return 0;
    }
    let mut k = spans.partition_point(|s| s.1 <= a);
    let mut total = 0_i64;
    while k < spans.len() && spans[k].0 < b {
        total += (b.min(spans[k].1) - a.max(spans[k].0)).max(0);
        k += 1;
    }
    total
}

/// The candles of the range in time order, the chart bars in it with a footprint row,
/// and the chart-bar time slots `(start, end, fp_idx)` used to measure bar coverage.
#[allow(clippy::type_complexity)]
fn pieces<'a>(input: &Input<'a>) -> (Vec<Piece>, Vec<FpBar<'a>>, Vec<(i64, i64, Option<usize>)>, i64, i64) {
    let bars = input.bars;
    let (t_a, t_b) = input.times;
    let first = input.slots.0.ceil().max(0.0) as usize;
    let last = if input.slots.1 < 0.0 || bars.is_empty() { None } else { Some((input.slots.1.floor() as usize).min(bars.len() - 1)) };
    let range = last.filter(|l| *l >= first).map(|l| (first, l));
    let end_of = |i: usize| bars.get(i + 1).map_or(input.last_end, |b| b.open_time);
    let from = match range {
        Some((i0, _)) if i0 > 0 => bars[i0].open_time.max(t_a),
        _ => t_a,
    };
    let to = range.map_or(t_b + 1, |(_, i1)| end_of(i1));

    let newest = input.last_end.min(to);
    let one = input.sub_1m.first().is_some_and(|c| from >= c.open_time - 60_000 && newest - from <= 16 * HOUR);
    let (sub, sub_ms) = if one { (input.sub_1m, 60_000) } else { (input.sub_5m, 5 * 60_000) };
    let within = |a: i64, b: i64| {
        let i = sub.partition_point(|c| c.open_time < a);
        &sub[i..i + sub[i..].partition_point(|c| c.open_time < b)]
    };

    let mut out = Vec::new();
    let mut fp_bars = Vec::new();
    let mut bar_slots = Vec::new();
    // Finer candles from before the chart's own bars begin.
    let chart_from = bars.first().map_or(to, |b| b.open_time);
    let before_end = to.min(chart_from);
    out.extend(within(from, before_end).iter().map(|c| Piece {
        candle: *c,
        start: c.open_time.max(from),
        end: (c.open_time + sub_ms).min(before_end),
        fp_idx: None,
    }));

    let Some((i0, i1)) = range else {
        bar_slots.extend(out.iter().map(|p| (p.start, p.end, p.fp_idx)));
        return (out, fp_bars, bar_slots, from, to);
    };
    for i in i0..=i1 {
        let bar = bars[i];
        let end = end_of(i);
        let row = input.footprint.binary_search_by_key(&bar.open_time, |f| f.time).ok().map(|k| &input.footprint[k]).filter(|f| !f.levels.is_empty());
        let fp_idx = row.map(|row| {
            let fp_vol: f64 = row.levels.iter().map(|l| l.1.max(0.0) + l.2.max(0.0)).sum();
            let full_fp = bar.volume > 0.0 && fp_vol >= COVERED_SHARE * bar.volume;
            fp_bars.push((bar, end, row, full_fp));
            fp_bars.len() - 1
        });
        bar_slots.push((bar.open_time.max(from), end.min(to), fp_idx));
        let finer = if sub_ms <= end - bar.open_time { within(bar.open_time, end) } else { &[] };
        if finer.is_empty() {
            out.push(Piece { candle: bar, start: bar.open_time.max(from), end: end.min(to), fp_idx });
            continue;
        }
        let (mut volume, mut taker) = (0.0, Some(0.0));
        for c in finer {
            volume += c.volume.max(0.0);
            taker = taker.zip(c.taker_buy.filter(|b| *b >= 0.0)).map(|(a, b)| a + b);
        }
        out.extend(finer.iter().map(|c| Piece {
            candle: *c,
            start: c.open_time.max(from),
            end: (c.open_time + sub_ms).min(end).min(to),
            fp_idx,
        }));
        // What the finer candles had not seen yet: a fetch gone stale, or the minutes since.
        let rest = bar.volume - volume;
        if rest > bar.volume * 1e-6 {
            let after = finer.last().map_or(bar.open_time, |c| c.open_time + sub_ms).min(end - 1);
            let taker_buy = bar.taker_buy.zip(taker).map(|(all, had)| (all - had).clamp(0.0, rest));
            out.push(Piece {
                candle: Candle { open_time: after, volume: rest, taker_buy, ..bar },
                start: after.max(from),
                end: end.min(to),
                fp_idx,
            });
        }
    }
    (out, fp_bars, bar_slots, from, to)
}

/// The price rows of a profile.
struct Bins {
    r0: i64,
    row: f64,
    /// Real per-price bought volume.
    buy: Vec<f64>,
    /// Real per-price sold volume.
    sell: Vec<f64>,
    /// Uncovered volume completed from OHLCV bars (estimate; contributes NO delta).
    est: Vec<f64>,
    /// Buys less sells where the price of each trade is known.
    delta: Vec<f64>,
}

impl Bins {
    fn at(&self, price: f64) -> usize {
        ((price / self.row + 1e-9).floor() as i64 - self.r0).clamp(0, self.buy.len() as i64 - 1) as usize
    }

    /// Uncovered bar volume spread evenly over the rows a candle spans (volume only, no delta).
    fn spread_est(&mut self, low: f64, high: f64, vol: f64) {
        if !(vol > 0.0 && vol.is_finite()) {
            return;
        }
        let (a, b) = (self.at(low.min(high)), self.at(low.max(high)));
        let share = vol / (b - a + 1) as f64;
        for r in a..=b {
            self.est[r] += share;
        }
    }

    /// Volume traded between two prices: the row it falls in, or shared by how much of each row it covers.
    fn level(&mut self, lo: f64, hi: f64, buy: f64, sell: f64) {
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        if hi - lo <= self.row * 1.05 {
            let r = self.at((lo + hi) * 0.5);
            self.buy[r] += buy;
            self.sell[r] += sell;
            self.delta[r] += buy - sell;
            return;
        }
        let span = (hi - lo).max(1e-9);
        for r in self.at(lo)..=self.at(hi) {
            let bottom = (self.r0 + r as i64) as f64 * self.row;
            let share = (hi.min(bottom + self.row) - lo.max(bottom)).max(0.0) / span;
            self.buy[r] += buy * share;
            self.sell[r] += sell * share;
            self.delta[r] += (buy - sell) * share;
        }
    }
}

/// A traded amount as the profile counts it: nothing where negative or not finite.
fn amount(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

/// The profile of the range, its rows placed by `y` and its VWAP's points by `x`.
#[cfg(test)]
pub(crate) fn compute(input: &Input<'_>, style: &DrawingStyle, y: &dyn Fn(f64) -> f32, x: &dyn Fn(i64) -> Option<f32>) -> Option<VolumeProfileData> {
    compute_with_coverage(input, style, y, x).map(|(vp, _)| vp)
}

/// `compute` alongside real per-price delta & volume coverage for the range.
pub(crate) fn compute_with_coverage(
    input: &Input<'_>,
    style: &DrawingStyle,
    y: &dyn Fn(f64) -> f32,
    x: &dyn Fn(i64) -> Option<f32>,
) -> Option<(VolumeProfileData, Coverage)> {
    let (pieces, fp_bars, bar_slots, from, to) = pieces(input);

    // Exclude the order-flow feed only where a footprint row holds nearly all (>= `COVERED_SHARE`, 90%) of the
    // bar's volume, and never over the forming bar. Prorate feed bars straddling the range edges.
    let full_held: Vec<(i64, i64)> = fp_bars.iter().filter(|h| h.3).map(|h| (h.0.open_time, h.1)).collect();
    struct FeedSlice<'a> {
        bar: &'a FrvpFlowBar,
        lo: i64,
        hi: i64,
        edge_frac: f64,
    }
    let feed: Vec<FeedSlice<'_>> = input
        .flow
        .iter()
        .filter_map(|f| {
            let dur = if f.dur_ms > 0 { f.dur_ms } else { 300_000 };
            let f_end = f.time + dur;
            if !(f_end > from && f.time < to) || input.live_from.is_some_and(|live| f_end > live) {
                return None;
            }
            let k = full_held.partition_point(|h| h.0 <= f.time);
            let blocked = (k > 0 && f.time < full_held[k - 1].1) || (k < full_held.len() && full_held[k].0 < f_end);
            if blocked {
                return None;
            }
            let lo = f.time.max(from);
            let hi = f_end.min(to);
            (hi > lo).then(|| FeedSlice { bar: f, lo, hi, edge_frac: (hi - lo) as f64 / dur as f64 })
        })
        .collect();

    let feed_spans = merge_spans(feed.iter().map(|f| (f.lo, f.hi)).collect());
    // A partial footprint row (< `COVERED_SHARE` of bar volume) defers to the order-flow feed wherever the feed
    // covers that bar; otherwise (e.g. forming bar or no feed) it stays active.
    let used_fp: Vec<bool> = fp_bars
        .iter()
        .map(|(bar, end, _, full)| *full || overlap_ms(bar.open_time.max(from), (*end).min(to), &feed_spans) == 0)
        .collect();

    let (mut p_min, mut p_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut reach = |lo: f64, hi: f64| {
        if lo.is_finite() && lo < p_min {
            p_min = lo;
        }
        if hi.is_finite() && hi > p_max {
            p_max = hi;
        }
    };
    for p in &pieces {
        reach(p.candle.low, p.candle.high);
    }
    for f in &feed {
        for &(lo, hi, _, _) in &f.bar.levels {
            if lo > 0.0 && hi > 0.0 {
                reach(lo, hi);
            }
        }
    }
    for (idx, (_, _, row, _)) in fp_bars.iter().enumerate() {
        if !used_fp[idx] {
            continue;
        }
        for &(price, _, _) in &row.levels {
            if price > 0.0 {
                reach(price, price);
            }
        }
    }
    if !(p_max > p_min && p_min.is_finite() && p_max.is_finite()) {
        return None;
    }

    let tick = input.tick;
    let row = match style.vp_grouping.unwrap_or_default() {
        VpGrouping::Manual => {
            let raw = tick.max(style.vp_manual_ticks.unwrap_or(100) as f64 * tick);
            crate::visible_profile::clamp_row_size(raw, tick, p_min, p_max, MAX_VP_ROWS)
        }
        VpGrouping::Auto => crate::visible_profile::auto_row_size(tick, p_min, p_max, MAX_VP_ROWS),
    };
    if !(row.is_finite() && row > 0.0) {
        return None;
    }
    let r0 = (p_min / row + 1e-9).floor() as i64;
    let n = ((p_max / row + 1e-9).floor() as i64 - r0 + 1).max(1) as usize;
    let mut bins = Bins { r0, row, buy: vec![0.0; n], sell: vec![0.0; n], est: vec![0.0; n], delta: vec![0.0; n] };
    let mut fp_real_vol = vec![0.0; fp_bars.len()];

    for (idx, (bar, _, fp, _)) in fp_bars.iter().enumerate() {
        if !used_fp[idx] {
            continue;
        }
        let (mut had_buy, mut had_sell) = (0.0, 0.0);
        for &(price, buy, sell) in &fp.levels {
            let (buy, sell) = (amount(buy), amount(sell));
            if buy + sell > 0.0 && price.is_finite() {
                bins.level(price, price, buy, sell);
                had_buy += buy;
                had_sell += sell;
            }
        }
        fp_real_vol[idx] = had_buy + had_sell;
        let rest = uncovered_volume(bar.volume, had_buy, had_sell);
        if rest > 0.0 {
            bins.spread_est(bar.low, bar.high, rest);
        }
    }

    // Compare feed and candles only over their overlapping time, prorating both at range/bar edges.
    let candle_spans = merge_spans(
        pieces
            .iter()
            .filter(|p| !p.fp_idx.is_some_and(|idx| used_fp[idx]))
            .map(|p| (p.start, p.end))
            .collect(),
    );
    let mut of_candles = 0.0;
    let mut uncov: Vec<f64> = Vec::with_capacity(pieces.len());
    for p in &pieces {
        if p.fp_idx.is_some_and(|idx| used_fp[idx]) {
            uncov.push(0.0);
            continue;
        }
        let dur = (p.end - p.start).max(0);
        let frac = if dur > 0 { overlap_ms(p.start, p.end, &feed_spans) as f64 / dur as f64 } else { 0.0 };
        of_candles += p.candle.volume.max(0.0) * frac;
        uncov.push((1.0 - frac).clamp(0.0, 1.0));
    }
    let mut of_feed = 0.0;
    let mut active_feed_raw = Vec::new();
    for f in &feed {
        let f_dur = (f.hi - f.lo).max(1);
        let ov_frac = overlap_ms(f.lo, f.hi, &candle_spans) as f64 / f_dur as f64;
        let mut slice_vol = 0.0;
        for &(lo, hi, buy, sell) in &f.bar.levels {
            let (buy, sell) = (amount(buy), amount(sell));
            if !(lo > 0.0 && hi > 0.0 && buy + sell > 0.0) {
                continue;
            }
            let (b, s) = (buy * f.edge_frac, sell * f.edge_frac);
            slice_vol += b + s;
            bins.level(lo, hi, b, s);
        }
        if slice_vol > 0.0 {
            active_feed_raw.push((f.lo, f.hi));
        }
        of_feed += slice_vol * ov_frac;
    }
    let active_feed_spans = merge_spans(active_feed_raw);
    let scale = if of_candles > 0.0 && of_feed > 0.0 { (of_feed / of_candles).clamp(0.5, 25.0) } else { 1.0 };
    for (p, &rem) in pieces.iter().zip(&uncov) {
        if !(rem > 1e-9) {
            continue;
        }
        let k = &p.candle;
        bins.spread_est(k.low, k.high, k.volume.max(0.0) * rem * scale);
    }

    let bars_total = bar_slots.len();
    let bars_covered = bar_slots
        .iter()
        .filter(|&&(s, e, fp_idx)| fp_idx.is_some_and(|idx| used_fp[idx] && fp_real_vol[idx] > 0.0 && (!(fp_bars[idx].0.volume > 0.0 && fp_bars[idx].0.volume.is_finite()) || fp_real_vol[idx] >= fp_bars[idx].0.volume * COVERED_SHARE)) || overlap_ms(s, e, &active_feed_spans) > 0)
        .count();

    let (mut cum_pv, mut cum_v) = (0.0, 0.0);
    let mut vwap = (p_min + p_max) / 2.0;
    let mut vwap_pts = Vec::with_capacity(pieces.len());
    for p in &pieces {
        let k = &p.candle;
        let tp = (k.high + k.low + k.close) / 3.0;
        let v = k.volume.max(0.0);
        cum_pv += tp * v;
        cum_v += v;
        let now = if cum_v > 0.0 { cum_pv / cum_v } else { tp };
        if now.is_finite() {
            vwap = now;
            if let Some(px) = x(k.open_time) {
                let py = y(now);
                if px.is_finite() && py.is_finite() {
                    vwap_pts.push((px, py));
                }
            }
        }
    }

    finish(&bins, style.vp_va_pct.unwrap_or(70.0).clamp(30.0, 95.0), y, vwap, vwap_pts, bars_covered, bars_total)
}

/// The rows that traded, their point of control and value area, as the drawing paints them, plus delta/volume coverage.
fn finish(
    bins: &Bins,
    pct: f64,
    y: &dyn Fn(f64) -> f32,
    vwap: f64,
    vwap_pts: Vec<(f32, f32)>,
    bars_covered: usize,
    bars_total: usize,
) -> Option<(VolumeProfileData, Coverage)> {
    let n = bins.buy.len();
    let row_vol = |r: usize| bins.buy[r] + bins.sell[r] + bins.est[r];
    let traded: Vec<usize> = (0..n).filter(|&r| row_vol(r) > 0.0).collect();
    let (first, last) = (*traded.first()?, *traded.last()?);
    let (mut total_vol, mut volume_covered, mut net_delta, mut max_vol, mut max_abs_delta) = (0.0, 0.0, 0.0, 0.0f64, 0.0f64);
    for &r in &traded {
        let real = bins.buy[r] + bins.sell[r];
        let vol = real + bins.est[r];
        total_vol += vol;
        volume_covered += real;
        net_delta += bins.delta[r];
        max_vol = max_vol.max(vol);
        max_abs_delta = max_abs_delta.max(bins.delta[r].abs());
    }
    if total_vol <= 0.0 || max_vol <= 0.0 {
        return None;
    }

    // The value area reads every row from the lowest traded to the highest, the
    // untraded ones between as zero.
    let vols: Vec<f64> = (first..=last).map(row_vol).collect();
    let poc = poc_centered(&vols);
    let (va_lo, va_hi) = value_area(&vols, poc, pct / 100.0);
    let price_of = |r: usize| (bins.r0 + r as i64) as f64 * bins.row;
    let (poc_r, va_lo_r, va_hi_r) = (first + poc, first + va_lo, first + va_hi);
    let poc_price = price_of(poc_r) + bins.row / 2.0;
    let val_price = price_of(va_lo_r);
    let vah_price = price_of(va_hi_r) + bins.row;

    let rows = traded
        .iter()
        .map(|&r| VpRow {
            top: y(price_of(r) + bins.row),
            bottom: y(price_of(r)),
            vol: row_vol(r),
            buy: bins.buy[r],
            sell: bins.sell[r],
            delta: bins.delta[r],
            in_va: r >= va_lo_r && r <= va_hi_r,
            is_poc: r == poc_r,
        })
        .collect();

    let coverage = Coverage {
        bars_covered,
        bars_total,
        volume_covered,
        volume_total: total_vol,
        estimated_source: false,
    };

    Some((
        VolumeProfileData {
            rows,
            y_top: y(price_of(last) + bins.row),
            y_bot: y(price_of(first)),
            y_poc: y(poc_price),
            y_vah: y(vah_price),
            y_val: y(val_price),
            poc_price,
            vah_price,
            val_price,
            total_vol,
            real_vol: volume_covered,
            has_delta: volume_covered > 0.0,
            net_delta,
            max_vol,
            max_abs_delta,
            vwap,
            vwap_pts,
        },
        coverage,
    ))
}

/// Small coverage / estimated-volume note for a Fixed Range Volume Profile.
pub(crate) fn coverage_note(cov: &Coverage, vp_type: VpProfileType) -> Option<String> {
    match vp_type {
        VpProfileType::Volume => {
            if cov.estimated_pct() >= 0.5 {
                Some(format!("vol: {}% est.", cov.estimated_pct().round() as u32))
            } else {
                None
            }
        }
        VpProfileType::DeltaVol | VpProfileType::Delta | VpProfileType::BidAsk => {
            if !cov.has_real_delta() {
                if vp_type != VpProfileType::Delta && cov.estimated_pct() >= 0.5 {
                    Some(format!("\u{0394} needs trade data \u{b7} vol {}% est.", cov.estimated_pct().round() as u32))
                } else {
                    Some("\u{0394} needs trade data".to_string())
                }
            } else if vp_type != VpProfileType::Delta && cov.estimated_pct() >= 0.5 {
                Some(format!("\u{0394} {}/{} bars \u{b7} vol {}% est.", cov.bars_covered, cov.bars_total, cov.estimated_pct().round() as u32))
            } else {
                Some(format!("\u{0394} {}/{} bars", cov.bars_covered, cov.bars_total))
            }
        }
    }
}

/// Paint the coverage note above a fixed-range volume profile box (anchored to its time range).
pub(crate) fn paint_coverage_note(frame: &mut Frame, placed: &Placed<'_>, vp: &VolumeProfileData, cov: &Coverage, plot: Rect, theme: &Theme) {
    if placed.points.len() < 2 {
        return;
    }
    let (x0, x1) = (placed.points[0].0.min(placed.points[1].0), placed.points[0].0.max(placed.points[1].0));
    if x1 < plot.x || x0 > plot.right() {
        return;
    }
    let vp_type = placed.shape.style.vp_type.unwrap_or(VpProfileType::DeltaVol);
    let Some(note) = coverage_note(cov, vp_type) else { return };
    let note_font = (theme.font_px - 1.0).max(9.0);
    // The note slides left to end inside the panel when its box starts near the right edge.
    let note_w = note.chars().count() as f32 * note_font * 0.62;
    let bx = x0.max(plot.x + 4.0).min((plot.right() - 4.0 - note_w).max(plot.x + 4.0));
    let by = (vp.y_top - 4.0).max(plot.y + note_font + 2.0).min(plot.bottom() - 4.0);
    frame.text(bx, by, note, Color::hex(0x9f9fa8), Align::Left, Baseline::Bottom, note_font, Some(theme.background.with_alpha(205)), Some(plot));
}

/// A footprint bar with the tape laid over it: the history's row `held` (none
/// where the bar is the tape's alone) and the tape's trades added, on rows
/// `step` wide.
pub(crate) fn lay(held: Option<&footprint::Bar>, tape: &BarFlow, time: i64, step: f64) -> footprint::Bar {
    let step = if step > 0.0 && step.is_finite() { step } else { 1e-8 };
    let extra = held.is_none_or(|b| b.level_extra.len() == b.levels.len());
    let mut rows: BTreeMap<i64, (f64, Level)> = BTreeMap::new();
    if let Some(bar) = held {
        for (i, &(price, buy, sell)) in bar.levels.iter().enumerate() {
            let (buy_usd, sell_usd, buy_trades, sell_trades) = bar.level_extra.get(i).copied().unwrap_or_default();
            rows.entry(row_key(price, step)).or_insert((price, Level::default())).1.add(&Level { buy, sell, buy_usd, sell_usd, buy_trades, sell_trades });
        }
    }
    for (key, level) in tape.rows(step) {
        rows.entry(key).or_insert((key as f64 * step, Level::default())).1.add(&level);
    }
    let before: f64 = held.map_or(0.0, |b| b.levels.iter().map(|l| l.1 - l.2).sum());
    let (max, min) = (before + tape.max_delta, before + tape.min_delta);
    footprint::Bar {
        time,
        levels: rows.values().map(|(price, l)| (*price, l.buy, l.sell)).collect(),
        level_extra: if extra { rows.values().map(|(_, l)| (l.buy_usd, l.sell_usd, l.buy_trades, l.sell_trades)).collect() } else { Vec::new() },
        max_delta: held.map_or(max, |b| b.max_delta.max(max)),
        min_delta: held.map_or(min, |b| b.min_delta.min(min)),
        step: held.map(|b| b.step).filter(|s| *s > 0.0).unwrap_or(step),
    }
}

/// Footprint bars as the page sent them, where the tape has been laid over some:
/// `under` holds what stood at those times before, none where nothing did.
pub(crate) fn history<'a>(bars: &'a [footprint::Bar], under: &'a BTreeMap<i64, Option<footprint::Bar>>) -> impl Iterator<Item = &'a footprint::Bar> {
    bars.iter().filter_map(|b| under.get(&b.time).map_or(Some(b), Option::as_ref))
}

/// Puts the tape's bar at `time` into `bars`, over the history's row or in its
/// place as the join says; with nothing on the tape there, the history's row
/// back as it was. `step` is the row height where the history does not say.
pub(crate) fn lay_over(bars: &mut Vec<footprint::Bar>, under: &mut BTreeMap<i64, Option<footprint::Bar>>, tape: &LiveFlow, time: i64, step: f64) {
    if let Some(was) = under.remove(&time) {
        if let Ok(k) = bars.binary_search_by_key(&time, |b| b.time) {
            match was {
                Some(bar) => bars[k] = bar,
                None => {
                    bars.remove(k);
                }
            }
        }
    }
    let Some(flow) = tape.bar(time) else { return };
    let at = bars.binary_search_by_key(&time, |b| b.time);
    let was = at.ok().map(|k| bars[k].clone());
    let held = was.as_ref().filter(|_| !tape.covers(time));
    let step = was.as_ref().map(|b| b.step).filter(|s| *s > 0.0).unwrap_or(step);
    let bar = lay(held, flow, time, step);
    match at {
        Ok(k) => bars[k] = bar,
        Err(k) => bars.insert(k, bar),
    }
    under.insert(time, was);
}

/// The coins a row bar holds.
fn row_volume(bar: &footprint::Bar) -> f64 {
    bar.levels.iter().map(|l| l.1.max(0.0) + l.2.max(0.0)).sum()
}

/// Each row bar's time and volume, to tell afterwards which came in with more.
pub(crate) fn volumes<'a>(bars: impl Iterator<Item = &'a footprint::Bar>) -> BTreeMap<i64, f64> {
    bars.map(|b| (b.time, row_volume(b))).collect()
}

/// A trade tape over one set of history rows: the footprint's, or the bubbles'
/// own bins. The two are fetched apart, so each has its own tape and join.
pub(crate) struct Layer {
    pub tape: LiveFlow,
    /// What stood in the rows where the tape was laid over them.
    pub under: BTreeMap<i64, Option<footprint::Bar>>,
    /// Bars whose history row came in new, or with more, since the last join or,
    /// before any join, since the tape began.
    fresh: BTreeSet<i64>,
}

impl Layer {
    pub fn new(timeframe: ChartTimeframe) -> Self {
        Self { tape: LiveFlow::new(timeframe), under: BTreeMap::new(), fresh: BTreeSet::new() }
    }

    /// The history rows that were `was` (see `volumes`) are now `now`. Only a
    /// row new or holding more can stand for trades of the tape at the next join.
    pub fn note(&mut self, was: &BTreeMap<i64, f64>, now: &[footprint::Bar]) {
        let mut gone: BTreeSet<i64> = was.keys().copied().collect();
        for bar in now {
            gone.remove(&bar.time);
            let volume = row_volume(bar);
            if volume > 0.0 && was.get(&bar.time).is_none_or(|w| volume > w * (1.0 + 1e-9)) {
                self.fresh.insert(bar.time);
            }
        }
        for time in gone {
            self.fresh.remove(&time);
        }
    }

    /// Takes trades and says which bars to lay again, those the cap let go included.
    pub fn push(&mut self, prints: &[Print]) -> Vec<i64> {
        let joined = self.tape.join().is_some();
        let mut opens = BTreeSet::new();
        for print in prints {
            opens.extend(self.tape.push(*print));
        }
        // The first trade set the join: rows read before it hold none of the
        // tape's trades, so they stand for none of them at a later join.
        if !joined && self.tape.join().is_some() {
            self.fresh.clear();
        }
        opens.extend(self.tape.take_evicted());
        opens.into_iter().collect()
    }

    /// The history rows cover every trade before `at`. A tape bar is let go only
    /// where a row read since the last join replaces it: a bar the history has
    /// no newer row for keeps its trades. Says which bars to lay again.
    pub fn join(&mut self, at: i64) -> Vec<i64> {
        let held: Vec<i64> = self.tape.opens().chain(self.under.keys().copied()).collect();
        let fresh = std::mem::take(&mut self.fresh);
        self.tape.set_join_replacing(at, |open| fresh.contains(&open));
        held
    }

    /// Forgets the tape and its join. Says which bars to lay again.
    pub fn clear(&mut self) -> Vec<i64> {
        self.tape.clear();
        self.fresh.clear();
        self.under.keys().copied().collect()
    }

    /// The history rows are gone, and what stood under the tape with them.
    pub fn forget_rows(&mut self) {
        self.under.clear();
        self.fresh.clear();
    }

    pub fn lay(&mut self, bars: &mut Vec<footprint::Bar>, time: i64, step: f64) {
        lay_over(bars, &mut self.under, &self.tape, time, step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: i64 = 1_699_999_200_000;

    /// 300 hourly bars of 10 coins, 6 of them bought.
    fn hours() -> Vec<Candle> {
        (0..300_i64)
            .map(|i| Candle { open_time: BASE + i * HOUR, open: 100.0, high: 104.0, low: 96.0, close: 102.0, volume: 10.0, quote_volume: None, taker_buy: Some(6.0) })
            .collect()
    }

    /// The same trading as five-minute candles, up to bar `until`.
    fn fives(until: i64) -> Vec<Candle> {
        (0..until * 12).map(|i| Candle { open_time: BASE + i * 300_000, open: 100.0, high: 104.0, low: 96.0, close: 102.0, volume: 10.0 / 12.0, quote_volume: None, taker_buy: Some(0.5) }).collect()
    }

    fn profile_with_cov(bars: &[Candle], footprint: &[footprint::Bar], sub: &[Candle], flow: &[FrvpFlowBar]) -> (VolumeProfileData, Coverage) {
        let input = Input {
            bars,
            live_from: None,
            times: (BASE, BASE + (bars.len().saturating_sub(1)) as i64 * HOUR),
            slots: (0.0, bars.len().saturating_sub(1) as f64),
            last_end: BASE + bars.len() as i64 * HOUR,
            footprint,
            sub_1m: &[],
            sub_5m: sub,
            flow,
            tick: 0.5,
        };
        compute_with_coverage(&input, &DrawingStyle::default(), &|p| -(p as f32), &|_| Some(0.0)).expect("a profile")
    }

    fn profile(bars: &[Candle], footprint: &[footprint::Bar], sub: &[Candle], flow: &[FrvpFlowBar]) -> VolumeProfileData {
        profile_with_cov(bars, footprint, sub, flow).0
    }

    #[test]
    fn candles_that_stop_short_of_the_range_still_give_every_bar() {
        let (got, cov) = profile_with_cov(&hours(), &[], &fives(270), &[]);
        assert!((got.total_vol - 3_000.0).abs() < 1e-6, "{}", got.total_vol);
        assert_eq!((got.net_delta, got.max_abs_delta), (0.0, 0.0), "candles without per-price flow contribute no delta");
        assert_eq!((cov.bars_covered, cov.bars_total, cov.volume_covered), (0, 300, 0.0));
        // A candle fetched part way through its five minutes is made up to the bar's volume.
        let mut stale = fives(271);
        stale.truncate(270 * 12 + 1);
        stale[270 * 12].volume = 0.1;
        stale[270 * 12].taker_buy = Some(0.06);
        let got = profile(&hours(), &[], &stale, &[]);
        assert!((got.total_vol - 3_000.0).abs() < 1e-6, "{}", got.total_vol);
        assert_eq!((got.net_delta, got.max_abs_delta), (0.0, 0.0));
    }

    #[test]
    fn footprint_feed_and_candles_mixed_count_each_trade_once() {
        let bars = hours();
        // Footprint rows for bars 200 to 250, one of them holding only a coin of its ten.
        let rows: Vec<footprint::Bar> = (200..250)
            .map(|i| footprint::Bar { time: BASE + i * HOUR, levels: if i == 210 { vec![(100.0, 1.0, 0.0)] } else { vec![(100.0, 6.0, 4.0)] }, ..Default::default() })
            .collect();
        // The order-flow feed over bars 100 to 220: the footprint's bars are not counted twice.
        let flow: Vec<FrvpFlowBar> = (100..220).map(|i| FrvpFlowBar { time: BASE + i * HOUR, dur_ms: HOUR, levels: vec![(100.0, 100.5, 6.0, 4.0)] }).collect();
        let (got, cov) = profile_with_cov(&bars, &rows, &fives(270), &flow);
        assert!((got.total_vol - 3_000.0).abs() < 1e-6, "{}", got.total_vol);
        // 150 bars (100..250) covered by real per-price data at +2 delta each = 300; uncovered candles contribute 0 delta.
        assert!((got.net_delta - 300.0).abs() < 1e-6, "{}", got.net_delta);
        assert_eq!((cov.bars_covered, cov.bars_total), (150, 300));
        assert!((cov.volume_share() - 0.5).abs() < 1e-6, "{}", cov.volume_share());
        // Order-flow feed running past where the finer candles stopped does not inflate vol_scale.
        let tail_flow: Vec<FrvpFlowBar> = (200..300).map(|i| FrvpFlowBar { time: BASE + i * HOUR, dur_ms: HOUR, levels: vec![(100.0, 100.5, 6.0, 4.0)] }).collect();
        let (got, cov) = profile_with_cov(&bars, &[], &fives(230), &tail_flow);
        assert!((got.total_vol - 3_000.0).abs() < 1e-6, "{}", got.total_vol);
        assert!((got.net_delta - 200.0).abs() < 1e-6, "100 covered bars at +2 delta each: {}", got.net_delta);
        assert_eq!((cov.bars_covered, cov.bars_total), (100, 300));
    }

    #[test]
    fn no_footprint_with_taker_buy_leaves_zero_delta_and_keeps_bar_volume() {
        let bars = vec![
            Candle { open_time: BASE, open: 100.0, high: 104.0, low: 100.0, close: 103.0, volume: 40.0, quote_volume: None, taker_buy: Some(35.0) },
            Candle { open_time: BASE + HOUR, open: 103.0, high: 106.0, low: 102.0, close: 102.5, volume: 60.0, quote_volume: None, taker_buy: Some(10.0) },
        ];
        let (got, cov) = profile_with_cov(&bars, &[], &[], &[]);
        assert!(got.rows.iter().all(|r| r.delta == 0.0 && r.buy == 0.0 && r.sell == 0.0), "no per-price delta without footprint/feed");
        assert_eq!((got.net_delta, got.max_abs_delta), (0.0, 0.0));
        assert!((got.total_vol - 100.0).abs() < 1e-6);
        assert_eq!((cov.bars_covered, cov.bars_total), (0, 2));
        assert_eq!(cov.volume_covered, 0.0);
        assert!((cov.volume_total - 100.0).abs() < 1e-6);
        assert_eq!(coverage_note(&cov, VpProfileType::DeltaVol).as_deref(), Some("\u{0394} needs trade data \u{b7} vol 100% est."));
    }

    #[test]
    fn one_of_two_bars_covered_reports_covered_delta_only_and_coverage() {
        let bars = vec![
            Candle { open_time: BASE, open: 100.0, high: 102.0, low: 100.0, close: 101.5, volume: 40.0, quote_volume: None, taker_buy: Some(35.0) },
            Candle { open_time: BASE + HOUR, open: 102.0, high: 106.0, low: 103.0, close: 105.5, volume: 60.0, quote_volume: None, taker_buy: Some(55.0) },
        ];
        let fp = vec![footprint::Bar { time: BASE, levels: vec![(100.0, 25.0, 5.0), (101.0, 2.0, 8.0)], ..Default::default() }];
        let (got, cov) = profile_with_cov(&bars, &fp, &[], &[]);
        assert!((got.net_delta - 14.0).abs() < 1e-6, "covered bar net delta = +20 - 6 = +14, got {}", got.net_delta);
        assert!((got.max_abs_delta - 20.0).abs() < 1e-6, "max |delta| = 20, got {}", got.max_abs_delta);
        assert!((got.total_vol - 100.0).abs() < 1e-6);
        assert_eq!((cov.bars_covered, cov.bars_total), (1, 2));
        assert!((cov.volume_covered - 40.0).abs() < 1e-6);
        assert!((cov.volume_share() - 0.4).abs() < 1e-6);
        assert_eq!(coverage_note(&cov, VpProfileType::DeltaVol).as_deref(), Some("\u{0394} 1/2 bars \u{b7} vol 60% est."));
    }

    #[test]
    fn a_bar_counts_as_covered_only_where_its_rows_hold_most_of_its_volume() {
        // Two bars of 100 coins each; the first's footprint row holds 10 of them, the second's 95.
        let bars: Vec<Candle> = (0..2)
            .map(|i| Candle { open_time: BASE + i * HOUR, open: 100.0, high: 104.0, low: 100.0, close: 103.0, volume: 100.0, quote_volume: None, taker_buy: Some(60.0) })
            .collect();
        let thin = footprint::Bar { time: BASE, levels: vec![(100.0, 6.0, 4.0)], ..Default::default() };
        let thick = footprint::Bar { time: BASE + HOUR, levels: vec![(100.0, 57.0, 38.0)], ..Default::default() };
        let (_, cov) = profile_with_cov(&bars, &[thin.clone()], &[], &[]);
        assert_eq!((cov.bars_covered, cov.bars_total), (0, 2), "10% of a bar's volume is not a covered bar");
        let (_, cov) = profile_with_cov(&bars, &[thin, thick], &[], &[]);
        assert_eq!((cov.bars_covered, cov.bars_total), (1, 2), "95% is");
    }

    #[test]
    fn the_tape_adds_to_the_history_row_on_the_same_prices() {
        let mut tape = muara_core::indicators::live_flow::LiveFlow::new(muara_core::ChartTimeframe::H1);
        for (price, qty, buy) in [(100.2, 2.0, true), (105.0, 1.0, false)] {
            tape.push(muara_core::indicators::live_flow::Print { time: BASE + 1, price, qty, buy });
        }
        let flow = tape.bar(BASE).unwrap();
        let held = footprint::Bar { time: BASE, levels: vec![(100.0, 1.0, 3.0)], max_delta: 1.0, min_delta: -2.0, step: 5.0, ..Default::default() };
        let got = lay(Some(&held), flow, BASE, 5.0);
        assert_eq!(got.levels, [(100.0, 3.0, 3.0), (105.0, 0.0, 1.0)]);
        assert_eq!((got.max_delta, got.min_delta, got.level_extra.len()), (1.0, -2.0, 0), "extras only where the history had them");
        let alone = lay(None, flow, BASE, 5.0);
        assert_eq!(alone.levels, [(100.0, 2.0, 0.0), (105.0, 0.0, 1.0)]);
        assert_eq!(alone.level_extra[1], (0.0, 105.0, 0.0, 1.0));
    }

    #[test]
    fn row_bucketing_puts_0_3_at_step_0_1_in_row_3() {
        let bins = Bins { r0: 0, row: 0.1, buy: vec![0.0; 5], sell: vec![0.0; 5], est: vec![0.0; 5], delta: vec![0.0; 5] };
        assert_eq!(bins.at(0.3), 3, "0.3 / 0.1 = 2.9999999999999996 must land in row 3");
        // End-to-end: a trade at 0.3 with step 0.1 lands in the [0.3, 0.4) row.
        let bars = [Candle { open_time: BASE, open: 0.0, high: 0.3, low: 0.0, close: 0.3, volume: 10.0, quote_volume: None, taker_buy: Some(10.0) }];
        let fp = [footprint::Bar { time: BASE, levels: vec![(0.3, 10.0, 0.0)], step: 0.1, ..Default::default() }];
        let input = Input {
            bars: &bars,
            live_from: None,
            times: (BASE, BASE),
            slots: (0.0, 0.0),
            last_end: BASE + HOUR,
            footprint: &fp,
            sub_1m: &[],
            sub_5m: &[],
            flow: &[],
            tick: 0.1,
        };
        let style = DrawingStyle { vp_grouping: Some(VpGrouping::Manual), vp_manual_ticks: Some(1), ..DrawingStyle::default() };
        let got = compute(&input, &style, &|p| -(p as f32), &|_| Some(0.0)).expect("a profile");
        assert!((got.poc_price - 0.35).abs() < 1e-9, "row 3 midpoint is 0.35, got {}", got.poc_price);
        assert!((got.val_price - 0.3).abs() < 1e-9, "row 3 bottom is 0.3, got {}", got.val_price);
    }

    #[test]
    fn a_feed_amount_that_is_negative_or_not_finite_counts_as_nothing() {
        let flow: Vec<FrvpFlowBar> = [(6.0, 4.0), (-5.0, 7.0), (f64::INFINITY, 1.0), (2.0, f64::NAN), (-1.0, f64::NEG_INFINITY)]
            .into_iter()
            .enumerate()
            .map(|(i, (buy, sell))| FrvpFlowBar { time: BASE + i as i64 * HOUR, dur_ms: HOUR, levels: vec![(100.0, 100.5, buy, sell)] })
            .collect();
        // No candle volume, so the profile is the feed's alone: 8 bought, 12 sold.
        let bars: Vec<Candle> = hours().into_iter().map(|c| Candle { volume: 0.0, taker_buy: Some(0.0), ..c }).collect();
        let got = profile(&bars, &[], &[], &flow);
        assert_eq!((got.total_vol, got.net_delta), (20.0, -4.0));
    }

    #[test]
    fn all_profile_types_share_the_same_value_area_rule() {
        use muara_core::indicators::{profile, session_tpo, tpo as core_tpo};
        use muara_core::time::{DAY, MINUTE};
        use crate::{tpo as render_tpo, visible_profile};

        let cases: [(&[f64], usize, usize, usize); 6] = [
            (&[25.0, 40.0, 25.0, 10.0], 1, 0, 2),
            (&[30.0, 1.0, 40.0, 2.0, 2.0], 2, 0, 4),
            // A row nobody traded is a row all the same.
            (&[30.0, 0.0, 40.0, 2.0, 2.0], 2, 0, 4),
            // Two busiest rows as far from the middle as each other: the lower.
            (&[2.0, 5.0, 2.0, 5.0, 3.0], 1, 1, 3),
            // Two busiest rows, one of them nearer the middle: that one.
            (&[5.0, 2.0, 5.0, 2.0, 1.0], 2, 0, 3),
            // Sums that do not come out even in floating point.
            (&[0.03, 0.21, 0.03, 0.03], 1, 1, 1),
        ];

        for &(weights, poc, exp_lo, exp_hi) in &cases {
            let n = weights.len();
            let exp_val = 100.0 + exp_lo as f64;
            let exp_vah = 100.0 + (exp_hi + 1) as f64;
            let exp_poc = 100.0 + poc as f64 + 0.5;
            // The candle-made TPO counts whole periods: the same shape in hundredths.
            let scale = if weights.iter().any(|w| w.fract() != 0.0) { 100.0 } else { 1.0 };

            // 1. Shared value_area function
            assert_eq!(muara_core::value_area::poc_centered(weights), poc, "shared poc {weights:?}");
            assert_eq!(value_area(weights, poc, 0.7), (exp_lo, exp_hi), "shared {weights:?}");

            // 2. Core profile::value_area and session_profile
            assert_eq!(profile::value_area(weights, poc, 0.7), (exp_lo, exp_hi), "core profile::value_area {weights:?}");
            let sp_candles: Vec<Candle> = weights
                .iter()
                .enumerate()
                .map(|(i, &w)| Candle {
                    open_time: DAY + i as i64 * MINUTE,
                    open: 100.0 + i as f64,
                    high: 101.0 + i as f64,
                    low: 100.0 + i as f64,
                    close: 101.0 + i as f64,
                    volume: w,
                    quote_volume: None,
                    taker_buy: None,
                })
                .collect();
            let sp = profile::session_profile(&sp_candles, DAY, &profile::ProfileOptions { bins: n, basis: profile::ProfileBasis::Volume, value_area_pct: 0.7 }).expect("session_profile");
            assert!((sp.val - exp_val).abs() < 1e-9 && (sp.vah - exp_vah).abs() < 1e-9, "session_profile {weights:?}: ({}, {}) vs ({exp_val}, {exp_vah})", sp.val, sp.vah);

            assert!((sp.poc - exp_poc).abs() < 1e-9, "session_profile poc {weights:?}: {}", sp.poc);

            // 3. Core TPO (tpo_session) — weights[i] periods touching row i ([100+i, 101+i))
            let mut tpo_candles = Vec::new();
            let mut t_idx = 0_i64;
            for (i, &w) in weights.iter().enumerate() {
                let lo = 100.0 + i as f64 + 0.1;
                let hi = 100.0 + i as f64 + 0.9;
                for _ in 0..((w * scale).round() as usize) {
                    tpo_candles.push(Candle {
                        open_time: DAY + t_idx * MINUTE,
                        open: lo,
                        high: hi,
                        low: lo,
                        close: hi,
                        volume: 1.0,
                        quote_volume: None,
                        taker_buy: None,
                    });
                    t_idx += 1;
                }
            }
            let ctpo = core_tpo::tpo_session(&tpo_candles, DAY, 2 * DAY, &core_tpo::TpoOptions::new(1.0, 100.0)).expect("core tpo");
            assert!((ctpo.val - exp_val).abs() < 1e-9 && (ctpo.vah - exp_vah).abs() < 1e-9, "core tpo {weights:?}: ({}, {}) vs ({exp_val}, {exp_vah})", ctpo.val, ctpo.vah);

            assert!((ctpo.poc - exp_poc).abs() < 1e-9, "core tpo poc {weights:?}: {}", ctpo.poc);

            // 4. Session TPO (helper + build: both TPO blocks and side volume profile)
            assert_eq!(session_tpo::value_area(weights, 70.0), (poc, exp_lo, exp_hi), "session_tpo::value_area {weights:?}");
            let stpo_flow: Vec<(f64, f64, f64)> = weights.iter().enumerate().map(|(i, &w)| (100.0 + i as f64, w, 0.0)).collect();
            let stpo_opts = session_tpo::Options { row_ticks: 10.0, value_area: 70.0, side: session_tpo::Side::Volume, ..Default::default() };
            let stpo_bar = [Candle {
                open_time: DAY,
                open: 100.0,
                high: 100.0 + n as f64,
                low: 100.0,
                close: 100.0 + n as f64,
                volume: weights.iter().sum(),
                quote_volume: None,
                taker_buy: None,
            }];
            let stpo_vol = session_tpo::build(&stpo_bar, MINUTE, 0.1, &[session_tpo::Flow { time: DAY, levels: &stpo_flow }], &stpo_opts).expect("session_tpo vol");
            let sv = stpo_vol.sessions[0].volume.as_ref().expect("side volume");
            assert!((sv.val - exp_val).abs() < 1e-9 && (sv.vah - exp_vah).abs() < 1e-9, "session_tpo volume {weights:?}: ({}, {}) vs ({exp_val}, {exp_vah})", sv.val, sv.vah);
            assert!((sv.poc_price - exp_poc).abs() < 1e-9, "session_tpo volume poc {weights:?}: {}", sv.poc_price);
            let stpo_tpo = session_tpo::build(&tpo_candles, MINUTE, 0.1, &[], &stpo_opts).expect("session_tpo blocks");
            let ss = &stpo_tpo.sessions[0];
            assert!((ss.tval - exp_val).abs() < 1e-9 && (ss.tvah - exp_vah).abs() < 1e-9, "session_tpo blocks {weights:?}: ({}, {}) vs ({exp_val}, {exp_vah})", ss.tval, ss.tvah);

            // 5. Render TPO (letter profile + TPO volume profile)
            let render_tpo_fp: Vec<footprint::Bar> = tpo_candles
                .iter()
                .enumerate()
                .map(|(k, c)| footprint::Bar {
                    time: c.open_time,
                    levels: if k == 0 { stpo_flow.clone() } else { vec![] },
                    step: 1.0,
                    ..Default::default()
                })
                .collect();
            let rtpo_settings = render_tpo::Settings { row_ticks: 10, vp: true, ..Default::default() };
            let rtpo = render_tpo::build(&tpo_candles, render_tpo::Period::Day, 0.1, &render_tpo_fp, &rtpo_settings, &render_tpo::Edits::default()).expect("render tpo");
            let rp = &rtpo.list[0];
            assert!((rp.session.val - exp_val).abs() < 1e-9 && (rp.session.vah - exp_vah).abs() < 1e-9, "render tpo {weights:?}: ({}, {})", rp.session.val, rp.session.vah);
            assert!((rp.vp_val - exp_val).abs() < 1e-9 && (rp.vp_vah - exp_vah).abs() < 1e-9, "render tpo vp {weights:?}: ({}, {})", rp.vp_val, rp.vp_vah);

            assert!((rp.vp_poc - exp_poc).abs() < 1e-9, "render tpo vp poc {weights:?}: {}", rp.vp_poc);

            // 6. VPVR (visible_profile)
            let fp_bar = footprint::Bar { time: DAY, levels: stpo_flow.clone(), step: 1.0, ..Default::default() };
            let vpvr_bars = [visible_profile::BarInput {
                index: 0,
                time: DAY,
                open: 100.0,
                high: 100.0 + (n - 1) as f64 + 0.5,
                low: 100.0,
                close: 100.0 + (n - 1) as f64 + 0.5,
                volume: weights.iter().sum(),
                taker_buy: None,
            }];
            let vpvr_opts = visible_profile::Options { row_ticks: 10, va_pct: 0.7, ..visible_profile::Options::from_params(&[]) };
            let vpvr = visible_profile::compute(&vpvr_bars, &[fp_bar.clone()], 0.1, vpvr_opts).expect("vpvr");
            assert_eq!((vpvr.poc, vpvr.area), (poc, (exp_lo, exp_hi)), "vpvr area {weights:?}");
            assert!((vpvr.level("val").unwrap() - exp_val).abs() < 1e-9 && (vpvr.level("vah").unwrap() - exp_vah).abs() < 1e-9, "vpvr prices {weights:?}");

            // 7. FRVP (frvp::compute)
            let frvp_bars = [Candle {
                open_time: DAY,
                open: 100.0,
                high: 100.0 + (n - 1) as f64 + 0.5,
                low: 100.0,
                close: 100.0 + (n - 1) as f64 + 0.5,
                volume: weights.iter().sum(),
                quote_volume: None,
                taker_buy: None,
            }];
            let frvp_in = Input {
                bars: &frvp_bars,
                live_from: None,
                times: (DAY, DAY),
                slots: (0.0, 0.0),
                last_end: DAY + HOUR,
                footprint: &[fp_bar],
                sub_1m: &[],
                sub_5m: &[],
                flow: &[],
                tick: 0.1,
            };
            let frvp_style = DrawingStyle { vp_grouping: Some(VpGrouping::Manual), vp_manual_ticks: Some(10), vp_va_pct: Some(70.0), ..Default::default() };
            let frvp_out = compute(&frvp_in, &frvp_style, &|p| -(p as f32), &|_| Some(0.0)).expect("frvp");
            assert!((frvp_out.val_price - exp_val).abs() < 1e-9 && (frvp_out.vah_price - exp_vah).abs() < 1e-9, "frvp {weights:?}: ({}, {})", frvp_out.val_price, frvp_out.vah_price);

            assert!((frvp_out.poc_price - exp_poc).abs() < 1e-9, "frvp poc {weights:?}: {}", frvp_out.poc_price);

            // 8. Footprint bar value_area_at
            assert_eq!(footprint::busiest(&stpo_flow), Some(poc), "footprint poc {weights:?}");
            assert_eq!(footprint::value_area_at(&stpo_flow, 0.7), Some((exp_lo, exp_hi)), "footprint {weights:?}");

            // 9. Footprint signals' analysis of a bar.
            let signal_bar = footprint::Bar { time: DAY, levels: stpo_flow.clone(), step: 1.0, ..Default::default() };
            let analysed = crate::fp_signals::analyse(&signal_bar, 1.0, &footprint::Config::default()).expect("analysis");
            assert_eq!((analysed.poc, analysed.va), (poc, (exp_lo, exp_hi)), "fp_signals {weights:?}");
        }
    }
}
