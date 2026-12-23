//! muara-wasm — what the browser worker calls.
//!
//! Numbers cross the boundary as typed arrays and plain values, never as JSON:
//! the browser's own `JSON.parse` reads exchange messages, and this side
//! receives only what it needs. The chart itself lives in `muara-render`;
//! this crate uploads its frames.

mod gl;
mod js;
mod text;

use js_sys::{Array, Object};
use muara_codec::TickCandles;
use muara_core::chart::{engine_series, profile_overlay, profile_spec_for};
use muara_core::indicators::live_flow::decode_prints;
use muara_core::indicators::profile::ProfileBasis;
use muara_core::indicators::{rsi, stoch_rsi};
use muara_core::live::{Kline, LiveBar, LiveFeed};
use muara_core::studies::STUDIES;
use muara_core::timeframe::fold;
use muara_core::{ChartTimeframe, Interval};
use muara_render::drawings::Dash;
use muara_render::{Anchor, Chart, DrawingKind, DrawingShape, DrawingStyle, Event, Magnet};
use wasm_bindgen::prelude::*;

use crate::js::{candles, columns, get, obj, opt, set, with_taker};

#[wasm_bindgen(start)]
pub fn start() {
    std::panic::set_hook(Box::new(|info| web_sys::console::error_1(&JsValue::from_str(&format!("muara engine panic: {info}")))));
}

fn timeframe(tf: &str) -> Result<ChartTimeframe, JsValue> {
    ChartTimeframe::parse(tf).ok_or_else(|| JsValue::from_str(&format!("unknown timeframe: {tf}")))
}

