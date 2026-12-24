//! Additional TradingView / Pravex chart series styles beyond the engine's
//! built-in Candles, Line, Footprint, and TPO modes:
//!
//! 1  Bars (OHLC)             10 Columns
//! 3  Hollow Candles          11 High-Low
//! 4  Volume Candles          12 Session Volume Profile
//! 5  Line with Markers       13 Heikin Ashi
//! 6  Step Line               14 Renko
//! 7  Area Chart              15 Line Break (3-line break)
//! 8  HLC Area                16 Kagi
//! 9  Baseline                17 Point & Figure
//!                            18 Range Bars

use muara_core::indicators::profile::{session_profile, ProfileBasis, ProfileOptions};
use muara_core::Candle;

use crate::color::Color;
use crate::paint::{Frame, Rect};
use crate::scale::{PriceScale, TimeScale};
use crate::theme::Theme;

/// Compact OHLCV bar snapshot passed from `Chart` to the style painters.
#[derive(Clone, Copy, Debug)]
pub struct PriceBar {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub live: bool,
}

/// All bar-level chart styles encoded via `price/style=<code>`.
/// Codes 0 (Candles) and 2 (Line) stay on `chart.rs`'s existing paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceStyle {
    Candles = 0,
    Ohlc = 1,
    Line = 2,
    Hollow = 3,
    VolumeCandle = 4,
    LineMarkers = 5,
    StepLine = 6,
    Area = 7,
    HlcArea = 8,
    Baseline = 9,
    Columns = 10,
    HighLow = 11,
    SessionVolume = 12,
    HeikinAshi = 13,
    Renko = 14,
    LineBreak = 15,
    Kagi = 16,
    PointFigure = 17,
    RangeBars = 18,
}

impl PriceStyle {
    pub fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Ohlc,
            2 => Self::Line,
            3 => Self::Hollow,
            4 => Self::VolumeCandle,
            5 => Self::LineMarkers,
            6 => Self::StepLine,
            7 => Self::Area,
            8 => Self::HlcArea,
            9 => Self::Baseline,
            10 => Self::Columns,
            11 => Self::HighLow,
            12 => Self::SessionVolume,
            13 => Self::HeikinAshi,
            14 => Self::Renko,
            15 => Self::LineBreak,
            16 => Self::Kagi,
            17 => Self::PointFigure,
            18 => Self::RangeBars,
            _ => Self::Candles,
        }
    }

    /// True when the style builds its own price-axis sequence (brick/column count
    /// differs from the raw time-bar count and is right-aligned to the latest slot).
    pub fn is_price_based(self) -> bool {
        matches!(self, Self::Renko | Self::LineBreak | Self::Kagi | Self::PointFigure | Self::RangeBars)
    }

    /// True when `chart.rs` should delegate painting to `paint_style`.
    pub fn is_custom(self) -> bool {
        !matches!(self, Self::Candles | Self::Line)
    }
}

pub struct StyleContext<'a> {
    pub plot: Rect,
    pub time: &'a TimeScale,
    pub scale: &'a PriceScale,
    pub theme: &'a Theme,
    pub line_color: Color,
    pub line_width: f32,
    pub body: f32,
    pub body_dev: f32,
    pub wick: f32,
    pub by_previous: bool,
    pub i0: usize,
    pub i1: usize,
}

// ---------------------------------------------------------------- transforms

/// Compute a sensible positive ATR(14)-based box/range size, guarded against zero/tiny ranges.
fn auto_box_size(bars: &[PriceBar], multiplier: f64) -> f64 {
    if bars.is_empty() {
        return 1.0;
    }
    let mut hi = f64::NEG_INFINITY;
    let mut lo = f64::INFINITY;
    for b in bars {
        hi = hi.max(b.high);
        lo = lo.min(b.low);
    }
    let span = (hi - lo).max(0.0);
    let mut tr_sum = 0.0;
    let mut tr_n = 0usize;
    let start = bars.len().saturating_sub(120);
    for idx in start..bars.len() {
        let cur = bars[idx];
        let tr = if idx > 0 {
            let pc = bars[idx - 1].close;
            (cur.high - cur.low).max((cur.high - pc).abs()).max((cur.low - pc).abs())
        } else {
            cur.high - cur.low
        };
        if tr.is_finite() && tr > 0.0 {
            tr_sum += tr;
            tr_n += 1;
        }
    }
    let avg_tr = if tr_n > 0 { tr_sum / tr_n as f64 } else { span / 40.0 };
    let last_c = bars.last().map_or(1.0, |b| b.close.abs().max(1e-8));
    // Floor at span/75 so a wild move never produces thousands of bricks.
    let raw = (avg_tr * multiplier).max(span / 75.0).max(last_c * 1e-4);
    nice_step(raw)
}

fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let exp = raw.log10().floor();
    let mag = 10.0_f64.powf(exp);
    let norm = raw / mag;
    let nice = if norm <= 1.2 {
        1.0
    } else if norm <= 2.2 {
        2.0
    } else if norm <= 3.5 {
        2.5
    } else if norm <= 6.5 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

