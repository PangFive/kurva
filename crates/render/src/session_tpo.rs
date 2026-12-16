//! Session TPO profiles painted behind the candles: for each session the blocks
//! start at its first bar and grow to the right, a volume or delta profile
//! grows to the left from the same place, and the value area and point of
//! control of each are ruled across, labelled at their right end.
//!
//! The numbers come from `muara_core::indicators::session_tpo`; painting only
//! places them. Widths are measured in pixels from the chart's bar spacing, so
//! a block one TPO period long is as wide as the bars it spans.

use muara_core::indicators::session_tpo::{Profiles, Session, Side};

use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, Rect};

/// What a block is coloured by when it takes the colour of the period it printed in, early to late.
const GRADIENT: [Color; 7] = [
    Color::hex(0x2e5f9e),
    Color::hex(0x3f7fb0),
    Color::hex(0x6a9a8a),
    Color::hex(0xa5502a),
    Color::hex(0xc7743a),
    Color::hex(0xe0a84a),
    Color::hex(0xead27a),
];

/// How far the lines of a session reach to the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// To where the session's last period ends.
    Session,
    /// Until price comes back to the level.
    Touch,
    /// Only as far as the widest row of blocks.
    None,
}

/// Every colour a profile is drawn in. Each can be set by the reader; `themed` is what is left to the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub tpo_value: Color,
    pub tpo_outside: Color,
    pub tpo_poc: Color,
    pub side_value: Color,
    pub side_outside: Color,
    pub delta_up: Color,
    pub delta_down: Color,
    pub poc_line: Color,
    pub value_line: Color,
    pub side_poc_line: Color,
    pub side_value_line: Color,
}

impl Palette {
    pub fn themed(dark: bool) -> Self {
        if dark {
            Self {
                tpo_value: Color::hex(0xcf5b26),
                tpo_outside: Color::hex(0xccb638),
                tpo_poc: Color::hex(0xc0c0c0),
                side_value: Color::hex(0xe5e5e5),
                side_outside: Color::hex(0x606060),
                delta_up: Color::hex(0x74ff79),
                delta_down: Color::hex(0x8f4ffe),
                poc_line: Color::hex(0xe5484d),
                value_line: Color::hex(0x9f9fa8),
                side_poc_line: Color::hex(0xd7c350),
                side_value_line: Color::hex(0xd7c350),
            }
        } else {
            Self {
                tpo_value: Color::hex(0xe0864f),
                tpo_outside: Color::hex(0xcfc07e),
                tpo_poc: Color::hex(0x5f5f66),
                side_value: Color::hex(0x4b4b52),
                side_outside: Color::hex(0xbdbdc2),
                delta_up: Color::hex(0x12a150),
                delta_down: Color::hex(0x7c3aed),
                poc_line: Color::hex(0xd32f2f),
                value_line: Color::hex(0x6b6b75),
                side_poc_line: Color::hex(0xa8862a),
                side_value_line: Color::hex(0xa8862a),
            }
        }
    }
}

/// How the reader has the profiles drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Blocks take the colour of the period they printed in, not of the value area.
    pub gradient: bool,
    pub lines: bool,
    pub reach: Reach,
    pub side: Side,
    /// The widest the side profile gets, in percent of a typical session's width.
    pub side_width: f32,
    pub side_lines: bool,
    pub side_reach: bool,
    pub labels: bool,
    pub gap: bool,
    /// 0 to 1.
    pub opacity: f32,
    /// A card for the row under the pointer.
    pub tooltip: bool,
}

pub struct View<'a> {
    pub plot: Rect,
    pub bar_spacing: f32,
    /// The chart bar's length, to turn a TPO period's length into pixels.
    pub chart_ms: i64,
    /// The x of the middle of the bar at a time (between bars where the time falls between them).
    pub x_of: &'a dyn Fn(i64) -> Option<f32>,
    pub y: &'a dyn Fn(f64) -> f32,
    pub font: f32,
    pub char_width: f32,
    pub format: &'a dyn Fn(f64) -> String,
    pub background: Color,
}

struct Layout {
    /// One TPO period's width.
    block: f32,
    /// Where the session starts: the left edge of its first bar.
    x0: f32,
    side: f32,
    widest: f32,
}

fn layout(v: &View<'_>, p: &Profiles, s: &Session, look: &Look) -> Option<Layout> {
    let block = v.bar_spacing * p.block_ms as f32 / v.chart_ms.max(1) as f32;
    let x0 = (v.x_of)(s.first)? - v.bar_spacing / 2.0;
    let session = p.median_periods as f32 * block;
    let side = if look.side != Side::Off && s.volume.is_some() { look.side_width / 100.0 * session } else { 0.0 };
    Some(Layout { block, x0, side, widest: s.max_count as f32 * block })
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color { r: ch(a.r, b.r), g: ch(a.g, b.g), b: ch(a.b, b.b), a: a.a }
}

/// The colour of the `k`th period (of `n` in the session) a block was printed in.
fn period_colour(k: usize, n: usize, typical: f32) -> Color {
    let share = if n > 1 { k as f32 / (typical - 1.0).max(n as f32 - 1.0).max(1.0) } else { 0.0 };
    GRADIENT[((share * GRADIENT.len() as f32).floor() as usize).min(GRADIENT.len() - 1)]
}