/// A drawing's style: a flat object of strings (numbers and booleans are read too).
fn style(value: &JsValue) -> DrawingStyle {
    let entries = Object::entries(&Object::from(value.clone()));
    let pairs: Vec<(String, String)> = entries
        .iter()
        .filter_map(|e| {
            let e = Array::from(&e);
            let key = e.get(0).as_string()?;
            let v = e.get(1);
            let text = v.as_string().or_else(|| v.as_f64().map(muara_core::format::plain)).or_else(|| v.as_bool().map(|b| if b { "1".into() } else { "0".into() }))?;
            Some((key, text))
        })
        .collect();
    DrawingStyle::from_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

#[wasm_bindgen]
pub struct ChartEngine {
    chart: Chart,
    gl: gl::Surface,
    text: text::TextLayer,
    /// The liquidation feed, on a 2D canvas over the other two.
    feed: text::TextLayer,
    /// The size it is shown at, to go back to after drawing a picture larger.
    size: (f32, f32, f32),
}

#[wasm_bindgen]
impl ChartEngine {
    #[wasm_bindgen(constructor)]
    /// `flat` draws shapes with the 2D canvas even where WebGL2 is there — the
    /// path older iPhones take, forced so it can be looked at anywhere.
    pub fn new(gl_canvas: web_sys::OffscreenCanvas, text_canvas: web_sys::OffscreenCanvas, feed_canvas: web_sys::OffscreenCanvas, tf: &str, flat: bool) -> Result<ChartEngine, JsValue> {
        let mut chart = Chart::new(timeframe(tf)?);
        let text = text::TextLayer::new(text_canvas)?;
        let feed = text::TextLayer::new(feed_canvas)?;
        chart.set_char_width(text.char_width(chart.theme().font_px));
        let gl = if flat { gl::Surface::Flat(gl::Flat::new(gl_canvas)?) } else { gl::Surface::new(gl_canvas)? };
        let is_gpu = matches!(gl, gl::Surface::Gpu(_));
        chart.set_smooth_lines(is_gpu);
        chart.set_gpu_heatmaps(is_gpu);
        Ok(Self { chart, gl, text, feed, size: (0.0, 0.0, 1.0) })
    }

    /// The shapes' GPU context is back after the browser took it away: made
    /// ready again, and the chart drawn anew on the next frame.
    pub fn restore_gpu(&mut self) -> Result<(), JsValue> {
        self.gl.restore()?;
        self.chart.touch();
        Ok(())
    }

    /// What draws the shapes: `webgl2`, or `2d` where a worker has no WebGL2.
    pub fn renderer(&self) -> String {
        self.gl.kind().to_string()
    }

    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) {
        self.size = (width, height, dpr);
        self.chart.resize(width, height, dpr);
    }

    /// Draw the chart as it stands into `canvas` at `scale` the pixels, for a
    /// picture to keep. The 2D renderer draws it: a still costs nothing to draw
    /// slowly, and its pixels can be read back where a GPU canvas in a worker
    /// cannot be counted on to hold them. `mark`: the muara mark in it, as a
    /// picture passed on carries; a page of muara's own showing it leaves it out.
    pub fn draw_into(&mut self, shapes: web_sys::OffscreenCanvas, labels: web_sys::OffscreenCanvas, scale: f32, now: f64, mark: bool) -> Result<(), JsValue> {
        self.chart.set_wall_clock(js_sys::Date::now() as i64);
        let (width, height, dpr) = self.size;
        let mut surface = gl::Surface::Flat(gl::Flat::new(shapes)?);
        let mut text = text::TextLayer::new(labels)?;
        let smooth = matches!(self.gl, gl::Surface::Gpu(_));
        self.chart.set_smooth_lines(false);
        self.chart.set_gpu_heatmaps(false);
        // A picture carries the mark in it, as it stands still.
        self.chart.set_page_mark(!mark);
        self.chart.resize(width, height, dpr * scale);
        self.chart.touch();
        let frame = self.chart.render(now as i64);
        surface.draw(frame);
        text.draw(frame);
        text.draw_layer(self.chart.render_feed(now as i64), false);
        // Back to the size and the renderer it is shown at.
        self.chart.set_smooth_lines(smooth);
        self.chart.set_gpu_heatmaps(smooth);
        self.chart.set_page_mark(true);
        self.chart.resize(width, height, dpr);
        self.chart.touch();
        Ok(())
    }

    pub fn set_timeframe(&mut self, tf: &str) -> Result<(), JsValue> {
        self.chart.set_timeframe(timeframe(tf)?);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_candles(&mut self, time: &[f64], open: &[f64], high: &[f64], low: &[f64], close: &[f64], volume: &[f64], buy: &[f64]) {
        self.chart.set_candles(with_taker(candles(time, open, high, low, close, volume), buy));
    }

    /// The daily bars the chart's own were folded from, for key levels that open
    /// inside a bar longer than a day. Empty clears them.
    pub fn set_days(&mut self, time: &[f64], open: &[f64], high: &[f64], low: &[f64], close: &[f64]) {
        let volume = vec![0.0; time.len()];
        self.chart.set_days(candles(time, open, high, low, close, &volume));
    }

    /// A formula's lines, fills and marks from the formula module, a bar each of the chart's closed bars, and with `live` the forming one.
    pub fn set_formula(&mut self, id: &str, label: &str, meta: &str, values: &[f64], live: bool) {
        self.chart.set_formula(id, label, meta, values, live);
    }

    /// The formulas still on the chart, comma-separated ids: the rest are let go.
    pub fn keep_formulas(&mut self, ids: &str) {
        self.chart.keep_formulas(ids);
    }

    /// VWAP levels' hourly bars, or with `daily` their daily ones.
    #[allow(clippy::too_many_arguments)]
    pub fn set_level_bars(&mut self, daily: bool, time: &[f64], open: &[f64], high: &[f64], low: &[f64], close: &[f64], volume: &[f64]) {
        self.chart.set_level_bars(daily, candles(time, open, high, low, close, volume));
    }

    /// The forming bar with its buyers unknown: they are read off its footprint row, else estimated.
    pub fn set_live(&mut self, open_time: f64, open: f64, high: f64, low: f64, close: f64, volume: f64) {
        self.set_live_taker(open_time, open, high, low, close, volume, -1.0);
    }

    /// The forming bar with what market buyers took of its volume; below 0 where unknown.
    #[allow(clippy::too_many_arguments)]
    pub fn set_live_taker(&mut self, open_time: f64, open: f64, high: f64, low: f64, close: f64, volume: f64, taker_buy: f64) {
        self.chart.set_live(Some(LiveBar { open_time: open_time as i64, open, high, low, close, volume, taker_buy: (taker_buy.is_finite() && taker_buy >= 0.0).then_some(taker_buy), closed: false }));
    }

    /// Live trades for the tape, as `[time_ms, price, qty, buy (1 the taker bought, 0 sold), …]`, oldest
    /// first; qty in coins. A trade with any other side value (or a time that is not finite) is skipped. They go into the footprint's rows at once, so the footprint, the visible,
    /// session and fixed range profiles and the forming bar's delta read them on the next frame. A
    /// trade before the join (`set_trade_join`, else the first trade ever pushed) is the history's and
    /// is left out. Nothing tells one trade from another: push each once. The candle itself (price,
    /// volume) still comes from `set_live`.
    pub fn push_trades(&mut self, flat: &[f64]) {
        self.chart.push_trades(&decode_prints(flat));
    }

    /// The footprint history covers every trade before `time_ms`. Call with the time the history was
    /// read (never earlier than the trade stream began), after its rows are set; again after each read
    /// and after the stream reconnects. A bar the tape holds is let go (all of it once closed, else its
    /// trades before `time_ms`) only where a row new or holding more volume was set for it since the
    /// last call; otherwise the tape keeps it. The join moves forward only. It does not touch the
    /// bubbles' own bins: see `set_bubble_join`.
    pub fn set_trade_join(&mut self, time_ms: f64) {
        if time_ms.is_finite() && time_ms > 0.0 {
            self.chart.set_trade_join(time_ms as i64);
        }
    }

    /// `set_trade_join` for the bins of `set_bubble_bins`, which are fetched apart from the footprint:
    /// call with the time those bins were read, after they are set.
    pub fn set_bubble_join(&mut self, time_ms: f64) {
        if time_ms.is_finite() && time_ms > 0.0 {
            self.chart.set_bubble_join(time_ms as i64);
        }
    }

    /// Forgets the tape and its joins: another market's trades follow.
    pub fn clear_trades(&mut self) {
        self.chart.clear_trades();
    }

    pub fn clear_live(&mut self) {
        self.chart.set_live(None);
    }

    /// One liquidation to ping beside the candles: `at` is when it reached us.
    pub fn push_liquidation(&mut self, usd: f64, long: bool, mark: u8, at: f64) {
        self.chart.push_liquidation(usd, long, mark, at as i64);
    }

    /// Exchange `index`'s mark, drawn on the feed rows of hits from there.
    pub fn set_mark(&mut self, index: u8, box_size: f32, spec: &str) {
        self.text.set_mark(index, box_size, spec);
        self.feed.set_mark(index, box_size, spec);
        self.chart.touch();
    }

    pub fn clear_liquidations(&mut self) {
        self.chart.clear_liquidations();
    }

    pub fn set_studies(&mut self, raw: &str) {
        self.chart.set_studies(raw);
    }

    /// Summed open interest from the server: candles of one step, oldest first.
    pub fn set_open_interest(&mut self, time: &[f64], open: &[f64], high: &[f64], low: &[f64], close: &[f64]) {
        let n = time.len().min(open.len()).min(high.len()).min(low.len()).min(close.len());
        self.chart.set_open_interest((0..n).map(|i| (time[i] as i64, [open[i], high[i], low[i], close[i]])).collect());
    }

    pub fn set_styles(&mut self, raw: &str) {
        self.chart.set_styles(raw);
    }

    pub fn set_hidden(&mut self, raw: &str) {
        self.chart.set_hidden(raw);
    }

    /// TPO options as `key=value;key=value`, named as MMT names them.
    pub fn set_tpo_settings(&mut self, raw: &str) {
        self.chart.set_tpo_settings(raw);
    }

    /// Profiles expanded, merged and split by hand, as `e=t,t;m=t;s=t`.
    pub fn set_tpo_edits(&mut self, raw: &str) {
        self.chart.set_tpo_edits(raw);
    }

    /// The reader's time zone, as minutes east of UTC.
    pub fn set_utc_offset(&mut self, minutes: i32) {
        self.chart.set_utc_offset(minutes);
    }

    /// `1d`, `1w`, `1M`, `asia`, `london`, `ny`, `intraday` or `custom` draws
    /// TPO profiles of that period; empty, candles.
    pub fn set_tpo(&mut self, raw: &str) {
        self.chart.set_tpo(raw);
    }

    pub fn set_log_scale(&mut self, log: bool) {
        self.chart.set_log_scale(log);
    }

    /// Negative clears the override.
    pub fn set_price_decimals(&mut self, decimals: i32) {
        self.chart.set_price_decimals(usize::try_from(decimals).ok());
    }

    pub fn set_pane_weights(&mut self, raw: &str) {
        self.chart.set_pane_weights(raw);
    }

    /// RSI and Stoch RSI in one pane, or each in its own.
    pub fn set_pct_apart(&mut self, apart: bool) {
        self.chart.set_pct_apart(apart);
    }

    pub fn set_theme_value(&mut self, key: &str, value: &str) -> bool {
        let ok = self.chart.set_theme_value(key, value);
        // Bold text is wider: the layout's character width is measured again either way.
        if ok && (key == "fontPx" || key == "fontBold") {
            self.text.bold = self.chart.theme().font_bold;
            let width = self.text.char_width(self.chart.theme().font_px);
            self.chart.set_char_width(width);
        }
        ok
    }

    /// Another market's candles are on the way: hold what is drawn, dimmed.
    pub fn set_loading(&mut self, loading: bool) {
        self.chart.set_loading(loading);
    }

    pub fn set_message(&mut self, message: &str) {
        self.chart.set_message((!message.is_empty()).then(|| message.to_string()));
    }

    /// `[{id, kind, points: [{time, price}], label, style: {key: string}}]`.
    pub fn set_drawings(&mut self, list: &Array) {
        let shapes = list
            .iter()
            .filter_map(|v| {
                let kind = DrawingKind::parse(&get(&v, "kind")?.as_string()?)?;
                let points = Array::from(&get(&v, "points")?)
                    .iter()
                    .filter_map(|p| Some(Anchor { time: get(&p, "time")?.as_f64()?, price: get(&p, "price")?.as_f64()? }))
                    .collect();
                Some(DrawingShape {
                    id: get(&v, "id").and_then(|i| i.as_f64()).map(|i| i as i64),
                    kind,
                    points,
                    label: get(&v, "label").and_then(|l| l.as_string()),
                    style: get(&v, "style").map_or_else(DrawingStyle::default, |s| style(&s)),
                    timeframe: get(&v, "timeframe").and_then(|t| t.as_string()).and_then(|t| ChartTimeframe::parse(&t)),
                })
            })
            .collect();
        self.chart.set_drawings(shapes);
    }

    /// NaN clears the selection.
    pub fn set_selected(&mut self, id: f64) {
        self.chart.set_selected((!id.is_nan()).then_some(id as i64));
    }

    /// An empty string selects the pointer; `style` is what the new drawing will get.
    pub fn set_tool(&mut self, tool: &str, tool_style: &JsValue) {
        let s = if tool_style.is_object() { style(tool_style) } else { DrawingStyle::default() };
        self.chart.set_tool_styled(DrawingKind::parse(tool), s);
    }

    pub fn set_shift(&mut self, shift: bool) {
        self.chart.set_shift(shift);
    }

    pub fn set_ctrl(&mut self, ctrl: bool) {
        self.chart.set_ctrl(ctrl);
    }

    /// The press under way is a finger's: alerts wait for a hold.
    pub fn set_touch(&mut self, touch: bool) {
        self.chart.set_touch(touch);
    }

    /// `off`, `weak` or `strong`.
    pub fn set_magnet(&mut self, mode: &str) {
        self.chart.set_magnet(match mode {
            "weak" => Magnet::Weak,
            "strong" => Magnet::Strong,
            _ => Magnet::Off,
        });
    }

    pub fn reset_view(&mut self) {
        self.chart.reset_view();
    }

    pub fn set_auto_scale(&mut self) {
        self.chart.set_auto_scale();
    }

    /// NaN shows every bar.
    pub fn show_range(&mut self, days: f64) {
        self.chart.show_range((!days.is_nan()).then_some(days));
    }

    /// The bars from `from` to `to`, in ms, fill the plot.
    pub fn show_span(&mut self, from: f64, to: f64) {
        self.chart.show_span(from as i64, to as i64);
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) {
        self.chart.pointer_move(x, y);
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, button: u16) {
        self.chart.pointer_down(x, y, button);
    }

    pub fn pointer_up(&mut self, x: f32, y: f32) {
        self.chart.pointer_up(x, y);
    }

    pub fn pointer_hold(&mut self, x: f32, y: f32) {
        self.chart.pointer_hold(x, y);
    }

    pub fn pointer_leave(&mut self) {
        self.chart.pointer_leave();
    }

    /// The open time under this chart's own crosshair, for the other charts of
    /// a layout keeping them in step; undefined while it has none.
    pub fn crosshair_time(&self) -> Option<f64> {
        self.chart.crosshair_time().map(|t| t as f64)
    }

    /// Another chart's crosshair time, drawn here; undefined takes it away.
    pub fn set_linked_crosshair(&mut self, time: Option<f64>) {
        self.chart.set_linked_crosshair(time.map(|t| t as i64));
    }

    /// The time at the plot's right edge; undefined before there are bars.
    pub fn edge_time(&self) -> Option<f64> {
        self.chart.edge_time().map(|t| t as f64)
    }

    /// Scrolled so the right edge is where another chart of the layout has its own.
    pub fn set_edge_time(&mut self, time: f64) {
        self.chart.set_edge_time(time as i64);
    }

    pub fn set_replay(&mut self, on: bool) {
        self.chart.set_replay(on);
    }

    pub fn bar_time_at(&self, x: f32) -> Option<f64> {
        self.chart.bar_time_at(x).map(|t| t as f64)
    }

    pub fn show_newest(&mut self) {
        self.chart.show_newest();
    }

    pub fn pin_view(&mut self, time: f64) {
        self.chart.pin_view(time as i64);
    }

    pub fn right_room(&self) -> f64 {
        self.chart.right_room()
    }

    pub fn double_click(&mut self, x: f32, y: f32) {
        self.chart.double_click(x, y);
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        self.chart.wheel(x, y, dx, dy)
    }

    pub fn key(&mut self, key: &str) -> bool {
        self.chart.key(key)
    }

    /// The price at a height on the chart's main pane: where a line dragged from the page lands.
    pub fn price_at(&self, y: f32) -> f64 {
        self.chart.price_at_y(y)
    }

    pub fn cursor(&self) -> String {
        self.chart.cursor().css().to_string()
    }

    pub fn visible_from(&self) -> f64 {
        self.chart.visible_from()
    }

    pub fn precision(&self) -> u32 {
        self.chart.precision() as u32
    }

    /// Draw what changed since the last frame: the chart, the liquidation feed
    /// over it, or both. Returns whether the chart was drawn.
    pub fn draw(&mut self, now: f64) -> bool {
        self.chart.set_wall_clock(js_sys::Date::now() as i64);
        let now = now as i64;
        let chart = self.chart.needs_render(now);
        if chart {
            let frame = self.chart.render(now);
            self.gl.draw(frame);
            self.text.draw(frame);
        }
        // Over a chart drawn anew, whose panes may have moved, or as a hit moves.
        if chart || self.chart.needs_feed(now) {
            self.feed.draw_layer(self.chart.render_feed(now), true);
        }
        chart
    }

    pub fn take_events(&mut self) -> Array {
        self.chart
            .take_events()
            .into_iter()
            .map(|e| {
                let o = obj();
                match e {
                    Event::DrawingCreated { kind, points, pane } => {
                        set(&o, "type", "drawingCreated");
                        set(&o, "kind", kind.as_str());
                        if let Some(group) = pane {
                            set(&o, "pane", group.as_str());
                        }
                        let list: Array = points.iter().map(|p| JsValue::from(js::point(p.time, p.price))).collect();
                        set(&o, "points", list);
                    }
                    Event::SelectionChanged(id) => {
                        set(&o, "type", "selection");
                        set(&o, "id", opt(id.map(|i| i as f64)));
                    }
                    Event::DeleteRequested(id) => {
                        set(&o, "type", "delete");
                        set(&o, "id", id as f64);
                    }
                    Event::DrawingChanged { id, points } => {
                        set(&o, "type", "drawingChanged");
                        set(&o, "id", id as f64);
                        let list: Array = points.iter().map(|p| JsValue::from(js::point(p.time, p.price))).collect();
                        set(&o, "points", list);
                    }
                    Event::EditRequested(id) => {
                        set(&o, "type", "editRequested");
                        set(&o, "id", id as f64);
                    }
                    Event::ToolFinished => set(&o, "type", "toolFinished"),
                    Event::NeedHistory { before } => {
                        set(&o, "type", "needHistory");
                        set(&o, "before", before as f64);
                    }
                    Event::PaneWeightsChanged(value) => {
                        set(&o, "type", "paneWeights");
                        set(&o, "value", value);
                    }
                    Event::FootprintTableChanged(row) => {
                        set(&o, "type", "footprintTable");
                        set(&o, "value", f64::from(row));
                    }
                    Event::AlertMoved { id, price } => {
                        set(&o, "type", "alertMoved");
                        set(&o, "id", id as f64);
                        set(&o, "price", price);
                    }
                    Event::AutoScaleChanged(on) => {
                        set(&o, "type", "autoScale");
                        set(&o, "value", on);
                    }
                }
                JsValue::from(o)
            })
            .collect()
    }

    pub fn legend(&self) -> JsValue {
        let l = self.chart.legend();
        let o = obj();
        set(&o, "index", opt(l.index.map(|i| i as f64)));
        set(&o, "time", l.time as f64);
        set(&o, "ohlc", l.ohlc);
        set(&o, "change", l.change);
        set(&o, "up", l.up);
        set(&o, "volume", l.volume);
        let values = obj();
        for (k, v) in l.values {
            set(&values, &k, v);
        }
        set(&o, "values", values);
        match l.cursor {
            Some((y, price)) => {
                let c = obj();
                set(&c, "y", f64::from(y));
                set(&c, "price", price);
                set(&o, "cursor", c);
            }
            None => set(&o, "cursor", JsValue::NULL),
        }
        set(&o, "axisX", f64::from(l.axis_x));
        let panes = Array::new();
        for (group, top) in l.panes {
            let p = obj();
            set(&p, "group", group);
            set(&p, "top", f64::from(top));
            panes.push(&p);
        }
        set(&o, "panes", panes);
        set(&o, "barX", opt(l.bar_x.map(f64::from)));
        match l.alert {
            Some((id, y)) => {
                let a = obj();
                set(&a, "id", id as f64);
                set(&a, "y", f64::from(y));
                set(&o, "alert", a);
            }
            None => set(&o, "alert", JsValue::NULL),
        }
        match l.live {
            Some((id, y)) => {
                let a = obj();
                set(&a, "id", id as f64);
                set(&a, "y", f64::from(y));
                set(&o, "live", a);
            }
            None => set(&o, "live", JsValue::NULL),
        }
        match l.flow {
            Some((index, x, y)) => {
                let m = obj();
                set(&m, "index", index as f64);
                set(&m, "x", f64::from(x));
                set(&m, "y", f64::from(y));
                set(&o, "flow", m);
            }
            None => set(&o, "flow", JsValue::NULL),
        }
        match l.footprint {
            Some(cell) => {
                let c = obj();
                set(&c, "time", cell.time as f64);
                set(&c, "price", cell.price);
                set(&c, "step", cell.step);
                set(&c, "buy", cell.buy);
                set(&c, "sell", cell.sell);
                set(&c, "x", f64::from(cell.x));
                set(&c, "y", f64::from(cell.y));
                set(&o, "footprint", c);
            }
            None => set(&o, "footprint", JsValue::NULL),
        }
        match l.tpo {
            Some(h) => {
                let t = obj();
                set(&t, "start", h.start as f64);
                set(&t, "end", h.end as f64);
                set(&t, "prev", opt(h.prev.map(|v| v as f64)));
                set(&t, "next", opt(h.next.map(|v| v as f64)));
                set(&t, "expanded", h.expanded);
                set(&t, "merged", h.merged);
                set(&t, "splitAt", opt(h.split_at.map(|v| v as f64)));
                let prices = Array::new();
                for (name, price) in h.prices {
                    let pair = Array::new();
                    pair.push(&JsValue::from(name));
                    pair.push(&JsValue::from(price));
                    prices.push(&pair);
                }
                set(&t, "prices", prices);
                set(&o, "tpo", t);
            }
            None => set(&o, "tpo", JsValue::NULL),
        }
        match l.mark {
            Some((x, y, accent, bear)) => {
                let m = obj();
                set(&m, "x", f64::from(x));
                set(&m, "y", f64::from(y));
                set(&m, "accent", accent.css());
                set(&m, "bear", bear.css());
                set(&o, "mark", m);
            }
            None => set(&o, "mark", JsValue::NULL),
        }
        o.into()
    }

    /// The page draws the mark over this chart; a capture still paints its own.
    pub fn set_page_mark(&mut self, on: bool) {
        self.chart.set_page_mark(on);
    }

    /// The market's active price alerts, as `[id, price, id, price, …]`.
    /// `[id, price, rgba, dash, width, …]`: see `alert_lines`.
    pub fn set_alerts(&mut self, flat: &[f64]) {
        self.chart.set_alerts(alert_lines(flat));
    }

    /// Minutes whose taker flow ran hard, as `[at, price, usd, …]`, oldest first.
    pub fn set_flow(&mut self, flat: &[f64]) {
        let marks = flat
            .chunks_exact(3)
            .filter(|c| c[1].is_finite() && c[1] > 0.0 && c[2].is_finite())
            .map(|c| muara_render::chart::FlowMark { at: c[0] as i64, price: c[1], usd: c[2] })
            .collect();
        self.chart.set_flow(marks);
    }

    /// The large trades for the Big traders study, as `[time, price, qty, buy (1 or 0), trades, …]`, oldest first.
    pub fn set_big_trades(&mut self, flat: &[f64]) {
        let trades = flat
            .chunks_exact(5)
            .filter(|c| c[1].is_finite() && c[1] > 0.0 && c[2].is_finite() && c[2] > 0.0)
            .map(|c| muara_core::indicators::big_traders::Trade { time: c[0] as i64, price: c[1], qty: c[2], buy: c[3] >= 0.5, trades: c[4].max(1.0) as u32 })
            .collect();
        self.chart.set_big_trades(trades);
    }

    /// The exchange's own price step for the market, 0 where unknown: the Big traders study rounds an
    /// order's price to it and widens a zone by it, as the reference does.
    pub fn set_price_tick(&mut self, tick: f64) {
        self.chart.set_price_tick(tick);
    }

    /// The market's live fills for the Big traders study, as `[time, price, coins, bought (1 or 0), …]`,
    /// oldest first: joined into taker orders as they come. `fresh`: let go of the ones before first.
    pub fn push_big_fills(&mut self, flat: &[f64], fresh: bool) {
        if fresh {
            self.chart.clear_big_fills();
        }
        let fills: Vec<(i64, f64, f64, bool)> = flat.chunks_exact(4).map(|c| (c[0] as i64, c[1], c[2], c[3] >= 0.5)).collect();
        self.chart.push_big_fills(&fills);
    }

    /// Volume by price, flat: for each bar, its time, how many levels follow,
    /// the most and least its delta reached, then each level as price, coins
    /// bought, coins sold. One array rather than a tree of objects, because a
    /// busy screen is fifty thousand numbers. `fitted`: the rows join as the
    /// chart zooms out, rather than each covering `grid` as the reader set it.
    /// Volume Bubble Delta's own bins, flattened as for `set_footprint`, each row `bin` wide.
    pub fn set_bubble_bins(&mut self, flat: &[f64], bin: f64) {
        self.chart.set_bubble_bins(footprint_bars(flat), bin);
    }

    /// Only the bars from the first that differs from the last call are read again.
    pub fn set_footprint(&mut self, flat: &[f64], grid: f64, fitted: bool) {
        let (keys, at) = bar_marks(flat, 4, 3);
        self.chart.set_footprint_keyed(keys, grid, fitted, |i| plain_bar(one_bar(flat, &at, i)));
    }
}

/// Where each packed bar sits, and its `(time, hash)`: `header` numbers, the second the count of
/// levels, then `per` numbers a level.
fn bar_marks(flat: &[f64], header: usize, per: usize) -> (Vec<(i64, u64)>, Vec<(usize, usize)>) {
    let (mut keys, mut at) = (Vec::new(), Vec::new());
    let seed = ((header as u64) << 8) ^ (per as u64);
    let mut i = 0usize;
    while i + header <= flat.len() {
        let count = flat[i + 1].max(0.0) as usize;
        let end = count.saturating_mul(per).saturating_add(i + header).min(flat.len());
        let hash = flat[i..end].iter().fold(seed, |h, v| (h.rotate_left(5) ^ v.to_bits()).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95));
        keys.push((flat[i] as i64, hash));
        at.push((i, end));
        i = end;
    }
    (keys, at)
}

