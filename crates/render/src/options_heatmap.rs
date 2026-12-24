//! Options Heatmap renderer: reuses Muara's WebGL2 `HeatmapCmd` GPU pipeline
//! (`RG32F` signed magnitude+side texture + `256 x 2` OKLab RGBA8 LUT + Volumetric
//! `lens = 5` / Classic `lens = 0`), plus on-chart overlays:
//! - Horizontal Node lines & anti-overlap right-edge tags (`Top ★`, `Gate`, `Floor`, `Ceiling`)
//! - Cumulative Zero/Flip contour polyline (for `Net GEX`)
//! - Floating bottom-right Colourbar (`-M | 0 | +M` + metric label)
//! - Top-left `Above / Below` signed net readout badge
//! - Cursor `Magnifier` hover readout card

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use muara_core::options_math::{
    classify_nodes, cumulative_flip_price, sensitivity_ceiling, ColumnSummary, ExpiryFilter,
    NodeRole, OptionBasis, OptionMetric, OptionsPalette,
};
use muara_core::studies::StudySpec;

use crate::color::Color;
use crate::gex::label_rows;
use crate::paint::{Align, Baseline, Frame, HeatmapCmd, Rect};

const PILL_BG: Color = Color { r: 0x10, g: 0x11, b: 0x16, a: 0xe6 };
const PILL_BORDER: Color = Color { r: 0x2c, g: 0x30, b: 0x3d, a: 0xcc };
const TEXT_MUTED: Color = Color { r: 0x9b, g: 0xa3, b: 0xb4, a: 0xff };
const TEXT_BRIGHT: Color = Color { r: 0xee, g: 0xf1, b: 0xf7, a: 0xff };
const ZERO_LINE_COLOR: Color = Color { r: 0xe2, g: 0xe8, b: 0xf0, a: 0xd8 };

const MAX_ROWS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OptionsSettings {
    pub metric: OptionMetric,
    pub expiry: ExpiryFilter,
    pub basis: OptionBasis,
    pub palette: OptionsPalette,
    pub sensitivity: f32,
    pub opacity: f32,
    pub volumetric: bool,
    pub magnifier: bool,
    pub nodes: bool,
    pub zero_line: bool,
    pub venues: u8,
    pub node_pct: u8,
    pub low_nodes: u8,
    pub magnifier_size: u8,
}

impl OptionsSettings {
    pub fn from_spec(spec: &StudySpec) -> Self {
        let p = |i: usize, d: f64| spec.params.get(i).copied().unwrap_or(d);
        Self {
            metric: OptionMetric::from_index(p(0, 0.0).round().max(0.0) as usize),
            expiry: ExpiryFilter::from_index(p(1, 0.0).round().max(0.0) as usize),
            basis: OptionBasis::from_index(p(2, 0.0).round().max(0.0) as usize),
            palette: OptionsPalette::from_index(p(3, 10.0).round().max(0.0) as usize),
            sensitivity: (p(4, 16.0) as f32).clamp(0.0, 100.0),
            opacity: ((p(5, 85.0) as f32) / 100.0).clamp(0.20, 1.0),
            volumetric: p(6, 0.0).round() as i64 == 0,
            magnifier: p(7, 0.0).round() as i64 != 0,
            nodes: p(8, 1.0).round() as i64 != 0,
            zero_line: p(9, 0.0).round() as i64 != 0,
            venues: (p(10, 7.0).round() as i64).clamp(1, 15) as u8,
            node_pct: (p(11, 1.0).round() as i64).clamp(0, 2) as u8,
            low_nodes: (p(12, 0.0).round() as i64).clamp(0, 2) as u8,
            magnifier_size: (p(13, 1.0).round() as i64).clamp(0, 3) as u8,
        }
    }
}

/// Signed time x strike grid for Options Heatmap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OptionsGrid {
    pub times: Vec<i64>,
    pub prices: Vec<f64>,
    pub step: f64,
    pub spot: f64,
    /// `(col, row, signed_value)`, sorted by `(col, row)`.
    pub cells: Vec<(u32, u32, f32)>,
    pub col_start: Vec<u32>,
    pub col_max: Vec<f32>,
    pub abs_values: Vec<f32>,
    pub flips: Vec<(i64, f64)>,
    pub latest_summary: ColumnSummary,
    pub latest_levels: Vec<(f64, f64)>,
}

impl OptionsGrid {
    pub fn is_empty(&self) -> bool {
        self.times.is_empty() || self.prices.is_empty() || self.cells.is_empty()
    }

