//! The live book tape: the chart's own order book sampled every few seconds and
//! drawn as short columns on the liquidity heatmap, right of its last closed
//! history column, so a wall pulled inside a bar is seen leaving. The newest
//! book, from the tape or else the history, can be carried on to the plot's
//! right edge.
//!
//! A column is binned on the history grid's own row step and price origin, so
//! the bands line up; with no history for the market it takes rows about two
//! basis points tall. The tape never paints over a closed history column; the
//! one still forming ends where the tape's first sample inside it begins.

use crate::book_figures;
use crate::book_sides::{self, BookSide};
use crate::heatmap::{first_where, grid_step, Grid, Matrix, Settings, Shading, Span, View};
use crate::paint::{Frame, ImageCmd, Rect};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// A column's span of time: one sample of the book in each.
pub const PERIOD_MS: i64 = 3_000;
/// The most columns held: twenty minutes of them.
pub const CAP: usize = 400;
/// The most rows a column holds: those nearest the book's middle price.
const ROWS_CAP: usize = 2048;
/// The most rows between a picture's lowest and highest cell.
const ROWS_SPAN: i64 = 100_000;

/// What rests on one row, in coins and in money.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Level {
    /// Rows of the tape's step from the column's origin, below it negative.
    row: i64,
    coins: f32,
    usd: f32,
}

#[derive(Clone, Debug)]
struct Column {
    /// The start of its span.
    time: i64,
    /// The price that split bids from asks when it was taken.
    mid: f64,
    origin: f64,
    /// Lowest row first, one a row.
    levels: Vec<Level>,
}

impl Column {
    /// The row, on rows `step` tall from `origin`, holding the middle of this column's `row`.
    fn row_on(&self, row: i64, step: f64, origin: f64) -> i64 {
        ((self.origin + row as f64 * step + step / 2.0 - origin) / step).floor() as i64
    }
}

/// The sampled columns, oldest first, all on one row step.
#[derive(Debug, Default)]
pub struct Tape {
    step: f64,
    /// The newest sample's middle price, which tells one market's book from another's.
    price: f64,
    columns: VecDeque<Column>,
    generation: u64,
}

fn same_step(a: f64, b: f64) -> bool {
    (a - b).abs() <= b.abs() * 1e-9
}

/// Whether two prices can be one market's.
fn near(a: f64, b: f64) -> bool {
    a > b * 0.5 && a < b * 2.0
}

/// Whether the history grid is of a market priced around `price`: a chart moved
/// to another market can hold the last one's until its own comes.
fn fits(grid: &Grid, price: f64) -> bool {
    match (grid.prices.first(), grid.prices.last()) {
        (Some(&lo), Some(&hi)) => !grid.is_empty() && grid.step > 0.0 && price >= lo * 0.5 && price <= hi * 2.0,
        _ => false,
    }
}

fn valid(level: &(f64, f64)) -> bool {
    level.0.is_finite() && level.0 > 0.0 && level.1.is_finite() && level.1 > 0.0
}

/// `(price, coins)` levels summed onto rows, those nearest `price` kept where there are too many.
fn bin(book: &[(f64, f64)], step: f64, origin: f64, price: f64) -> Vec<Level> {
    let mut found: Vec<(i64, f64, f64)> = book.iter().filter(|l| valid(l)).map(|&(p, q)| (((p - origin) / step + 1e-9).floor() as i64, q, p * q)).collect();
    found.sort_unstable_by_key(|l| l.0);
    let mut levels: Vec<Level> = Vec::new();
    for (row, coins, usd) in found {
        match levels.last_mut() {
            Some(l) if l.row == row => {
                l.coins += coins as f32;
                l.usd += usd as f32;
            }
            _ => levels.push(Level { row, coins: coins as f32, usd: usd as f32 }),
        }
    }
    if levels.len() > ROWS_CAP {
        let middle = ((price - origin) / step).floor() as i64;
        let at = levels.partition_point(|l| l.row < middle);
        let from = at.saturating_sub(ROWS_CAP / 2).min(levels.len() - ROWS_CAP);
        levels.truncate(from + ROWS_CAP);
        levels.drain(..from);
    }
    levels
}