fn one_bar<'a>(flat: &'a [f64], at: &[(usize, usize)], i: usize) -> &'a [f64] {
    let (start, end) = at[i];
    &flat[start..end]
}

/// A footprint bar from `[time, count, max delta, min delta, then price, bought, sold a level…]`; none with no level.
fn plain_bar(one: &[f64]) -> Option<muara_render::footprint::Bar> {
    let levels: Vec<(f64, f64, f64)> = one[4..].chunks_exact(3).filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[2].is_finite()).map(|c| (c[0], c[1], c[2])).collect();
    (!levels.is_empty()).then(|| muara_render::footprint::Bar { time: one[0] as i64, levels, max_delta: finite_or_zero(one[2]), min_delta: finite_or_zero(one[3]), ..Default::default() })
}

/// A footprint bar from `[time, count, max delta, min delta, row height, then price, buy, sell, buy usd, sell usd, buy count, sell count a level…]`.
fn ext_bar(one: &[f64]) -> Option<muara_render::footprint::Bar> {
    let mut levels = Vec::with_capacity((one.len() - 5) / 7);
    let mut level_extra = Vec::with_capacity(levels.capacity());
    for c in one[5..].chunks_exact(7) {
        if c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[2].is_finite() {
            levels.push((c[0], c[1], c[2]));
            level_extra.push((finite_or_zero(c[3]), finite_or_zero(c[4]), finite_or_zero(c[5]), finite_or_zero(c[6])));
        }
    }
    (!levels.is_empty()).then(|| muara_render::footprint::Bar { time: one[0] as i64, levels, level_extra, max_delta: finite_or_zero(one[2]), min_delta: finite_or_zero(one[3]), step: finite_or_zero(one[4]).max(0.0) })
}

