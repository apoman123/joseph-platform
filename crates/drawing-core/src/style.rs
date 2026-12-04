// SPDX-License-Identifier: AGPL-3.0-only
//! Drawing appearance: the contract `DrawingStyle` and per-tool settings.
//!
//! [`Style`] mirrors the contract's `DrawingStyle` field for field; unknown
//! style fields read from storage are kept in [`Style::extra`] and written
//! back. [`Settings`] are the tool-specific options stored in a document's
//! `props` (levels, pitchfork kind, position sizing, regression deviation,
//! line stats). A drawing's look for "copy style" and templates is both.

use std::fmt;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::anchor::parse_decimal_string;
use crate::json::RawObject;
use crate::tool::Tool;

/// A `#rrggbb` or `#rrggbbaa` color, spelled as read.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(String);

impl Color {
    /// Returns the color spelled `text`, or `None` unless it is `#` and six
    /// or eight hex digits.
    pub fn parse(text: &str) -> Option<Color> {
        let hex = text.strip_prefix('#')?;
        (matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Color(text.to_owned()))
    }

    /// Returns the color as written.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the opaque `#rrggbb` part with an alpha byte for
    /// `transparency` percent (0 opaque, 100 invisible).
    pub fn with_transparency(&self, transparency: u8) -> Color {
        let alpha = (f64::from(100 - transparency.min(100)) * 255.0 / 100.0).round() as u8;
        Color(format!("{}{alpha:02x}", &self.0[..7]))
    }

    /// Returns the color for `rgb` (0xRRGGBB).
    pub fn rgb(rgb: u32) -> Color {
        Color(format!("#{:06x}", rgb & 0xff_ffff))
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    /// Validates a color string.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Color::parse(&value).ok_or_else(|| format!("invalid color {value:?}"))
    }
}

impl From<Color> for String {
    /// Returns the color text.
    fn from(value: Color) -> Self {
        value.0
    }
}

impl fmt::Display for Color {
    /// Writes the color text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a line is stroked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineStyle {
    /// A continuous line.
    #[default]
    Solid,
    /// Dashes.
    Dashed,
    /// Dots.
    Dotted,
}

/// The contract `DrawingStyle`, plus unknown fields kept for write-back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Style {
    /// Stroke color.
    pub color: Color,
    /// Stroke width in CSS pixels, 1 to 50.
    pub line_width: u8,
    /// Dash pattern.
    pub line_style: LineStyle,
    /// Fill color, if the drawing is filled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_color: Option<Color>,
    /// Text color, if it differs from the stroke (free-form in the contract).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    /// Font size in pixels, 8 to 48.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u8>,
    /// Whether a line extends past its first point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend_left: Option<bool>,
    /// Whether a line extends past its last point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend_right: Option<bool>,
    /// Whether labels (levels, prices, letters) are shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_labels: Option<bool>,
    /// Style fields this version does not know, kept verbatim in order.
    #[serde(skip)]
    pub extra: RawObject,
}

/// The contract's known style keys, in schema order.
const STYLE_KEYS: [&str; 9] = [
    "color",
    "line_width",
    "line_style",
    "fill_color",
    "text_color",
    "font_size",
    "extend_left",
    "extend_right",
    "show_labels",
];

impl Style {
    /// Returns a solid style of `color` and `line_width`.
    pub fn new(color: Color, line_width: u8) -> Style {
        Style {
            color,
            line_width,
            line_style: LineStyle::Solid,
            fill_color: None,
            text_color: None,
            font_size: None,
            extend_left: None,
            extend_right: None,
            show_labels: None,
            extra: RawObject::new(),
        }
    }