    /// Unpack flat `[step, spot, col_count, (time_ms, count, k0, v0, ...), ...]` payload.
    pub fn from_packed(flat: &[f64]) -> Self {
        if flat.len() < 3 {
            return Self::default();
        }
        let step = flat[0];
        let spot = flat[1];
        let mut cols: Vec<(i64, Vec<(f64, f64)>)> = Vec::new();
        let mut i = 3usize;
        while i + 1 < flat.len() {
            let t = flat[i] as i64;
            let count = flat[i + 1].max(0.0) as usize;
            i += 2;
            let end = (i + count * 2).min(flat.len());
            let levels: Vec<(f64, f64)> = flat[i..end]
                .chunks_exact(2)
                .filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite())
                .map(|c| (c[0], c[1]))
                .collect();
            i = end;
            if t > 0 && !levels.is_empty() {
                cols.push((t, levels));
            }
        }
        Self::from_columns(step, spot, &cols)
    }

    pub fn from_columns(step_hint: f64, spot: f64, cols: &[(i64, Vec<(f64, f64)>)]) -> Self {
        if cols.is_empty() {
            return Self::default();
        }
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for (_, levels) in cols {
            for &(k, _) in levels {
                if k.is_finite() && k > 0.0 {
                    lo = lo.min(k);
                    hi = hi.max(k);
                }
            }
        }
        if !(lo <= hi) {
            return Self::default();
        }
        let mut step = if step_hint.is_finite() && step_hint > 0.0 {
            step_hint
        } else {
            infer_min_gap(cols).unwrap_or((hi - lo).max(1.0) / 20.0).max(1e-6)
        };
        while ((hi - lo) / step).ceil() as usize + 1 > MAX_ROWS {
            step *= 2.0;
        }
        let rows = ((hi - lo) / step).round() as usize + 1;
        let base = lo;
        let prices: Vec<f64> = (0..rows).map(|r| base + r as f64 * step).collect();

        let mut order: Vec<usize> = (0..cols.len()).collect();
        order.sort_by_key(|&i| cols[i].0);

        let mut times = Vec::with_capacity(order.len());
        let mut cells: Vec<(u32, u32, f32)> = Vec::new();
        let mut col_start = Vec::with_capacity(order.len() + 1);
        let mut col_max = Vec::with_capacity(order.len());
        let mut abs_values = Vec::new();
        let mut flips = Vec::new();

        for (c_idx, &orig) in order.iter().enumerate() {
            let (t, ref lvls) = cols[orig];
            times.push(t);
            col_start.push(cells.len() as u32);
            let mut row_vals: Vec<(u32, f32)> = Vec::with_capacity(lvls.len());
            for &(k, v) in lvls {
                if !(k.is_finite() && v.is_finite() && v != 0.0) {
                    continue;
                }
                let r = (((k - base) / step).round().max(0.0) as usize).min(rows - 1) as u32;
                row_vals.push((r, v as f32));
            }
            row_vals.sort_by_key(|&(r, _)| r);
            // Merge any duplicate rows falling in the same bucket.
            let mut merged: Vec<(u32, f32)> = Vec::with_capacity(row_vals.len());
            for (r, v) in row_vals {
                if let Some(last) = merged.last_mut().filter(|l| l.0 == r) {
                    last.1 += v;
                } else {
                    merged.push((r, v));
                }
            }
            let mut cmax = 0.0f32;
            for (r, v) in merged {
                if v != 0.0 {
                    let a = v.abs();
                    cmax = cmax.max(a);
                    abs_values.push(a);
                    cells.push((c_idx as u32, r, v));
                }
            }
            col_max.push(cmax);
            if let Some(fp) = cumulative_flip_price(lvls) {
                flips.push((t, fp));
            }
        }
        col_start.push(cells.len() as u32);

        let latest_levels = order
            .last()
            .map(|&i| cols[i].1.clone())
            .unwrap_or_default();
        let latest_summary = classify_nodes(&latest_levels, spot);

        Self {
            times,
            prices,
            step,
            spot,
            cells,
            col_start,
            col_max,
            abs_values,
            flips,
            latest_summary,
            latest_levels,
        }
    }

    pub fn column_cells(&self, c: usize) -> &[(u32, u32, f32)] {
        let a = *self.col_start.get(c).unwrap_or(&0) as usize;
        let b = *self.col_start.get(c + 1).unwrap_or(&0) as usize;
        &self.cells[a..b]
    }

    pub fn value_at(&self, col: usize, row: usize) -> Option<f32> {
        let slice = self.column_cells(col);
        slice
            .binary_search_by_key(&(row as u32), |&(_, r, _)| r)
            .ok()
            .map(|idx| slice[idx].2)
    }

    pub fn row_of(&self, price: f64) -> Option<usize> {
        let first = *self.prices.first()?;
        let r = ((price - first) / self.step).round();
        (r >= 0.0 && (r as usize) < self.prices.len()).then_some(r as usize)
    }

    /// Build an Order-Book-style hover magnifier matrix JSON around `(price, time)`.
    #[allow(clippy::too_many_arguments)]
    pub fn matrix_json(
        &self,
        price: f64,
        hover_time: Option<i64>,
        cur_price: f64,
        latest_time: i64,
        bar_close: f64,
        bar_pct: f64,
        s: OptionsSettings,
        rc: usize,
        rr: usize,
    ) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        // Only show over actual bars/heatmap columns — never in empty future space past the last candle.
        let ht = hover_time?;
        let row = self.row_of(price)?;
        let col = if self.times.len() == 1 {
            0usize
        } else {
            match self.times.binary_search(&ht) {
                Ok(i) => i,
                Err(0) => 0,
                Err(i) => i - 1,
            }
        };

        let c0 = col.saturating_sub(rc);
        let c1 = (col + rc).min(self.times.len() - 1);
        let r0 = row.saturating_sub(rr);
        let r1 = (row + rr).min(self.prices.len() - 1);
        let center_col = col - c0;
        let center_row = r1 - row; // rows ordered highest strike first

        let ceiling = sensitivity_ceiling(&self.abs_values, s.sensitivity).max(1e-9);
        let signed = s.metric.is_signed();

        let times_json: Vec<String> = (c0..=c1).map(|c| self.times[c].to_string()).collect();
        let mut prices_json: Vec<String> = Vec::with_capacity(r1 - r0 + 1);
        let mut pct_json: Vec<String> = Vec::with_capacity(r1 - r0 + 1);
        let mut values_json: Vec<String> = Vec::with_capacity(r1 - r0 + 1);
        let mut labels_json: Vec<String> = Vec::with_capacity(r1 - r0 + 1);
        let mut colors_json: Vec<String> = Vec::with_capacity(r1 - r0 + 1);

        let mut pos_sum = 0.0_f64;
        let mut neg_sum = 0.0_f64;
        let mut nonzero_count = 0usize;

        for r in (r0..=r1).rev() {
            let rp = self.prices[r];
            prices_json.push(muara_core::format::plain(rp));
            let pct = if cur_price > 0.0 { (rp - cur_price) / cur_price * 100.0 } else { 0.0 };
            pct_json.push(format!("{pct:.2}"));

            let mut row_vals = Vec::with_capacity(c1 - c0 + 1);
            let mut row_lbls = Vec::with_capacity(c1 - c0 + 1);
            let mut row_cols = Vec::with_capacity(c1 - c0 + 1);
            for c in c0..=c1 {
                let v = self.value_at(c, r).unwrap_or(0.0);
                let vf = f64::from(v);
                if v > 0.0 {
                    pos_sum += vf;
                    nonzero_count += 1;
                } else if v < 0.0 {
                    neg_sum += vf;
                    nonzero_count += 1;
                }
                row_vals.push(format!("{v:.4}"));
                let lbl = if v == 0.0 {
                    "—".to_string()
                } else {
                    s.metric.format_value(vf)
                };
                row_lbls.push(format!("\"{lbl}\""));
                let hex = if v == 0.0 || v.abs() < ceiling * 0.005 {
                    "\"#111319\"".to_string()
                } else {
                    let norm = if signed {
                        (v / ceiling).clamp(-1.0, 1.0)
                    } else {
                        (v.abs() / ceiling).clamp(0.0, 1.0)
                    };
                    let rgb = s.palette.sample_rgb(norm);
                    format!("\"#{:02x}{:02x}{:02x}\"", rgb[0], rgb[1], rgb[2])
                };
                row_cols.push(hex);
            }
            values_json.push(format!("[{}]", row_vals.join(",")));
            labels_json.push(format!("[{}]", row_lbls.join(",")));
            colors_json.push(format!("[{}]", row_cols.join(",")));
        }

        let pos_label = if matches!(s.metric, OptionMetric::Iv) {
            if nonzero_count > 0 {
                s.metric.format_value(pos_sum / nonzero_count as f64)
            } else {
                "—".to_string()
            }
        } else {
            s.metric.format_value(pos_sum)
        };
        let neg_label = s.metric.format_value(neg_sum);
        let source = if self.times.len() == 1 { ",\"source\":\"live\"" } else { "" };

        Some(format!(
            "{{\"layer\":\"options\",\"metric\":\"{}\",\"signed\":{},\"step\":{},\"times\":[{}],\"prices\":[{}],\"pctFromPrice\":[{}],\"values\":[{}],\"labels\":[{}],\"colors\":[{}],\"col\":{center_col},\"row\":{center_row}{source},\"latestTime\":{latest_time},\"barClose\":{},\"barPct\":{bar_pct:.4},\"curPrice\":{},\"buySum\":{pos_sum:.2},\"sellSum\":{:.2},\"posLabel\":\"{pos_label}\",\"negLabel\":\"{neg_label}\"}}",
            s.metric.label(),
            signed,
            muara_core::format::plain(self.step),
            times_json.join(","),
            prices_json.join(","),
            pct_json.join(","),
            values_json.join(","),
            labels_json.join(","),
            colors_json.join(","),
            muara_core::format::plain(bar_close),
            muara_core::format::plain(cur_price),
            neg_sum.abs(),
        ))
    }
}