/// Footprint bars packed as `plain_bar` reads them, one after another.
fn footprint_bars(flat: &[f64]) -> Vec<muara_render::footprint::Bar> {
    let (_, at) = bar_marks(flat, 4, 3);
    (0..at.len()).filter_map(|i| plain_bar(one_bar(flat, &at, i))).collect()
}

#[wasm_bindgen]
impl ChartEngine {

    /// Extended history + live footprint packer: a bar as `[time, count, max_delta,
    /// min_delta, row_height]` (row height 0 where unknown), then 7 numbers per
    /// level `[price, buy, sell, buy_usd, sell_usd, buy_cnt, sell_cnt]`.
    pub fn set_footprint_ext(&mut self, flat: &[f64], grid: f64, fitted: bool) {
        let (keys, at) = bar_marks(flat, 5, 7);
        self.chart.set_footprint_keyed(keys, grid, fitted, |i| ext_bar(one_bar(flat, &at, i)));
    }

    pub fn set_footprint_config(&mut self, raw: &str) {
        self.chart.set_footprint_config(raw);
    }

    pub fn footprint_detail(&self, x: f32, y: f32) -> String {
        self.chart.footprint_detail(x, y)
    }

    /// The footprint side panel's signals and zones, as JSON; empty with no footprint.
    pub fn footprint_report(&self) -> String {
        self.chart.footprint_report()
    }

