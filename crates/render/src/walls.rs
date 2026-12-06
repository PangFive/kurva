//! Bid and ask walls on the resting-liquidity heatmap: the levels that stand
//! well above the book around them, tagged at the right edge with their size.
//!
//! The tracker is Muara's, ported from its order-book kernel. Per column, the
//! threshold is `max(base, min(6 × median within 1 %, max(4th largest within
//! the range, 1.5 × median))) × mult`. A level must hold above it (or above
//! 60 % of it once tracked) for `need` columns in a row to show, and is dropped
//! after `need` columns below it or once it leaves the range.

use crate::color::Color;
use crate::heatmap::{Grid, Profile};
use crate::paint::{Align, Baseline, Frame, Rect};
use std::collections::{HashMap, HashSet};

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
const TAG_GAP: f32 = 21.0;
const TAG_HEIGHT: f32 = 18.0;
const TAG_RADIUS: f32 = 5.0;
const TAG_TEXT: f32 = 10.5;

/// The floor under the threshold, in USD, for a market's coin.
pub fn base_usd(symbol: &str) -> f64 {
    let coin = symbol.trim().to_uppercase();
    for (prefix, usd) in [("BTC", 1.5e6), ("ETH", 8e5), ("SOL", 3e5), ("XRP", 3e5), ("BNB", 3e5), ("DOGE", 3e5), ("HYPE", 3e5)] {
        if coin.starts_with(prefix) {
            return usd;
        }
    }
    1e5
}

#[derive(Clone, Debug)]
struct Tracked {
    side: Side,
    price: f64,
    first: i64,
    seen: u32,
    missed: u32,
    usd: f64,
    shown: bool,
}

fn median(mut values: Vec<f64>) -> f64 {
    values.retain(|v| v.is_finite() && *v > 0.0);
    if values.is_empty() {
        return f64::INFINITY;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        0.5 * (values[n / 2 - 1] + values[n / 2])
    }
}

/// The walls standing at the grid's last column, biggest first. `mid_at` gives
/// the price at a column's time; a column without one is passed over. `range`
/// is a share of the price (0.03 for ±3 %).
pub fn scan(grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, mult: f64, need: u32) -> Vec<Wall> {
    scan_kept(&mut Kept::default(), 0, i64::MIN, grid, mid_at, base, range, mult, need)
}

/// What the walk had found by the columns that will not change, kept from one
/// frame to the next: only the newest columns, whose price still moves, are
/// walked again.
#[derive(Debug, Default)]
pub struct Kept {
    key: u64,
    tracked: HashMap<(Side, usize), Tracked>,
}

/// `scan`, walking again only the columns from `settled` on (their price is the
/// live bar's) and those whose `generation` (the data, the bars) is new.
#[allow(clippy::too_many_arguments)]
pub fn scan_kept(kept: &mut Kept, generation: u64, settled: i64, grid: &Grid, mid_at: &dyn Fn(i64) -> Option<f64>, base: f64, range: f64, mult: f64, need: u32) -> Vec<Wall> {
    let g = grid.step;
    if !(g > 0.0) || grid.times.is_empty() {
        return Vec::new();
    }
    let need = need.max(1);
    let split = grid.times.partition_point(|t| *t < settled);
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (generation, split, grid.times.len(), grid.cells.len(), base.to_bits(), range.to_bits(), mult.to_bits(), need).hash(&mut h);
        h.finish()
    };
    if kept.key != key || generation == 0 {
        kept.key = key;
        kept.tracked.clear();
        for col in 0..split {
            walk(&mut kept.tracked, grid, col, mid_at, range, base, mult, need);
        }
    }
    let mut tracked = kept.tracked.clone();
    for col in split..grid.times.len() {
        walk(&mut tracked, grid, col, mid_at, range, base, mult, need);
    }
    let mut walls: Vec<Wall> = tracked.into_values().filter(|w| w.shown).map(|w| Wall { side: w.side, price: w.price, usd: w.usd, since: w.first }).collect();
    walls.sort_by(|a, b| b.usd.total_cmp(&a.usd));
    walls
}

