//! muara-render — the chart, independent of how it reaches the screen.
//!
//! `Chart` owns the data, the view (time and price scales, panes), the drawing
//! tools and every pointer interaction, and produces a `Frame`: triangles in CSS
//! pixels, drawn in order by a GPU layer, and text drawn over them by a 2D
//! canvas. Nothing here touches a browser API, so all of it is unit-tested; the
//! WASM crate is only the backend that uploads a frame.
#![forbid(unsafe_code)]

pub mod big_traders;
mod book_figures;
pub mod book_sides;
pub mod book_tape;
pub mod chart;
mod chart_styles;
pub mod color;
pub mod drawings;
pub mod footprint;
pub mod fp_signals;
mod frvp;
pub mod geometry;
pub mod gex;
pub mod heatmap;
pub mod options_heatmap;
pub mod paint;
pub mod scale;
pub mod session_tpo;
pub mod theme;
mod ticks;
pub mod tpo;
pub mod visible_profile;
pub mod volume_bubbles;
pub mod wall_tracker;
pub mod walls;

pub use chart::{Chart, Cursor, Event, Legend, Magnet, StudyMeta};
pub use color::Color;
pub use drawings::{Anchor, Dash, DrawingKind, DrawingShape, DrawingStyle, Level};
pub use paint::{Align, Baseline, Batch, Frame, HeatmapCmd, IconCmd, ImageCmd, Rect, TextCmd};
pub use theme::Theme;
