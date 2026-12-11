// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The study model a compiled script declares and fills: inputs, plots,
//! levels and fills (what the Inputs and Style tabs show), the per-bar
//! output columns, and the context of each bar.
//!
//! Ported from OpenTern `crates/series/src/study.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes:
//!
//! - Every declaration owns its strings (`String` instead of the
//!   `&'static str` OpenTern leaked on every compile), and [`Meta`] is
//!   shared through an `Arc`, so recompiling frees the old declaration.
//! - Everything a host shows or stores derives serde. The input-driven
//!   rules (`active=`, inputs that move a plot, fill visibility) are compiled
//!   script expressions; they are skipped by serde and evaluated on the
//!   server through [`InputSpec::is_active`], [`PlotSpec::resolved`] and
//!   [`FillSpec::visible_with`].
//! - The `Study` trait, `Factory` and `NullStudy` are gone: the Pine runtime
//!   is the only study here, driven by [`crate::Instance`].
//! - [`Ctx`] gains `first_tick`, so `barstate.isnew` is false on the second
//!   and later ticks of a realtime bar.
//! - Built-in categories and the colour palette type are Joseph's.

use crate::bar::{Bar, Timeframe};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A price field of a bar, selectable by an `input.source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Opening price.
    Open,
    /// Highest price.
    High,
    /// Lowest price.
    Low,
    /// Closing price.
    Close,
    /// (high + low) / 2.
    Hl2,
    /// (high + low + close) / 3.
    Hlc3,
    /// (open + high + low + close) / 4.
    Ohlc4,
    /// (high + low + close + close) / 4.
    Hlcc4,
}

impl Source {
    /// Every source, in menu order.
    pub const ALL: [Source; 8] = [
        Source::Open,
        Source::High,
        Source::Low,
        Source::Close,
        Source::Hl2,
        Source::Hlc3,
        Source::Ohlc4,
        Source::Hlcc4,
    ];

    /// Returns the Pine name of the source.
    pub fn name(self) -> &'static str {
        match self {
            Source::Open => "open",
            Source::High => "high",
            Source::Low => "low",
            Source::Close => "close",
            Source::Hl2 => "hl2",
            Source::Hlc3 => "hlc3",
            Source::Ohlc4 => "ohlc4",
            Source::Hlcc4 => "hlcc4",
        }
    }

    /// Returns the source named `s`, or close.
    pub fn by_name(s: &str) -> Source {
        Source::ALL
            .into_iter()
            .find(|x| x.name() == s)
            .unwrap_or(Source::Close)
    }

    /// Returns the source's value on bar `b`.
    pub fn of(self, b: &Bar) -> f64 {
        match self {
            Source::Open => b.open,
            Source::High => b.high,
            Source::Low => b.low,
            Source::Close => b.close,
            Source::Hl2 => (b.high + b.low) / 2.0,
            Source::Hlc3 => (b.high + b.low + b.close) / 3.0,
            Source::Ohlc4 => (b.open + b.high + b.low + b.close) / 4.0,
            Source::Hlcc4 => (b.high + b.low + b.close + b.close) / 4.0,
        }
    }
}

/// Returns the text of an `input.source` set to another study's plot
/// ("indicator on indicator"): `study:<uid>:<plot>`.
pub fn link_key(uid: u64, plot: usize) -> String {
    format!("study:{uid}:{plot}")
}

/// Returns the study uid and plot index a [`link_key`] text names.
pub fn parse_link(text: &str) -> Option<(u64, usize)> {
    let (uid, plot) = text.strip_prefix("study:")?.split_once(':')?;
    Some((uid.parse().ok()?, plot.parse().ok()?))
}

/// Other studies' plots a script reads, by the id of the linked
/// `input.source`: one value per chart bar (`NaN` for none).
pub type Links = Vec<(String, Arc<Vec<f64>>)>;

/// A saved input value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// Text: strings, sources, symbols, timeframes, sessions, colours
    /// ("#RRGGBBAA") and times (epoch milliseconds as text).
    Text(String),
}

/// What kind of control an input needs, with its limits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputKind {
    /// An integer.
    Int {
        /// Smallest value.
        min: i64,
        /// Largest value.
        max: i64,
        /// What one arrow-key press adds (Pine's `step`; 1 when unset).
        step: i64,
    },
    /// A float.
    Float {
        /// Smallest value.
        min: f64,
        /// Largest value.
        max: f64,
        /// Step.
        step: f64,
    },
    /// A checkbox.
    Bool,
    /// A price source or a linked plot.
    Source,
    /// One of the listed options.
    Choice {
        /// The options, as text.
        options: Vec<String>,
    },
    /// Numeric options, with older rounded keys that still name one option.
    NumericChoice {
        /// The options, as text.
        options: Vec<String>,
        /// (old key, current option).
        legacy: Vec<(String, String)>,
    },
    /// Free text.
    Text,
    /// Multi-line text.
    TextArea,
    /// A timeframe.
    Timeframe {
        /// Allowed values, if restricted.
        options: Option<Vec<String>>,
        /// Pine version, for the notation of the values.
        version: u8,
    },
    /// A session ("0930-1600").
    Session {
        /// Allowed values, if restricted.
        options: Option<Vec<String>>,
    },
    /// A timestamp in milliseconds, stored as text.
    Time,
    /// A price.
    Price {
        /// Smallest value.
        min: f64,
        /// Largest value.
        max: f64,
        /// Step.
        step: f64,
    },
    /// A colour, stored as "#RRGGBBAA" text.
    Color,
    /// A symbol ("NASDAQ:GOOG").
    Symbol,
}

/// Where an input's value is shown next to the study title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDisplay {
    /// No `display=` argument: the legacy rule (non-bool, non-colour inputs).
    #[default]
    Legacy,
    /// The surfaces of an explicit `display=` argument.
    Mask(Display),
}

/// A surface that shows input values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSurface {
    /// The status line.
    StatusLine,
    /// The Data Window.
    DataWindow,
    /// Anywhere else (legends, summaries).
    Other,
}

/// The type of a compiled input rule.
type InputPredicate = dyn Fn(&Inputs) -> bool + Send + Sync + std::panic::RefUnwindSafe;

/// An `active=` rule compiled from the script. It only reads input values.
#[derive(Clone)]
pub struct InputCondition(Arc<InputPredicate>);

impl InputCondition {
    /// Wraps the compiled `rule`.
    pub fn new(
        rule: impl Fn(&Inputs) -> bool + Send + Sync + std::panic::RefUnwindSafe + 'static,
    ) -> Self {
        Self(Arc::new(rule))
    }
}

impl std::fmt::Debug for InputCondition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InputCondition")
    }
}

/// How an input is presented in the Inputs tab.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InputPresentation {
    /// Hover text.
    pub tooltip: Option<String>,
    /// Inputs sharing an `inline` id share a row.
    pub inline: Option<String>,
    /// Where its value shows.
    pub display: InputDisplay,
    /// The `active=` rule; none means always enabled.
    #[serde(skip)]
    pub active: Option<InputCondition>,
    /// Whether the input has an `active=` rule (the rule itself stays on the
    /// server).
    pub has_active_rule: bool,
    /// Asked for when the script is added (`confirm=true`).
    pub confirm: bool,
}

/// One input of the script.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputSpec {
    /// Stable id the saved value is stored under.
    pub id: String,
    /// Label.
    pub title: String,
    /// Control and limits.
    pub kind: InputKind,
    /// Default value.
    pub default: Value,
    /// Heading the input is grouped under.
    pub group: Option<String>,
    /// Presentation details.
    pub presentation: InputPresentation,
}

impl InputSpec {
    /// Returns whether the input is enabled for `inputs`.
    pub fn is_active(&self, inputs: &Inputs) -> bool {
        self.presentation
            .active
            .as_ref()
            .is_none_or(|rule| (rule.0)(inputs))
    }

    /// Returns whether the input's value shows on `surface`.
    pub fn shows_on(&self, surface: InputSurface) -> bool {
        match (self.presentation.display, surface) {
            (InputDisplay::Legacy, _) | (_, InputSurface::Other) => {
                !matches!(self.kind, InputKind::Bool | InputKind::Color)
            }
            (InputDisplay::Mask(mask), InputSurface::StatusLine) => {
                mask.contains(Display::STATUS_LINE)
            }
            (InputDisplay::Mask(mask), InputSurface::DataWindow) => {
                mask.contains(Display::DATA_WINDOW)
            }
        }
    }
}

/// How a plot is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotStyle {
    /// A line that bridges `na` gaps (`plot.style_line`).
    Line,
    /// A line that breaks at `na` (`plot.style_linebr`).
    LineBr,
    /// `plot.style_stepline`.
    StepLine,
    /// `plot.style_stepline_diamond`.
    StepLineDiamond,
    /// `plot.style_steplinebr`.
    StepLineBr,
    /// `plot.style_histogram`.
    Histogram,
    /// `plot.style_columns`.
    Columns,
    /// `plot.style_area`.
    Area,
    /// `plot.style_areabr`.
    AreaBr,
    /// `plot.style_circles`.
    Circles,
    /// `plot.style_cross`.
    Cross,
    /// A marker per bar (`plotshape`, `plotchar`, `plotarrow`); see [`ShapeSpec`].
    Shape,
    /// `plotcandle`: this plot holds the opens; the next three (`Hidden`)
    /// hold highs, lows and closes.
    Candle,
    /// `plotbar`: as `Candle`, drawn as OHLC bars.
    OhlcBar,
    /// A value not drawn by itself (the parts of a candle or bar plot).
    Hidden,
    /// `bgcolor`: a colour behind each bar; the value is unused.
    Background,
    /// `barcolor`: a colour for each of the chart's bars.
    BarColor,
}

impl PlotStyle {
    /// Returns whether the plot is only a colour per bar, with no value to
    /// show in the status line, Data Window, price scale or alerts.
    pub fn colors_only(self) -> bool {
        matches!(self, PlotStyle::Background | PlotStyle::BarColor)
    }
}

/// The shape of a `plotshape`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    /// `shape.triangleup`.
    TriangleUp,
    /// `shape.triangledown`.
    TriangleDown,
    /// `shape.arrowup`.
    ArrowUp,
    /// `shape.arrowdown`.
    ArrowDown,
    /// `shape.circle`.
    Circle,
    /// `shape.cross`.
    Cross,
    /// `shape.xcross`.
    XCross,
    /// `shape.diamond`.
    Diamond,
    /// `shape.square`.
    Square,
    /// `shape.labelup`.
    LabelUp,
    /// `shape.labeldown`.
    LabelDown,
    /// `shape.flag`.
    Flag,
    /// A character (`plotchar`), from [`PlotOptions::character`].
    Char,
}

/// Where a shape is placed relative to its bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    /// Above the bar's high.
    AboveBar,
    /// Below the bar's low.
    BelowBar,
    /// At the top of the pane.
    Top,
    /// At the bottom of the pane.
    Bottom,
    /// At the plotted value.
    Absolute,
}

/// The marker of a [`PlotStyle::Shape`] plot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeSpec {
    /// Shape.
    pub kind: ShapeKind,
    /// Placement.
    pub location: Location,
    /// Text drawn next to the shape.
    pub text: String,
    /// Size in pixels.
    pub size: f32,
}

/// A line's dash pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineStyle {
    /// Solid.
    Solid,
    /// Dashed.
    Dashed,
    /// Dotted.
    Dotted,
}

/// How far a plot is shifted, in bars.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Offset {
    /// A constant shift.
    Fixed(i64),
    /// `sign * input + add`.
    Input {
        /// Id of the integer input.
        id: String,
        /// Multiplier of the input.
        sign: i64,
        /// Constant added.
        add: i64,
    },
}

impl Offset {
    /// Returns the shift for `inputs`.
    pub fn value(&self, inputs: &Inputs) -> i64 {
        match self {
            Self::Fixed(n) => *n,
            Self::Input { id, sign, add } => {
                sign.saturating_mul(inputs.int(id)).saturating_add(*add)
            }
        }
    }
}

/// Destinations chosen by Pine's `display` argument, as a bit mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Display(u8);

impl Display {
    /// Shown nowhere.
    pub const NONE: Self = Self(0);
    /// On the pane.
    pub const PANE: Self = Self(1);
    /// In the status line.
    pub const STATUS_LINE: Self = Self(2);
    /// In the Data Window.
    pub const DATA_WINDOW: Self = Self(4);
    /// As a price-scale label.
    pub const PRICE_SCALE: Self = Self(8);
    /// As a Pine Screener column.
    pub const PINE_SCREENER: Self = Self(16);
    /// Everywhere.
    pub const ALL: Self = Self(31);

    /// Returns whether every surface of `target` is in the mask.
    pub fn contains(self, target: Self) -> bool {
        self.0 & target.0 == target.0
    }

    /// Returns the mask of a `display.*` constant name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "display.none" => Self::NONE,
            "display.pane" => Self::PANE,
            "display.status_line" => Self::STATUS_LINE,
            "display.data_window" => Self::DATA_WINDOW,
            "display.price_scale" => Self::PRICE_SCALE,
            "display.pine_screener" => Self::PINE_SCREENER,
            "display.all" => Self::ALL,
            _ => return None,
        })
    }

    /// Returns the union of both masks.
    pub fn union(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }

    /// Returns this mask without the surfaces of `rhs`.
    pub fn without(self, rhs: Self) -> Self {
        Self(self.0 & !rhs.0)
    }

    /// Returns the raw bits.
    pub fn bits(self) -> u8 {
        self.0
    }
}

/// The arrow sizes of a `plotarrow`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArrowSize {
    /// Smallest arrow height in pixels.
    pub min: f32,
    /// Largest arrow height in pixels.
    pub max: f32,
    /// This plot holds the up arrows.
    pub up: bool,
}

/// The type of a compiled plot rule.
type ResolvePlot = dyn Fn(&Inputs, &mut PlotSpec) + Send + Sync + std::panic::RefUnwindSafe;

/// A rule compiled from the script that changes a plot from input values
/// (an input-driven offset, `show_last` or display).
#[derive(Clone)]
pub struct PlotInput(Arc<ResolvePlot>);

impl PlotInput {
    /// Wraps the compiled `resolve` rule.
    pub fn new(
        resolve: impl Fn(&Inputs, &mut PlotSpec) + Send + Sync + std::panic::RefUnwindSafe + 'static,
    ) -> Self {
        Self(Arc::new(resolve))
    }
}

impl std::fmt::Debug for PlotInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PlotInput")
    }
}

/// The Pine arguments of a plot beyond its style and colours.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlotOptions {
    /// Where the plot shows.
    pub display: Display,
    /// Draw a dotted line at the last value.
    pub trackprice: bool,
    /// Connect circles and crosses.
    pub join: bool,
    /// Shown in the Style tab.
    pub editable: bool,
    /// Only the last this many bars.
    pub show_last: Option<Offset>,
    /// The plot's own value format.
    pub format: Option<Format>,
    /// Decimals.
    pub precision: Option<u8>,
    /// Painted on the main pane whatever pane the script is in.
    pub force_overlay: bool,
    /// Line dash pattern.
    pub linestyle: LineStyle,
    /// Arrow sizes, for `plotarrow`.
    pub arrow: Option<ArrowSize>,
    /// The character of a `plotchar`.
    pub character: Option<Arc<str>>,
    /// The plot carries auxiliary colours (text, wick, border).
    pub auxiliary_colors: bool,
    /// Rules that re-resolve the plot from input values.
    #[serde(skip)]
    pub inputs: Vec<PlotInput>,
}

/// One plot of the script.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlotSpec {
    /// Title.
    pub title: String,
    /// Painting style.
    pub style: PlotStyle,
    /// The palette: the first colour is the main one; the script picks one
    /// per bar by index, or writes a raw colour.
    pub colors: Vec<(String, u32)>,
    /// Line width in pixels.
    pub width: u8,
    /// Bar shift.
    pub offset: Offset,
    /// Shown by default.
    pub visible: bool,
    /// Columns and histograms grow from here (`histbase`).
    pub base: f64,
    /// The marker of a shape plot.
    pub shape: Option<ShapeSpec>,
    /// Pine arguments.
    pub options: Option<PlotOptions>,
}

impl PlotSpec {
    /// Returns the plot re-resolved for `inputs`, or `None` when no input
    /// changes it.
    pub fn resolved(&self, inputs: &Inputs) -> Option<Self> {
        let options = self.options.as_ref()?;
        if options.inputs.is_empty() {
            return None;
        }
        let mut spec = self.clone();
        for resolve in &options.inputs {
            resolve.0(inputs, &mut spec);
        }
        Some(spec)
    }

    /// Returns where the plot shows by default.
    pub fn display(&self) -> Display {
        match &self.options {
            Some(options) => options.display,
            None if self.visible => Display::ALL,
            None => Display::NONE,
        }
    }

    /// Returns whether the Style tab may change the plot.
    pub fn editable(&self) -> bool {
        self.options.as_ref().is_none_or(|options| options.editable)
    }

    /// Returns the value format of the plot within a study formatted as `study`.
    pub fn format(&self, study: Format) -> Format {
        let Some(options) = &self.options else {
            return study;
        };
        let precision = options.precision;
        match options.format.unwrap_or(study) {
            Format::Volume => Format::Volume,
            Format::Percent(d) => Format::Percent(precision.unwrap_or(d)),
            Format::Fixed(d) => Format::Fixed(precision.unwrap_or(d)),
            Format::Price => precision.map_or(Format::Price, Format::Fixed),
        }
    }
}

/// An `hline` level.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HLineSpec {
    /// Title.
    pub title: String,
    /// Price.
    pub value: f64,
    /// Colour, 0xRRGGBBAA.
    pub color: u32,
    /// Dash pattern.
    pub style: LineStyle,
    /// Width in pixels.
    pub width: u8,
    /// Shown by default.
    pub visible: bool,
    /// Shown in the Style tab.
    pub editable: bool,
}

/// What a fill spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillBetween {
    /// Two plots, by index.
    Plots(usize, usize),
    /// Two hlines, by index.
    HLines(usize, usize),
}

/// The type of a compiled fill visibility rule.
type ResolveFillVisibility = dyn Fn(&Inputs) -> bool + Send + Sync + std::panic::RefUnwindSafe;

/// A fill visibility rule compiled from the script.
#[derive(Clone)]
pub struct FillVisibility(Arc<ResolveFillVisibility>);

impl FillVisibility {
    /// Wraps the compiled `resolve` rule.
    pub fn new(
        resolve: impl Fn(&Inputs) -> bool + Send + Sync + std::panic::RefUnwindSafe + 'static,
    ) -> Self {
        Self(Arc::new(resolve))
    }
}

impl std::fmt::Debug for FillVisibility {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FillVisibility")
    }
}

/// A `fill` between two plots or two hlines.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FillSpec {
    /// Title.
    pub title: String,
    /// What it spans.
    pub between: FillBetween,
    /// Palette.
    pub colors: Vec<(String, u32)>,
    /// Shown by default.
    pub visible: bool,
    /// A rule that decides visibility from input values.
    #[serde(skip)]
    pub visibility: Option<FillVisibility>,
    /// A gradient fill: the hidden plots holding its top and bottom values,
    /// their colours the top and bottom colours of each bar.
    pub gradient: Option<[usize; 2]>,
    /// Bridge bars where a plot is `na` (`fillgaps`).
    pub fill_gaps: bool,
    /// Only the last this many bars.
    pub show_last: Option<usize>,
    /// Shown in the Style tab.
    pub editable: bool,
}

impl FillSpec {
    /// Returns whether the fill shows for `inputs`.
    pub fn visible_with(&self, inputs: &Inputs) -> bool {
        self.visibility
            .as_ref()
            .map_or(self.visible, |resolve| resolve.0(inputs))
    }
}

/// Where a study draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// On the price chart, on its price scale.
    Overlay,
    /// In its own pane.
    Pane,
}

/// How values are formatted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// The symbol's price precision.
    Price,
    /// A fixed number of decimals.
    Fixed(u8),
    /// Percentage points, with decimals.
    Percent(u8),
    /// 1.2K, 3.4M.
    Volume,
}

/// The declaration of a compiled script.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Meta {
    /// Study id: `pine:<file>`.
    pub id: String,
    /// Title.
    pub name: String,
    /// Short title.
    pub short: String,
    /// Overlay or pane.
    pub placement: Placement,
    /// Value format.
    pub format: Format,
    /// Inputs, in declaration order.
    pub inputs: Vec<InputSpec>,
    /// Plots, in declaration order (the z-order).
    pub plots: Vec<PlotSpec>,
    /// Levels.
    pub hlines: Vec<HLineSpec>,
    /// Fills.
    pub fills: Vec<FillSpec>,
    /// The declaration's other arguments that steer how the host shows and
    /// runs the script.
    #[serde(default)]
    pub declaration: Declaration,
}

/// Where a script's price scale goes (`scale.*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    /// A scale of its own on the right.
    Right,
    /// A scale of its own on the left.
    Left,
    /// No scale of its own (overlays only).
    None,
}