/// Where a session's line at `key` (an index into `TOUCH_KEYS`) stops on the right.
fn end_x(v: &View<'_>, look: &Look, p: &Profiles, i: usize, key: usize, layouts: &[Option<Layout>]) -> f32 {
    let (s, l) = (&p.sessions[i], layouts[i].as_ref().expect("laid out"));
    if s.developing {
        return v.plot.right();
    }
    match look.reach {
        Reach::Touch => s.touch[key].and_then(|t| (v.x_of)(t)).map_or(v.plot.right(), |x| x - v.bar_spacing / 2.0),
        Reach::None => l.x0 + l.widest,
        Reach::Session => {
            let mut x = (v.x_of)(s.last).map_or(v.plot.right(), |x| x - v.bar_spacing / 2.0 + l.block);
            // Stop short of the next session's side profile, so the labels never sit on it.
            if let Some(Some(next)) = layouts.get(i + 1) {
                if next.side > 0.0 {
                    x = x.min(next.x0 - next.side - 6.0);
                }
            }
            x
        }
    }
}

/// Small coverage note shown beside a session's side profile.
fn coverage_note(vol: &muara_core::indicators::session_tpo::Volume, side: Side) -> Option<String> {
    let cov = &vol.coverage;
    match side {
        Side::Off => None,
        Side::Delta => {
            if cov.estimated_source {
                Some("\u{0394} est. (bars)".to_string())
            } else if !cov.has_real_delta() {
                Some("\u{0394} needs trade data".to_string())
            } else {
                Some(format!("\u{0394} {}/{} bars", cov.bars_covered, cov.bars_total))
            }
        }
        Side::Volume => {
            if cov.estimated_source {
                Some("vol est. (bars)".to_string())
            } else if cov.estimated_pct() >= 0.5 {
                Some(format!("vol: {}% est.", cov.estimated_pct().round() as u32))
            } else {
                None
            }
        }
    }
}

