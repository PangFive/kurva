//! Footprint columns: what was bought and what was sold at every price inside
//! a bar, beside the bar.
//!
//! Read as every footprint chart is read. A bar's slot is a thin candle at its
//! left and a column of cells beside it, one a price level, each carrying its
//! number: the delta, or the two sides apart, or their sum. Every bar's rows
//! sit on ONE price grid, so a level reads straight across the screen; a grid
//! per bar would put neighbouring bars' rows at different prices and there
//! would be nothing to compare.
//!
//! The rows follow the zoom. Left to fit, a row covers the finest round number
//! of the grid's steps at which it stands tall enough to carry its number:
//! zooming in splits rows, zooming out joins them, and a cell is never a
//! hairline nobody can read. Set by the reader, a row covers what they set.
//!
//! A cell is filled against the loudest level of its own bar, so a quiet bar
//! reads as well as the busy one beside it. A cell whose side took far more
//! than the other side took one level away — the diagonal every platform
//! compares, at two and a half times here — is ringed as an imbalance, and the
//! level that traded most as the bar's point of control. Under the bars a
//! table says what each came to: its volume, its delta, that delta as a share
//! of the volume, and the most and least the delta reached on the way.

use muara_core::num::Within;
use crate::color::Color;
use crate::paint::{Align, Baseline, Frame, Rect};
use crate::theme::Theme;

/// How a level is shown: the two sides apart, their difference, or their sum.
/// Named as every footprint chart names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// Sold on the left, bought on the right.
    Split,
    /// One cell, green where more was bought than sold and red where less.
    #[default]
    Delta,
    /// One cell: everything that traded at the level, whichever way.
    Total,
    /// Average trade size at each level (volume / trades).
    AvgSize,
    /// Split horizontal histogram profile inside the column.
    Profile,
    /// Centered delta histogram profile inside the column.
    DeltaProfile,
    /// A bar across the cell, as long as the level was busy, and its volume
    /// where it fits.
    Cluster,
    /// The delta added up from the foot of the bar, level by level.
    Ladder,
}

impl Mode {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "split" | "ba" => Self::Split,
            "total" | "vol" => Self::Total,
            "avg" => Self::AvgSize,
            "prof" => Self::Profile,
            "dprof" => Self::DeltaProfile,
            "cluster" => Self::Cluster,
            "ladder" => Self::Ladder,
            _ => Self::Delta,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Unit {
    #[default]
    Coin,
    Usd,
    Trades,
}

impl Unit {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "usd" => Self::Usd,
            "trades" | "cnt" => Self::Trades,
            _ => Self::Coin,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Shading {
    #[default]
    Delta,
    Volume,
}

impl Shading {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "vol" | "volume" => Self::Volume,
            _ => Self::Delta,
        }
    }
}

/// Full CoinGlass Legend footprint configuration (with Legend defaults).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub unit: Unit,
    pub shading: Shading,
    pub row_merge: u32, // 0 = auto, else 1..100
    pub display_labels: bool,
    pub candle: bool,
    pub poc: bool,
    pub va_pct: f64,
    pub imbalance: bool,
    pub imbalance_ratio: f64, // e.g. 3.0 for 300%
    pub imbalance_min: f64,
    pub stacked_rows: usize,
    pub stacked_zones: bool,
    pub unfinished: bool,
    pub poc_migration: bool,
    pub large_trades: bool,
    pub totals_cum_delta: bool,
    pub totals_trades: bool,
    pub totals_avg_size: bool,
    pub totals_bs_ratio: bool,
    pub opacity: f32,
    pub buy_color: Color,
    pub sell_color: Color,
    /// The numbers in the cells: white at 62 %, as the reference starts.
    pub font_color: Color,
    /// Filled behind each column over the bar's range, so a heatmap under the
    /// chart does not show through the cells. None where nothing lies beneath.
    pub backdrop: Option<Color>,
    /// The finest row the data holds: a bar whose own rows are coarser has them
    /// merged by the same factor as the rest. 0 where it is not known.
    pub grid: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            unit: Unit::Coin,
            shading: Shading::Delta,
            row_merge: 0,
            display_labels: true,
            candle: true,
            poc: true,
            va_pct: 70.0,
            imbalance: true,
            imbalance_ratio: 3.0,
            imbalance_min: 0.0,
            stacked_rows: 3,
            stacked_zones: true,
            unfinished: true,
            poc_migration: false,
            large_trades: false,
            totals_cum_delta: true,
            totals_trades: false,
            totals_avg_size: false,
            totals_bs_ratio: false,
            opacity: 1.0,
            buy_color: Color::hex(0x3ea20a),
            sell_color: Color::hex(0xae0505),
            font_color: Color { r: 0xff, g: 0xff, b: 0xff, a: 0x9d },
            backdrop: None,
            grid: 0.0,
        }
    }
}

/// What else a column carries, beyond its cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub mode: Mode,
    /// The rows that hold most of the bar's volume, outlined.
    pub value_area: bool,
    /// What each bar came to, in a table under the bars.
    pub stats: bool,
    /// Every visible bar summed by price, drawn against the right edge.
    pub profile: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { mode: Mode::default(), value_area: false, stats: true, profile: false }
    }
}

/// A bar's levels — price, coins bought, coins sold, lowest price first — and
/// the most and least its delta reached from the open, read at the close of
/// each of its minutes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bar {
    pub time: i64,
    pub levels: Vec<(f64, f64, f64)>,
    /// Optional per-level `(buy_usd, sell_usd, buy_trades, sell_trades)` matching `levels` indices.
    pub level_extra: Vec<(f64, f64, f64, f64)>,
    pub max_delta: f64,
    pub min_delta: f64,
    /// The height of the rows it came in, where the data says: some bars come
    /// coarser than the rest. 0 where it is not known.
    pub step: f64,
}

/// What a cell must have to carry a number, in pixels: the height of its row,
/// and the smallest a number is written at, fitted across it.
const NUMBER_HEIGHT: f32 = 10.0;
const SMALLEST_NUMBER: f32 = 7.0;
/// The bar width a footprint is opened at: room for a candle and a cell of numbers.
pub const READABLE_SPACING: f64 = 90.0;
/// How tall a row is made to stand when the rows are fitted to the zoom: room
/// for a number and the gap between cells.
const READABLE_ROW: f32 = 16.0;
/// A cell is never drawn thinner than this, so a busy bar still reads.
const MIN_ROW: f32 = 1.0;
/// Imbalances in a row that make a run worth marking as one.
#[cfg(test)]
const STACKED: usize = 3;
/// The share of a bar's volume the value area holds, as every platform has it.
const VALUE_AREA: f64 = 0.7;
/// How wide the profile against the right edge is drawn, as a share of the plot.
const PROFILE_SHARE: f32 = 0.12;
/// The table under the bars, a row a figure. The extremes are read at each
/// minute's close, so they are near the true ones, not the true ones.
pub const TABLE_ROWS: [&str; 4] = ["Volume", "Delta", "Delta %", "Cum. delta"];
/// How tall one row of that table stands, until the reader drags its top edge.
pub const TABLE_ROW: f32 = 17.0;
/// How short and how tall the reader can make a row.
const TABLE_ROW_RANGE: (f32, f32) = (12.0, 40.0);
/// The most of the plot the table takes: the bars are what it stands under.
const TABLE_SHARE: f32 = 0.5;

/// The strip's rows: volume, delta and its share always, then what the settings switch on.
pub fn table_rows(cfg: &Config) -> Vec<&'static str> {
    let mut rows = vec!["Volume", "Delta", "Delta %"];
    for (on, name) in [(cfg.totals_cum_delta, "Cum. delta"), (cfg.totals_trades, "Trades"), (cfg.totals_avg_size, "Avg size"), (cfg.totals_bs_ratio, "Buy/sell")] {
        if on {
            rows.push(name);
        }
    }
    rows
}

/// How tall a strip of count rows stands, which the price scale keeps clear.
pub fn table_height_for(row: f32, plot_h: f32, count: usize) -> f32 {
    (row * count as f32).min(plot_h * TABLE_SHARE)
}

/// A row height as the reader may have it.
pub fn table_row(row: f32) -> f32 {
    row.within(TABLE_ROW_RANGE.0, TABLE_ROW_RANGE.1)
}

/// The row height that makes the table `height` tall on a plot `plot_h` tall, as near as it goes.
pub fn table_row_for(height: f32, plot_h: f32) -> f32 {
    table_row(height.min(plot_h * TABLE_SHARE) / TABLE_ROWS.len() as f32)
}

/// How tall the table under the bars stands, which the price scale keeps clear.
pub fn table_height(row: f32, plot_h: f32) -> f32 {
    (row * TABLE_ROWS.len() as f32).min(plot_h * TABLE_SHARE)
}

/// What the chart lends the painter: where things go, and what they look like.
pub struct View<'a> {
    pub plot: Rect,
    pub bar_spacing: f32,
    /// How tall the table stands, when the options ask for one.
    pub table: f32,
    pub char_width: f32,
    pub theme: &'a Theme,
    /// Logical bar index to x, and price to y.
    pub x: &'a dyn Fn(f64) -> f32,
    pub y: &'a dyn Fn(f64) -> f32,
}

/// Where a bar's parts sit across its slot: the candle at the left, as narrow
/// as still reads, and the cells beside it. Too narrow for both, the cells
/// take it all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub left: f32,
    pub width: f32,
    /// The candle's middle, and its body's width: 0 where there is none.
    pub candle: f32,
    pub candle_width: f32,
    pub cells: f32,
    pub cells_width: f32,
}

pub fn slot(center: f32, bar_spacing: f32) -> Slot {
    slot_for(center, bar_spacing, true)
}

/// The candle in a footprint slot: a body where the bars stand more than 25 px
/// apart, a line where they do not.
pub fn candle_width(bar_spacing: f32) -> f32 {
    if bar_spacing > 25.0 {
        6.0
    } else {
        1.0
    }
}