impl Scale {
    /// Parses a `scale.*` constant.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "scale.right" => Some(Self::Right),
            "scale.left" => Some(Self::Left),
            "scale.none" => Some(Self::None),
            _ => None,
        }
    }
}

/// The `indicator()`, `strategy()` or `library()` arguments a host acts on
/// beyond the title, placement and format.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Declaration {
    /// `scale`: `None` when not given (the pane's main scale).
    pub scale: Option<Scale>,
    /// `explicit_plot_zorder`: plots, fills and levels stack in the order
    /// the script declares them.
    pub explicit_plot_zorder: bool,
    /// `behind_chart`: an overlay's visuals go behind the bars (the
    /// default) or in front of them.
    pub behind_chart: bool,
    /// `calc_bars_count`: run on only the last this many bars.
    pub calc_bars_count: Option<u32>,
    /// `max_bars_back`, when the declaration gives it.
    pub max_bars_back: Option<u32>,
    /// `dynamic_requests` (the engine allows dynamic requests either way).
    pub dynamic_requests: bool,
}

impl Default for Declaration {
    fn default() -> Self {
        Self {
            scale: None,
            explicit_plot_zorder: false,
            behind_chart: true,
            calc_bars_count: None,
            max_bars_back: None,
            dynamic_requests: true,
        }
    }
}

