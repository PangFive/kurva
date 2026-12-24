//! Heatmaps behind the candles, as CoinGlass Legend draws them: the
//! liquidation heatmap (where leveraged positions would be force-closed) and
//! the liquidity heatmap (resting order book size by price over time).
//!
//! Both are one grid: columns in time, rows a price `step` tall, a value a
//! cell. A cell is shaded on a gradient from the palette by its value against
//! the grid's ceiling — a high percentile rather than the single loudest
//! cell, so one wall does not wash out everything else — and cells under the
//! threshold are left out, which is Legend's "dynamic wall" filter.

use crate::book_figures;
use crate::book_sides::{self, BookSide};
use crate::book_tape::{self, Tape};
use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, HeatmapCmd, ImageCmd, Rect};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// The reference's gradients: twelve of one colour, seven of two (bids under
/// the price, asks over it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Palette {
    #[default]
    Aurora,
    Lava,
    Afterglow,
    Classic,
    Cool,
    Flame,
    Grayscale,
    Viridis,
    DeepBlue,
    Ocean,
    Spectrum,
    Ink,
    Heat,
    Emerald,
    Orchid,
    Polar,
    Coral,
    Circuit,
    HighContrast,
}

/// Stops at positions (percent): the first three gradients.
const AURORA: [(u32, f32); 8] = [(0x121212, 0.0), (0x1f1037, 40.0), (0x453781, 50.0), (0x2d6583, 60.0), (0x4b9980, 70.0), (0x88cd66, 80.0), (0xe7f052, 90.0), (0xffff00, 100.0)];
const LAVA: [(u32, f32); 12] = [(0x121212, 0.0), (0x190831, 50.0), (0x2f1055, 55.0), (0x4c1a69, 60.0), (0x772d6d, 65.0), (0x9f3e71, 70.0), (0xbd4e71, 75.0), (0xce5b6c, 80.0), (0xe16968, 85.0), (0xea927f, 90.0), (0xf1c4a0, 95.0), (0xfaf1be, 100.0)];
const AFTERGLOW: [(u32, f32); 10] = [(0x2f1055, 10.0), (0x4c1a69, 20.0), (0x772d6d, 30.0), (0x9f3e71, 40.0), (0xbd4e71, 50.0), (0xce5b6c, 55.0), (0xe16968, 60.0), (0xea927f, 65.0), (0xf1c4a0, 70.0), (0xfaf1be, 100.0)];
/// Where a light background's blend starts along each of those three.
const LIGHT_START: [f32; 3] = [0.5, 0.55, 0.1];
/// Two colours, then on to white, rising out of the background.
const PAIRS: [(u32, u32); 4] = [(0x1f5f3a, 0xb8e04a), (0x17406b, 0x8fd3f4), (0x7a2408, 0xffd24a), (0x34343a, 0xf2f2f5)];
/// Colours at even steps after the background's own.
const VIRIDIS: [u32; 10] = [0x3e1c62, 0x363872, 0x2f5381, 0x297090, 0x24888a, 0x1fa084, 0x3bb66d, 0x6bc94e, 0xafd929, 0xf2e805];
const DEEP_BLUE: [u32; 4] = [0x0000f4, 0x0066f4, 0x15ffea, 0xffb700];
const OCEAN: [u32; 7] = [0x0b1d4d, 0x13348f, 0x1b5fc4, 0x2491de, 0x39c3e6, 0x9df0f5, 0xffffff];
const SPECTRUM: [u32; 8] = [0x1b3a99, 0x1e7fd4, 0x17b1a4, 0x3dc24c, 0xd2e01c, 0xffb000, 0xff6a00, 0xe5322d];
const INK: [u32; 5] = [0x2a2e36, 0x5a606b, 0x9aa1ab, 0xd7dce3, 0xffffff];
/// The two-colour gradients: the bids' colour and the asks'.
const DUALS: [(u32, u32); 7] = [(0x4aa3df, 0xf08a3c), (0x22b07d, 0xe5484d), (0x8b7ff0, 0xe254a8), (0x3b7cf6, 0xf7d31b), (0x2ec4b6, 0xff6b9d), (0x5d5fe0, 0xa6e22e), (0x39ff14, 0xff2bd6)];
/// The background the reference builds its gradients over when none is given.
const BACKDROP: Color = Color { r: 0x12, g: 0x12, b: 0x12, a: 0xff };
/// Entries in a gradient's table.
const ENTRIES: usize = 100;

fn rgb(hex: u32) -> [f32; 3] {
    [((hex >> 16) & 0xff) as f32, ((hex >> 8) & 0xff) as f32, (hex & 0xff) as f32]
}

fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k]
}

/// Two colours across the first half, on to white across the second; and how
/// strongly it shows over the background there.
fn pair_at(c1: [f32; 3], c2: [f32; 3], t: f32) -> ([f32; 3], f32) {
    let c = if t < 0.5 { mix(c1, c2, 2.0 * t) } else { mix(c2, [255.0; 3], (t - 0.5) * 2.0) };
    (c, (24.0 + 231.0 * t * t) / 255.0)
}

/// Evenly between `first` and each of `rest` in turn.
fn list_at(first: [f32; 3], rest: &[u32], t: f32) -> [f32; 3] {
    let all: Vec<[f32; 3]> = std::iter::once(first).chain(rest.iter().map(|c| rgb(*c))).collect();
    let at = t.clamp(0.0, 1.0) * (all.len() - 1) as f32;
    let i = (at.floor() as usize).min(all.len() - 2);
    mix(all[i], all[i + 1], at - i as f32)
}

/// A light background's blend: the gradient read from its far end, rising out of the background.
fn over_light(back: [f32; 3], read: &dyn Fn(f32) -> [f32; 3], t: f32) -> [f32; 3] {
    mix(back, read(1.0 - t), 0.18 + 0.82 * (1.6 * t).min(1.0))
}

fn is_light(c: Color) -> bool {
    (0.2126 * f32::from(c.r) + 0.7152 * f32::from(c.g) + 0.0722 * f32::from(c.b)) / 255.0 > 0.5
}

impl Palette {
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::Lava,
            2 => Self::Afterglow,
            3 => Self::Classic,
            4 => Self::Cool,
            5 => Self::Flame,
            6 => Self::Grayscale,
            7 => Self::Viridis,
            8 => Self::DeepBlue,
            9 => Self::Ocean,
            10 => Self::Spectrum,
            11 => Self::Ink,
            12 => Self::Heat,
            13 => Self::Emerald,
            14 => Self::Orchid,
            15 => Self::Polar,
            16 => Self::Coral,
            17 => Self::Circuit,
            18 => Self::HighContrast,
            _ => Self::Aurora,
        }
    }

    pub fn is_dual(self) -> bool {
        self.dual().is_some()
    }

    fn dual(self) -> Option<(u32, u32)> {
        let i = match self {
            Self::Heat => 0,
            Self::Emerald => 1,
            Self::Orchid => 2,
            Self::Polar => 3,
            Self::Coral => 4,
            Self::Circuit => 5,
            Self::HighContrast => 6,
            _ => return None,
        };
        Some(DUALS[i])
    }

    /// The gradient as the reference tables it over `back`: a hundred entries,
    /// the asks' where `ask` for a two-colour one.
    pub fn table(self, back: Color, ask: bool) -> Vec<[u8; 3]> {
        let b = [f32::from(back.r), f32::from(back.g), f32::from(back.b)];
        let light = is_light(back);
        let entry = |c: [f32; 3]| [c[0].round().clamp(0.0, 255.0) as u8, c[1].round().clamp(0.0, 255.0) as u8, c[2].round().clamp(0.0, 255.0) as u8];
        let at = |k: usize| k as f32 / (ENTRIES - 1) as f32;
        let stops: Option<(&[(u32, f32)], f32)> = match self {
            Self::Aurora => Some((&AURORA, LIGHT_START[0])),
            Self::Lava => Some((&LAVA, LIGHT_START[1])),
            Self::Afterglow => Some((&AFTERGLOW, LIGHT_START[2])),
            _ => None,
        };
        if let Some((stops, start)) = stops {
            // From the first stop's position to the last's, each entry's channels whole.
            let (from, to) = (stops[0].1, stops[stops.len() - 1].1);
            let plain: Vec<[f32; 3]> = (0..ENTRIES)
                .map(|k| {
                    let pos = from + at(k) * (to - from);
                    let mut s = 0;
                    while s < stops.len() - 2 && pos > stops[s + 1].1 {
                        s += 1;
                    }
                    let (lo, hi) = (stops[s], stops[s + 1]);
                    let d = if hi.1 == lo.1 { 0.0 } else { (pos - lo.1) / (hi.1 - lo.1) };
                    let c = mix(rgb(lo.0), rgb(hi.0), d);
                    [c[0].round(), c[1].round(), c[2].round()]
                })
                .collect();
            if !light {
                return plain.into_iter().map(entry).collect();
            }
            // In double precision, as the page works it: an index on a half rounds the same way.
            let start = f64::from(start);
            return (0..ENTRIES)
                .map(|k| {
                    let t = k as f64 / (ENTRIES - 1) as f64;
                    let at = (((start + (1.0 - t) * (1.0 - start)) * (ENTRIES - 1) as f64).round() as usize).min(ENTRIES - 1);
                    let c = plain[at];
                    let s = 0.18 + 0.82 * (1.6 * t).min(1.0);
                    let ch = |i: usize| f64::from(b[i]) + (f64::from(c[i]) - f64::from(b[i])) * s;
                    entry([ch(0) as f32, ch(1) as f32, ch(2) as f32])
                })
                .collect();
        }
        let pair = match self {
            Self::Classic => Some(PAIRS[0]),
            Self::Cool => Some(PAIRS[1]),
            Self::Flame => Some(PAIRS[2]),
            Self::Grayscale => Some(PAIRS[3]),
            _ => self.dual().map(|(bid, ask_c)| {
                // A side runs from its colour at 30 % to the colour itself.
                let c = if ask { ask_c } else { bid };
                let dark = rgb(c).map(|v| (0.3 * v).round());
                (((dark[0] as u32) << 16) | ((dark[1] as u32) << 8) | dark[2] as u32, c)
            }),
        };
        if let Some((c1, c2)) = pair {
            let (c1, c2) = (rgb(c1), rgb(c2));
            if light {
                return (0..ENTRIES).map(|k| entry(over_light(b, &|x| pair_at(c1, c2, x).0, at(k)))).collect();
            }
            return (0..ENTRIES)
                .map(|k| {
                    let (c, alpha) = pair_at(c1, c2, at(k));
                    entry(mix(b, c, alpha))
                })
                .collect();
        }
        let list: &[u32] = match self {
            Self::Viridis => &VIRIDIS,
            Self::DeepBlue => &DEEP_BLUE,
            Self::Ocean => &OCEAN,
            Self::Spectrum => &SPECTRUM,
            _ => &INK,
        };
        if light {
            let first = rgb(list[0]);
            return (0..ENTRIES).map(|k| entry(over_light(b, &|x| list_at(first, list, x), at(k)))).collect();
        }
        (0..ENTRIES).map(|k| entry(list_at(b, list, at(k)))).collect()
    }

    /// The colour at `t`, 0 to 1, between the table's entries either side of it.
    pub fn sample(table: &[[u8; 3]], t: f32) -> Color {
        let n = table.len();
        if n == 0 {
            return BACKDROP;
        }
        if n == 1 {
            return Color { r: table[0][0], g: table[0][1], b: table[0][2], a: 255 };
        }
        let a = t.clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (a.floor() as usize).min(n - 2);
        let k = a - i as f32;
        let ch = |c: usize| (f32::from(table[i][c]) + (f32::from(table[i + 1][c]) - f32::from(table[i][c])) * k).round() as u8;
        Color { r: ch(0), g: ch(1), b: ch(2), a: 255 }
    }

    /// The colour at `t` over the reference's default background.
    pub fn shade(self, t: f32) -> Color {
        Self::sample(&self.table(BACKDROP, false), t)
    }
}

/// Columns in time, rows in price, a value a cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    /// Each column's start, oldest first.
    pub times: Vec<i64>,
    /// Each row's foot, lowest first.
    pub prices: Vec<f64>,
    /// How tall a row is, in price.
    pub step: f64,
    /// `(column, row, value)`, sorted by column then row, no two the same.
    pub cells: Vec<(u32, u32, f32)>,
    /// Where each column's cells start in `cells`, and where the last one's end.
    pub col_start: Vec<u32>,
    /// The value shaded fully: the 98th percentile of the cells.
    pub ceiling: f32,
    /// The loudest cell.
    pub max: f32,
}

/// The most rows a grid holds: a coarser step past that.
const MAX_ROWS: usize = 24000;

