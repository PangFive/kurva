//! Every colour the chart draws with. The defaults are rsalianto's trading-chart
//! palette; a workspace can override any of them by name.

use crate::color::Color;

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub background: Color,
    pub text: Color,
    pub border: Color,
    /// Lime up, white down: translucent bodies, solid outlines and wicks.
    pub bull: Color,
    pub bear: Color,
    pub candle_alpha: u8,
    pub volume_alpha: u8,
    pub ribbon_fast: Color,
    pub ribbon_slow: Color,
    pub ribbon_fill_alpha: u8,
    pub crosshair: Color,
    pub label_background: Color,
    pub countdown_background: Color,
    pub countdown_text: Color,
    pub study_palette: [Color; 6],
    /// Drawings are the reader's opinion and get a hue no computed series uses.
    pub drawing: Color,
    pub drawing_selected: Color,
    /// Price alert lines and their axis tags.
    pub alert: Color,
    pub drawing_fill: Color,
    pub handle: Color,
    pub risk: Color,
    pub risk_fill: Color,
    pub reward: Color,
    pub reward_fill: Color,
    /// TPO blocks inside the value area, outside it, and the point of control's
    /// row and line; every other TPO colour is worked out from these and the candles'.
    pub tpo: Color,
    pub tpo_outside: Color,
    pub tpo_poc: Color,
    pub font_px: f32,
    /// The chart's text in bold: axis, badges, legends drawn on the chart, footprint numbers.
    pub font_bold: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Color::hex(0x0e0e10),
            text: Color::hex(0xa3a3ad),
            border: Color::hex(0x27272e),
            bull: Color::hex(0x00ff0a),
            bear: Color::hex(0xffffff),
            candle_alpha: 0x80,
            volume_alpha: 0x4d,
            ribbon_fast: Color::hex(0x22b07d),
            ribbon_slow: Color::hex(0xe5484d),
            ribbon_fill_alpha: 51,
            crosshair: Color::hex(0x84848d),
            label_background: Color::hex(0x24242a),
            countdown_background: Color::hex(0x24242a),
            countdown_text: Color::hex(0xededf0),
            study_palette: [
                Color::hex(0x6b9bff),
                Color::hex(0xff9800),
                Color::hex(0xb39ddb),
                Color::hex(0x22b07d),
                Color::hex(0xfdd835),
                Color::hex(0xe5484d),
            ],
            drawing: Color::hex(0x6b9bff),
            drawing_selected: Color::hex(0x93b6ff),
            alert: Color::hex(0xd9a33a),
            drawing_fill: Color::hex(0x6b9bff).with_alpha(38),
            handle: Color::hex(0xededf0),
            risk: Color::hex(0xe5484d),
            risk_fill: Color::hex(0xe5484d).with_alpha(51),
            reward: Color::hex(0x22b07d),
            reward_fill: Color::hex(0x22b07d).with_alpha(51),
            tpo: Color::hex(0xcf5b26),
            tpo_outside: Color::hex(0xccb638),
            tpo_poc: Color::hex(0xe5484d),
            font_px: 12.0,
            font_bold: false,
        }
    }
}

impl Theme {
    /// Set one entry by the name a workspace stores it under. Returns false for an
    /// unknown name or an unparseable value, leaving the theme unchanged.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if let Some(i) = key.strip_prefix("study").and_then(|n| n.parse::<usize>().ok()) {
            return match (self.study_palette.get_mut(i), Color::parse(value)) {
                (Some(slot), Some(c)) => {
                    *slot = c;
                    true
                }
                _ => false,
            };
        }
        if key == "fontBold" {
            self.font_bold = value == "1";
            return true;
        }
        if key == "fontPx" {
            return tradoor_core::format::parse_number(value).map(|v| v as f32).filter(|v| (8.0..=20.0).contains(v)).map(|v| self.font_px = v).is_some();
        }
        let Some(color) = Color::parse(value) else { return false };
        let slot = match key {
            "background" => &mut self.background,
            "text" => &mut self.text,
            "border" => &mut self.border,
            "bull" => &mut self.bull,
            "bear" => &mut self.bear,
            "ribbonFast" => &mut self.ribbon_fast,
            "ribbonSlow" => &mut self.ribbon_slow,
            "crosshair" => &mut self.crosshair,
            "labelBackground" => &mut self.label_background,
            "drawing" => &mut self.drawing,
            "drawingSelected" => &mut self.drawing_selected,
            "alert" => &mut self.alert,
            "tpo" => &mut self.tpo,
            "tpoOutside" => &mut self.tpo_outside,
            "tpoPoc" => &mut self.tpo_poc,
            _ => return false,
        };
        *slot = color;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bold_text_is_a_switch_and_the_font_size_has_bounds() {
        let mut t = Theme::default();
        assert!(!t.font_bold);
        assert!(t.set("fontBold", "1") && t.font_bold);
        assert!(t.set("fontBold", "0") && !t.font_bold);
        assert!(t.set("fontPx", "14") && t.font_px == 14.0);
        assert!(!t.set("fontPx", "40"), "past 20 px is refused");
        assert_eq!(t.font_px, 14.0);
    }
}