impl Tape {
    pub fn len(&self) -> usize {
        self.columns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    /// The row step the columns are on; 0 with none.
    pub fn step(&self) -> f64 {
        self.step
    }

    /// Monotonic counter bumped whenever columns change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Serializes the tape's columns into a compact binary blob for IndexedDB persistence.
    pub fn export_bytes(&self) -> Vec<u8> {
        if self.columns.is_empty() || !(self.step > 0.0 && self.step.is_finite()) {
            return Vec::new();
        }
        let total_levels: usize = self.columns.iter().map(|c| c.levels.len()).sum();
        let mut out = Vec::with_capacity(25 + self.columns.len() * 28 + total_levels * 16);
        out.extend_from_slice(b"MTAP");
        out.push(1);
        out.extend_from_slice(&self.step.to_le_bytes());
        out.extend_from_slice(&self.price.to_le_bytes());
        out.extend_from_slice(&(self.columns.len() as u32).to_le_bytes());
        for col in &self.columns {
            out.extend_from_slice(&col.time.to_le_bytes());
            out.extend_from_slice(&col.mid.to_le_bytes());
            out.extend_from_slice(&col.origin.to_le_bytes());
            out.extend_from_slice(&(col.levels.len() as u32).to_le_bytes());
            for l in &col.levels {
                out.extend_from_slice(&l.row.to_le_bytes());
                out.extend_from_slice(&l.coins.to_le_bytes());
                out.extend_from_slice(&l.usd.to_le_bytes());
            }
        }
        out
    }

    /// Hydrates columns from a previously exported binary blob, merging with any
    /// live columns already sampled. Returns whether the tape changed.
    pub fn import_bytes(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < 25 || &bytes[0..4] != b"MTAP" || bytes[4] != 1 {
            return false;
        }
        let mut pos = 5usize;
        let read_f64 = |pos: &mut usize| -> Option<f64> {
            let s = bytes.get(*pos..*pos + 8)?;
            *pos += 8;
            Some(f64::from_le_bytes(s.try_into().ok()?))
        };
        let read_i64 = |pos: &mut usize| -> Option<i64> {
            let s = bytes.get(*pos..*pos + 8)?;
            *pos += 8;
            Some(i64::from_le_bytes(s.try_into().ok()?))
        };
        let read_u32 = |pos: &mut usize| -> Option<u32> {
            let s = bytes.get(*pos..*pos + 4)?;
            *pos += 4;
            Some(u32::from_le_bytes(s.try_into().ok()?))
        };
        let read_f32 = |pos: &mut usize| -> Option<f32> {
            let s = bytes.get(*pos..*pos + 4)?;
            *pos += 4;
            Some(f32::from_le_bytes(s.try_into().ok()?))
        };
        let (Some(step), Some(price), Some(col_count)) = (read_f64(&mut pos), read_f64(&mut pos), read_u32(&mut pos)) else {
            return false;
        };
        if !(step > 0.0 && step.is_finite() && price > 0.0 && price.is_finite()) || col_count == 0 || col_count as usize > CAP * 2 {
            return false;
        }
        if !self.columns.is_empty() && (!same_step(step, self.step) || !near(price, self.price)) {
            return false;
        }
        let mut incoming: Vec<Column> = Vec::with_capacity((col_count as usize).min(CAP));
        for _ in 0..col_count {
            let (Some(time), Some(mid), Some(origin), Some(level_count)) = (read_i64(&mut pos), read_f64(&mut pos), read_f64(&mut pos), read_u32(&mut pos)) else {
                return false;
            };
            if time <= 0 || !mid.is_finite() || !origin.is_finite() || level_count as usize > ROWS_CAP {
                return false;
            }
            let mut levels = Vec::with_capacity(level_count as usize);
            for _ in 0..level_count {
                let (Some(row), Some(coins), Some(usd)) = (read_i64(&mut pos), read_f32(&mut pos), read_f32(&mut pos)) else {
                    return false;
                };
                if coins.is_finite() && coins > 0.0 && usd.is_finite() && usd > 0.0 {
                    levels.push(Level { row, coins, usd });
                }
            }
            if !levels.is_empty() {
                incoming.push(Column { time, mid, origin, levels });
            }
        }
        if incoming.is_empty() {
            return false;
        }
        // Merge existing live columns (prefer live over stored on identical timestamp).
        let mut merged: Vec<Column> = incoming;
        let before = self.columns.len();
        for existing in self.columns.drain(..) {
            merged.push(existing);
        }
        merged.sort_by_key(|c| c.time);
        let mut dedup: VecDeque<Column> = VecDeque::with_capacity(merged.len().min(CAP));
        for col in merged {
            if let Some(last) = dedup.back_mut() {
                if last.time == col.time {
                    *last = col;
                    continue;
                }
            }
            dedup.push_back(col);
        }
        let newest_time = dedup.back().map_or(0, |c| c.time);
        while dedup.len() > CAP || dedup.front().is_some_and(|c| c.time <= newest_time - CAP as i64 * PERIOD_MS) {
            dedup.pop_front();
        }
        self.step = step;
        if !(self.price > 0.0) {
            self.price = price;
        }
        let changed = dedup.len() != before || before == 0;
        self.columns = dedup;
        if changed {
            self.generation += 1;
        }
        changed
    }

    /// Each column's time, oldest first.
    pub fn times(&self) -> impl Iterator<Item = i64> + '_ {
        self.columns.iter().map(|c| c.time)
    }

    /// Drops every column; whether there was one.
    pub fn clear(&mut self) -> bool {
        let had = !self.columns.is_empty();
        if had {
            self.columns.clear();
            self.generation += 1;
        }
        self.step = 0.0;
        self.price = 0.0;
        had
    }

    /// Takes the book as `(price, coins)` pairs for the span of time `t_ms` is
    /// in, unless that span already has one. `grid` is the history the columns
    /// will lie beside, `tick` the market's price step, `mid` its last price.
    /// Whether a column was added.
    pub fn push(&mut self, t_ms: i64, book: &[(f64, f64)], tick: f64, grid: &Grid, mid: f64) -> bool {
        if t_ms <= 0 {
            return false;
        }
        let time = t_ms.div_euclid(PERIOD_MS) * PERIOD_MS;
        if let Some(last) = self.columns.back().map(|c| c.time) {
            if time <= last {
                if last - time <= PERIOD_MS {
                    return false;
                }
                // The clock was set back: what was sampled before no longer lines up.
                self.clear();
            }
        }
        let mut prices: Vec<f64> = book.iter().filter(|l| valid(l)).map(|l| l.0).collect();
        if prices.is_empty() {
            return false;
        }
        let half = prices.len() / 2;
        let price = *prices.select_nth_unstable_by(half, f64::total_cmp).1;
        if !self.columns.is_empty() && !near(price, self.price) {
            self.clear();
        }
        let (step, origin) = if fits(grid, price) {
            (grid.step, grid.prices[0])
        } else if !self.columns.is_empty() {
            (self.step, 0.0)
        } else {
            (grid_step(tick, 0, price, tick), 0.0)
        };
        if !(step > 0.0 && step.is_finite()) {
            return false;
        }
        if !self.columns.is_empty() && !same_step(step, self.step) {
            self.clear();
        }
        let mid = if mid.is_finite() && near(mid, price) { mid } else { price };
        self.step = step;
        self.price = price;
        self.columns.push_back(Column { time, mid, origin, levels: bin(book, step, origin, price) });
        while self.columns.len() > CAP || self.columns.front().is_some_and(|c| c.time <= time - CAP as i64 * PERIOD_MS) {
            self.columns.pop_front();
        }
        self.generation += 1;
        true
    }
}

/// What a strip of the picture shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Of {
    /// Tape columns from the first up to, not including, the second.
    Book(usize, usize),
    /// The history's last column, carried on.
    History,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Strip {
    from: i32,
    to: i32,
    of: Of,
}

/// The strips on screen and the rows they are drawn on.
struct Scene {
    strips: Vec<Strip>,
    step: f64,
    origin: f64,
    /// Whether the history is drawn under these columns, so its scale is theirs.
    history: bool,
}

/// Where the history column still forming gives way to the tape.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Split {
    /// Where that column's picture ends and the tape's begins.
    pub(crate) x: i32,
    /// The first tape column inside it.
    first: usize,
}