impl Grid {
    /// From cells already on a grid, `flat` as column, row, value triples.
    pub fn from_cells(times: Vec<i64>, prices: Vec<f64>, step: f64, flat: &[f64]) -> Self {
        let step = if step > 0.0 { step } else { prices.windows(2).map(|w| w[1] - w[0]).find(|g| *g > 0.0).unwrap_or(1.0) };
        let (nx, ny) = (times.len() as f64, prices.len() as f64);
        let cells = flat
            .chunks_exact(3)
            .filter(|c| c[0] >= 0.0 && c[1] >= 0.0 && c[0] < nx && c[1] < ny && c[2].is_finite() && c[2] > 0.0)
            .map(|c| (c[0] as u32, c[1] as u32, c[2] as f32))
            .collect();
        Self::finish(times, prices, step, cells)
    }

    /// From columns of `(price, value)` levels at any prices: put onto rows of
    /// `step`, or of the finest gap between levels where none is given.
    pub fn from_columns(cols: &[(i64, Vec<(f64, f64)>)], step: f64) -> Self {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for (_, levels) in cols {
            for (p, _) in levels {
                if p.is_finite() && *p > 0.0 {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
            }
        }
        if !(lo <= hi) {
            return Self::default();
        }
        let mut step = if step > 0.0 { step } else { finest_gap(cols).unwrap_or(1.0) };
        while ((hi - lo) / step) as usize + 1 > MAX_ROWS {
            step *= 2.0;
        }
        let rows = ((hi - lo) / step).floor() as usize + 1;
        // Rows from the lowest level's own price: each level's cell runs from its
        // price a step up, as the reference draws it, not from a round number under it.
        let base = lo;
        let prices: Vec<f64> = (0..=rows).map(|i| base + i as f64 * step).collect();
        // Oldest first, whatever order they came in: the server sends its newest
        // first, and a column's width is measured to the one after it in time.
        let mut order: Vec<usize> = (0..cols.len()).collect();
        order.sort_by_key(|&i| cols[i].0);
        let mut cells = Vec::with_capacity(cols.iter().map(|c| c.1.len()).sum());
        for (x, &i) in order.iter().enumerate() {
            let start = cells.len();
            for (p, v) in &cols[i].1 {
                if p.is_finite() && v.is_finite() && *v > 0.0 && *p > 0.0 {
                    let y = ((p - base) / step + 1e-9).floor() as u32;
                    cells.push((x as u32, y, *v as f32));
                }
            }
            cells[start..].sort_unstable_by_key(|c| c.1);
        }
        Self::finish(order.iter().map(|&i| cols[i].0).collect(), prices, step, cells)
    }

    fn finish(times: Vec<i64>, prices: Vec<f64>, step: f64, mut cells: Vec<(u32, u32, f32)>) -> Self {
        let key = |c: &(u32, u32, f32)| (u64::from(c.0) << 32) | u64::from(c.1);
        if !cells.windows(2).all(|w| key(&w[0]) <= key(&w[1])) {
            cells.sort_unstable_by_key(key);
        }
        // Two levels on one row add up.
        let mut merged: Vec<(u32, u32, f32)> = Vec::with_capacity(cells.len());
        for c in cells {
            match merged.last_mut() {
                Some(m) if m.0 == c.0 && m.1 == c.1 => m.2 += c.2,
                _ => merged.push(c),
            }
        }
        let max = merged.iter().map(|c| c.2).fold(0.0f32, f32::max);
        let ceiling = percentile(merged.iter().map(|c| c.2).collect(), 0.98).max(f32::MIN_POSITIVE);
        let mut col_start = vec![0u32; times.len() + 1];
        for c in &merged {
            if let Some(n) = col_start.get_mut(c.0 as usize + 1) {
                *n += 1;
            }
        }
        for i in 1..col_start.len() {
            col_start[i] += col_start[i - 1];
        }
        Self { times, prices, step, cells: merged, col_start, ceiling, max }
    }

    /// One column's cells, lowest row first.
    pub fn column(&self, col: usize) -> &[(u32, u32, f32)] {
        match (self.col_start.get(col), self.col_start.get(col + 1)) {
            (Some(&a), Some(&b)) if a <= b && (b as usize) <= self.cells.len() => &self.cells[a as usize..b as usize],
            _ => &[],
        }
    }

    /// One column's cells on rows `from` up to, not including, `to`.
    pub fn column_rows(&self, col: usize, from: usize, to: usize) -> &[(u32, u32, f32)] {
        let cells = self.column(col);
        let a = cells.partition_point(|c| (c.1 as usize) < from);
        let b = a + cells[a..].partition_point(|c| (c.1 as usize) < to);
        &cells[a..b]
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// The value of one cell, zero where none.
    pub fn value(&self, col: usize, row: usize) -> f32 {
        let cells = self.column(col);
        cells.binary_search_by_key(&(row as u32), |c| c.1).map_or(0.0, |i| cells[i].2)
    }

    /// The column holding `time`: the last that starts at or before it.
    pub fn column_of(&self, time: i64) -> Option<usize> {
        let i = self.times.partition_point(|t| *t <= time);
        i.checked_sub(1)
    }

    /// The row holding `price`.
    pub fn row_of(&self, price: f64) -> Option<usize> {
        let first = *self.prices.first()?;
        let r = ((price - first) / self.step).floor();
        (r >= 0.0 && (r as usize) < self.prices.len()).then_some(r as usize)
    }

    /// Bucketed value distribution across `bins` from 0..=max for the sensitivity histogram.
    pub fn histogram(&self, bins: usize) -> Vec<u32> {
        let bins = bins.max(1);
        let mut out = vec![0u32; bins];
        if self.max <= 0.0 {
            return out;
        }
        for &(_, _, v) in &self.cells {
            let idx = ((v / self.max) * (bins as f32 - 1.0)).round().clamp(0.0, (bins - 1) as f32) as usize;
            out[idx] += 1;
        }
        out
    }

    /// Legend's Alt+D card: five columns about `col` and seven rows about
    /// `row`, the highest price first.
    pub fn matrix(&self, col: usize, row: usize) -> Matrix {
        self.matrix_sized(col, row, 2, 3)
    }

    /// Configurable matrix around `(col, row)`, e.g. `(1, 1)` for a 3x3 hover magnifier.
    pub fn matrix_sized(&self, col: usize, row: usize, radius_c: usize, radius_r: usize) -> Matrix {
        let cols: Vec<usize> = (col.saturating_sub(radius_c)..=col + radius_c).filter(|c| *c < self.times.len()).collect();
        let rows: Vec<usize> = (row.saturating_sub(radius_r)..=row + radius_r).rev().filter(|r| *r < self.prices.len()).collect();
        Matrix {
            times: cols.iter().map(|c| self.times[*c]).collect(),
            prices: rows.iter().map(|r| self.prices[*r]).collect(),
            values: rows.iter().map(|r| cols.iter().map(|c| self.value(*c, *r)).collect()).collect(),
            at: (cols.iter().position(|c| *c == col).unwrap_or(0), rows.iter().position(|r| *r == row).unwrap_or(0)),
            step: self.step,
        }
    }
}

/// The right-edge book profile on rows of its own height: row `r` runs from
/// `base + r × step` a step up. Built from the market's live order book, or
/// from the feed's newest column put onto coarser rows, where the reader asks
/// for a price grid other than the feed's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub base: f64,
    pub step: f64,
    pub rows: Vec<f32>,
}

/// The most rows a profile holds: a coarser step past that.
const PROFILE_ROWS: usize = 40_000;

impl Profile {
    /// `(price, value)` levels summed onto rows `step` tall, the rows on whole
    /// multiples of `step` (as the DOM groups ticks), not the lowest level's price.
    pub fn from_levels(levels: &[(f64, f64)], step: f64) -> Self {
        if !(step > 0.0 && step.is_finite()) {
            return Self::default();
        }
        let ok = |p: f64, v: f64| p.is_finite() && p > 0.0 && v.is_finite() && v > 0.0;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &(p, v) in levels {
            if ok(p, v) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        if !(lo <= hi) {
            return Self::default();
        }
        let mut step = step;
        while ((hi - lo) / step) as usize + 2 > PROFILE_ROWS {
            step *= 2.0;
        }
        let base = (lo / step + 1e-9).floor() * step;
        let n = ((hi - base) / step + 1e-9).floor() as usize + 1;
        let mut rows = vec![0.0f32; n];
        for &(p, v) in levels {
            if ok(p, v) {
                let r = (((p - base) / step + 1e-9).floor().max(0.0) as usize).min(n - 1);
                rows[r] += v as f32;
            }
        }
        Self { base, step, rows }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().all(|v| *v <= 0.0)
    }

    /// A row's foot.
    pub fn foot(&self, r: usize) -> f64 {
        self.base + r as f64 * self.step
    }

    /// The row holding `price`.
    pub fn row_of(&self, price: f64) -> Option<usize> {
        let r = ((price - self.base) / self.step + 1e-9).floor();
        (r >= 0.0 && (r as usize) < self.rows.len()).then_some(r as usize)
    }
}

impl Grid {
    /// The latest column starting at or before `time`; none where `time` is older than the grid's first.
    pub fn column_at_or_before(&self, time: i64) -> Option<usize> {
        self.times.partition_point(|t| *t <= time).checked_sub(1)
    }

    /// One column's book put onto rows `step` tall, as the edge profile draws it.
    pub fn profile_at(&self, col: usize, step: f64) -> Profile {
        let levels: Vec<(f64, f64)> = self.column(col).iter().filter_map(|&(_, r, v)| self.prices.get(r as usize).map(|&p| (p, f64::from(v)))).collect();
        Profile::from_levels(&levels, step)
    }
}

/// The marker of a book profile pinned to a past column: a dashed amber rule
/// down the plot at the column's `x` (when it is on the plot) and the pinned
/// time's label at the top of the profile's side.
pub fn paint_pin(f: &mut Frame, plot: Rect, x: Option<f32>, label: &str, font: f32) {
    let amber = Color::hex(0xe8c818);
    if let Some(x) = x.filter(|x| *x >= plot.x && *x <= plot.right()) {
        f.dashed_line(x, plot.y, x, plot.bottom(), 1.0, amber.with_alpha(200), 4.0, 3.0);
    }
    f.text(plot.right() - 8.0, plot.y + font * 0.5 + 6.0, label, amber, Align::Right, Baseline::Middle, font, Some(Color::hex(0x0e1015).with_alpha(210)), Some(plot));
}

/// Which book the right-edge profile reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileSource {
    /// The live book where it reaches far enough either side of the price, else the feed's.
    Auto,
    /// The exchange's own order book, as the page hears it.
    Live,
    /// The heatmap feed's newest column.
    Feed,
}

impl ProfileSource {
    pub fn from_param(v: f64) -> Self {
        match v.round() as i64 {
            1 => Self::Live,
            2 => Self::Feed,
            _ => Self::Auto,
        }
    }
}

/// Ticks a profile row can span, as the DOM groups them.
pub const GRID_TICKS: [u32; 13] = [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10_000];
/// Auto: rows about two basis points tall, as the feed has them for BTC ($10 at $45,000).
const AUTO_GRID_SHARE: f64 = 0.0002;
/// Auto reads the live book where it reaches this share of the price either side; nearer, the feed's.
pub const LIVE_REACH: f64 = 0.03;

/// The ticks a row spans in Auto: the fewest of `GRID_TICKS` reaching two basis points of `price`.
pub fn auto_ticks(tick: f64, price: f64) -> u32 {
    if !(tick > 0.0 && price > 0.0) {
        return 1;
    }
    let want = price * AUTO_GRID_SHARE;
    GRID_TICKS.iter().copied().find(|m| f64::from(*m) * tick >= want * (1.0 - 1e-9)).unwrap_or(GRID_TICKS[GRID_TICKS.len() - 1])
}

/// A step without the float noise of multiplying: twelve significant digits.
fn tidy(x: f64) -> f64 {
    if x > 0.0 && x.is_finite() {
        format!("{x:.11e}").parse().unwrap_or(x)
    } else {
        x
    }
}

/// The profile's row height: `ticks` of `tick` (0 for Auto), and never finer
/// than the book it is read from (`floor`), of which it is a whole number.
pub fn grid_step(tick: f64, ticks: u32, price: f64, floor: f64) -> f64 {
    let ticks = if ticks == 0 { auto_ticks(tick, price) } else { ticks };
    let want = if tick > 0.0 { tick * f64::from(ticks) } else { 0.0 };
    if !(floor > 0.0) {
        return tidy(want);
    }
    if !(want > floor * (1.0 + 1e-9)) {
        return tidy(floor);
    }
    tidy((want / floor - 1e-9).ceil() * floor)
}

/// What the right-edge profile shows: the live book or the feed's, at what row height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProfileChoice {
    pub live: bool,
    pub step: f64,
}

