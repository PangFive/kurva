//! Volume Bubble Delta painted over the candles. The bubbles come from
//! `muara_core::indicators::volume_bubbles`; painting places them as the
//! reference draws them:
//!
//! * Volume: a disc in the volume colour at the fill alpha, outlined in the
//!   volume colour.
//! * Delta: a pie, the bought share from twelve o'clock clockwise in the buy
//!   colour and the rest in the sell colour, both at the fill alpha, outlined
//!   in the colour of whichever side took more.
//!
//! A figure is written in a bubble only where it fits the square inside it:
//! its font is 0.6 of that square's side, at most 38 pixels, made smaller down
//! to 5 until the digits fit.

use std::f32::consts::{FRAC_PI_2, PI};

use muara_core::indicators::volume_bubbles::{label, Bubble, Mode, Options, Scale};

use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, Rect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// 0 to 1.
    pub fill_alpha: f32,
    pub outline: f32,
    pub labels: bool,
    /// Figures in dollars (volume times price), else in coins.
    pub usd: bool,
}

/// What the study's stored numbers mean, in the order the study defines them.
pub fn settings(params: &[f64]) -> (Options, Look) {
    let at = |i: usize, d: f64| params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let options = Options {
        mode: if at(0, 1.0).round() as i64 == 0 { Mode::Volume } else { Mode::Delta },
        size: at(1, 25.0).clamp(1.0, 200.0),
        threshold: at(2, 30.0).clamp(0.0, 100.0),
        scale: match at(5, 0.0).round() as i64 {
            1 => Scale::Daily,
            2 => Scale::Weekly,
            3 => Scale::Lookback(at(6, 500.0).max(1.0).round() as usize),
            _ => Scale::Visible,
        },
        screen_prices: at(10, 0.0) >= 0.5,
    };
    let look = Look {
        fill_alpha: at(3, 0.35).clamp(0.0, 1.0) as f32,
        outline: at(4, 1.0).clamp(0.0, 10.0) as f32,
        labels: at(7, 1.0) >= 0.5,
        usd: at(8, 0.0).round() as i64 == 1,
    };
    (options, look)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub buy: Color,
    pub sell: Color,
    pub volume: Color,
    pub text: Color,
}

pub struct View<'a> {
    pub plot: Rect,
    /// The x of a bubble's bar.
    pub x: &'a dyn Fn(usize) -> Option<f32>,
    pub y: &'a dyn Fn(f64) -> f32,
    /// The width of a digit at a font size.
    pub digit: &'a dyn Fn(f32) -> f32,
}