    /// Returns the default look of `tool` (TradingView's factory colors as
    /// OpenTern ships them).
    pub fn default_for(tool: Tool) -> Style {
        use Tool::*;
        let blue = Color::rgb(0x2962ff);
        let (color, width, fill) = match tool {
            HorizontalLine | HorizontalRay | VerticalLine | CrossLine => (blue, 1, None),
            Rectangle | Ellipse | Triangle => {
                let purple = Color::rgb(0x9c27b0);
                let fill = purple.with_transparency(80);
                (purple, 2, Some(fill))
            }
            FibRetracement | FibExtension | FibTimeZone => (Color::rgb(0x787b86), 1, None),
            Pitchfork => (Color::rgb(0xf23645), 2, None),
            Brush => (Color::rgb(0x00bcd4), 2, None),
            ArrowUp => (Color::rgb(0x089981), 2, None),
            ArrowDown => (Color::rgb(0xf23645), 2, None),
            AnchoredVwap => (Color::rgb(0x1e88e5), 2, None),
            FixedRangeVolumeProfile | AnchoredVolumeProfile => {
                (blue, 1, Some(Color::rgb(0xfbc02d)))
            }
            LongPosition | ShortPosition => (Color::rgb(0x089981), 1, Some(Color::rgb(0xf23645))),
            PriceRange | DateRange | DatePriceRange => {
                let fill = blue.with_transparency(80);
                (blue, 1, Some(fill))
            }
            RegressionTrend => {
                let fill = blue.with_transparency(88);
                (blue, 1, Some(fill))
            }
            Abcd => {
                let green = Color::rgb(0x089981);
                let fill = green.with_transparency(85);
                (green, 2, Some(fill))
            }
            HeadShoulders => {
                let fill = blue.with_transparency(85);
                (blue, 2, Some(fill))
            }
            Highlighter => (Color::rgb(0xffeb3b).with_transparency(50), 20, None),
            _ => (blue, 2, None),
        };
        let mut style = Style::new(color, width);
        style.fill_color = fill;
        if matches!(tool, ExtendedLine) {
            style.extend_left = Some(true);
            style.extend_right = Some(true);
        }
        if tool.is_text() || matches!(tool, PriceLabel) {
            style.font_size = Some(14);
        }
        style
    }

    /// Returns whether a line extends past its first point.
    pub fn extends_left(&self) -> bool {
        self.extend_left == Some(true)
    }

    /// Returns whether a line extends past its last point.
    pub fn extends_right(&self) -> bool {
        self.extend_right == Some(true)
    }

    /// Returns whether labels are shown (on unless turned off).
    pub fn labels(&self) -> bool {
        self.show_labels != Some(false)
    }

    /// Returns the font size in pixels (14 when unset).
    pub fn font_px(&self) -> f64 {
        f64::from(self.font_size.unwrap_or(14))
    }

    /// Checks the contract limits: width 1–50 and font 8–48.
    pub fn is_valid(&self) -> bool {
        (1..=50).contains(&self.line_width)
            && self.font_size.is_none_or(|size| (8..=48).contains(&size))
    }

    /// Parses a stored style object, keeping unknown keys in `extra`.
    /// Returns `None` when a known key has the wrong type or value. A
    /// `null` fill or text color reads as unset.
    pub fn from_raw(object: &RawObject) -> Option<Style> {
        let mut style: Style = {
            let mut known = RawObject::new();
            for key in STYLE_KEYS {
                if let Some(value) = object.get(key)
                    && value.get() != "null"
                {
                    known.set_raw(key, value.to_owned());
                }
            }
            serde_json::from_str(&known.to_json()).ok()?
        };
        for (key, value) in object.entries() {
            if !STYLE_KEYS.contains(&key) {
                style.extra.set_raw(key, value.to_owned());
            }
        }
        style.is_valid().then_some(style)
    }

    /// Writes the style as a contract object: known fields in schema order,
    /// then the kept unknown fields.
    pub fn to_raw(&self) -> Box<RawValue> {
        let mut object = RawObject::new();
        let known = serde_json::value::to_raw_value(self)
            .ok()
            .and_then(|raw| RawObject::parse(raw.get()).ok())
            .unwrap_or_default();
        for key in STYLE_KEYS {
            if let Some(value) = known.get(key) {
                object.set_raw(key, value.to_owned());
            }
        }
        for (key, value) in self.extra.entries() {
            object.set_raw(key, value.to_owned());
        }
        object.to_raw()
    }
}