pub fn paint(f: &mut Frame, v: &View<'_>, p: &Profiles, look: &Look, pal: &Palette) {
    let plot = v.plot;
    let fade = |c: Color| Color { a: (c.a as f32 * look.opacity.clamp(0.0, 1.0)).round() as u8, ..c };
    let layouts: Vec<Option<Layout>> = p.sessions.iter().map(|s| layout(v, p, s, look)).collect();
    for (s, l) in p.sessions.iter().zip(&layouts) {
        let Some(l) = l else { continue };
        if l.x0 + l.widest < plot.x || l.x0 - l.side > plot.right() {
            continue;
        }
        // The blocks, from the first bar to the right.
        let gap = if look.gap && l.block >= 3.0 { 1.0 } else { 0.0 };
        for (ri, &count) in s.count.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let r = s.r_min + ri as i64;
            let (top, bottom) = ((v.y)((r + 1) as f64 * p.row), (v.y)(r as f64 * p.row));
            if bottom < plot.y || top > plot.bottom() {
                continue;
            }
            let mut h = (bottom - top).max(1.0);
            if look.gap && h >= 3.0 {
                h -= 1.0;
            }
            let base = if r == s.poc {
                pal.tpo_poc
            } else if r >= s.va_lo && r <= s.va_hi {
                pal.tpo_value
            } else {
                pal.tpo_outside
            };
            if gap == 0.0 && !look.gradient {
                f.crisp_rect(l.x0, top, (count as f32 * l.block).max(1.0), h, fade(base));
                continue;
            }
            let k0 = (((plot.x - l.x0) / l.block).floor() as i64 - 1).max(0);
            let k1 = (((plot.right() - l.x0) / l.block).ceil() as i64 + 1).min(count);
            for k in k0..k1 {
                let xa = l.x0 + k as f32 * l.block;
                let xb = l.x0 + (k + 1) as f32 * l.block - gap;
                let colour = if look.gradient && r != s.poc { period_colour(s.per[ri][k as usize], s.periods, p.median_periods as f32) } else { base };
                f.crisp_rect(xa, top, (xb - xa).max(1.0), h, fade(colour));
            }
        }
        // The volume or delta profile, from the same x to the left.
        let Some(vol) = s.volume.as_ref().filter(|_| l.side > 0.0) else { continue };
        for (k, &total) in vol.total.iter().enumerate() {
            if !(total > 0.0) {
                continue;
            }
            let r = vol.r_min + k as i64;
            let (top, bottom) = ((v.y)((r + 1) as f64 * p.row), (v.y)(r as f64 * p.row));
            if bottom < plot.y || top > plot.bottom() {
                continue;
            }
            let mut h = (bottom - top).max(1.0);
            if look.gap && h >= 4.0 {
                h -= 1.0;
            }
            let inside = !look.side_lines || (r >= vol.va_lo && r <= vol.va_hi);
            match look.side {
                Side::Volume => {
                    let scale = if p.max_total > 0.0 { p.max_total } else { vol.max_total };
                    let w = ((total / scale) as f32 * l.side).max(1.0);
                    f.crisp_rect(l.x0 - w, top, w, h, fade(if inside { pal.side_value } else { pal.side_outside }));
                }
                Side::Delta => {
                    if !(vol.coverage.has_real_delta() || vol.coverage.estimated_source) {
                        continue;
                    }
                    let delta = vol.buy[k] - vol.sell[k];
                    let scale = if p.max_delta > 0.0 { p.max_delta } else { vol.max_delta };
                    if !(scale > 0.0) {
                        continue;
                    }
                    let w = (delta.abs() / scale) as f32 * l.side;
                    if w < 1.0 {
                        continue;
                    }
                    let colour = match (delta >= 0.0, inside) {
                        (true, true) => pal.delta_up,
                        (true, false) => mix(pal.delta_up, v.background, 0.55),
                        (false, true) => pal.delta_down,
                        (false, false) => mix(pal.delta_down, v.background, 0.55),
                    };
                    f.crisp_rect(l.x0 - w, top, w, h, fade(colour));
                }
                Side::Off => {}
            }
        }
    }

    // Coverage notes near each visible session's side profile.
    let note_font = (v.font - 1.0).max(9.0);
    let mut placed_notes: Vec<(f32, f32, f32)> = Vec::new();
    for (s, l) in p.sessions.iter().zip(&layouts) {
        let Some(l) = l else { continue };
        if l.x0 + l.widest < plot.x || l.x0 - l.side > plot.right() || l.side <= 0.0 {
            continue;
        }
        let Some(vol) = s.volume.as_ref() else { continue };
        let Some(note) = coverage_note(vol, look.side) else { continue };
        let bot_y = (v.y)(vol.r_min as f64 * p.row);
        if l.x0.max(plot.x + 4.0) > plot.right() - 12.0 {
            continue;
        }
        let ny = (bot_y + 3.0).min(plot.bottom() - note_font - 2.0).max(plot.y + 2.0);
        // A note that would run past the panel's right edge slides left to end inside it.
        let place = |text: &str| {
            let nw = text.chars().count() as f32 * v.char_width;
            let nx = l.x0.max(plot.x + 4.0).min((plot.right() - 4.0 - nw).max(plot.x + 4.0));
            (nx, nw)
        };
        let overlaps = |nx: f32, ny: f32, nw: f32, placed: &[(f32, f32, f32)]| placed.iter().any(|&(px, py, pw)| (ny - py).abs() < note_font + 2.0 && nx < px + pw + 4.0 && px < nx + nw + 4.0);
        let (nx, nw) = place(&note);
        if !overlaps(nx, ny, nw, &placed_notes) {
            placed_notes.push((nx, ny, nw));
            f.text(nx, ny, note, fade(pal.value_line), Align::Left, Baseline::Top, note_font, None, Some(plot));
        } else if look.side == Side::Delta && !vol.coverage.estimated_source && !vol.coverage.has_real_delta() {
            // A session with no real delta at all still gets a short marker where its full note had no room:
            // at its own start, on the line below the note in the way, else the line above.
            let short = "\u{0394} \u{2014}";
            let (sx, sw) = place(short);
            let line = note_font + 3.0;
            let spot = [ny, ny + line, ny - line].into_iter().find(|&y| y >= plot.y + 2.0 && y <= plot.bottom() - note_font - 2.0 && !overlaps(sx, y, sw, &placed_notes));
            if let Some(sy) = spot {
                placed_notes.push((sx, sy, sw));
                f.text(sx, sy, short.to_string(), fade(pal.value_line), Align::Left, Baseline::Top, note_font, None, Some(plot));
            }
        }
    }

    // The lines, once every profile is down, with a label at the right end of each.
    let mut labels: Vec<(f32, f32, String, Color)> = Vec::new();
    let line = |f: &mut Frame, x0: f32, x1: f32, y: f32, colour: Color, dashed: bool| -> bool {
        if x1 <= x0 || y < plot.y - 2.0 || y > plot.bottom() + 2.0 {
            return false;
        }
        let (a, b) = (x0.max(plot.x - 10.0), x1.min(plot.right() + 10.0));
        if b <= a {
            return false;
        }
        if dashed {
            f.dashed_line(a, y, b, y, 1.0, fade(colour), 4.0, 3.0);
        } else {
            f.hline(a, b, y, 1.0, fade(colour));
        }
        true
    };
    for (i, s) in p.sessions.iter().enumerate() {
        let Some(l) = &layouts[i] else { continue };
        if l.x0 - l.side > plot.right() {
            continue;
        }
        let tag = |name: &str, price: f64| if s.developing { format!("{name} {}", (v.format)(price)) } else { name.to_string() };
        if look.lines {
            for (key, price, row, colour, dashed, name) in [
                (0, s.tpoc, s.poc, pal.poc_line, false, "TPOC"),
                (1, s.tvah, s.va_hi, pal.value_line, true, "TVAH"),
                (2, s.tval, s.va_lo, pal.value_line, true, "TVAL"),
            ] {
                let xs = l.x0 + s.count[(row - s.r_min) as usize] as f32 * l.block;
                let xe = end_x(v, look, p, i, key, &layouts);
                if xe < 0.0 {
                    continue;
                }
                let y = (v.y)(price);
                if line(f, xs, xe, y, colour, dashed) && look.labels {
                    labels.push((xe.min(plot.right()) - 4.0, y, tag(name, price), colour));
                }
            }
        }
        let Some(vol) = &s.volume else { continue };
        if look.side_lines && look.side != Side::Off && l.side > 0.0 {
            for (key, price, colour, dashed, name) in [
                (3, vol.poc_price, pal.side_poc_line, false, "VPOC"),
                (4, vol.vah, pal.side_value_line, true, "VVAH"),
                (5, vol.val, pal.side_value_line, true, "VVAL"),
            ] {
                let y = (v.y)(price);
                let drawn = line(f, l.x0 - l.side, l.x0, y, colour, dashed);
                if look.side_reach {
                    let xe = end_x(v, look, p, i, key, &layouts);
                    if line(f, l.x0, xe, y, colour.with_alpha((colour.a as f32 * 0.7) as u8), true) && look.labels && s.developing {
                        labels.push((xe.min(plot.right()) - 4.0, y, tag(name, price), colour));
                    }
                }
                if drawn && look.labels && l.x0 > plot.x + 30.0 && l.x0 - l.side < plot.right() {
                    labels.push((l.x0 - 3.0, y, name.to_string(), colour));
                }
            }
        }
    }
    // A label that would land on one already placed is left out.
    let mut placed: Vec<(f32, f32, f32)> = Vec::new();
    for (x, y, text, colour) in labels {
        let w = text.chars().count() as f32 * v.char_width;
        if placed.iter().any(|(px, py, pw)| (y - py).abs() < v.font && x - w < px + 2.0 && px - pw < x + 2.0) {
            continue;
        }
        placed.push((x, y, w));
        f.text(x, y - 1.0, text, fade(colour), Align::Right, Baseline::Bottom, v.font, None, Some(plot));
    }
}


