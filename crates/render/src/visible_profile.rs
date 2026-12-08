//! Visible Range Volume Profile (`vpvr`): volume, bid/ask, delta, and
//! delta-inside-total-volume profiles computed over the bars currently on
//! screen, with footprint orderflow precision (falling back to OHLCV),
//! contour/envelope rendering, POC/VAH/VAL levels, and Visible Range VWAP.

use crate::color::Color;
use crate::footprint;
use crate::paint::{Align, Baseline, Frame, Rect};
use muara_core::indicators::profile::value_area;

/// What quantity each profile row displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileType {
    /// Total traded volume.
    Volume,
    /// Stacked Buy and Sell volume.
    BidAsk,
    /// Net delta (`buy - sell`).
    Delta,
    /// Total volume silhouette with net delta bars nested inside.
    DeltaAndTotal,
}

impl ProfileType {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            0 => Self::Volume,
            1 => Self::BidAsk,
            2 => Self::Delta,
            _ => Self::DeltaAndTotal,
        }
    }
}

/// How each profile row is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualStyle {
    /// Filled horizontal bars.
    Solid,
    /// Outlined hollow bars.
    Hollow,
    /// Outer contour polyline only.
    Line,
    /// Translucent bars plus outer contour polyline.
    Combined,
}

impl VisualStyle {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            0 => Self::Solid,
            1 => Self::Hollow,
            2 => Self::Line,
            _ => Self::Combined,
        }
    }
}

/// How far the POC, VAH, and VAL lines extend across the pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineReach {
    /// Only across the profile's own width (clean, no lines cutting across candles).
    ProfileOnly,
    /// Full width of the chart pane.
    FullChart,
    /// Hidden.
    Off,
}

impl LineReach {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            1 => Self::FullChart,
            2 => Self::Off,
            _ => Self::ProfileOnly,
        }
    }
}

/// Which side of the plot the profile anchors to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideMode {
    /// Right edge normally; automatically moves to the left edge when the orderbook heatmap profile is active.
    Auto,
    /// Always anchored to the left edge.
    Left,
    /// Always anchored to the right edge.
    Right,
}

impl SideMode {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            1 => Self::Left,
            2 => Self::Right,
            _ => Self::Auto,
        }
    }

    pub fn is_left(self, right_occupied: bool) -> bool {
        match self {
            Self::Auto => right_occupied,
            Self::Left => true,
            Self::Right => false,
        }
    }
}

/// Parsed `vpvr` study parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub rows: usize,
    pub va_pct: f64,
    pub width_pct: f32,
    pub side: SideMode,
    pub left_side: bool,
    pub kind: ProfileType,
    pub style: VisualStyle,
    pub envelope: bool,
    pub row_ticks: usize,
    pub use_footprint: bool,
    pub show_vwap: bool,
    pub show_labels: bool,
    pub line_reach: LineReach,
}

impl Options {
    pub fn from_params(params: &[f64]) -> Self {
        let at = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let side = SideMode::from_param(at(3, 0.0));
        Self {
            rows: (at(0, 200.0).round() as usize).clamp(5, 400),
            va_pct: at(1, 70.0).clamp(1.0, 100.0) / 100.0,
            width_pct: at(2, 14.0).clamp(5.0, 90.0) as f32,
            side,
            left_side: side == SideMode::Left,
            kind: ProfileType::from_param(at(4, 3.0)),
            style: VisualStyle::from_param(at(5, 3.0)),
            envelope: at(6, 1.0).round() as i64 != 0,
            row_ticks: (at(7, 0.0).max(0.0).round() as usize).min(100_000),
            use_footprint: at(8, 0.0).round() as i64 == 0,
            show_vwap: at(9, 0.0).round() as i64 != 0,
            show_labels: at(10, 0.0).round() as i64 != 0,
            line_reach: LineReach::from_param(at(11, 0.0)),
        }
    }
}

/// One visible candle needed by the builder.
#[derive(Clone, Copy, Debug)]
pub struct BarInput {
    pub index: usize,
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub taker_buy: Option<f64>,
}

/// Computed Visible Range Volume Profile.
#[derive(Clone, Debug)]
pub struct VisibleProfile {
    pub low: f64,
    pub step: f64,
    pub up: Vec<f64>,
    pub down: Vec<f64>,
    pub total: Vec<f64>,
    pub poc: usize,
    /// Value area row bounds `(low_row, high_row)` inclusive.
    pub area: (usize, usize),
    /// Developing VWAP points `(bar_index, vwap_price)` across the visible range.
    pub vwap: Vec<(usize, f64)>,
    /// True if at least one visible bar used footprint orderflow levels.
    pub used_footprint: bool,
}

impl VisibleProfile {
    /// The middle of the POC row, or an outer edge of the value area.
    pub fn level(&self, key: &str) -> Option<f64> {
        match key {
            "poc" => Some(self.low + self.step * (self.poc as f64 + 0.5)),
            "vah" => Some(self.low + self.step * (self.area.1 + 1) as f64),
            "val" => Some(self.low + self.step * self.area.0 as f64),
            _ => None,
        }
    }
}

/// Hard safety cap on row count when `row_ticks` is very fine on a wide viewport.
const MAX_TICK_ROWS: usize = 600;