impl Declaration {
    /// Reads the declaration's arguments from the props a script kept.
    pub(crate) fn from_props(props: &serde_json::Value) -> Self {
        let d = Self::default();
        let flag = |k: &str, def: bool| props.get(k).and_then(|v| v.as_bool()).unwrap_or(def);
        let count = |k: &str| {
            props
                .get(k)
                .and_then(|v| v.as_i64())
                .filter(|n| *n > 0)
                .map(|n| n.min(i64::from(u32::MAX)) as u32)
        };
        Self {
            scale: props
                .get("scale")
                .and_then(|v| v.as_str())
                .and_then(Scale::from_name),
            explicit_plot_zorder: flag("explicit_plot_zorder", d.explicit_plot_zorder),
            behind_chart: flag("behind_chart", d.behind_chart),
            calc_bars_count: count("calc_bars_count"),
            max_bars_back: count("max_bars_back"),
            dynamic_requests: flag("dynamic_requests", d.dynamic_requests),
        }
    }
}

impl Meta {
    /// Returns the default value of every input.
    pub fn default_inputs(&self) -> Inputs {
        Inputs {
            values: self
                .inputs
                .iter()
                .map(|i| (i.id.clone(), i.default.clone()))
                .collect(),
        }
    }

    /// Returns the input with id `id`.
    pub fn input(&self, id: &str) -> Option<&InputSpec> {
        self.inputs.iter().find(|i| i.id == id)
    }

