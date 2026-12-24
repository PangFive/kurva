//! Bid and ask walls on the resting-liquidity heatmap: the levels that stand
//! well above the book around them, tagged at the right edge with their size.
//!
//! Backed by `crate::wall_tracker::WallTracker` (the 1:1 port of the reference
//! kernel): per column, the threshold is `max(base, min(6 × upper_median within
//! ±1 %, max(4th largest within the range, 1.5 × upper_median)))`, using cell
//! centre USD and index-based windows. A level must hold above it (or above
//! 60 % of it once tracked) for `need` cumulative hits (2 on history columns,
//! 3 on live columns) to show, and is dropped after `need` misses or on the
//! first miss once its foot leaves the range.

use crate::color::Color;
use crate::heatmap::{Grid, Profile};
use crate::paint::{Align, Baseline, Frame, Rect};
use crate::wall_tracker::{BookColumn, WallTracker};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Bid,
    Ask,
}

/// A wall still standing at the last column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wall {
    pub side: Side,
    /// The foot of its row.
    pub price: f64,
    /// What rests there now, in USD.
    pub usd: f64,
    /// The column it was first seen in.
    pub since: i64,
}

/// Bids in green and asks in orange, as Muara has them on a dark chart.
pub const BID: Color = Color { r: 0x00, g: 0xc8, b: 0x05, a: 0xff };
pub const ASK: Color = Color { r: 0xef, g: 0x4d, b: 0x01, a: 0xff };
/// The tag's box: near black, a little translucent.
const BOX: Color = Color { r: 0x11, g: 0x13, b: 0x19, a: 0xeb };
const BOX_SELECTED: Color = Color { r: 0x1b, g: 0x1f, b: 0x2a, a: 0xf5 };
/// At most this many tags, and never two closer than this, in px.
const MOST_TAGS: usize = 7;
const TAG_GAP: f32 = 17.0;
const TAG_HEIGHT: f32 = 18.0;
const TAG_RADIUS: f32 = 5.0;
const TAG_TEXT: f32 = 10.5;

/// The floor under the threshold, in USD, for a market's coin (exact match
/// after stripping quote suffix `USDT`, `USDC`, `USD`, `BUSD`, or `FDUSD`).
pub fn base_usd(symbol: &str) -> f64 {
    let up = symbol.trim().to_uppercase();
    let coin = ["FDUSD", "USDT", "USDC", "BUSD", "USD"].iter().find_map(|q| up.strip_suffix(q)).unwrap_or(&up);
    match coin {
        "BTC" => 1.5e6,
        "ETH" => 8e5,
        "SOL" | "XRP" | "BNB" | "DOGE" | "HYPE" => 3e5,
        _ => 1e5,
    }
}

/// The walls standing at the grid's last column, biggest first. `mid_at` gives
/// the price at a column's time; a column without one is passed over. `range`
/// is a share of the price (0.03 for ±3 %).
pub fn scan(grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, _mult: f64, _need: u32) -> Vec<Wall> {
    scan_kept(&mut Kept::default(), 0, i64::MIN, grid, mid_at, base, range, 1.0, 2)
}

/// What the walk had found by the columns that will not change, kept from one
/// frame to the next: only the newest columns, whose price still moves, are
/// walked again.
#[derive(Clone, Debug, Default)]
pub struct Kept {
    key: u64,
    tracker: WallTracker,
}

/// Cached unpinned wall state: keeps the post-history tracker keyed on
/// `(history generation, live_start, base, range, unit_usd)` and advances a
/// live tracker incrementally per pushed live column.
#[derive(Clone, Debug, Default)]
pub struct LiveCache {
    hist_key: u64,
    hist_tracker: WallTracker,
    live_tracker: WallTracker,
    last_live_t: Option<i64>,
    walls: Vec<Wall>,
    valid: bool,
}

impl LiveCache {
    pub fn invalidate(&mut self) {
        self.valid = false;
        self.last_live_t = None;
        self.walls.clear();
    }

    /// Advance incrementally when a new live column arrives and the cache is
    /// already valid for the current history key.
    pub fn push_live_if_valid(&mut self, hist_key: u64, col: &BookColumn, base: f64, range: f64) {
        if self.valid && self.hist_key == hist_key && self.last_live_t.is_none_or(|t| col.t > t) {
            self.live_tracker.scan(col, base, range);
            self.last_live_t = Some(col.t);
            self.walls = self.live_tracker.current();
        }
    }