    /// One footprint bar's facts by its open time, as JSON; empty where it has none.
    pub fn footprint_bar(&self, time: f64) -> String {
        self.chart.footprint_bar(time)
    }

    pub fn set_footprint_shown(&mut self, shown: bool) {
        self.chart.set_footprint_shown(shown);
    }

    /// `mode;valueArea;stats;profile;tableRow;signals;nakedPoc` — the mode by name, then 0 or 1, then a row's height, then CoinGlass signals & naked POC.
    pub fn set_footprint_options(&mut self, raw: &str) {
        self.chart.set_footprint_options(raw);
    }

    pub fn set_external_series(&mut self, kind: &str, time: &[f64], primary: &[f64], secondary: &[f64], fallback: &str) {
        let n = time.len().min(primary.len());
        let ts: Vec<i64> = time[..n].iter().map(|v| *v as i64).collect();
        let p: Vec<f64> = primary[..n].iter().map(|v| finite_or_zero(*v)).collect();
        let s: Vec<f64> = (0..n)
            .map(|i| secondary.get(i).copied().map(finite_or_zero).unwrap_or(0.0))
            .collect();
        self.chart.set_external_series(kind, ts, p, s, fallback.to_string());
    }

    pub fn set_liq_heatmap(&mut self, times: &[f64], prices: &[f64], step: f64, cells_flat: &[f64]) {
        let ts: Vec<i64> = times.iter().map(|t| *t as i64).collect();
        let grid = muara_render::heatmap::Grid::from_cells(ts, prices.to_vec(), step, cells_flat);
        self.chart.set_heatmap(0, grid);
    }