/// The split of the newest history column; none where that column is closed or
/// no sample lies inside it, and the history is drawn whole. `newest` is the
/// chart's newest bar as `(open, end)`: a column stamped in it is forming while
/// the newest sample is short of its end.
pub(crate) fn split(x_of: &dyn Fn(i64) -> Option<f32>, bar_spacing: f32, grid: &Grid, s: &Settings, tape: &Tape, newest: (i64, i64)) -> Option<Split> {
    if !s.live_tape || !fits(grid, tape.price) || !same_step(tape.step, grid.step) {
        return None;
    }
    let (open, end) = newest;
    let t = *grid.times.last()?;
    if t < open || t >= end || tape.columns.back()?.time >= end {
        return None;
    }
    let first = tape.columns.partition_point(|c| c.time + PERIOD_MS <= t);
    let column = tape.columns.get(first)?;
    let half = bar_spacing / 2.0;
    let edge = |t: i64| x_of(t).map(|x| (x - half).round() as i32);
    let x0 = edge(t)?;
    // Several bars to a pixel: the one shared with a closed column stays the history's.
    let shared = grid.times.len().checked_sub(2).and_then(|i| edge(grid.times[i])).is_some_and(|x| x >= x0);
    Some(Split { x: edge(column.time)?.max(x0 + i32::from(shared)), first })
}

/// Where the tape and the carried-on column lie. Pixels are snapped as the history's columns are.
fn scene(plot: Rect, x_of: &dyn Fn(i64) -> Option<f32>, bar_spacing: f32, grid: &Grid, s: &Settings, tape: &Tape, newest: (i64, i64)) -> Option<Scene> {
    let live = s.live_tape && !tape.is_empty();
    let history = !grid.is_empty() && grid.step > 0.0 && !grid.times.is_empty() && (!live || fits(grid, tape.price));
    let last_time = grid.times.last().copied().filter(|_| history);
    // Columns on another step, or older than the history, have nothing to add to it.
    let live = live && (!history || same_step(tape.step, grid.step)) && tape.columns.back().is_some_and(|c| last_time.is_none_or(|t| c.time + PERIOD_MS > t));
    let (step, origin) = if history {
        (grid.step, grid.prices[0])
    } else if live {
        (tape.step, tape.columns.back()?.origin)
    } else {
        return None;
    };
    let half = bar_spacing / 2.0;
    let edge = |t: i64| x_of(t).map(|x| (x - half).round() as i32);
    let (left, right) = (plot.x.floor() as i32, plot.right().ceil() as i32);
    // Where the history's picture ends: nothing here starts before it. That is
    // its last column's end, or where the tape takes over a forming one.
    let split = split(x_of, bar_spacing, grid, s, tape, newest);
    let start = match (split, last_time) {
        (Some(split), _) => split.x.max(left),
        (None, Some(t)) => {
            let x0 = edge(t)?;
            ((x0 as f32 + bar_spacing).round() as i32).max(x0 + 1).max(left)
        }
        (None, None) => left,
    };
    let mut strips: Vec<Strip> = Vec::new();
    if live {
        // Samples before a forming column are closed columns' time, not its.
        for (i, c) in tape.columns.iter().enumerate().skip(split.map_or(0, |s| s.first)) {
            let a = edge(c.time)?;
            let b = edge(c.time + PERIOD_MS)?.max(a + 1);
            if a >= right {
                break;
            }
            let (a, b) = (a.max(start), b.min(right));
            if a >= b {
                continue;
            }
            match strips.last_mut() {
                // Several to a pixel: folded into one, the loudest of each row.
                Some(Strip { from, to, of: Of::Book(_, end) }) if a <= *from => {
                    *end = i + 1;
                    *to = (*to).max(b);
                }
                _ => strips.push(Strip { from: a, to: b, of: Of::Book(i, i + 1) }),
            }
        }
    }
    if s.extend_right {
        if live {
            let newest = tape.len() - 1;
            let from = edge(tape.columns[newest].time)?.max(start);
            if from < right {
                match strips.last_mut() {
                    Some(Strip { to, of: Of::Book(first, end), .. }) if *end == newest + 1 => {
                        if *first == newest {
                            *to = right;
                        } else if *to < right {
                            // Folded with older ones: only the newest is carried on.
                            let from = *to;
                            strips.push(Strip { from, to: right, of: Of::Book(newest, newest + 1) });
                        }
                    }
                    _ => strips.push(Strip { from, to: right, of: Of::Book(newest, newest + 1) }),
                }
            }
        } else if history && start < right {
            strips.push(Strip { from: start, to: right, of: Of::History });
        }
    }
    (!strips.is_empty()).then_some(Scene { strips, step, origin, history })
}

/// Each cell of a strip as `(row, size, the price splitting its column)`.
fn cells(of: Of, scene: &Scene, grid: &Grid, tape: &Tape, usd: bool, history_turn: f64, visit: &mut dyn FnMut(i64, f32, f64)) {
    match of {
        Of::Book(first, end) => {
            for c in tape.columns.range(first..end) {
                for l in &c.levels {
                    visit(c.row_on(l.row, scene.step, scene.origin), if usd { l.usd } else { l.coins }, c.mid);
                }
            }
        }
        Of::History => {
            for &(_, r, v) in grid.column(grid.times.len().saturating_sub(1)) {
                visit(i64::from(r), v, history_turn);
            }
        }
    }
}

/// The tape's picture as last painted.
#[derive(Debug, Default)]
pub(crate) struct Picture {
    key: u64,
    x: f32,
    width: u32,
    height: u32,
    pixels: Rc<Vec<u32>>,
    figures: Vec<book_figures::Figure>,
}

/// What the history lends the tape's painter.
pub(crate) struct Lent {
    /// The strongest bid and ask cell the history is scaled against.
    pub(crate) bases: [f32; 2],
    /// The history's data count.
    pub(crate) generation: u64,
    /// How many figures the history's picture already writes.
    pub(crate) figures: usize,
    /// The chart's newest bar as `(open, end)`.
    pub(crate) newest: (i64, i64),
}