/// The block lengths the study offers, in minutes, by the number it stores (0 follows the chart's own bar).
const BLOCK_MINUTES: [i64; 6] = [1, 5, 15, 30, 60, 240];

/// What the study's stored numbers mean, in the order the study defines them.
pub fn settings(params: &[f64]) -> (muara_core::indicators::session_tpo::Options, Look) {
    use muara_core::indicators::session_tpo::{Options, Period, Source};
    let at = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let flag = |i: usize, d: f64| at(i, d) >= 0.5;
    let block = at(5, 0.0).round() as usize;
    let options = Options {
        period: match at(0, 0.0).round() as i64 {
            1 => Period::Week,
            2 => Period::Month,
            _ => Period::Day,
        },
        sessions: at(1, 10.0).round().clamp(1.0, 60.0) as usize,
        row_ticks: at(2, 0.0).max(0.0),
        rows_target: at(3, 100.0).clamp(20.0, 400.0),
        value_area: at(4, 70.0).clamp(30.0, 95.0),
        block_ms: block.checked_sub(1).and_then(|i| BLOCK_MINUTES.get(i)).map(|m| m * 60_000),
        side: match at(9, 2.0).round() as i64 {
            0 => Side::Off,
            1 => Side::Volume,
            _ => Side::Delta,
        },
        source: if at(10, 0.0).round() as i64 == 1 { Source::Bars } else { Source::Footprint },
    };
    let look = Look {
        gradient: at(6, 0.0).round() as i64 == 1,
        lines: flag(7, 1.0),
        reach: match at(8, 0.0).round() as i64 {
            1 => Reach::Touch,
            2 => Reach::None,
            _ => Reach::Session,
        },
        side: options.side,
        side_width: at(11, 18.0).clamp(3.0, 80.0) as f32,
        side_lines: flag(12, 1.0),
        side_reach: flag(13, 0.0),
        labels: flag(14, 1.0),
        gap: flag(15, 1.0),
        opacity: (at(16, 100.0).clamp(10.0, 100.0) / 100.0) as f32,
        tooltip: flag(17, 1.0),
    };
    (options, look)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A volume with K, M or B, to the figures that read at a glance.
fn compact(v: f64) -> String {
    let a = v.abs();
    let (scaled, suffix, digits) = if a >= 1e9 {
        (v / 1e9, "B", 2)
    } else if a >= 1e6 {
        (v / 1e6, "M", 2)
    } else if a >= 1e3 {
        (v / 1e3, "K", if a >= 1e5 { 0 } else { 1 })
    } else if a >= 100.0 {
        (v, "", 0)
    } else if a >= 1.0 {
        (v, "", 2)
    } else {
        (v, "", 3)
    };
    format!("{scaled:.digits$}{suffix}")
}

fn signed(v: f64) -> String {
    format!("{}{}", if v > 0.0 { "+" } else if v < 0.0 { "\u{2212}" } else { "" }, compact(v.abs()))
}

/// Colours of the hover card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub background: Color,
    pub text: Color,
    pub muted: Color,
    pub border: Color,
}