/// One level of a Fibonacci tool or pitchfork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Level {
    /// The ratio, exact (`0.618`).
    pub value: Decimal,
    /// The level's color, or `None` to follow the drawing's.
    pub color: Option<Color>,
    /// Whether the level is drawn.
    pub visible: bool,
}

/// Returns the levels `(ratio, rgb)` of a TradingView Fibonacci tool.
const FIB_LEVELS: [(&str, u32); 11] = [
    ("0", 0x787b86),
    ("0.236", 0xf23645),
    ("0.382", 0xff9800),
    ("0.5", 0x4caf50),
    ("0.618", 0x089981),
    ("0.786", 0x00bcd4),
    ("1", 0x787b86),
    ("1.618", 0x2962ff),
    ("2.618", 0xf23645),
    ("3.618", 0x9c27b0),
    ("4.236", 0xe91e63),
];

/// The pitchfork's levels: fractions of the median-to-tine distance.
const PITCHFORK_LEVELS: [(&str, u32); 9] = [
    ("0.25", 0xffb74d),
    ("0.382", 0x81c784),
    ("0.5", 0x089981),
    ("0.618", 0x089981),
    ("0.75", 0x00bcd4),
    ("1", 0x2962ff),
    ("1.5", 0x9575cd),
    ("1.75", 0xe91e63),
    ("2", 0xf23645),
];

/// Fibonacci time zone multiples of the first span.
const TIME_ZONES: [&str; 11] = ["0", "1", "2", "3", "5", "8", "13", "21", "34", "55", "89"];

