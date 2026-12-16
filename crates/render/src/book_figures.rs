//! Resting sizes written in the liquidity heatmap's cells: only where a cell is
//! big enough to read, neighbouring columns sharing one figure where they are
//! narrow, and no more than [`CAP`] a frame.

use crate::color::Color;
use crate::heatmap::Span;
use crate::paint::{Align, Baseline, Frame, Rect};

const FONT: f32 = 10.0;
/// A character's width at `FONT`, and the air either side of a figure.
const CHAR: f32 = 6.0;
const PAD: f32 = 4.0;
/// A row under this many pixels tall holds no figure.
const MIN_HEIGHT: i32 = 11;
/// The width a figure is given: narrower columns share one.
const MIN_WIDTH: f32 = 40.0;
/// The most figures a frame holds; the largest sizes get them.
pub(crate) const CAP: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Figure {
    x: f32,
    y: f32,
    pub(crate) text: String,
    /// Whether the cell under it is light, so the figure is written dark.
    on_light: bool,
}

/// A size as it is written in a cell, `$` before it where it is money.
fn label(size: f32, usd: bool) -> String {
    let n = crate::footprint::compact(f64::from(size));
    if usd {
        format!("${n}")
    } else {
        n
    }
}

/// How many columns `width` pixels wide share one figure.
fn shared(width: f32) -> usize {
    ((MIN_WIDTH / width.max(0.01) - 0.05).ceil() as usize).max(1)
}

/// The figures for a painted picture. `xs` and `ys` are its columns' and rows'
/// spans in pixels, `first` the first data column of each of `xs`, `width` a data
/// column's width, and `cell` the size and painted colour at `(x span, row span)`,
/// none where nothing was painted.
pub(crate) fn collect(plot: Rect, xs: &[Span], first: &[usize], ys: &[Span], width: f32, usd: bool, cell: impl Fn(usize, usize) -> Option<(f32, u32)>) -> Vec<Figure> {
    let by = shared(width);
    // Size, the pixels it may use, its middle row, and the colour under it.
    let mut found: Vec<(f32, f32, f32, f32, u32)> = Vec::new();
    for (row, y) in ys.iter().enumerate() {
        let mid = (y.from + y.to) as f32 / 2.0;
        if y.to - y.from < MIN_HEIGHT || mid < plot.y || mid > plot.bottom() {
            continue;
        }
        let mut i = 0;
        while i < xs.len() {
            // Grouped by data column, so figures stay with their cells as the chart scrolls.
            let group = first[i] / by;
            let from = i;
            let mut best: Option<(f32, u32)> = None;
            while i < xs.len() && first[i] / by == group {
                if let Some(c) = cell(i, row) {
                    if best.map_or(true, |b| c.0 > b.0) {
                        best = Some(c);
                    }
                }
                i += 1;
            }
            let Some((size, word)) = best else { continue };
            let left = (xs[from].from as f32).max(plot.x);
            let right = (xs[i - 1].to as f32).min(plot.right());
            if right - left >= 2.0 * CHAR + PAD {
                found.push((size, left, right, mid, word));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found
        .into_iter()
        .filter_map(|(size, left, right, y, word)| {
            let text = label(size, usd);
            if text.len() as f32 * CHAR + PAD > right - left {
                return None;
            }
            let [r, g, b, _] = word.to_le_bytes();
            let on_light = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b) > 140.0;
            Some(Figure { x: (left + right) / 2.0, y, text, on_light })
        })
        .take(CAP)
        .collect()
}

pub(crate) fn paint(f: &mut Frame, figures: &[Figure], plot: Rect) {
    for figure in figures {
        let color = if figure.on_light { Color::hex(0x0e1015) } else { Color::hex(0xe8eaef) };
        f.text(figure.x, figure.y, figure.text.clone(), color, Align::Center, Baseline::Middle, FONT, None, Some(plot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heatmap::{paint as paint_map, Grid, Raster, Settings, View};

    /// `cells` painted with columns `width` pixels wide and rows of price 1 `tall` pixels high.
    fn shot(columns: usize, rows: usize, cells: &[f64], width: f32, tall: f32, s: Settings) -> Frame {
        let g = Grid::from_cells((0..columns as i64).collect(), (0..rows).map(|r| r as f64).collect(), 1.0, cells);
        let (w, h) = (800.0, 800.0);
        let x = |t: i64| Some(width / 2.0 + t as f32 * width);
        let y = |p: f64| h - p as f32 * tall;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w, h }, x_of: &x, y: &y, bar_spacing: width, sides: None, background: Color::hex(0x121212), close_at: None, mid_at: None, hover: None, profile: None };
        let mut f = Frame::default();
        f.begin(w, h, 1.0, Color::hex(0));
        paint_map(&mut f, &view, &g, Settings { profile: false, ..s }, &mut Raster::default(), 1);
        f
    }

    fn texts(f: &Frame) -> Vec<&str> {
        f.texts.iter().map(|t| t.text.as_str()).collect()
    }

    fn on() -> Settings {
        Settings { figures: true, figures_usd: false, ..Settings::default() }
    }

    #[test]
    fn a_readable_cell_carries_its_size_and_a_small_one_nothing() {
        let cells = [0.0, 0.0, 1_200_000.0, 1.0, 1.0, 350_000.0];
        assert_eq!(texts(&shot(2, 2, &cells, 60.0, 20.0, on())), vec!["1.2M", "350K"]);
        assert_eq!(texts(&shot(2, 2, &cells, 60.0, 20.0, Settings { figures_usd: true, ..on() })), vec!["$1.2M", "$350K"]);
        assert!(shot(2, 2, &cells, 60.0, 8.0, on()).texts.is_empty(), "rows too short");
        assert!(shot(2, 2, &cells, 60.0, 20.0, Settings { figures: false, ..on() }).texts.is_empty(), "off");
        assert!(shot(2, 2, &cells, 60.0, 20.0, Settings::default()).texts.is_empty(), "off by default");
    }

    #[test]
    fn a_cell_under_the_threshold_gets_no_figure() {
        let cells = [0.0, 0.0, 1_200_000.0, 1.0, 1.0, 350_000.0];
        assert_eq!(texts(&shot(2, 2, &cells, 60.0, 20.0, Settings { threshold: 0.5, ..on() })), vec!["1.2M"]);
    }

    #[test]
    fn narrow_columns_share_one_figure_the_largest_of_theirs() {
        // Eight columns of 10 pixels: four to a figure.
        let cells: Vec<f64> = (0..8).flat_map(|c| [f64::from(c), 0.0, f64::from((c + 1) * 1_000)]).collect();
        assert_eq!(texts(&shot(8, 1, &cells, 10.0, 20.0, on())), vec!["8K", "4K"]);
    }

    #[test]
    fn a_frame_holds_no_more_figures_than_the_cap_and_the_largest_get_them() {
        let cells: Vec<f64> = (0..16).flat_map(|c| (0..40).flat_map(move |r| [f64::from(c), f64::from(r), f64::from(1 + c * 40 + r)])).collect();
        let f = shot(16, 40, &cells, 50.0, 20.0, on());
        assert_eq!(f.texts.len(), CAP);
        assert_eq!(f.texts[0].text, "640");
        assert!(!texts(&f).contains(&"240"), "the 241st largest and under are left out");
    }
}