    /// Return the current unpinned walls: history columns with `t < live_start`
    /// (or all history columns when `live_cols` is empty) followed by every
    /// stored live column.
    #[allow(clippy::too_many_arguments)]
    pub fn scan(
        &mut self,
        hist_kept: &mut Kept,
        hist_key: u64,
        hist_generation: u64,
        settled: i64,
        grid: &Grid,
        mid_at: &dyn Fn(i64) -> Option<f64>,
        live_cols: &VecDeque<BookColumn>,
        base: f64,
        range: f64,
        unit_usd: bool,
    ) -> Vec<Wall> {
        let latest_live_t = live_cols.back().map(|c| c.t);
        if self.valid && self.hist_key == hist_key && self.last_live_t == latest_live_t {
            return self.walls.clone();
        }
        if !self.valid || self.hist_key != hist_key {
            let end = match live_cols.front() {
                Some(first) => grid.times.partition_point(|t| *t < first.t),
                None => grid.times.len(),
            };
            self.hist_tracker = tracker_to(hist_kept, hist_generation, settled, end, grid, mid_at, base, range, unit_usd);
            self.live_tracker = self.hist_tracker.clone();
            for col in live_cols {
                self.live_tracker.scan(col, base, range);
            }
            self.hist_key = hist_key;
            self.last_live_t = latest_live_t;
            self.walls = self.live_tracker.current();
            self.valid = true;
        } else {
            let prev_t = self.last_live_t.unwrap_or(i64::MIN);
            for col in live_cols {
                if col.t > prev_t {
                    self.live_tracker.scan(col, base, range);
                }
            }
            self.last_live_t = latest_live_t;
            self.walls = self.live_tracker.current();
        }
        self.walls.clone()
    }
}

/// `scan`, walking again only the columns from `settled` on (their price is the
/// live bar's) and those whose `generation` (the data, the bars) is new.
#[allow(clippy::too_many_arguments)]
pub fn scan_kept(kept: &mut Kept, generation: u64, settled: i64, grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, _mult: f64, _need: u32) -> Vec<Wall> {
    tracker_to(kept, generation, settled, grid.times.len(), grid, mid_at, base, range, true).current()
}

/// The walls as they stood at column `until`: the walk stops there, so what came
/// after it (a wall raised or pulled later) does not show. Kept like `scan_kept`,
/// so a pin keeps its own walk apart from the live one.
#[allow(clippy::too_many_arguments)]
pub fn scan_until(kept: &mut Kept, generation: u64, settled: i64, until: usize, grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, _mult: f64, _need: u32) -> Vec<Wall> {
    scan_until_unit(kept, generation, settled, until, grid, mid_at, base, range, true)
}

/// Like `scan_until`, parameterized by whether the history grid cells store
/// USD (`foot * coins`) or raw coins.
#[allow(clippy::too_many_arguments)]
pub fn scan_until_unit(kept: &mut Kept, generation: u64, settled: i64, until: usize, grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, unit_usd: bool) -> Vec<Wall> {
    tracker_to(kept, generation, settled, until.saturating_add(1).min(grid.times.len()), grid, mid_at, base, range, unit_usd).current()
}

/// Walks history columns `0..end` into a `WallTracker`, keeping the settled
/// prefix `0..split` in `kept`.
#[allow(clippy::too_many_arguments)]
fn tracker_to(kept: &mut Kept, generation: u64, settled: i64, end: usize, grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, unit_usd: bool) -> WallTracker {
    let g = grid.step;
    if !(g > 0.0) || grid.times.is_empty() || end == 0 {
        return WallTracker::new();
    }
    let end = end.min(grid.times.len());
    let split = grid.times.partition_point(|t| *t < settled).min(end);
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (generation, split, grid.cells.len(), base.to_bits(), range.to_bits(), unit_usd).hash(&mut h);
        h.finish()
    };
    if kept.key != key || generation == 0 {
        kept.key = key;
        kept.tracker.reset();
        for col in 0..split {
            scan_history_column(&mut kept.tracker, grid, col, mid_at, base, range, unit_usd);
        }
    }
    let mut tracker = kept.tracker.clone();
    for col in split..end {
        scan_history_column(&mut tracker, grid, col, mid_at, base, range, unit_usd);
    }
    tracker
}