fn infer_min_gap(cols: &[(i64, Vec<(f64, f64)>)]) -> Option<f64> {
    let mut ks: Vec<f64> = cols
        .iter()
        .flat_map(|(_, l)| l.iter().map(|&(k, _)| k))
        .filter(|k| k.is_finite() && *k > 0.0)
        .collect();
    ks.sort_by(|a, b| a.total_cmp(b));
    ks.dedup_by(|a, b| (*a - *b).abs() <= 1e-9 * a.abs().max(1.0));
    ks.windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 1e-9)
        .min_by(|a, b| a.total_cmp(b))
}

/// Cached GPU upload state for Options Heatmap so pan/zoom/slider drags skip rebuilding textures.
#[derive(Default)]
pub struct OptionsRaster {
    data_key: u64,
    width: u32,
    height: u32,
    cells: Rc<Vec<f32>>,
    /// Column-0 slice (`1 x height` RG32F) used to seamlessly backfill the visible area
    /// to the left of the earliest recorded snapshot (`plot.x .. x0`).
    backfill_cells: Rc<Vec<f32>>,
    lut_key: u64,
    lut: Rc<Vec<u8>>,
}

pub struct View<'a> {
    pub plot: Rect,
    pub x_of: &'a dyn Fn(i64) -> Option<f32>,
    pub y: &'a dyn Fn(f64) -> f32,
    pub bar_spacing: f32,
    pub font: f32,
    pub format_price: &'a dyn Fn(f64) -> String,
    pub format_time: &'a dyn Fn(i64) -> String,
    pub crosshair: Option<(f32, f32)>,
    pub hover_price: f64,
    pub hover_time: Option<i64>,
    pub spot_fallback: f64,
    pub dealer_pct: f32,
}