    /// Packed columns: `[time_ms, count, p0, usd0, p1, usd1, ...]` per column.
    pub fn set_book_heatmap(&mut self, step: f64, cols_flat: &[f64], symbol: &str) {
        self.chart.set_wall_symbol(symbol);
        let mut cols: Vec<(i64, Vec<(f64, f64)>)> = Vec::new();
        let mut i = 0usize;
        while i + 1 < cols_flat.len() {
            let t = cols_flat[i] as i64;
            let count = cols_flat[i + 1].max(0.0) as usize;
            i += 2;
            let end = (i + count * 2).min(cols_flat.len());
            let levels = cols_flat[i..end]
                .chunks_exact(2)
                .filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[1] > 0.0)
                .map(|c| (c[0], c[1]))
                .collect::<Vec<_>>();
            i = end;
            if t > 0 && !levels.is_empty() {
                cols.push((t, levels));
            }
        }
        let grid = muara_render::heatmap::Grid::from_columns(&cols, step);
        self.chart.set_heatmap(1, grid);
    }

    /// Packed live order book levels `[p0, qty0, p1, qty1, ...]` in coins, with native tick and nearer-side reach share.
    pub fn set_live_book(&mut self, tick: f64, reach: f64, flat: &[f64]) {
        let levels = flat
            .chunks_exact(2)
            .filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[1] > 0.0)
            .map(|c| (c[0], c[1]))
            .collect();
        // The clock the book's live tape samples by.
        self.chart.set_wall_clock(js_sys::Date::now() as i64);
        self.chart.set_live_book(tick, reach, levels);
    }

    /// Push one live full-book depth snapshot for wall tracking: flat `[p0, q0, p1, q1, ...]` in coins.
    pub fn push_live_depth(&mut self, t_ms: f64, bids: &[f64], asks: &[f64]) {
        self.chart.set_wall_clock(js_sys::Date::now() as i64);
        if !t_ms.is_finite() || !(t_ms > 0.0) {
            return;
        }
        let unpack = |flat: &[f64]| -> Vec<(f64, f64)> {
            flat.chunks_exact(2)
                .filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[1] > 0.0)
                .map(|c| (c[0], c[1]))
                .collect()
        };
        self.chart.push_live_depth(t_ms as i64, unpack(bids), unpack(asks));
    }

    /// Clear all stored live depth columns for wall tracking.
    pub fn clear_live_depth(&mut self) {
        self.chart.clear_live_depth();
    }

    /// Replace per-column book mids for history heatmap columns: flat `[t0, mid0, t1, mid1, ...]`; empty clears.
    pub fn set_book_heatmap_mids(&mut self, flat: &[f64]) {
        let mids: Vec<(i64, f64)> = flat
            .chunks_exact(2)
            .filter(|c| c[0].is_finite() && c[0] > 0.0 && c[1].is_finite() && c[1] > 0.0)
            .map(|c| (c[0] as i64, c[1]))
            .collect();
        self.chart.set_book_heatmap_mids(mids);
    }

    /// Serialize the live book tape to bytes for IndexedDB persistence.
    pub fn export_book_tape(&self) -> Vec<u8> {
        self.chart.export_book_tape()
    }

    /// Hydrate the live book tape from persisted bytes; returns whether the tape changed.
    pub fn import_book_tape(&mut self, bytes: &[u8]) -> bool {
        self.chart.import_book_tape(bytes)
    }

    /// Monotonic counter bumped whenever the live book tape changes.
    pub fn book_tape_generation(&self) -> f64 {
        self.chart.book_tape_generation() as f64
    }

    pub fn set_gex(&mut self, raw: &str) {
        self.chart.set_gex(raw);
    }

    /// Packed options heatmap: `[step, spot, col_count, (time_ms, count, k0, v0, ...), ...]`.
    pub fn set_options_heatmap(&mut self, packed: &[f64]) {
        let grid = muara_render::options_heatmap::OptionsGrid::from_packed(packed);
        self.chart.set_options_heatmap(grid);
    }

    /// Percentage (`0..100`) of total `|GEX|` signed by reconciled dealer flow.
    pub fn set_options_dealer_pct(&mut self, pct: f32) {
        self.chart.set_options_dealer_pct(pct);
    }

    pub fn heatmap_matrix(&self, x: f32, y: f32) -> String {
        self.chart.heatmap_matrix(x, y)
    }

    pub fn heatmap_stats(&self, layer: usize, screen_only: bool) -> String {
        self.chart.heatmap_stats(layer, screen_only)
    }

    pub fn book_walls(&mut self) -> String {
        self.chart.set_wall_clock(js_sys::Date::now() as i64);
        self.chart.book_walls()
    }

    pub fn select_wall(&mut self, price: f64, side: &str) {
        self.chart.select_wall(price, side);
    }

    /// Pins the liquidity heatmap's edge profile to the column at or before `time` (ms); 0, or the same column again, unpins.
    pub fn pin_book(&mut self, time: f64) {
        self.chart.pin_book(time);
    }

    /// The pinned column's time in ms, 0 while unpinned.
    pub fn book_pinned(&self) -> f64 {
        self.chart.book_pinned()
    }

    /// Pass 1m klines, 5m klines, and CoinGlass 5m order-flow buckets into the
    /// Fixed Range Volume Profile engine (`vprofile`).
    #[allow(clippy::too_many_arguments)]
    pub fn set_frvp_feed(
        &mut self,
        k1_time: &[f64],
        k1_high: &[f64],
        k1_low: &[f64],
        k1_close: &[f64],
        k1_vol: &[f64],
        k1_buy: &[f64],
        k5_time: &[f64],
        k5_high: &[f64],
        k5_low: &[f64],
        k5_close: &[f64],
        k5_vol: &[f64],
        k5_buy: &[f64],
        flow_flat: &[f64],
    ) {
        let pack = |t: &[f64], h: &[f64], l: &[f64], c: &[f64], v: &[f64], b: &[f64]| -> Vec<muara_core::Candle> {
            let n = t.len().min(h.len()).min(l.len()).min(c.len()).min(v.len()).min(b.len());
            (0..n)
                .map(|i| muara_core::Candle {
                    open_time: t[i] as i64,
                    open: c[i],
                    high: h[i],
                    low: l[i],
                    close: c[i],
                    volume: v[i],
                    quote_volume: None,
                    taker_buy: Some(b[i]),
                })
                .collect()
        };
        let mut flow = Vec::new();
        let mut i = 0usize;
        while i + 2 < flow_flat.len() {
            let time = flow_flat[i] as i64;
            let dur_ms = (flow_flat[i + 1] as i64).max(300_000);
            let count = flow_flat[i + 2].max(0.0) as usize;
            i += 3;
            let end = (i + count * 4).min(flow_flat.len());
            let levels = flow_flat[i..end]
                .chunks_exact(4)
                .filter(|x| x[0].is_finite() && x[1].is_finite() && x[2].is_finite() && x[3].is_finite())
                .map(|x| (x[0], x[1], x[2], x[3]))
                .collect::<Vec<_>>();
            i = end;
            if !levels.is_empty() {
                flow.push(muara_render::chart::FrvpFlowBar { time, dur_ms, levels });
            }
        }
        self.chart.set_frvp_feed(pack(k1_time, k1_high, k1_low, k1_close, k1_vol, k1_buy), pack(k5_time, k5_high, k5_low, k5_close, k5_vol, k5_buy), flow);
    }

    /// Real per-price delta & volume coverage for active profiles:
    /// `{ vpvr: Coverage | null, sessionTpo: [{ start, ...Coverage }], frvp: [{ id, ...Coverage }] }`
    /// where `Coverage` is `{ barsCovered, barsTotal, volumeCovered, volumeTotal, estimatedSource }`.
    pub fn delta_coverage(&self) -> JsValue {
        let pack = |c: muara_core::indicators::live_flow::Coverage| {
            let o = obj();
            set(&o, "barsCovered", c.bars_covered as f64);
            set(&o, "barsTotal", c.bars_total as f64);
            set(&o, "volumeCovered", c.volume_covered);
            set(&o, "volumeTotal", c.volume_total);
            set(&o, "estimatedSource", c.estimated_source);
            o
        };
        let (vpvr, session_tpo, frvp) = self.chart.delta_coverage();
        let out = obj();
        match vpvr {
            Some(c) => set(&out, "vpvr", pack(c)),
            None => set(&out, "vpvr", JsValue::NULL),
        }
        let sessions: Array = session_tpo
            .into_iter()
            .map(|(start, c)| {
                let o = pack(c);
                set(&o, "start", start as f64);
                JsValue::from(o)
            })
            .collect();
        set(&out, "sessionTpo", sessions);
        let frvps: Array = frvp
            .into_iter()
            .map(|(id, c)| {
                let o = pack(c);
                set(&o, "id", opt(id.map(|v| v as f64)));
                JsValue::from(o)
            })
            .collect();
        set(&out, "frvp", frvps);
        out.into()
    }

    pub fn studies(&self) -> Array {
        self.chart
            .studies_meta()
            .into_iter()
            .map(|s| {
                let o = obj();
                set(&o, "id", s.id);
                set(&o, "label", s.label);
                set(&o, "group", s.group);
                set(&o, "hidden", s.hidden);
                let lines: Array = s
                    .lines
                    .into_iter()
                    .map(|(id, label, color, width)| {
                        let l = obj();
                        set(&l, "id", id);
                        set(&l, "label", label);
                        set(&l, "color", color.css());
                        set(&l, "width", width);
                        JsValue::from(l)
                    })
                    .collect();
                set(&o, "lines", lines);
                let stats: Array = s
                    .stats
                    .into_iter()
                    .map(|(label, value)| {
                        let st = obj();
                        set(&st, "label", label);
                        set(&st, "value", value);
                        JsValue::from(st)
                    })
                    .collect();
                set(&o, "stats", stats);
                JsValue::from(o)
            })
            .collect()
    }
}

