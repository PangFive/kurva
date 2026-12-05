//! Options gamma exposure on the price pane: call walls, put walls and the
//! gamma flip as horizontal lines across the plot, each labelled at the right
//! edge, labels kept apart so two walls a few dollars apart both read.
//! Styles as Muara drew them: solid where merged or combined, dotted for
//! Deribit, dashed for Derive; fainter the lower a wall ranks.

use muara_core::gex::{GexKind, GexLevel, MergedGexLine, DEFAULT_CALL_COLOR, DEFAULT_FLIP_COLOR, DEFAULT_PUT_COLOR};

use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, Rect};

pub const CALL: Color = Color::hex(DEFAULT_CALL_COLOR);
pub const PUT: Color = Color::hex(DEFAULT_PUT_COLOR);
pub const FLIP: Color = Color::hex(DEFAULT_FLIP_COLOR);
/// The pill behind a label: Legend's panel matte.
const PILL: Color = Color { r: 0x13, g: 0x13, b: 0x16, a: 0xe6 };

pub fn colour(kind: GexKind) -> Color {
    match kind {
        GexKind::Call => CALL,
        GexKind::Put => PUT,
        GexKind::Flip => FLIP,
    }
}

pub struct View<'a> {
    pub plot: Rect,
    pub y: &'a dyn Fn(f64) -> f32,
    pub font: f32,
    pub format: &'a dyn Fn(f64) -> String,
    pub colors: [Color; 3], // [call, put, flip]
    pub line_width: f32,
}

impl<'a> View<'a> {
    fn color_for(&self, kind: GexKind) -> Color {
        match kind {
            GexKind::Call => self.colors[0],
            GexKind::Put => self.colors[1],
            GexKind::Flip => self.colors[2],
        }
    }
}

/// Where each label sits: at its line, pushed down past the one above it.
pub fn label_rows(ys: &[f32], gap: f32) -> Vec<f32> {
    let mut order: Vec<usize> = (0..ys.len()).collect();
    order.sort_by(|a, b| ys[*a].total_cmp(&ys[*b]));
    let mut out = ys.to_vec();
    let mut last = f32::NEG_INFINITY;
    for i in order {
        let y = ys[i].max(last + gap);
        out[i] = y;
        last = y;
    }
    out
}

pub fn paint(f: &mut Frame, view: &View<'_>, lines: &[MergedGexLine], avoid: &[Rect]) -> Vec<(f64, Color)> {
    let plot = view.plot;
    let shown: Vec<&MergedGexLine> = lines
        .iter()
        .filter(|l| {
            let y = (view.y)(l.price);
            y >= plot.y && y <= plot.bottom()
        })
        .collect();
    let ys: Vec<f32> = shown.iter().map(|l| (view.y)(l.price)).collect();
    let width = view.line_width.clamp(1.0, 4.0);
    let mut tags = Vec::with_capacity(shown.len());
    for (l, &y) in shown.iter().zip(&ys) {
        let base = view.color_for(l.kind);
        let ink = base.with_alpha((l.alpha.clamp(0.2, 1.0) * 255.0) as u8);
        match l.line_style {
            1 => f.dashed_line(plot.x, y, plot.right(), y, width, ink, 1.5, 3.0),
            2 => f.dashed_line(plot.x, y, plot.right(), y, width, ink, 6.0, 4.0),
            _ => f.hline(plot.x, plot.right(), y, width, ink),
        }
        tags.push((l.price, base));
    }
    let rows = label_rows(&ys, view.font + 5.0);
    let half_h = view.font * 0.5 + 3.0;
    for ((l, _), y) in shown.iter().zip(&ys).zip(rows) {
        if y > plot.bottom() || l.label.is_empty() {
            continue;
        }
        let mut right_x = plot.right() - 8.0;
        for r in avoid {
            if y >= r.y - half_h && y <= r.bottom() + half_h {
                right_x = right_x.min(r.x - 6.0);
            }
        }
        if right_x <= plot.x + 24.0 {
            continue;
        }
        let col = view.color_for(l.kind);
        f.text(right_x, y, l.label.clone(), col, Align::Right, Baseline::Middle, view.font, Some(PILL), Some(plot));
    }
    tags
}