/// True Heikin Ashi transformed bars (1:1 with raw bars).
pub fn build_heikin_ashi(bars: &[PriceBar]) -> Vec<PriceBar> {
    let mut out = Vec::with_capacity(bars.len());
    let mut prev_o = 0.0;
    let mut prev_c = 0.0;
    for (idx, b) in bars.iter().enumerate() {
        let ha_c = (b.open + b.high + b.low + b.close) * 0.25;
        let ha_o = if idx == 0 { (b.open + b.close) * 0.5 } else { (prev_o + prev_c) * 0.5 };
        let ha_h = b.high.max(ha_o).max(ha_c);
        let ha_l = b.low.min(ha_o).min(ha_c);
        out.push(PriceBar { time: b.time, open: ha_o, high: ha_h, low: ha_l, close: ha_c, volume: b.volume, live: b.live });
        prev_o = ha_o;
        prev_c = ha_c;
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct Brick {
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    up: bool,
}

/// Build Renko bricks from closing prices using ATR-derived box size.
fn build_renko(bars: &[PriceBar]) -> Vec<Brick> {
    if bars.is_empty() {
        return Vec::new();
    }
    let box_sz = auto_box_size(bars, 1.0);
    let mut out: Vec<Brick> = Vec::new();
    let mut anchor = (bars[0].close / box_sz).round() * box_sz;
    let mut dir: i8 = 0; // 1 up, -1 down, 0 undecided
    let cap = bars.len().max(250);

    for b in bars {
        let mut emitted = 0usize;
        loop {
            if emitted >= 64 {
                break;
            }
            if dir >= 0 {
                if b.close >= anchor + box_sz {
                    let next = anchor + box_sz;
                    out.push(Brick { open: anchor, high: next, low: anchor, close: next, up: true });
                    anchor = next;
                    dir = 1;
                    emitted += 1;
                    continue;
                }
                let rev_need = if dir == 0 { box_sz } else { 2.0 * box_sz };
                if b.close <= anchor - rev_need {
                    let start = if dir == 0 { anchor } else { anchor - box_sz };
                    let next = start - box_sz;
                    out.push(Brick { open: start, high: start, low: next, close: next, up: false });
                    anchor = next;
                    dir = -1;
                    emitted += 1;
                    continue;
                }
            } else {
                if b.close <= anchor - box_sz {
                    let next = anchor - box_sz;
                    out.push(Brick { open: anchor, high: anchor, low: next, close: next, up: false });
                    anchor = next;
                    dir = -1;
                    emitted += 1;
                    continue;
                }
                if b.close >= anchor + 2.0 * box_sz {
                    let start = anchor + box_sz;
                    let next = start + box_sz;
                    out.push(Brick { open: start, high: next, low: start, close: next, up: true });
                    anchor = next;
                    dir = 1;
                    emitted += 1;
                    continue;
                }
            }
            break;
        }
    }
    if out.is_empty() {
        let b = bars.last().unwrap();
        out.push(Brick { open: b.open, high: b.high, low: b.low, close: b.close, up: b.close >= b.open });
    }
    if out.len() > cap {
        out.drain(..out.len() - cap);
    }
    out
}

/// Build 3-Line Break bars.
fn build_line_break(bars: &[PriceBar]) -> Vec<Brick> {
    if bars.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Brick> = Vec::new();
    let first = bars[0];
    let first_up = first.close >= first.open;
    out.push(Brick {
        open: first.open,
        high: first.open.max(first.close),
        low: first.open.min(first.close),
        close: first.close,
        up: first_up,
    });
    for b in bars.iter().skip(1) {
        let last = *out.last().unwrap();
        let lookback = out.len().min(3);
        let recent = &out[out.len() - lookback..];
        if last.up {
            if b.close > last.close {
                out.push(Brick { open: last.close, high: b.close, low: last.close, close: b.close, up: true });
            } else {
                let min_low = recent.iter().map(|r| r.low).fold(f64::INFINITY, f64::min);
                if b.close < min_low {
                    out.push(Brick { open: last.open, high: last.open, low: b.close, close: b.close, up: false });
                }
            }
        } else if b.close < last.close {
            out.push(Brick { open: last.close, high: last.close, low: b.close, close: b.close, up: false });
        } else {
            let max_high = recent.iter().map(|r| r.high).fold(f64::NEG_INFINITY, f64::max);
            if b.close > max_high {
                out.push(Brick { open: last.open, high: b.close, low: last.open, close: b.close, up: true });
            }
        }
    }
    if out.len() > bars.len() {
        out.drain(..out.len() - bars.len());
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct KagiSegment {
    from: f64,
    to: f64,
    up: bool,
    /// Yang (thick bullish) at the start of this vertical segment.
    start_yang: bool,
    /// Optional exact breakout price where this segment switches Yang <-> Yin.
    flip_at: Option<f64>,
    /// Yang at the end of this vertical segment.
    end_yang: bool,
}

/// Build Kagi segments (with authentic Yang/Yin thickness flip at prior shoulder/waist).
fn build_kagi(bars: &[PriceBar]) -> Vec<KagiSegment> {
    if bars.len() < 2 {
        return Vec::new();
    }
    let rev = auto_box_size(bars, 1.5);
    let mut segs: Vec<KagiSegment> = Vec::new();

    let start_p = bars[0].close;
    let mut idx = 1;
    let mut dir_up = true;
    let mut extreme = start_p;
    while idx < bars.len() {
        let c = bars[idx].close;
        if (c - start_p).abs() >= rev {
            dir_up = c > start_p;
            extreme = c;
            break;
        }
        idx += 1;
    }
    if idx >= bars.len() {
        let last = bars.last().unwrap().close;
        return vec![KagiSegment {
            from: start_p,
            to: last,
            up: last >= start_p,
            start_yang: last >= start_p,
            flip_at: None,
            end_yang: last >= start_p,
        }];
    }

    let mut cur_from = start_p;
    let mut yang = dir_up;
    let mut prev_shoulder: Option<f64> = None;
    let mut prev_waist: Option<f64> = None;

    for b in &bars[idx..] {
        let c = b.close;
        if dir_up {
            if c >= extreme {
                extreme = c;
            } else if c <= extreme - rev {
                // Close out current UP segment
                let (flip_at, end_yang) = if !yang {
                    if let Some(sh) = prev_shoulder {
                        if extreme > sh { (Some(sh), true) } else { (None, false) }
                    } else {
                        (None, false)
                    }
                } else {
                    (None, true)
                };
                segs.push(KagiSegment { from: cur_from, to: extreme, up: true, start_yang: yang, flip_at, end_yang });
                yang = end_yang;
                prev_shoulder = Some(extreme);
                cur_from = extreme;
                extreme = c;
                dir_up = false;
            }
        } else if c <= extreme {
            extreme = c;
        } else if c >= extreme + rev {
            let (flip_at, end_yang) = if yang {
                if let Some(w) = prev_waist {
                    if extreme < w { (Some(w), false) } else { (None, true) }
                } else {
                    (None, true)
                }
            } else {
                (None, false)
            };
            segs.push(KagiSegment { from: cur_from, to: extreme, up: false, start_yang: yang, flip_at, end_yang });
            yang = end_yang;
            prev_waist = Some(extreme);
            cur_from = extreme;
            extreme = c;
            dir_up = true;
        }
    }
    // Emit active trailing segment
    let (flip_at, end_yang) = if dir_up && !yang {
        if let Some(sh) = prev_shoulder {
            if extreme > sh { (Some(sh), true) } else { (None, false) }
        } else {
            (None, false)
        }
    } else if !dir_up && yang {
        if let Some(w) = prev_waist {
            if extreme < w { (Some(w), false) } else { (None, true) }
        } else {
            (None, true)
        }
    } else {
        (None, yang)
    };
    segs.push(KagiSegment { from: cur_from, to: extreme, up: dir_up, start_yang: yang, flip_at, end_yang });

    if segs.len() > bars.len() {
        segs.drain(..segs.len() - bars.len());
    }
    segs
}

#[derive(Clone, Copy, Debug)]
struct PfColumn {
    up: bool, // true = X, false = O
    bot_box: i64,
    top_box: i64,
}

/// Build Point & Figure columns (box = ATR(14), 3-box reversal, High/Low method).
fn build_point_figure(bars: &[PriceBar]) -> (f64, Vec<PfColumn>) {
    if bars.is_empty() {
        return (1.0, Vec::new());
    }
    let box_sz = auto_box_size(bars, 1.0);
    let rev: i64 = 3;
    let to_floor = |p: f64| (p / box_sz).floor() as i64;
    let to_ceil = |p: f64| (p / box_sz).ceil() as i64;

    let mut cols: Vec<PfColumn> = Vec::new();
    let b0 = bars[0];
    let init_box = to_floor(b0.close);
    let mut cur = PfColumn { up: b0.close >= b0.open, bot_box: init_box, top_box: init_box };

    for b in bars.iter().skip(1) {
        let hi_b = to_floor(b.high);
        let lo_b = to_ceil(b.low);
        if cur.up {
            if hi_b > cur.top_box {
                cur.top_box = hi_b;
            } else if lo_b <= cur.top_box - rev {
                cols.push(cur);
                let top = cur.top_box - 1;
                let bot = lo_b.min(top);
                cur = PfColumn { up: false, bot_box: bot, top_box: top };
            }
        } else if lo_b < cur.bot_box {
            cur.bot_box = lo_b;
        } else if hi_b >= cur.bot_box + rev {
            cols.push(cur);
            let bot = cur.bot_box + 1;
            let top = hi_b.max(bot);
            cur = PfColumn { up: true, bot_box: bot, top_box: top };
        }
    }
    cols.push(cur);
    if cols.len() > bars.len() {
        cols.drain(..cols.len() - bars.len());
    }
    (box_sz, cols)
}

/// Build constant-height Range Bars (range = ATR(14)).
fn build_range_bars(bars: &[PriceBar]) -> Vec<Brick> {
    if bars.is_empty() {
        return Vec::new();
    }
    let range = auto_box_size(bars, 1.0);
    let mut out: Vec<Brick> = Vec::new();
    let cap = bars.len().max(250);

    let mut open = bars[0].open;
    let mut hi = open;
    let mut lo = open;

    for b in bars {
        // Walk bar extrema in realistic order (open -> nearer extreme -> farther extreme -> close)
        let pts = if b.close >= b.open {
            [b.open, b.low, b.high, b.close]
        } else {
            [b.open, b.high, b.low, b.close]
        };
        for p in pts {
            let mut steps = 0usize;
            while steps < 32 {
                let next_hi = hi.max(p);
                let next_lo = lo.min(p);
                if next_hi - next_lo < range {
                    hi = next_hi;
                    lo = next_lo;
                    break;
                }
                if p >= hi {
                    let close = lo + range;
                    out.push(Brick { open, high: close, low: lo, close, up: close >= open });
                    open = close;
                    hi = close;
                    lo = close;
                } else {
                    let close = hi - range;
                    out.push(Brick { open, high: hi, low: close, close, up: close >= open });
                    open = close;
                    hi = close;
                    lo = close;
                }
                steps += 1;
            }
        }
    }
    let last_c = bars.last().unwrap().close;
    out.push(Brick { open, high: hi.max(last_c), low: lo.min(last_c), close: last_c, up: last_c >= open });
    if out.len() > cap {
        out.drain(..out.len() - cap);
    }
    out
}

// ---------------------------------------------------------------- auto-scale extent

/// Price-pane vertical extent for price-based styles so auto-scaling frames
/// the visible bricks/columns accurately. Returns `None` for 1:1 time-aligned styles.
pub fn transformed_extent(style: PriceStyle, bars: &[PriceBar], i0: usize, i1: usize) -> Option<(f64, f64)> {
    if !style.is_price_based() || bars.is_empty() {
        return None;
    }
    let n = bars.len();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut take = |v: f64| {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    };
    match style {
        PriceStyle::Renko => {
            let bricks = build_renko(bars);
            let offset = n.saturating_sub(bricks.len());
            for (k, br) in bricks.iter().enumerate() {
                let slot = offset + k;
                if slot >= i0 && slot <= i1 {
                    take(br.high);
                    take(br.low);
                }
            }
        }
        PriceStyle::LineBreak => {
            let bricks = build_line_break(bars);
            let offset = n.saturating_sub(bricks.len());
            for (k, br) in bricks.iter().enumerate() {
                let slot = offset + k;
                if slot >= i0 && slot <= i1 {
                    take(br.high);
                    take(br.low);
                }
            }
        }
        PriceStyle::Kagi => {
            let segs = build_kagi(bars);
            let offset = n.saturating_sub(segs.len());
            for (k, s) in segs.iter().enumerate() {
                let slot = offset + k;
                if slot >= i0 && slot <= i1 {
                    take(s.from);
                    take(s.to);
                }
            }
        }
        PriceStyle::PointFigure => {
            let (box_sz, cols) = build_point_figure(bars);
            let offset = n.saturating_sub(cols.len());
            for (k, col) in cols.iter().enumerate() {
                let slot = offset + k;
                if slot >= i0 && slot <= i1 {
                    take(col.bot_box as f64 * box_sz);
                    take((col.top_box + 1) as f64 * box_sz);
                }
            }
        }
        PriceStyle::RangeBars => {
            let bricks = build_range_bars(bars);
            let offset = n.saturating_sub(bricks.len());
            for (k, br) in bricks.iter().enumerate() {
                let slot = offset + k;
                if slot >= i0 && slot <= i1 {
                    take(br.high);
                    take(br.low);
                }
            }
        }
        _ => return None,
    }
    if lo.is_finite() && hi.is_finite() {
        Some((lo, hi))
    } else {
        None
    }
}

// ---------------------------------------------------------------- painting

/// Paint any custom chart style (`style.is_custom() == true`).
pub fn paint_style(f: &mut Frame, style: PriceStyle, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    if bars.is_empty() {
        return;
    }
    match style {
        PriceStyle::Ohlc => paint_ohlc(f, bars, ctx),
        PriceStyle::Hollow => paint_hollow(f, bars, ctx),
        PriceStyle::VolumeCandle => paint_volume_candles(f, bars, ctx),
        PriceStyle::LineMarkers => paint_line_markers(f, bars, ctx),
        PriceStyle::StepLine => paint_step_line(f, bars, ctx),
        PriceStyle::Area => paint_area(f, bars, ctx),
        PriceStyle::HlcArea => paint_hlc_area(f, bars, ctx),
        PriceStyle::Baseline => paint_baseline(f, bars, ctx),
        PriceStyle::Columns => paint_columns(f, bars, ctx),
        PriceStyle::HighLow => paint_high_low(f, bars, ctx),
        PriceStyle::SessionVolume => paint_session_volume(f, bars, ctx),
        PriceStyle::HeikinAshi => {
            let ha = build_heikin_ashi(bars);
            paint_plain_candles(f, &ha, ctx);
        }
        PriceStyle::Renko => {
            let bricks = build_renko(bars);
            paint_bricks(f, &bricks, bars.len(), ctx, false);
        }
        PriceStyle::LineBreak => {
            let bricks = build_line_break(bars);
            paint_bricks(f, &bricks, bars.len(), ctx, false);
        }
        PriceStyle::Kagi => paint_kagi(f, bars, ctx),
        PriceStyle::PointFigure => paint_point_figure(f, bars, ctx),
        PriceStyle::RangeBars => {
            let bricks = build_range_bars(bars);
            paint_bricks(f, &bricks, bars.len(), ctx, true);
        }
        PriceStyle::Candles | PriceStyle::Line => {}
    }
}

fn bar_up(bars: &[PriceBar], i: usize, by_previous: bool) -> bool {
    let b = bars[i];
    if by_previous && i > 0 {
        b.close >= bars[i - 1].close
    } else {
        b.close >= b.open
    }
}

/// 1. Bars (OHLC): vertical High-Low stem, left Open tick, right Close tick.
fn paint_ohlc(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let dpr = f.dpr;
    let stroke = (ctx.body_dev * 0.22 / dpr).clamp(1.0 / dpr, 2.0);
    let tick_half = (ctx.body * 0.5).max(1.5);
    let end = ctx.i1.min(bars.len() - 1);
    for i in ctx.i0..=end {
        let b = bars[i];
        let up = bar_up(bars, i, ctx.by_previous);
        let color = if up { t.bull } else { t.bear };
        let color = if b.live { color.with_alpha(0xb0) } else { color };
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let (yh, yl, yo, yc) = (
            ctx.scale.y(b.high) as f32,
            ctx.scale.y(b.low) as f32,
            ctx.scale.y(b.open) as f32,
            ctx.scale.y(b.close) as f32,
        );
        f.vline(x, yh, yl.max(yh + 1.0 / dpr), stroke, color);
        if ctx.body_dev >= 2.0 {
            f.hline(x - tick_half, x, yo, stroke, color);
            f.hline(x, x + tick_half, yc, stroke, color);
        }
    }
}

/// 3. Hollow Candles: color = close vs prev close; hollow if close >= open, filled if close < open.
fn paint_hollow(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let dpr = f.dpr;
    let border_w = (1.0 / dpr).max(1.0);
    let end = ctx.i1.min(bars.len() - 1);
    for i in ctx.i0..=end {
        let b = bars[i];
        let color_up = if i > 0 { b.close >= bars[i - 1].close } else { b.close >= b.open };
        let is_hollow = b.close >= b.open;
        let base = if color_up { t.bull } else { t.bear };
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let (yh, yl, yo, yc) = (
            ctx.scale.y(b.high) as f32,
            ctx.scale.y(b.low) as f32,
            ctx.scale.y(b.open) as f32,
            ctx.scale.y(b.close) as f32,
        );
        let (top, bottom) = (yo.min(yc), yo.max(yc));
        if ctx.body_dev < 2.0 {
            f.vline(x, yh, yl, ctx.wick, base);
            continue;
        }
        if top - yh > 0.0 {
            f.vline(x, yh, top, ctx.wick, base);
        }
        if yl - bottom > 0.0 {
            f.vline(x, bottom, yl, ctx.wick, base);
        }
        let h = (bottom - top).max(1.0 / dpr);
        if is_hollow {
            f.stroke_rect(x - ctx.body / 2.0, top, ctx.body, h, border_w, base);
        } else {
            let alpha = if b.live { 0x80 } else { t.candle_alpha };
            f.crisp_rect(x - ctx.body / 2.0, top, ctx.body, h, base.with_alpha(alpha));
            f.stroke_rect(x - ctx.body / 2.0, top, ctx.body, h, border_w, base);
        }
    }
}

/// 4. Volume Candles: candle width proportional to visible volume ratio.
fn paint_volume_candles(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let dpr = f.dpr;
    let end = ctx.i1.min(bars.len() - 1);
    let max_vol = (ctx.i0..=end).map(|i| bars[i].volume).fold(0.0_f64, f64::max);
    let max_w = (ctx.time.bar_spacing as f32 * 0.94).max(2.0);
    let min_w = (ctx.time.bar_spacing as f32 * 0.22).max(1.0 / dpr);

    for i in ctx.i0..=end {
        let b = bars[i];
        let up = bar_up(bars, i, ctx.by_previous);
        let base = if up { t.bull } else { t.bear };
        let alpha = if b.live { 0x80 } else { t.candle_alpha };
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let (yh, yl, yo, yc) = (
            ctx.scale.y(b.high) as f32,
            ctx.scale.y(b.low) as f32,
            ctx.scale.y(b.open) as f32,
            ctx.scale.y(b.close) as f32,
        );
        let (top, bottom) = (yo.min(yc), yo.max(yc));
        let ratio = if max_vol > 0.0 { (b.volume / max_vol).clamp(0.0, 1.0) as f32 } else { 0.5 };
        // Mild square-root curve keeps medium-volume bars readable while huge bars still stand out.
        let w = min_w + (max_w - min_w) * ratio.sqrt();
        if top - yh > 0.0 {
            f.vline(x, yh, top, ctx.wick, base);
        }
        if yl - bottom > 0.0 {
            f.vline(x, bottom, yl, ctx.wick, base);
        }
        let h = (bottom - top).max(1.0 / dpr);
        f.crisp_rect(x - w / 2.0, top, w, h, base.with_alpha(alpha));
        if b.live || alpha < 0xff {
            f.stroke_rect(x - w / 2.0, top, w, h, 1.0 / dpr, base);
        }
    }
}

/// 5. Line with Markers: close polyline + circle dot markers on each bar.
fn paint_line_markers(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let from = ctx.i0.saturating_sub(1);
    let to = (ctx.i1 + 1).min(bars.len() - 1);
    let mut pts = Vec::with_capacity(to - from + 1);
    for i in from..=to {
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let y = ctx.scale.y(bars[i].close) as f32;
        pts.push((x, y));
    }
    f.polyline(&pts, ctx.line_width, ctx.line_color);
    let radius = ((ctx.time.bar_spacing as f32) * 0.24).clamp(2.2, 4.2);
    if ctx.time.bar_spacing >= 4.0 {
        for &(x, y) in &pts {
            f.circle(x, y, radius, ctx.line_color);
            if radius >= 3.0 {
                f.circle(x, y, radius * 0.42, ctx.theme.background);
            }
        }
    }
}

/// 6. Step Line: horizontal run across each bar, then vertical step to the next close.
fn paint_step_line(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let from = ctx.i0.saturating_sub(1);
    let to = (ctx.i1 + 1).min(bars.len() - 1);
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity((to - from + 1) * 2);
    for i in from..=to {
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let y = ctx.scale.y(bars[i].close) as f32;
        if let Some(&(_, prev_y)) = pts.last() {
            pts.push((x, prev_y));
        }
        pts.push((x, y));
    }
    f.polyline(&pts, ctx.line_width, ctx.line_color);
}

/// 7. Area Chart: smooth GPU vertical gradient fill under the close polyline.
fn paint_area(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let from = ctx.i0.saturating_sub(1);
    let to = (ctx.i1 + 1).min(bars.len() - 1);
    let mut pts = Vec::with_capacity(to - from + 1);
    for i in from..=to {
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let y = ctx.scale.y(bars[i].close) as f32;
        pts.push((x, y));
    }
    let bottom = ctx.plot.bottom();
    let top_fill = ctx.line_color.with_alpha(86);
    let bot_fill = ctx.line_color.with_alpha(4);
    for w in pts.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        f.grad_quad((x0, y0), (x1, y1), (x1, bottom), (x0, bottom), top_fill, bot_fill);
    }
    f.polyline(&pts, ctx.line_width, ctx.line_color);
}

/// 8. HLC Area: upper High-Close bull ribbon, lower Close-Low bear ribbon, and Close center line.
fn paint_hlc_area(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let from = ctx.i0.saturating_sub(1);
    let to = (ctx.i1 + 1).min(bars.len() - 1);
    let cap = to - from + 1;
    let mut highs = Vec::with_capacity(cap);
    let mut closes = Vec::with_capacity(cap);
    let mut lows = Vec::with_capacity(cap);
    for i in from..=to {
        let b = bars[i];
        let x = f.snap(ctx.time.x(i as f64) as f32);
        highs.push((x, ctx.scale.y(b.high) as f32));
        closes.push((x, ctx.scale.y(b.close) as f32));
        lows.push((x, ctx.scale.y(b.low) as f32));
    }
    f.band(&highs, &closes, t.bull.with_alpha(46));
    f.band(&closes, &lows, t.bear.with_alpha(46));
    f.polyline(&highs, 1.0, t.bull.with_alpha(180));
    f.polyline(&lows, 1.0, t.bear.with_alpha(180));
    f.polyline(&closes, ctx.line_width.max(1.5), ctx.line_color);
}

/// 9. Baseline: horizontal midpoint baseline with exact-split bull/bear line & gradient fills.
fn paint_baseline(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let end = ctx.i1.min(bars.len() - 1);
    let mut hi = f64::NEG_INFINITY;
    let mut lo = f64::INFINITY;
    for b in &bars[ctx.i0..=end] {
        hi = hi.max(b.close);
        lo = lo.min(b.close);
    }
    if !hi.is_finite() || !lo.is_finite() {
        return;
    }
    let base_price = (hi + lo) * 0.5;
    let base_y = ctx.scale.y(base_price) as f32;

    // Dashed horizontal reference line
    f.dashed_line(ctx.plot.x, base_y, ctx.plot.right(), base_y, 1.0, t.text.with_alpha(115), 4.0, 4.0);

    let from = ctx.i0.saturating_sub(1);
    let to = (ctx.i1 + 1).min(bars.len() - 1);
    let mut pts = Vec::with_capacity(to - from + 1);
    for i in from..=to {
        pts.push((f.snap(ctx.time.x(i as f64) as f32), ctx.scale.y(bars[i].close) as f32));
    }

    let bull_top = t.bull.with_alpha(78);
    let bull_base = t.bull.with_alpha(8);
    let bear_base = t.bear.with_alpha(8);
    let bear_bot = t.bear.with_alpha(78);
    let lw = ctx.line_width.max(1.8);

    for w in pts.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        let above0 = y0 <= base_y;
        let above1 = y1 <= base_y;
        if above0 && above1 {
            f.grad_quad((x0, y0), (x1, y1), (x1, base_y), (x0, base_y), bull_top, bull_base);
            f.smooth_line(x0, y0, x1, y1, lw, t.bull);
        } else if !above0 && !above1 {
            f.grad_quad((x0, base_y), (x1, base_y), (x1, y1), (x0, y0), bear_base, bear_bot);
            f.smooth_line(x0, y0, x1, y1, lw, t.bear);
        } else {
            let denom = y1 - y0;
            let frac = if denom.abs() > 1e-6 { ((base_y - y0) / denom).clamp(0.0, 1.0) } else { 0.5 };
            let xc = x0 + (x1 - x0) * frac;
            if above0 {
                // Segment 0..cross is above (bull), cross..1 is below (bear)
                f.grad_quad((x0, y0), (xc, base_y), (xc, base_y), (x0, base_y), bull_top, bull_base);
                f.grad_quad((xc, base_y), (x1, base_y), (x1, y1), (xc, base_y), bear_base, bear_bot);
                f.smooth_line(x0, y0, xc, base_y, lw, t.bull);
                f.smooth_line(xc, base_y, x1, y1, lw, t.bear);
            } else {
                // Segment 0..cross is below (bear), cross..1 is above (bull)
                f.grad_quad((x0, base_y), (xc, base_y), (xc, base_y), (x0, y0), bear_base, bear_bot);
                f.grad_quad((xc, base_y), (x1, y1), (x1, base_y), (xc, base_y), bull_top, bull_base);
                f.smooth_line(x0, y0, xc, base_y, lw, t.bear);
                f.smooth_line(xc, base_y, x1, y1, lw, t.bull);
            }
        }
    }
}

/// 10. Columns: vertical histogram bars from plot bottom up to each close.
fn paint_columns(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let bottom = ctx.plot.bottom();
    let end = ctx.i1.min(bars.len() - 1);
    for i in ctx.i0..=end {
        let b = bars[i];
        let up = if i > 0 { b.close >= bars[i - 1].close } else { b.close >= b.open };
        let base = if up { t.bull } else { t.bear };
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let yc = (ctx.scale.y(b.close) as f32).min(bottom - 1.0);
        let h = (bottom - yc).max(1.0);
        let alpha = if b.live { 0x70 } else { 0xb8 };
        f.crisp_rect(x - ctx.body / 2.0, yc, ctx.body, h, base.with_alpha(alpha));
        f.hline(x - ctx.body / 2.0, x + ctx.body / 2.0, yc, 1.2, base);
    }
}

/// 11. High-Low: solid vertical range blocks spanning High to Low in accent tint with crisp borders.
fn paint_high_low(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let dpr = f.dpr;
    let accent = ctx.line_color;
    let end = ctx.i1.min(bars.len() - 1);
    for i in ctx.i0..=end {
        let b = bars[i];
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let yh = ctx.scale.y(b.high) as f32;
        let yl = ctx.scale.y(b.low) as f32;
        let h = (yl - yh).max(1.0 / dpr);
        if ctx.body_dev < 2.0 {
            f.vline(x, yh, yl, ctx.wick, accent);
            continue;
        }
        let alpha = if b.live { 0x48 } else { 0x68 };
        f.crisp_rect(x - ctx.body / 2.0, yh, ctx.body, h, accent.with_alpha(alpha));
        f.stroke_rect(x - ctx.body / 2.0, yh, ctx.body, h, (1.0 / dpr).max(1.0), accent);
    }
}

/// 12. Session Volume Profile: per-session volume histograms (VA + POC + VAH/VAL) with candles over them.
fn paint_session_volume(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    // Choose session span based on bar interval so daily+ charts still group nicely.
    let bar_ms = if bars.len() >= 2 {
        (bars[1].time - bars[0].time).abs().max(60_000)
    } else {
        3_600_000
    };
    const DAY_MS: i64 = 86_400_000;
    let session_ms = if bar_ms < 4 * 3_600_000 {
        DAY_MS
    } else if bar_ms < DAY_MS {
        7 * DAY_MS
    } else {
        30 * DAY_MS
    };

    // Group contiguous bars by session bucket
    let mut sessions: Vec<(usize, usize, i64)> = Vec::new();
    let mut cur_start = 0usize;
    let mut cur_bucket = bars[0].time.div_euclid(session_ms);
    for (i, b) in bars.iter().enumerate().skip(1) {
        let bucket = b.time.div_euclid(session_ms);
        if bucket != cur_bucket {
            sessions.push((cur_start, i - 1, cur_bucket * session_ms));
            cur_start = i;
            cur_bucket = bucket;
        }
    }
    sessions.push((cur_start, bars.len() - 1, cur_bucket * session_ms));

    let va_color = ctx.line_color.with_alpha(115);
    let out_color = ctx.line_color.with_alpha(48);
    let poc_color = Color::hex(0xff5252);
    let va_line_color = ctx.line_color.with_alpha(150);
    let sep_color = ctx.theme.border.with_alpha(170);

    for (s0, s1, start_ms) in sessions {
        if s1 < ctx.i0 || s0 > ctx.i1 {
            continue;
        }
        let x0 = ctx.time.x(s0 as f64) as f32 - ctx.time.bar_spacing as f32 * 0.5;
        let x1 = ctx.time.x(s1 as f64) as f32 + ctx.time.bar_spacing as f32 * 0.5;
        let sess_w = (x1 - x0).max(ctx.time.bar_spacing as f32);

        // Subtle vertical session divider
        if x0 >= ctx.plot.x && x0 <= ctx.plot.right() {
            f.dashed_line(x0, ctx.plot.y, x0, ctx.plot.bottom(), 1.0, sep_color, 3.0, 4.0);
        }

        let slice: Vec<Candle> = bars[s0..=s1]
            .iter()
            .map(|b| Candle {
                open_time: b.time,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
                volume: b.volume,
                quote_volume: None,
                taker_buy: None,
            })
            .collect();
        let Some(prof) = session_profile(&slice, start_ms, &ProfileOptions { bins: 32, basis: ProfileBasis::Volume, value_area_pct: 0.70 }) else {
            continue;
        };
        let max_b = prof.buckets.iter().copied().fold(0.0_f64, f64::max);
        if max_b <= 0.0 || prof.bucket_size <= 0.0 {
            continue;
        }
        let hist_max_w = (sess_w * 0.62).clamp(8.0, 180.0);
        for (bi, &vol) in prof.buckets.iter().enumerate() {
            if vol <= 0.0 {
                continue;
            }
            let p_lo = prof.low + bi as f64 * prof.bucket_size;
            let p_hi = p_lo + prof.bucket_size;
            let y_top = ctx.scale.y(p_hi) as f32;
            let y_bot = ctx.scale.y(p_lo) as f32;
            let row_h = ((y_bot - y_top) - 0.8).max(1.0);
            let w = (vol / max_b) as f32 * hist_max_w;
            let mid = (p_lo + p_hi) * 0.5;
            let in_va = mid >= prof.val && mid <= prof.vah;
            let color = if in_va { va_color } else { out_color };
            f.rect(x0, y_top, w, row_h, color);
        }
        // POC & VAH/VAL horizontal levels across the session
        let y_poc = ctx.scale.y(prof.poc) as f32;
        f.hline(x0, x1, y_poc, 1.5, poc_color);
        let y_vah = ctx.scale.y(prof.vah) as f32;
        let y_val = ctx.scale.y(prof.val) as f32;
        f.dashed_line(x0, y_vah, x1, y_vah, 1.0, va_line_color, 3.0, 3.0);
        f.dashed_line(x0, y_val, x1, y_val, 1.0, va_line_color, 3.0, 3.0);
    }

    // Draw candles cleanly over the session profiles
    paint_plain_candles(f, bars, ctx);
}

/// Shared clean candle painter (used by Heikin Ashi and Session Volume Profile).
fn paint_plain_candles(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let t = ctx.theme;
    let dpr = f.dpr;
    let end = ctx.i1.min(bars.len() - 1);
    for i in ctx.i0..=end {
        let b = bars[i];
        let up = b.close >= b.open;
        let base = if up { t.bull } else { t.bear };
        let alpha = if b.live { 0x80 } else { t.candle_alpha };
        let x = f.snap(ctx.time.x(i as f64) as f32);
        let (yh, yl, yo, yc) = (
            ctx.scale.y(b.high) as f32,
            ctx.scale.y(b.low) as f32,
            ctx.scale.y(b.open) as f32,
            ctx.scale.y(b.close) as f32,
        );
        let (top, bottom) = (yo.min(yc), yo.max(yc));
        if ctx.body_dev < 2.0 {
            f.vline(x, yh, yl, ctx.wick, base);
            continue;
        }
        if top - yh > 0.0 {
            f.vline(x, yh, top, ctx.wick, base);
        }
        if yl - bottom > 0.0 {
            f.vline(x, bottom, yl, ctx.wick, base);
        }
        let h = (bottom - top).max(1.0 / dpr);
        f.crisp_rect(x - ctx.body / 2.0, top, ctx.body, h, base.with_alpha(alpha));
        if b.live || alpha < 0xff {
            f.stroke_rect(x - ctx.body / 2.0, top, ctx.body, h, 1.0 / dpr, base);
        }
    }
}

/// Paint Renko, Line Break, or Range Bars right-aligned to the latest bar slot.
fn paint_bricks(f: &mut Frame, bricks: &[Brick], total_slots: usize, ctx: &StyleContext<'_>, with_ticks: bool) {
    if bricks.is_empty() {
        return;
    }
    let t = ctx.theme;
    let dpr = f.dpr;
    let offset = total_slots.saturating_sub(bricks.len());
    // Renko/LineBreak bricks touch edge-to-edge slightly wider than standard candles
    let brick_w = if with_ticks { ctx.body } else { (ctx.time.bar_spacing as f32 * 0.88).max(1.5) };

    for (k, br) in bricks.iter().enumerate() {
        let slot = offset + k;
        if slot < ctx.i0 || slot > ctx.i1 {
            continue;
        }
        let base = if br.up { t.bull } else { t.bear };
        let x = f.snap(ctx.time.x(slot as f64) as f32);
        let yh = ctx.scale.y(br.high) as f32;
        let yl = ctx.scale.y(br.low) as f32;
        let yo = ctx.scale.y(br.open) as f32;
        let yc = ctx.scale.y(br.close) as f32;
        let (top, bot) = (yo.min(yc), yo.max(yc));
        let h = (bot - top).max(1.0 / dpr);
        if with_ticks {
            // Range bar: vertical high-low wick + solid body + subtle open/close ticks
            f.vline(x, yh, yl, ctx.wick, base);
            f.crisp_rect(x - brick_w / 2.0, top, brick_w, h, base.with_alpha(t.candle_alpha));
            f.stroke_rect(x - brick_w / 2.0, top, brick_w, h, (1.0 / dpr).max(1.0), base);
        } else {
            f.crisp_rect(x - brick_w / 2.0, top, brick_w, h, base.with_alpha(t.candle_alpha));
            f.stroke_rect(x - brick_w / 2.0, top, brick_w, h, (1.0 / dpr).max(1.0), base);
        }
    }
}

/// 16. Kagi: vertical Yang (thick bull) & Yin (thin bear) lines with horizontal inflections.
fn paint_kagi(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let segs = build_kagi(bars);
    if segs.is_empty() {
        return;
    }
    let t = ctx.theme;
    let offset = bars.len().saturating_sub(segs.len());
    let thick = 2.6_f32;
    let thin = 1.3_f32;

    let style_for = |yang: bool| if yang { (t.bull, thick) } else { (t.bear, thin) };

    for (k, seg) in segs.iter().enumerate() {
        let slot = offset + k;
        if slot + 1 < ctx.i0 || slot > ctx.i1 + 1 {
            continue;
        }
        let x = f.snap(ctx.time.x(slot as f64) as f32);
        let y_from = ctx.scale.y(seg.from) as f32;
        let y_to = ctx.scale.y(seg.to) as f32;

        // Horizontal inflection shoulder/waist from previous vertical segment
        if k > 0 {
            let x_prev = f.snap(ctx.time.x((slot - 1) as f64) as f32);
            let (col, w) = style_for(seg.start_yang);
            f.hline(x_prev, x, y_from, w, col);
        }

        // Vertical segment (split right at exact shoulder/waist flip price if one occurred)
        if let Some(flip_p) = seg.flip_at {
            let y_flip = ctx.scale.y(flip_p) as f32;
            let (c1, w1) = style_for(seg.start_yang);
            let (c2, w2) = style_for(seg.end_yang);
            f.vline(x, y_from, y_flip, w1, c1);
            f.vline(x, y_flip, y_to, w2, c2);
        } else {
            let (col, w) = style_for(seg.end_yang);
            f.vline(x, y_from, y_to, w, col);
        }
    }
}

/// 17. Point & Figure: columns of X (rising) and O (falling) symbols sized to box height.
fn paint_point_figure(f: &mut Frame, bars: &[PriceBar], ctx: &StyleContext<'_>) {
    let (box_sz, cols) = build_point_figure(bars);
    if cols.is_empty() || box_sz <= 0.0 {
        return;
    }
    let t = ctx.theme;
    let offset = bars.len().saturating_sub(cols.len());
    let col_w = (ctx.time.bar_spacing as f32 * 0.78).max(2.0);

    for (k, col) in cols.iter().enumerate() {
        let slot = offset + k;
        if slot < ctx.i0 || slot > ctx.i1 {
            continue;
        }
        let x = f.snap(ctx.time.x(slot as f64) as f32);
        let color = if col.up { t.bull } else { t.bear };
        let count = (col.top_box - col.bot_box + 1).clamp(1, 240);
        let y_top_all = ctx.scale.y((col.top_box + 1) as f64 * box_sz) as f32;
        let y_bot_all = ctx.scale.y(col.bot_box as f64 * box_sz) as f32;
        let avg_h = (y_bot_all - y_top_all).abs() / count as f32;

        // Zoomed very far out: draw clean solid/hollow column bar so symbols don't blur into noise.
        if avg_h < 3.0 || col_w < 3.5 {
            let h = (y_bot_all - y_top_all).abs().max(1.5);
            if col.up {
                f.crisp_rect(x - col_w / 2.0, y_top_all.min(y_bot_all), col_w, h, color.with_alpha(200));
            } else {
                f.stroke_rect(x - col_w / 2.0, y_top_all.min(y_bot_all), col_w, h, 1.2, color);
            }
            continue;
        }

        let stroke = (col_w * 0.14).clamp(1.1, 2.0);
        for b in col.bot_box..=col.top_box {
            let yt = ctx.scale.y((b + 1) as f64 * box_sz) as f32;
            let yb = ctx.scale.y(b as f64 * box_sz) as f32;
            let cy = (yt + yb) * 0.5;
            let r = (col_w * 0.42).min((yb - yt).abs() * 0.42).max(1.2);
            if col.up {
                f.smooth_line(x - r, cy - r, x + r, cy + r, stroke, color);
                f.smooth_line(x - r, cy + r, x + r, cy - r, stroke, color);
            } else {
                f.ring(x, cy, r, stroke, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bars() -> Vec<PriceBar> {
        let mut out = Vec::new();
        let mut p: f64 = 100.0;
        for i in 0..80 {
            let wave = ((i as f64) * 0.35).sin() * 4.5 + (i as f64) * 0.15;
            let open: f64 = p;
            let close: f64 = (100.0 + wave).max(50.0);
            let high = open.max(close) + 1.2;
            let low = open.min(close) - 1.1;
            out.push(PriceBar {
                time: 1_700_000_000_000 + i * 300_000,
                open,
                high,
                low,
                close,
                volume: 100.0 + (i % 17) as f64 * 40.0,
                live: i == 79,
            });
            p = close;
        }
        out
    }

    #[test]
    fn heikin_ashi_matches_standard_formula() {
        let bars = vec![
            PriceBar { time: 0, open: 10.0, high: 14.0, low: 8.0, close: 12.0, volume: 100.0, live: false },
            PriceBar { time: 60_000, open: 12.0, high: 16.0, low: 11.0, close: 15.0, volume: 120.0, live: false },
        ];
        let ha = build_heikin_ashi(&bars);
        assert_eq!(ha.len(), 2);
        assert!((ha[0].open - 11.0).abs() < 1e-9);
        assert!((ha[0].close - 11.0).abs() < 1e-9);
        assert!((ha[1].open - 11.0).abs() < 1e-9);
        assert!((ha[1].close - 13.5).abs() < 1e-9);
        assert!((ha[1].high - 16.0).abs() < 1e-9);
        assert!((ha[1].low - 11.0).abs() < 1e-9);
    }

    #[test]
    fn every_new_chart_style_renders_vertices_cleanly() {
        let bars = sample_bars();
        let theme = Theme::default();
        let mut time = TimeScale::new();
        time.width = 800.0;
        time.bars = bars.len();
        time.show_last(60.0, 2.0);
        let mut scale = PriceScale::new(crate::scale::ScaleMode::Normal, 0.0, 400.0, (0.1, 0.1));
        scale.fit(90.0, 120.0);

        let all_new = [
            PriceStyle::Ohlc,
            PriceStyle::Hollow,
            PriceStyle::VolumeCandle,
            PriceStyle::LineMarkers,
            PriceStyle::StepLine,
            PriceStyle::Area,
            PriceStyle::HlcArea,
            PriceStyle::Baseline,
            PriceStyle::Columns,
            PriceStyle::HighLow,
            PriceStyle::SessionVolume,
            PriceStyle::HeikinAshi,
            PriceStyle::Renko,
            PriceStyle::LineBreak,
            PriceStyle::Kagi,
            PriceStyle::PointFigure,
            PriceStyle::RangeBars,
        ];

        for style in all_new {
            let mut frame = Frame::default();
            frame.begin(800.0, 400.0, 1.0, theme.background);
            let ctx = StyleContext {
                plot: Rect { x: 0.0, y: 0.0, w: 800.0, h: 400.0 },
                time: &time,
                scale: &scale,
                theme: &theme,
                line_color: Color::hex(0x2962ff),
                line_width: 2.0,
                body: 8.0,
                body_dev: 8.0,
                wick: 1.0,
                by_previous: false,
                i0: 0,
                i1: bars.len() - 1,
            };
            paint_style(&mut frame, style, &bars, &ctx);
            assert!(frame.vertex_count() > 0, "style {style:?} produced zero vertices");
            if style.is_price_based() {
                let ext = transformed_extent(style, &bars, 0, bars.len() - 1);
                assert!(ext.is_some(), "price-based style {style:?} returned no extent");
            }
        }
    }
}