/// A `.tdc` payload (already inflated) as `{interval, time, open, high, low, close, volume}`.
#[wasm_bindgen]
pub fn decode_partition(bytes: &[u8]) -> Result<Object, JsValue> {
    let ticks = TickCandles::decode(bytes).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let o = columns(&ticks.to_candles());
    set(&o, "interval", ticks.interval.as_str());
    Ok(o)
}

/// A market's technical rating over bars oldest first, as JSON
/// (`muara_core::rating::technical`); empty under sixty bars.
#[wasm_bindgen]
pub fn symbol_rating(high: &[f64], low: &[f64], close: &[f64]) -> String {
    let Some(r) = muara_core::rating::technical(high, low, close) else { return String::new() };
    format!(
        "{{\"score\":{},\"label\":\"{}\",\"buy\":{},\"sell\":{},\"neutral\":{},\"ma\":[{},{}],\"osc\":[{},{},{}]}}",
        r.score,
        r.label(),
        r.buy,
        r.sell,
        r.neutral,
        r.ma.0,
        r.ma.1,
        r.osc.0,
        r.osc.1,
        r.osc.2
    )
}

/// Percent returns over 1W, 1M, 3M, 6M, YTD and 1Y from daily bars, NaN where no bar is that old.
#[wasm_bindgen]
pub fn symbol_returns(time: &[f64], close: &[f64]) -> Vec<f64> {
    let time: Vec<i64> = time.iter().map(|t| *t as i64).collect();
    muara_core::rating::returns(&time, close).iter().map(|r| r.unwrap_or(f64::NAN)).collect()
}

/// Where the chart bar holding `t` opens: a 2D bar on even days from the
/// epoch, a 2W one on every other Monday, a 3M one on the quarter.
#[wasm_bindgen]
pub fn bar_start(tf: &str, t: f64) -> Result<f64, JsValue> {
    Ok(timeframe(tf)?.align(t as i64) as f64)
}

/// Fold candles into a chart timeframe, dropping a bucket that has not closed.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn fold_candles(tf: &str, time: &[f64], open: &[f64], high: &[f64], low: &[f64], close: &[f64], volume: &[f64], buy: &[f64], now: f64) -> Result<Object, JsValue> {
    Ok(columns(&fold(&with_taker(candles(time, open, high, low, close, volume), buy), timeframe(tf)?, now as i64)))
}

#[wasm_bindgen]
pub fn timeframes() -> Array {
    ChartTimeframe::ALL
        .iter()
        .map(|tf| {
            let o = obj();
            set(&o, "value", tf.as_str());
            set(&o, "label", tf.label());
            set(&o, "group", match tf.source().interval {
                Interval::M1 | Interval::M5 | Interval::M15 | Interval::M30 => 0,
                Interval::H1 | Interval::H2 | Interval::H4 | Interval::H6 | Interval::H12 => 1,
                Interval::D1 => 2,
                Interval::W1 => 3,
                Interval::Mo1 => 4,
            });
            JsValue::from(o)
        })
        .collect()
}

/// Where a timeframe's bars come from: `{interval, group, base, live, barMs, baseMs}`.
#[wasm_bindgen]
pub fn timeframe_info(tf: &str) -> Result<Object, JsValue> {
    let tf = timeframe(tf)?;
    let source = tf.source();
    let approx = |i: Interval| i.ms().unwrap_or(30 * muara_core::time::DAY) as f64;
    let o = obj();
    set(&o, "timeframe", tf.as_str());
    set(&o, "interval", source.interval.as_str());
    set(&o, "group", source.group);
    set(&o, "base", tf.history_base().as_str());
    set(&o, "live", tf.live_interval().as_str());
    set(&o, "barMs", approx(source.interval) * f64::from(source.group));
    set(&o, "baseMs", approx(tf.history_base()));
    set(&o, "intervalMs", approx(source.interval));
    Ok(o)
}

#[wasm_bindgen]
pub fn study_catalog() -> Array {
    STUDIES
        .iter()
        .map(|d| {
            let o = obj();
            set(&o, "kind", d.kind.as_str());
            set(&o, "short", d.short);
            set(&o, "group", d.group.as_str());
            let params: Array = d
                .params
                .iter()
                .map(|p| {
                    let po = obj();
                    set(&po, "name", p.name);
                    set(&po, "default", p.default);
                    set(&po, "min", p.min);
                    set(&po, "max", p.max);
                    set(&po, "step", p.step);
                    JsValue::from(po)
                })
                .collect();
            set(&o, "params", params);
            JsValue::from(o)
        })
        .collect()
}

/// The forming bar for one market and interval.
#[wasm_bindgen]
pub struct LiveFeedEngine {
    feed: LiveFeed,
}