/// Muara's row for a profile fitted to a range: `raw` rounded to 1, 2, 5 or 10
/// times a power of ten ticks, and never under one tick.
pub(crate) fn vp_nice_step(raw: f64, tick: f64) -> f64 {
    let t = if tick > 0.0 { tick } else { 0.1 };
    let ratio = (raw / t).max(1.0);
    let pow = 10f64.powf(ratio.log10().floor());
    let norm = ratio / pow;
    let mult = if norm <= 1.5 {
        1.0
    } else if norm <= 3.5 {
        2.0
    } else if norm <= 7.5 {
        5.0
    } else {
        10.0
    };
    t.max(mult * pow * t)
}

/// Number of aligned price bins of width `step` covering `[low, high]`, using the
/// same `+ 1e-9` boundary epsilon as [`compute`].
fn aligned_row_count(low: f64, high: f64, step: f64) -> usize {
    let r0 = (low / step + 1e-9).floor();
    let r1 = (high / step + 1e-9).floor();
    let count = r1 - r0 + 1.0;
    if !count.is_finite() || count >= usize::MAX as f64 {
        usize::MAX
    } else if count <= 1.0 {
        1
    } else {
        count as usize
    }
}

/// Clamp a candidate row step so `[low, high]` never exceeds `max_rows` aligned bins.
/// When the step must grow, chooses the smallest tick-aligned step on the
/// `1, 2, 5 × 10^n` ticks ladder that yields at most `max_rows` rows.
pub(crate) fn clamp_row_size(row: f64, tick: f64, low: f64, high: f64, max_rows: usize) -> f64 {
    if !(row.is_finite() && row > 0.0) {
        return row;
    }
    if !(high > low && low.is_finite() && high.is_finite()) {
        return row;
    }
    let max_rows = max_rows.max(2);
    if aligned_row_count(low, high, row) <= max_rows {
        return row;
    }
    let t = if tick.is_finite() && tick > 0.0 { tick } else { 0.1 };
    let min_ticks = (row / t).max((high - low) / (max_rows as f64 * t)).max(1.0);
    let mut exp = if min_ticks.is_finite() && min_ticks > 0.0 {
        (min_ticks.log10().floor() as i32 - 1).max(0)
    } else {
        0
    };
    const LADDER: [f64; 3] = [1.0, 2.0, 5.0];
    let mut last_valid = row;
    for _ in 0..320 {
        let pow10 = 10f64.powi(exp);
        if !pow10.is_finite() {
            break;
        }
        for &mult in &LADDER {
            let candidate = mult * pow10 * t;
            if !candidate.is_finite() || candidate <= 0.0 {
                return last_valid;
            }
            last_valid = candidate;
            if candidate >= row && aligned_row_count(low, high, candidate) <= max_rows {
                return candidate;
            }
        }
        exp += 1;
    }
    last_valid
}

/// Target price fraction per auto profile row: about 0.045% of mid-price
/// (200 ticks on BTC near 46k, 3 ticks on SOL near 61).
const AUTO_ROW_PRICE_FRACTION: f64 = 0.00045;

/// Automatic row size in ticks for `[low, high]` at exchange `tick`, targeting
/// ~0.045% of mid-price per row (whole ticks below 10 ticks, nice 1/2/5/10 × 10^n
/// ticks from 10 ticks up, tighter for narrow ranges, clamped to at most `max_rows` rows).
pub fn auto_row_size(tick: f64, low: f64, high: f64, max_rows: usize) -> f64 {
    if !(tick > 0.0 && tick.is_finite() && high > low && low.is_finite() && high.is_finite()) {
        return 0.0;
    }
    let mid = 0.5 * (low + high);
    let ticks = mid * AUTO_ROW_PRICE_FRACTION / tick;
    let price_row = if ticks < 10.0 {
        ticks.round().max(1.0) * tick
    } else {
        vp_nice_step(ticks * tick, tick)
    }
    .max(tick);
    let tight_row = vp_nice_step((high - low) / 24.0, tick);
    let row = price_row.min(tight_row).max(tick);
    clamp_row_size(row, tick, low, high, max_rows)
}