/// Paints the tape and the carried-on column over the history's picture, in its
/// palette, threshold, ceiling, side filter and figures.
pub(crate) fn paint(f: &mut Frame, view: &View<'_>, grid: &Grid, s: &Settings, lent: Lent, tape: &Tape, picture: &mut Picture) {
    let plot = view.plot;
    let Some(scene) = scene(plot, view.x_of, view.bar_spacing, grid, s, tape, lent.newest) else { return };
    let sided = s.book_side != BookSide::Both;
    let dual = s.palette.is_dual() && view.sides.is_some();
    let history_turn = match grid.times.last() {
        Some(&t) if sided => book_sides::reference(view.mid_at, view.close_at, t),
        Some(&t) => view.close_at.and_then(|at| at(t)).unwrap_or(f64::NAN),
        None => f64::NAN,
    };
    let (step, origin) = (scene.step, scene.origin);
    let price_of = |k: i64| origin + k as f64 * step;
    let top_of = |k: i64| (view.y)(price_of(k) + step).round() as i32;
    let foot_of = |k: i64| (view.y)(price_of(k)).round() as i32;

    let mut hash = std::collections::hash_map::DefaultHasher::new();
    "book tape".hash(&mut hash);
    scene.strips.hash(&mut hash);
    (tape.generation, lent.generation, lent.figures, scene.history).hash(&mut hash);
    (lent.bases[0].to_bits(), lent.bases[1].to_bits(), history_turn.to_bits()).hash(&mut hash);
    ((view.y)(origin).to_bits(), (view.y)(origin + step * 100.0).to_bits(), step.to_bits(), origin.to_bits()).hash(&mut hash);
    (view.bar_spacing.to_bits(), plot.x.to_bits(), plot.y.to_bits(), plot.w.to_bits(), plot.h.to_bits()).hash(&mut hash);
    (s.palette as u8, s.opacity.to_bits(), s.threshold.to_bits(), s.upper.to_bits(), s.threshold_abs.to_bits(), s.upper_abs.to_bits(), s.gamma.to_bits()).hash(&mut hash);
    (s.lens, s.book_side as u8, s.figures, s.figures_usd, view.sides.is_some()).hash(&mut hash);
    (view.background.r, view.background.g, view.background.b).hash(&mut hash);
    let key = hash.finish();

    if picture.key != key {
        picture.key = key;
        picture.width = 0;
        picture.figures.clear();
        // The rows the strips reach, and the loudest cell shown on each side of them.
        let (mut low, mut high) = (i64::MAX, i64::MIN);
        let mut own = [0.0f32; 2];
        for strip in &scene.strips {
            cells(strip.of, &scene, grid, tape, s.figures_usd, history_turn, &mut |k, v, turn| {
                let mut side = 0;
                if sided {
                    let ask = book_sides::is_ask(price_of(k) + step / 2.0, turn);
                    if !s.book_side.shows(ask) {
                        return;
                    }
                    side = usize::from(s.book_side == BookSide::Split && ask == Some(true));
                }
                (low, high) = (low.min(k), high.max(k));
                own[side] = own[side].max(v);
            });
        }
        if low > high || high - low >= ROWS_SPAN {
            return;
        }
        if s.book_side != BookSide::Split {
            own = [own[0]; 2];
        }
        let bases = [0, 1].map(|i| if scene.history && lent.bases[i] > 0.0 { lent.bases[i] } else { own[i] });
        let shading = Shading::new(s, view.background, dual, bases);

        let n = (high - low + 1) as usize;
        let r0 = first_where(n, |r| top_of(low + r as i64) as f32 <= plot.bottom());
        let r1 = r0 + first_where(n - r0, |r| (foot_of(low + (r0 + r) as i64) as f32) < plot.y);
        if r1 <= r0 {
            return;
        }
        let mut y_spans: Vec<Span> = Vec::new();
        let mut row_span: Vec<usize> = Vec::with_capacity(r1 - r0);
        for r in r0..r1 {
            let k = low + r as i64;
            let (top, foot) = (top_of(k), foot_of(k));
            match y_spans.last() {
                Some(last) if top >= last.from => {}
                _ => y_spans.push(Span { from: top, to: foot.max(top + 1) }),
            }
            row_span.push(y_spans.len() - 1);
        }
        for i in 1..y_spans.len() {
            y_spans[i].to = y_spans[i - 1].from.max(y_spans[i].from + 1);
        }

        // Per strip and row of pixels, the loudest cell and whether it is over its column's split.
        let tall = y_spans.len();
        let mut loudest: Vec<(f32, bool)> = vec![(0.0, false); scene.strips.len() * tall];
        for (i, strip) in scene.strips.iter().enumerate() {
            let slots = &mut loudest[i * tall..(i + 1) * tall];
            cells(strip.of, &scene, grid, tape, s.figures_usd, history_turn, &mut |k, v, turn| {
                let r = k - low;
                if r < r0 as i64 || r >= r1 as i64 {
                    return;
                }
                let middle = price_of(k) + step / 2.0;
                if sided && !s.book_side.shows(book_sides::is_ask(middle, turn)) {
                    return;
                }
                let slot = &mut slots[row_span[r as usize - r0]];
                if v > slot.0 {
                    *slot = (v, middle >= turn);
                }
            });
        }

        let (ox, oy) = (plot.x.floor() as i32, plot.y.floor() as i32);
        let (wide, height) = (plot.w.ceil().max(1.0) as i32, plot.h.ceil().max(1.0) as u32);
        let from = scene.strips.iter().map(|s| s.from).min().unwrap_or(ox).clamp(ox, ox + wide);
        let to = scene.strips.iter().map(|s| s.to).max().unwrap_or(ox).clamp(ox, ox + wide);
        if to <= from {
            return;
        }
        let w = (to - from) as usize;
        picture.x = from as f32;
        picture.width = w as u32;
        picture.height = height;
        let pixels = Rc::make_mut(&mut picture.pixels);
        pixels.clear();
        pixels.resize(w * height as usize, 0);
        for (i, strip) in scene.strips.iter().enumerate() {
            let xa = (strip.from - from).clamp(0, w as i32) as usize;
            let xb = (strip.to - from).clamp(0, w as i32) as usize;
            if xa >= xb {
                continue;
            }
            for (row, &(v, over)) in loudest[i * tall..(i + 1) * tall].iter().enumerate() {
                let Some(word) = shading.word(v, over) else { continue };
                let y = y_spans[row];
                let ya = (y.from - oy).clamp(0, height as i32) as usize;
                let yb = (y.to.max(y.from + 1) - oy).clamp(0, height as i32) as usize;
                for line in ya..yb {
                    pixels[line * w + xa..line * w + xb].fill(word);
                }
            }
        }
        if s.figures {
            let xs: Vec<Span> = scene.strips.iter().map(|s| Span { from: s.from, to: s.to }).collect();
            let first: Vec<usize> = scene
                .strips
                .iter()
                .map(|s| match s.of {
                    Of::Book(i, _) => (tape.columns[i].time / PERIOD_MS) as usize,
                    Of::History => 0,
                })
                .collect();
            let column = tape
                .columns
                .back()
                .filter(|_| scene.strips.iter().any(|s| s.of != Of::History))
                .and_then(|c| Some((view.x_of)(c.time + PERIOD_MS)? - (view.x_of)(c.time)?))
                .unwrap_or(view.bar_spacing);
            picture.figures = book_figures::collect(plot, &xs, &first, &y_spans, column, s.figures_usd, |span, row| {
                let (v, over) = loudest[span * tall + row];
                shading.word(v, over).map(|word| (v, word))
            });
            picture.figures.truncate(book_figures::CAP.saturating_sub(lent.figures));
        }
    }

    if picture.width > 0 {
        f.image(ImageCmd { x: picture.x, y: plot.y.floor(), w: picture.width as f32, h: picture.height as f32, width: picture.width, height: picture.height, pixels: picture.pixels.clone(), key });
        book_figures::paint(f, &picture.figures, plot);
    }
}