#[wasm_bindgen]
impl LiveFeedEngine {
    #[wasm_bindgen(constructor)]
    pub fn new(tf: &str) -> Result<LiveFeedEngine, JsValue> {
        Ok(Self { feed: LiveFeed::new(timeframe(tf)?) })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_kline(&mut self, open_time: f64, open: f64, high: f64, low: f64, close: f64, volume: f64, last_trade_id: f64, closed: bool) -> bool {
        self.apply_kline_taker(open_time, open, high, low, close, volume, last_trade_id, closed, -1.0)
    }

    /// `apply_kline` with what market buyers took of the volume; below 0 where the stream does not say.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_kline_taker(&mut self, open_time: f64, open: f64, high: f64, low: f64, close: f64, volume: f64, last_trade_id: f64, closed: bool, taker_buy: f64) -> bool {
        self.feed.apply_kline(Kline { open_time: open_time as i64, open, high, low, close, volume, taker_buy: (taker_buy >= 0.0).then_some(taker_buy), last_trade_id: last_trade_id as i64, closed })
    }

    pub fn apply_trade(&mut self, time: f64, price: f64, qty: f64, last_trade_id: f64) -> bool {
        self.feed.apply_trade(time as i64, price, qty, last_trade_id as i64)
    }

    /// `apply_trade` for a trade whose taker bought (`buy`) or sold, keeping the bar's buyers.
    pub fn apply_trade_side(&mut self, time: f64, price: f64, qty: f64, buy: bool, last_trade_id: f64) -> bool {
        self.feed.apply_trade_side(time as i64, price, qty, buy, last_trade_id as i64)
    }

    /// `{time, open, high, low, close, volume, buy, closed}` or null; `buy` is -1 where unknown.
    pub fn bar(&self) -> JsValue {
        match self.feed.current() {
            None => JsValue::NULL,
            Some(b) => {
                let o = obj();
                set(&o, "time", b.open_time as f64);
                set(&o, "open", b.open);
                set(&o, "high", b.high);
                set(&o, "low", b.low);
                set(&o, "close", b.close);
                set(&o, "volume", b.volume);
                set(&o, "buy", b.taker_buy.unwrap_or(-1.0));
                set(&o, "closed", b.closed);
                o.into()
            }
        }
    }
}

/// The session a timeframe's profile describes and the interval it is built from.
#[wasm_bindgen]
pub fn profile_spec(tf: &str) -> Result<JsValue, JsValue> {
    Ok(match profile_spec_for(timeframe(tf)?) {
        None => JsValue::NULL,
        Some(spec) => {
            let o = obj();
            set(&o, "session", spec.session.as_str());
            set(&o, "from", spec.from.as_str());
            o.into()
        }
    })
}

/// Indicator values on the last closed bar, and the prior session's profile
/// levels built from `src_*` candles at the profile's source interval.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn indicator_values(
    tf: &str,
    time: &[f64],
    open: &[f64],
    high: &[f64],
    low: &[f64],
    close: &[f64],
    volume: &[f64],
    src_time: &[f64],
    src_open: &[f64],
    src_high: &[f64],
    src_low: &[f64],
    src_close: &[f64],
    src_volume: &[f64],
    basis: &str,
) -> Result<JsValue, JsValue> {
    let tf = timeframe(tf)?;
    let bars = candles(time, open, high, low, close, volume);
    let Some(last) = bars.last() else { return Ok(JsValue::NULL) };
    let engine = engine_series(&bars);
    let closes: Vec<Option<f64>> = bars.iter().map(|c| Some(c.close)).collect();
    let (r, s) = (rsi(&closes, 14), stoch_rsi(&closes, 14, 14, 3, 3));
    let at = |v: &[Option<f64>]| opt(v.last().copied().flatten());
    let o = obj();
    set(&o, "time", last.open_time as f64);
    set(&o, "close", last.close);
    set(&o, "ema12", at(&engine.ema12));
    set(&o, "ema25", at(&engine.ema25));
    set(&o, "ema200", at(&engine.ema200));
    set(&o, "rsi14", at(&r));
    set(&o, "stochK", at(&s.k));
    set(&o, "stochD", at(&s.d));
    let profile = match profile_spec_for(tf) {
        None => JsValue::NULL,
        Some(spec) => {
            let basis = if basis == "tpo" { ProfileBasis::Tpo } else { ProfileBasis::Volume };
            let source = candles(src_time, src_open, src_high, src_low, src_close, src_volume);
            let overlay = profile_overlay(&bars, &source, spec, basis);
            let p = obj();
            set(&p, "session", spec.session.as_str());
            set(&p, "from", spec.from.as_str());
            set(&p, "basis", basis.as_str());
            set(&p, "vah", at(&overlay.vah));
            set(&p, "val", at(&overlay.val));
            set(&p, "poc", at(&overlay.poc));
            set(&p, "covered", overlay.covered as u32);
            set(&p, "total", bars.len() as u32);
            p.into()
        }
    };
    set(&o, "profile", profile);
    Ok(o.into())
}

/// Alert levels off the flat array the page sends: `[id, price, rgba, dash,
/// width, …]` — `rgba` as `0xrrggbbaa`, 0 for the theme's colour; `dash` 1
/// solid, 2 dashed, 3 dotted, 0 for dashed; `width` 0 for a pixel.
/// A figure off the wire, or nothing where it is not a number.
fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn alert_lines(flat: &[f64]) -> Vec<muara_render::chart::AlertLine> {
    flat.chunks_exact(5)
        .filter(|c| c[1].is_finite() && c[1] > 0.0)
        .map(|c| {
            let mut line = muara_render::chart::AlertLine::at(c[0] as i64, c[1]);
            if c[2] > 0.0 && c[2] <= f64::from(u32::MAX) {
                let v = c[2] as u32;
                line.color = Some(muara_render::color::Color { r: (v >> 24) as u8, g: (v >> 16) as u8, b: (v >> 8) as u8, a: v as u8 });
            }
            line.dash = match c[3] as u8 {
                1 => Dash::Solid,
                3 => Dash::Dotted,
                _ => Dash::Dashed,
            };
            if c[4].is_finite() && c[4] > 0.0 {
                line.width = (c[4] as f32).min(4.0);
            }
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use muara_render::chart::AlertLine;
    use muara_render::color::Color;

    #[test]
    fn alert_lines_read_their_style_off_the_flat_array() {
        let lines = alert_lines(&[7.0, 84_345.0, 0.0, 0.0, 0.0, 8.0, 84_000.0, f64::from(0xf236_4580_u32), 1.0, 2.0]);
        assert_eq!(lines[0], AlertLine::at(7, 84_345.0), "nothing set: the default line");
        assert_eq!(lines[1].color, Some(Color { r: 0xf2, g: 0x36, b: 0x45, a: 0x80 }));
        assert_eq!((lines[1].dash, lines[1].width), (Dash::Solid, 2.0));
        assert!(alert_lines(&[7.0, 84_345.0]).is_empty(), "the old two-number form is not misread");
    }
}

