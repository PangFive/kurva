//! The order book's two sides on the liquidity heatmap: which cells are bids and
//! which asks, what each side is scaled against, and the summed depth curve on
//! the edge profile.
//!
//! The book never crosses, so a row whose middle is under its column's mid holds
//! bids and one at or over it asks. The mid is the column's own book mid, or the
//! close of its bar where the column has none.

use crate::color::Color;
use crate::heatmap::Grid;
use crate::paint::{Frame, Rect};
use std::ops::Range;

/// Which of the book the heatmap shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BookSide {
    /// Both sides on one scale.
    #[default]
    Both,
    /// Both, each in its own colour and against its own strongest cell.
    Split,
    Bids,
    Asks,
}

impl BookSide {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            1 => Self::Split,
            2 => Self::Bids,
            3 => Self::Asks,
            _ => Self::Both,
        }
    }

    /// Whether a cell of this side is shown. One with no mid to go by (`None`)
    /// has no side, so a one-sided view leaves it out.
    pub fn shows(self, ask: Option<bool>) -> bool {
        match self {
            Self::Both | Self::Split => true,
            Self::Bids => ask == Some(false),
            Self::Asks => ask == Some(true),
        }
    }
}

/// The price that splits the column at `time`: its book's mid, else its bar's
/// close, else NaN.
pub fn reference(mid_at: Option<&dyn Fn(i64) -> Option<f64>>, close_at: Option<&dyn Fn(i64) -> Option<f64>>, time: i64) -> f64 {
    mid_at.and_then(|at| at(time)).or_else(|| close_at.and_then(|at| at(time))).unwrap_or(f64::NAN)
}

/// Whether a row whose middle is at `price` is on the asks' side of `mid`.
pub fn is_ask(price: f64, mid: f64) -> Option<bool> {
    mid.is_finite().then(|| price >= mid)
}

/// The strongest bid cell and the strongest ask cell of the whole grid, `mids`
/// one a column. A column with none counts as bids.
pub fn side_max(grid: &Grid, mids: &[f64]) -> [f32; 2] {
    let mut max = [0.0f32; 2];
    for (col, &mid) in mids.iter().enumerate() {
        for &(_, r, v) in grid.column(col) {
            let price = grid.prices.get(r as usize).map_or(f64::NAN, |p| p + grid.step / 2.0);
            let side = usize::from(is_ask(price, mid) == Some(true));
            max[side] = max[side].max(v);
        }
    }
    max
}

/// The book summed from the price outward: `split` is the first ask row, and only
/// the rows in `vis` are told, bids then asks, each nearest the price first.
pub fn depth(rows: &[f32], split: usize, vis: Range<usize>) -> [Vec<(usize, f64)>; 2] {
    let split = split.min(rows.len());
    let mut out: [Vec<(usize, f64)>; 2] = Default::default();
    let mut sum = 0.0f64;
    for r in (vis.start.min(split)..split).rev() {
        sum += f64::from(rows[r]);
        if r < vis.end {
            out[0].push((r, sum));
        }
    }
    let mut sum = 0.0f64;
    for r in split..vis.end.min(rows.len()) {
        sum += f64::from(rows[r]);
        if r >= vis.start {
            out[1].push((r, sum));
        }
    }
    out
}

/// What the depth curve is drawn from: the profile's rows and where they sit.
pub struct Curve<'a> {
    pub plot: Rect,
    /// How far in from the right edge the deepest point on screen reaches.
    pub room: f32,
    pub y: &'a dyn Fn(f64) -> f32,
    pub rows: &'a [f32],
    pub step: f64,
    /// A row's foot, rising with the row.
    pub foot_of: &'a dyn Fn(usize) -> f64,
    /// The price, and the bids' and asks' colours.
    pub sides: (f64, Color, Color),
}

