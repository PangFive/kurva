//! Big traders painted: the zones behind the candles, the marks over them, and
//! a card for the mark under the pointer. The numbers come from
//! `muara_core::indicators::big_traders`; painting only places them.
//!
//! A mark's half-width is eight pixels a unit of its size, outlined a pixel
//! wide in its side's colour and filled with it as strongly as the trade
//! weighs. A circle's figure is written only where it fits a square as wide as
//! the circle's radius, a square's or a diamond's where it fits the shape.

use muara_core::format::fixed;
use muara_core::indicators::big_traders::{Input, Mark, Options, Output, ScaleMethod, SizeScale, ZoneMode};

use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, Rect};

/// A size as the reference writes it: at most one decimal, none where it comes
/// out whole, thousands grouped with commas (`1,234.5`, `76.7`, `50`).
pub fn volume_text(v: f64) -> String {
    let text = fixed(v.abs(), 1);
    let (whole, tenth) = text.split_once('.').unwrap_or((text.as_str(), "0"));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let sign = if v < 0.0 && text.trim_matches(|c| c == '0' || c == '.') != "" { "-" } else { "" };
    if tenth == "0" { format!("{sign}{grouped}") } else { format!("{sign}{grouped}.{tenth}") }
}

/// Pixels of half-width a unit of a mark's size.
pub const PX_PER_SIZE: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Circle,
    Square,
    Diamond,
    /// The trade's size written alone, no shape.
    Text,
}

/// How the reader has the marks and zones drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub marker: Marker,
    /// Each mark's size written in it.
    pub show_text: bool,
    /// Written only where it fits inside the mark.
    pub text_inside: bool,
    /// A card for the mark under the pointer.
    pub tooltip: bool,
    /// Of a zone's fill, 0 to 1.
    pub zone_opacity: f32,
}

/// What the study's stored numbers mean, in the order the study defines them.
/// What the marks are sized against, from the study's own numbers.
pub fn size_scale(params: &[f64]) -> (SizeScale, ScaleMethod) {
    let at = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let scale = match at(23, 0.0).round() as i64 {
        1 => SizeScale::Visible,
        2 => SizeScale::Daily,
        3 => SizeScale::Weekly,
        4 => SizeScale::Lookback(at(24, 500.0).max(1.0).round() as usize),
        5 => SizeScale::Hour1,
        6 => SizeScale::Hour4,
        7 => SizeScale::Monthly,
        _ => SizeScale::Reference,
    };
    let method = if at(25, 0.0).round() as i64 == 1 { ScaleMethod::Peak } else { ScaleMethod::Auto };
    (scale, method)
}

pub fn settings(params: &[f64]) -> (Options, Look) {
    let at = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let flag = |i: usize, d: f64| at(i, d) >= 0.5;
    let options = Options {
        input: if at(0, 0.0).round() as i64 == 1 { Input::Orders } else { Input::Aggregated },
        filter_min: at(1, 30.0).max(0.0),
        filter_max: at(2, 0.0).max(0.0),
        hollow: flag(4, 0.0),
        std_dev: at(6, 2.5).clamp(0.25, 7.5),
        min_size: at(7, 0.2).clamp(0.2, 50.0),
        max_size: at(8, 2.0).clamp(0.2, 50.0),
        min_opacity: at(9, 10.0).clamp(0.0, 100.0),
        max_opacity: at(10, 40.0).clamp(0.0, 100.0),
        zones: flag(13, 0.0),
        biggest_only: flag(14, 0.0),
        shadow_mode: ZoneMode::from_index(at(15, 0.0).round() as i64),
        body_mode: ZoneMode::from_index(at(16, 2.0).round() as i64),
        zone_bars: at(18, 10.0).max(0.0).round() as usize,
        reset_session: flag(19, 0.0),
        trigger_shadow: flag(20, 0.0),
    };
    let look = Look {
        marker: match at(3, 0.0).round() as i64 {
            1 => Marker::Square,
            2 => Marker::Diamond,
            3 => Marker::Text,
            _ => Marker::Circle,
        },
        show_text: flag(5, 0.0),
        text_inside: flag(11, 1.0),
        tooltip: flag(12, 1.0),
        zone_opacity: (at(17, 40.0).clamp(0.0, 100.0) / 100.0) as f32,
    };
    (options, look)
}

/// The colours: a buyer's and a seller's marks, their zones, and the figures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub buy: Color,
    pub sell: Color,
    pub zone_buy: Color,
    pub zone_sell: Color,
    pub text: Color,
}

pub struct View<'a> {
    pub plot: Rect,
    /// The x of a bar position: a bar's middle is its index.
    pub x: &'a dyn Fn(f64) -> f32,
    pub y: &'a dyn Fn(f64) -> f32,
    pub font: f32,
    pub char_width: f32,
}