/// The lines of the card for what the pointer is over, a row of a session's blocks or of its side profile, each with
/// whether it is one of the quiet lines. `x` is in the plot's pixels and `price` is the price under the pointer.
pub fn card_lines(v: &View<'_>, p: &Profiles, look: &Look, x: f32, price: f64) -> Option<Vec<(String, bool)>> {
    let r = (price / p.row + 1e-7).floor() as i64;
    let s = p.sessions.iter().rev().find(|s| {
        let Some(l) = layout(v, p, s, look) else { return false };
        if x < l.x0 - l.side || x > l.x0 + l.widest.max(4.0) {
            return false;
        }
        let in_blocks = r >= s.r_min && r <= s.r_max && x >= l.x0 && x <= l.x0 + s.count[(r - s.r_min) as usize] as f32 * l.block + 2.0;
        let in_side = l.side > 0.0 && x < l.x0 && s.volume.as_ref().is_some_and(|vol| r >= vol.r_min && r < vol.r_min + vol.total.len() as i64);
        in_blocks || in_side
    })?;
    let fmt = |p: f64| (v.format)(p);
    let blocks = if r >= s.r_min && r <= s.r_max { s.count[(r - s.r_min) as usize] } else { 0 };
    let mut lines = vec![(format!("{} \u{2013} {}", fmt(r as f64 * p.row), fmt((r + 1) as f64 * p.row)), false), (format!("TPO blocks {blocks}"), false)];
    if let Some(vol) = &s.volume {
        if r >= vol.r_min && r < vol.r_min + vol.total.len() as i64 {
            let k = (r - vol.r_min) as usize;
            let cov = &vol.coverage;
            if cov.estimated_source {
                lines.push((format!("Volume {} (est.) \u{b7} Buy {} \u{b7} Sell {}", compact(vol.total[k]), compact(vol.buy[k]), compact(vol.sell[k])), false));
                lines.push((format!("Delta {} (est.)", signed(vol.buy[k] - vol.sell[k])), false));
            } else if cov.has_real_delta() {
                let real_row = vol.buy[k] + vol.sell[k];
                let est_row = (vol.total[k] - real_row).max(0.0);
                if est_row > vol.total[k] * 1e-4 && vol.total[k] > 0.0 {
                    let est_pct = (est_row / vol.total[k] * 100.0).round() as u32;
                    lines.push((format!("Volume {} ({est_pct}% est.) \u{b7} Buy {} \u{b7} Sell {}", compact(vol.total[k]), compact(vol.buy[k]), compact(vol.sell[k])), false));
                } else {
                    lines.push((format!("Volume {} \u{b7} Buy {} \u{b7} Sell {}", compact(vol.total[k]), compact(vol.buy[k]), compact(vol.sell[k])), false));
                }
                if real_row > 0.0 {
                    lines.push((format!("Delta {}", signed(vol.buy[k] - vol.sell[k])), false));
                } else {
                    lines.push(("Delta \u{2014} (needs trade data)".to_string(), false));
                }
            } else {
                lines.push((format!("Volume {} (100% est.)", compact(vol.total[k])), false));
                lines.push(("Delta \u{2014} (needs trade data)".to_string(), false));
            }
        }
    }
    let day = muara_core::time::civil(s.start);
    let source = s.volume.as_ref().map_or(String::new(), |vol| {
        let cov = &vol.coverage;
        if cov.estimated_source {
            " \u{b7} estimated from bars".to_string()
        } else if !cov.has_real_delta() {
            format!(" \u{b7} \u{0394} 0/{} bars \u{b7} vol {}% est.", cov.bars_total, cov.estimated_pct().round() as u32)
        } else if cov.estimated_pct() >= 0.5 {
            format!(" \u{b7} \u{0394} {}/{} bars \u{b7} vol {}% est.", cov.bars_covered, cov.bars_total, cov.estimated_pct().round() as u32)
        } else {
            format!(" \u{b7} \u{0394} {}/{} bars \u{b7} trade data", cov.bars_covered, cov.bars_total)
        }
    });
    lines.push((format!("Session {} {} {}{}{}", day.day, MONTHS[day.month0.min(11) as usize], day.year, if s.developing { " (forming)" } else { "" }, source), true));
    lines.push((format!("TPOC {} \u{b7} VA {} \u{2013} {}", fmt(s.tpoc), fmt(s.tval), fmt(s.tvah)), false));
    if let Some(vol) = &s.volume {
        lines.push((format!("VPOC {} \u{b7} VA {} \u{2013} {}", fmt(vol.poc_price), fmt(vol.val), fmt(vol.vah)), false));
        let cov = &vol.coverage;
        if cov.estimated_source {
            lines.push((format!("Volume {} (est.) \u{b7} Delta {} (est.)", compact(vol.sum_total), signed(vol.sum_buy - vol.sum_sell)), false));
        } else if cov.has_real_delta() {
            if cov.estimated_pct() >= 0.5 {
                lines.push((format!("Volume {} ({}% est.) \u{b7} Delta {}", compact(vol.sum_total), cov.estimated_pct().round() as u32, signed(vol.sum_buy - vol.sum_sell)), false));
            } else {
                lines.push((format!("Volume {} \u{b7} Delta {}", compact(vol.sum_total), signed(vol.sum_buy - vol.sum_sell)), false));
            }
        } else {
            lines.push((format!("Volume {} (100% est.) \u{b7} Delta \u{2014}", compact(vol.sum_total)), false));
        }
    }
    Some(lines)
}