/// The summed depth on each side of the price, as a line from the right edge.
pub fn paint_depth(f: &mut Frame, c: &Curve<'_>, vis: Range<usize>) {
    let (price, bid, ask) = c.sides;
    let (mut split, mut hi) = (0, c.rows.len());
    while split < hi {
        let mid = (split + hi) / 2;
        if (c.foot_of)(mid) + c.step / 2.0 >= price {
            hi = mid;
        } else {
            split = mid + 1;
        }
    }
    let runs = depth(c.rows, split, vis);
    // Each run only grows, so its last is its most.
    let most = runs.iter().filter_map(|run| run.last()).map(|p| p.1).fold(0.0, f64::max);
    if !(most > 0.0) {
        return;
    }
    let (plot, right) = (c.plot, c.plot.right());
    let start = (c.y)(price);
    for (run, color) in runs.iter().zip([bid, ask]) {
        let points: Vec<(f32, f32)> = std::iter::once((right, start))
            .chain(run.iter().map(|&(r, sum)| (right - c.room * (sum / most) as f32, (c.y)((c.foot_of)(r) + c.step / 2.0))))
            .filter(|p| p.1 >= plot.y && p.1 <= plot.bottom())
            .collect();
        f.polyline(&points, 1.5, color.with_alpha(220));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heatmap::{paint, Palette, Raster, Settings, View};

    const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 0xff };

    /// Rows 0 to 3 from price 100, one column a time.
    fn grid(cells: &[f64]) -> Grid {
        Grid::from_cells(vec![0, 1], vec![100.0, 101.0, 102.0, 103.0], 1.0, cells)
    }

    /// The frame painted with column `t` at x `50 + 20t`, row `p` from y `150 - 30p` up 30.
    fn shot(g: &Grid, s: Settings, mid: &dyn Fn(i64) -> Option<f64>, close: &dyn Fn(i64) -> Option<f64>) -> Frame {
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 180.0 - (p - 100.0) as f32 * 30.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: Color::hex(0x121212), close_at: Some(close), mid_at: Some(mid), hover: None, profile: None };
        let mut f = Frame::default();
        f.begin(200.0, 200.0, 1.0, BLACK);
        paint(&mut f, &view, g, Settings { opacity: 1.0, profile: false, ..s }, &mut Raster::default(), 1);
        f
    }

    fn pixel(f: &Frame, col: i32, row: i32) -> [u8; 4] {
        let img = &f.images[0];
        img.pixels[((165 - 30 * row) * img.width as i32 + 50 + 20 * col) as usize].to_le_bytes()
    }

    fn painted_rows(f: &Frame, col: i32) -> Vec<i32> {
        (0..4).filter(|&r| !f.images.is_empty() && pixel(f, col, r)[3] > 0).collect()
    }

    const FULL: [f64; 12] = [0.0, 0.0, 10.0, 0.0, 1.0, 10.0, 0.0, 2.0, 10.0, 0.0, 3.0, 10.0];

    #[test]
    fn a_one_sided_view_hides_the_rows_across_the_mid() {
        let g = grid(&FULL);
        let mid = |_t: i64| Some(102.0);
        let close = |_t: i64| Some(100.0);
        let rows = |book_side| painted_rows(&shot(&g, Settings { book_side, ..Settings::default() }, &mid, &close), 0);
        assert_eq!(rows(BookSide::Both), vec![0, 1, 2, 3]);
        assert_eq!(rows(BookSide::Bids), vec![0, 1], "the rows over the column's mid are gone");
        assert_eq!(rows(BookSide::Asks), vec![2, 3], "the rows under it are gone");
    }

    #[test]
    fn a_column_with_no_mid_goes_by_its_bar_s_close() {
        let g = grid(&[0.0, 0.0, 10.0, 0.0, 1.0, 10.0, 0.0, 2.0, 10.0, 0.0, 3.0, 10.0, 1.0, 0.0, 10.0, 1.0, 1.0, 10.0, 1.0, 2.0, 10.0, 1.0, 3.0, 10.0]);
        let mid = |t: i64| (t == 0).then_some(103.0);
        let close = |_t: i64| Some(101.0);
        let f = shot(&g, Settings { book_side: BookSide::Bids, ..Settings::default() }, &mid, &close);
        assert_eq!(painted_rows(&f, 0), vec![0, 1, 2]);
        assert_eq!(painted_rows(&f, 1), vec![0]);
    }

    #[test]
    fn split_scales_each_side_against_its_own_strongest_and_colours_it() {
        // Bids of 1 000 and 100 under 102, asks of 10 and 1 over it.
        let g = grid(&[0.0, 0.0, 1_000.0, 0.0, 1.0, 100.0, 0.0, 2.0, 10.0, 0.0, 3.0, 1.0]);
        let mid = |_t: i64| Some(102.0);
        let close = |_t: i64| None;
        assert_eq!(side_max(&g, &[102.0, 102.0]), [1_000.0, 10.0]);
        let f = shot(&g, Settings { book_side: BookSide::Split, upper: 1.0, ..Settings::default() }, &mid, &close);
        let tone = |ask, t| {
            let c = Palette::sample(&Palette::Emerald.table(Color::hex(0x121212), ask), t);
            [c.r, c.g, c.b, 255]
        };
        assert_eq!(pixel(&f, 0, 0), tone(false, 1.0), "the strongest bid is full");
        assert_eq!(pixel(&f, 0, 2), tone(true, 1.0), "and so is the strongest ask, a hundredth its size");
        // The same book on one scale leaves that ask a hundredth of the way up.
        let both = shot(&g, Settings { upper: 1.0, ..Settings::default() }, &mid, &close);
        assert_ne!(pixel(&both, 0, 0), pixel(&both, 0, 2));
    }

    #[test]
    fn a_two_colour_palette_keeps_its_own_colours_by_side() {
        let g = grid(&FULL);
        let mid = |_t: i64| Some(102.0);
        let close = |_t: i64| Some(100.0);
        let f = shot(&g, Settings { book_side: BookSide::Asks, palette: Palette::Heat, ..Settings::default() }, &mid, &close);
        let c = Palette::sample(&Palette::Heat.table(Color::hex(0x121212), true), 1.0);
        assert_eq!(pixel(&f, 0, 3), [c.r, c.g, c.b, 255]);
    }

    #[test]
    fn depth_only_grows_going_away_from_the_price() {
        let rows = [4.0, 0.0, 2.0, 1.0, 3.0, 5.0];
        let [bids, asks] = depth(&rows, 3, 0..6);
        assert_eq!(bids, vec![(2, 2.0), (1, 2.0), (0, 6.0)]);
        assert_eq!(asks, vec![(3, 1.0), (4, 4.0), (5, 9.0)]);
        // With the price off screen the sum still starts at the price.
        let [bids, asks] = depth(&rows, 1, 4..6);
        assert!(bids.is_empty());
        assert_eq!(asks, vec![(4, 6.0), (5, 11.0)]);
    }

    #[test]
    fn the_depth_curve_draws_nothing_when_off() {
        let p = crate::heatmap::Profile { base: 100.0, step: 1.0, rows: vec![3.0, 2.0, 1.0, 4.0] };
        let draw = |depth_curve, sides| {
            let x = |_t: i64| None;
            let y = |p: f64| 180.0 - (p - 100.0) as f32 * 30.0;
            let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 4.0, sides, background: BLACK, close_at: None, mid_at: None, hover: None, profile: Some(&p) };
            let mut f = Frame::default();
            f.begin(200.0, 200.0, 1.0, BLACK);
            paint(&mut f, &view, &Grid::default(), Settings { depth_curve, ..Settings::default() }, &mut Raster::default(), 1);
            f.vertex_count()
        };
        let sides = Some((102.0, Color::hex(0x00c805), Color::hex(0xef4d01)));
        let bars = draw(true, None);
        assert_eq!(draw(false, sides), bars, "the bars alone");
        assert!(draw(true, sides) > bars);
    }
}