/// Convert one history column of `grid` into a `BookColumn` (converting USD
/// cells to coins via `value / foot` when `unit_usd` is true) and scan it.
fn scan_history_column(tracker: &mut WallTracker, grid: &Grid, col: usize, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, unit_usd: bool) {
    let time = grid.times[col];
    let Some(mid) = mid_at(time).filter(|m| m.is_finite() && *m > 0.0) else { return };
    let step = grid.step;
    if !(step > 0.0 && step.is_finite() && range > 0.0 && range.is_finite()) {
        return;
    }
    let k_lo = (((1.0 - range) * mid) / step).floor() as i64;
    let k_hi = (((1.0 + range) * mid) / step).ceil() as i64;
    if !(3..=30_000).contains(&(k_hi - k_lo + 1)) {
        return;
    }
    let lo_foot = (k_lo - 1) as f64 * step;
    let hi_foot = (k_hi + 1) as f64 * step;
    let from = grid.prices.partition_point(|p| *p < lo_foot);
    let to = grid.prices.partition_point(|p| *p <= hi_foot);
    let rows = grid.column_rows(col, from, to);
    let mut cells: Vec<(f64, f64)> = Vec::with_capacity(rows.len());
    for &(_, row, value) in rows {
        let foot = grid.prices[row as usize];
        if foot > 0.0 && value > 0.0 {
            let coins = if unit_usd { f64::from(value) / foot } else { f64::from(value) };
            cells.push((foot, coins));
        }
    }
    let column = BookColumn::from_cells(time, false, mid, step, &cells);
    tracker.scan(&column, base, range);
}