/// Paint the Options Heatmap surface behind candles via Muara's GPU `HeatmapCmd` pipeline.
pub fn paint_surface(
    f: &mut Frame,
    view: &View<'_>,
    grid: &OptionsGrid,
    s: OptionsSettings,
    raster: &mut OptionsRaster,
    generation: u64,
) {
    if grid.is_empty() {
        return;
    }
    let plot = view.plot;
    let n_cols = grid.times.len();
    let n_rows = grid.prices.len();

    // Screen Y bounds of the full strike grid (top row = highest price + half step, bottom = lowest - half step).
    let half_step = grid.step * 0.5;
    let y_top = (view.y)(grid.prices[n_rows - 1] + half_step);
    let y_bot = (view.y)(grid.prices[0] - half_step);
    let quad_y = y_top.min(y_bot);
    let quad_h = (y_bot - y_top).abs();
    if quad_h <= 0.5 {
        return;
    }

    // Horizontal span:
    // - When only 1 live snapshot exists (cold start), stretch across `plot.x .. x_of(t0) + half_bar`
    //   so horizontal exposure bands are immediately readable behind the candles.
    // - When >= 2 historical columns exist, map `[x0, x1]` from oldest to newest snapshot AND
    //   seamlessly backfill `[plot.x, x0]` with column 0 whenever history starts inside the visible
    //   chart (so a 2-column 5m recording never collapses into a 3px sliver on screen).
    let half_bar = (view.bar_spacing * 0.5).max(1.0);
    let (backfill_span, main_span): (Option<(f32, f32)>, Option<(f32, f32)>) = if n_cols == 1 {
        let right = (view.x_of)(grid.times[0])
            .map(|x| (x + half_bar).min(plot.right()))
            .unwrap_or(plot.right());
        let left = plot.x;
        let w = (right - left).max(view.bar_spacing.max(2.0));
        (None, Some((left, w)))
    } else {
        let first_x = (view.x_of)(grid.times[0]);
        let last_x = (view.x_of)(grid.times[n_cols - 1]);
        let (x0, x1) = match (first_x, last_x) {
            (Some(a), Some(b)) => (a - half_bar, (b + half_bar).max(a + half_bar)),
            (Some(a), None) => (a - half_bar, plot.right()),
            (None, Some(b)) => (plot.x, b + half_bar),
            (None, None) => (plot.x, plot.right()),
        };
        let backfill = if x0 > plot.x + 0.5 {
            let bf_right = x0.min(plot.right());
            let bf_w = bf_right - plot.x;
            (bf_w > 0.5).then_some((plot.x, bf_w))
        } else {
            None
        };
        let main = if x0 < plot.right() - 0.5 && x1 > plot.x + 0.5 {
            Some((x0, (x1 - x0).max(2.0)))
        } else {
            None
        };
        (backfill, main)
    };

    if backfill_span.is_none() && main_span.is_none() {
        return;
    }

    let ceiling = sensitivity_ceiling(&grid.abs_values, s.sensitivity);
    let signed = s.metric.is_signed();

    if !f.gpu_heatmaps {
        // Headless/CPU fallback for tests & 2D offscreen screenshots (`draw_into`):
        // mirrors GPU low-node attenuation, gamma=2.0 (classic), and volumetric
        // capped band height + ink scaling so captured PNGs match live WebGL2.
        let row_h = quad_h / n_rows as f32;
        let low_alpha = match s.low_nodes {
            1 => 0.25f32,
            2 => 0.08f32,
            _ => 1.0f32,
        };
        let draw_cell = |f: &mut Frame, x: f32, w: f32, r: u32, v: f32, col_max: f32| {
            let mut mag = v.abs();
            if s.low_nodes > 0 && col_max > 0.0 && mag < 0.15 * col_max {
                mag *= low_alpha;
            }
            let norm = (mag / ceiling).clamp(0.0, 1.0);
            if norm < 0.015 {
                return;
            }
            let cy = quad_y + (n_rows - 1 - r as usize) as f32 * row_h;
            let (shaded, h, ink) = if s.volumetric && row_h >= 2.0 {
                let max_half = (row_h * 0.5).min(14.0);
                let min_half = 1.0f32.max(max_half * 0.12);
                let half_h = min_half + (max_half - min_half) * norm.powf(1.5);
                let bead_ink = 0.30 + 0.70 * norm;
                (norm, half_h * 2.0, bead_ink)
            } else {
                (norm.powf(2.0), row_h, 1.0)
            };
            let signed_t = if !signed || v >= 0.0 { shaded } else { -shaded };
            let rgb = s.palette.sample_rgb(signed_t);
            let alpha_t = shaded.powf(0.55);
            let alpha = (alpha_t * s.opacity * ink * 255.0).round().clamp(0.0, 255.0) as u8;
            if alpha == 0 {
                return;
            }
            let y_draw = cy + (row_h - h) * 0.5;
            f.rect(x, y_draw, w.max(1.0), h, Color { r: rgb[0], g: rgb[1], b: rgb[2], a: alpha });
        };

        if let Some((bf_x, bf_w)) = backfill_span {
            let cmax = grid.col_max.first().copied().unwrap_or(0.0);
            for &(_, r, v) in grid.column_cells(0) {
                draw_cell(f, bf_x, bf_w, r, v, cmax);
            }
        }
        if let Some((quad_x, quad_w)) = main_span {
            let col_w = quad_w / n_cols as f32;
            for &(c, r, v) in &grid.cells {
                let cx = quad_x + c as f32 * col_w;
                if cx + col_w < plot.x || cx > plot.right() {
                    continue;
                }
                let cmax = grid.col_max.get(c as usize).copied().unwrap_or(0.0);
                draw_cell(f, cx, col_w, r, v, cmax);
            }
        }
        return;
    }

    // Build/reuse RG32F cell texture: `r = |v|` (attenuated by low_nodes if enabled), `g = sign (1.0 pos, 0.0 neg)`.
    let mut dh = DefaultHasher::new();
    (generation, s.low_nodes, signed).hash(&mut dh);
    let data_key = dh.finish();

    if raster.data_key != data_key || raster.width != n_cols as u32 || raster.height != n_rows as u32 {
        let mut tex = vec![0.0f32; n_cols * n_rows * 2];
        let low_alpha = match s.low_nodes {
            1 => 0.25f32,
            2 => 0.08f32,
            _ => 1.0f32,
        };
        for &(c, r, v) in &grid.cells {
            let ci = c as usize;
            let ri = r as usize;
            if ci >= n_cols || ri >= n_rows {
                continue;
            }
            let mut mag = v.abs();
            if s.low_nodes > 0 {
                let cmax = grid.col_max.get(ci).copied().unwrap_or(0.0);
                if cmax > 0.0 && mag < 0.15 * cmax {
                    mag *= low_alpha;
                }
            }
            // Top row in texture (y=0) = highest price (n_rows - 1).
            let tex_row = n_rows - 1 - ri;
            let off = (tex_row * n_cols + ci) * 2;
            tex[off] = mag;
            tex[off + 1] = if !signed || v >= 0.0 { 1.0 } else { 0.0 };
        }
        let mut bf_tex = vec![0.0f32; n_rows * 2];
        for tex_row in 0..n_rows {
            let src = (tex_row * n_cols) * 2;
            let dst = tex_row * 2;
            bf_tex[dst] = tex[src];
            bf_tex[dst + 1] = tex[src + 1];
        }
        raster.data_key = data_key;
        raster.width = n_cols as u32;
        raster.height = n_rows as u32;
        raster.cells = Rc::new(tex);
        raster.backfill_cells = Rc::new(bf_tex);
    }

    let mut lh = DefaultHasher::new();
    (s.palette as u8, (s.opacity * 1000.0).round() as i32).hash(&mut lh);
    let lut_key = lh.finish();
    if raster.lut_key != lut_key || raster.lut.len() < 256 * 2 * 4 {
        raster.lut_key = lut_key;
        raster.lut = Rc::new(s.palette.lut_rgba_256x2(s.opacity));
    }

    let row_px = quad_h / n_rows as f32;
    let lens = if s.volumetric && row_px >= 2.0 { 5 } else { 0 };
    let block_rows = if lens == 5 { n_rows as f32 } else { 0.0 };

    if let Some((bf_x, bf_w)) = backfill_span {
        f.heatmap(HeatmapCmd {
            x: bf_x,
            y: quad_y,
            w: bf_w,
            h: quad_h,
            clip_right: (bf_x + bf_w).min(plot.right()),
            width: 1,
            height: raster.height,
            cells: raster.backfill_cells.clone(),
            data_key: raster.data_key ^ 0x517c_c1b7_2722_0a95,
            lut: raster.lut.clone(),
            lut_key: raster.lut_key,
            bid_scale: [0.0, ceiling, 0.0],
            ask_scale: [0.0, ceiling, 0.0],
            gamma: 2.0,
            lens,
            dual: signed,
            block_rows,
        });
    }

    if let Some((quad_x, quad_w)) = main_span {
        f.heatmap(HeatmapCmd {
            x: quad_x,
            y: quad_y,
            w: quad_w,
            h: quad_h,
            clip_right: plot.right(),
            width: raster.width,
            height: raster.height,
            cells: raster.cells.clone(),
            data_key: raster.data_key,
            lut: raster.lut.clone(),
            lut_key: raster.lut_key,
            bid_scale: [0.0, ceiling, 0.0],
            ask_scale: [0.0, ceiling, 0.0],
            gamma: 2.0,
            lens,
            dual: signed,
            block_rows,
        });
    }
}