/// Where a bar's parts sit across its slot: the candle 2 px in from the left,
/// a gap of 5 px after it (3 px without a candle), then the cells, which stop
/// 2 px short of the next bar.
pub fn slot_for(center: f32, bar_spacing: f32, candle: bool) -> Slot {
    let width = bar_spacing.max(2.0);
    let left = center - width / 2.0;
    let body = if candle { candle_width(width) } else { 1.0 };
    let gap = if candle { 5.0 } else { 3.0 };
    let cells_width = (width - body - gap - 2.0).max(0.0);
    Slot { left, width, candle: left + body / 2.0 + 2.0, candle_width: if candle { body } else { 0.0 }, cells: left + body + gap, cells_width }
}

/// The price one row covers. Fitted, it is the finest round number of `grid`'s
/// steps — 1, 2, 5, 10, 20, 25, 50… of them — at which a row stands
/// `READABLE_ROW` tall where `at` sits; not fitted, it is `grid` as sent.
pub fn row_step(y: &dyn Fn(f64) -> f32, at: f64, grid: f64, fitted: bool) -> f64 {
    if !fitted || grid <= 0.0 {
        return grid;
    }
    let tall = |step: f64| (y(at) - y(at + step)).abs();
    let mut power = 1.0;
    while power < 1e7 {
        // Twenty-five once there are tens of steps to a row: still whole steps, and
        // the gap between twenty and fifty is too wide to jump.
        for head in [1.0, 2.0, 2.5, 5.0].into_iter().filter(|h| *h != 2.5 || power >= 10.0) {
            let step = grid * head * power;
            if tall(step) >= READABLE_ROW {
                return step;
            }
        }
        power *= 10.0;
    }
    grid * power
}

/// The row a bar is merged on: `step`, the finest grid merged by a factor, made
/// that factor of the bar's own rows where they are coarser — as the reference
/// merges each bar on its own row height.
pub fn own_step(bar: &Bar, step: f64, grid: f64) -> f64 {
    if step > 0.0 && grid > 0.0 && bar.step > grid * (1.0 + 1e-9) {
        step * bar.step / grid
    } else {
        step
    }
}

/// Where the row holding a level starts: the level's own where the rows are the
/// bar's own, unmerged (the reference leaves them as they came), else the step
/// below it.
pub fn row_low(bar: &Bar, price: f64, step: f64) -> f64 {
    if bar.step > 0.0 && (step - bar.step).abs() <= bar.step * 1e-9 {
        price
    } else {
        (price / step + 1e-9).floor() * step
    }
}

/// The busiest level's index; of several, the one nearest the middle, as every
/// profile picks its point of control.
pub fn busiest(levels: &[(f64, f64, f64)]) -> Option<usize> {
    let weights: Vec<f64> = levels.iter().map(|(_, buy, sell)| buy + sell).collect();
    (!weights.is_empty()).then(|| muara_core::value_area::poc_centered(&weights))
}

/// A bar's levels added up onto rows of `step`, lowest first.
pub fn grouped(bar: &Bar, step: f64) -> Bar {
    let mut levels: Vec<(f64, f64, f64)> = Vec::with_capacity(bar.levels.len());
    for (price, buy, sell) in &bar.levels {
        // A hair over, so a level that is a whole number of steps lands on its own row.
        let at = row_low(bar, *price, step);
        match levels.last_mut() {
            Some(row) if (row.0 - at).abs() < step * 1e-6 => {
                row.1 += buy;
                row.2 += sell;
            }
            _ => levels.push((at, *buy, *sell)),
        }
    }
    Bar { levels, ..bar.clone() }
}

/// How a figure is written inside a cell, in K, M or B: three figures at most, because the
/// room is short — and keeping its sign, since a delta that lost its minus
/// says the opposite.
fn short(v: f64) -> String {
    let sign = if v < 0.0 { "-" } else { "" };
    let a = v.abs();
    if a < 0.001 {
        return "0".into();
    }
    let (n, unit) = match a {
        a if a >= 999_500_000.0 => (a / 1_000_000_000.0, "B"),
        a if a >= 999_500.0 => (a / 1_000_000.0, "M"),
        a if a >= 999.5 => (a / 1_000.0, "K"),
        a => (a, ""),
    };
    let decimals = match n {
        n if n >= 99.95 => 0,
        n if n >= 9.995 => 1,
        n if n >= 0.01 => 2,
        _ => 3,
    };
    format!("{sign}{}{unit}", muara_core::format::fixed(n, decimals))
}


/// The bars in view, each at its logical index, their levels put onto rows of
/// `step` — the same for every bar on screen.
pub fn paint(f: &mut Frame, view: &View<'_>, bars: &[(f64, &Bar)], options: Options, step: f64) {
    paint_with(f, view, bars, options, step, &Config::default());
}

/// The blue the reference fills volume and average-size cells with, and draws naked POCs in.
pub const ACCENT: Color = Color { r: 0x3b, g: 0x82, b: 0xf6, a: 0xff };

/// What marks a row: 1 a buy imbalance, 2 a sell imbalance, 4 a row of a
/// buying run, 8 a row of a selling run, 16 a large-trade cell. levels are in
/// the unit shown, lowest first; averages is each row's coins per trade (0 where
/// no trades were counted) and average the bar's own.
pub fn row_flags(levels: &[(f64, f64, f64)], cfg: &Config, averages: &[f64], average: f64) -> Vec<u8> {
    let mut flags = vec![0u8; levels.len()];
    let last = levels.len().saturating_sub(1);
    if cfg.imbalance {
        let ratio = cfg.imbalance_ratio.max(1.0);
        for (i, (_, buy, sell)) in levels.iter().enumerate() {
            // The diagonal: buying at a row against selling a row beneath, selling
            // against buying a row above. The bottom row has nothing beneath it,
            // the top nothing above, so neither is ever measured against nothing.
            if i > 0 && *buy > 0.0 && *buy >= cfg.imbalance_min && *buy >= ratio * levels[i - 1].2 {
                flags[i] |= 1;
            }
            if i < last && *sell > 0.0 && *sell >= cfg.imbalance_min && *sell >= ratio * levels[i + 1].1 {
                flags[i] |= 2;
            }
        }
        let need = cfg.stacked_rows.max(1);
        for (side, run) in [(1u8, 4u8), (2u8, 8u8)] {
            let on: Vec<bool> = flags.iter().map(|f| f & side != 0).collect();
            for (from, to) in stacked_by(&on, need) {
                for f in &mut flags[from..=to] {
                    *f |= run;
                }
            }
        }
    }
    if average > 0.0 {
        for (i, a) in averages.iter().enumerate().take(levels.len()) {
            if *a > 0.0 && *a >= 3.0 * average {
                flags[i] |= 16;
            }
        }
    }
    flags
}

/// Trades counted at each row once grouped as grouped groups them; 0 where none were.
fn grouped_counts(bar: &Bar, step: f64) -> Vec<f64> {
    let mut rows: Vec<(f64, f64)> = Vec::with_capacity(bar.levels.len());
    for (i, (price, _, _)) in bar.levels.iter().enumerate() {
        let at = row_low(bar, *price, step);
        let n = bar.level_extra.get(i).map_or(0.0, |e| e.2 + e.3);
        match rows.last_mut() {
            Some(row) if (row.0 - at).abs() < step * 1e-6 => row.1 += n,
            _ => rows.push((at, n)),
        }
    }
    rows.into_iter().map(|(_, n)| n).collect()
}

/// A fill at the reference's opacity, under the one the reader set.
#[allow(clippy::too_many_arguments)]
fn shade(f: &mut Frame, color: Color, alpha: f64, opacity: f32, x: f32, y: f32, w: f32, h: f32) -> Color {
    let a = (alpha.within(0.0, 1.0) as f32 * opacity * 255.0).round().within(0.0, 255.0) as u8;
    let fill = color.with_alpha(a);
    if w > 0.0 && h > 0.0 {
        f.rect(x, y, w, h, fill);
    }
    fill
}

/// Keep `preferred` when it has >= 3:1 WCAG contrast over the composited cell
/// background; otherwise fall back to `bg.ink()` (near-black or near-white)
/// so numbers stay readable even when candle colours are bright white or lime.
fn cell_ink(bg: Color, preferred: Color) -> Color {
    let lin = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { (((v + 0.055) / 1.055).ln() * 2.4).exp() }
    };
    let lum = |c: Color| 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
    let lb = lum(bg);
    let lf = lum(preferred.over(bg));
    let (hi, lo) = if lf > lb { (lf, lb) } else { (lb, lf) };
    if (hi + 0.05) / (lo + 0.05) >= 3.0 {
        preferred
    } else {
        bg.ink()
    }
}