/// Compute the Visible Range Volume Profile across `bars`, using `footprint`
/// bars where timestamps match and `opts.use_footprint` is enabled.
pub fn compute(bars: &[BarInput], footprint_bars: &[footprint::Bar], tick: f64, opts: Options) -> Option<VisibleProfile> {
    if bars.is_empty() {
        return None;
    }
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for b in bars {
        if b.low.is_finite() {
            low = low.min(b.low);
        }
        if b.high.is_finite() {
            high = high.max(b.high);
        }
    }
    if !(high > low) {
        return None;
    }

    let (base, step, rows) = if opts.row_ticks > 0 && tick > 0.0 && tick.is_finite() {
        let mut s = tick * opts.row_ticks as f64;
        while ((high - low) / s).ceil() as usize + 1 > MAX_TICK_ROWS {
            s *= 2.0;
        }
        let b = (low / s + 1e-9).floor() * s;
        let n = (((high - b) / s + 1e-9).floor() as usize + 1).clamp(1, MAX_TICK_ROWS);
        (b, s, n)
    } else if tick > 0.0 && tick.is_finite() {
        let s = auto_row_size(tick, low, high, MAX_TICK_ROWS);
        let r0 = (low / s + 1e-9).floor() as i64;
        let n = ((high / s + 1e-9).floor() as i64 - r0 + 1).clamp(1, MAX_TICK_ROWS as i64) as usize;
        (r0 as f64 * s, s, n)
    } else {
        let n = opts.rows.max(1);
        (low, (high - low) / n as f64, n)
    };

    if !(step > 0.0 && step.is_finite()) {
        return None;
    }

    let mut up = vec![0.0; rows];
    let mut down = vec![0.0; rows];
    let row_of = |price: f64| (((price - base) / step + 1e-6).floor().max(0.0) as usize).min(rows - 1);

    let mut used_footprint = false;
    let mut vwap = Vec::with_capacity(bars.len());
    let (mut cum_pv, mut cum_v) = (0.0, 0.0);

    for b in bars {
        if b.volume.is_finite() && b.volume > 0.0 {
            let tp = (b.high + b.low + b.close) / 3.0;
            if tp.is_finite() {
                cum_pv += tp * b.volume;
                cum_v += b.volume;
                if cum_v > 0.0 {
                    vwap.push((b.index, cum_pv / cum_v));
                }
            }
        }

        // Try exact footprint orderflow levels for this bar when enabled.
        let mut filled_from_fp = false;
        if opts.use_footprint && !footprint_bars.is_empty() {
            if let Ok(idx) = footprint_bars.binary_search_by_key(&b.time, |fb| fb.time) {
                let fb = &footprint_bars[idx];
                if !fb.levels.is_empty() {
                    let mut fp_sum = 0.0;
                    for &(price, buy, sell) in &fb.levels {
                        if price.is_finite() && price > 0.0 {
                            let r = row_of(price);
                            if buy.is_finite() && buy > 0.0 {
                                up[r] += buy;
                                fp_sum += buy;
                            }
                            if sell.is_finite() && sell > 0.0 {
                                down[r] += sell;
                                fp_sum += sell;
                            }
                        }
                    }
                    if fp_sum > 0.0 {
                        filled_from_fp = true;
                        used_footprint = true;
                    }
                }
            }
        }

        if !filled_from_fp && b.volume.is_finite() && b.volume > 0.0 {
            let first = row_of(b.low);
            let last = row_of(b.high).max(first);
            let count = (last - first + 1) as f64;
            let (buy_vol, sell_vol) = match b.taker_buy {
                Some(tb) if tb.is_finite() && tb >= 0.0 => {
                    let bv = tb.min(b.volume);
                    (bv, (b.volume - bv).max(0.0))
                }
                _ => {
                    if b.close >= b.open {
                        (b.volume, 0.0)
                    } else {
                        (0.0, b.volume)
                    }
                }
            };
            let buy_share = buy_vol / count;
            let sell_share = sell_vol / count;
            for r in first..=last {
                up[r] += buy_share;
                down[r] += sell_share;
            }
        }
    }

    let total: Vec<f64> = up.iter().zip(&down).map(|(a, b)| a + b).collect();
    let poc = (0..rows).max_by(|a, b| total[*a].total_cmp(&total[*b]))?;
    if !(total[poc] > 0.0) {
        return None;
    }
    let area = value_area(&total, poc, opts.va_pct);
    Some(VisibleProfile { low: base, step, up, down, total, poc, area, vwap, used_footprint })
}

/// Colour and visibility choices for painting the visible profile.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub up: Color,
    pub up_off: bool,
    pub down: Color,
    pub down_off: bool,
    pub volume: Color,
    pub volume_off: bool,
    pub contour: Color,
    pub contour_off: bool,
    pub poc: Color,
    pub poc_width: f32,
    pub poc_off: bool,
    pub va: Color,
    pub va_width: f32,
    pub va_off: bool,
    pub vwap: Color,
    pub vwap_width: f32,
    pub vwap_off: bool,
    pub label_bg: Color,
}

impl Palette {
    pub const DEFAULT_UP: Color = Color::hex(0x38bdf8);
    pub const DEFAULT_DOWN: Color = Color::hex(0x8b5cf6);
    pub const DEFAULT_VOLUME: Color = Color::hex(0x6d5cae);
    pub const DEFAULT_CONTOUR: Color = Color::hex(0xc084fc);
    pub const DEFAULT_POC: Color = Color::hex(0xf43f5e);
    pub const DEFAULT_VA: Color = Color::hex(0x7dd3fc);
    pub const DEFAULT_VWAP: Color = Color::hex(0xf59e0b);
}

/// Paint context borrowed from `Chart`.
pub struct View<'a> {
    pub plot: Rect,
    pub x_of: &'a dyn Fn(usize) -> f32,
    pub y_of: &'a dyn Fn(f64) -> f32,
    pub font: f32,
}