    /// Returns the bar shift of plot `i` for `inputs`.
    pub fn offset(&self, i: usize, inputs: &Inputs) -> i64 {
        let plot = &self.plots[i];
        plot.resolved(inputs)
            .as_ref()
            .unwrap_or(plot)
            .offset
            .value(inputs)
    }
}

/// Input values by id. Unknown or missing ids fall back to defaults, so an
/// old saved layout never breaks a script.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Inputs {
    /// Values by input id.
    pub values: BTreeMap<String, Value>,
}

impl Inputs {
    /// Returns input `id` as an integer, 0 when missing.
    pub fn int(&self, id: &str) -> i64 {
        match self.values.get(id) {
            Some(Value::Int(v)) => *v,
            Some(Value::Float(v)) => *v as i64,
            _ => 0,
        }
    }

    /// Returns input `id` as a float, 0 when missing.
    pub fn float(&self, id: &str) -> f64 {
        match self.values.get(id) {
            Some(Value::Float(v)) => *v,
            Some(Value::Int(v)) => *v as f64,
            _ => 0.0,
        }
    }

    /// Returns input `id` as a boolean, false when missing.
    pub fn bool(&self, id: &str) -> bool {
        matches!(self.values.get(id), Some(Value::Bool(true)))
    }

    /// Returns input `id` as text, empty when missing.
    pub fn text(&self, id: &str) -> &str {
        match self.values.get(id) {
            Some(Value::Text(s)) => s,
            _ => "",
        }
    }