/// A size as Muara writes it: 17.23M, 845K, 1.2K.
pub fn amount(v: f64) -> String {
    let a = v.abs();
    if a == 0.0 || !v.is_finite() {
        "0".to_string()
    } else if a >= 1e9 {
        format!("{:.2}B", v / 1e9)
    } else if a >= 1e6 {
        format!("{:.2}M", v / 1e6)
    } else if a >= 1e3 {
        format!("{:.*}K", if a >= 1e5 { 0 } else { 1 }, v / 1e3)
    } else if a >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

fn rounded_pill(f: &mut Frame, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Color, border: Color, bw: f32) {
    let r = r.min(w * 0.5).min(h * 0.5);
    f.rect(x + r, y, w - 2.0 * r, h, fill);
    f.rect(x, y + r, r, h - 2.0 * r, fill);
    f.rect(x + w - r, y + r, r, h - 2.0 * r, fill);
    let corners = [
        (x + r, y + r, std::f32::consts::PI, std::f32::consts::FRAC_PI_2 * 3.0),
        (x + w - r, y + r, std::f32::consts::FRAC_PI_2 * 3.0, std::f32::consts::TAU),
        (x + w - r, y + h - r, 0.0, std::f32::consts::FRAC_PI_2),
        (x + r, y + h - r, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
    ];
    let steps = 5;
    for (cx, cy, a0, a1) in corners {
        for s in 0..steps {
            let t0 = a0 + (a1 - a0) * (s as f32 / steps as f32);
            let t1 = a0 + (a1 - a0) * ((s + 1) as f32 / steps as f32);
            f.triangle((cx, cy), (cx + r * t0.cos(), cy + r * t0.sin()), (cx + r * t1.cos(), cy + r * t1.sin()), fill);
            let ri = (r - bw).max(0.0);
            let (p0, p1) = ((cx + ri * t0.cos(), cy + ri * t0.sin()), (cx + ri * t1.cos(), cy + ri * t1.sin()));
            let (q0, q1) = ((cx + r * t0.cos(), cy + r * t0.sin()), (cx + r * t1.cos(), cy + r * t1.sin()));
            f.triangle(p0, q0, q1, border);
            f.triangle(p0, q1, p1, border);
        }
    }
    f.rect(x + r, y, w - 2.0 * r, bw, border);
    f.rect(x + r, y + h - bw, w - 2.0 * r, bw, border);
    f.rect(x, y + r, bw, h - 2.0 * r, border);
    f.rect(x + w - bw, y + r, bw, h - 2.0 * r, border);
}

const SELECTED_YELLOW: Color = Color { r: 0xe8, g: 0xc8, b: 0x18, a: 0xff };
const SELECTED_DARK: Color = Color { r: 0x11, g: 0x13, b: 0x19, a: 0xff };

fn age_label(since_ms: i64, now_ms: i64) -> String {
    let secs = ((now_ms - since_ms) / 1000).max(1);
    if secs < 60 {
        format!("up {secs}s")
    } else if secs < 3_600 {
        let mins = ((secs as f64 / 60.0) + 0.5).floor() as i64;
        format!("up {mins}m")
    } else if secs < 36_000 {
        format!("up {:.1}h", secs as f64 / 3_600.0)
    } else if secs < 86_400 {
        let hrs = ((secs as f64 / 3_600.0) + 0.5).floor() as i64;
        format!("up {hrs}h")
    } else {
        format!("up {:.1}d", secs as f64 / 86_400.0)
    }
}

/// The price interval `[lo, hi]` a wall occupies on screen: when the right-edge
/// order book profile runs on its own grid (live book or coarser price grid),
/// align the band to the matching profile bar (the loudest overlapping bar when
/// the profile is finer than the heatmap feed, or the enclosing bar otherwise);
/// fall back to the feed row `[price, price + grid_step]`.
pub fn band_for(price: f64, grid_step: f64, profile: Option<&Profile>) -> (f64, f64) {
    let fallback = (price, price + grid_step.max(0.0));
    let Some(p) = profile.filter(|p| !p.is_empty() && p.step > 0.0 && p.step.is_finite()) else {
        return fallback;
    };
    let n = p.rows.len();
    if p.step < grid_step * (1.0 - 1e-9) {
        let eps = p.step * 1e-6;
        let lo_bound = price + eps;
        let hi_bound = price + grid_step - eps;
        if hi_bound <= p.base || lo_bound >= p.foot(n) {
            return fallback;
        }
        let first = ((lo_bound - p.base) / p.step).floor().max(0.0) as usize;
        let last = (((hi_bound - p.base) / p.step).floor().max(0.0) as usize).min(n - 1);
        let mut best: Option<(usize, f32)> = None;
        for r in first..=last {
            let v = p.rows[r];
            if v > 0.0 && best.is_none_or(|(_, bv)| v > bv) {
                best = Some((r, v));
            }
        }
        if let Some((r, _)) = best {
            return (p.foot(r), p.foot(r) + p.step);
        }
    }
    if let Some(r) = p.row_of(price + grid_step * 0.5) {
        return (p.foot(r), p.foot(r) + p.step);
    }
    fallback
}

/// Approximate proportional width of a wall tag string (`"Bid wall 19.54M"`, `"up 8m"`),
/// where `char_width` is the monospace digit width at `TAG_TEXT` px.
fn tag_text_width(text: &str, char_width: f32) -> f32 {
    text.chars()
        .map(|c| match c {
            'i' | 'l' | 'I' | '.' | ':' | ' ' => char_width * 0.50,
            '1' | 't' | 'f' | 'r' => char_width * 0.75,
            'M' | 'W' | 'w' => char_width * 1.15,
            'a'..='z' => char_width * 0.90,
            _ => char_width * 1.02,
        })
        .sum()
}

/// The tags, at the plot's right edge (or left of `right_inset` when the
/// right-edge order book profile is shown) at each wall's own price: biggest
/// first, at most seven, none within 17 px of one already placed. Returns drawn
/// `(rect, price, side)`.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    f: &mut Frame,
    plot: Rect,
    x_of: &dyn Fn(i64) -> Option<f32>,
    y_of: &dyn Fn(f64) -> f32,
    step: f64,
    profile: Option<&Profile>,
    walls: &[Wall],
    char_width: f32,
    selected: Option<(f64, Side)>,
    now_ms: i64,
    right_inset: f32,
) -> Vec<(Rect, f64, Side)> {
    let inset = right_inset.max(0.0);
    let right = (plot.right() - inset - 4.0).max(plot.x + 4.0);
    let (top, bottom) = (plot.y + 8.0, plot.bottom() - 8.0);
    let mut placed: Vec<f32> = Vec::new();
    let mut drawn = Vec::new();
    for wall in walls {
        if placed.len() >= MOST_TAGS {
            break;
        }
        let (band_lo, band_hi) = band_for(wall.price, step, profile);
        let band_top = y_of(band_hi);
        let band_bottom = y_of(band_lo);
        let band_h = (band_bottom - band_top).max(1.5);
        let y = band_top + band_h * 0.5;
        if !(y >= top && y <= bottom) || placed.iter().any(|p| (p - y).abs() < TAG_GAP) {
            continue;
        }
        placed.push(y);
        let (color, name) = match wall.side {
            Side::Bid => (BID, "Bid wall "),
            Side::Ask => (ASK, "Ask wall "),
        };
        let is_sel = selected.is_some_and(|(sp, ss)| ss == wall.side && (sp - wall.price).abs() <= step.max(1e-6) * 0.6);
        let text = format!("{name}{}", amount(wall.usd));
        let width = (tag_text_width(&text, char_width) + 16.0).ceil();
        let x = (right - width).max(plot.x + 4.0);
        let box_top = y - TAG_HEIGHT / 2.0;
        if is_sel {
            // Dashed yellow horizontal line across the full plot.
            let mut dx = plot.x;
            while dx < plot.right() {
                let seg = 5.0_f32.min(plot.right() - dx);
                f.hline(dx, dx + seg, y, 1.2, SELECTED_YELLOW);
                dx += 9.0;
            }
            // Highlight box from `wall.since` to the right edge at the exact orderbook bar height, with `up 8m` badge above it.
            let max_start = (x - 28.0).max(plot.x + 4.0);
            let start_x = x_of(wall.since).unwrap_or(x - 56.0).clamp(plot.x + 4.0, max_start);
            let span_w = (plot.right() - start_x).max(40.0);
            f.rect(start_x, band_top, span_w, band_h, SELECTED_YELLOW.with_alpha(30));
            f.stroke_rect(start_x, band_top, span_w, band_h, 1.2, SELECTED_YELLOW);
            let up_txt = age_label(wall.since, now_ms);
            let up_w = (tag_text_width(&up_txt, char_width) + 12.0).ceil();
            let badge_anchor = if start_x + up_w > x - 2.0 { band_top.min(box_top) } else { band_top };
            let up_y = (badge_anchor - 18.0).max(plot.y + 2.0);
            f.rect(start_x, up_y, up_w, 16.0, SELECTED_YELLOW);
            f.text(start_x + up_w * 0.5, up_y + 8.5, up_txt, SELECTED_DARK, Align::Center, Baseline::Middle, TAG_TEXT, None, Some(plot));
        } else if inset > 0.0 && x + width + 4.0 < plot.right() {
            // Subtle leader connecting the offset tag across the profile to its price level.
            f.dashed_line(x + width + 1.0, y, plot.right(), y, 1.0, color.with_alpha(95), 2.0, 3.0);
        }
        let border_c = if is_sel { SELECTED_YELLOW } else { color };
        rounded_pill(f, x, box_top, width, TAG_HEIGHT, TAG_RADIUS, if is_sel { BOX_SELECTED } else { BOX }, border_c, if is_sel { 1.8 } else { 1.4 });
        f.text(x + width * 0.5, y + 0.5, text, color, Align::Center, Baseline::Middle, TAG_TEXT, None, Some(plot));
        drawn.push((Rect { x, y: box_top, w: width, h: TAG_HEIGHT }, wall.price, wall.side));
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid of columns at one price, each a list of (price, usd).
    fn grid(columns: &[Vec<(f64, f64)>]) -> Grid {
        let cols: Vec<(i64, Vec<(f64, f64)>)> = columns.iter().enumerate().map(|(i, c)| (i as i64 * 60_000, c.clone())).collect();
        Grid::from_columns(&cols, 10.0)
    }

    /// A quiet book around 100,000 within ±3 %, a level every $10, 50K at each.
    fn book() -> Vec<(f64, f64)> {
        (0..600).map(|i| (97_000.0 + i as f64 * 10.0, 50_000.0)).filter(|(p, _)| *p <= 103_000.0).collect()
    }

    fn with(mut levels: Vec<(f64, f64)>, price: f64, usd: f64) -> Vec<(f64, f64)> {
        for l in &mut levels {
            if (l.0 - price).abs() < 1.0 {
                l.1 = usd;
            }
        }
        levels
    }

    #[test]
    fn a_level_well_above_the_book_for_two_columns_is_a_wall_and_one_column_is_not() {
        let mid = |_: i64| Some(100_000.0);
        let bid = with(book(), 99_000.0, 4_000_000.0);
        // One column only: not yet.
        assert!(scan(&grid(&[bid.clone()]), &mid, 1.5e6, 0.03, 1.0, 2).is_empty());
        // Two in a row: a bid wall below the price, sized at cell centre `(foot + step/2)`.
        let walls = scan(&grid(&[bid.clone(), with(book(), 99_000.0, 3_000_000.0)]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(walls.len(), 1, "{walls:?}");
        let expected_usd = f64::from((3_000_000.0 / 99_000.0) as f32) * 99_005.0;
        assert_eq!((walls[0].side, walls[0].price, walls[0].since), (Side::Bid, 99_000.0, 0));
        assert!((walls[0].usd - expected_usd).abs() < 1e-3, "got {}, expected {expected_usd}", walls[0].usd);
    }

    #[test]
    fn under_the_floor_or_outside_the_range_is_no_wall_and_asks_sit_above_the_price() {
        let mid = |_: i64| Some(100_000.0);
        // 1.2M is under BTC's 1.5M floor however quiet the book.
        let small = with(book(), 101_000.0, 1_200_000.0);
        assert!(scan(&grid(&[small.clone(), small]), &mid, 1.5e6, 0.03, 1.0, 2).is_empty());
        // Above the price, an ask.
        let ask = with(book(), 101_000.0, 5_000_000.0);
        let walls = scan(&grid(&[ask.clone(), ask]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(walls.iter().map(|w| w.side).collect::<Vec<_>>(), vec![Side::Ask]);
        // At ±1 % range, 101,500 is outside.
        let ask = with(book(), 101_500.0, 5_000_000.0);
        assert!(scan(&grid(&[ask.clone(), ask]), &mid, 1.5e6, 0.01, 1.0, 2).is_empty());
    }

    #[test]
    fn a_wall_that_was_pulled_for_two_columns_is_gone_and_one_that_dips_to_sixty_percent_stays() {
        let mid = |_: i64| Some(100_000.0);
        let wall = with(book(), 99_000.0, 4_000_000.0);
        // Dips to 1M, over 60 % of the 1.5M floor-led threshold: still tracked and shown.
        let dipped = with(book(), 99_000.0, 1_000_000.0);
        let stays = scan(&grid(&[wall.clone(), wall.clone(), dipped]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(stays.len(), 1, "1M is over 60 % of 1.5M: {stays:?}");
        // Gone for two columns: dropped.
        let gone = scan(&grid(&[wall.clone(), wall, book(), book()]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn the_pinned_scan_shows_the_walls_standing_at_its_column_not_the_newest() {
        let mid = |_: i64| Some(100_000.0);
        let wall = with(book(), 99_000.0, 4_000_000.0);
        // A wall up for columns 0-2, pulled for 3-5.
        let g = grid(&[wall.clone(), wall.clone(), wall.clone(), book(), book(), book()]);
        let mut kept = Kept::default();
        let at_two = scan_until(&mut kept, 1, i64::MIN, 2, &g, &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(at_two.len(), 1, "{at_two:?}");
        assert_eq!((at_two[0].side, at_two[0].price, at_two[0].since), (Side::Bid, 99_000.0, 0));
        assert!(scan(&g, &mid, 1.5e6, 0.03, 1.0, 2).is_empty(), "the newest column has no wall");
        // And one raised late: absent at column 1, standing at the last.
        let g = grid(&[book(), book(), wall.clone(), wall.clone()]);
        let mut kept = Kept::default();
        assert!(scan_until(&mut kept, 1, i64::MIN, 1, &g, &mid, 1.5e6, 0.03, 1.0, 2).is_empty());
        let late = scan_until(&mut kept, 1, i64::MIN, 3, &g, &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0].since, 2 * 60_000);
        // A column past the end clamps to the last; the full walk is the same as `scan`.
        let clamped = scan_until(&mut Kept::default(), 1, i64::MIN, 99, &g, &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(clamped, scan(&g, &mid, 1.5e6, 0.03, 1.0, 2));
    }

    #[test]
    fn the_kept_walk_does_not_mix_a_pin_with_the_live_walk() {
        let mid = |_: i64| Some(100_000.0);
        let wall = with(book(), 99_000.0, 4_000_000.0);
        let g = grid(&[wall.clone(), wall.clone(), book(), book()]);
        let mut live = Kept::default();
        let mut pin = Kept::default();
        for _ in 0..2 {
            assert!(scan_kept(&mut live, 1, 2 * 60_000, &g, &mid, 1.5e6, 0.03, 1.0, 2).is_empty());
            assert_eq!(scan_until(&mut pin, 1, 2 * 60_000, 1, &g, &mid, 1.5e6, 0.03, 1.0, 2).len(), 1);
        }
        // The same kept cache asked for a different column re-walks, not reuses.
        assert!(scan_until(&mut pin, 1, 2 * 60_000, 3, &g, &mid, 1.5e6, 0.03, 1.0, 2).is_empty());
    }

    #[test]
    fn the_biggest_walls_are_tagged_first_seven_at_most_never_crowded() {
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 400.0 };
        let y = |p: f64| 380.0 - (p - 99_000.0) as f32 * 0.2;
        let walls: Vec<Wall> = (0..12).map(|i| Wall { side: if i % 2 == 0 { Side::Bid } else { Side::Ask }, price: 99_000.0 + i as f64 * 150.0, usd: 1e6 * (20 - i) as f64, since: 0 }).collect();
        let mut f = Frame::default();
        f.begin(400.0, 400.0, 1.0, Color::hex(0x000000));
        let x_of = |_: i64| None;
        let drawn = paint(&mut f, plot, &x_of, &y, 10.0, None, &walls, 6.0, None, 60_000, 0.0);
        assert_eq!(drawn.len(), 7, "seven at most");
        assert_eq!(drawn[0].1, 99_000.0, "the biggest first");
        assert!(f.texts.iter().any(|t| t.text == "Bid wall 20.00M"), "{:?}", f.texts.iter().map(|t| &t.text).collect::<Vec<_>>());
        assert!(f.texts.iter().any(|t| t.text == "Ask wall 19.00M"));
        // Two walls 5 px apart: only the bigger is tagged.
        let close = [Wall { side: Side::Bid, price: 99_000.0, usd: 2e6, since: 0 }, Wall { side: Side::Bid, price: 99_025.0, usd: 1e6, since: 0 }];
        let mut f = Frame::default();
        f.begin(400.0, 400.0, 1.0, Color::hex(0x000000));
        assert_eq!(paint(&mut f, plot, &x_of, &y, 10.0, None, &close, 6.0, None, 60_000, 0.0).len(), 1);
    }

    #[test]
    fn wall_tags_clear_the_right_edge_profile_when_inset_is_set() {
        let plot = Rect { x: 0.0, y: 0.0, w: 320.0, h: 400.0 };
        let y = |p: f64| 360.0 - (p - 99_000.0) as f32 * 0.2;
        let x_of = |_: i64| Some(60.0);
        let wall = [Wall { side: Side::Ask, price: 99_500.0, usd: 11_670_000.0, since: 0 }];
        let profile_room = plot.w * crate::heatmap::PROFILE_SHARE;
        let inset = profile_room + 4.0;
        let mut f = Frame::default();
        f.begin(320.0, 400.0, 1.0, Color::hex(0x000000));
        let drawn = paint(&mut f, plot, &x_of, &y, 10.0, None, &wall, 6.0, None, 60_000, inset);
        assert_eq!(drawn.len(), 1);
        let r = drawn[0].0;
        assert!(r.right() <= plot.right() - profile_room - 7.5, "pill right {} should sit left of profile edge {}", r.right(), plot.right() - profile_room);
        assert!(r.x >= plot.x + 4.0, "pill x {} should stay inside plot", r.x);

        // Ultra-narrow plot with selected wall never panics and stays inside plot.
        let narrow = Rect { x: 0.0, y: 0.0, w: 110.0, h: 400.0 };
        let mut f2 = Frame::default();
        f2.begin(110.0, 400.0, 1.0, Color::hex(0x000000));
        let drawn_narrow = paint(&mut f2, narrow, &x_of, &y, 10.0, None, &wall, 6.0, Some((99_500.0, Side::Ask)), 60_000, narrow.w * crate::heatmap::PROFILE_SHARE + 4.0);
        assert_eq!(drawn_narrow.len(), 1);
        assert!(drawn_narrow[0].0.x >= narrow.x + 4.0);
    }

    #[test]
    fn selected_wall_block_matches_orderbook_bar_height_and_profile_grid() {
        // Finer live orderbook profile ($0.05 step) inside a $0.10 heatmap feed row:
        // wall at $62.50..$62.60 should align to the loudest $0.05 bar ($62.55..$62.60).
        let profile = Profile::from_levels(&[(62.50, 1_200_000.0), (62.55, 4_660_000.0), (62.60, 800_000.0)], 0.05);
        let (lo, hi) = band_for(62.50, 0.10, Some(&profile));
        assert!((lo - 62.55).abs() < 1e-9 && (hi - 62.60).abs() < 1e-9, "got ({lo}, {hi})");

        // Coarser profile ($0.25 step) enclosing a $0.10 feed row: aligns to the $0.25 bar.
        let coarse = Profile::from_levels(&[(62.50, 5_000_000.0), (62.75, 1_000_000.0)], 0.25);
        let (clo, chi) = band_for(62.50, 0.10, Some(&coarse));
        assert!((clo - 62.50).abs() < 1e-9 && (chi - 62.75).abs() < 1e-9, "got ({clo}, {chi})");

        // Selected highlight box uses the bar's pixel height (10 px here), not hardcoded TAG_HEIGHT (18 px).
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 400.0 };
        let y = |p: f64| 300.0 - (p - 62.0) as f32 * 200.0; // $0.05 -> 10 px
        let wall = [Wall { side: Side::Ask, price: 62.50, usd: 4_660_000.0, since: 1000 }];
        let mut f = Frame::default();
        f.begin(400.0, 400.0, 1.0, Color::hex(0x000000));
        let x_of = |_: i64| Some(80.0);
        let drawn = paint(&mut f, plot, &x_of, &y, 0.10, Some(&profile), &wall, 6.0, Some((62.50, Side::Ask)), 61_000, 0.0);
        assert_eq!(drawn.len(), 1);
        let expected_top = y(62.60);
        let expected_h = y(62.55) - y(62.60);
        let fill_rgba = [SELECTED_YELLOW.r, SELECTED_YELLOW.g, SELECTED_YELLOW.b, 30];
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for (i, rgba) in f.colors.chunks_exact(4).enumerate() {
            if rgba == fill_rgba {
                xs.push(f.positions[i * 2]);
                ys.push(f.positions[i * 2 + 1]);
            }
        }
        assert!(!ys.is_empty(), "selected wall highlight fill vertices");
        let min_y = ys.iter().copied().fold(f32::INFINITY, f32::min);
        let max_y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!((min_y - expected_top).abs() < 0.01, "y={min_y} expected={expected_top}");
        assert!(((max_y - min_y) - expected_h).abs() < 0.01, "h={} expected={expected_h}", max_y - min_y);
        assert!((max_x - plot.right()).abs() < 0.01, "extends to plot right: max_x={max_x}");
        // Pill tag itself stays readable at TAG_HEIGHT (18 px) centered on the bar.
        assert!((drawn[0].0.h - TAG_HEIGHT).abs() < 0.01);
        assert!(((drawn[0].0.y + drawn[0].0.h * 0.5) - (expected_top + expected_h * 0.5)).abs() < 0.01);
    }

    #[test]
    fn sizes_read_as_muara_writes_them_and_the_floor_follows_the_coin() {
        assert_eq!(amount(17_234_000.0), "17.23M");
        assert_eq!(amount(845_000.0), "845K");
        assert_eq!(amount(12_340.0), "12.3K");
        assert_eq!(base_usd("BTCUSDT"), 1.5e6);
        assert_eq!(base_usd("BTCFDUSD"), 1.5e6);
        assert_eq!(base_usd("BTCDOMUSDT"), 1e5);
        assert_eq!(base_usd("BTCDOM"), 1e5);
        assert_eq!(base_usd("ethusdt"), 8e5);
        assert_eq!(base_usd("HYPEUSDT"), 3e5);
        assert_eq!(base_usd("PEPEUSDT"), 1e5);
        assert_eq!(age_label(0, 500), "up 1s");
        assert_eq!(age_label(0, 59_000), "up 59s");
        assert_eq!(age_label(0, 90_000), "up 2m");
        assert_eq!(age_label(0, 5_400_000), "up 1.5h");
        assert_eq!(age_label(0, 43_200_000), "up 12h");
        assert_eq!(age_label(0, 129_600_000), "up 1.5d");
    }
}