/// Which book the profile reads and how tall its rows are. `reach`: how far the
/// live book runs past `price` on its nearer side, as a share of it (0 with none);
/// `feed_step` the feed's own row height (0 with no feed); `tick` the market's step.
/// The live book asked for and not yet come: the feed's, so something shows.
pub fn choose_profile(source: ProfileSource, reach: f64, has_live: bool, feed_step: f64, tick: f64, ticks: u32, price: f64) -> Option<ProfileChoice> {
    let has_feed = feed_step > 0.0;
    let live = match source {
        ProfileSource::Live => has_live,
        ProfileSource::Feed => !has_feed && has_live,
        ProfileSource::Auto => has_live && (reach >= LIVE_REACH || !has_feed),
    };
    if !live && !has_feed {
        return None;
    }
    let step = if live { grid_step(tick, ticks, price, tick) } else { grid_step(tick, ticks, price, feed_step) };
    (step > 0.0).then_some(ProfileChoice { live, step })
}

/// What the hover card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub times: Vec<i64>,
    pub prices: Vec<f64>,
    /// A row a price, a value a column.
    pub values: Vec<Vec<f32>>,
    /// The hovered cell: its column, its row.
    pub at: (usize, usize),
    pub step: f64,
}

impl Matrix {
    /// As JSON, for the page's card; `pctFromPrice` is each row's price against
    /// `last`, signed, in percent.
    pub fn json(&self, layer: &str, last: f64) -> String {
        let nums = |v: &mut dyn Iterator<Item = String>| v.collect::<Vec<_>>().join(",");
        let times = nums(&mut self.times.iter().map(|t| t.to_string()));
        let prices = nums(&mut self.prices.iter().map(|p| muara_core::format::plain(*p)));
        let rows = nums(&mut self.values.iter().map(|r| format!("[{}]", nums(&mut r.iter().map(|v| muara_core::format::plain((f64::from(*v) * 100.0).round() / 100.0))))));
        let from = nums(&mut self.prices.iter().map(|p| if last > 0.0 { muara_core::format::plain(((p - last) / last * 1e6).round() / 1e4) } else { "0".to_string() }));
        format!(
            "{{\"layer\":\"{layer}\",\"step\":{},\"times\":[{times}],\"prices\":[{prices}],\"pctFromPrice\":[{from}],\"values\":[{rows}],\"col\":{},\"row\":{}}}",
            muara_core::format::plain(self.step),
            self.at.0,
            self.at.1
        )
    }
}

fn finest_gap(cols: &[(i64, Vec<(f64, f64)>)]) -> Option<f64> {
    let mut best = f64::MAX;
    for (_, levels) in cols.iter().take(8) {
        let mut ps: Vec<f64> = levels.iter().map(|l| l.0).filter(|p| p.is_finite()).collect();
        ps.sort_by(f64::total_cmp);
        for w in ps.windows(2) {
            let g = w[1] - w[0];
            if g > 1e-12 && g < best {
                best = g;
            }
        }
    }
    (best < f64::MAX).then_some(best)
}

fn percentile(mut values: Vec<f32>, q: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let i = ((values.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    *values.select_nth_unstable_by(i, f32::total_cmp).1
}

/// How a layer is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub palette: Palette,
    /// 0 to 1.
    pub opacity: f32,
    /// Cells under this share of the strongest are left out.
    pub threshold: f32,
    /// The share of the strongest cell at which a cell takes the palette's full colour.
    pub upper: f32,
    /// Cells under this amount are left out, whatever the strongest; 0 goes by `threshold`.
    pub threshold_abs: f32,
    /// The amount at which a cell takes the full colour; 0 goes by `upper`.
    pub upper_abs: f32,
    /// The density of every visible column summed by row, against the right edge.
    pub profile: bool,
    /// 0 Both, 1 Heatmap only, 2 Profile/Map only.
    pub show: u8,
    /// 0 Heat, 1 Bands, 2 Blocks, 3 Walls, 4 Levels.
    pub lens: u8,
    /// Highlight the strongest key levels above and below current price.
    pub key_levels: bool,
    /// Normalize intensity against the visible viewport only.
    pub screen_range: bool,
    /// Which of the book's sides the cells show.
    pub book_side: BookSide,
    /// Write each readable cell's resting size in it, as money where `figures_usd`.
    pub figures: bool,
    pub figures_usd: bool,
    /// The summed depth from the price outward, on the edge profile.
    pub depth_curve: bool,
    /// The live book's sampled columns right of the history.
    pub live_tape: bool,
    /// The newest column carried on to the plot's right edge.
    pub extend_right: bool,
    /// Contrast power curve applied to normalized intensity (`t.powf(gamma)`), 1.0 = linear.
    pub gamma: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { palette: Palette::Aurora, opacity: 0.85, threshold: 0.0, upper: 0.2, threshold_abs: 0.0, upper_abs: 0.0, profile: true, show: 0, lens: 0, key_levels: false, screen_range: false, book_side: BookSide::Both, figures: false, figures_usd: true, depth_curve: false, live_tape: true, extend_right: false, gamma: 1.0 }
    }
}

impl Settings {
    /// The floor and the full-colour value, where the strongest cell is `base_max`.
    pub fn range(&self, base_max: f32) -> (f32, f32) {
        let floor = if self.threshold_abs > 0.0 { self.threshold_abs } else { base_max * self.threshold.clamp(0.0, 0.99) };
        let ceiling = if self.upper_abs > 0.0 { self.upper_abs } else { base_max * self.upper.clamp(0.01, 1.0) };
        (floor, ceiling.max(floor + f32::MIN_POSITIVE))
    }
}

/// Optional hover readout for the right-edge cumulative profile.
pub struct ProfileHover<'a> {
    pub pointer: Option<(f32, f32)>,
    pub price: f64,
    pub font: f32,
    pub char_width: f32,
    pub unit: &'a str,
    pub format: &'a dyn Fn(f64) -> String,
}

/// What the chart lends the painter.
pub struct View<'a> {
    pub plot: Rect,
    /// A column's time to x, where the bars reach it.
    pub x_of: &'a dyn Fn(i64) -> Option<f32>,
    pub y: &'a dyn Fn(f64) -> f32,
    /// A bar's width, for a column with no neighbour to measure against.
    pub bar_spacing: f32,
    /// The price and the colours the edge profile takes below it (bids) and
    /// above it (asks); None paints it in the palette.
    pub sides: Option<(f64, Color, Color)>,
    /// The chart's background, which the gradients rise out of.
    pub background: Color,
    /// The close of the bar a column's time falls in: a two-colour gradient
    /// takes its asks' colour from a row whose middle is at or over it.
    pub close_at: Option<&'a dyn Fn(i64) -> Option<f64>>,
    /// A column's own book mid, which tells its sides apart before the close does.
    pub mid_at: Option<&'a dyn Fn(i64) -> Option<f64>>,
    pub hover: Option<ProfileHover<'a>>,
    /// The edge profile at its own rows, where it is not the grid's newest column (or visible cells) as they are.
    pub profile: Option<&'a Profile>,
}

/// How wide the density profile is, as a share of the plot.
pub const PROFILE_SHARE: f32 = 0.13;

/// Shades a gradient is cut into: past the eight bits a colour has, more is not seen.
const SHADES: usize = 1024;

/// Cached GPU cell-space tile (`RG32F`) and LUT (`256 x 2` RGBA8) so pan within
/// the overscan window and slider/palette/gamma drags avoid CPU rasterization
/// and full-viewport texture uploads.
#[derive(Debug, Default)]
struct GpuCache {
    /// Grid/filter identity of `cells` (independent of pan/zoom within tile and shading).
    tile_key: u64,
    /// `true` when `cells` is an overscan 1:1 grid tile `[tc0..tc1] x [tr0..tr1]`.
    overscan: bool,
    tc0: usize,
    tc1: usize,
    tr0: usize,
    tr1: usize,
    width: u32,
    height: u32,
    cells: Rc<Vec<f32>>,
    data_key: u64,
    /// Cached `visible_max` for `(c0, c_end, r0, r1, data_key)`.
    vis_max_key: u64,
    vis_max: [f32; 2],
    /// Cached `256 x 2` RGBA8 LUT and its key.
    lut_key: u64,
    lut: Rc<Vec<u8>>,
    /// Cached `figures` key when painted on the GPU path.
    figures_key: u64,
}

/// A heatmap as last painted, kept while the data, the view and the settings
/// stay as they were: a pointer moving over the chart redraws the frame, not
/// the picture under it.
#[derive(Debug, Default)]
pub struct Raster {
    key: u64,
    width: u32,
    height: u32,
    pixels: Rc<Vec<u32>>,
    /// Per column of pixels, per row of pixels, the loudest cell there: its value, row and column.
    loudest: Vec<(f32, u32, u32)>,
    /// Whether any cell was painted.
    any: bool,
    /// Each row's density for the edge profile: across the visible columns, or
    /// the newest column alone where the profile splits at the price.
    rows: Vec<f32>,
    /// Which `(generation, n)` `rows` was filled for when `view.sides.is_some()` (newest-column profile).
    rows_key: u64,
    /// The sizes written over the cells.
    figures: Vec<book_figures::Figure>,
    /// The strongest bid and ask cell, and the data and mids they were found in.
    side_max: (u64, [f32; 2]),
    /// What the picture's bid and ask cells were scaled against, and the tape's picture beside it.
    bases: [f32; 2],
    tape: book_tape::Picture,
    gpu: GpuCache,
}

/// The gradients and the scale a cell's colour comes from.
pub(crate) struct Shading {
    bids: Vec<u32>,
    /// Empty where one gradient colours both sides.
    asks: Vec<u32>,
    /// The bids' and the asks' floor, full-colour value and faint-noise cut.
    scales: [(f32, f32, f32); 2],
    lens: u8,
    gamma: f32,
}

impl Shading {
    /// Over `background`, scaled against the strongest bid and ask cell in `bases`;
    /// `dual` where a two-colour palette splits at the price.
    pub(crate) fn new(s: &Settings, background: Color, dual: bool, bases: [f32; 2]) -> Self {
        // The gradients over this background: the palette's own, or for a split
        // palette of one colour the green and red pair's.
        let tones = if s.book_side == BookSide::Split && !s.palette.is_dual() { Palette::Emerald } else { s.palette };
        let two_tone = dual || (s.book_side != BookSide::Both && tones.is_dual());
        let bids_table = tones.table(background, false);
        let asks_table = if two_tone { tones.table(background, true) } else { Vec::new() };
        // The colour runs from the floor to a share of the strongest cell; above it,
        // full colour. And the reference's `scaleFor` cut: faint noise under 1 % of
        // the range is left out where the gradient starts dark.
        let first_stop = bids_table[0];
        let dark_start = f32::from(first_stop[0].max(first_stop[1]).max(first_stop[2])) / 255.0 < 0.15;
        let scales = bases.map(|base| {
            let (floor, ceiling) = s.range(base);
            (floor, ceiling, if dark_start { floor + (ceiling - floor) * 0.01 } else { f32::NEG_INFINITY })
        });
        let alpha = (s.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let gradient = |table: &[[u8; 3]]| -> Vec<u32> {
            (0..=SHADES)
                .map(|i| {
                    let c = Palette::sample(table, i as f32 / SHADES as f32);
                    u32::from_le_bytes([c.r, c.g, c.b, alpha])
                })
                .collect()
        };
        let gamma = if s.gamma.is_finite() { s.gamma.clamp(0.25, 4.0) } else { 1.0 };
        Self { bids: gradient(&bids_table), asks: if two_tone { gradient(&asks_table) } else { Vec::new() }, scales, lens: s.lens, gamma }
    }

    /// The colour of a cell of value `v`, `over` where its row is at or over its
    /// column's split; none where it is not drawn.
    pub(crate) fn word(&self, v: f32, over: bool) -> Option<u32> {
        if v <= 0.0 {
            return None;
        }
        let ask = over && !self.asks.is_empty();
        let (floor, ceiling, cut) = self.scales[usize::from(ask)];
        // Under the scale's low or at its cut: not drawn (the reference's `z < low || z <= floor`).
        if v < floor || v <= cut {
            return None;
        }
        let t = ((v - floor) / (ceiling - floor)).clamp(0.0, 1.0);
        let t = if t > 0.0 && (self.gamma - 1.0).abs() > 1e-4 { t.powf(self.gamma) } else { t };
        let shaded = match self.lens {
            1 => (t * 5.0).floor() / 5.0,
            3 | 4 if t < 0.55 => return None,
            _ => t,
        };
        let shade = (shaded * SHADES as f32).round() as usize;
        Some(if ask { self.asks[shade] } else { self.bids[shade] })
    }

    /// Build a `256 x 2` RGBA8 lookup table (row 0 = bids, row 1 = asks) for the GPU shader.
    pub(crate) fn lut_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256 * 2 * 4);
        for row in 0..2 {
            let grad = if row == 1 && !self.asks.is_empty() { &self.asks } else { &self.bids };
            for i in 0..256 {
                let idx = (i * SHADES + 127) / 255;
                out.extend_from_slice(&grad[idx].to_le_bytes());
            }
        }
        out
    }

    pub(crate) fn is_dual(&self) -> bool {
        !self.asks.is_empty()
    }

    pub(crate) fn gpu_scale(&self, side: usize) -> [f32; 3] {
        let (floor, ceiling, cut) = self.scales[side];
        [floor, ceiling, if cut.is_finite() { cut } else { -1.0 }]
    }
}