    /// Sets input `id` to `v`.
    pub fn set(&mut self, id: &str, v: Value) {
        self.values.insert(id.to_string(), v);
    }

    /// Returns only the ids `meta` declares, with defaults for missing ones
    /// and each value coerced to its declared kind.
    pub fn normalized(&self, meta: &Meta) -> Inputs {
        let mut out = meta.default_inputs();
        for spec in &meta.inputs {
            let Some(v) = self.values.get(&spec.id) else {
                continue;
            };
            let ok = match (&spec.kind, v) {
                (InputKind::Int { min, max, .. }, Value::Int(x)) => {
                    Some(Value::Int((*x).clamp(*min, *max)))
                }
                (InputKind::Int { min, max, .. }, Value::Float(x)) => {
                    Some(Value::Int((*x as i64).clamp(*min, *max)))
                }
                (
                    InputKind::Float { min, max, .. } | InputKind::Price { min, max, .. },
                    Value::Float(x),
                ) => Some(Value::Float(x.clamp(*min, *max))),
                (
                    InputKind::Float { min, max, .. } | InputKind::Price { min, max, .. },
                    Value::Int(x),
                ) => Some(Value::Float((*x as f64).clamp(*min, *max))),
                (InputKind::Bool, Value::Bool(_)) => Some(v.clone()),
                (InputKind::Source, Value::Text(s))
                    if Source::ALL.iter().any(|x| x.name() == s) || parse_link(s).is_some() =>
                {
                    Some(v.clone())
                }
                (
                    InputKind::Choice { options } | InputKind::NumericChoice { options, .. },
                    Value::Text(s),
                ) if options.contains(s) => Some(v.clone()),
                (InputKind::NumericChoice { legacy, .. }, Value::Text(s)) => legacy
                    .iter()
                    .find(|(old, _)| old == s)
                    .map(|(_, current)| Value::Text(current.clone())),
                (
                    InputKind::Timeframe { options, .. } | InputKind::Session { options },
                    Value::Text(s),
                ) if options.as_ref().is_none_or(|opts| opts.contains(s)) => Some(v.clone()),
                (
                    InputKind::Text | InputKind::TextArea | InputKind::Time | InputKind::Symbol,
                    Value::Text(_),
                ) => Some(v.clone()),
                (InputKind::Color, Value::Text(t)) if t.starts_with('#') => Some(v.clone()),
                _ => None,
            };
            if let Some(v) = ok {
                out.values.insert(spec.id.clone(), v);
            }
        }
        out
    }
}