fn fill(c: Color, share: f64) -> Color {
    c.faded((share.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Every zone, from the right edge of its bar to where it stopped, or on to the plot's edge while it holds.
pub fn paint_zones(f: &mut Frame, v: &View<'_>, out: &Output, look: &Look, pal: &Palette) {
    let plot = v.plot;
    for z in &out.zones {
        let x0 = (v.x)(z.bar as f64 + 0.5);
        let x1 = z.end.map_or(plot.right(), |e| (v.x)(e));
        if x1 <= x0 || x1 < plot.x || x0 > plot.right() {
            continue;
        }
        let (top, bottom) = ((v.y)(z.high), (v.y)(z.low));
        if bottom < plot.y || top > plot.bottom() {
            continue;
        }
        let (top, bottom) = (top.max(plot.y), bottom.min(plot.bottom()));
        let colour = if z.buy { pal.zone_buy } else { pal.zone_sell };
        let (l, r) = (x0.max(plot.x), x1.min(plot.right()));
        let h = (bottom - top).max(1.0);
        f.rect(l, top, r - l, h, fill(colour, f64::from(look.zone_opacity)));
        f.stroke_rect(l, top, r - l, h, 1.0, colour);
    }
}

/// A mark's centre and half-width, or none off the plot.
fn placed(v: &View<'_>, m: &Mark) -> Option<(f32, f32, f32)> {
    let (x, y) = ((v.x)(m.bar as f64), (v.y)(m.trade.price));
    let r = m.size as f32 * PX_PER_SIZE;
    let reach = r.max(40.0);
    (x.is_finite() && y.is_finite() && x > v.plot.x - reach && x < v.plot.right() + reach && y > v.plot.y - reach && y < v.plot.bottom() + reach).then_some((x, y, r))
}

/// How wide the box is that a mark's figure has to fit, about its centre.
fn text_box(look: &Look, r: f32) -> f32 {
    if look.marker == Marker::Circle {
        r
    } else {
        2.0 * r
    }
}

/// Every mark, oldest first so the newest lies on top; the hovered one ringed.
pub fn paint_marks(f: &mut Frame, v: &View<'_>, out: &Output, look: &Look, pal: &Palette, hovered: Option<usize>) {
    for (i, m) in out.marks.iter().enumerate() {
        let Some((x, y, r)) = placed(v, m) else { continue };
        let colour = if m.trade.buy { pal.buy } else { pal.sell };
        let figure = volume_text(m.trade.qty);
        match look.marker {
            Marker::Text => {
                f.text(x, y, figure, pal.text, Align::Center, Baseline::Middle, v.font, None, Some(v.plot));
                continue;
            }
            Marker::Circle => {
                if m.opacity > 0.0 {
                    f.circle(x, y, r, fill(colour, m.opacity));
                }
                f.ring(x, y, r, 1.0, colour);
            }
            Marker::Square => {
                if m.opacity > 0.0 {
                    f.rect(x - r, y - r, 2.0 * r, 2.0 * r, fill(colour, m.opacity));
                }
                f.stroke_rect(x - r, y - r, 2.0 * r, 2.0 * r, 1.0, colour);
            }
            Marker::Diamond => {
                if m.opacity > 0.0 {
                    let c = fill(colour, m.opacity);
                    f.triangle((x - r, y), (x, y - r), (x + r, y), c);
                    f.triangle((x - r, y), (x, y + r), (x + r, y), c);
                }
                for ((ax, ay), (bx, by)) in [((x - r, y), (x, y - r)), ((x, y - r), (x + r, y)), ((x + r, y), (x, y + r)), ((x, y + r), (x - r, y))] {
                    f.smooth_line(ax, ay, bx, by, 1.0, colour);
                }
            }
        }
        if hovered == Some(i) {
            f.ring(x, y, r + 2.0, 1.0, colour);
        }
        if look.show_text {
            let room = text_box(look, r);
            let wide = figure.chars().count() as f32 * v.char_width;
            if !look.text_inside || (wide <= room && v.font <= room) {
                f.text(x, y, figure, pal.text, Align::Center, Baseline::Middle, v.font, None, Some(v.plot));
            }
        }
    }
}

/// The mark under (x, y): the newest of those it falls on.
pub fn mark_at(v: &View<'_>, out: &Output, look: &Look, x: f32, y: f32) -> Option<usize> {
    out.marks.iter().enumerate().rev().find_map(|(i, m)| {
        let (mx, my, r) = placed(v, m)?;
        let hit = match look.marker {
            Marker::Circle => (mx - x).hypot(my - y) <= r.max(3.0),
            Marker::Square => (mx - x).abs() <= r.max(3.0) && (my - y).abs() <= r.max(3.0),
            Marker::Diamond => (mx - x).abs() + (my - y).abs() <= r.max(3.0),
            Marker::Text => (mx - x).abs() <= volume_text(m.trade.qty).chars().count() as f32 * v.char_width / 2.0 && (my - y).abs() <= v.font / 2.0,
        };
        hit.then_some(i)
    })
}

/// The card's lines for a trade, as the reference words them.
pub fn card_lines(m: &Mark, price: &dyn Fn(f64) -> String) -> Vec<String> {
    let t = &m.trade;
    let mut first = format!("{} {}", if t.buy { "Buy" } else { "Sell" }, volume_text(t.qty));
    if t.trades > 1 {
        first += &format!(" - {} trades, avg. {:.2}", t.trades, t.qty / f64::from(t.trades));
    }
    vec![first, price(t.price)]
}

pub struct Card {
    pub background: Color,
    pub text: Color,
    pub border: Color,
}

/// The card beside the pointer.
pub fn paint_card(f: &mut Frame, v: &View<'_>, lines: &[String], pointer: (f32, f32), card: &Card) {
    let (pad, line_h) = (6.0_f32, v.font + 4.0);
    let w = lines.iter().map(|t| t.chars().count()).max().unwrap_or(0) as f32 * v.char_width + pad * 2.0;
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
    f.stroke_rect(x, y, w, h, 1.0, card.border);
    for (i, text) in lines.iter().enumerate() {
        f.text(x + pad, y + pad + i as f32 * line_h, text.clone(), card.text, Align::Left, Baseline::Top, v.font, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muara_core::indicators::big_traders::{build, Trade};
    use muara_core::Candle;

    #[test]
    fn the_stored_numbers_read_in_the_study_s_order() {
        let (o, look) = settings(&[1.0, 21.0, 500.0, 2.0, 1.0, 1.0, 3.0, 0.4, 4.0, 5.0, 60.0, 0.0, 0.0, 1.0, 1.0, 1.0, 3.0, 25.0, 0.0, 1.0, 1.0]);
        assert_eq!((o.input, o.filter_min, o.filter_max, o.hollow), (Input::Orders, 21.0, 500.0, true));
        assert_eq!((o.std_dev, o.min_size, o.max_size, o.min_opacity, o.max_opacity), (3.0, 0.4, 4.0, 5.0, 60.0));
        assert_eq!((o.zones, o.biggest_only, o.shadow_mode, o.body_mode, o.zone_bars, o.reset_session, o.trigger_shadow), (true, true, ZoneMode::ReverseOnly, ZoneMode::None, 0, true, true));
        assert_eq!((look.marker, look.show_text, look.text_inside, look.tooltip, look.zone_opacity), (Marker::Diamond, true, false, false, 0.25));
        let (d, dl) = settings(&[]);
        assert_eq!(d, Options::default(), "nothing stored is the reference's defaults");
        assert_eq!((dl.marker, dl.text_inside, dl.tooltip, dl.zone_opacity), (Marker::Circle, true, true, 0.4));
    }

    #[test]
    fn a_mark_is_drawn_eight_pixels_a_unit_and_found_under_the_pointer() {
        let bars: Vec<Candle> = (0..3).map(|i| Candle { open_time: i * 60, open: 100.0, high: 110.0, low: 90.0, close: 105.0, volume: 1.0, quote_volume: None, taker_buy: None }).collect();
        let trades = [Trade { time: 61, price: 100.0, qty: 50.0, buy: true, trades: 3 }];
        let out = build(&bars, 3, 0.5, &trades, &Options { filter_min: 0.0, ..Options::default() });
        assert_eq!(out.marks[0].size, 2.0, "one trade alone is drawn at the largest size");
        let x = |l: f64| 10.0 + l as f32 * 20.0;
        let y = |p: f64| 200.0 - p as f32;
        let v = View { plot: Rect { x: 0.0, y: 0.0, w: 300.0, h: 200.0 }, x: &x, y: &y, font: 11.0, char_width: 6.0 };
        let (_, look) = settings(&[]);
        assert_eq!(mark_at(&v, &out, &look, 30.0 + 15.0, 100.0), Some(0), "16 pixels round the centre at (30, 100)");
        assert_eq!(mark_at(&v, &out, &look, 30.0 + 17.0, 100.0), None);
        let price = |p: f64| format!("{p:.1}");
        assert_eq!(card_lines(&out.marks[0], &price), vec!["Buy 50 - 3 trades, avg. 16.67".to_string(), "100.0".to_string()]);
        assert_eq!((volume_text(76.677), volume_text(100.074), volume_text(1234.56), volume_text(21.0), volume_text(0.04)), ("76.7".into(), "100.1".into(), "1,234.6".into(), "21".into(), "0".into()));
        let mut f = Frame::default();
        f.begin(300.0, 200.0, 1.0, Color::hex(0x000000));
        let pal = Palette { buy: Color::hex(0x00ff00), sell: Color::hex(0xff00ff), zone_buy: Color::hex(0x00ff00), zone_sell: Color::hex(0xff00ff), text: Color::hex(0xffffff) };
        paint_marks(&mut f, &v, &out, &look, &pal, None);
        assert!(f.vertex_count() > 0);
    }
}