/// Paint the Visible Range Volume Profile, optional contour/envelope,
/// POC/VAH/VAL lines + labels, and developing Visible VWAP curve.
pub fn paint(f: &mut Frame, view: &View<'_>, p: &VisibleProfile, opts: Options, pal: Palette) {
    let plot = view.plot;
    let n = p.total.len();
    if n == 0 || !(p.total[p.poc] > 0.0) {
        return;
    }

    let longest_vol = p.total[p.poc];
    let longest_delta = p
        .up
        .iter()
        .zip(&p.down)
        .map(|(u, d)| (u - d).abs())
        .fold(0.0_f64, f64::max)
        .max(f64::MIN_POSITIVE);

    let room = plot.w * opts.width_pct / 100.0;
    let anchor_x = if opts.left_side { plot.x } else { plot.right() };
    let at = |along: f32, len: f32| if opts.left_side { plot.x + along } else { plot.right() - along - len };
    let tip_x = |len: f32| if opts.left_side { plot.x + len } else { plot.right() - len };

    let draw_bars = opts.style != VisualStyle::Line;
    let hollow = opts.style == VisualStyle::Hollow;

    // 1. Optional developing Visible VWAP curve behind the profile bars & levels.
    if opts.show_vwap && !pal.vwap_off && p.vwap.len() >= 2 {
        let pts: Vec<(f32, f32)> = p.vwap.iter().map(|&(idx, price)| ((view.x_of)(idx), (view.y_of)(price))).collect();
        f.polyline(&pts, pal.vwap_width.max(1.0), pal.vwap.with_alpha(225));
    }

    // 2. Profile rows (Volume / BidAsk / Delta / DeltaAndTotal).
    let mut widths: Vec<f32> = Vec::with_capacity(n);
    for r in 0..n {
        let total_w = (room * (p.total[r] / longest_vol) as f32).clamp(0.0, room);
        let row_w = match opts.kind {
            ProfileType::Delta => (room * ((p.up[r] - p.down[r]).abs() / longest_delta) as f32).clamp(0.0, room),
            _ => total_w,
        };
        widths.push(row_w);

        if !draw_bars || !(p.total[r] > 0.0) {
            continue;
        }
        let top = (view.y_of)(p.low + p.step * (r + 1) as f64);
        let bottom = (view.y_of)(p.low + p.step * r as f64);
        if bottom < plot.y || top > plot.bottom() {
            continue;
        }
        let raw_h = (bottom - top).max(1.0);
        let gap = if raw_h >= 3.0 { 1.0 } else { 0.0 };
        let height = (raw_h - gap).max(1.0);
        let in_va = r >= p.area.0 && r <= p.area.1;
        let alpha = if in_va { 0x90 } else { 0x38 };

        match opts.kind {
            ProfileType::Volume => {
                if !pal.volume_off && total_w > 0.0 {
                    let fill_a = if opts.style == VisualStyle::Combined {
                        if in_va { 0x42 } else { 0x1e }
                    } else {
                        alpha
                    };
                    let c = if r == p.poc && !pal.poc_off { pal.poc.faded(if in_va { 0x80 } else { 0x48 }) } else { pal.volume.faded(fill_a) };
                    if hollow {
                        f.stroke_rect(at(0.0, total_w), top, total_w, height, 1.0, c);
                    } else {
                        f.rect(at(0.0, total_w), top, total_w, height, c);
                    }
                }
            }
            ProfileType::BidAsk => {
                let a = room * (p.up[r] / longest_vol) as f32;
                let b = room * (p.down[r] / longest_vol) as f32;
                if !pal.up_off && a > 0.0 {
                    if hollow {
                        f.stroke_rect(at(0.0, a), top, a, height, 1.0, pal.up.faded(alpha));
                    } else {
                        f.rect(at(0.0, a), top, a, height, pal.up.faded(alpha));
                    }
                }
                if !pal.down_off && b > 0.0 {
                    if hollow {
                        f.stroke_rect(at(a, b), top, b, height, 1.0, pal.down.faded(alpha));
                    } else {
                        f.rect(at(a, b), top, b, height, pal.down.faded(alpha));
                    }
                }
            }
            ProfileType::Delta => {
                let delta = p.up[r] - p.down[r];
                let w = (room * (delta.abs() / longest_delta) as f32).clamp(0.0, room);
                if w > 0.0 {
                    let (ink, off) = if delta >= 0.0 { (pal.up, pal.up_off) } else { (pal.down, pal.down_off) };
                    if !off {
                        if hollow {
                            f.stroke_rect(at(0.0, w), top, w, height, 1.0, ink.faded(alpha));
                        } else {
                            f.rect(at(0.0, w), top, w, height, ink.faded(alpha));
                        }
                    }
                }
            }
            ProfileType::DeltaAndTotal => {
                // Seamless dark-tinted volume interior (no horizontal stripe gaps) so the
                // stepped outer contour and right-edge delta needles stand out cleanly.
                if !pal.volume_off && total_w > 0.0 {
                    let vol_a = if in_va { 0x13 } else { 0x07 };
                    let bg = if r == p.poc && !pal.poc_off { pal.poc.faded(0x28) } else { pal.volume.faded(vol_a) };
                    if hollow {
                        f.stroke_rect(at(0.0, total_w), top, total_w, height, 1.0, bg);
                    } else {
                        f.rect(at(0.0, total_w), top, total_w, raw_h, bg);
                    }
                }
                // Right-edge Delta micro-bars: intensity-graded so weak deltas form a subtle
                // deep aura along the edge while strong buy/sell imbalances glow brightly.
                let delta = p.up[r] - p.down[r];
                if delta.abs() > 0.0 && total_w > 0.0 {
                    let norm = (delta.abs() / longest_delta).clamp(0.0, 1.0).powf(0.68);
                    let dw = (room * 0.58 * norm as f32).min(total_w);
                    if dw > 0.5 {
                        let (base_ink, off) = if delta >= 0.0 { (pal.up, pal.up_off) } else { (pal.down, pal.down_off) };
                        if !off {
                            let use_compat_alpha = pal.up == pal.down;
                            let bar_a = if use_compat_alpha {
                                alpha
                            } else {
                                let lo = if in_va { 48.0 } else { 24.0 };
                                let hi = if in_va { 235.0 } else { 150.0 };
                                (lo + (hi - lo) * norm as f32).round().clamp(0.0, 255.0) as u8
                            };
                            let bar_h = if raw_h >= 2.5 { (raw_h - 0.8).max(1.2) } else { raw_h.max(1.0) };
                            let bar_y = top + (raw_h - bar_h) * 0.5;
                            if hollow {
                                f.stroke_rect(at(0.0, dw), bar_y, dw, bar_h, 1.0, base_ink.faded(bar_a));
                            } else {
                                f.rect(at(0.0, dw), bar_y, dw, bar_h, base_ink.faded(bar_a));
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Crisp stepped horizontal-vertical outer contour (matching high-res stepped profile envelope).
    let draw_contour = !pal.contour_off && (opts.style == VisualStyle::Line || opts.style == VisualStyle::Combined || opts.envelope);
    if draw_contour && n >= 2 {
        let mut pts: Vec<(f32, f32)> = Vec::with_capacity(n * 2 + 2);
        let y_first_bot = (view.y_of)(p.low);
        pts.push((anchor_x, y_first_bot));
        for (r, &w) in widths.iter().enumerate() {
            let y_bot = (view.y_of)(p.low + p.step * r as f64);
            let y_top = (view.y_of)(p.low + p.step * (r + 1) as f64);
            pts.push((tip_x(w), y_bot));
            pts.push((tip_x(w), y_top));
        }
        let y_last_top = (view.y_of)(p.low + p.step * n as f64);
        pts.push((anchor_x, y_last_top));

        // Outside Value Area: muted version of contour colour.
        let outer_ink = pal.contour.with_alpha(0x58);
        f.polyline(&pts, 1.0, outer_ink);

        // Inside Value Area: crisp stepped contour.
        if p.area.1 > p.area.0 {
            let mut va_pts: Vec<(f32, f32)> = Vec::with_capacity((p.area.1 - p.area.0 + 1) * 2);
            for (r, &w) in widths.iter().enumerate().take(p.area.1 + 1).skip(p.area.0) {
                let y_bot = (view.y_of)(p.low + p.step * r as f64);
                let y_top = (view.y_of)(p.low + p.step * (r + 1) as f64);
                va_pts.push((tip_x(w), y_bot));
                va_pts.push((tip_x(w), y_top));
            }
            if va_pts.len() >= 2 {
                f.polyline(&va_pts, 1.3, pal.contour.with_alpha(0xd8));
            }
        }

        // High-Volume Peak / POC nose accent using the POC highlight colour.
        let peak_thr = room * 0.78;
        let mut seg: Vec<(f32, f32)> = Vec::new();
        let flush_peak = |f: &mut Frame, seg: &mut Vec<(f32, f32)>| {
            if seg.len() >= 2 {
                f.polyline(seg, 1.4, pal.poc.with_alpha(0xe8));
            }
            seg.clear();
        };
        for (r, &w) in widths.iter().enumerate() {
            if w >= peak_thr {
                let y_bot = (view.y_of)(p.low + p.step * r as f64);
                let y_top = (view.y_of)(p.low + p.step * (r + 1) as f64);
                seg.push((tip_x(w), y_bot));
                seg.push((tip_x(w), y_top));
            } else {
                flush_peak(f, &mut seg);
            }
        }
        flush_peak(f, &mut seg);
    }

    // 4. Key horizontal lines (POC solid, VAH/VAL subtle dashed): scoped to the profile width by default.
    if opts.line_reach != LineReach::Off {
        let (x0, x1) = match opts.line_reach {
            LineReach::FullChart => (plot.x, plot.right()),
            LineReach::ProfileOnly => {
                if opts.left_side {
                    (plot.x, (plot.x + room).min(plot.right()))
                } else {
                    ((plot.right() - room).max(plot.x), plot.right())
                }
            }
            LineReach::Off => (plot.x, plot.x),
        };
        let label_x = if opts.left_side { (plot.x + room + 5.0).min(plot.right() - 24.0) } else { (plot.right() - room - 5.0).max(plot.x + 24.0) };
        let label_align = if opts.left_side { Align::Left } else { Align::Right };
        let label_font = (view.font - 2.0).max(9.0);

        if !pal.poc_off {
            if let Some(poc_price) = p.level("poc") {
                let y = (view.y_of)(poc_price);
                if y >= plot.y && y <= plot.bottom() {
                    f.hline(x0, x1, y, pal.poc_width.max(1.0), pal.poc.with_alpha(0xd8));
                    if opts.show_labels {
                        f.text(label_x, y, "POC", pal.poc, label_align, Baseline::Middle, label_font, Some(pal.label_bg), Some(plot));
                    }
                }
            }
        }
        if !pal.va_off {
            for (key, tag) in [("vah", "VAH"), ("val", "VAL")] {
                if let Some(lvl_price) = p.level(key) {
                    let y = (view.y_of)(lvl_price);
                    if y >= plot.y && y <= plot.bottom() {
                        f.dashed_line(x0, y, x1, y, pal.va_width.max(1.0), pal.va.with_alpha(0xa8), 4.0, 3.0);
                        if opts.show_labels {
                            f.text(label_x, y, tag, pal.va, label_align, Baseline::Middle, label_font, Some(pal.label_bg), Some(plot));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(index: usize, time: i64, open: f64, high: f64, low: f64, close: f64, volume: f64, taker_buy: Option<f64>) -> BarInput {
        BarInput { index, time, open, high, low, close, volume, taker_buy }
    }

    #[test]
    fn footprint_levels_produce_exact_buy_sell_and_delta_profile() {
        let bars = vec![
            bar(0, 1_000, 100.0, 102.0, 99.0, 101.0, 100.0, None),
            bar(1, 2_000, 101.0, 103.0, 100.0, 100.5, 100.0, None),
        ];
        let fp = vec![
            footprint::Bar { time: 1_000, levels: vec![(100.0, 40.0, 10.0), (101.0, 20.0, 30.0)], ..Default::default() },
            footprint::Bar { time: 2_000, levels: vec![(101.0, 15.0, 55.0), (102.0, 30.0, 0.0)], ..Default::default() },
        ];
        let opts = Options { row_ticks: 10, ..Options::from_params(&[]) };
        let p = compute(&bars, &fp, 0.1, opts).expect("profile");
        assert!(p.used_footprint);
        assert!((p.step - 1.0).abs() < 1e-9);
        // Row at 101.0 has buy=35, sell=85 -> total=120 (POC), delta=-50.
        let r101 = ((101.0 - p.low) / p.step).round() as usize;
        assert_eq!(p.poc, r101);
        assert!((p.up[r101] - 35.0).abs() < 1e-6);
        assert!((p.down[r101] - 85.0).abs() < 1e-6);
        assert_eq!(p.vwap.len(), 2);
    }

    #[test]
    fn combined_delta_total_with_envelope_and_vwap_paints_cleanly() {
        let bars = vec![
            bar(0, 1_000, 100.0, 104.0, 98.0, 103.0, 200.0, Some(150.0)),
            bar(1, 2_000, 103.0, 105.0, 101.0, 102.0, 300.0, Some(100.0)),
        ];
        let opts = Options::from_params(&[20.0, 70.0, 25.0, 0.0, 3.0, 3.0, 1.0, 0.0, 0.0, 1.0, 1.0]);
        let p = compute(&bars, &[], 0.1, opts).expect("profile");
        let mut f = Frame::default();
        f.begin(800.0, 400.0, 1.0, Color::hex(0x0b0e14));
        let x_of = |i: usize| 100.0 + i as f32 * 40.0;
        let y_of = |price: f64| ((106.0 - price) / 10.0 * 400.0) as f32;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 800.0, h: 400.0 }, x_of: &x_of, y_of: &y_of, font: 11.0 };
        let pal = Palette {
            up: Palette::DEFAULT_UP,
            up_off: false,
            down: Palette::DEFAULT_DOWN,
            down_off: false,
            volume: Palette::DEFAULT_VOLUME,
            volume_off: false,
            contour: Palette::DEFAULT_CONTOUR,
            contour_off: false,
            poc: Palette::DEFAULT_POC,
            poc_width: 1.2,
            poc_off: false,
            va: Palette::DEFAULT_VA,
            va_width: 1.2,
            va_off: false,
            vwap: Palette::DEFAULT_VWAP,
            vwap_width: 1.5,
            vwap_off: false,
            label_bg: Color::hex(0x0b0e14).with_alpha(200),
        };
        paint(&mut f, &view, &p, opts, pal);
        assert!(f.vertex_count() > 20, "bars + contour + levels + vwap painted");
        assert!(f.texts.iter().any(|t| t.text == "POC"));
        assert!(f.texts.iter().any(|t| t.text == "VAH"));
        assert!(f.texts.iter().any(|t| t.text == "VAL"));
    }

    #[test]
    fn auto_row_size_matches_compute_and_is_whole_number_of_ticks() {
        let bars = vec![
            bar(0, 1_000, 60.2, 61.5, 60.0, 61.0, 100.0, Some(60.0)),
            bar(1, 2_000, 61.0, 62.0, 60.8, 61.8, 120.0, Some(50.0)),
        ];
        let tick = 0.01;
        // Pass a small `rows` value alongside `row_ticks = 0` to verify `opts.rows` is ignored.
        let opts = Options { rows: 10, row_ticks: 0, ..Options::from_params(&[]) };
        let p = compute(&bars, &[], tick, opts).expect("profile");
        let expected = auto_row_size(tick, 60.0, 62.0, MAX_TICK_ROWS);
        assert!((p.step - expected).abs() < 1e-12, "compute step {} != auto_row_size {}", p.step, expected);
        let ticks = p.step / tick;
        assert!((ticks - ticks.round()).abs() < 1e-9 && ticks.round() >= 1.0, "step {} must be a whole number of ticks ({})", p.step, tick);
        let r0 = (60.0 / p.step + 1e-9).floor() as i64;
        let expected_rows = ((62.0 / p.step + 1e-9).floor() as i64 - r0 + 1) as usize;
        assert!((p.low - r0 as f64 * p.step).abs() < 1e-12);
        assert_eq!(p.total.len(), expected_rows);
    }

    #[test]
    fn auto_step_does_not_jump_when_visible_price_range_widens() {
        let tick = 0.01;
        let opts = Options { rows: 20, row_ticks: 0, ..Options::from_params(&[]) };
        let narrow = vec![
            bar(0, 1_000, 60.2, 61.4, 60.0, 61.0, 100.0, None),
            bar(1, 2_000, 61.0, 62.0, 60.8, 61.7, 100.0, None),
        ];
        let wide = vec![
            bar(0, 1_000, 59.0, 61.4, 58.0, 61.0, 100.0, None),
            bar(1, 2_000, 61.0, 64.0, 60.8, 63.2, 100.0, None),
        ];
        let p_narrow = compute(&narrow, &[], tick, opts).expect("narrow");
        let p_wide = compute(&wide, &[], tick, opts).expect("wide");
        assert!((p_narrow.step - p_wide.step).abs() < 1e-12, "step must depend on price level and tick, not range: {} vs {}", p_narrow.step, p_wide.step);
        assert!(p_wide.total.len() > p_narrow.total.len() * 2, "widening 2.0 -> 6.0 should roughly triple row count: {} vs {}", p_wide.total.len(), p_narrow.total.len());
    }

    #[test]
    fn auto_row_size_targets_045_pct_btc_200_ticks_and_sol_3_ticks() {
        let btc = auto_row_size(0.1, 45_000.0, 48_340.0, MAX_TICK_ROWS);
        assert!((btc - 20.0).abs() < 1e-9, "expected BTC auto row = 20.0 (200 ticks), got {}", btc);

        let sol = auto_row_size(0.01, 58.0, 64.16, MAX_TICK_ROWS);
        assert!((sol - 0.03).abs() < 1e-9, "expected SOL auto row = 0.03 (3 ticks), got {}", sol);

        let narrow_sol = auto_row_size(0.01, 61.0, 61.24, MAX_TICK_ROWS);
        assert!(narrow_sol <= 0.01 + 1e-9, "expected narrow SOL range <= 0.01, got {}", narrow_sol);

        let sol_60_62 = auto_row_size(0.01, 60.0, 62.0, MAX_TICK_ROWS);
        let sol_56_66 = auto_row_size(0.01, 56.0, 66.0, MAX_TICK_ROWS);
        assert!((sol_60_62 - 0.03).abs() < 1e-9 && (sol_56_66 - 0.03).abs() < 1e-9, "widening range at same mid ~61 should keep 0.03: {} vs {}", sol_60_62, sol_56_66);
    }

    #[test]
    fn manual_row_ticks_still_uses_tick_times_row_ticks() {
        let bars = vec![
            bar(0, 1_000, 60.2, 61.5, 60.0, 61.0, 100.0, None),
            bar(1, 2_000, 61.0, 62.0, 60.8, 61.8, 120.0, None),
        ];
        let tick = 0.01;
        let opts = Options { row_ticks: 5, ..Options::from_params(&[]) };
        let p = compute(&bars, &[], tick, opts).expect("profile");
        assert!((p.step - 0.05).abs() < 1e-12, "expected tick*5 = 0.05, got {}", p.step);
    }

    #[test]
    fn boundary_footprint_levels_land_in_exact_rows_without_sawtooth() {
        // Tick 0.01, 3-tick rows (0.03), prices 60.00..=63.00: 100 full rows of 3 levels + 1 top boundary level.
        let levels_sol: Vec<(f64, f64, f64)> = (6000..=6300).map(|i| (i as f64 * 0.01, 1.0, 0.0)).collect();
        let bars_sol = vec![bar(0, 1_000, 60.0, 63.0, 60.0, 63.0, levels_sol.len() as f64, None)];
        let fp_sol = vec![footprint::Bar { time: 1_000, levels: levels_sol, ..Default::default() }];

        for (label, opts) in [
            ("auto", Options { row_ticks: 0, ..Options::from_params(&[]) }),
            ("manual", Options { row_ticks: 3, ..Options::from_params(&[]) }),
        ] {
            let p = compute(&bars_sol, &fp_sol, 0.01, opts).expect("sol profile");
            assert!(p.used_footprint);
            assert!((p.step - 0.03).abs() < 1e-12, "{label}: expected step 0.03, got {}", p.step);
            assert!((p.low - 60.0).abs() < 1e-9, "{label}: expected base 60.0, got {}", p.low);
            assert_eq!(p.total.len(), 101, "{label}: expected 101 rows, got {}", p.total.len());
            for (r, &v) in p.total[..100].iter().enumerate() {
                assert!(
                    (v - 3.0).abs() < 1e-9,
                    "{label}: full row {r} (price {:.2}) received {v} levels instead of 3",
                    p.low + r as f64 * p.step
                );
            }
            assert!((p.total[100] - 1.0).abs() < 1e-9, "{label}: top boundary row received {} instead of 1", p.total[100]);
        }

        // Tick 0.001, 3-tick rows (0.003), prices 1.500..=1.800.
        let levels_fine: Vec<(f64, f64, f64)> = (1500..=1800).map(|i| (i as f64 * 0.001, 1.0, 0.0)).collect();
        let bars_fine = vec![bar(0, 1_000, 1.5, 1.8, 1.5, 1.8, levels_fine.len() as f64, None)];
        let fp_fine = vec![footprint::Bar { time: 1_000, levels: levels_fine, ..Default::default() }];
        let opts_fine = Options { row_ticks: 3, ..Options::from_params(&[]) };
        let pf = compute(&bars_fine, &fp_fine, 0.001, opts_fine).expect("fine profile");
        assert_eq!(pf.total.len(), 101);
        for (r, &v) in pf.total[..100].iter().enumerate() {
            assert!((v - 3.0).abs() < 1e-9, "fine full row {r} received {v} levels instead of 3");
        }
        assert!((pf.total[100] - 1.0).abs() < 1e-9, "fine top row received {} instead of 1", pf.total[100]);
    }

    fn assert_whole_ticks(step: f64, tick: f64, ctx: &str) {
        let ticks = step / tick;
        assert!(
            ticks >= 1.0 - 1e-9 && ((ticks - ticks.round()).abs() / ticks.max(1.0)) < 1e-9,
            "{ctx}: step {step} is not a whole multiple of tick {tick} (ratio {ticks})"
        );
    }

    fn assert_125_tick_multiple(step: f64, tick: f64, ctx: &str) {
        assert_whole_ticks(step, tick, ctx);
        let ticks = (step / tick).round();
        let exp = ticks.log10().floor();
        let norm = ticks / 10f64.powf(exp);
        let is_125 = [1.0, 2.0, 5.0, 10.0].iter().any(|&m| (norm - m).abs() < 1e-6);
        assert!(is_125, "{ctx}: {ticks} ticks (step {step}, tick {tick}) is not on 1/2/5×10^n ladder (norm={norm})");
    }

    #[test]
    fn cap_uses_stable_tick_aligned_125_ladder_and_keeps_normal_cases() {
        let tick = 0.1;
        let r_90k = auto_row_size(tick, 60_000.0, 90_000.0, MAX_TICK_ROWS);
        let r_91k = auto_row_size(tick, 60_000.0, 91_000.0, MAX_TICK_ROWS);
        assert!((r_90k - r_91k).abs() < 1e-12, "row size drifted across scroll at cap: 60k-90k={r_90k} vs 60k-91k={r_91k}");
        assert_125_tick_multiple(r_90k, tick, "BTC 60k-90k capped");
        assert!((r_90k - 100.0).abs() < 1e-9, "expected 100.0 (1000 ticks), got {r_90k}");

        for (hi, step) in [(90_000.0, r_90k), (91_000.0, r_91k)] {
            let r0 = (60_000.0 / step + 1e-9).floor() as i64;
            let rows = ((hi / step + 1e-9).floor() as i64 - r0 + 1) as usize;
            assert!(rows <= MAX_TICK_ROWS, "range 60k..{hi} at step {step} yielded {rows} > {MAX_TICK_ROWS}");
        }

        // Smallest ladder step that fits: 60,000..89,900 fits in 599 rows at 50.0 (500 ticks).
        let r_fit50 = auto_row_size(tick, 60_000.0, 89_900.0, MAX_TICK_ROWS);
        assert_125_tick_multiple(r_fit50, tick, "BTC 60k-89.9k capped");
        assert!((r_fit50 - 50.0).abs() < 1e-9, "expected smallest fitting ladder step 50.0, got {r_fit50}");

        // Aligned boundary case: 60,001..89,999 fits in exactly 600 rows at 50.0 even though span/599 > 50.
        let r_exact600 = auto_row_size(tick, 60_001.0, 89_999.0, MAX_TICK_ROWS);
        assert_125_tick_multiple(r_exact600, tick, "BTC 60001-89999 capped");
        assert!((r_exact600 - 50.0).abs() < 1e-9, "expected 50.0 (600 aligned rows), got {r_exact600}");

        // FRVP 2000-row cap via clamp_row_size also stays tick-aligned on 1/2/5 ladder.
        let frvp_capped = clamp_row_size(0.1, 0.1, 60_000.0, 90_000.0, 2_000);
        assert_125_tick_multiple(frvp_capped, 0.1, "FRVP 2000-row cap");
        assert!((frvp_capped - 20.0).abs() < 1e-9, "expected 20.0 (200 ticks), got {frvp_capped}");

        // Normal SOL-like case (mid 61.08, range 58.0..64.16) remains 0.03 (3 ticks).
        let sol = auto_row_size(0.01, 58.0, 64.16, MAX_TICK_ROWS);
        assert_whole_ticks(sol, 0.01, "SOL normal");
        assert!((sol - 0.03).abs() < 1e-12, "expected SOL 0.03 unchanged, got {sol}");

        // End-to-end compute() at cap produces identical step and <= MAX_TICK_ROWS rows.
        let auto_opts = Options { row_ticks: 0, ..Options::from_params(&[]) };
        let p90 = compute(&[bar(0, 1_000, 60_000.0, 90_000.0, 60_000.0, 85_000.0, 100.0, None)], &[], 0.1, auto_opts).expect("p90");
        let p91 = compute(&[bar(0, 1_000, 60_000.0, 91_000.0, 60_000.0, 85_000.0, 100.0, None)], &[], 0.1, auto_opts).expect("p91");
        assert!((p90.step - p91.step).abs() < 1e-12);
        assert_125_tick_multiple(p90.step, 0.1, "compute capped");
        assert!(p90.total.len() <= MAX_TICK_ROWS && p91.total.len() <= MAX_TICK_ROWS);

        // Sweep across diverse ticks, spans, and caps: always a whole number of ticks and <= max_rows.
        for &(t, lo, hi, cap) in &[
            (1e-5, 0.004, 0.02, 600),
            (0.001, 1.5, 4.5, 600),
            (0.01, 58.0, 64.16, 600),
            (0.01, 10.0, 250.0, 600),
            (0.1, 45_000.0, 48_340.0, 600),
            (0.1, 60_000.0, 90_000.0, 600),
            (0.1, 60_000.0, 91_000.0, 600),
            (0.1, 10_000.0, 150_000.0, 2_000),
            (1.0, 1_000.0, 25_000.0, 50),
        ] {
            let s = auto_row_size(t, lo, hi, cap);
            assert_whole_ticks(s, t, "sweep");
            let count = aligned_row_count(lo, hi, s);
            assert!(count <= cap, "sweep ({t}, {lo}..{hi}, cap={cap}): step={s} produced {count} > {cap}");
        }
    }
}