/// Paint on-chart overlays (Zero line, Node lines & tags, Colourbar, Above/Below readout, Magnifier) over candles.
pub fn paint_overlays(
    f: &mut Frame,
    view: &View<'_>,
    grid: &OptionsGrid,
    s: OptionsSettings,
    avoid: &[Rect],
) -> Vec<(f64, Color)> {
    let mut tags = Vec::new();
    if grid.is_empty() {
        return tags;
    }
    let plot = view.plot;
    let ceiling = sensitivity_ceiling(&grid.abs_values, s.sensitivity);
    let pos_rgb = s.palette.sample_rgb(0.85);
    let neg_rgb = s.palette.sample_rgb(-0.85);
    let pos_col = Color { r: pos_rgb[0], g: pos_rgb[1], b: pos_rgb[2], a: 0xff };
    let neg_col = Color { r: neg_rgb[0], g: neg_rgb[1], b: neg_rgb[2], a: 0xff };

    // 1. Zero line / Flip contour (Net GEX only).
    if s.zero_line && s.metric.supports_zero_line() && !grid.flips.is_empty() {
        if grid.flips.len() == 1 {
            let fp = grid.flips[0].1;
            let y = (view.y)(fp);
            if y >= plot.y && y <= plot.bottom() {
                f.dashed_line(plot.x, y, plot.right(), y, 1.4, ZERO_LINE_COLOR, 5.0, 4.0);
                f.text(
                    plot.right() - 8.0,
                    y - 8.0,
                    format!("Zero {}", (view.format_price)(fp)),
                    ZERO_LINE_COLOR,
                    Align::Right,
                    Baseline::Middle,
                    (view.font - 1.0).max(9.0),
                    Some(PILL_BG),
                    Some(plot),
                );
                tags.push((fp, ZERO_LINE_COLOR));
            }
        } else {
            let pts: Vec<(f32, f32)> = grid
                .flips
                .iter()
                .filter_map(|&(t, fp)| {
                    let x = (view.x_of)(t)?;
                    let y = (view.y)(fp);
                    (y.is_finite() && x.is_finite()).then_some((x, y))
                })
                .collect();
            if pts.len() >= 2 {
                if pts[0].0 > plot.x + 1.0 {
                    f.dashed_line(plot.x, pts[0].1, pts[0].0.min(plot.right()), pts[0].1, 1.3, ZERO_LINE_COLOR, 5.0, 4.0);
                }
                for seg in pts.windows(2) {
                    f.smooth_line(seg[0].0, seg[0].1, seg[1].0, seg[1].1, 1.5, ZERO_LINE_COLOR);
                }
                if let Some(&(_, fp)) = grid.flips.last() {
                    tags.push((fp, ZERO_LINE_COLOR));
                }
            } else if let Some(&(_, y)) = pts.first() {
                if y >= plot.y && y <= plot.bottom() {
                    f.dashed_line(plot.x, y, plot.right(), y, 1.4, ZERO_LINE_COLOR, 5.0, 4.0);
                    if let Some(&(_, fp)) = grid.flips.last() {
                        tags.push((fp, ZERO_LINE_COLOR));
                    }
                }
            }
        }
    }

    // 2. Nodes overlay (Top, Gate, Floor, Ceiling).
    if s.nodes && s.metric.supports_nodes() {
        let key_nodes: Vec<_> = grid
            .latest_summary
            .nodes
            .iter()
            .filter(|n| matches!(n.role, NodeRole::Top | NodeRole::Gate | NodeRole::Floor | NodeRole::Ceiling))
            .filter(|n| {
                let y = (view.y)(n.strike);
                y >= plot.y && y <= plot.bottom()
            })
            .collect();
        if !key_nodes.is_empty() {
            let ys: Vec<f32> = key_nodes.iter().map(|n| (view.y)(n.strike)).collect();
            for (node, &y) in key_nodes.iter().zip(&ys) {
                let col = if !s.metric.is_signed() || node.value >= 0.0 { pos_col } else { neg_col };
                let alpha = match node.role {
                    NodeRole::Top => 0xd8,
                    NodeRole::Gate => 0xb8,
                    _ => 0x99,
                };
                let ink = col.with_alpha(alpha);
                match node.role {
                    NodeRole::Top => f.hline(plot.x, plot.right(), y, 1.5, ink),
                    NodeRole::Gate => f.dashed_line(plot.x, y, plot.right(), y, 1.2, ink, 6.0, 4.0),
                    _ => f.dashed_line(plot.x, y, plot.right(), y, 1.0, ink, 2.0, 3.0),
                }
                tags.push((node.strike, col));
            }
            let rows = label_rows(&ys, view.font + 5.0);
            let half_h = view.font * 0.5 + 3.0;
            for (node, y) in key_nodes.iter().zip(rows) {
                if y > plot.bottom() {
                    continue;
                }
                let mut right_x = plot.right() - 8.0;
                for r in avoid {
                    if y >= r.y - half_h && y <= r.bottom() + half_h {
                        right_x = right_x.min(r.x - 6.0);
                    }
                }
                if right_x <= plot.x + 32.0 {
                    continue;
                }
                let col = if !s.metric.is_signed() || node.value >= 0.0 { pos_col } else { neg_col };
                let star = if node.role == NodeRole::Top { "★ " } else { "" };
                let pct_str = match s.node_pct {
                    1 if node.role != NodeRole::Top => format!(" ({:.0}%)", node.pct_of_top),
                    2 if node.role == NodeRole::Top => " (100%)".to_string(),
                    _ => String::new(),
                };
                let text = format!(
                    "{}{} {} {}",
                    star,
                    node.role.label(),
                    s.metric.format_value(node.value),
                    pct_str
                )
                .trim_end()
                .to_string();
                f.text(
                    right_x,
                    y,
                    text,
                    col,
                    Align::Right,
                    Baseline::Middle,
                    (view.font - 0.5).max(9.0),
                    Some(PILL_BG),
                    Some(plot),
                );
            }
        }
    }

    // 3. Unified bottom-right Colourbar Legend (`-M  0  +M`, metric label, and compact `▲ / ▼` above/below net readout).
    let above_below = if s.metric.is_signed() {
        let spot = if grid.spot > 0.0 { grid.spot } else { view.spot_fallback };
        if spot > 0.0 {
            let summary = if (grid.spot - spot).abs() < 1e-6 {
                grid.latest_summary.clone()
            } else {
                classify_nodes(&grid.latest_levels, spot)
            };
            Some((summary.above_net, summary.below_net))
        } else {
            None
        }
    } else {
        None
    };
    let dealer_suffix = if s.basis == OptionBasis::DealerFlow {
        if view.dealer_pct >= 1.0 {
            format!(" · {:.0}%", view.dealer_pct.clamp(0.0, 100.0))
        } else {
            " · OI".to_string()
        }
    } else {
        String::new()
    };
    paint_colourbar(
        f,
        plot,
        s,
        ceiling,
        (view.font - 1.5).max(9.0),
        above_below,
        &dealer_suffix,
        pos_col,
        neg_col,
    );

    tags
}