/// Every column as the reference draws it. Buy and sell colours come from
/// `cfg` (which `Chart` resolves from the active candle colours unless
/// overridden). Numbers are written only where the row is 10 px tall and the
/// cell 60 px wide (Bid x Ask) or 36 px (the rest).
pub fn paint_with(f: &mut Frame, view: &View<'_>, bars: &[(f64, &Bar)], options: Options, step: f64, cfg: &Config) {
    let t = view.theme;
    let mode = options.mode;
    let (buy_c, sell_c) = (cfg.buy_color, cfg.sell_color);
    let opacity = cfg.opacity.within(0.0, 1.0);
    // Only the bars in view, each put onto the screen's rows.
    let kept: Vec<(f32, &Bar)> = bars
        .iter()
        .filter_map(|(logical, bar)| {
            let x = (view.x)(*logical);
            let s = slot_for(x, view.bar_spacing, cfg.candle);
            if bar.levels.is_empty() || s.left + s.width < view.plot.x || s.left > view.plot.right() {
                return None;
            }
            Some((x, *bar))
        })
        .collect();
    let rows: Vec<(f32, Bar)> = kept
        .iter()
        .map(|(x, bar)| {
            let step = if step > 0.0 { own_step(bar, step, cfg.grid) } else { level_step(bar) };
            (*x, grouped(bar, step))
        })
        .collect();
    if !rows.iter().flat_map(|(_, bar)| bar.levels.iter()).any(|(_, buy, sell)| buy + sell > 0.0) {
        return;
    }
    // Numbers are written after every fill, so the table's background would not
    // hide what the bars write: they stop at its top themselves.
    let above = Rect { h: view.plot.h - if options.stats { view.table } else { 0.0 }, ..view.plot };

    // The merged row's height where the scale is, as the reference measures it
    // once for all the bars: the gap between rows, the font, whether numbers fit.
    let merged_px = kept.first().map_or(0.0, |(_, bar)| {
        let at = bar.levels[bar.levels.len() / 2].0;
        ((view.y)(at) - (view.y)(at + step.max(0.0))).abs()
    });
    let device = 1.0 / f.dpr;
    let gap = if merged_px > 4.0 { (f.dpr.round().max(1.0)) / f.dpr } else { 0.0 };
    let font = (merged_px.floor() - 2.0).within(9.0, 11.0);
    let whole = cfg.unit == Unit::Trades;
    let plus = |v: f64| format!("{}{}", if v > 0.0 { "+" } else { "" }, figure(v, whole));
    for ((x, coins), (_, original)) in rows.iter().zip(&kept) {
        let s = slot_for(*x, view.bar_spacing, cfg.candle);
        if s.cells_width < 2.0 || coins.levels.is_empty() {
            continue;
        }
        let step = if step > 0.0 { own_step(original, step, cfg.grid) } else { level_step(original) };
        // The levels in the unit shown; coins per trade from the counts, where there are any.
        let bar = &grouped_for_unit(original, step, cfg.unit, Mode::Split);
        let counts = grouped_counts(original, step);
        let averages: Vec<f64> = coins.levels.iter().zip(&counts).map(|((_, b, s), n)| if *n > 0.0 { (b + s) / n } else { 0.0 }).collect();
        let traded: f64 = counts.iter().sum();
        let bar_average = if traded > 0.0 { coins.levels.iter().map(|(_, b, s)| b + s).sum::<f64>() / traded } else { 0.0 };
        let labels = cfg.display_labels && mode != Mode::Profile && merged_px >= 10.0 && s.cells_width >= if mode == Mode::Split { 60.0 } else { 36.0 };
        let flags = row_flags(&bar.levels, cfg, &averages, bar_average);
        let most = |value: &dyn Fn(f64, f64, usize) -> f64| bar.levels.iter().enumerate().map(|(i, (_, b, s))| value(*b, *s, i)).fold(0.0_f64, f64::max).max(f64::MIN_POSITIVE);
        let average = |i: usize| averages.get(i).copied().unwrap_or(0.0);
        let max_side = most(&|b, s, _| b.max(s));
        let max_delta = most(&|b, s, _| (b - s).abs());
        let max_total = most(&|b, s, _| b + s);
        let max_avg = most(&|_, _, i| average(i));
        let max_running = {
            let mut run = 0.0_f64;
            bar.levels.iter().map(|(_, b, s)| {
                run += b - s;
                run.abs()
            }).fold(0.0_f64, f64::max).max(f64::MIN_POSITIVE)
        };
        // The cells from the slot's edges, snapped to device pixels.
        let l = f.snap(s.cells);
        let w = f.snap(s.cells + s.cells_width) - l;
        let n = f.snap(l + w / 2.0);
        let by_sign = |v: f64| if v >= 0.0 { buy_c } else { sell_c };

        if let Some(back) = cfg.backdrop {
            let (y0, y1) = (f.snap((view.y)(bar.levels[bar.levels.len() - 1].0 + step)), f.snap((view.y)(bar.levels[0].0)));
            let (top, bottom) = (y0.min(y1).max(above.y), y0.max(y1).min(above.bottom()));
            if bottom > top {
                f.rect(l, top, w, bottom - top, back);
            }
        }

        let mut running = 0.0;
        for (i, (price, buy, sell)) in bar.levels.iter().enumerate() {
            running += buy - sell;
            let top = (view.y)(price + step);
            let full = ((view.y)(*price) - top).abs();
            if top + full < above.y || top > above.bottom() {
                continue;
            }
            let y = f.snap(top);
            let h = (f.snap(top + full) - y - gap).max(device);
            let middle = top + full / 2.0;
            let (delta, total) = (buy - sell, buy + sell);
            let bits = if cfg.imbalance { flags[i] } else { flags[i] & 16 };
            let show = labels && h >= 9.0;
            let ink = cfg.font_color;
            let base_bg = cfg.backdrop.unwrap_or(t.background);
            match mode {
                Mode::Split => {
                    let (mut sell_bg, mut buy_bg) = if cfg.shading == Shading::Volume {
                        let sf = shade(f, sell_c, 0.05 + 0.5 * sell / max_side, opacity, l, y, n - l, h);
                        let bf = shade(f, buy_c, 0.05 + 0.5 * buy / max_side, opacity, n, y, l + w - n, h);
                        (sf.over(base_bg), bf.over(base_bg))
                    } else {
                        let df = shade(f, by_sign(delta), 0.07 + 0.45 * (delta.abs() / max_delta).min(1.0), opacity, l, y, w, h);
                        let bg = df.over(base_bg);
                        (bg, bg)
                    };
                    if bits & 2 != 0 {
                        let sf = shade(f, sell_c, 0.6, opacity, l, y, n - l, h);
                        sell_bg = sf.over(sell_bg);
                    }
                    if bits & 1 != 0 {
                        let bf = shade(f, buy_c, 0.6, opacity, n, y, l + w - n, h);
                        buy_bg = bf.over(buy_bg);
                    }
                    if show {
                        f.text(n - 5.0, middle, figure(*sell, whole), cell_ink(sell_bg, ink), Align::Right, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(if bits & 2 != 0 { 700 } else { 500 });
                        f.text(n + 5.0, middle, figure(*buy, whole), cell_ink(buy_bg, ink), Align::Left, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(if bits & 1 != 0 { 700 } else { 500 });
                    }
                }
                Mode::Delta | Mode::Ladder => {
                    let (value, loudest) = if mode == Mode::Ladder { (running, max_running) } else { (delta, max_delta) };
                    let fill = shade(f, by_sign(value), 0.07 + 0.5 * (value.abs() / loudest).min(1.0), opacity, l, y, w, h);
                    if show {
                        f.text(n, middle, plus(value), cell_ink(fill.over(base_bg), ink), Align::Center, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(if bits & 3 != 0 { 700 } else { 500 });
                    }
                }
                Mode::Total => {
                    let fill = shade(f, ACCENT, 0.07 + 0.5 * total / max_total, opacity, l, y, w, h);
                    if show {
                        f.text(n, middle, figure(total, whole), cell_ink(fill.over(base_bg), ink), Align::Center, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(500);
                    }
                }
                Mode::Cluster => {
                    // A bar across the cell as long as the row was busy, in the side that took more;
                    // its volume on it or just past it, wherever it fits whole.
                    let length = w * (total / max_total).min(1.0) as f32;
                    let fill = shade(f, by_sign(delta), 0.6, opacity, l, y, length, h);
                    if cfg.display_labels {
                        let text = figure(total, whole);
                        if let Some((on, size)) = on_or_past(view, &text, length, w, full) {
                            let text_ink = if on { cell_ink(fill.over(base_bg), ink) } else { cell_ink(base_bg, ink) };
                            f.text(if on { l } else { l + length } + 3.0, middle, text, text_ink, Align::Left, Baseline::Middle, size, None, Some(above));
                        }
                    }
                }
                Mode::AvgSize => {
                    let avg = average(i);
                    let fill = shade(f, ACCENT, 0.07 + 0.5 * (avg / max_avg).min(1.0), opacity, l, y, w, h);
                    if show {
                        f.text(n, middle, figure(avg, false), cell_ink(fill.over(base_bg), ink), Align::Center, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(500);
                    }
                }
                Mode::Profile => {
                    // Sold out to the left of the middle, bought out to the right, each against the bar's busiest side.
                    let half = w / 2.0 - 1.0;
                    let (sold, bought) = ((sell / max_side) as f32 * half, (buy / max_side) as f32 * half);
                    shade(f, sell_c, if bits & 2 != 0 { 1.0 } else { 0.6 }, opacity, n - 1.0 - sold, y, sold, h);
                    shade(f, buy_c, if bits & 1 != 0 { 1.0 } else { 0.6 }, opacity, n + 1.0, y, bought, h);
                }
                Mode::DeltaProfile => {
                    let length = ((delta.abs() / max_delta) as f32 * w).max(gap.max(1.0));
                    let fill = shade(f, by_sign(delta), if bits & 3 != 0 { 0.95 } else { 0.6 }, opacity, l, y, length, h);
                    if show {
                        f.text(l + 4.0, middle, plus(delta), cell_ink(fill.over(base_bg), ink), Align::Left, Baseline::Middle, font, None, Some(above));
                        f.weigh_last(500);
                    }
                }
            }
            // A run of imbalances: a strip at the cell's edge, buying at the right, selling at the left.
            if bits & 4 != 0 {
                shade(f, buy_c, 1.0, opacity, l + w - 2.0, y, 2.0, h);
            }
            if bits & 8 != 0 {
                shade(f, sell_c, 1.0, opacity, l, y, 2.0, h);
            }
            // Trades three times the bar's average size, where the large-trade cells are on.
            if cfg.large_trades && bits & 16 != 0 && h >= 4.0 {
                f.circle(l + w - 4.0, y + (h / 2.0).min(4.0), 2.0, ACCENT);
            }
        }

        // The row that traded most, framed.
        if cfg.poc {
            if let Some(i) = busiest(&bar.levels) {
                let price = bar.levels[i].0;
                let top = f.snap((view.y)(price + step));
                let h = (f.snap((view.y)(price)) - top - gap).max(device);
                if top + h >= above.y && top <= above.bottom() {
                    if h >= 3.0 {
                        f.stroke_rect(l + 0.5, top + 0.5, w - 1.0, h - 1.0, 1.0, t.text);
                    } else {
                        f.rect(l, top, w, 1.0, t.text);
                    }
                }
            }
        }
        // The value area, a strip just right of the cells.
        if options.value_area {
            if let Some((low, high)) = value_area_at(&bar.levels, cfg.va_pct / 100.0) {
                let (y0, y1) = ((view.y)(bar.levels[high].0 + step), (view.y)(bar.levels[low].0));
                f.rect(l + w + 1.0, y0.min(y1), 2.0, (y1 - y0).abs(), t.text);
            }
        }
        // The bar's delta over its top row, where the bars are wide enough to carry
        // it and the strip of totals under the bars does not already say it.
        if !options.stats && view.bar_spacing > 30.0 && merged_px > 0.0 {
            let delta: f64 = bar.levels.iter().map(|(_, b, s)| b - s).sum();
            let size = (1.2 * merged_px).min(view.bar_spacing / 3.0).min(13.0).max(10.0);
            let y = (view.y)(bar.levels[bar.levels.len() - 1].0 + step) - 3.0;
            if y - size >= above.y && y <= above.bottom() {
                f.text(*x, y, compact(delta), by_sign(delta), Align::Center, Baseline::Bottom, size, None, Some(above));
                f.weigh_last(600);
            }
        }
    }

    // Every visible bar summed by price, against the right edge: where the
    // screen as a whole traded, which no single column can say.
    if options.profile && step > 0.0 {
        let mut summed: Vec<(f64, f64, f64)> = Vec::new();
        for (_, bar) in &rows {
            for (price, buy, sell) in &bar.levels {
                match summed.iter_mut().find(|(p, _, _)| (p - price).abs() < step / 2.0) {
                    Some(row) => {
                        row.1 += buy;
                        row.2 += sell;
                    }
                    None => summed.push((*price, *buy, *sell)),
                }
            }
        }
        let loudest = summed.iter().map(|(_, buy, sell)| buy + sell).fold(0.0_f64, f64::max);
        let room = view.plot.w * PROFILE_SHARE;
        for (price, buy, sell) in &summed {
            let (top, drawn) = ((view.y)(price + step), (row_height(view, *price, step) - 0.5).max(MIN_ROW));
            if top + drawn < above.y || top > above.bottom() || loudest <= 0.0 {
                continue;
            }
            // Sold and bought side by side from the right edge, the sold part outermost.
            let whole = (room * ((buy + sell) / loudest) as f32).max(1.0);
            let sold = whole * (sell / (buy + sell).max(f64::MIN_POSITIVE)) as f32;
            f.rect(view.plot.right() - whole, top, whole - sold, drawn, buy_c.with_alpha(150));
            f.rect(view.plot.right() - sold, top, sold, drawn, sell_c.with_alpha(150));
            let text = short(buy + sell);
            if let Some((on, size)) = on_or_past(view, &text, whole, room, row_height(view, *price, step)) {
                let outer = if sold > 0.0 { sell_c } else { buy_c };
                let (to, ink) = if on { (view.plot.right(), cell_ink(outer.with_alpha(150).over(t.background), t.text)) } else { (view.plot.right() - whole, t.text) };
                f.text(to - 3.0, top + drawn / 2.0, text, ink, Align::Right, Baseline::Middle, size, None, Some(above));
            }
        }
    }

    if options.stats {
        table(f, view, bars, &kept, cfg);
    }
}

/// The size a number is written at in a cell `room` wide in a row `row` tall:
/// as big as the row allows, small enough to fit across — or none, where it
/// would be too small to read.
fn fitted(view: &View<'_>, text: &str, room: f32, row: f32) -> Option<f32> {
    fitted_up_to(view, text, room, row, (row * 0.62).min(11.0))
}

/// The same, with the biggest it may be written at given.
fn fitted_up_to(view: &View<'_>, text: &str, room: f32, row: f32, largest: f32) -> Option<f32> {
    let size = largest.min((room - 4.0) / (text.chars().count().max(1) as f32 * char_share(view)));
    (row >= NUMBER_HEIGHT && size >= SMALLEST_NUMBER).then_some(size)
}

/// The font's character width for its size, as the chart measured it.
fn char_share(view: &View<'_>) -> f32 {
    if view.theme.font_px > 0.0 { view.char_width / view.theme.font_px } else { 0.6 }
}

/// Where a volume is written against its bar, `bar` wide in a space `room`
/// wide: on the bar or past its end, whichever holds it bigger, so it sits on
/// one colour whole. Whether on the bar, and the size — or none, without room.
fn on_or_past(view: &View<'_>, text: &str, bar: f32, room: f32, row: f32) -> Option<(bool, f32)> {
    match (fitted(view, text, bar, row), fitted(view, text, room - bar, row)) {
        (Some(on), Some(past)) if past > on => Some((false, past)),
        (Some(on), _) => Some((true, on)),
        (None, past) => past.map(|size| (false, size)),
    }
}

/// A figure as the reference writes it in the strip and on the card: B and M
/// with two decimals, K with one from ten thousand and two under, whole from a
/// hundred (or always, for counts), then one, two, or two figures.
pub fn figure(v: f64, whole: bool) -> String {
    let a = v.abs();
    let sign = if v < 0.0 { "-" } else { "" };
    if a >= 1e9 {
        format!("{sign}{:.2}B", a / 1e9)
    } else if a >= 1e6 {
        format!("{sign}{:.2}M", a / 1e6)
    } else if a >= 1e4 {
        format!("{sign}{:.1}K", a / 1e3)
    } else if a >= 1e3 {
        format!("{sign}{:.2}K", a / 1e3)
    } else if whole || a >= 100.0 {
        format!("{sign}{a:.0}")
    } else if a >= 10.0 {
        format!("{sign}{a:.1}")
    } else if a >= 1.0 {
        format!("{sign}{a:.2}")
    } else if a > 0.0 {
        let digits = (2 - (a.log10().floor() as i32) - 1).max(0) as usize;
        let text = format!("{a:.digits$}");
        let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text };
        format!("{sign}{text}")
    } else {
        "0".to_string()
    }
}

/// A bar's delta as the reference writes it over the bar: one decimal under a
/// hundred of a unit (K, M, B), none past it, trailing zeros dropped.
pub fn compact(v: f64) -> String {
    let a = v.abs();
    let trim = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if a >= 1e9 {
        format!("{}B", trim(format!("{:.*}", if a >= 1e11 { 0 } else { 1 }, v / 1e9)))
    } else if a >= 1e6 {
        format!("{}M", trim(format!("{:.*}", if a >= 1e8 { 0 } else { 1 }, v / 1e6)))
    } else if a >= 1e3 {
        format!("{}K", trim(format!("{:.*}", if a >= 1e5 { 0 } else { 1 }, v / 1e3)))
    } else {
        trim(format!("{:.*}", if a >= 100.0 { 0 } else if a >= 10.0 { 1 } else { 2 }, v))
    }
}

/// What a bar came to in the unit shown: bought, sold, its trades (None where
/// the data has no counts) and coins a trade.
fn totals(bar: &Bar, unit: Unit) -> (f64, f64, Option<f64>, f64) {
    let (mut buy, mut sell, mut trades, mut coins, mut counted) = (0.0, 0.0, 0.0, 0.0, false);
    for (i, &(price, b, s)) in bar.levels.iter().enumerate() {
        let extra = bar.level_extra.get(i).copied();
        let (ub, us) = match unit {
            Unit::Coin => (b, s),
            Unit::Usd => extra.map_or((b * price, s * price), |e| (e.0, e.1)),
            Unit::Trades => extra.map_or((0.0, 0.0), |e| (e.2, e.3)),
        };
        buy += ub;
        sell += us;
        coins += b + s;
        if let Some(e) = extra {
            counted = true;
            trades += e.2 + e.3;
        }
    }
    (buy, sell, counted.then_some(trades), if trades > 0.0 { coins / trades } else { 0.0 })
}

/// What each bar came to, in a strip along the foot of the plot: a row a figure,
/// a cell a bar, shaded by its share of the loudest on screen (a fixed share for
/// the running delta, the trades and the size), the figures written where the
/// bars stand 44 px apart, the rows named in boxes over the left edge. The
/// running delta starts each UTC day, counted from the day's first bar even
/// where that is off screen (600 bars back at most).
fn table(f: &mut Frame, view: &View<'_>, all: &[(f64, &Bar)], shown: &[(f32, &Bar)], cfg: &Config) {
    let t = view.theme;
    let names = table_rows(cfg);
    let row = view.table / names.len() as f32;
    let top = view.plot.bottom() - view.table;
    f.rect(view.plot.x, top, view.plot.w, view.table, t.background.with_alpha(230));
    f.hline(view.plot.x, view.plot.right(), top, 1.0, t.border);
    // A grip in the middle of the top edge: it is there to be dragged.
    f.rect(view.plot.x + view.plot.w / 2.0 - 14.0, top - 1.0, 28.0, 3.0, t.text.with_alpha(110));
    let whole = cfg.unit == Unit::Trades;
    let interval = all.windows(2).map(|w| w[1].1.time - w[0].1.time).filter(|d| *d > 0).min().unwrap_or(0);
    let daily = interval > 0 && interval < 86_400_000;
    let day_of = |time: i64| time.div_euclid(86_400_000);
    let delta_of = |bar: &Bar| {
        let (b, s, _, _) = totals(bar, cfg.unit);
        b - s
    };
    // The running delta from the start of the first shown bar's day.
    let mut running = 0.0;
    let mut day = i64::MIN;
    if let Some((_, first)) = shown.first() {
        day = day_of(first.time);
        if daily {
            let reach = first.time - 600 * interval;
            running = all.iter().filter(|(_, b)| b.time < first.time && b.time >= reach && day_of(b.time) == day).map(|(_, b)| delta_of(b)).sum();
        }
    }
    let figures: Vec<(f32, f64, f64, f64, f64, Option<f64>, f64)> = shown
        .iter()
        .map(|(x, bar)| {
            let (buy, sell, trades, avg) = totals(bar, cfg.unit);
            if daily && day_of(bar.time) != day {
                running = 0.0;
                day = day_of(bar.time);
            }
            running += buy - sell;
            (*x, buy, sell, buy + sell, running, trades, avg)
        })
        .collect();
    let loudest_volume = figures.iter().map(|v| v.3).fold(0.0_f64, f64::max);
    let loudest_delta = figures.iter().map(|v| (v.1 - v.2).abs()).fold(0.0_f64, f64::max);
    // Uniform pinned left column for row labels so every row aligns cleanly and
    // scrolling bar figures never collide with or paint on top of the row names.
    let show_labels = row >= 10.0;
    let label_size = 11.0_f32.min((row - 2.0).max(8.0));
    let max_chars = names.iter().map(|n| n.chars().count()).max().unwrap_or(6) as f32;
    let label_w = if show_labels {
        (max_chars * char_share(view) * label_size + 18.0).ceil().clamp(66.0, (view.plot.w * 0.35).max(66.0))
    } else {
        0.0
    };
    let label_clip = Rect { x: view.plot.x, y: top, w: label_w, h: view.table };
    let data_x = view.plot.x + label_w;
    let data_clip = Rect { x: data_x, y: top, w: (view.plot.right() - data_x).max(0.0), h: view.table };
    let written = view.bar_spacing >= 44.0;
    for &(x, buy, sell, volume, running, trades, avg) in &figures {
        let delta = buy - sell;
        let pct = if volume != 0.0 { delta / volume * 100.0 } else { 0.0 };
        let plus = |v: f64| if v > 0.0 { "+" } else { "" };
        let cells: Vec<(String, Option<f64>, f64)> = names
            .iter()
            .map(|name| match *name {
                "Volume" => (figure(volume, whole), None, volume / if loudest_volume > 0.0 { loudest_volume } else { 1.0 }),
                "Delta" => (format!("{}{}", plus(delta), figure(delta, whole)), Some(delta), delta.abs() / if loudest_delta > 0.0 { loudest_delta } else { 1.0 }),
                "Delta %" => (format!("{}{:.1}%", plus(pct), pct), Some(pct), pct.abs() / 30.0),
                "Cum. delta" => (format!("{}{}", plus(running), figure(running, whole)), Some(running), 0.5),
                "Trades" => (trades.map_or("—".to_string(), |n| figure(n, true)), None, 0.25),
                "Avg size" => (if avg != 0.0 { figure(avg, false) } else { "—".to_string() }, None, 0.25),
                _ => (if sell > 0.0 { format!("{:.2}", buy / sell) } else { "—".to_string() }, Some(delta), (delta.abs() / if volume != 0.0 { volume } else { 1.0 } * 3.0).min(1.0)),
            })
            .collect();
        let (left, width) = (x - view.bar_spacing / 2.0 + 1.0, view.bar_spacing - 2.0);
        let c_left = left.max(data_x);
        let c_right = (left + width).min(view.plot.right());
        if c_right <= c_left {
            continue;
        }
        let vis_w = c_right - c_left;
        let center_x = left + width / 2.0;
        let draw_text = written && center_x >= data_x + 4.0 && vis_w >= 20.0;
        for (r, (text, sign, share)) in cells.into_iter().enumerate() {
            let y = top + r as f32 * row;
            let color = match sign {
                None => t.text,
                Some(v) if v >= 0.0 => cfg.buy_color,
                Some(_) => cfg.sell_color,
            };
            let alpha = ((0.08 + 0.42 * share.min(1.0)) * 255.0) as u8;
            let fill = color.with_alpha(alpha);
            f.rect(c_left, y + 1.0, vis_w, (row - 2.0).max(1.0), fill);
            if draw_text {
                if let Some(size) = fitted_up_to(view, &text, width, row, 11.0) {
                    let ink = cell_ink(fill.over(t.background), t.text);
                    f.text(center_x, y + row / 2.0, text, ink, Align::Center, Baseline::Middle, size, None, Some(data_clip));
                    f.weigh_last(500);
                }
            }
        }
    }
    // Pinned left label column: opaque background, clean vertical separator, aligned row names.
    if show_labels {
        f.rect(view.plot.x, top + 1.0, label_w, (view.table - 1.0).max(0.0), t.background);
        f.vline(data_x, top, view.plot.bottom(), 1.0, t.border);
        for (r, name) in names.iter().enumerate() {
            let y = top + r as f32 * row;
            if r > 0 {
                f.hline(view.plot.x, data_x, y, 1.0, t.border.with_alpha(95));
            }
            f.text(view.plot.x + 8.0, y + row / 2.0, (*name).to_string(), t.text.with_alpha(230), Align::Left, Baseline::Middle, label_size, None, Some(label_clip));
            f.weigh_last(500);
        }
    }
}

/// The rows holding `VALUE_AREA` of a bar's volume, taken from the busiest
/// level outwards, a neighbour at a time — the way every platform builds it.
/// Returns the lowest and highest row of that band.
fn value_area(levels: &[(f64, f64, f64)]) -> Option<(usize, usize)> {
    value_area_at(levels, VALUE_AREA)
}

/// The rows holding share of a bar's volume, grown from the busiest level outwards.
pub fn value_area_at(levels: &[(f64, f64, f64)], share: f64) -> Option<(usize, usize)> {
    let share = if share > 0.0 && share <= 1.0 { share } else { VALUE_AREA };
    let weights: Vec<f64> = levels.iter().map(|(_, buy, sell)| buy + sell).collect();
    if weights.iter().copied().sum::<f64>() <= 0.0 {
        return None;
    }
    let poc = busiest(levels)?;
    Some(muara_core::value_area::value_area(&weights, poc, share))
}

/// Runs of STACKED or more imbalances on the same side, as index ranges.
#[cfg(test)]
fn stacked(flags: &[bool]) -> Vec<(usize, usize)> {
    stacked_by(flags, STACKED)
}

/// Runs of need or more flags in a row, as index ranges.
fn stacked_by(flags: &[bool], need: usize) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (i, on) in flags.iter().chain(std::iter::once(&false)).enumerate() {
        match (*on, start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                if i - from >= need {
                    runs.push((from, i - 1));
                }
                start = None;
            }
            _ => {}
        }
    }
    runs
}

/// How tall one level stands on screen, measured at the price it sits at.
fn row_height(view: &View<'_>, price: f64, step: f64) -> f32 {
    ((view.y)(price) - (view.y)(price + step)).abs().max(MIN_ROW)
}

/// The gap between levels, which is the market's own step wherever two levels
/// are neighbours — a bar that traded at four prices in a row says so itself.
pub(crate) fn level_step(bar: &Bar) -> f64 {
    let mut step = f64::MAX;
    for pair in bar.levels.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        if gap > 0.0 && gap < step {
            step = gap;
        }
    }
    if step == f64::MAX {
        1.0
    } else {
        step
    }
}

/// CoinGlass Legend row merge step: selects the smallest factor from
/// `[1, 2, 5, 10, 20, 50, 100]` (or fixed `row_merge > 0`) so each row meets
/// Legend's pixel target (13 px when labels shown, 6 px profile, 3 px compact).
pub fn merge_step(y: &dyn Fn(f64) -> f32, at: f64, base_step: f64, row_merge: u32, labels: bool, mode: Mode, cells_width: f32) -> f64 {
    let base = if base_step > 0.0 { base_step } else { 1.0 };
    if row_merge > 0 {
        return base * f64::from(row_merge);
    }
    // The reference: rows 13 px tall where numbers are written, 6 px for a
    // profile view with a cell 30 px wide, 3 px otherwise; the smallest of its
    // factors that reaches that.
    let target = if labels {
        13.0
    } else if matches!(mode, Mode::Profile | Mode::DeltaProfile) && cells_width >= 30.0 {
        6.0
    } else {
        3.0
    };
    let row = ((y)(at) - (y)(at + base)).abs();
    if !(row > 0.0) {
        return base * 5000.0;
    }
    let need = target / row;
    let factor = [1.0_f32, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0].into_iter().find(|f| *f >= need).unwrap_or(5000.0);
    base * f64::from(factor)
}

/// Converts a bar's levels into the active `Unit` (`Coin`, `Usd`, `Trades`) and
/// groups onto `step`.
pub fn grouped_for_unit(bar: &Bar, step: f64, unit: Unit, mode: Mode) -> Bar {
    let mut rows: Vec<(f64, f64, f64, f64, f64, f64, f64)> = Vec::with_capacity(bar.levels.len());
    for (idx, &(price, buy, sell)) in bar.levels.iter().enumerate() {
        let extra = bar.level_extra.get(idx).copied().unwrap_or((buy * price, sell * price, 0.0, 0.0));
        let at = if step > 0.0 { row_low(bar, price, step) } else { price };
        match rows.last_mut() {
            Some(r) if (r.0 - at).abs() < step.max(1e-9) * 1e-6 => {
                r.1 += buy;
                r.2 += sell;
                r.3 += extra.0;
                r.4 += extra.1;
                r.5 += extra.2;
                r.6 += extra.3;
            }
            _ => rows.push((at, buy, sell, extra.0, extra.1, extra.2, extra.3)),
        }
    }
    let levels = rows
        .into_iter()
        .map(|(p, b, s, bu, su, bc, sc)| {
            if mode == Mode::AvgSize {
                let cnt = bc + sc;
                let avg = if cnt > 0.0 { (b + s) / cnt } else { b + s };
                return (p, avg * 0.5, avg * 0.5);
            }
            match unit {
                Unit::Coin => (p, b, s),
                Unit::Usd => (p, bu, su),
                Unit::Trades => (p, bc, sc),
            }
        })
        .collect();
    Bar { levels, level_extra: Vec::new(), ..bar.clone() }
}

/// Computes Legend Alt+D Footprint Detail Card JSON for `bar`.
pub fn bar_detail_json(bar: &Bar, step: f64, mode: Mode, cfg: Config) -> String {
    let g = grouped_for_unit(bar, step.max(1e-9), cfg.unit, mode);
    let (buy, sell) = g.levels.iter().fold((0.0, 0.0), |(b, s), l| (b + l.1, s + l.2));
    let vol = buy + sell;
    let delta = buy - sell;
    let delta_pct = if vol > 0.0 { delta / vol * 100.0 } else { 0.0 };
    let trades: f64 = bar.level_extra.iter().map(|e| e.2 + e.3).sum();
    let avg_size = if trades > 0.0 { vol / trades } else { 0.0 };
    let poc = busiest(&g.levels).map_or(0.0, |i| g.levels[i].0);
    let (va_lo, va_hi) = value_area(&g.levels).map_or((0.0, 0.0), |(lo, hi)| (g.levels[lo].0, g.levels[hi].0));
    let mut imb_buy = 0usize;
    let mut imb_sell = 0usize;
    for (i, l) in g.levels.iter().enumerate() {
        if i > 0 && l.1 > 0.0 && l.1 >= cfg.imbalance_min && l.1 >= cfg.imbalance_ratio * g.levels[i - 1].2 {
            imb_buy += 1;
        }
        if i + 1 < g.levels.len() && l.2 > 0.0 && l.2 >= cfg.imbalance_min && l.2 >= cfg.imbalance_ratio * g.levels[i + 1].1 {
            imb_sell += 1;
        }
    }
    let unfin_top = g.levels.last().is_some_and(|l| l.1 > 0.0 && l.2 > 0.0);
    let unfin_bot = g.levels.first().is_some_and(|l| l.1 > 0.0 && l.2 > 0.0);
    format!(
        "{{\"time\":{},\"volume\":{},\"delta\":{},\"deltaPct\":{},\"buy\":{},\"sell\":{},\"trades\":{},\"avgSize\":{},\"poc\":{},\"vaLow\":{},\"vaHigh\":{},\"imbBuy\":{},\"imbSell\":{},\"unfinTop\":{},\"unfinBot\":{}}}",
        bar.time, vol, delta, delta_pct, buy, sell, trades.round(), avg_size, poc, va_lo, va_hi, imb_buy, imb_sell, unfin_top, unfin_bot
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar() -> Bar {
        Bar { time: 0, levels: vec![(100.0, 1.0, 4.0), (101.0, 2.0, 1.0), (102.0, 8.0, 0.5)], ..Default::default() }
    }

    #[test]
    fn a_number_is_short_enough_for_the_cell_it_sits_in() {
        // Three figures, whatever the size: 1,240 is 1.24K, not a bare 1K.
        assert_eq!(short(1_240.0), "1.24K");
        assert_eq!(short(12_400.0), "12.4K");
        assert_eq!(short(124_000.0), "124K");
        assert_eq!(short(1_240_000.0), "1.24M");
        assert_eq!(short(999.6), "1.00K", "rounding up into the next unit writes it in that unit");
        assert_eq!(short(142.0), "142");
        assert_eq!(short(14.2), "14.2");
        assert_eq!(short(4.25), "4.25");
        assert_eq!(short(0.37), "0.37");
        assert_eq!(short(0.004), "0.004", "a few thousandths of a coin still says something");
        assert_eq!(short(0.0004), "0");
        assert_eq!(short(-3.0), "-3.00", "a delta that lost its minus would say the opposite");
        // As the reference writes them in the cells and the strip (eK), and over a bar (tp).
        assert_eq!([figure(12.051, false), figure(1234.0, false), figure(12_345.0, false), figure(0.073, false)], ["12.1", "1.23K", "12.3K", "0.073"]);
        assert_eq!([figure(5.0, true), figure(-3.0, false), figure(0.0, false), figure(2_500_000.0, false)], ["5", "-3.00", "0", "2.50M"]);
        assert_eq!([compact(-370.25), compact(57.2), compact(1240.0), compact(2.0), compact(4.02)], ["-370", "57.2", "1.2K", "2", "4.02"]);
    }

    #[test]
    fn the_step_between_levels_is_the_market_s_own() {
        assert!((level_step(&bar()) - 1.0).abs() < f64::EPSILON);
        assert!((level_step(&Bar { time: 0, levels: vec![(100.0, 1.0, 1.0), (100.5, 1.0, 1.0)], ..Default::default() }) - 0.5).abs() < f64::EPSILON);
        assert!((level_step(&Bar { time: 0, levels: vec![(100.0, 1.0, 1.0)], ..Default::default() }) - 1.0).abs() < f64::EPSILON, "one level alone has no gap to measure");
    }

    /// A cell is as tall as its own level is on screen — never as tall as the
    /// chart. Measuring the step from price zero said otherwise on a scale
    /// where zero is nowhere near, and painted a bar over the whole plot.
    #[test]
    fn a_cell_is_as_tall_as_its_level_even_where_zero_is_nowhere_near() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        // A logarithmic scale over prices around 84,000, as a chart of BTC has.
        let y = |p: f64| 300.0 - ((p.ln() - 84_000f64.ln()) * 100_000.0) as f32;
        let bar = Bar { time: 0, levels: vec![(84_000.0, 1.0, 2.0), (84_001.0, 3.0, 1.0), (84_002.0, 2.0, 2.0)], ..Default::default() };
        let view = View { plot, bar_spacing: 30.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        // A dollar at 84,000 is about a pixel on this scale, so every vertex
        // sits within a few pixels of the levels — not spread over the plot.
        let ys: Vec<f32> = f.positions.chunks_exact(2).map(|p| p[1]).collect();
        let (top, bottom) = (ys.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MIN, f32::max));
        assert!(bottom - top < 20.0, "the column stands where its levels are, not over the whole chart: {top} to {bottom}");
    }

    #[test]
    fn a_minute_that_traded_at_one_price_is_still_drawn() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 30.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        // One row, because the grid the screen shares is coarser than the
        // minute's own range. It is still a minute that traded.
        let bar = Bar { time: 0, levels: vec![(100.0, 2.0, 1.0)], ..Default::default() };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        assert!(f.vertex_count() > 0, "a hole where there was trade is worse than a coarse row");
    }

    #[test]
    fn a_number_takes_the_colour_that_reads_over_its_own_cell() {
        // The reference writes every number in the font colour, whatever the cell beneath.
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let bar = Bar { time: 0, levels: vec![(100.0, 100.0, 0.02), (101.0, 0.02, 0.02)], ..Default::default() };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        let colour_of = |text: &str| f.texts.iter().find(|t| t.text == text).map(|t| t.color);
        let ink = Config::default().font_color;
        assert_eq!(colour_of("100"), Some(ink));
        assert_eq!(colour_of("0.02"), Some(ink));
    }

    #[test]
    fn an_imbalanced_number_is_written_bold_the_rest_at_medium() {
        // Ten bought against one sold a row beneath: the buyers' number at 700, as the reference writes it.
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let bar = Bar { time: 0, levels: vec![(100.0, 1.0, 1.0), (101.0, 10.0, 1.0)], ..Default::default() };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        let weight_of = |text: &str| f.texts.iter().filter(|t| t.text == text).map(|t| t.weight).collect::<Vec<_>>();
        assert_eq!(weight_of("10.0"), vec![700], "bought into the row beneath, three times over");
        assert!(weight_of("1.00").iter().all(|w| *w == 500), "{:?}", weight_of("1.00"));
    }

    /// Cells take the footprint's own colours, never the candles': white candles must not paint white cells.
    #[test]
    fn cells_take_the_footprint_colours_whatever_the_candles() {
        let theme = Theme { bull: Color::hex(0xffffff), bear: Color::hex(0xffffff), ..Theme::default() };
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        paint(&mut f, &view, &[(0.0, &bar())], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        let cfg = Config::default();
        let colours: Vec<(u8, u8, u8)> = f.colors.chunks_exact(4).map(|c| (c[0], c[1], c[2])).collect();
        let tinted = |c: Color| colours.iter().any(|&(r, g, b)| (r, g, b) == (c.r, c.g, c.b));
        assert!(tinted(cfg.buy_color) && tinted(cfg.sell_color), "the cells are in the footprint's buy and sell colours");
    }

    /// Bid x Ask shaded by delta: the whole row in the side that took more, at 0.07 + 0.45 of its share of the bar's largest delta.
    #[test]
    fn a_row_is_shaded_by_its_delta_against_the_bar_s_largest() {
        let cfg = Config::default();
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        // Deltas -3, +1, +7.5: the top row is the loudest, the bottom sold more.
        let options = Options { mode: Mode::Split, value_area: false, stats: false, profile: false };
        paint_with(&mut f, &view, &[(0.0, &bar())], options, 1.0, &Config { imbalance: false, poc: false, ..cfg });
        let alphas: Vec<(u8, u8, u8, u8)> = f.colors.chunks_exact(4).map(|c| (c[0], c[1], c[2], c[3])).collect();
        let full = ((0.07 + 0.45) * 255.0_f64).round() as u8;
        assert!(alphas.iter().any(|&(r, g, b, a)| (r, g, b) == (cfg.buy_color.r, cfg.buy_color.g, cfg.buy_color.b) && a == full), "the loudest row at full strength");
        let sold = ((0.07 + 0.45 * 3.0 / 7.5) * 255.0_f64).round() as u8;
        assert!(alphas.iter().any(|&(r, g, b, a)| (r, g, b) == (cfg.sell_color.r, cfg.sell_color.g, cfg.sell_color.b) && a == sold), "the sold row at its share");
    }

    #[test]
    fn the_value_area_grows_from_the_busiest_level_outwards() {
        // A hundred coins: 3, 25, 50, 15, 7. The busiest row holds fifty, and
        // the seventy is reached by taking the busier neighbour, beneath it.
        let levels = vec![(100.0, 2.0, 1.0), (101.0, 13.0, 12.0), (102.0, 25.0, 25.0), (103.0, 8.0, 7.0), (104.0, 4.0, 3.0)];
        assert_eq!(value_area(&levels), Some((1, 2)), "the point of control and the busier side of it");
        assert_eq!(value_area(&[(100.0, 1.0, 1.0)]), Some((0, 0)), "one level is its own value area");
        assert_eq!(value_area(&[(100.0, 0.0, 0.0)]), None, "a bar that traded nothing has none");
    }

    #[test]
    fn three_imbalances_in_a_row_are_a_run_and_two_are_not() {
        assert_eq!(stacked(&[false, true, true, true, false]), vec![(1, 3)]);
        assert_eq!(stacked(&[true, true, false, true, true]), vec![], "two is not a stack");
        assert_eq!(stacked(&[true, true, true, true]), vec![(0, 3)], "and a run to the end is still a run");
        assert_eq!(stacked(&[]), vec![]);
    }

    #[test]
    fn a_side_that_took_far_more_than_the_diagonal_is_an_imbalance() {
        let cfg = Config::default();
        let flags = |levels: &[(f64, f64, f64)], cfg: &Config| row_flags(levels, cfg, &[], 0.0);
        // Ten bought against one sold a row beneath: the buyers paid up, at the default 300 %.
        let bought = [(100.0, 1.0, 1.0), (101.0, 10.0, 1.0), (102.0, 1.0, 1.0)];
        assert_eq!(flags(&bought, &cfg)[1] & 3, 1);
        // Ten sold against one bought a row above: the sellers hit the bid.
        let sold = [(100.0, 1.0, 1.0), (101.0, 1.0, 10.0), (102.0, 1.0, 1.0)];
        assert_eq!(flags(&sold, &cfg)[1] & 3, 2);
        // Evenly matched: nothing, and the edges are never measured against nothing.
        assert!(flags(&[(100.0, 5.0, 1.0), (101.0, 1.0, 1.0), (102.0, 1.0, 5.0)], &cfg).iter().all(|f| f & 3 == 0));
        // Under the minimum the reader set, a ratio says nothing; imbalances off, no marks at all.
        assert_eq!(flags(&sold, &Config { imbalance_min: 20.0, ..cfg })[1] & 2, 0);
        assert!(flags(&sold, &Config { imbalance: false, ..cfg }).iter().all(|f| *f == 0));
        // Three buying rows in a row are a run, marked on each; two are not.
        let run = [(100.0, 0.0, 1.0), (101.0, 9.0, 0.0), (102.0, 9.0, 0.0), (103.0, 9.0, 0.0)];
        let marked = flags(&run, &cfg);
        assert!(marked[1..].iter().all(|f| f & 4 == 4), "{marked:?}");
        assert!(flags(&run[..3], &cfg).iter().all(|f| f & 4 == 0));
        // A row whose trades averaged three times the bar's is a large-trade cell.
        let big = row_flags(&bought, &cfg, &[0.1, 0.9, 0.1], 0.2);
        assert_eq!(big.iter().map(|f| f & 16).collect::<Vec<_>>(), vec![0, 16, 0]);
    }

    #[test]
    fn a_quiet_bar_is_as_legible_as_the_busy_one_beside_it() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 100.0 + l as f32 * 100.0;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 60.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        // One bar trades in hundreds, the next in tenths.
        let busy = Bar { time: 0, levels: vec![(100.0, 400.0, 100.0), (101.0, 50.0, 200.0)], ..Default::default() };
        let quiet = Bar { time: 60_000, levels: vec![(100.0, 0.4, 0.1), (101.0, 0.05, 0.2)], ..Default::default() };
        paint(&mut f, &view, &[(0.0, &busy), (1.0, &quiet)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
        // The strongest cell of each bar carries the same weight on screen.
        let alphas: Vec<u8> = f.colors.chunks_exact(4).map(|c| c[3]).collect();
        let strongest = *alphas.iter().max().unwrap();
        let faintest = *alphas.iter().min().unwrap();
        assert!(strongest > 240, "the loudest level of a bar is filled: {strongest}");
        assert!(faintest >= 55, "and the quietest is still visible, not a wash: {faintest}");
        assert_eq!(alphas.iter().filter(|a| **a > 240).count() % 6, 0, "each bar has its own loudest, filled the same");
    }

    #[test]
    fn each_mode_writes_what_it_is_about() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let wrote = |mode: Mode| {
            let mut f = Frame::default();
            f.begin(400.0, 300.0, 1.0, theme.background);
            let x = |l: f64| 200.0 + l as f32;
            let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
            let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
            paint(&mut f, &view, &[(0.0, &bar())], Options { mode, value_area: false, stats: false, profile: false }, 1.0);
            f.texts.iter().map(|t| t.text.clone()).collect::<Vec<_>>()
        };
        // The lowest level was 1 bought against 4 sold.
        assert!(wrote(Mode::Split).contains(&"4.00".to_string()) && wrote(Mode::Split).contains(&"1.00".to_string()), "both sides of it");
        assert!(wrote(Mode::Delta).contains(&"-3.00".to_string()), "the difference, and which way it went");
        assert!(wrote(Mode::Total).contains(&"5.00".to_string()), "everything that traded there");
        assert!(wrote(Mode::Cluster).contains(&"5.00".to_string()), "and beside its bar, the same");
    }

    #[test]
    fn the_profile_writes_what_traded_at_each_price_on_screen() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 100.0 + l as f32 * 80.0;
        // Seventy pixels to the price, so all three rows are on screen.
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 70.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let (one, two) = (bar(), bar());
        paint(&mut f, &view, &[(0.0, &one), (1.0, &two)], Options { mode: Mode::Delta, value_area: false, stats: false, profile: true }, 1.0);
        // Both bars summed: 10, 6 and 17 by price, against the right edge.
        for total in [10.0, 6.0, 17.0] {
            let text = short(total);
            assert!(f.texts.iter().any(|t| t.text == text && t.x > plot.right() - plot.w * PROFILE_SHARE), "{text} by the edge");
        }
    }

    #[test]
    fn a_cluster_number_sits_wholly_on_its_bar_or_wholly_past_it() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        paint(&mut f, &view, &[(0.0, &bar())], Options { mode: Mode::Cluster, value_area: false, stats: false, profile: false }, 1.0);
        let s = slot(200.0, 80.0);
        let loudest = bar().levels.iter().map(|(_, b, s)| b + s).fold(0.0_f64, f64::max);
        for (_, buy, sell) in &bar().levels {
            let text = short(buy + sell);
            let written = f.texts.iter().find(|t| t.text == text).expect("every level writes its volume");
            let end = s.cells + s.cells_width * ((buy + sell) / loudest) as f32;
            let width = text.chars().count() as f32 * 6.0 / theme.font_px * written.size;
            let on = written.x + width <= end + 0.5;
            let past = written.x >= end;
            assert!(on || past, "{text} straddles the end of its bar: x {} width {width} end {end}", written.x);
        }
    }

    #[test]
    fn a_wide_bar_carries_its_numbers_and_a_narrow_one_only_its_cells() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let paint_at = |spacing: f32| {
            let mut f = Frame::default();
            f.begin(400.0, 300.0, 1.0, theme.background);
            let x = |l: f64| 200.0 + l as f32;
            // A hundred pixels to the price, so the rows are tall.
            let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
            let view = View { plot, bar_spacing: spacing, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
            paint(&mut f, &view, &[(0.0, &bar())], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0);
            f
        };
        let wide = paint_at(80.0);
        assert!(wide.texts.iter().any(|t| t.text == "8.00"), "the loudest level writes what it was");
        assert!(wide.texts.len() >= 6, "both sides of every level: {:?}", wide.texts.len());

        // Narrow, the cells stay and the numbers go: 20 px leaves a 12 px cell.
        let narrow = paint_at(20.0);
        assert!(narrow.texts.is_empty(), "no numbers in a 12 px cell: {:?}", narrow.texts.iter().map(|t| &t.text).collect::<Vec<_>>());
        assert!(narrow.vertex_count() > 0, "the cells are still there");
        // Too narrow for a cell at all: nothing.
        assert_eq!(paint_at(8.0).vertex_count(), 0);
    }

    #[test]
    fn rows_join_onto_round_steps_and_keep_every_coin() {
        let bar = Bar { time: 0, levels: vec![(100.0, 1.0, 2.0), (101.0, 3.0, 0.5), (102.0, 0.25, 4.0), (103.0, 1.0, 1.0)], max_delta: 2.0, min_delta: -3.0, ..Default::default() };
        let joined = grouped(&bar, 2.0);
        assert_eq!(joined.levels, vec![(100.0, 4.0, 2.5), (102.0, 1.25, 5.0)]);
        assert_eq!((joined.max_delta, joined.min_delta), (2.0, -3.0), "the bar's own figures go with it");
    }

    #[test]
    fn fitted_rows_are_the_finest_round_grouping_that_reads() {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // Ten pixels to the dollar: one dollar is ten, two are twenty.
        let y = |p: f64| 1000.0 - p as f32 * 10.0;
        assert!(near(row_step(&y, 100.0, 1.0, true), 2.0));
        assert!(near(row_step(&y, 100.0, 0.1, true), 2.0), "from a finer grid, the same round step");
        // Half a pixel to the dollar: fifty a row.
        let y = |p: f64| 1000.0 - p as f32 * 0.5;
        assert!(near(row_step(&y, 100.0, 1.0, true), 50.0));
        // Two thirds of a pixel: twenty is thirteen pixels, twenty-five is the row.
        let y = |p: f64| 1000.0 - p as f32 * 0.65;
        assert!(near(row_step(&y, 100.0, 1.0, true), 25.0));
        // Never two and a half steps: a row is whole levels.
        let y = |p: f64| 1000.0 - p as f32 * 7.0;
        assert!(near(row_step(&y, 100.0, 1.0, true), 5.0));
        assert!(near(row_step(&y, 100.0, 1.0, false), 1.0), "set by the reader, the grid stands");
    }

    #[test]
    fn a_wide_slot_has_a_thin_candle_at_its_left_and_the_cells_beside_it() {
        // 80 px: a 6 px candle 2 px in, a 5 px gap, cells to 2 px short of the next bar.
        let wide = slot(100.0, 80.0);
        assert_eq!((wide.left, wide.candle_width, wide.candle), (60.0, 6.0, 65.0));
        assert_eq!((wide.cells, wide.cells_width), (71.0, 67.0));
        // 20 px: the candle is a line.
        let narrow = slot(100.0, 20.0);
        assert_eq!((narrow.candle_width, narrow.cells, narrow.cells_width), (1.0, 96.0, 12.0));
        // No candle: a 3 px gap instead.
        let bare = slot_for(100.0, 80.0, false);
        assert_eq!((bare.candle_width, bare.cells, bare.cells_width), (0.0, 64.0, 74.0));
    }

    #[test]
    fn the_table_under_the_bars_says_what_each_came_to() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 200.0 - (p as f32 - 99.0) * 40.0;
        let view = View { plot, bar_spacing: 80.0, table: table_height(TABLE_ROW, plot.h), char_width: 6.0, theme: &theme, x: &x, y: &y };
        // Eleven bought and five and a half sold; on the way the delta reached six and fell to minus one.
        let bar = Bar { max_delta: 6.0, min_delta: -1.0, ..bar() };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Delta, value_area: false, stats: true, profile: false }, 1.0);
        let texts: Vec<&str> = f.texts.iter().map(|t| t.text.as_str()).collect();
        for name in TABLE_ROWS {
            assert!(texts.contains(&name), "the row {name} is named: {texts:?}");
        }
        for figure in ["16.5", "+5.50", "+33.3%"] {
            assert!(texts.contains(&figure), "{figure} is written: {texts:?}");
        }
        assert_eq!([short(1_366_000_000.0), short(-2_191_000_000.0), short(999_400_000.0)], ["1.37B", "-2.19B", "999M"], "past a thousand million, in B");
        // Each cell the bar's width less a pixel each side, as the reference leaves between bars.
        let fills: Vec<f32> = f.positions.chunks(2).map(|p| p[0]).filter(|px| (*px - 161.0).abs() < 0.5 || (*px - 239.0).abs() < 0.5).collect();
        assert!(!fills.is_empty(), "a cell from a pixel inside one bar's edge to a pixel inside the next");
    }

    #[test]
    fn nothing_the_bars_write_reaches_into_the_table() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let table = table_height(TABLE_ROW, plot.h);
        let top = plot.bottom() - table;
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        // Right of the names' column, which takes the table's left as its rows grow.
        let x = |l: f64| 160.0 + l as f32;
        // A row 24 tall, the bar's rows reaching from above the table's top to under it.
        let y = |p: f64| top - (p as f32 - 101.0) * 24.0;
        let view = View { plot, bar_spacing: 80.0, table, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let bar = Bar { levels: vec![(98.0, 7.0, 1.0), (99.0, 6.0, 1.0), (100.0, 5.0, 1.0), (101.0, 4.0, 1.0), (102.0, 3.0, 1.0)], ..Default::default() };
        paint(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Total, value_area: false, stats: true, profile: true }, 1.0);
        let table_text = |t: &&crate::paint::TextCmd| t.clip.is_some_and(|c| (c.y - top).abs() < 0.5 && (c.bottom() - plot.bottom()).abs() < 0.5);
        assert_eq!(f.texts.iter().filter(table_text).count(), TABLE_ROWS.len() * 2, "a name and a figure a row, in the table");
        for text in f.texts.iter().filter(|t| !table_text(t)) {
            assert_eq!(text.clip.map(|c| c.bottom()), Some(top), "{} stops at the table", text.text);
            assert!(text.y < top + 24.0, "{} is of a row above the table", text.text);
        }
        // The rows wholly under its top are not written at all, in the bar or in the profile.
        let written: Vec<&str> = f.texts.iter().filter(|t| !table_text(t)).map(|t| t.text.as_str()).collect();
        assert!(!written.contains(&"8.00") && !written.contains(&"7.00"), "{written:?}");
        assert!(written.contains(&"5.00"), "the rows above it still are: {written:?}");
    }

    #[test]
    fn table_labels_align_in_pinned_column_and_never_overlap_cells() {
        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let table = table_height(TABLE_ROW, plot.h);
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        // Bar 0 sits directly underneath the left label gutter; Bar 1 sits safely to its right.
        let x = |l: f64| 20.0 + l as f32 * 140.0;
        let y = |p: f64| 180.0 - (p as f32 - 99.0) * 40.0;
        let view = View { plot, bar_spacing: 80.0, table, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let b = bar();
        paint(&mut f, &view, &[(0.0, &b), (1.0, &b)], Options { mode: Mode::Delta, value_area: false, stats: true, profile: false }, 1.0);

        let labels: Vec<&crate::paint::TextCmd> = f.texts.iter().filter(|t| TABLE_ROWS.contains(&t.text.as_str())).collect();
        assert_eq!(labels.len(), TABLE_ROWS.len());
        let first_clip = labels[0].clip.expect("labels share a uniform pinned column clip");
        for l in &labels {
            assert_eq!(l.x, labels[0].x, "every row label starts at the same x");
            assert_eq!(l.clip, Some(first_clip), "every row label shares identical column width");
        }
        // Data cells in the table must be clipped strictly to the right of the label column.
        let top = plot.bottom() - table;
        let cell_texts: Vec<&crate::paint::TextCmd> = f
            .texts
            .iter()
            .filter(|t| t.y >= top && !TABLE_ROWS.contains(&t.text.as_str()))
            .collect();
        assert_eq!(cell_texts.len(), TABLE_ROWS.len(), "bar 0 under the gutter is suppressed; bar 1 is shown");
        for c in &cell_texts {
            let clip = c.clip.expect("cell text has data clip");
            assert!(clip.x >= first_clip.right() - 0.1, "cell clip starts at or right of label column");
            assert!(c.x >= first_clip.right(), "cell text never overlaps label column");
        }
    }

    #[test]
    fn the_table_stays_within_half_the_plot_and_its_figures_grow_with_it() {
        assert_eq!(table_height(40.0, 1000.0), 160.0, "four rows");
        assert_eq!(table_height(40.0, 300.0), 150.0, "half the plot at most");
        assert_eq!(table_row_for(10.0, 1000.0), 12.0, "a row as short as still reads");
        assert_eq!(table_row_for(5000.0, 1000.0), 40.0, "and no taller than this");
        assert_eq!(table_row_for(5000.0, 300.0), 37.5, "what half the plot allows is what is kept");

        let theme = Theme::default();
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 1000.0 };
        let sizes = |row: f32| {
            let mut f = Frame::default();
            f.begin(400.0, 1000.0, 1.0, theme.background);
            let x = |l: f64| 200.0 + l as f32;
            let y = |p: f64| 200.0 - (p as f32 - 99.0) * 40.0;
            let view = View { plot, bar_spacing: 90.0, table: table_height(row, plot.h), char_width: 6.0, theme: &theme, x: &x, y: &y };
            paint(&mut f, &view, &[(0.0, &bar())], Options { mode: Mode::Delta, value_area: false, stats: true, profile: false }, 1.0);
            f.texts.iter().find(|t| t.text == "Volume").map(|t| t.size).expect("the row is named")
        };
        // At 11 px, as the reference writes them, smaller only where the row is too short for it.
        assert_eq!((sizes(40.0), sizes(18.0), sizes(12.0)), (11.0, 11.0, 10.0));
    }

    #[test]
    fn legend_row_merge_unit_switch_and_bar_detail_match_spec() {
        let y = |p: f64| 1000.0 - p as f32 * 2.0; // 2 px per base step
        assert_eq!(merge_step(&y, 60000.0, 5.0, 0, true, Mode::Split, 67.0), 10.0, "10 px a base row: factor 2 for 13 px");
        assert_eq!(merge_step(&y, 60000.0, 5.0, 10, true, Mode::Split, 67.0), 50.0, "explicit factor 10 * base 5 = 50");
        // No numbers: 3 px rows; a profile view with a 30 px cell: 6 px.
        let fine = |p: f64| 1000.0 - p as f32 * 0.1; // half a pixel a $5 row
        assert_eq!(merge_step(&fine, 60000.0, 5.0, 0, false, Mode::Split, 14.0), 50.0, "3 px needs 6 rows: factor 10");
        assert_eq!(merge_step(&fine, 60000.0, 5.0, 0, false, Mode::Profile, 40.0), 100.0, "6 px needs 12 rows: factor 20");
        assert_eq!(merge_step(&fine, 60000.0, 5.0, 0, false, Mode::Profile, 20.0), 50.0, "a narrow profile cell goes by 3 px");

        let bar = Bar {
            time: 1_700_000_000_000,
            levels: vec![(100.0, 2.0, 4.0), (105.0, 15.0, 1.0)],
            level_extra: vec![(200.0, 400.0, 3.0, 5.0), (1575.0, 105.0, 12.0, 2.0)],
            max_delta: 14.0,
            min_delta: -2.0,
            step: 0.0,
        };
        let trades = grouped_for_unit(&bar, 5.0, Unit::Trades, Mode::Split);
        assert_eq!(trades.levels, vec![(100.0, 3.0, 5.0), (105.0, 12.0, 2.0)]);
        let usd = grouped_for_unit(&bar, 5.0, Unit::Usd, Mode::Split);
        assert_eq!(usd.levels, vec![(100.0, 200.0, 400.0), (105.0, 1575.0, 105.0)]);
        let json = bar_detail_json(&bar, 5.0, Mode::Split, Config::default());
        assert!(json.contains("\"poc\":105") && json.contains("\"imbBuy\":1") && json.contains("\"unfinTop\":true"));
    }

    #[test]
    fn poc_picks_busiest_level_and_recorded_bars_override_history_on_overlap() {
        let mut bars = std::collections::BTreeMap::new();
        // History bar at t=1000 and t=2000
        bars.insert(1000_i64, Bar { time: 1000, levels: vec![(100.0, 2.0, 3.0), (105.0, 10.0, 8.0)], ..Bar::default() });
        bars.insert(2000_i64, Bar { time: 2000, levels: vec![(100.0, 4.0, 4.0)], ..Bar::default() });
        // Recorded bar overlaps t=2000 with higher volume at 110.0
        let recorded = Bar { time: 2000, levels: vec![(100.0, 1.0, 1.0), (110.0, 20.0, 15.0)], ..Bar::default() };
        if !recorded.levels.is_empty() {
            bars.insert(recorded.time, recorded);
        }
        assert_eq!(bars.len(), 2);
        let b1 = bars.get(&1000).unwrap();
        let b2 = bars.get(&2000).unwrap();
        let j1 = bar_detail_json(b1, 5.0, Mode::Split, Config::default());
        let j2 = bar_detail_json(b2, 5.0, Mode::Split, Config::default());
        assert!(j1.contains("\"poc\":105"), "105.0 has vol 18 > 5: {j1}");
        assert!(j2.contains("\"poc\":110"), "recorded bar wins on overlap with POC at 110.0: {j2}");
    }

    #[test]
    fn bright_candle_colors_flip_cell_ink_to_dark_for_readability() {
        let theme = Theme::default(); // bull = #00ff0a, bear = #ffffff
        let plot = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let mut f = Frame::default();
        f.begin(400.0, 300.0, 1.0, theme.background);
        let x = |l: f64| 200.0 + l as f32;
        let y = |p: f64| 300.0 - (p as f32 - 99.0) * 100.0;
        let view = View { plot, bar_spacing: 80.0, table: 0.0, char_width: 6.0, theme: &theme, x: &x, y: &y };
        let bar = Bar { time: 0, levels: vec![(100.0, 0.5, 100.0), (101.0, 100.0, 0.5)], ..Default::default() };
        let cfg = Config { buy_color: theme.bull, sell_color: theme.bear, ..Config::default() };
        paint_with(&mut f, &view, &[(0.0, &bar)], Options { mode: Mode::Split, value_area: false, stats: false, profile: false }, 1.0, &cfg);
        let dark = Color::hex(0x0f0f0f);
        assert!(f.texts.iter().any(|t| t.text == "100" && t.color == dark), "bright white/lime cell flips number ink to dark: {:?}", f.texts);
    }
}