/// One column: its cells within `range` of the price, the threshold from them,
/// and the walls it shows, keeps or lets go.
#[allow(clippy::too_many_arguments)]
fn walk(tracked: &mut HashMap<(Side, usize), Tracked>, grid: &Grid, col: usize, mid_at: &dyn Fn(i64) -> Option<f64>, range: f64, base: f64, mult: f64, need: u32) {
    let time = grid.times[col];
    let Some(mid) = mid_at(time).filter(|m| m.is_finite() && *m > 0.0) else { return };
    let (lo, hi) = (mid * (1.0 - range), mid * (1.0 + range));
    // The rows whose foot lies in [lo, hi], found by halving: the feet rise.
    let (from, to) = (grid.prices.partition_point(|p| *p < lo), grid.prices.partition_point(|p| *p <= hi));
    let cells = grid.column_rows(col, from, to);
    let in_range = || cells.iter().map(|&(_, row, value)| (row as usize, grid.prices[row as usize], f64::from(value)));
    let mut near = Vec::new();
    let mut top = [0.0_f64; 4];
    for (_, price, usd) in in_range() {
        if (price / mid - 1.0).abs() <= 0.01 {
            near.push(usd);
        }
        if usd > top[3] {
            let mut i = 3;
            while i > 0 && usd > top[i - 1] {
                top[i] = top[i - 1];
                i -= 1;
            }
            top[i] = usd;
        }
    }
    let med = median(near);
    let threshold = base.max((med * 6.0).min(top[3].max(1.5 * med))) * mult;
    let mut seen: HashSet<(Side, usize)> = HashSet::new();
    for (row, price, usd) in in_range() {
        let side = if price < mid { Side::Bid } else { Side::Ask };
        let key = (side, row);
        let exists = tracked.contains_key(&key);
        if !(usd >= threshold || (exists && usd >= 0.6 * threshold)) {
            continue;
        }
        seen.insert(key);
        let wall = tracked.entry(key).or_insert(Tracked { side, price, first: time, seen: 0, missed: 0, usd: 0.0, shown: false });
        wall.seen += 1;
        wall.missed = 0;
        wall.usd = usd;
        if wall.seen >= need {
            wall.shown = true;
        }
    }
    tracked.retain(|key, wall| {
        if seen.contains(key) {
            return true;
        }
        if wall.price < lo || wall.price > hi {
            return false;
        }
        wall.missed += 1;
        wall.missed < need
    });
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
    if secs >= 86_400 {
        format!("up {:.1}d", secs as f64 / 86_400.0)
    } else if secs >= 3_600 {
        format!("up {:.1}h", secs as f64 / 3_600.0)
    } else if secs >= 60 {
        format!("up {}m", secs / 60)
    } else {
        format!("up {}s", secs)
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

/// The tags, at the plot's right edge at each wall's own price: biggest first,
/// at most seven, none within 21 px of one already placed. Returns drawn `(rect, price, side)`.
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
) -> Vec<(Rect, f64, Side)> {
    let right = plot.right() - 4.0;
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
        let width = text.chars().count() as f32 * char_width + 16.0;
        let x = right - width;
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
            let start_x = x_of(wall.since).unwrap_or(x - 56.0).clamp(plot.x + 4.0, x - 28.0);
            let span_w = (plot.right() - start_x).max(40.0);
            f.rect(start_x, band_top, span_w, band_h, SELECTED_YELLOW.with_alpha(30));
            f.stroke_rect(start_x, band_top, span_w, band_h, 1.2, SELECTED_YELLOW);
            let up_txt = age_label(wall.since, now_ms);
            let up_w = up_txt.chars().count() as f32 * char_width + 12.0;
            let badge_anchor = if start_x + up_w > x - 2.0 { band_top.min(box_top) } else { band_top };
            let up_y = (badge_anchor - 18.0).max(plot.y + 2.0);
            f.rect(start_x, up_y, up_w, 16.0, SELECTED_YELLOW);
            f.text(start_x + 6.0, up_y + 8.5, up_txt, SELECTED_DARK, Align::Left, Baseline::Middle, TAG_TEXT, None, Some(plot));
        }
        let border_c = if is_sel { SELECTED_YELLOW } else { color };
        rounded_pill(f, x, box_top, width, TAG_HEIGHT, TAG_RADIUS, if is_sel { BOX_SELECTED } else { BOX }, border_c, if is_sel { 1.8 } else { 1.4 });
        f.text(x + 8.0, y + 0.5, text, color, Align::Left, Baseline::Middle, TAG_TEXT, None, Some(plot));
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
        // Two in a row: a bid wall below the price, sized as it now stands.
        let walls = scan(&grid(&[bid.clone(), with(book(), 99_000.0, 3_000_000.0)]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(walls.len(), 1, "{walls:?}");
        assert_eq!((walls[0].side, walls[0].price, walls[0].usd, walls[0].since), (Side::Bid, 99_000.0, 3_000_000.0, 0));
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
        // At ±1 % range, 101,000 is outside.
        let ask = with(book(), 101_500.0, 5_000_000.0);
        assert!(scan(&grid(&[ask.clone(), ask]), &mid, 1.5e6, 0.01, 1.0, 2).is_empty());
    }

    #[test]
    fn a_wall_that_was_pulled_for_two_columns_is_gone_and_one_that_dips_to_sixty_percent_stays() {
        let mid = |_: i64| Some(100_000.0);
        let wall = with(book(), 99_000.0, 4_000_000.0);
        // Dips to 2.5M, over 60 % of the 1.5M floor-led threshold: still tracked and shown.
        let dipped = with(book(), 99_000.0, 1_000_000.0);
        let stays = scan(&grid(&[wall.clone(), wall.clone(), dipped]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert_eq!(stays.len(), 1, "1M is over 60 % of 1.5M: {stays:?}");
        // Gone for two columns: dropped.
        let gone = scan(&grid(&[wall.clone(), wall, book(), book()]), &mid, 1.5e6, 0.03, 1.0, 2);
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn the_biggest_walls_are_tagged_first_seven_at_most_never_crowded() {
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 400.0 };
        let y = |p: f64| 380.0 - (p - 99_000.0) as f32 * 0.2;
        let walls: Vec<Wall> = (0..12).map(|i| Wall { side: if i % 2 == 0 { Side::Bid } else { Side::Ask }, price: 99_000.0 + i as f64 * 150.0, usd: 1e6 * (20 - i) as f64, since: 0 }).collect();
        let mut f = Frame::default();
        f.begin(400.0, 400.0, 1.0, Color::hex(0x000000));
        let x_of = |_: i64| None;
        let drawn = paint(&mut f, plot, &x_of, &y, 10.0, None, &walls, 6.0, None, 60_000);
        assert_eq!(drawn.len(), 7, "seven at most");
        assert_eq!(drawn[0].1, 99_000.0, "the biggest first");
        assert!(f.texts.iter().any(|t| t.text == "Bid wall 20.00M"), "{:?}", f.texts.iter().map(|t| &t.text).collect::<Vec<_>>());
        assert!(f.texts.iter().any(|t| t.text == "Ask wall 19.00M"));
        // Two walls 5 px apart: only the bigger is tagged.
        let close = [Wall { side: Side::Bid, price: 99_000.0, usd: 2e6, since: 0 }, Wall { side: Side::Bid, price: 99_025.0, usd: 1e6, since: 0 }];
        let mut f = Frame::default();
        f.begin(400.0, 400.0, 1.0, Color::hex(0x000000));
        assert_eq!(paint(&mut f, plot, &x_of, &y, 10.0, None, &close, 6.0, None, 60_000).len(), 1);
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
        let drawn = paint(&mut f, plot, &x_of, &y, 0.10, Some(&profile), &wall, 6.0, Some((62.50, Side::Ask)), 61_000);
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
        assert_eq!(base_usd("ethusdt"), 8e5);
        assert_eq!(base_usd("PEPEUSDT"), 1e5);
    }
}
