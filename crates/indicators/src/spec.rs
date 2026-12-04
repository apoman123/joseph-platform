// SPDX-License-Identifier: AGPL-3.0-only
//! Declarative description of an indicator: inputs, plots, levels and fills.
//!
//! The UI forms, the CLI, HTTP and MCP validate inputs against the same spec,
//! and renderers draw outputs from its plot, level and fill declarations.

use crate::params::{Params, Value};

/// A straight sRGB color with alpha, written `0xRRGGBBAA`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Rgba(pub u32);

impl Rgba {
    /// Returns the opaque color with red, green and blue components `r`, `g`, `b`.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff)
    }

    /// Returns this color with alpha `alpha`, where 255 is opaque.
    pub const fn with_alpha(self, alpha: u8) -> Self {
        Self((self.0 & 0xffff_ff00) | alpha as u32)
    }
}

/// Group an indicator is listed under in the Indicators dialog.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    /// Moving averages and price smoothers.
    MovingAverage,
    /// Envelopes, channels and bands around price.
    Bands,
    /// Trend direction and strength.
    Trend,
    /// Bounded and unbounded oscillators.
    Oscillator,
    /// Volatility measures.
    Volatility,
    /// Volume-based studies.
    Volume,
    /// Studies that draw objects such as lines, labels or profiles.
    Drawing,
    /// Studies rendered as their own chart, such as seasonality tables.
    Chart,
}

/// Where an indicator's plots are drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    /// On the price pane, sharing the price scale.
    Overlay,
    /// In a separate pane below the price chart.
    Pane,
}

/// Number formatting of an indicator's values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// The instrument's price precision.
    Price,
    /// Abbreviated volume (K, M, B).
    Volume,
    /// A percentage.
    Percent,
    /// A plain number with `precision` decimals.
    Fixed {
        /// Number of decimals shown.
        precision: u8,
    },
}

/// Kind and bounds of an input value.
#[derive(Clone, Debug, PartialEq)]
pub enum InputKind {
    /// An integer between `min` and `max` inclusive.
    Int {
        /// Smallest accepted value.
        min: i64,
        /// Largest accepted value.
        max: i64,
    },
    /// A float between `min` and `max` inclusive, edited in `step` increments.
    Float {
        /// Smallest accepted value.
        min: f64,
        /// Largest accepted value.
        max: f64,
        /// Editor increment.
        step: f64,
    },
    /// A true or false switch.
    Bool,
    /// One of the listed option strings.
    Choice(&'static [&'static str]),
    /// A price source by its stable name; see [`crate::PriceSource`].
    Source,
    /// Free text, such as a session string.
    Text,
    /// Another instrument's symbol, such as `NASDAQ:GOOG`. Each symbol input
    /// requests one secondary series that the caller aligns to the chart's
    /// bars and passes to [`crate::Study::update_with`], in the order the
    /// symbol inputs are declared; see [`crate::align`].
    Symbol,
    /// A color.
    Color,
}

/// One user-editable input with its default.
#[derive(Clone, Debug, PartialEq)]
pub struct InputSpec {
    /// Stable ID used in saved settings and the API.
    pub id: &'static str,
    /// Label shown in the settings form.
    pub title: &'static str,
    /// Kind and bounds of the value.
    pub kind: InputKind,
    /// Value used when the caller supplies none.
    pub default: Value,
    /// Optional settings-form group heading.
    pub group: Option<&'static str>,
}

/// How a plot is drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlotStyle {
    /// A connected line.
    Line,
    /// A line that steps between values.
    StepLine,
    /// Vertical bars from zero.
    Histogram,
    /// Vertical columns from zero.
    Columns,
    /// Isolated dots or crosses at each value.
    Circles,
    /// A filled area from the value to zero.
    Area,
    /// A marker shape above or below the bar when the value is not missing.
    Shape,
    /// A background color for the bar when the value is not missing.
    Background,
}

/// Dash pattern of a line, level or drawing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineStyle {
    /// A continuous line.
    Solid,
    /// A dashed line.
    Dashed,
    /// A dotted line.
    Dotted,
}