#[allow(clippy::too_many_arguments)]
fn paint_colourbar(
    f: &mut Frame,
    plot: Rect,
    s: OptionsSettings,
    ceiling: f32,
    font: f32,
    above_below: Option<(f64, f64)>,
    dealer_suffix: &str,
    pos_col: Color,
    neg_col: Color,
) {
    let pad = 8.0f32;
    let ab_row = above_below.map(|(above, below)| {
        let a_str = format!("▲ {}", s.metric.format_value(above));
        let b_str = format!("▼ {}", s.metric.format_value(below));
        let a_col = if above >= 0.0 { pos_col } else { neg_col };
        let b_col = if below >= 0.0 { pos_col } else { neg_col };
        (a_str, a_col, b_str, b_col)
    });
    let min_ab_w = ab_row
        .as_ref()
        .map_or(0.0, |(a, _, b, _)| (a.chars().count() + b.chars().count()) as f32 * font * 0.58 + 14.0);
    let bar_w = 132.0f32.max(min_ab_w).min((plot.w - pad * 2.0 - 20.0).max(112.0));
    let bar_h = 7.0f32;
    let box_w = bar_w + pad * 2.0;
    let box_h = if ab_row.is_some() { 56.0f32 } else { 40.0f32 };
    let bx = plot.right() - box_w - 10.0;
    let by = plot.bottom() - box_h - 10.0;
    if bx <= plot.x + 20.0 || by <= plot.y + 20.0 {
        return;
    }
    f.rect(bx, by, box_w, box_h, PILL_BG);
    f.stroke_rect(bx, by, box_w, box_h, 1.0, PILL_BORDER);

    let segs = 32usize;
    let seg_w = bar_w / segs as f32;
    let signed = s.metric.is_signed();
    for i in 0..segs {
        let u = (i as f32 + 0.5) / segs as f32;
        let t = if signed { u * 2.0 - 1.0 } else { u };
        let rgb = s.palette.sample_rgb(t);
        f.rect(
            bx + pad + i as f32 * seg_w,
            by + 6.0,
            seg_w + 0.4,
            bar_h,
            Color { r: rgb[0], g: rgb[1], b: rgb[2], a: 0xff },
        );
    }

    let num_y = by + 19.5;
    let c = f64::from(ceiling);
    if signed {
        let neg_lbl = s.metric.format_value(-c);
        let pos_lbl = s.metric.format_value(c);
        f.text(bx + pad, num_y, neg_lbl, TEXT_BRIGHT, Align::Left, Baseline::Middle, font, None, Some(plot));
        f.text(bx + box_w * 0.5, num_y, "0".to_string(), TEXT_MUTED, Align::Center, Baseline::Middle, font, None, Some(plot));
        f.text(bx + box_w - pad, num_y, pos_lbl, TEXT_BRIGHT, Align::Right, Baseline::Middle, font, None, Some(plot));
    } else {
        let hi_lbl = s.metric.format_value(c);
        f.text(bx + pad, num_y, "0".to_string(), TEXT_MUTED, Align::Left, Baseline::Middle, font, None, Some(plot));
        f.text(bx + box_w - pad, num_y, hi_lbl, TEXT_BRIGHT, Align::Right, Baseline::Middle, font, None, Some(plot));
    }

    let metric_lbl = if dealer_suffix.is_empty() {
        s.metric.label().to_string()
    } else {
        format!("{}{}", s.metric.label(), dealer_suffix)
    };
    f.text(
        bx + box_w * 0.5,
        by + 30.5,
        metric_lbl,
        TEXT_MUTED,
        Align::Center,
        Baseline::Middle,
        (font - 0.5).max(8.5),
        None,
        Some(plot),
    );

    if let Some((a_str, a_col, b_str, b_col)) = ab_row {
        f.hline(bx + pad, bx + box_w - pad, by + 37.5, 1.0, PILL_BORDER);
        let ab_y = by + 46.5;
        let ab_font = (font - 0.2).max(8.8);
        f.text(bx + pad, ab_y, a_str, a_col, Align::Left, Baseline::Middle, ab_font, None, Some(plot));
        f.text(bx + box_w - pad, ab_y, b_str, b_col, Align::Right, Baseline::Middle, ab_font, None, Some(plot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_grid_matrix_json_matches_orderbook_magnifier_schema() {
        let flat = vec![
            5.0, 58.0, 2.0,
            1_700_000_000_000.0, 2.0, 55.0, -50_000.0, 60.0, 80_000.0,
            1_700_000_300_000.0, 2.0, 55.0, -60_000.0, 60.0, 95_000.0,
        ];
        let grid = OptionsGrid::from_packed(&flat);
        let s = OptionsSettings {
            metric: OptionMetric::NetGex,
            expiry: ExpiryFilter::All,
            basis: OptionBasis::OpenInterest,
            palette: OptionsPalette::from_index(10),
            sensitivity: 16.0,
            opacity: 0.85,
            volumetric: true,
            magnifier: true,
            nodes: true,
            zero_line: false,
            venues: 7,
            node_pct: 1,
            low_nodes: 0,
            magnifier_size: 1,
        };
        let raw = grid
            .matrix_json(60.0, Some(1_700_000_300_000), 58.0, 1_700_000_300_000, 58.0, 0.5, s, 2, 3)
            .expect("matrix json");
        assert!(raw.contains("\"layer\":\"options\""), "{raw}");
        assert!(raw.contains("\"metric\":\"Net GEX\""), "{raw}");
        assert!(raw.contains("\"signed\":true"), "{raw}");
        assert!(raw.contains("\"labels\":"), "{raw}");
        assert!(raw.contains("\"colors\":"), "{raw}");
        assert!(raw.contains("\"posLabel\":"), "{raw}");
        assert!(raw.contains("\"negLabel\":"), "{raw}");
        assert!(
            grid.matrix_json(60.0, None, 58.0, 1_700_000_300_000, 58.0, 0.5, s, 2, 3).is_none(),
            "hovering in empty space past the last candle must not show magnifier"
        );
    }

    #[test]
    fn options_grid_unpacks_signed_values_and_emits_gpu_heatmap_cmd() {
        let flat = vec![
            5.0, 58.0, 2.0,
            1_700_000_000_000.0, 2.0, 55.0, -50_000.0, 60.0, 80_000.0,
            1_700_000_300_000.0, 2.0, 55.0, -60_000.0, 60.0, 95_000.0,
        ];
        let grid = OptionsGrid::from_packed(&flat);
        assert_eq!(grid.times.len(), 2);
        assert_eq!(grid.prices, vec![55.0, 60.0]);
        assert_eq!(grid.value_at(0, 0), Some(-50_000.0));
        assert_eq!(grid.value_at(1, 1), Some(95_000.0));
        assert_eq!(grid.flips.len(), 2);

        let mut frame = Frame::default();
        frame.begin(800.0, 400.0, 1.0, PILL_BG);
        frame.gpu_heatmaps = true;
        let mut raster = OptionsRaster::default();
        let x_of = |t: i64| Some(if t == 1_700_000_000_000 { 100.0 } else { 120.0 });
        let y = |p: f64| 300.0 - (p as f32) * 3.0;
        let fmt_p = |p: f64| format!("{p:.2}");
        let fmt_t = |t: i64| format!("{t}");
        let view = View {
            plot: Rect { x: 0.0, y: 0.0, w: 800.0, h: 400.0 },
            x_of: &x_of,
            y: &y,
            bar_spacing: 10.0,
            font: 11.0,
            format_price: &fmt_p,
            format_time: &fmt_t,
            crosshair: None,
            hover_price: 58.0,
            hover_time: None,
            spot_fallback: 58.0,
            dealer_pct: 0.0,
        };
        let settings = OptionsSettings {
            metric: OptionMetric::NetGex,
            expiry: ExpiryFilter::All,
            basis: OptionBasis::OpenInterest,
            palette: OptionsPalette::Ember,
            sensitivity: 16.0,
            opacity: 0.85,
            volumetric: true,
            magnifier: false,
            nodes: true,
            zero_line: true,
            venues: 7,
            node_pct: 1,
            low_nodes: 0,
            magnifier_size: 1,
        };
        paint_surface(&mut frame, &view, &grid, settings, &mut raster, 1);
        // History starts at x0 = 95 > plot.x = 0, so a 1-col left backfill [0..95] + 2-col main [95..125] emit.
        assert_eq!(frame.heatmaps.len(), 2);
        let bf = &frame.heatmaps[0];
        assert_eq!(bf.width, 1);
        assert_eq!(bf.height, 2);
        assert!((bf.x - 0.0).abs() < 0.01);
        assert!((bf.w - 95.0).abs() < 0.01);
        let cmd = &frame.heatmaps[1];
        assert!(cmd.dual);
        assert_eq!(cmd.lens, 5);
        assert_eq!(cmd.width, 2);
        assert_eq!(cmd.height, 2);
        assert_ne!(bf.data_key, cmd.data_key);
        // Row 0 in texture = strike 60 (positive, side = 1.0), row 1 = strike 55 (negative, side = 0.0).
        assert_eq!(cmd.cells[1], 1.0);
        assert_eq!(cmd.cells[5], 0.0);

        let tags = paint_overlays(&mut frame, &view, &grid, settings, &[]);
        assert!(!tags.is_empty());

        // Narrow mobile viewport renders compact coloured ▲/▼ Above/Below readout inside the bottom-right colourbar card.
        let mut mobile_frame = Frame::default();
        mobile_frame.begin(320.0, 500.0, 1.0, PILL_BG);
        let mobile_view = View {
            plot: Rect { x: 0.0, y: 0.0, w: 320.0, h: 500.0 },
            ..view
        };
        let _ = paint_overlays(&mut mobile_frame, &mobile_view, &grid, settings, &[]);
        assert!(
            !mobile_frame.texts.iter().any(|t| t.text.contains("Above") || t.text.contains("Below")),
            "old verbose bottom-left Above/Below readout must be replaced by compact ▲/▼ inside colourbar",
        );
        let up = mobile_frame.texts.iter().find(|t| t.text.starts_with("▲ ")).expect("compact ▲ above readout");
        let dn = mobile_frame.texts.iter().find(|t| t.text.starts_with("▼ ")).expect("compact ▼ below readout");
        assert_ne!(up.color, dn.color, "positive above and negative below must use distinct sign colours");
        assert!(up.x < dn.x && (up.y - dn.y).abs() < 1.0 && up.y > 434.0 && up.y < 490.0);
    }
}