/// A column's or a row's span on screen, in whole pixels.
#[derive(Clone, Copy)]
pub(crate) struct Span {
    pub(crate) from: i32,
    pub(crate) to: i32,
}

/// The first of `0..n` for which `past` holds, where it holds for every one after it too.
pub(crate) fn first_where(n: usize, past: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if past(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

pub fn paint(f: &mut Frame, view: &View<'_>, grid: &Grid, s: Settings, raster: &mut Raster, generation: u64) {
    paint_with(f, view, grid, s, raster, generation, None);
}

/// [`paint`] with the live book's tape beside the history, for the layer that has
/// one. With the tape comes the chart's newest bar as `(open, end)`, which tells
/// whether the newest history column is still forming.
pub fn paint_with(f: &mut Frame, view: &View<'_>, grid: &Grid, s: Settings, raster: &mut Raster, generation: u64, tape: Option<(&Tape, (i64, i64))>) {
    if grid.is_empty() || grid.step <= 0.0 || grid.times.is_empty() {
        if let Some((tape, newest)) = tape.filter(|_| s.show != 2) {
            let lent = book_tape::Lent { bases: [0.0; 2], generation, figures: 0, newest };
            book_tape::paint(f, view, grid, &s, lent, tape, &mut raster.tape);
        }
        if s.profile && s.show != 1 {
            if let Some(p) = view.profile.filter(|p| !p.is_empty()) {
                paint_profile(f, view, &s, p.step, &p.rows, &|r| p.foot(r), &|price| p.row_of(price));
            }
        }
        return;
    }
    let plot = view.plot;
    let half = view.bar_spacing / 2.0;
    let n = grid.times.len();
    let x_at = |c: usize| (view.x_of)(grid.times[c]);
    if x_at(0).is_none() {
        return;
    }

    // The columns on screen, found by halving: x rises with time. One more
    // either side, for the width of the edge ones.
    let reach = view.bar_spacing.max(1.0) * 1.5;
    let c0 = first_where(n, |c| x_at(c).is_some_and(|x| x + reach >= plot.x));
    let c1 = first_where(n, |c| x_at(c).is_some_and(|x| x - reach > plot.right()));
    let (c0, c_end) = (c0.saturating_sub(1), (c1 + 1).min(n));

    // Snap columns to whole pixels and fold the ones that share a pixel into one
    // (the reference's `edgeX`), as before, for the columns in reach only.
    let mut x_spans: Vec<Span> = Vec::new();
    let mut col_span: Vec<usize> = Vec::with_capacity(c_end.saturating_sub(c0));
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for c in c0..c_end {
        let x0 = x_at(c).map_or(i32::MIN, |x| (x - half).round() as i32);
        x0.hash(&mut hash);
        match x_spans.last() {
            Some(last) if x0 <= last.from => {}
            _ => x_spans.push(Span { from: x0, to: x0 + 1 }),
        }
        col_span.push(x_spans.len() - 1);
    }
    for i in 0..x_spans.len() {
        let next = match x_spans.get(i + 1) {
            Some(next) => next.from,
            None if c_end < n => x_at(c_end).map_or(x_spans[i].from + 1, |x| (x - half).round() as i32),
            None => (x_spans[i].from as f32 + view.bar_spacing).round() as i32,
        };
        x_spans[i].to = next.max(x_spans[i].from + 1);
    }

    // The rows on screen, by halving too: prices rise, y falls. Snapped and
    // folded the same way (`edgeY`).
    let top_of = |r: usize| (view.y)(grid.prices[r] + grid.step).round() as i32;
    let foot_of = |r: usize| (view.y)(grid.prices[r]).round() as i32;
    let rows = grid.prices.len();
    let r0 = first_where(rows, |r| top_of(r) as f32 <= plot.bottom());
    let r1 = r0 + first_where(rows - r0, |k| (foot_of(r0 + k) as f32) < plot.y);
    let mut y_spans: Vec<Span> = Vec::new();
    let mut row_span: Vec<usize> = Vec::with_capacity(r1 - r0);
    for r in r0..r1 {
        let (top, foot) = (top_of(r), foot_of(r));
        (top, foot).hash(&mut hash);
        match y_spans.last() {
            Some(last) if top >= last.from => {}
            _ => y_spans.push(Span { from: top, to: foot.max(top + 1) }),
        }
        row_span.push(y_spans.len() - 1);
    }
    for i in 1..y_spans.len() {
        y_spans[i].to = y_spans[i - 1].from.max(y_spans[i].from + 1);
    }

    // Everything the picture depends on; the same key, the same picture.
    let dual = s.palette.is_dual() && view.sides.is_some();
    (generation, n, grid.prices.len(), c0, c_end, r0, r1).hash(&mut hash);
    (view.bar_spacing.to_bits(), plot.x.to_bits(), plot.y.to_bits(), plot.w.to_bits(), plot.h.to_bits()).hash(&mut hash);
    (s.palette as u8, s.opacity.to_bits(), s.threshold.to_bits(), s.upper.to_bits(), s.gamma.to_bits(), s.show, s.lens, s.screen_range, s.profile).hash(&mut hash);
    (s.threshold_abs.to_bits(), s.upper_abs.to_bits()).hash(&mut hash);
    (s.book_side as u8, s.figures, s.figures_usd).hash(&mut hash);
    view.sides.is_some().hash(&mut hash);
    (view.background.r, view.background.g, view.background.b).hash(&mut hash);
    if dual {
        for c in c0..c_end {
            view.close_at.and_then(|at| at(grid.times[c])).map(f64::to_bits).hash(&mut hash);
        }
    }
    // Each column's mid, where the sides are told apart; all of the grid's where
    // each side is scaled against its own strongest cell anywhere.
    let sided = s.book_side != BookSide::Both;
    let split = s.book_side == BookSide::Split;
    let mid_of = |c: usize| book_sides::reference(view.mid_at, view.close_at, grid.times[c]);
    let mids: Vec<f64> = if sided { (c0..c_end).map(mid_of).collect() } else { Vec::new() };
    let all_mids: Vec<f64> = if split && !s.screen_range { (0..n).map(mid_of).collect() } else { Vec::new() };
    let mut mids_hash = std::collections::hash_map::DefaultHasher::new();
    generation.hash(&mut mids_hash);
    for m in &all_mids {
        m.to_bits().hash(&mut mids_hash);
    }
    let mids_key = mids_hash.finish();
    mids_key.hash(&mut hash);
    for m in &mids {
        m.to_bits().hash(&mut hash);
    }
    // Where the tape takes over the newest column, still forming.
    let cut = tape.filter(|_| s.show != 2).and_then(|(tape, newest)| book_tape::split(view.x_of, view.bar_spacing, grid, &s, tape, newest)).map(|split| split.x);
    cut.hash(&mut hash);
    // Keep GPU and CPU raster cache keys distinct so offscreen CPU screenshots
    // (`draw_into`, which flips `gpu_heatmaps` to false) never reuse a GPU frame's
    // key whose CPU `raster.pixels` buffer was left empty.
    f.gpu_heatmaps.hash(&mut hash);
    let key = hash.finish();
    let shown = |span: Span| span.to as f32 >= plot.x && span.from as f32 <= plot.right();

    if f.gpu_heatmaps {
        paint_gpu(
            f,
            view,
            grid,
            &s,
            raster,
            generation,
            c0,
            c_end,
            r0,
            r1,
            &x_spans,
            &col_span,
            &y_spans,
            &row_span,
            dual,
            sided,
            split,
            &mids,
            &all_mids,
            mids_key,
            cut,
            key,
        );
    } else {
        if raster.key != key || raster.rows.len() != grid.prices.len() || (s.show != 2 && raster.pixels.is_empty()) {
            raster.key = key;
            raster.rows.clear();
            raster.rows.resize(grid.prices.len(), 0.0);
            // The profile's rows: the newest column's whole book where it splits at
            // the price, else every visible cell.
            if view.sides.is_some() {
                for &(_, r, v) in grid.column(n - 1) {
                    if let Some(sum) = raster.rows.get_mut(r as usize) {
                        *sum += v;
                    }
                }
            }
            // One walk over the visible cells: each row's density, the loudest value
            // on screen, and per column of pixels the loudest cell of each row of
            // pixels (the reference's depth test: no muddy overdraw where many fold
            // into one). The floor is applied to the loudest after, which leaves
            // what applying it to every cell first would: it keeps all above a line.
            let tall = y_spans.len();
            raster.loudest.clear();
            raster.loudest.resize(x_spans.len() * tall, (0.0, 0, 0));
            let mut visible_max = [0.0f32; 2];
            for c in c0..c_end {
                let span = col_span[c - c0];
                if !shown(x_spans[span]) {
                    continue;
                }
                let slots = &mut raster.loudest[span * tall..(span + 1) * tall];
                for &(_, r, v) in grid.column_rows(c, r0, r1) {
                    if view.sides.is_none() {
                        raster.rows[r as usize] += v;
                    }
                    let mut side = 0;
                    if sided {
                        let ask = book_sides::is_ask(grid.prices[r as usize] + grid.step / 2.0, mids[c - c0]);
                        if !s.book_side.shows(ask) {
                            continue;
                        }
                        side = usize::from(ask == Some(true));
                    }
                    visible_max[side] = visible_max[side].max(v);
                    let slot = &mut slots[row_span[r as usize - r0]];
                    if v > slot.0 {
                        *slot = (v, r, c as u32);
                    }
                }
            }
            // What each side is scaled against: one strongest cell, or its own when split.
            let bases = if split && !s.screen_range {
                if raster.side_max.0 != mids_key {
                    raster.side_max = (mids_key, book_sides::side_max(grid, &all_mids));
                }
                raster.side_max.1
            } else if split {
                visible_max
            } else {
                let seen = visible_max[0].max(visible_max[1]);
                [if s.screen_range && seen > 0.0 { seen } else { grid.max }; 2]
            };
            raster.bases = bases;
            let shading = Shading::new(&s, view.background, dual, bases);

            // Each column's split between the two colours: its mid where the sides are
            // told apart, else its close.
            let closes: Vec<f64> = if dual && !sided { (c0..c_end).map(|c| view.close_at.and_then(|at| at(grid.times[c])).unwrap_or(f64::NAN)).collect() } else { Vec::new() };
            let turns = if sided { &mids } else { &closes };
            // The colour of the cell of value `v` at row `r`, column `c`; none where it is not drawn.
            let word_of = |v: f32, r: u32, c: u32| -> Option<u32> {
                let over = turns.get(c as usize - c0).is_some_and(|turn| grid.prices[r as usize] + grid.step / 2.0 >= *turn);
                shading.word(v, over)
            };

            let (ox, oy) = (plot.x.floor() as i32, plot.y.floor() as i32);
            let (width, height) = (plot.w.ceil().max(1.0) as u32, plot.h.ceil().max(1.0) as u32);
            raster.width = width;
            raster.height = height;
            raster.any = false;
            raster.figures.clear();
            let pixels = Rc::make_mut(&mut raster.pixels);
            pixels.clear();
            if s.show != 2 {
                pixels.resize(width as usize * height as usize, 0);
                let w = width as usize;
                // The columns as drawn: the last ends at the cut. Its cells still count
                // in the profile and the scale above.
                let mut drawn = x_spans.clone();
                if let (Some(cut), Some(last)) = (cut, drawn.last_mut()) {
                    last.to = last.to.min(cut).max(last.from);
                }
                for (span_index, span) in drawn.iter().enumerate() {
                    if !shown(*span) {
                        continue;
                    }
                    let xa = (span.from - ox).clamp(0, width as i32) as usize;
                    let xb = (span.to - ox).clamp(0, width as i32) as usize;
                    if xa >= xb {
                        continue;
                    }
                    for (row_index, &(v, r, c)) in raster.loudest[span_index * tall..(span_index + 1) * tall].iter().enumerate() {
                        let Some(word) = word_of(v, r, c) else { continue };
                        let y = y_spans[row_index];
                        let high = if s.lens == 2 { ((y.to - y.from).max(2) as f32 * 0.85).round().max(1.0) as i32 } else { (y.to - y.from).max(1) };
                        let ya = (y.from - oy).clamp(0, height as i32) as usize;
                        let yb = (y.from + high - oy).clamp(0, height as i32) as usize;
                        for line in ya..yb {
                            pixels[line * w + xa..line * w + xb].fill(word);
                        }
                        raster.any = true;
                    }
                }
                if s.figures && !x_spans.is_empty() {
                    let mut first = vec![usize::MAX; x_spans.len()];
                    for (i, &span) in col_span.iter().enumerate() {
                        first[span] = first[span].min(c0 + i);
                    }
                    let column = (x_spans[x_spans.len() - 1].to - x_spans[0].from) as f32 / col_span.len() as f32;
                    let loudest = &raster.loudest;
                    raster.figures = book_figures::collect(plot, &drawn, &first, &y_spans, column, s.figures_usd, |span, row| {
                        if drawn[span].to <= drawn[span].from {
                            return None;
                        }
                        let (v, r, c) = loudest[span * tall + row];
                        word_of(v, r, c).map(|word| (v, word))
                    });
                }
            }
        }

        if raster.any && s.show != 2 {
            let (ox, oy) = (plot.x.floor(), plot.y.floor());
            f.image(ImageCmd { x: ox, y: oy, w: raster.width as f32, h: raster.height as f32, width: raster.width, height: raster.height, pixels: raster.pixels.clone(), key });
            book_figures::paint(f, &raster.figures, plot);
        }
    }
    if let Some((tape, newest)) = tape.filter(|_| s.show != 2) {
        let lent = book_tape::Lent { bases: raster.bases, generation, figures: raster.figures.len(), newest };
        book_tape::paint(f, view, grid, &s, lent, tape, &mut raster.tape);
    }
    let rows_sum = &raster.rows;
    if s.profile && s.show != 1 {
        match view.profile {
            Some(p) if !p.is_empty() => paint_profile(f, view, &s, p.step, &p.rows, &|r| p.foot(r), &|price| p.row_of(price)),
            _ => paint_profile(f, view, &s, grid.step, rows_sum, &|r| grid.prices[r], &|price| grid.row_of(price)),
        }
    }
    if s.key_levels {
        if let Some((r, _)) = rows_sum.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) {
            let y_mid = ((view.y)(grid.prices[r]) + (view.y)(grid.prices[r] + grid.step)) * 0.5;
            if y_mid >= plot.y && y_mid <= plot.bottom() {
                f.hline(plot.x, plot.right(), y_mid, 1.0, s.palette.shade(1.0).with_alpha(0xd0));
            }
        }
    }
}

/// GPU-shaded heatmap path: builds/reuses a cached `RG32F` cell-space or
/// max-pooled texture and a `256 x 2` RGBA8 palette LUT, emitting `HeatmapCmd`
/// so pan/zoom within overscan tiles and threshold/ceiling/gamma/palette drags
/// execute entirely in WebGL2 with zero full-viewport CPU rasterization.
#[allow(clippy::too_many_arguments)]
fn paint_gpu(
    f: &mut Frame,
    view: &View<'_>,
    grid: &Grid,
    s: &Settings,
    raster: &mut Raster,
    generation: u64,
    c0: usize,
    c_end: usize,
    r0: usize,
    r1: usize,
    x_spans: &[Span],
    col_span: &[usize],
    y_spans: &[Span],
    row_span: &[usize],
    dual: bool,
    sided: bool,
    split: bool,
    mids: &[f64],
    all_mids: &[f64],
    mids_key: u64,
    cut: Option<i32>,
    key: u64,
) {
    let plot = view.plot;
    let n = grid.times.len();
    let rows = grid.prices.len();
    let half = view.bar_spacing / 2.0;
    let x_at = |c: usize| (view.x_of)(grid.times[c]);
    let shown = |span: Span| span.to as f32 >= plot.x && span.from as f32 <= plot.right();
    let want_sides = view.sides.is_some() || sided;
    let turn_of = |c: usize| -> f64 {
        if sided {
            book_sides::reference(view.mid_at, view.close_at, grid.times[c])
        } else if want_sides {
            view.close_at.and_then(|at| at(grid.times[c])).unwrap_or(f64::NAN)
        } else {
            f64::NAN
        }
    };

    // Update profile row sums: newest column for BookHeat (`sides.is_some()`), cached per `(generation, n)`.
    if view.sides.is_some() {
        let mut rh = std::collections::hash_map::DefaultHasher::new();
        (generation, n, rows).hash(&mut rh);
        let rkey = rh.finish();
        if raster.rows_key != rkey || raster.rows.len() != rows {
            raster.rows_key = rkey;
            raster.rows.clear();
            raster.rows.resize(rows, 0.0);
            for &(_, r, v) in grid.column(n - 1) {
                if let Some(sum) = raster.rows.get_mut(r as usize) {
                    *sum += v;
                }
            }
        }
    } else if raster.key != key || raster.rows.len() != rows {
        raster.rows.clear();
        raster.rows.resize(rows, 0.0);
        for c in c0..c_end {
            let span = col_span[c - c0];
            if !shown(x_spans[span]) {
                continue;
            }
            for &(_, r, v) in grid.column_rows(c, r0, r1) {
                raster.rows[r as usize] += v;
            }
        }
    }

    if s.show == 2 || c_end <= c0 || r1 <= r0 {
        raster.key = key;
        raster.figures.clear();
        return;
    }

    let vis_key_of = |data_key: u64| -> u64 {
        let mut vh = std::collections::hash_map::DefaultHasher::new();
        (data_key, c0, c_end, r0, r1).hash(&mut vh);
        vh.finish()
    };

    // Check if the visible window qualifies for the zero-upload overscan 1:1 cell tile:
    // uniform column spacing >= 1 px, uniform contiguous price rows on a linear scale with row height >= 1 px, and <= 2048 texels.
    let overscan_geom = (|| -> Option<(f32, f32, f32)> {
        if c_end - c0 > 2048 || r1 - r0 > 2048 || !(grid.step > 0.0 && grid.step.is_finite()) {
            return None;
        }
        let x_start = x_at(c0)? - half;
        let col_w = if c0 + 1 < n {
            x_at(c0 + 1).map_or(view.bar_spacing, |x| (x - half) - x_start)
        } else {
            view.bar_spacing
        };
        if !(col_w >= 1.0 && col_w.is_finite()) {
            return None;
        }
        for c in c0..c_end {
            let x = x_at(c)? - half;
            if (x - (x_start + (c - c0) as f32 * col_w)).abs() > 0.75 {
                return None;
            }
        }
        let p0 = grid.prices[r0];
        let tol = (grid.step * 1e-3).max(1e-9);
        for r in (r0 + 1)..r1 {
            if (grid.prices[r] - (p0 + (r - r0) as f64 * grid.step)).abs() > tol {
                return None;
            }
        }
        let y_bot = (view.y)(p0);
        let y_top = (view.y)(grid.prices[r1 - 1] + grid.step);
        let row_h = (y_bot - y_top) / (r1 - r0) as f32;
        if !(row_h >= 1.0 && row_h.is_finite()) {
            return None;
        }
        if r1 - r0 >= 3 {
            let y_mid = (view.y)(0.5 * (p0 + grid.prices[r1 - 1] + grid.step));
            if (y_mid - 0.5 * (y_bot + y_top)).abs() > 0.5 {
                return None;
            }
        }
        Some((x_start, col_w, row_h))
    })();

    let quad_x;
    let quad_y;
    let quad_w;
    let quad_h;
    let block_rows;
    let mut visible_max = [0.0f32; 2];
    let mut have_visible_max = false;

    if let Some((x_start, col_w, row_h)) = overscan_geom {
        let hash_tile = |tc0: usize, tc1: usize, tr0: usize, tr1: usize| -> u64 {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ("gpu-overscan", generation, n, rows, want_sides, sided, s.book_side as u8, tc0, tc1, tr0, tr1).hash(&mut h);
            if want_sides {
                for c in tc0..tc1 {
                    turn_of(c).to_bits().hash(&mut h);
                }
            }
            h.finish()
        };

        let cached_ok = raster.gpu.overscan
            && raster.gpu.tc0 <= c0
            && raster.gpu.tc1 >= c_end
            && raster.gpu.tr0 <= r0
            && raster.gpu.tr1 >= r1
            && {
                let tc0 = raster.gpu.tc0;
                let tc1 = raster.gpu.tc1;
                let x_ok = x_at(tc0).is_some_and(|x| ((x - half) - (x_start - (c0 - tc0) as f32 * col_w)).abs() <= 0.75)
                    && x_at(tc1 - 1).is_some_and(|x| ((x - half) - (x_start + (tc1 - 1 - c0) as f32 * col_w)).abs() <= 0.75);
                x_ok && raster.gpu.tile_key == hash_tile(tc0, tc1, raster.gpu.tr0, raster.gpu.tr1)
            };

        if !cached_ok {
            let pad_c = 64usize.min(2048usize.saturating_sub(c_end - c0) / 2);
            let pad_r = 96usize.min(2048usize.saturating_sub(r1 - r0) / 2);
            let mut tc0 = c0.saturating_sub(pad_c);
            while tc0 < c0 {
                if x_at(tc0).is_some_and(|x| ((x - half) - (x_start - (c0 - tc0) as f32 * col_w)).abs() <= 0.75) {
                    break;
                }
                tc0 += 1;
            }
            let mut tc1 = (c_end + pad_c).min(n);
            while tc1 > c_end {
                if x_at(tc1 - 1).is_some_and(|x| ((x - half) - (x_start + (tc1 - 1 - c0) as f32 * col_w)).abs() <= 0.75) {
                    break;
                }
                tc1 -= 1;
            }
            let p0 = grid.prices[r0];
            let p_tol = (grid.step * 1e-3).max(1e-9);
            let mut tr0 = r0;
            let tr0_min = r0.saturating_sub(pad_r);
            while tr0 > tr0_min {
                let prev = tr0 - 1;
                if (grid.prices[prev] - (p0 - (r0 - prev) as f64 * grid.step)).abs() <= p_tol {
                    tr0 = prev;
                } else {
                    break;
                }
            }
            let mut tr1 = r1;
            let tr1_max = (r1 + pad_r).min(rows);
            while tr1 < tr1_max {
                if (grid.prices[tr1] - (p0 + (tr1 - r0) as f64 * grid.step)).abs() <= p_tol {
                    tr1 += 1;
                } else {
                    break;
                }
            }
            let tw = tc1 - tc0;
            let th = tr1 - tr0;
            let tkey = hash_tile(tc0, tc1, tr0, tr1);
            let cells = Rc::make_mut(&mut raster.gpu.cells);
            cells.clear();
            cells.resize(tw * th * 2, 0.0);
            for c in tc0..tc1 {
                let tx = c - tc0;
                let turn = turn_of(c);
                for &(_, r, v) in grid.column_rows(c, tr0, tr1) {
                    let r_idx = r as usize;
                    let mid_p = grid.prices[r_idx] + grid.step / 2.0;
                    let over = if sided {
                        let ask = book_sides::is_ask(mid_p, turn);
                        if !s.book_side.shows(ask) {
                            continue;
                        }
                        ask == Some(true)
                    } else {
                        turn.is_finite() && mid_p >= turn
                    };
                    let ty = (tr1 - 1) - r_idx;
                    let off = (ty * tw + tx) * 2;
                    cells[off] = v;
                    cells[off + 1] = if over { 1.0 } else { 0.0 };
                }
            }
            raster.gpu.overscan = true;
            raster.gpu.tc0 = tc0;
            raster.gpu.tc1 = tc1;
            raster.gpu.tr0 = tr0;
            raster.gpu.tr1 = tr1;
            raster.gpu.width = tw as u32;
            raster.gpu.height = th as u32;
            raster.gpu.tile_key = tkey;
            raster.gpu.data_key = tkey;
            raster.gpu.vis_max_key = 0;
        }

        let (tc0, tc1, tr0, tr1) = (raster.gpu.tc0, raster.gpu.tc1, raster.gpu.tr0, raster.gpu.tr1);
        quad_x = x_start - (c0 - tc0) as f32 * col_w;
        quad_w = (tc1 - tc0) as f32 * col_w;
        quad_y = (view.y)(grid.prices[tr1 - 1] + grid.step);
        quad_h = (view.y)(grid.prices[tr0]) - quad_y;
        block_rows = if s.lens == 2 && row_h >= 3.5 { raster.gpu.height as f32 } else { 0.0 };
    } else {
        // Zoomed-out (max-pooled) or non-uniform/log-scale GPU path.
        let mut ph = std::collections::hash_map::DefaultHasher::new();
        ("gpu-pool", generation, n, rows, c0, c_end, r0, r1, want_sides, sided, s.book_side as u8, s.lens == 2).hash(&mut ph);
        (plot.x.to_bits(), plot.y.to_bits(), plot.w.to_bits(), plot.h.to_bits()).hash(&mut ph);
        for sp in x_spans {
            (sp.from, sp.to).hash(&mut ph);
        }
        for sp in y_spans {
            (sp.from, sp.to).hash(&mut ph);
        }
        if want_sides {
            for c in c0..c_end {
                turn_of(c).to_bits().hash(&mut ph);
            }
        }
        let pool_key = ph.finish();
        let (ox, oy) = (plot.x.floor() as i32, plot.y.floor() as i32);
        let (width, height) = (plot.w.ceil().max(1.0) as u32, plot.h.ceil().max(1.0) as u32);
        if raster.gpu.overscan || raster.gpu.tile_key != pool_key {
            let tall = y_spans.len();
            raster.loudest.clear();
            raster.loudest.resize(x_spans.len() * tall, (0.0, 0, 0));
            for c in c0..c_end {
                let span = col_span[c - c0];
                if !shown(x_spans[span]) {
                    continue;
                }
                let slots = &mut raster.loudest[span * tall..(span + 1) * tall];
                for &(_, r, v) in grid.column_rows(c, r0, r1) {
                    let mut side = 0;
                    if sided {
                        let ask = book_sides::is_ask(grid.prices[r as usize] + grid.step / 2.0, mids[c - c0]);
                        if !s.book_side.shows(ask) {
                            continue;
                        }
                        side = usize::from(ask == Some(true));
                    }
                    visible_max[side] = visible_max[side].max(v);
                    let slot = &mut slots[row_span[r as usize - r0]];
                    if v > slot.0 {
                        *slot = (v, r, c as u32);
                    }
                }
            }
            have_visible_max = true;
            let closes: Vec<f64> = if want_sides && !sided { (c0..c_end).map(|c| view.close_at.and_then(|at| at(grid.times[c])).unwrap_or(f64::NAN)).collect() } else { Vec::new() };
            let turns = if sided { mids } else { &closes };
            let w = width as usize;
            let cells = Rc::make_mut(&mut raster.gpu.cells);
            cells.clear();
            cells.resize(w * height as usize * 2, 0.0);
            for (span_index, span) in x_spans.iter().enumerate() {
                if !shown(*span) {
                    continue;
                }
                let xa = (span.from - ox).clamp(0, width as i32) as usize;
                let xb = (span.to - ox).clamp(0, width as i32) as usize;
                if xa >= xb {
                    continue;
                }
                for (row_index, &(v, r, c)) in raster.loudest[span_index * tall..(span_index + 1) * tall].iter().enumerate() {
                    if v <= 0.0 {
                        continue;
                    }
                    let over = turns.get(c as usize - c0).is_some_and(|turn| grid.prices[r as usize] + grid.step / 2.0 >= *turn);
                    let side_f = if over { 1.0f32 } else { 0.0f32 };
                    let y = y_spans[row_index];
                    let high = if s.lens == 2 { ((y.to - y.from).max(2) as f32 * 0.85).round().max(1.0) as i32 } else { (y.to - y.from).max(1) };
                    let ya = (y.from - oy).clamp(0, height as i32) as usize;
                    let yb = (y.from + high - oy).clamp(0, height as i32) as usize;
                    for line in ya..yb {
                        let base = line * w;
                        for px in xa..xb {
                            let off = (base + px) * 2;
                            cells[off] = v;
                            cells[off + 1] = side_f;
                        }
                    }
                }
            }
            raster.gpu.overscan = false;
            raster.gpu.width = width;
            raster.gpu.height = height;
            raster.gpu.tile_key = pool_key;
            raster.gpu.data_key = pool_key;
            raster.gpu.vis_max_key = vis_key_of(pool_key);
            raster.gpu.vis_max = visible_max;
        }
        quad_x = ox as f32;
        quad_y = oy as f32;
        quad_w = raster.gpu.width as f32;
        quad_h = raster.gpu.height as f32;
        block_rows = 0.0;
    }

    // Compute visible_max only when `screen_range` needs it and it wasn't just calculated.
    if s.screen_range && !have_visible_max {
        let vkey = vis_key_of(raster.gpu.data_key);
        if raster.gpu.vis_max_key != vkey {
            let mut vm = [0.0f32; 2];
            for c in c0..c_end {
                let span = col_span[c - c0];
                if !shown(x_spans[span]) {
                    continue;
                }
                for &(_, r, v) in grid.column_rows(c, r0, r1) {
                    let mut side = 0;
                    if sided {
                        let ask = book_sides::is_ask(grid.prices[r as usize] + grid.step / 2.0, mids[c - c0]);
                        if !s.book_side.shows(ask) {
                            continue;
                        }
                        side = usize::from(ask == Some(true));
                    }
                    vm[side] = vm[side].max(v);
                }
            }
            raster.gpu.vis_max_key = vkey;
            raster.gpu.vis_max = vm;
        }
        visible_max = raster.gpu.vis_max;
    }

    let bases = if split && !s.screen_range {
        if raster.side_max.0 != mids_key {
            raster.side_max = (mids_key, book_sides::side_max(grid, all_mids));
        }
        raster.side_max.1
    } else if split {
        visible_max
    } else {
        let seen = visible_max[0].max(visible_max[1]);
        [if s.screen_range && seen > 0.0 { seen } else { grid.max }; 2]
    };
    raster.bases = bases;

    let shading = Shading::new(s, view.background, dual, bases);
    let mut lh = std::collections::hash_map::DefaultHasher::new();
    (s.palette as u8, s.opacity.to_bits(), s.book_side as u8, dual, view.background.r, view.background.g, view.background.b).hash(&mut lh);
    let lut_key = lh.finish();
    if raster.gpu.lut_key != lut_key || raster.gpu.lut.len() < 256 * 2 * 4 {
        raster.gpu.lut_key = lut_key;
        raster.gpu.lut = Rc::new(shading.lut_rgba());
    }

    let gamma = if s.gamma.is_finite() { s.gamma.clamp(0.25, 4.0) } else { 1.0 };
    let mut clip_right = cut.map_or(1e30f32, |c| c as f32);
    if raster.gpu.overscan && raster.gpu.tc1 == n {
        if let Some(last_x) = x_at(n - 1) {
            let last_right = (last_x - half + view.bar_spacing).round();
            clip_right = clip_right.min(last_right);
        }
    }
    if quad_w > 0.0 && quad_h > 0.0 && raster.gpu.width > 0 && raster.gpu.height > 0 {
        f.heatmap(HeatmapCmd {
            x: quad_x,
            y: quad_y,
            w: quad_w,
            h: quad_h,
            clip_right,
            width: raster.gpu.width,
            height: raster.gpu.height,
            cells: raster.gpu.cells.clone(),
            data_key: raster.gpu.data_key,
            lut: raster.gpu.lut.clone(),
            lut_key: raster.gpu.lut_key,
            bid_scale: shading.gpu_scale(0),
            ask_scale: shading.gpu_scale(1),
            gamma,
            lens: s.lens,
            dual: shading.is_dual(),
            block_rows,
        });
    }

    if s.figures && !x_spans.is_empty() {
        if raster.gpu.figures_key != key {
            raster.gpu.figures_key = key;
            let tall = y_spans.len();
            if raster.gpu.overscan {
                raster.loudest.clear();
                raster.loudest.resize(x_spans.len() * tall, (0.0, 0, 0));
                for c in c0..c_end {
                    let span = col_span[c - c0];
                    if !shown(x_spans[span]) {
                        continue;
                    }
                    let slots = &mut raster.loudest[span * tall..(span + 1) * tall];
                    for &(_, r, v) in grid.column_rows(c, r0, r1) {
                        if sided {
                            let ask = book_sides::is_ask(grid.prices[r as usize] + grid.step / 2.0, mids[c - c0]);
                            if !s.book_side.shows(ask) {
                                continue;
                            }
                        }
                        let slot = &mut slots[row_span[r as usize - r0]];
                        if v > slot.0 {
                            *slot = (v, r, c as u32);
                        }
                    }
                }
            }
            let closes: Vec<f64> = if dual && !sided { (c0..c_end).map(|c| view.close_at.and_then(|at| at(grid.times[c])).unwrap_or(f64::NAN)).collect() } else { Vec::new() };
            let turns = if sided { mids } else { &closes };
            let mut drawn = x_spans.to_vec();
            if let (Some(cut), Some(last)) = (cut, drawn.last_mut()) {
                last.to = last.to.min(cut).max(last.from);
            }
            let mut first = vec![usize::MAX; x_spans.len()];
            for (i, &span) in col_span.iter().enumerate() {
                first[span] = first[span].min(c0 + i);
            }
            let column = (x_spans[x_spans.len() - 1].to - x_spans[0].from) as f32 / col_span.len() as f32;
            let loudest = &raster.loudest;
            raster.figures = book_figures::collect(plot, &drawn, &first, y_spans, column, s.figures_usd, |span, row| {
                if drawn[span].to <= drawn[span].from {
                    return None;
                }
                let (v, r, c) = loudest[span * tall + row];
                let over = turns.get(c as usize - c0).is_some_and(|turn| grid.prices[r as usize] + grid.step / 2.0 >= *turn);
                shading.word(v, over).map(|word| (v, word))
            });
        }
        book_figures::paint(f, &raster.figures, plot);
    } else {
        raster.figures.clear();
        raster.gpu.figures_key = 0;
    }
    raster.key = key;
}

/// The density profile against the right edge: a bar a row, as long as its
/// share of the loudest row, with the hovered row's readout. `foot` gives a
/// row's foot (rising with the row), `row_of` the row holding a price.
fn paint_profile(f: &mut Frame, view: &View<'_>, s: &Settings, step: f64, rows_sum: &[f32], foot_of: &dyn Fn(usize) -> f64, row_of: &dyn Fn(f64) -> Option<usize>) {
    let plot = view.plot;
    let n = rows_sum.len();
    if n == 0 {
        return;
    }
    // The rows on screen, by halving: prices rise, y falls.
    let r0 = first_where(n, |r| (view.y)(foot_of(r) + step) <= plot.bottom());
    let r1 = r0 + first_where(n - r0, |k| (view.y)(foot_of(r0 + k)) < plot.y);
    let vis = r0.saturating_sub(1)..(r1 + 1).min(n);
    let vis_max = rows_sum[vis.clone()].iter().copied().fold(0.0f32, f32::max);
    let loudest = if vis_max > 0.0 { vis_max } else { rows_sum.iter().copied().fold(0.0f32, f32::max) };
    if !(loudest > 0.0) {
        return;
    }
    let room = plot.w * PROFILE_SHARE;
    for r in vis {
        let sum = rows_sum[r];
        if sum <= 0.0 {
            continue;
        }
        let foot = foot_of(r);
        let (top, bottom) = ((view.y)(foot + step), (view.y)(foot));
        if bottom < plot.y || top > plot.bottom() {
            continue;
        }
        let row_h = (bottom - top).max(1.5);
        let share = (sum / loudest).powf(0.68);
        let w = (room * share).max(1.5);
        let left = plot.right() - w;
        let base_color = match view.sides {
            Some((price, bid, ask)) => if foot < price { bid } else { ask },
            None => s.palette.shade(0.35 + 0.65 * share),
        };
        // Translucent mountain fill + crisp 2px cap on the left edge.
        f.rect(left, top, w, row_h, base_color.with_alpha((36.0 + 72.0 * share) as u8));
        f.rect(left, top, w.min(2.0), row_h, base_color.with_alpha((175.0 + 75.0 * share) as u8));
    }
    if let Some(sides) = view.sides.filter(|_| s.depth_curve) {
        let curve = book_sides::Curve { plot, room, y: view.y, rows: rows_sum, step, foot_of, sides };
        book_sides::paint_depth(f, &curve, r0.saturating_sub(1)..(r1 + 1).min(n));
    }
    if let Some(h) = &view.hover {
        if let Some((px, py)) = h.pointer {
            if px >= plot.right() - room - 8.0 && px <= plot.right() && py >= plot.y && py <= plot.bottom() {
                if let Some(hr) = row_of(h.price) {
                    let sum = rows_sum.get(hr).copied().unwrap_or(0.0);
                    if sum > 0.0 {
                        let foot = foot_of(hr);
                        let (top, bottom) = ((view.y)(foot + step), (view.y)(foot));
                        let y_mid = (top + bottom) * 0.5;
                        let share = (sum / loudest).powf(0.68);
                        let w = (room * share).max(18.0);
                        let bar_left = plot.right() - w;
                        let (side_word, hi_color) = match view.sides {
                            Some((price, bid, ask)) => {
                                if foot < price { ("Buy", bid) } else { ("Sell", ask) }
                            }
                            None => ("Liq", s.palette.shade(1.0)),
                        };
                        f.rect(bar_left, y_mid - 1.5, w, 3.0, hi_color.with_alpha(255));
                        let fmt_sum = if sum >= 1e9 {
                            format!("{:.1}B", sum / 1e9)
                        } else if sum >= 1e6 {
                            format!("{:.1}M", sum / 1e6)
                        } else if sum >= 1e3 {
                            format!("{:.1}K", sum / 1e3)
                        } else {
                            format!("{:.0}", sum)
                        };
                        let label = format!("{} · {} {} {}", (h.format)(foot), side_word, fmt_sum, h.unit);
                        f.text(
                            bar_left - 8.0,
                            y_mid,
                            label,
                            Color::hex(0xe8eaef),
                            Align::Right,
                            Baseline::Middle,
                            h.font,
                            Some(Color::hex(0x0e1015).with_alpha(210)),
                            Some(plot),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colour the picture painted at `(x, y)`, CSS pixels from the frame's corner.
    fn pixel(f: &Frame, x: i32, y: i32) -> [u8; 4] {
        let img = f.images.first().expect("a picture");
        let (i, j) = ((x - img.x as i32) as usize, (y - img.y as i32) as usize);
        img.pixels[j * img.width as usize + i].to_le_bytes()
    }

    /// How many pixels of the picture are painted.
    fn painted(f: &Frame) -> usize {
        f.images.first().map_or(0, |img| img.pixels.iter().filter(|p| p.to_le_bytes()[3] > 0).count())
    }

    #[test]
    fn a_column_is_found_at_or_before_a_time_and_read_onto_coarser_rows() {
        let g = Grid::from_columns(&[(1_000, vec![(10.0, 1.0), (15.0, 2.0)]), (2_000, vec![(10.0, 4.0), (15.0, 8.0), (20.0, 16.0)])], 5.0);
        assert_eq!(g.column_at_or_before(999), None);
        assert_eq!(g.column_at_or_before(1_000), Some(0));
        assert_eq!(g.column_at_or_before(1_999), Some(0));
        assert_eq!(g.column_at_or_before(i64::MAX), Some(1));
        let first = g.profile_at(0, 5.0);
        assert_eq!(first.rows.iter().sum::<f32>(), 3.0);
        let second = g.profile_at(1, 10.0);
        assert_eq!(second.step, 10.0);
        assert_eq!(second.rows.iter().sum::<f32>(), 28.0, "the three levels put onto rows twice as tall");
        assert!(g.profile_at(9, 5.0).is_empty(), "no such column");
    }

    #[test]
    fn the_pin_marker_is_a_dashed_rule_and_a_label() {
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, Color::hex(0x000000));
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        paint_pin(&mut f, plot, Some(120.0), "Book at x", 11.0);
        let mut g = Frame::default();
        g.begin(400.0, 300.0, 1.0, Color::hex(0x000000));
        paint_pin(&mut g, plot, Some(900.0), "Book at x", 11.0);
        assert!(f.positions.len() > g.positions.len(), "the rule is drawn only where its x is on the plot");
        assert_eq!(f.texts.len(), 1);
        assert_eq!(g.texts.len(), 1, "the label stays either way");
    }

    #[test]
    fn the_gradients_run_from_their_first_stop_to_their_last() {
        assert_eq!(Palette::Aurora.shade(0.0), Color::hex(0x121212));
        assert_eq!(Palette::Aurora.shade(1.0), Color::hex(0xffff00));
        assert_eq!(Palette::Lava.shade(1.0), Color::hex(0xfaf1be));
        assert_eq!(Palette::Afterglow.shade(0.0), Color::hex(0x2f1055), "its table starts at its first stop, 10 %");
        // A hundred entries across the stops' span, sampled between neighbours: the
        // 50 % stop lies between entries 49 and 50.
        let table = Palette::Aurora.table(Color::hex(0x121212), false);
        assert_eq!(table.len(), 100);
        assert_eq!(table[50], [68, 57, 129], "entry 50 sits at 50.5 %: a twentieth of the way from the 50 % stop to the 60 %");

    }

    #[test]
    fn largest_cell_wins_overlapping_pixel_bucket() {
        // Two columns at the exact same pixel x and two rows at the same pixel y:
        // only one rect is emitted with the strongest cell's colour.
        let g = Grid::from_cells(vec![0, 1], vec![0.0, 0.2], 0.2, &[0.0, 0.0, 100.0, 1.0, 1.0, 10.0]);
        let mut f = Frame::default();
        f.begin(200.0, 200.0, 1.0, Color::hex(0));
        let x = |_t: i64| Some(50.0);
        let y = |_p: f64| 100.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 1.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
        paint(&mut f, &view, &g, Settings { opacity: 1.0, profile: false, ..Settings::default() }, &mut Raster::default(), 1);
        assert_eq!(f.vertex_count(), 0, "the cells are a picture, not triangles");
        assert_eq!(painted(&f), 1, "overlapping cells collapse into one pixel");
        let full = Palette::Aurora.shade(1.0);
        assert_eq!(pixel(&f, 50, 100), [full.r, full.g, full.b, 255], "the strongest cell's colour");
    }

    #[test]
    fn columns_at_any_price_land_on_rows_and_add_up() {
        let cols = vec![(0, vec![(100.0, 1.0), (100.4, 2.0), (101.0, 3.0)]), (60, vec![(102.0, 4.0)])];
        let g = Grid::from_columns(&cols, 1.0);
        assert_eq!(g.prices[0], 100.0);
        assert_eq!(g.value(0, 0), 3.0, "100 and 100.4 share the row from 100");
        assert_eq!(g.value(0, 1), 3.0);
        assert_eq!(g.value(1, 2), 4.0);
        assert_eq!(g.column_of(30), Some(0));
        assert_eq!(g.column_of(60), Some(1));
        assert_eq!(g.column_of(-1), None);
        assert_eq!(g.row_of(101.5), Some(1));
        assert_eq!(g.row_of(0.0), None);
        assert_eq!(g.max, 4.0);
    }

    #[test]
    fn the_card_is_five_columns_by_seven_rows_highest_first() {
        let times: Vec<i64> = (0..10).collect();
        let prices: Vec<f64> = (0..20).map(f64::from).collect();
        let g = Grid::from_cells(times, prices, 1.0, &[5.0, 10.0, 7.0]);
        let m = g.matrix(5, 10);
        assert_eq!((m.times.len(), m.prices.len()), (5, 7));
        assert_eq!(m.prices[0], 13.0);
        assert_eq!(m.values[m.at.1][m.at.0], 7.0);
        assert!(m.json("book", 10.0).contains("\"values\":["));
        let json = m.json("book", 10.0);
        assert!(json.contains("\"pctFromPrice\":[30,20,10,0,-10,-20,-30]"), "one a row, signed, from the last price: {json}");
    }

    #[test]
    fn a_level_s_cell_runs_from_its_own_price_a_step_up() {
        // Levels at 105 and 115 on a step of 10: rows from 105, not from 100 under it.
        let g = Grid::from_columns(&[(0, vec![(105.0, 1.0), (115.0, 2.0)])], 10.0);
        assert_eq!(g.prices[0], 105.0);
        assert_eq!((g.row_of(110.0), g.row_of(116.0), g.row_of(104.0)), (Some(0), Some(1), None));
        assert_eq!(g.value(0, 1), 2.0);
    }

    #[test]
    fn columns_sent_newest_first_are_kept_oldest_first_with_their_cells() {
        let g = Grid::from_columns(&[(3_000, vec![(100.0, 5.0)]), (1_000, vec![(101.0, 1.0)]), (2_000, vec![(102.0, 2.0)])], 1.0);
        assert_eq!(g.times, vec![1_000, 2_000, 3_000]);
        let row = |p: f64| g.row_of(p).expect("a row");
        assert_eq!(g.value(0, row(101.0)), 1.0, "the oldest column holds its own cell");
        assert_eq!(g.value(2, row(100.0)), 5.0, "the newest last");
    }

    #[test]
    fn colour_is_full_at_a_share_of_the_strongest_cell_and_dark_below() {
        // The strongest cell is 100; full colour from 20, a cell of 10 halfway.
        let g = Grid::from_cells(vec![0, 1, 2], vec![0.0, 1.0, 2.0], 1.0, &[0.0, 0.0, 100.0, 1.0, 1.0, 20.0, 2.0, 2.0, 10.0]);
        let mut f = Frame::default();
        f.begin(200.0, 200.0, 1.0, Color::hex(0));
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 180.0 - p as f32 * 50.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
        paint(&mut f, &view, &g, Settings { opacity: 1.0, profile: false, ..Settings::default() }, &mut Raster::default(), 1);
        // Column t is centred at 50 + 20t; row p runs from 180 - 50(p + 1) to 180 - 50p.
        let colour = |t: i32, p: i32| {
            let c = pixel(&f, 50 + 20 * t, 155 - 50 * p);
            [c[0], c[1], c[2]]
        };
        let full = Palette::Aurora.shade(1.0);
        assert_eq!(colour(0, 0), [full.r, full.g, full.b], "100 is past 20: full colour");
        assert_eq!(colour(1, 1), [full.r, full.g, full.b], "20 is the top of the range");
        let half = Palette::Aurora.shade(0.5);
        assert_eq!(colour(2, 2), [half.r, half.g, half.b], "10 is halfway");
    }

    #[test]
    fn cells_under_the_threshold_are_left_out() {
        let g = Grid::from_cells(vec![0, 1], vec![0.0, 1.0], 1.0, &[0.0, 0.0, 100.0, 1.0, 1.0, 1.0]);
        let mut f = Frame::default();
        f.begin(200.0, 200.0, 1.0, Color::hex(0));
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 150.0 - p as f32 * 50.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
        paint(&mut f, &view, &g, Settings { threshold: 0.5, profile: false, ..Settings::default() }, &mut Raster::default(), 1);
        assert_eq!(painted(&f), 20 * 50, "the loud cell alone: one column wide, one row tall");
    }

    #[test]
    fn an_amount_threshold_holds_whatever_the_strongest_cell_is() {
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 180.0 - p as f32 * 50.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
        for strongest in [100.0, 1_000.0, 100_000.0] {
            let g = Grid::from_cells(vec![0, 1, 2], vec![0.0, 1.0, 2.0], 1.0, &[0.0, 0.0, strongest, 1.0, 1.0, 60.0, 2.0, 2.0, 40.0]);
            let mut f = Frame::default();
            f.begin(200.0, 200.0, 1.0, Color::hex(0));
            paint(&mut f, &view, &g, Settings { threshold_abs: 50.0, upper_abs: 90.0, profile: false, ..Settings::default() }, &mut Raster::default(), 1);
            assert_eq!(painted(&f), 2 * 20 * 50, "the strongest and the 60, not the 40, with the strongest at {strongest}");
        }
    }

    #[test]
    fn an_amount_ceiling_is_full_colour_at_that_amount_and_repaints_when_changed() {
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 180.0 - p as f32 * 50.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
        let rgb = |t: f32| {
            let c = Palette::Aurora.shade(t);
            [c.r, c.g, c.b, 255]
        };
        for strongest in [1_000.0, 100_000.0] {
            let g = Grid::from_cells(vec![0, 1, 2], vec![0.0, 1.0, 2.0], 1.0, &[0.0, 0.0, strongest, 1.0, 1.0, 30.0, 2.0, 2.0, 15.0]);
            let mut raster = Raster::default();
            let mut shot = |upper_abs: f32| {
                let mut f = Frame::default();
                f.begin(200.0, 200.0, 1.0, Color::hex(0));
                paint(&mut f, &view, &g, Settings { opacity: 1.0, upper_abs, profile: false, ..Settings::default() }, &mut raster, 1);
                (pixel(&f, 70, 105), pixel(&f, 90, 55))
            };
            assert_eq!(shot(30.0), (rgb(1.0), rgb(0.5)), "30 is the top and 15 halfway, with the strongest at {strongest}");
            assert_eq!(shot(60.0).0, rgb(0.5), "the same raster is painted again for a new amount");
        }
    }

    #[test]
    fn amounts_at_zero_go_by_the_shares() {
        let shares = Settings { threshold: 0.04, upper: 0.38, ..Settings::default() };
        assert_eq!(shares.range(100.0), (100.0 * 0.04, 100.0 * 0.38));
        assert_eq!(Settings::default().range(100.0), (0.0, 100.0 * 0.2));
        // One amount set leaves the other end on its share.
        assert_eq!(Settings { threshold_abs: 7.0, ..shares }.range(100.0), (7.0, 100.0 * 0.38));
        assert_eq!(Settings { upper_abs: 70.0, ..shares }.range(100.0), (100.0 * 0.04, 70.0));
        // An amount floor above the ceiling never leaves the ceiling under it.
        assert_eq!(Settings { threshold_abs: 500.0, ..shares }.range(100.0), (500.0, 500.0));
    }

    #[test]
    fn grid_row_of_and_column_of_return_none_out_of_bounds() {
        let g = Grid::from_cells(vec![100, 200, 300], vec![10.0, 20.0, 30.0], 10.0, &[]);
        assert_eq!(g.column_of(99), None);
        assert_eq!(g.column_of(100), Some(0));
        assert_eq!(g.column_of(250), Some(1));
        assert_eq!(g.column_of(300), Some(2));
        assert_eq!(g.row_of(9.99), None);
        assert_eq!(g.row_of(10.0), Some(0));
        assert_eq!(g.row_of(39.99), Some(2));
        assert_eq!(g.row_of(40.0), None);
    }

    #[test]
    fn profile_bins_live_book_and_auto_chooses_fine_grid_for_altcoins() {
        // SOLUSDT at $60 with $0.01 native tick and 16.7% reach vs CoinGlass 0.20 step:
        // Auto chooses live book at 2 ticks ($0.02), 10x finer than CoinGlass.
        let choice = choose_profile(ProfileSource::Auto, 0.167, true, 0.20, 0.01, 0, 60.0).expect("choice");
        assert!(choice.live);
        assert!((choice.step - 0.02).abs() < 1e-9, "got {}", choice.step);

        // BTCUSDT at $45,000 with $0.10 tick and 0.31% live reach (< 3%):
        // Auto stays on CoinGlass $10 step.
        let btc = choose_profile(ProfileSource::Auto, 0.0031, true, 10.0, 0.10, 0, 45_000.0).expect("btc");
        assert!(!btc.live);
        assert!((btc.step - 10.0).abs() < 1e-9, "got {}", btc.step);

        // Manual 5 ticks ($0.05) on SOL live book bins 59.81..59.84 into 59.80 and 59.85 into 59.85.
        let p = Profile::from_levels(&[(59.81, 100.0), (59.84, 50.0), (59.85, 200.0)], 0.05);
        assert!((p.base - 59.80).abs() < 1e-9);
        assert_eq!(p.rows.len(), 2);
        assert!((p.rows[0] - 150.0).abs() < 1e-3);
        assert!((p.rows[1] - 200.0).abs() < 1e-3);
        assert_eq!(p.row_of(59.83), Some(0));
        assert_eq!(p.row_of(59.86), Some(1));

        // Even with an empty CoinGlass grid, paint renders the live profile bars.
        let mut f = Frame::default();
        f.begin(200.0, 200.0, 1.0, Color::hex(0));
        let x = |_t: i64| None;
        let y = |price: f64| ((60.0 - price) * 1000.0) as f32;
        let view = View {
            plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 },
            x_of: &x,
            y: &y,
            bar_spacing: 4.0,
            sides: Some((59.85, Color::hex(0x00c805), Color::hex(0xef4d01))),
            background: BACKDROP,
            close_at: None, mid_at: None,
            hover: None,
            profile: Some(&p),
        };
        paint(&mut f, &view, &Grid::default(), Settings { profile: true, ..Settings::default() }, &mut Raster::default(), 1);
        assert!(f.vertex_count() > 0, "live profile draws even without CoinGlass grid");
    }

    #[test]
    fn gamma_curves_intensity_and_gpu_reuses_tile_across_slider_changes() {
        let g = Grid::from_cells(vec![0, 1, 2], vec![0.0, 1.0, 2.0], 1.0, &[0.0, 0.0, 100.0, 1.0, 1.0, 20.0, 2.0, 2.0, 10.0]);
        let x = |t: i64| Some(50.0 + t as f32 * 20.0);
        let y = |p: f64| 180.0 - p as f32 * 50.0;
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: 20.0, sides: None, background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };

        // CPU shading with gamma = 2.0: 0.5^2 = 0.25.
        let mut f_cpu = Frame::default();
        f_cpu.begin(200.0, 200.0, 1.0, Color::hex(0));
        paint(&mut f_cpu, &view, &g, Settings { opacity: 1.0, profile: false, gamma: 2.0, ..Settings::default() }, &mut Raster::default(), 1);
        let q = Palette::Aurora.shade(0.25);
        let c = pixel(&f_cpu, 90, 55);
        assert_eq!([c[0], c[1], c[2]], [q.r, q.g, q.b], "gamma=2.0 turns t=0.5 into t=0.25");

        // GPU path emits HeatmapCmd and reuses the same RG32F data_key when threshold/upper/gamma/palette change.
        let mut raster = Raster::default();
        let mut f1 = Frame::default();
        f1.gpu_heatmaps = true;
        f1.begin(200.0, 200.0, 1.0, Color::hex(0));
        paint(&mut f1, &view, &g, Settings { opacity: 1.0, profile: false, gamma: 1.0, ..Settings::default() }, &mut raster, 1);
        assert_eq!(f1.images.len(), 0);
        assert_eq!(f1.heatmaps.len(), 1);
        let key1 = f1.heatmaps[0].data_key;

        let mut f2 = Frame::default();
        f2.gpu_heatmaps = true;
        f2.begin(200.0, 200.0, 1.0, Color::hex(0));
        paint(&mut f2, &view, &g, Settings { opacity: 0.7, threshold: 0.1, upper: 0.5, gamma: 0.6, palette: Palette::Lava, profile: false, ..Settings::default() }, &mut raster, 1);
        assert_eq!(f2.heatmaps.len(), 1);
        assert_eq!(f2.heatmaps[0].data_key, key1, "slider/gamma/palette changes reuse the cached RG32F tile");
        assert_ne!(f2.heatmaps[0].lut_key, f1.heatmaps[0].lut_key, "palette/opacity change refreshes the LUT");
        assert!((f2.heatmaps[0].gamma - 0.6).abs() < 1e-6);
    }

    #[test]
    fn gpu_frame_then_cpu_capture_emits_image() {
        let cols: Vec<(i64, Vec<(f64, f64)>)> = (0..12)
            .map(|c| {
                let t = 1_700_000_000_000 + c * 60_000;
                (t, vec![(99.0, 40.0), (100.0, 90.0), (101.0, 65.0)])
            })
            .collect();
        let grid = Grid::from_columns(&cols, 1.0);
        let plot = Rect { x: 0.0, y: 0.0, w: 240.0, h: 120.0 };
        let times = grid.times.clone();
        let x = |t: i64| {
            let i = times.partition_point(|v| *v < t) as f32;
            Some(10.0 + i * 18.0)
        };
        let y = |p: f64| (120.0 * (102.0 - p) / 4.0) as f32;
        let view = View {
            plot,
            x_of: &x,
            y: &y,
            bar_spacing: 18.0,
            sides: Some((100.0, Color::hex(0x00c805), Color::hex(0xef4d01))),
            background: BACKDROP,
            close_at: None,
            mid_at: None,
            hover: None,
            profile: None,
        };
        let mut raster = Raster::default();

        // 1. Live WebGL2 frame populates raster.key via paint_gpu while leaving CPU raster.pixels empty.
        let mut f_gpu = Frame::default();
        f_gpu.begin(240.0, 120.0, 1.0, Color::hex(0x101116));
        f_gpu.gpu_heatmaps = true;
        paint(&mut f_gpu, &view, &grid, Settings::default(), &mut raster, 42);
        assert!(!f_gpu.heatmaps.is_empty(), "GPU frame should emit HeatmapCmd");
        assert!(f_gpu.images.is_empty(), "GPU frame should not emit CPU ImageCmd");

        // 2. Immediate screenshot frame (`draw_into`) flips gpu_heatmaps=false with identical viewport & grid.
        let mut f_cpu = Frame::default();
        f_cpu.begin(240.0, 120.0, 2.0, Color::hex(0x101116));
        f_cpu.gpu_heatmaps = false;
        paint(&mut f_cpu, &view, &grid, Settings::default(), &mut raster, 42);
        assert!(f_cpu.heatmaps.is_empty(), "CPU capture frame should not emit HeatmapCmd");
        assert!(!f_cpu.images.is_empty(), "CPU capture frame must rasterize and emit ImageCmd");
        assert!(f_cpu.images[0].pixels.iter().any(|&px| (px >> 24) > 0), "CPU capture image must contain visible heatmap pixels");
    }

    /// Every gradient's table over the backgrounds in PALETTE_BACKS, one JSON line each,
    /// for comparing with the reference's own:
    /// `PALETTE_BACKS=#121212,#f5f5f5 cargo test -p muara-render palette_tables -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints tables"]
    fn palette_tables() {
        let Ok(backs) = std::env::var("PALETTE_BACKS") else { return };
        for back in backs.split(',') {
            let bg = Color::parse(back).expect("a colour");
            for i in 0..19 {
                let p = Palette::from_index(i);
                for ask in [false, true].into_iter().filter(|a| !*a || p.is_dual()) {
                    let rows: Vec<String> = p.table(bg, ask).iter().map(|c| format!("[{},{},{}]", c[0], c[1], c[2])).collect();
                    println!("PAL {{\"back\":\"{back}\",\"index\":{i},\"ask\":{ask},\"table\":[{}]}}", rows.join(","));
                }
            }
        }
    }

    /// A book the size the feed sends for BTC on 5m: 900 columns of about 1,600
    /// levels on 6,400 rows of 10, most of them near the price.
    pub(crate) fn feed_sized() -> Vec<(i64, Vec<(f64, f64)>)> {
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..900)
            .map(|c| {
                let mid = 60_000.0 + 1_500.0 * ((c as f64) / 90.0).sin();
                let levels = (0..1_623)
                    .map(|i| {
                        let spread = if i % 10 < 7 { 0.05 } else { 0.5 };
                        let price = ((mid * (1.0 + spread * (2.0 * next() - 1.0))) / 10.0).round() * 10.0;
                        (price, 1e4 * (6.0 * next()).exp())
                    })
                    .collect();
                (1_700_000_000_000 + c as i64 * 300_000, levels)
            })
            .collect()
    }

    /// What the heatmap costs on that book, in the two views a reader lives in.
    /// `cargo test -p muara-render --release heatmap_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "timing, not a check"]
    fn heatmap_cost() {
        use std::time::Instant;
        let cols = feed_sized();
        let at = Instant::now();
        let grid = Grid::from_columns(&cols, 10.0);
        println!("build: {:.1} ms, {} cells, {} rows", at.elapsed().as_secs_f64() * 1e3, grid.cells.len(), grid.prices.len());
        let plot = Rect { x: 0.0, y: 0.0, w: 1100.0, h: 700.0 };
        let times = grid.times.clone();
        for (name, spacing, first, lo, hi) in [("near: 200 columns, 3,000 of price", 5.5_f32, 700usize, 58_500.0, 61_500.0), ("far: 900 columns, 20,000 of price", 1.2, 0, 50_000.0, 70_000.0)] {
            let x = |t: i64| {
                let i = times.partition_point(|v| *v < t) as f32;
                Some(spacing / 2.0 + (i - first as f32) * spacing)
            };
            let y = |p: f64| (700.0 * (hi - p) / (hi - lo)) as f32;
            let view = View { plot, x_of: &x, y: &y, bar_spacing: spacing, sides: Some((60_000.0, Color::hex(0x00c805), Color::hex(0xef4d01))), background: BACKDROP, close_at: None, mid_at: None, hover: None, profile: None };
            let mut f = Frame::default();
            let rounds: u32 = 10;
            let at = Instant::now();
            let mut moving = Raster::default();
            for round in 0..rounds {
                f.begin(1100.0, 700.0, 1.0, Color::hex(0));
                // A new key every round, as while dragging: the picture painted again, its buffers kept.
                paint(&mut f, &view, &grid, Settings::default(), &mut moving, u64::from(round) + 100);
            }
            let fresh = at.elapsed().as_secs_f64() * 1e3 / f64::from(rounds);
            let mut kept = Raster::default();
            paint(&mut f, &view, &grid, Settings::default(), &mut kept, 7);
            let at = Instant::now();
            for _ in 0..rounds {
                f.begin(1100.0, 700.0, 1.0, Color::hex(0));
                paint(&mut f, &view, &grid, Settings::default(), &mut kept, 7);
            }
            let same = at.elapsed().as_secs_f64() * 1e3 / f64::from(rounds);
            println!("{name}: {fresh:.2} ms a frame while it moves, {same:.3} ms while it stays, {} vertices, {} pictures", f.vertex_count(), f.images.len());
        }
        let at = Instant::now();
        let mid = |t: i64| Some(60_000.0 + 1_500.0 * (((t - 1_700_000_000_000) / 300_000) as f64 / 90.0).sin());
        let walls = crate::walls::scan(&grid, &mid, 1.5e6, 0.03, 1.0, 2);
        println!("walls, every column: {:.2} ms, {} walls", at.elapsed().as_secs_f64() * 1e3, walls.len());
        let mut kept = crate::walls::Kept::default();
        let settled = grid.times[grid.times.len() - 1];
        crate::walls::scan_kept(&mut kept, 3, settled, &grid, &mid, 1.5e6, 0.03, 1.0, 2);
        let at = Instant::now();
        let again = crate::walls::scan_kept(&mut kept, 3, settled, &grid, &mid, 1.5e6, 0.03, 1.0, 2);
        println!("walls, the live column only: {:.3} ms, the same walls: {}", at.elapsed().as_secs_f64() * 1e3, again == walls);
    }
}