/// Horizontal shift applied when a plot is drawn, in bars; positive moves right.
///
/// Renderers shift the drawn series. Computed values stay on the bar that
/// produced them, so alerts and scripts read unshifted values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlotOffset {
    /// No shift.
    None,
    /// A fixed shift.
    Fixed(i64),
    /// The shift held by the integer input with this ID.
    Input(&'static str),
    /// The shift `factor * value + add`, where `value` is the integer input
    /// `input`; for example the negated confirmation length of a pivot.
    Linear {
        /// ID of the integer input that drives the shift.
        input: &'static str,
        /// Multiplier applied to the input value.
        factor: i64,
        /// Constant added after scaling.
        add: i64,
    },
}

impl PlotOffset {
    /// Returns the shift in bars under `params`.
    ///
    /// # Panics
    ///
    /// Panics if the offset names an input `params` does not hold, which the
    /// registry tests rule out for every built-in.
    pub fn resolve(self, params: &Params) -> i64 {
        match self {
            Self::None => 0,
            Self::Fixed(bars) => bars,
            Self::Input(id) => params.int(id),
            Self::Linear { input, factor, add } => {
                params.int(input).saturating_mul(factor).saturating_add(add)
            }
        }
    }

    /// Returns the ID of the input this offset reads, if any.
    pub fn input(self) -> Option<&'static str> {
        match self {
            Self::None | Self::Fixed(_) => None,
            Self::Input(id) | Self::Linear { input: id, .. } => Some(id),
        }
    }
}

/// One output series and its default appearance.
#[derive(Clone, Debug, PartialEq)]
pub struct PlotSpec {
    /// Stable ID used in alerts, templates and the API.
    pub id: &'static str,
    /// Label shown in the legend and the style settings.
    pub title: &'static str,
    /// How the series is drawn.
    pub style: PlotStyle,
    /// Default color, overridden per bar by [`crate::Step::colors`].
    pub color: Rgba,
    /// Default line width in CSS pixels.
    pub width: u8,
    /// Whether the plot is visible by default.
    pub visible: bool,
    /// Drawing shift in bars.
    pub offset: PlotOffset,
}

/// A horizontal reference line in an oscillator pane.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelSpec {
    /// Label shown in the style settings.
    pub title: &'static str,
    /// Value at which the line is drawn.
    pub value: f64,
    /// Line color.
    pub color: Rgba,
    /// Dash pattern.
    pub style: LineStyle,
}

/// A shaded region between two plots or two levels.
#[derive(Clone, Debug, PartialEq)]
pub enum FillSpec {
    /// Fill between the plots at indices `upper` and `lower` of [`Spec::plots`].
    Plots {
        /// Index of the first plot.
        upper: usize,
        /// Index of the second plot.
        lower: usize,
        /// Fill color, usually translucent.
        color: Rgba,
    },
    /// Fill between the levels at indices `upper` and `lower` of [`Spec::levels`].
    Levels {
        /// Index of the first level.
        upper: usize,
        /// Index of the second level.
        lower: usize,
        /// Fill color, usually translucent.
        color: Rgba,
    },
}

/// Complete declaration of a built-in indicator.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    /// Stable registry ID, such as `ema` or `bb`.
    pub id: &'static str,
    /// Display name in the Indicators dialog.
    pub name: &'static str,
    /// Abbreviated legend title.
    pub short_name: &'static str,
    /// Dialog group.
    pub category: Category,
    /// Price pane or separate pane.
    pub placement: Placement,
    /// Value formatting.
    pub format: Format,
    /// User-editable inputs in form order.
    pub inputs: Vec<InputSpec>,
    /// Output series in [`crate::Step::values`] order.
    pub plots: Vec<PlotSpec>,
    /// Horizontal reference lines.
    pub levels: Vec<LevelSpec>,
    /// Shaded regions.
    pub fills: Vec<FillSpec>,
}

impl Spec {
    /// Returns the input declared with `id`, if any.
    pub fn input(&self, id: &str) -> Option<&InputSpec> {
        self.inputs.iter().find(|input| input.id == id)
    }

    /// Returns the symbol inputs in declaration order. The secondary series
    /// passed to [`crate::Study::update_with`] follow this order; a spec
    /// without symbol inputs reads the chart series only.
    pub fn symbol_inputs(&self) -> impl Iterator<Item = &InputSpec> {
        self.inputs
            .iter()
            .filter(|input| input.kind == InputKind::Symbol)
    }
}

/// Returns an integer input `id` labelled `title` with `default` in `[min, max]`.
pub fn int(id: &'static str, title: &'static str, default: i64, min: i64, max: i64) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Int { min, max },
        default: Value::Int(default),
        group: None,
    }
}