/// The cells around a point of the tape or of the carried-on column.
pub(crate) struct Hit {
    pub(crate) matrix: Matrix,
    /// From the tape, the chart's own live book, not the history.
    pub(crate) live: bool,
    /// The strongest of the cells told.
    pub(crate) max: f32,
}

/// The magnifier's cells for the point at `x` and `price`, where the tape or the
/// carried-on column is drawn there: `rc` columns and `rr` rows either side.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit(plot: Rect, x_of: &dyn Fn(i64) -> Option<f32>, bar_spacing: f32, grid: &Grid, s: &Settings, tape: &Tape, newest: (i64, i64), x: f32, price: f64, rc: usize, rr: usize) -> Option<Hit> {
    let scene = scene(plot, x_of, bar_spacing, grid, s, tape, newest)?;
    let strip = scene.strips.iter().rev().find(|st| x >= st.from as f32 && x < st.to as f32)?;
    let row = ((price - scene.origin) / scene.step).floor() as i64;
    let matrix = match strip.of {
        Of::History => grid.matrix_sized(grid.times.len().checked_sub(1)?, grid.row_of(price)?, rc, rr),
        Of::Book(_, end) => {
            let centre = end - 1;
            let cols: Vec<usize> = (centre.saturating_sub(rc)..=(centre + rc).min(tape.len() - 1)).collect();
            let rows: Vec<i64> = (row - rr as i64..=row + rr as i64).rev().collect();
            let value = |c: usize, k: i64| {
                let column = &tape.columns[c];
                column.levels.iter().filter(|l| column.row_on(l.row, scene.step, scene.origin) == k).map(|l| if s.figures_usd { l.usd } else { l.coins }).sum::<f32>()
            };
            Matrix {
                times: cols.iter().map(|&c| tape.columns[c].time).collect(),
                prices: rows.iter().map(|&k| scene.origin + k as f64 * scene.step).collect(),
                values: rows.iter().map(|&k| cols.iter().map(|&c| value(c, k)).collect()).collect(),
                at: (cols.iter().position(|&c| c == centre).unwrap_or(0), rr),
                step: scene.step,
            }
        }
    };
    let max = matrix.values.iter().flatten().copied().fold(0.0, f32::max);
    Some(Hit { matrix, live: strip.of != Of::History, max })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::Chart;
    use crate::color::Color;
    use crate::heatmap::{paint_with, Palette, Raster};
    use muara_core::Candle;

    /// A time on a period's edge.
    const T: i64 = 1_800_000_000_000;
    const BAR: i64 = 60_000;
    const NONE: &[(f64, f64)] = &[];

    /// History at T and a bar on, rows of 10 from 100 to 130.
    fn history() -> Grid {
        Grid::from_columns(&[(T, vec![(100.0, 100.0), (130.0, 10.0)]), (T + BAR, vec![(100.0, 100.0), (130.0, 10.0)])], 10.0)
    }

    /// A tape of the books given as `(offset from T, levels)`, on `grid`'s rows.
    fn tape(grid: &Grid, samples: &[(i64, &[(f64, f64)])]) -> Tape {
        let mut tape = Tape::default();
        for (at, book) in samples {
            assert!(tape.push(T + at, book, 1.0, grid, 115.0));
        }
        tape
    }

    fn coins() -> Settings {
        Settings { opacity: 1.0, upper: 1.0, profile: false, figures_usd: false, ..Settings::default() }
    }

    /// The chart's newest bar with the history's last column still forming in it,
    /// and with the chart a bar on, that column closed.
    const FORMING: (i64, i64) = (T + BAR, T + 2 * BAR);
    const CLOSED: (i64, i64) = (T + 2 * BAR, T + 3 * BAR);

    /// The frame with `spacing` pixels to a bar, the bar at T centred at `spacing / 2`,
    /// price 100 at y 150 and ten of price 30 pixels, the history closed.
    fn shot(grid: &Grid, s: Settings, tape: &Tape, spacing: f32) -> Frame {
        shot_at(grid, s, tape, spacing, CLOSED)
    }

    /// [`shot`] with the chart's newest bar as `newest`.
    fn shot_at(grid: &Grid, s: Settings, tape: &Tape, spacing: f32, newest: (i64, i64)) -> Frame {
        let x = |t: i64| Some(spacing / 2.0 + ((t - T) as f64 / BAR as f64) as f32 * spacing);
        let y = |p: f64| 150.0 - (p - 100.0) as f32 * 3.0;
        let close = |_t: i64| Some(115.0);
        let view = View { plot: Rect { x: 0.0, y: 0.0, w: 400.0, h: 200.0 }, x_of: &x, y: &y, bar_spacing: spacing, sides: None, background: Color::hex(0x121212), close_at: Some(&close), mid_at: None, hover: None, profile: None };
        let mut f = Frame::default();
        f.begin(400.0, 200.0, 1.0, Color::hex(0));
        paint_with(&mut f, &view, grid, s, &mut Raster::default(), 1, Some((tape, newest)));
        f
    }

    /// The pixel of picture `image` at `(x, y)` of the frame; clear outside it.
    fn at(f: &Frame, image: usize, x: i32, y: i32) -> [u8; 4] {
        let img = &f.images[image];
        let (i, j) = (x - img.x as i32, y - img.y as i32);
        if i < 0 || j < 0 || i >= img.width as i32 || j >= img.height as i32 {
            return [0; 4];
        }
        img.pixels[(j * img.width as i32 + i) as usize].to_le_bytes()
    }

    /// The middle of the row from 100, and of the row from 110.
    const ROW0: i32 = 135;
    const ROW1: i32 = 105;

    fn shade(t: f32) -> [u8; 4] {
        let c = Palette::Aurora.shade(t);
        [c.r, c.g, c.b, 255]
    }

    #[test]
    fn a_book_is_sampled_once_a_period() {
        let g = history();
        let mut tape = Tape::default();
        let book: &[(f64, f64)] = &[(100.0, 1.0)];
        assert!(tape.push(T + 10, book, 1.0, &g, 100.0));
        assert!(!tape.push(T + 360, book, 1.0, &g, 100.0), "the same span");
        assert!(!tape.push(T + 2_999, book, 1.0, &g, 100.0));
        assert!(tape.push(T + 3_000, book, 1.0, &g, 100.0));
        assert_eq!(tape.times().collect::<Vec<_>>(), vec![T, T + 3_000]);
        assert!(!tape.push(T + 2_999, book, 1.0, &g, 100.0), "a sample a moment late");
        assert!(!tape.push(T + 9_000, NONE, 1.0, &g, 100.0), "no book");
        assert!(tape.push(T - 60_000, book, 1.0, &g, 100.0), "the clock set back starts over");
        assert_eq!(tape.len(), 1);
    }

    #[test]
    fn the_ring_holds_no_more_than_twenty_minutes() {
        let g = history();
        let mut tape = Tape::default();
        for i in 0..CAP as i64 + 50 {
            tape.push(T + i * PERIOD_MS, &[(100.0, 1.0)], 1.0, &g, 100.0);
        }
        assert_eq!(tape.len(), CAP);
        assert_eq!(tape.times().next(), Some(T + 50 * PERIOD_MS));
        // Spans with no sample count: a long silence drops what is past twenty minutes.
        tape.push(T + 3_600_000, &[(100.0, 1.0)], 1.0, &g, 100.0);
        assert_eq!(tape.len(), 1);
        // A book wider than a column's rows keeps those nearest its middle.
        let wide: Vec<(f64, f64)> = (0..ROWS_CAP * 2).map(|i| (10_000.0 + i as f64, 1.0)).collect();
        let kept = bin(&wide, 1.0, 0.0, 10_000.0 + ROWS_CAP as f64);
        assert_eq!(kept.len(), ROWS_CAP);
        assert_eq!(kept[0].row, 10_000 + ROWS_CAP as i64 / 2);
    }

    #[test]
    fn a_sample_lands_on_the_history_s_step_and_origin() {
        // Rows of 10 from 105.
        let g = Grid::from_columns(&[(T, vec![(105.0, 1.0), (135.0, 1.0)])], 10.0);
        let t = tape(&g, &[(0, &[(114.0, 1.0), (116.0, 2.0), (124.0, 4.0), (99.0, 8.0)])]);
        assert_eq!(t.step(), 10.0);
        let c = &t.columns[0];
        let rows: Vec<(i64, f32)> = c.levels.iter().map(|l| (l.row, l.coins)).collect();
        assert_eq!(rows, vec![(-1, 8.0), (0, 1.0), (1, 6.0)], "from 95, 105 and 115");
        assert_eq!(c.levels[2].usd, 116.0 * 2.0 + 124.0 * 4.0);
        assert_eq!(c.row_on(1, 10.0, 105.0), 1);
        assert_eq!(c.row_on(1, 10.0, 95.0), 2, "read from another origin on the same rows");
    }

    #[test]
    fn with_no_history_the_rows_are_about_two_basis_points_and_another_market_starts_over() {
        let mut t = Tape::default();
        assert!(t.push(T, &[(59_999.0, 1.0), (60_001.0, 1.0)], 0.1, &Grid::default(), 60_000.0));
        assert_eq!(t.step(), 25.0);
        // Another market's prices, and a history left over from this one.
        let old = Grid::from_columns(&[(T, vec![(60_000.0, 1.0), (60_010.0, 1.0)])], 10.0);
        assert!(t.push(T + 3_000, &[(1.0, 5.0), (1.01, 5.0)], 0.0001, &old, 60_000.0));
        assert_eq!(t.len(), 1);
        assert!(t.step() < 0.01, "{}", t.step());
        assert!(t.columns[0].mid < 2.0, "the old market's last price is not this book's middle");
        // A history on another step than the tape's: the tape starts over on it.
        let fine = Grid::from_columns(&[(T, vec![(1.0, 1.0), (1.05, 1.0)])], 0.05);
        assert!(t.push(T + 6_000, &[(1.0, 5.0)], 0.0001, &fine, 1.0));
        assert_eq!((t.len(), t.step()), (1, 0.05));
    }

    #[test]
    fn the_forming_column_ends_where_the_tape_begins() {
        let g = history();
        // A bar 100 pixels: the forming column is [100, 200), a sample half a bar in at 150.
        let t = tape(&g, &[(30_000, &[(110.0, 5.0)]), (BAR + 30_000, &[(110.0, 50.0)]), (BAR + 33_000, &[(110.0, 100.0)])]);
        let f = shot_at(&g, coins(), &t, 100.0, FORMING);
        assert_eq!(f.images.len(), 2);
        assert_eq!(at(&f, 0, 50, ROW0), shade(1.0), "the closed column");
        assert_eq!(at(&f, 0, 99, ROW0), shade(1.0));
        assert_eq!(at(&f, 0, 149, ROW0), shade(1.0), "the forming one up to the first sample");
        assert_eq!(at(&f, 0, 150, ROW0)[3], 0);
        assert_eq!(at(&f, 0, 199, ROW0)[3], 0);
        assert_eq!((f.images[1].x, f.images[1].width), (150.0, 10), "the sample in the closed column is not drawn");
        assert_eq!(at(&f, 1, 152, ROW1), shade(0.5));
        assert_eq!(at(&f, 1, 157, ROW1), shade(1.0));
        assert_eq!(at(&f, 1, 152, ROW0)[3], 0, "its wall gone");
        // A sample as the bar opens takes the whole column.
        let f = shot_at(&g, coins(), &tape(&g, &[(BAR, &[(110.0, 100.0)])]), 100.0, FORMING);
        assert_eq!(at(&f, 0, 99, ROW0), shade(1.0));
        assert_eq!(at(&f, 0, 100, ROW0)[3], 0);
        assert_eq!(at(&f, 1, 100, ROW1), shade(1.0));
        // Carried on to the plot's edge from inside the column.
        let f = shot_at(&g, Settings { extend_right: true, ..coins() }, &t, 100.0, FORMING);
        assert_eq!(f.images[1].x + f.images[1].w, 400.0);
        assert_eq!(at(&f, 1, 399, ROW1), shade(1.0), "the newest sample");
        assert_eq!(at(&f, 0, 149, ROW0), shade(1.0));
        assert_eq!(at(&f, 0, 151, ROW0)[3], 0);
    }

    #[test]
    fn the_history_is_whole_with_no_sample_inside_a_forming_column() {
        let g = history();
        let off = |newest| shot_at(&g, Settings { live_tape: false, ..coins() }, &Tape::default(), 100.0, newest).images[0].pixels.clone();
        // Sampled in the closed column alone.
        let f = shot_at(&g, coins(), &tape(&g, &[(30_000, &[(110.0, 5.0)])]), 100.0, FORMING);
        assert_eq!(f.images.len(), 1);
        assert_eq!(f.images[0].pixels, off(FORMING));
        // The chart a bar on: the column is closed, whatever was sampled inside it.
        let inside: (i64, &[(f64, f64)]) = (BAR + 30_000, &[(110.0, 50.0)]);
        let f = shot_at(&g, coins(), &tape(&g, &[inside]), 100.0, CLOSED);
        assert_eq!(f.images[0].pixels, off(CLOSED));
        // Sampled past the bar's end before the chart has the next bar: closed too.
        let f = shot_at(&g, coins(), &tape(&g, &[inside, (2 * BAR + 3_000, &[(110.0, 20.0)])]), 100.0, FORMING);
        assert_eq!(f.images[0].pixels, off(FORMING));
        assert_eq!(f.images[1].x, 205.0, "the sample past the column alone");
    }

    #[test]
    fn a_pixel_shared_with_a_closed_column_stays_the_history_s() {
        let g = history();
        // Bars 0.4 of a pixel: both columns lie on pixel 0.
        let t = tape(&g, &[(BAR, &[(110.0, 100.0)]), (BAR + 30_000, &[(110.0, 100.0)]), (BAR + 57_000, &[(110.0, 100.0)])]);
        let f = shot_at(&g, coins(), &t, 0.4, FORMING);
        assert_eq!(at(&f, 0, 0, ROW0), shade(1.0));
        assert_eq!(f.images[1].x, 1.0);
    }

    #[test]
    fn the_magnifier_splits_a_forming_column_where_the_tape_begins() {
        let g = history();
        let t = tape(&g, &[(BAR + 30_000, &[(110.0, 90.0)])]);
        let x = |time: i64| Some(50.0 + ((time - T) as f64 / BAR as f64) as f32 * 100.0);
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 200.0 };
        let s = coins();
        assert!(hit(plot, &x, 100.0, &g, &s, &t, FORMING, 149.0, 115.0, 1, 1).is_none(), "the history's to read");
        let found = hit(plot, &x, 100.0, &g, &s, &t, FORMING, 152.0, 115.0, 1, 1).expect("the tape");
        assert!(found.live);
        assert_eq!(found.max, 90.0);
        assert!(hit(plot, &x, 100.0, &g, &s, &t, CLOSED, 152.0, 115.0, 1, 1).is_none(), "a closed column");
    }

    #[test]
    fn the_tape_is_drawn_only_right_of_the_last_history_column() {
        let g = history();
        // A bar 200 pixels: the last history column is [200, 400) wide of a 400 pixel plot
        // less room, so shrink to 100: history ends at 200, a period is 5 pixels.
        let t = tape(&g, &[(BAR + 3_000, &[(110.0, 50.0)]), (2 * BAR, &[(110.0, 100.0)]), (2 * BAR + 3_000, &[(100.0, 50.0)])]);
        let f = shot(&g, coins(), &t, 100.0);
        assert_eq!(f.images.len(), 2, "the history's picture and the tape's");
        assert_eq!(f.images[1].x, 200.0);
        assert_eq!(f.images[1].width, 10, "the sample inside the last history column is not drawn");
        assert_eq!(at(&f, 1, 199, ROW1)[3], 0);
        assert_eq!(at(&f, 1, 202, ROW1), shade(1.0), "100 of the history's strongest 100");
        assert_eq!(at(&f, 1, 207, ROW0), shade(0.5), "scaled as the history is");
        assert_eq!(at(&f, 1, 207, ROW1)[3], 0, "its wall gone");
        assert_ne!(f.images[0].key, f.images[1].key);
        assert_eq!(shot(&g, Settings { live_tape: false, ..coins() }, &t, 100.0).images.len(), 1, "off");
        assert_eq!(shot(&g, Settings { show: 2, ..coins() }, &t, 100.0).images.len(), 0, "profile only");
        // The threshold holds on the tape too.
        let f = shot(&g, Settings { threshold: 0.6, ..coins() }, &t, 100.0);
        assert_eq!(at(&f, 1, 202, ROW1), shade(1.0));
        assert_eq!(at(&f, 1, 207, ROW0)[3], 0);
    }

    #[test]
    fn with_no_history_the_tape_is_drawn_and_scaled_by_itself() {
        let t = tape(&history(), &[(0, &[(110.0, 4.0)]), (3_000, &[(110.0, 2.0)])]);
        let f = shot(&Grid::default(), coins(), &t, 100.0);
        assert_eq!(f.images.len(), 1);
        assert_eq!(at(&f, 0, 2, ROW1), shade(1.0));
        assert_eq!(at(&f, 0, 7, ROW1), shade(0.5));
    }

    #[test]
    fn columns_under_a_pixel_fold_into_one_the_largest_shown() {
        let g = history();
        // A bar 4 pixels: twenty periods, five to a pixel. History ends at 8.
        let books: Vec<(i64, [(f64, f64); 1])> = (0..10).map(|i| (2 * BAR + i * 3_000, [(110.0, if i == 2 { 100.0 } else { 20.0 })])).collect();
        let samples: Vec<(i64, &[(f64, f64)])> = books.iter().map(|b| (b.0, &b.1[..])).collect();
        let f = shot(&g, coins(), &tape(&g, &samples), 4.0);
        let img = &f.images[1];
        assert_eq!((img.x, img.width), (8.0, 3), "ten periods over two and a half pixels");
        assert_eq!(at(&f, 1, 8, ROW1), shade(1.0), "the one loud sample of the pixel");
        assert_eq!(at(&f, 1, 9, ROW1), shade(0.2));
    }

    #[test]
    fn extend_right_carries_the_newest_book_to_the_plot_s_edge() {
        let g = history();
        let extend = Settings { extend_right: true, ..coins() };
        let t = tape(&g, &[(2 * BAR, &[(110.0, 100.0)]), (2 * BAR + 3_000, &[(110.0, 50.0)])]);
        let f = shot(&g, extend, &t, 100.0);
        assert_eq!(f.images[1].x + f.images[1].w, 400.0);
        assert_eq!(at(&f, 1, 202, ROW1), shade(1.0));
        assert_eq!(at(&f, 1, 399, ROW1), shade(0.5), "the newest, not the loudest");
        // A sample still inside the last history column is carried on from that column's end.
        let inside = tape(&g, &[(BAR + 3_000, &[(110.0, 50.0)])]);
        let f = shot(&g, extend, &inside, 100.0);
        assert_eq!(f.images[1].x, 200.0);
        assert_eq!(at(&f, 1, 399, ROW1), shade(0.5));
        // With the tape off the last history column is carried on.
        let f = shot(&g, Settings { live_tape: false, ..extend }, &t, 100.0);
        assert_eq!((f.images[1].x, f.images[1].w), (200.0, 200.0));
        assert_eq!(at(&f, 1, 399, ROW0), shade(1.0));
        assert_eq!(at(&f, 1, 399, ROW1)[3], 0);
    }

    #[test]
    fn folded_samples_are_not_all_carried_on() {
        let g = history();
        let t = tape(&g, &[(2 * BAR, &[(110.0, 100.0)]), (2 * BAR + 3_000, &[(110.0, 20.0)])]);
        let f = shot(&g, Settings { extend_right: true, ..coins() }, &t, 4.0);
        assert_eq!(at(&f, 1, 8, ROW1), shade(1.0), "the pixel the two share");
        assert_eq!(at(&f, 1, 100, ROW1), shade(0.2), "the newest alone beyond it");
    }

    #[test]
    fn the_side_filter_applies_to_the_tape() {
        let g = history();
        // The middle at 115: the row from 100 is bids, the row from 120 asks.
        let t = tape(&g, &[(2 * BAR, &[(100.0, 100.0), (120.0, 100.0)])]);
        let rows = |book_side| {
            let f = shot(&g, Settings { book_side, ..coins() }, &t, 100.0);
            (f.images.len() > 1).then(|| (at(&f, 1, 202, ROW0)[3] > 0, at(&f, 1, 202, 75)[3] > 0))
        };
        assert_eq!(rows(BookSide::Both), Some((true, true)));
        assert_eq!(rows(BookSide::Bids), Some((true, false)));
        assert_eq!(rows(BookSide::Asks), Some((false, true)));
    }

    #[test]
    fn wide_tape_cells_carry_their_sizes() {
        let g = history();
        let t = tape(&g, &[(2 * BAR, &[(110.0, 90.0)])]);
        let f = shot(&g, Settings { figures: true, extend_right: true, ..coins() }, &t, 100.0);
        assert!(f.texts.iter().any(|t| t.text == "90" && t.x > 200.0), "{:?}", f.texts.iter().map(|t| &t.text).collect::<Vec<_>>());
    }

    #[test]
    fn the_magnifier_reads_the_tape_where_it_is_drawn() {
        let g = history();
        let t = tape(&g, &[(2 * BAR, &[(110.0, 90.0)]), (2 * BAR + 3_000, &[(110.0, 30.0)])]);
        let x = |time: i64| Some(50.0 + ((time - T) as f64 / BAR as f64) as f32 * 100.0);
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 200.0 };
        let s = coins();
        let found = hit(plot, &x, 100.0, &g, &s, &t, CLOSED, 207.0, 115.0, 1, 1).expect("the newer column");
        assert!(found.live);
        assert_eq!(found.max, 90.0);
        assert_eq!(found.matrix.times, vec![T + 2 * BAR, T + 2 * BAR + 3_000]);
        assert_eq!(found.matrix.values[1], vec![90.0, 30.0]);
        assert_eq!(found.matrix.at, (1, 1));
        assert!(hit(plot, &x, 100.0, &g, &s, &t, CLOSED, 150.0, 115.0, 1, 1).is_none(), "over the history");
        let carried = Settings { live_tape: false, extend_right: true, ..s };
        let found = hit(plot, &x, 100.0, &g, &carried, &t, CLOSED, 300.0, 105.0, 1, 1).expect("carried on");
        assert!(!found.live, "the history's, not the live book");
    }

    /// A chart of thirty bars with the liquidity heatmap on and no history, as a
    /// market the feed does not cover has it.
    fn live_chart() -> Chart {
        let mut c = Chart::new(muara_core::ChartTimeframe::H1);
        c.resize(900.0, 500.0, 1.0);
        let candles = (0..30).map(|i| Candle { open_time: T - (29 - i) * 300_000, open: 100.0, high: 101.0, low: 99.0, close: 100.0, volume: 1.0, quote_volume: None, taker_buy: None }).collect();
        c.set_candles(candles);
        c.set_studies("bookheat:0:100:0:0");
        c
    }

    fn sample(c: &mut Chart, at: i64, price: f64) {
        c.set_wall_clock(at);
        c.set_live_book(0.01, 0.01, vec![(price - 0.5, 5.0), (price + 0.5, 5.0)]);
    }

    #[test]
    fn tape_export_and_import_round_trip_and_merge() {
        let g = history();
        let t1 = tape(&g, &[(BAR, &[(100.0, 25.0), (110.0, 40.0)]), (BAR + 3_000, &[(110.0, 80.0)])]);
        let bytes = t1.export_bytes();
        assert!(!bytes.is_empty());

        let mut t2 = Tape::default();
        assert!(t2.import_bytes(&bytes));
        assert_eq!(t2.len(), 2);
        assert_eq!(t2.step(), t1.step());
        let times: Vec<i64> = t2.times().collect();
        assert_eq!(times, vec![T + BAR, T + BAR + 3_000]);

        // Merging a newer live sample keeps both hydrated and live columns in chronological order.
        let mut t3 = tape(&g, &[(BAR + 6_000, &[(100.0, 99.0)])]);
        assert!(t3.import_bytes(&bytes));
        let merged_times: Vec<i64> = t3.times().collect();
        assert_eq!(merged_times, vec![T + BAR, T + BAR + 3_000, T + BAR + 6_000]);

        // Invalid/corrupt payloads are ignored safely.
        assert!(!t3.import_bytes(b"corrupt"));
    }

    #[test]
    fn the_chart_draws_its_live_book_and_drops_it_with_the_market() {
        let pictures = |c: &mut Chart| c.render(0).images.len();
        let mut c = live_chart();
        assert_eq!(pictures(&mut c), 0);
        sample(&mut c, T + 1, 100.0);
        assert_eq!(pictures(&mut c), 1);
        c.set_wall_symbol("ETHUSDT");
        assert_eq!(pictures(&mut c), 0, "another market");
        sample(&mut c, T + 3_001, 100.0);
        assert_eq!(pictures(&mut c), 1);
        // The page empties the book when the chart moves to another venue.
        c.set_live_book(0.0, 0.0, Vec::new());
        assert_eq!(pictures(&mut c), 0);
        c.set_studies("bookheat:0:100:0:0:1:3:20:0:0:0:0:0:1:1:1:0:0:0:0:0:0:1:0");
        sample(&mut c, T + 6_001, 100.0);
        assert_eq!(pictures(&mut c), 0, "the live tape off");
    }
}