/// Parses optional `spot=...|kind,rank,price,source,style;…` into `(spot, raw_levels)`.
pub fn parse_payload(raw: &str) -> (Option<f64>, Vec<(GexLevel, String, u8)>) {
    let (spot, body) = match raw.split_once('|') {
        Some((head, rest)) => {
            let sp = head.strip_prefix("spot=").and_then(muara_core::format::parse_number).filter(|v| v.is_finite() && *v > 0.0);
            (sp, rest)
        }
        None => (None, raw),
    };
    (spot, parse(body))
}

/// `kind,rank,price,source,style;…` as the page sends the walls; unknown pieces are dropped.
pub fn parse(raw: &str) -> Vec<(GexLevel, String, u8)> {
    raw.split(';')
        .filter_map(|item| {
            let mut p = item.split(',');
            let kind = match p.next()?.trim() {
                "call" => GexKind::Call,
                "put" => GexKind::Put,
                "flip" => GexKind::Flip,
                _ => return None,
            };
            let rank = p.next()?.trim().parse::<usize>().ok()?;
            let price = muara_core::format::parse_number(p.next()?.trim())?;
            let source = p.next().unwrap_or("").trim().to_string();
            let style = p.next().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(0);
            (price.is_finite() && price > 0.0).then(|| (GexLevel { kind, rank, price, gex: 0.0 }, source, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_close_together_are_pushed_apart_in_order() {
        assert_eq!(label_rows(&[100.0, 102.0, 50.0], 14.0), vec![100.0, 114.0, 50.0]);
    }

    #[test]
    fn default_colors_match_muara_and_custom_color_and_width_reach_frame() {
        assert_eq!(CALL, Color::hex(0xf97316));
        assert_eq!(FLIP, Color::hex(0x14b8a6));
        assert_eq!(PUT, Color::hex(0x2dd4bf));

        let (spot, items) = parse_payload("spot=60000|call,1,62000,Deribit,1;flip,1,60000,Deribit,1;put,1,58000,Derive,2;nonsense");
        assert_eq!(spot, Some(60000.0));
        assert_eq!(items.len(), 3);
        let merged = muara_core::gex::merge_gex_levels(&items, true, true);
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, Color::hex(0));
        let y = |p: f64| 150.0 - ((p - 60000.0) / 50.0) as f32;
        let fmt = |p: f64| muara_core::format::plain(p);
        let custom_call = Color::hex(0xff00aa);
        let view = View {
            plot: Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 },
            y: &y,
            font: 11.0,
            format: &fmt,
            colors: [custom_call, PUT, FLIP],
            line_width: 3.0,
        };
        let tags = paint(&mut f, &view, &merged, &[]);
        assert_eq!(tags.len(), 3);
        assert_eq!(f.texts.len(), 3);
        assert!(f.texts.iter().any(|t| t.text.contains("FLIP") && !t.text.contains("60000") && t.color == FLIP));
        assert!(f.texts.iter().any(|t| t.text.contains("CW1") && !t.text.contains("62000") && t.color == custom_call));
        assert!(f.colors.chunks_exact(4).any(|c| c[0] == custom_call.r && c[1] == custom_call.g && c[2] == custom_call.b));
        let ys: Vec<f32> = f.positions.chunks_exact(2).map(|p| p[1]).collect();
        let flip_ys: Vec<f32> = ys.into_iter().filter(|&py| (py - 150.0).abs() <= 4.0).collect();
        let min_y = flip_ys.iter().copied().fold(f32::MAX, f32::min);
        let max_y = flip_ys.iter().copied().fold(f32::MIN, f32::max);
        assert!((max_y - min_y - 3.0).abs() < 0.01, "expected 3px flip line height, got {}", max_y - min_y);
    }

    #[test]
    fn labels_step_left_of_overlapping_wall_pills() {
        let (_, items) = parse_payload("spot=60000|put,2,58000,Deribit,1");
        let merged = muara_core::gex::merge_gex_levels(&items, true, true);
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, Color::hex(0));
        let y = |p: f64| 150.0 - ((p - 60000.0) / 50.0) as f32;
        let fmt = |p: f64| muara_core::format::plain(p);
        let view = View {
            plot: Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 },
            y: &y,
            font: 11.0,
            format: &fmt,
            colors: [CALL, PUT, FLIP],
            line_width: 1.0,
        };
        let wall_box = Rect { x: 280.0, y: 181.0, w: 116.0, h: 18.0 };
        paint(&mut f, &view, &merged, &[wall_box]);
        assert_eq!(f.texts.len(), 1);
        assert!((f.texts[0].x - (wall_box.x - 6.0)).abs() < 0.01, "expected GEX label left of wall box, got {}", f.texts[0].x);
    }
}