/// The card, beside the pointer and kept inside the plot.
pub fn paint_card(f: &mut Frame, v: &View<'_>, p: &Profiles, look: &Look, pointer: (f32, f32), price: f64, card: &Card) {
    let Some(lines) = card_lines(v, p, look, pointer.0, price) else { return };
    let (pad, line_h) = (6.0_f32, v.font + 4.0);
    let w = lines.iter().map(|(t, _)| t.chars().count()).max().unwrap_or(0) as f32 * v.char_width + pad * 2.0;
    let h = lines.len() as f32 * line_h + pad * 2.0 - 2.0;
    let plot = v.plot;
    let mut x = pointer.0 + 14.0;
    let mut y = pointer.1 + 14.0;
    if x + w > plot.right() {
        x = pointer.0 - 14.0 - w;
    }
    if y + h > plot.bottom() {
        y = pointer.1 - 14.0 - h;
    }
    let (x, y) = (x.max(plot.x), y.max(plot.y));
    f.rect(x, y, w, h, card.background);
    f.hline(x, x + w, y, 1.0, card.border);
    f.hline(x, x + w, y + h, 1.0, card.border);
    f.vline(x, y, y + h, 1.0, card.border);
    f.vline(x + w, y, y + h, 1.0, card.border);
    for (i, (text, quiet)) in lines.into_iter().enumerate() {
        f.text(x + pad, y + pad + i as f32 * line_h, text, if quiet { card.muted } else { card.text }, Align::Left, Baseline::Top, v.font, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muara_core::indicators::session_tpo::{build, Options};
    use muara_core::time::{DAY, HOUR};
    use muara_core::Candle;

    fn bars(days: i64) -> Vec<Candle> {
        let base = 20_000 * DAY;
        (0..days * 24)
            .map(|i| {
                let low = 100.0 + (i % 5) as f64 * 5.0;
                let (open, close) = if i % 2 == 0 { (low, low + 10.0) } else { (low + 10.0, low) };
                Candle { open_time: base + i * HOUR, open, high: low + 10.0, low, close, volume: if i % 2 == 0 { 12.0 } else { 8.0 }, quote_volume: None, taker_buy: None }
            })
            .collect()
    }

    fn look() -> Look {
        Look { gradient: false, lines: true, reach: Reach::Session, side: Side::Delta, side_width: 18.0, side_lines: true, side_reach: false, labels: true, gap: true, opacity: 1.0, tooltip: true }
    }

    /// Paint two days of hourly bars, a bar every 10 pixels and a price a pixel.
    fn painted_with(look: &Look, options: Options, flow: &[muara_core::indicators::session_tpo::Flow<'_>]) -> (Frame, Profiles) {
        let candles = bars(2);
        let profiles = build(&candles, HOUR, 1.0, flow, &options).unwrap();
        let mut f = Frame::default();
        f.begin(600.0, 400.0, 1.0, Color::hex(0x0e0e10));
        let base = 20_000 * DAY;
        let x_of = move |t: i64| Some(20.0 + (t - base) as f32 / HOUR as f32 * 10.0 + 5.0);
        let y = |p: f64| 300.0 - p as f32;
        let format = |p: f64| format!("{p:.0}");
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 600.0, h: 400.0 }, bar_spacing: 10.0, chart_ms: HOUR, x_of: &x_of, y: &y, font: 11.0, char_width: 6.0, format: &format, background: Color::hex(0x0e0e10) };
        paint(&mut f, &view, &profiles, look, &Palette::themed(true));
        (f, profiles)
    }

    fn painted(look: &Look) -> (Frame, Profiles) {
        painted_with(look, Options { row_ticks: 5.0, ..Options::default() }, &[])
    }

    fn uses(f: &Frame, c: Color) -> bool {
        f.colors.chunks(4).any(|v| v[0] == c.r && v[1] == c.g && v[2] == c.b)
    }

    #[test]
    fn the_blocks_take_the_value_area_and_point_of_control_colours_and_the_lines_are_named() {
        let candles = bars(2);
        let levels = [(105.0, 9.0, 1.0)];
        let flow: Vec<_> = candles.iter().map(|c| muara_core::indicators::session_tpo::Flow { time: c.open_time, levels: &levels }).collect();
        let (f, p) = painted_with(&look(), Options { row_ticks: 5.0, ..Options::default() }, &flow);
        let pal = Palette::themed(true);
        for c in [pal.tpo_poc, pal.tpo_value, pal.delta_up] {
            assert!(uses(&f, c), "{c:?} is drawn");
        }
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(names.iter().any(|t| *t == "TPOC"), "{names:?}");
        assert!(names.iter().any(|t| t.starts_with("TPOC ")), "the forming session's carries its price: {names:?}");
        assert!(names.iter().any(|t| *t == "VPOC"), "{names:?}");
        // Rows of ten coins hold the odd 8-volume bars whole but only 10 of the even 12-volume bars (83%, under 90%).
        assert!(names.iter().any(|t| *t == "\u{0394} 12/24 bars"), "{names:?}");
        assert!(p.sessions.len() == 2);
    }

    #[test]
    fn render_with_no_footprint_draws_no_delta_rects_and_shows_coverage_note() {
        let (f, _) = painted(&look());
        let pal = Palette::themed(true);
        assert!(!uses(&f, pal.delta_up), "no positive delta rects without footprint");
        assert!(!uses(&f, pal.delta_down), "no negative delta rects without footprint");
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(names.iter().any(|t| *t == "\u{0394} needs trade data"), "coverage note present: {names:?}");
    }

    #[test]
    fn render_with_partial_footprint_and_bars_source_labels_coverage_and_estimate() {
        use muara_core::indicators::session_tpo::{Flow, Source};
        let candles = bars(2);
        let levels = [(105.0, 8.0, 2.0)];
        let partial: Vec<_> = candles.iter().take(10).map(|c| Flow { time: c.open_time, levels: &levels }).collect();
        let (f, _) = painted_with(&look(), Options { row_ticks: 5.0, ..Options::default() }, &partial);
        let pal = Palette::themed(true);
        assert!(uses(&f, pal.delta_up), "covered bars draw real delta");
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        // Of the ten bars with rows, only the five 8-volume ones are held to 90% by ten coins; the 12-volume ones are at 83%.
        assert!(names.iter().any(|t| *t == "\u{0394} 5/24 bars"), "{names:?}");
        assert!(names.iter().any(|t| *t == "\u{0394} needs trade data"), "second session has zero coverage: {names:?}");

        // Explicit Source::Bars draws estimated delta with an explicit est. label.
        let (fb, _) = painted_with(&look(), Options { row_ticks: 5.0, source: Source::Bars, ..Options::default() }, &[]);
        assert!(uses(&fb, pal.delta_up), "Source::Bars draws bar-estimated delta");
        let bnames: Vec<&str> = fb.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(bnames.iter().any(|t| t.contains("est.")), "Source::Bars shows est. label: {bnames:?}");
    }

    #[test]
    fn with_the_side_profile_off_nothing_is_drawn_to_the_left_and_no_side_labels_are() {
        let (f, _) = painted(&Look { side: Side::Off, ..look() });
        let pal = Palette::themed(true);
        assert!(!uses(&f, pal.delta_up) && !uses(&f, pal.side_value));
        assert!(f.texts.iter().all(|t| !t.text.starts_with('V')), "no VPOC, VVAH or VVAL");
    }

    #[test]
    fn colouring_by_the_period_each_block_printed_in_uses_the_time_gradient() {
        let (f, _) = painted(&Look { gradient: true, ..look() });
        let distinct = GRADIENT.iter().filter(|c| uses(&f, **c)).count();
        assert!(distinct >= 3, "{distinct} of the gradient's colours are used");
        assert!(!uses(&f, Palette::themed(true).tpo_value), "the value area colour is not used on blocks in this mode");
    }

    #[test]
    fn labels_off_and_lines_off_leave_only_the_profiles() {
        let (f, _) = painted(&Look { labels: false, side: Side::Off, ..look() });
        assert!(f.texts.is_empty());
        let (f, _) = painted(&Look { lines: false, side_lines: false, labels: true, side: Side::Off, ..look() });
        assert!(f.texts.is_empty(), "there is nothing to label");
        // With Side::Delta on and level labels off, no TPOC/VPOC labels appear, only the coverage note.
        let (f, _) = painted(&Look { labels: false, ..look() });
        assert!(f.texts.iter().all(|t| !t.text.contains("POC") && !t.text.contains("VA")), "{:?}", f.texts);
        assert!(f.texts.iter().any(|t| t.text.contains("\u{0394}")));
    }

    #[test]
    fn the_opacity_thins_every_colour() {
        let (f, _) = painted(&Look { opacity: 0.5, ..look() });
        assert!(f.colors.chunks(4).all(|v| v[3] <= 128 + 1));
    }

    #[test]
    fn the_gradient_runs_early_to_late_and_the_theme_has_a_light_set() {
        assert_eq!(period_colour(0, 24, 24.0), GRADIENT[0]);
        assert_eq!(period_colour(23, 24, 24.0), GRADIENT[6]);
        assert_ne!(Palette::themed(true), Palette::themed(false));
        assert_eq!(mix(Color::hex(0xffffff), Color::hex(0x000000), 0.5), Color::hex(0x808080));
    }

    #[test]
    fn the_stored_numbers_read_back_as_the_settings_the_study_defines() {
        use muara_core::indicators::session_tpo::{Period, Source};
        let (o, l) = settings(&[]);
        assert_eq!((o.period, o.sessions, o.row_ticks, o.rows_target, o.value_area), (Period::Day, 10, 0.0, 100.0, 70.0));
        assert_eq!((o.block_ms, o.side, o.source), (None, Side::Delta, Source::Footprint));
        assert!(l.lines && l.labels && l.gap && l.side_lines && !l.side_reach && !l.gradient && l.tooltip);
        assert_eq!((l.reach, l.side_width, l.opacity), (Reach::Session, 18.0, 1.0));
        let (o, l) = settings(&[1.0, 99.0, 7.0, 5.0, 99.0, 4.0, 1.0, 0.0, 1.0, 1.0, 1.0, 200.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0]);
        assert_eq!((o.period, o.sessions, o.row_ticks, o.rows_target, o.value_area), (Period::Week, 60, 7.0, 20.0, 95.0));
        assert_eq!((o.block_ms, o.side, o.source), (Some(30 * 60_000), Side::Volume, Source::Bars));
        assert!(l.gradient && !l.lines && !l.side_lines && l.side_reach && !l.labels && !l.gap && !l.tooltip);
        assert_eq!((l.reach, l.side_width, l.opacity), (Reach::Touch, 80.0, 0.1));
        assert_eq!(settings(&[2.0]).0.period, Period::Month);
        assert_eq!(settings(&[0.0, 1.0, 0.0, 0.0, 0.0, 6.0]).0.block_ms, Some(240 * 60_000));
        assert_eq!(settings(&[f64::NAN]).0.period, Period::Day);
    }
    #[test]
    fn the_card_names_the_row_under_the_pointer_and_the_session_it_belongs_to() {
        let candles = bars(2);
        let profiles = build(&candles, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let base = 20_000 * DAY;
        let x_of = move |t: i64| Some(20.0 + (t - base) as f32 / HOUR as f32 * 10.0 + 5.0);
        let y = |p: f64| 300.0 - p as f32;
        let format = |p: f64| format!("{p:.0}");
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 600.0, h: 400.0 }, bar_spacing: 10.0, chart_ms: HOUR, x_of: &x_of, y: &y, font: 11.0, char_width: 6.0, format: &format, background: Color::hex(0x0e0e10) };
        let first = &profiles.sessions[0];
        // just right of the first session's start, on its point of control's row
        let lines = card_lines(&view, &profiles, &look(), 26.0, first.tpoc).expect("over the blocks");
        let text: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert!(text[0].contains(" \u{2013} "), "{text:?}");
        assert!(text.iter().any(|t| t.starts_with("TPO blocks ") && !t.ends_with(" 0")), "{text:?}");
        assert!(text.iter().any(|t| t.starts_with("Session ")), "{text:?}");
        assert!(text.iter().any(|t| t.starts_with("TPOC ")) && text.iter().any(|t| t.starts_with("VPOC ")), "{text:?}");
        assert!(text.iter().any(|t| t.starts_with("Delta ")), "the side profile's row");
        // far from every profile, there is no card
        assert!(card_lines(&view, &profiles, &look(), 590.0, first.tpoc).is_none());
        assert!(card_lines(&view, &profiles, &look(), 26.0, 5000.0).is_none(), "a price no row holds");
        // and painting it puts text on the frame, kept inside the plot
        let mut f = Frame::default();
        f.begin(600.0, 400.0, 1.0, Color::hex(0x0e0e10));
        let card = Card { background: Color::hex(0x131316), text: Color::hex(0xededf0), muted: Color::hex(0x8b8b94), border: Color::hex(0x27272e) };
        paint_card(&mut f, &view, &profiles, &look(), (26.0, 300.0 - first.tpoc as f32), first.tpoc, &card);
        assert!(f.texts.len() >= 5);
        assert!(f.texts.iter().all(|t| t.x >= 0.0 && t.x <= 600.0 && t.y >= 0.0 && t.y <= 400.0));
        assert_eq!((compact(1_234_567.0), compact(950.0), signed(-1500.0), signed(0.0)), ("1.23M".to_string(), "950".to_string(), "\u{2212}1.5K".to_string(), "0.000".to_string()));
    }

    /// Paint two days of hourly bars with no footprint in a plot `width` wide, `step` pixels a bar.
    fn painted_in(width: f32, step: f32) -> Frame {
        let candles = bars(2);
        let profiles = build(&candles, HOUR, 1.0, &[], &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let mut f = Frame::default();
        f.begin(width, 400.0, 1.0, Color::hex(0x0e0e10));
        let base = 20_000 * DAY;
        let x_of = move |t: i64| Some(20.0 + (t - base) as f32 / HOUR as f32 * step + step / 2.0);
        let y = |p: f64| 300.0 - p as f32;
        let format = |p: f64| format!("{p:.0}");
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: width, h: 400.0 }, bar_spacing: step, chart_ms: HOUR, x_of: &x_of, y: &y, font: 11.0, char_width: 6.0, format: &format, background: Color::hex(0x0e0e10) };
        paint(&mut f, &view, &profiles, &look(), &Palette::themed(true));
        f
    }

    #[test]
    fn a_coverage_note_near_the_right_edge_slides_left_to_stay_in_the_panel() {
        let f = painted_in(320.0, 10.0);
        let notes: Vec<_> = f.texts.iter().filter(|t| t.text == "\u{0394} needs trade data").collect();
        assert!(!notes.is_empty());
        for t in notes {
            let w = t.text.chars().count() as f32 * 6.0;
            assert!(t.x + w <= 320.0, "the note at {} is {w} wide in a panel 320 wide", t.x);
        }
    }

    #[test]
    fn a_session_with_no_delta_keeps_a_short_marker_where_its_note_has_no_room() {
        // A bar a pixel wide: the second day's note would sit over the first day's.
        let f = painted_in(600.0, 1.0);
        let names: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(names.iter().filter(|t| **t == "\u{0394} needs trade data").count() == 1, "{names:?}");
        assert!(names.iter().any(|t| *t == "\u{0394} \u{2014}"), "the dropped note leaves a marker: {names:?}");
    }

    #[test]
    fn hover_card_reports_estimated_volume_share_and_delta_coverage() {
        use muara_core::indicators::session_tpo::Flow;
        let candles = bars(2);
        let levels = [(105.0, 6.0, 4.0)];
        // Rows on the first 12 bars of day 0 (~50% volume covered); ten coins hold the 8-volume ones whole, the 12-volume ones at 83%, so 6 count.
        let flow: Vec<_> = candles.iter().take(12).map(|c| Flow { time: c.open_time, levels: &levels }).collect();
        let profiles = build(&candles, HOUR, 1.0, &flow, &Options { row_ticks: 5.0, ..Options::default() }).unwrap();
        let base = 20_000 * DAY;
        let x_of = move |t: i64| Some(20.0 + (t - base) as f32 / HOUR as f32 * 10.0 + 5.0);
        let y = |p: f64| 300.0 - p as f32;
        let format = |p: f64| format!("{p:.0}");
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 600.0, h: 400.0 }, bar_spacing: 10.0, chart_ms: HOUR, x_of: &x_of, y: &y, font: 11.0, char_width: 6.0, format: &format, background: Color::hex(0x0e0e10) };
        let first = &profiles.sessions[0];
        let lines = card_lines(&view, &profiles, &look(), 26.0, first.tpoc).expect("card");
        let text: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert!(text.iter().any(|t| t.contains("\u{0394} 6/24 bars") && t.contains("% est.")), "partial session card: {text:?}");
        // Session 1 has zero coverage.
        let second = &profiles.sessions[1];
        let x1 = x_of(second.first).unwrap() + 1.0;
        let lines1 = card_lines(&view, &profiles, &look(), x1, second.tpoc).expect("card1");
        let text1: Vec<&str> = lines1.iter().map(|(t, _)| t.as_str()).collect();
        assert!(text1.iter().any(|t| t.contains("needs trade data")), "uncovered session card: {text1:?}");
        assert!(text1.iter().any(|t| t.contains("100% est.")), "uncovered volume marked 100% est.: {text1:?}");
    }

    /// Time of one live tick on 6,000 minute bars with VPVR, session TPO and CVD on:
    /// `cargo test --release -p muara-render --lib a_live_tick_on_6000_bars -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing: run by hand with --release"]
    fn a_live_tick_on_6000_bars_takes_under_a_frame() {
        use crate::chart::Chart;
        use muara_core::live::LiveBar;
        use muara_core::ChartTimeframe;
        const MIN: i64 = 60_000;
        let base = 20_000 * DAY;
        let candles: Vec<Candle> = (0..6_000_i64)
            .map(|i| {
                let p = 60_000.0 + (i as f64 / 90.0).sin() * 600.0 + (i % 7) as f64 * 3.0;
                Candle { open_time: base + i * MIN, open: p, high: p + 40.0, low: p - 35.0, close: p + 10.0, volume: 40.0, quote_volume: None, taker_buy: Some(22.0) }
            })
            .collect();
        let footprint: Vec<crate::footprint::Bar> = candles
            .iter()
            .map(|c| crate::footprint::Bar { time: c.open_time, levels: (0..40).map(|k| (((c.low / 5.0).floor() + k as f64 * 0.5) * 5.0, 0.55, 0.45)).collect(), step: 5.0, ..Default::default() })
            .collect();
        let mut c = Chart::new(ChartTimeframe::M1);
        c.resize(1600.0, 900.0, 1.0);
        c.set_candles(candles.clone());
        c.set_footprint(footprint, 5.0, true);
        c.set_studies("vpvr,sessiontpo,cvd");
        let open = base + 6_000 * MIN;
        let mut now = open;
        c.render(now);
        let ticks = 60;
        let start = std::time::Instant::now();
        for i in 0..ticks {
            let close = 60_000.0 + (i % 11) as f64;
            c.set_live(Some(LiveBar { open_time: open, open: 60_000.0, high: 60_050.0, low: 59_950.0, close, volume: 1.0 + i as f64, taker_buy: None, closed: false }));
            now += 200;
            c.render(now);
        }
        let per = start.elapsed().as_secs_f64() * 1000.0 / f64::from(ticks);
        println!("live tick, 6000 bars, vpvr + sessiontpo + cvd: {per:.2} ms");
        assert!(per < 16.0, "{per:.2} ms a tick");
    }
}