fn alpha(c: Color, share: f32) -> Color {
    c.faded((share.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// How many straight pieces a circle of radius `r` is drawn with.
fn segments(r: f32) -> usize {
    ((r * 1.25).ceil() as usize).clamp(12, 48)
}

/// A pie slice from angle `a0` to `a1` (radians, clockwise from three o'clock on screen).
fn slice(f: &mut Frame, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, colour: Color) {
    let sweep = a1 - a0;
    if !(sweep > 0.0) || r <= 0.0 {
        return;
    }
    let n = ((segments(r) as f32 * sweep / (2.0 * PI)).ceil() as usize).max(1);
    let point = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    let mut last = point(a0);
    for k in 1..=n {
        let next = point(a0 + sweep * k as f32 / n as f32);
        f.triangle((cx, cy), last, next, colour);
        last = next;
    }
}

/// Every bubble, and its figure where it fits.
pub fn paint(f: &mut Frame, v: &View<'_>, bubbles: &[Bubble], mode: Mode, look: &Look, pal: &Palette, font_cap: f32) {
    let plot = v.plot;
    for b in bubbles {
        let Some(x) = (v.x)(b.bar) else { continue };
        let y = (v.y)(b.price);
        let r = b.radius as f32;
        if x + r < plot.x || x - r > plot.right() || y + r < plot.y || y - r > plot.bottom() {
            continue;
        }
        let total = b.buy + b.sell;
        match mode {
            Mode::Delta => {
                let turn = (2.0 * (b.buy / total) as f32) * PI - FRAC_PI_2;
                if b.buy > 0.0 {
                    slice(f, x, y, r, -FRAC_PI_2, turn, alpha(pal.buy, look.fill_alpha));
                }
                if b.sell > 0.0 {
                    slice(f, x, y, r, turn, 3.0 * FRAC_PI_2, alpha(pal.sell, look.fill_alpha));
                }
                if look.outline > 0.0 {
                    f.ring(x, y, r, look.outline, if b.buy - b.sell >= 0.0 { pal.buy } else { pal.sell });
                }
            }
            Mode::Volume => {
                if r >= 0.5 && look.fill_alpha > 0.0 {
                    f.circle(x, y, r, alpha(pal.volume, look.fill_alpha));
                }
                if look.outline > 0.0 {
                    f.ring(x, y, r, look.outline, pal.volume);
                }
            }
        }
        if look.labels {
            let amount = if mode == Mode::Delta { (b.buy - b.sell).abs() } else { total };
            let text = label(amount * if look.usd { b.price } else { 1.0 });
            let side = 2.0 * r * std::f32::consts::FRAC_1_SQRT_2;
            if side <= 0.0 {
                continue;
            }
            let mut size = (side * 0.6).round().min(38.0).min(font_cap);
            if size < 5.0 {
                continue;
            }
            let chars = text.chars().count().min(40) as f32;
            let fits = |s: f32| side - (s * 0.2).max(2.0) > (v.digit)(s) * chars;
            while !fits(size) && size > 5.0 {
                size -= 1.0;
            }
            if fits(size) {
                f.text(x, y, text, pal.text, Align::Center, Baseline::Middle, size, None, Some(plot));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_numbers_read_in_the_study_s_order() {
        let (o, look) = settings(&[0.0, 21.0, 12.5, 0.5, 2.0, 2.0, 300.0, 0.0, 1.0]);
        assert_eq!((o.mode, o.size, o.threshold, o.scale), (Mode::Volume, 21.0, 12.5, Scale::Weekly));
        assert_eq!((look.fill_alpha, look.outline, look.labels, look.usd), (0.5, 2.0, false, true));
        let (d, dl) = settings(&[]);
        assert_eq!((d.mode, d.size, d.threshold, d.scale), (Mode::Delta, 25.0, 30.0, Scale::Visible));
        assert_eq!((dl.fill_alpha, dl.outline, dl.labels, dl.usd), (0.35, 1.0, true, false));
        assert_eq!(settings(&[1.0, 25.0, 30.0, 0.35, 1.0, 3.0, 120.0]).0.scale, Scale::Lookback(120));
    }

    #[test]
    fn a_delta_bubble_is_a_pie_of_its_sides_with_the_bigger_side_s_outline() {
        let bubbles = [Bubble { bar: 0, price: 100.0, buy: 30.0, sell: 10.0, radius: 20.0 }];
        let x = |_: usize| Some(50.0);
        let y = |_: f64| 50.0;
        let digit = |s: f32| s * 0.6;
        let v = View { plot: Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 }, x: &x, y: &y, digit: &digit };
        let pal = Palette { buy: Color::hex(0x00ff0a), sell: Color::hex(0x813df6), volume: Color::hex(0x4d99ff), text: Color::hex(0xffffff) };
        let mut f = Frame::default();
        f.begin(100.0, 100.0, 1.0, Color::hex(0));
        let look = Look { fill_alpha: 0.35, outline: 1.0, labels: true, usd: false };
        paint(&mut f, &v, &bubbles, Mode::Delta, &look, &pal, 38.0);
        let has = |c: Color| f.colors.chunks(4).any(|p| p[0] == c.r && p[1] == c.g && p[2] == c.b);
        assert!(has(pal.buy) && has(pal.sell), "both sides are painted");
        assert!(f.vertex_count() > 0);
    }
}