/// Returns the standard levels of `tool`, empty for tools without levels:
/// the retracement shows levels up to 1 (OpenTern's default), the
/// extension and time zones all of theirs, the pitchfork 0.5 and its tines.
pub fn default_levels(tool: Tool) -> Vec<Level> {
    /// Parses a constant ratio.
    fn ratio(text: &str) -> Decimal {
        parse_decimal_string(text).unwrap_or_default()
    }
    match tool {
        Tool::FibRetracement | Tool::FibExtension => FIB_LEVELS
            .iter()
            .map(|&(value, rgb)| {
                let value = ratio(value);
                Level {
                    value,
                    color: Some(Color::rgb(rgb)),
                    visible: tool == Tool::FibExtension || value <= Decimal::ONE,
                }
            })
            .collect(),
        Tool::Pitchfork => PITCHFORK_LEVELS
            .iter()
            .map(|&(value, rgb)| {
                let value = ratio(value);
                Level {
                    value,
                    color: Some(Color::rgb(rgb)),
                    visible: value == Decimal::new(5, 1) || value == Decimal::ONE,
                }
            })
            .collect(),
        Tool::FibTimeZone => TIME_ZONES
            .iter()
            .map(|&value| Level {
                value: ratio(value),
                color: None,
                visible: true,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Where a pitchfork's median line starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fork {
    /// At the first point (Andrews').
    #[default]
    Original,
    /// Halfway in price between the first and second points, at the
    /// first's time.
    Schiff,
    /// Halfway between the first and second points in time and price.
    ModifiedSchiff,
}

/// How a long or short position is sized.
///
/// The quantity is the risk amount divided by the entry-to-stop distance.
/// The risk amount is `account * risk / 100` when `risk_is_percent`, else
/// `risk`. Rounding: with a positive `lot`, the quantity is rounded *down*
/// to a whole number of lots (never risking more than planned); without, it
/// is truncated toward zero to 8 decimal places. Amounts derived from the
/// rounded quantity are exact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sizing {
    /// Account size in quote currency.
    #[serde(with = "crate::anchor::decimal_string")]
    pub account: Decimal,
    /// Risk: a percent of the account, or an amount.
    #[serde(with = "crate::anchor::decimal_string")]
    pub risk: Decimal,
    /// Whether `risk` is a percent of `account`.
    pub risk_is_percent: bool,
    /// The lot size the quantity rounds down to; 0 for any quantity.
    #[serde(with = "crate::anchor::decimal_string")]
    pub lot: Decimal,
}

impl Default for Sizing {
    /// Returns a 10 000 account risking 1 % with no lot size (OpenTern's).
    fn default() -> Self {
        Sizing {
            account: Decimal::new(10_000, 0),
            risk: Decimal::ONE,
            risk_is_percent: true,
            lot: Decimal::ZERO,
        }
    }
}

/// Tool-specific options stored in a document's `props`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Levels; `None` means the tool's standard levels.
    pub levels: Option<Vec<Level>>,
    /// Pitchfork kind.
    pub fork: Fork,
    /// Position sizing; `None` means [`Sizing::default`].
    pub sizing: Option<Sizing>,
    /// Regression deviation multiple; `None` means 2.
    pub deviation: Option<Decimal>,
    /// Whether a line shows its change, bars, time and angle.
    pub stats: bool,
}

impl Settings {
    /// Returns the levels in effect for `tool` (the stored ones or the
    /// standard ones).
    pub fn levels_for(&self, tool: Tool) -> Vec<Level> {
        self.levels.clone().unwrap_or_else(|| default_levels(tool))
    }

    /// Returns the visible levels for `tool`, lowest ratio first.
    pub fn shown_levels(&self, tool: Tool) -> Vec<Level> {
        let mut levels: Vec<_> = self
            .levels_for(tool)
            .into_iter()
            .filter(|level| level.visible)
            .collect();
        levels.sort_by_key(|level| level.value);
        levels
    }

    /// Returns the regression deviation multiple (2 when unset).
    pub fn deviation(&self) -> Decimal {
        self.deviation.unwrap_or(Decimal::TWO)
    }

    /// Returns the sizing in effect.
    pub fn sizing(&self) -> Sizing {
        self.sizing.clone().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Colors accept six or eight hex digits and compute alpha suffixes.
    #[test]
    fn colors() {
        assert!(Color::parse("#E66FD2").is_some());
        assert!(Color::parse("#e66fd2cc").is_some());
        assert!(Color::parse("magenta").is_none());
        assert!(Color::parse("#12345").is_none());
        assert_eq!(
            Color::rgb(0x2962ff).with_transparency(80).as_str(),
            "#2962ff33"
        );
    }

    /// Styles round-trip through the contract shape with unknown keys kept.
    #[test]
    fn style_round_trip() {
        let object = RawObject::parse(
            r##"{"line_style":"dashed","color":"#E66FD2","line_width":3,"fill_color":null,"glow":{"r":2}}"##,
        )
        .unwrap();
        let style = Style::from_raw(&object).unwrap();
        assert_eq!(style.line_style, LineStyle::Dashed);
        assert_eq!(style.fill_color, None);
        assert_eq!(
            style.to_raw().get(),
            r##"{"color":"#E66FD2","line_width":3,"line_style":"dashed","glow":{"r":2}}"##
        );
        let bad = RawObject::parse(r##"{"color":"#fff","line_width":3,"line_style":"solid"}"##);
        assert!(Style::from_raw(&bad.unwrap()).is_none());
        let wide =
            RawObject::parse(r##"{"color":"#ffffff","line_width":51,"line_style":"solid"}"##);
        assert!(Style::from_raw(&wide.unwrap()).is_none());
    }

    /// Standard levels follow TradingView's lists and visibility.
    #[test]
    fn standard_levels() {
        let retracement = Settings::default().shown_levels(Tool::FibRetracement);
        assert_eq!(retracement.len(), 7);
        assert_eq!(retracement.last().unwrap().value, Decimal::ONE);
        assert_eq!(
            Settings::default().shown_levels(Tool::FibExtension).len(),
            11
        );
        let fork: Vec<_> = Settings::default()
            .shown_levels(Tool::Pitchfork)
            .into_iter()
            .map(|level| level.value.to_string())
            .collect();
        assert_eq!(fork, ["0.5", "1"]);
        assert_eq!(default_levels(Tool::FibTimeZone).len(), 11);
    }

    /// Every drawing tool has a valid default style.
    #[test]
    fn default_styles_are_valid() {
        for tool in Tool::ALL {
            assert!(Style::default_for(tool).is_valid(), "{tool:?}");
        }
    }
}