/// What the script sees on each bar.
#[derive(Clone, Copy, Debug)]
pub struct Ctx<'a> {
    /// The bar.
    pub bar: &'a Bar,
    /// Its index on the chart.
    pub index: usize,
    /// The first bar of a new trading day.
    pub new_session: bool,
    /// The chart's interval.
    pub tf: Timeframe,
    /// The last bar, still forming (stepped on a throwaway copy).
    pub forming: bool,
    /// The first run of this bar: false on later ticks of the same forming
    /// bar and on the closing run after them (`barstate.isnew`).
    pub first_tick: bool,
    /// Bars in the series (`last_bar_index`).
    pub count: usize,
    /// The last bar's time.
    pub last_time: i64,
    /// Bars there were when the script started, the forming one included:
    /// from that one on they are realtime.
    pub loaded: usize,
    /// Other studies' plots the script's linked inputs read.
    pub links: &'a [(String, Arc<Vec<f64>>)],
    /// Every bar of the series, this one and later ones included: what a
    /// request with `barmerge.lookahead_on` sees on historical bars.
    pub bars: &'a [Bar],
}

/// A script's results, one entry per bar, column by column.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// Each plot's value per bar; `NaN` for `na` (serialized as `null`).
    pub plots: Vec<Vec<f64>>,
    /// Each plot's palette index per bar.
    pub colors: Vec<Vec<u8>>,
    /// Each fill's palette index per bar.
    pub fills: Vec<Vec<u8>>,
    /// Each plot's script colour per bar, 0xRRGGBBAA; 0 means use the
    /// palette, [`crate::INVISIBLE`] means `na`.
    pub raw: Vec<Vec<u32>>,
    /// Text or wick colour and border colour per bar, for plots that
    /// declare auxiliary colours.
    pub auxiliary: Vec<Option<Vec<[u32; 2]>>>,
    /// Each fill's script colour per bar.
    pub fill_raw: Vec<Vec<u32>>,
}