/// Returns the conventional `length` input with `default` in `[1, 5000]`.
pub fn length(default: i64) -> InputSpec {
    int("length", "Length", default, 1, 5000)
}

/// Returns a float input `id` labelled `title` with `default` in `[min, max]`.
pub fn float(
    id: &'static str,
    title: &'static str,
    default: f64,
    min: f64,
    max: f64,
    step: f64,
) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Float { min, max, step },
        default: Value::Float(default),
        group: None,
    }
}

/// Returns the conventional `source` input defaulting to the source named `default`.
pub fn source(default: &'static str) -> InputSpec {
    InputSpec {
        id: "source",
        title: "Source",
        kind: InputKind::Source,
        default: Value::Text(default.into()),
        group: None,
    }
}

/// Returns a symbol input `id` labelled `title` defaulting to `default`.
pub fn symbol(id: &'static str, title: &'static str, default: &'static str) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Symbol,
        default: Value::Text(default.into()),
        group: None,
    }
}

/// Returns a choice input `id` labelled `title` over `options` with `default`.
pub fn choice(
    id: &'static str,
    title: &'static str,
    default: &'static str,
    options: &'static [&'static str],
) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Choice(options),
        default: Value::Text(default.into()),
        group: None,
    }
}

/// Returns a color input `id` labelled `title` defaulting to `default`.
pub fn color(id: &'static str, title: &'static str, default: Rgba) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Color,
        default: Value::Color(default.0),
        group: None,
    }
}

/// Returns a boolean input `id` labelled `title` with `default`.
pub fn flag(id: &'static str, title: &'static str, default: bool) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Bool,
        default: Value::Bool(default),
        group: None,
    }
}

/// Returns the conventional bar `offset` input in `[-500, 500]`.
pub fn offset() -> InputSpec {
    int("offset", "Offset", 0, -500, 500)
}

/// Returns a visible line plot `id` titled `title` in `color`, one pixel wide.
pub fn line(id: &'static str, title: &'static str, color: Rgba) -> PlotSpec {
    PlotSpec {
        id,
        title,
        style: PlotStyle::Line,
        color,
        width: 1,
        visible: true,
        offset: PlotOffset::None,
    }
}

/// Returns a visible histogram plot `id` titled `title` in `color`.
pub fn histogram(id: &'static str, title: &'static str, color: Rgba) -> PlotSpec {
    PlotSpec {
        style: PlotStyle::Histogram,
        ..line(id, title, color)
    }
}

/// Returns a dashed level titled `title` at `value` in `color`.
pub fn level(title: &'static str, value: f64, color: Rgba) -> LevelSpec {
    LevelSpec {
        title,
        value,
        color,
        style: LineStyle::Dashed,
    }
}

impl PlotSpec {
    /// Returns this plot shifted by the integer input `id` when drawn.
    pub fn shifted_by(mut self, id: &'static str) -> Self {
        self.offset = PlotOffset::Input(id);
        self
    }

    /// Returns this plot hidden by default.
    pub fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }
}

impl InputSpec {
    /// Returns this input placed under the settings-form heading `group`.
    pub fn in_group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }
}

/// Default palette shared by built-ins so related studies look alike.
pub mod palette {
    use super::Rgba;

    /// Primary blue for single-line studies.
    pub const BLUE: Rgba = Rgba::rgb(0x29, 0x62, 0xff);
    /// Secondary orange for signal lines.
    pub const ORANGE: Rgba = Rgba::rgb(0xff, 0x6d, 0x00);
    /// Rising values and bullish states.
    pub const GREEN: Rgba = Rgba::rgb(0x08, 0x99, 0x81);
    /// Falling values and bearish states.
    pub const RED: Rgba = Rgba::rgb(0xf2, 0x36, 0x45);
    /// Tertiary purple.
    pub const PURPLE: Rgba = Rgba::rgb(0x7e, 0x57, 0xc2);
    /// Neutral gray for levels and baselines.
    pub const GRAY: Rgba = Rgba::rgb(0x78, 0x7b, 0x86);
    /// Teal accent.
    pub const TEAL: Rgba = Rgba::rgb(0x00, 0xbc, 0xd4);
    /// Yellow accent.
    pub const YELLOW: Rgba = Rgba::rgb(0xff, 0xeb, 0x3b);
}