impl Output {
    /// Returns empty columns for `meta`.
    pub fn for_meta(meta: &Meta) -> Output {
        Output {
            plots: vec![Vec::new(); meta.plots.len()],
            colors: vec![Vec::new(); meta.plots.len()],
            fills: vec![Vec::new(); meta.fills.len()],
            raw: vec![Vec::new(); meta.plots.len()],
            auxiliary: meta
                .plots
                .iter()
                .map(|p| {
                    p.options
                        .as_ref()
                        .is_some_and(|o| o.auxiliary_colors)
                        .then(Vec::new)
                })
                .collect(),
            fill_raw: vec![Vec::new(); meta.fills.len()],
        }
    }

    /// Returns the number of bars held.
    pub fn len(&self) -> usize {
        self.plots.first().map_or(0, Vec::len)
    }

    /// Returns whether no bar is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Resizes every column to `n` bars, padding with `na` and no colour.
    pub fn resize(&mut self, n: usize) {
        for r in &mut self.raw {
            r.resize(n, 0);
        }
        for r in self.auxiliary.iter_mut().flatten() {
            r.resize(n, [0; 2]);
        }
        for r in &mut self.fill_raw {
            r.resize(n, 0);
        }
        for p in &mut self.plots {
            p.resize(n, f64::NAN);
        }
        for c in &mut self.colors {
            c.resize(n, 0);
        }
        for f in &mut self.fills {
            f.resize(n, 0);
        }
    }

    /// Makes room for `k` bars in front (older history arrived).
    pub fn prepend(&mut self, k: usize) {
        /// Inserts `k` copies of `x` at the front of `v`.
        fn front<T: Clone>(v: &mut Vec<T>, k: usize, x: T) {
            v.splice(0..0, std::iter::repeat_n(x, k));
        }
        for r in &mut self.raw {
            front(r, k, 0);
        }
        for r in &mut self.fill_raw {
            front(r, k, 0);
        }
        for r in self.auxiliary.iter_mut().flatten() {
            front(r, k, [0; 2]);
        }
        for p in &mut self.plots {
            front(p, k, f64::NAN);
        }
        for c in &mut self.colors {
            front(c, k, 0);
        }
        for f in &mut self.fills {
            front(f, k, 0);
        }
    }

    /// Writes one bar's outputs `o` at bar `i`, which must exist.
    pub(crate) fn write(&mut self, i: usize, o: &crate::run::OutBuf) {
        // Pine has no infinities: a division by zero is na.
        for (p, v) in self.plots.iter_mut().zip(&o.vals) {
            p[i] = if v.is_infinite() { f64::NAN } else { *v };
        }
        for (p, v) in self.colors.iter_mut().zip(&o.cols) {
            p[i] = *v;
        }
        for (p, v) in self.fills.iter_mut().zip(&o.fill_cols) {
            p[i] = *v;
        }
        for (p, v) in self.raw.iter_mut().zip(&o.raw) {
            p[i] = *v;
        }
        for (p, v) in self.auxiliary.iter_mut().zip(&o.auxiliary) {
            if let Some(slot) = p.as_mut().and_then(|p| p.get_mut(i)) {
                *slot = *v;
            }
        }
        for (p, v) in self.fill_raw.iter_mut().zip(&o.fill_raw) {
            p[i] = *v;
        }
    }
}

/// Marks the first bar of each trading day in `tz` (every bar, for daily and
/// longer intervals) for `bars` at interval `tf`.
pub fn sessions(bars: &[Bar], tf: Timeframe, tz: &jiff::tz::TimeZone) -> Vec<bool> {
    if !tf.is_intraday() {
        return vec![true; bars.len()];
    }
    let mut out = Vec::with_capacity(bars.len());
    let mut last = None;
    for b in bars {
        let day = jiff::Timestamp::from_millisecond(b.time)
            .map(|t| t.to_zoned(tz.clone()).date())
            .ok();
        out.push(day != last);
        last = day;
    }
    out
}
