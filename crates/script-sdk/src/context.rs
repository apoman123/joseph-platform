// SPDX-License-Identifier: MIT
//! The per-bar view a script reads from and publishes through.
//!
//! [`Context`] mirrors the Python runner's `ctx`: closed-bar history without
//! look-ahead, inputs, the filter snapshot, plots and alert events.
//! [`StrategyContext`] adds the broker emulator (`joseph-backtest`) and the
//! order API, so only strategies can place orders.

use crate::declare::{Inputs, MAX_NAME_CHARS};
use crate::wire::{
    AlertEvent, Bar, GuestInput, PlotDisplay, PlotPoint, PlotSeries, PlotStyle, PlotStyling,
    RunResult, Severity, Visual,
};
use crate::{Role, ScriptError};
use joseph_backtest::{
    BarInput, Broker, CloseAllArgs, CloseArgs, Command, Direction, EntryArgs, ExitArgs, FillAlerts,
    OrderKind, RiskRule, RunSettings, ScriptSession, check_command, fx_rate_at, new_sessions,
    new_sessions_in, order_alerts_of, script_props, target_commands,
};
use joseph_indicators::PriceSource;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};

/// Most plot series one run may publish.
pub const MAX_PLOTS: usize = 64;

/// Alert events kept per run; older events are dropped first.
pub const ALERT_LIMIT: usize = 2_000;

/// The name order-fill alerts carry, as the Pine host's result mapping.
const ORDER_FILL_ALERT: &str = "order fill";

/// Largest magnitude a plot value may have.
pub const MAX_PLOT_VALUE: f64 = 1e15;

/// Longest alert message, in characters.
pub const MAX_ALERT_MESSAGE_CHARS: usize = 500;

/// Longest order comment, in characters.
pub const MAX_COMMENT_CHARS: usize = 120;

/// Longest lookback of [`Context::sma`].
pub const MAX_SMA_LENGTH: usize = 2_000;

/// Persistent visual objects one run may keep.
pub const MAX_VISUALS: usize = 500;

/// Per-bar visual objects one run may keep.
pub const MAX_BAR_VISUALS: usize = 16_000;

/// Longest visual id, in characters.
pub const MAX_VISUAL_ID_CHARS: usize = 100;

/// Largest JSON size of one visual object, in bytes.
pub const MAX_VISUAL_DATA_BYTES: usize = 8_192;

/// Most rows of a [`Context::table`].
pub const TABLE_MAX_ROWS: usize = 20;

/// Most columns of a [`Context::table`].
pub const TABLE_MAX_COLUMNS: usize = 16;

/// Longest box or label text, in characters.
pub const MAX_VISUAL_TEXT_CHARS: usize = 300;

/// Longest shape caption, in characters.
pub const MAX_SHAPE_TEXT_CHARS: usize = 80;

/// Longest table cell, in characters.
pub const MAX_TABLE_CELL_CHARS: usize = 120;

/// Default plot color, the chart's blue information color.
pub const DEFAULT_COLOR: &str = "#5cb8e6";

/// Presentation options of [`Context::plot_with`].
#[derive(Clone, Debug, PartialEq)]
pub struct Plot {
    /// CSS hex color (`#rgb`, `#rrggbb` or `#rrggbbaa`).
    pub color: String,
    /// Draw style.
    pub style: PlotStyle,
    /// Pixel width, one through five.
    pub width: u8,
    /// Display offset in bars, from -500 through 500.
    pub offset: i32,
    /// Whether the series is drawn or only listed.
    pub display: PlotDisplay,
}

impl Default for Plot {
    /// Returns a two-pixel blue line without offset.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            style: PlotStyle::Line,
            width: 2,
            offset: 0,
            display: PlotDisplay::All,
        }
    }
}

impl Plot {
    /// Returns the default options drawn in `color`.
    pub fn color(color: impl Into<String>) -> Self {
        Self {
            color: color.into(),
            ..Self::default()
        }
    }

    /// Returns these options with draw `style`.
    pub fn style(mut self, style: PlotStyle) -> Self {
        self.style = style;
        self
    }

    /// Returns these options with pixel `width`.
    pub fn width(mut self, width: u8) -> Self {
        self.width = width;
        self
    }

    /// Returns these options shifted by `offset` bars.
    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    /// Returns these options with `display` mode.
    pub fn display(mut self, display: PlotDisplay) -> Self {
        self.display = display;
        self
    }
}

/// Returns whether `color` is a `#rgb`, `#rrggbb` or `#rrggbbaa` hex color.
fn is_hex_color(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|digit| digit.is_ascii_hexdigit())
    })
}

/// Returns an error unless every `color` is a hex color.
fn check_colors<'a>(colors: impl IntoIterator<Item = &'a str>) -> Result<(), ScriptError> {
    if colors.into_iter().all(is_hex_color) {
        Ok(())
    } else {
        Err(ScriptError::InvalidOutput(
            "visual colors must be hex colors".to_owned(),
        ))
    }
}

/// Returns an error unless `opacity` is a finite alpha between zero and one.
fn check_opacity(opacity: f64) -> Result<(), ScriptError> {
    if opacity.is_finite() && (0.0..=1.0).contains(&opacity) {
        Ok(())
    } else {
        Err(ScriptError::InvalidOutput(
            "visual opacity must be between zero and one".to_owned(),
        ))
    }
}

/// Returns `text` truncated to at most `maximum` characters.
fn truncate_text(text: &str, maximum: usize) -> String {
    text.chars().take(maximum).collect()
}

/// Stores `object` in `target`, replacing the entry `ids` points at, or
/// appending it when the id is new; refuses beyond `maximum` objects.
fn store_visual(
    target: &mut Vec<Visual>,
    ids: &mut HashMap<String, usize>,
    object: Visual,
    maximum: usize,
) -> Result<(), ScriptError> {
    if !ids.contains_key(&object.id) && target.len() >= maximum {
        return Err(ScriptError::InvalidOutput(
            "visual object limit exceeded".to_owned(),
        ));
    }
    match ids.get(&object.id).copied() {
        Some(index) => target[index] = object,
        None => {
            let index = target.len();
            target.push(object);
            ids.insert(target[index].id.clone(), index);
        }
    }
    Ok(())
}

/// The marker of a [`Context::plotshape`], as in Python's `shape` name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisualShape {
    /// A round marker.
    Circle,
    /// A square marker.
    Square,
    /// A diamond marker.
    Diamond,
    /// A cross marker.
    Cross,
    /// An upward arrow marker.
    ArrowUp,
    /// A downward arrow marker.
    ArrowDown,
    /// A plain-text character marker.
    Character,
}

impl VisualShape {
    /// Returns the shape's wire name, as Python's `shape` argument.
    fn name(self) -> &'static str {
        match self {
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Diamond => "diamond",
            Self::Cross => "cross",
            Self::ArrowUp => "arrow_up",
            Self::ArrowDown => "arrow_down",
            Self::Character => "character",
        }
    }
}

/// Where a marker or label sits relative to its price anchor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkerPosition {
    /// At the anchor price.
    At,
    /// Above the anchor price.
    Above,
    /// Below the anchor price.
    Below,
}

impl MarkerPosition {
    /// Returns the position's wire name.
    fn name(self) -> &'static str {
        match self {
            Self::At => "at",
            Self::Above => "above",
            Self::Below => "below",
        }
    }
}

/// The stroke of a line or horizontal level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StrokeStyle {
    /// An unbroken stroke.
    Solid,
    /// A dashed stroke.
    Dashed,
    /// A dotted stroke.
    Dotted,
}

impl StrokeStyle {
    /// Returns the style's wire name.
    fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Dashed => "dashed",
            Self::Dotted => "dotted",
        }
    }
}

/// Which endpoints a [`Context::line`] extends beyond its anchors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineExtend {
    /// Neither endpoint extends.
    None,
    /// The first endpoint extends.
    Left,
    /// The second endpoint extends.
    Right,
    /// Both endpoints extend.
    Both,
}

impl LineExtend {
    /// Returns the extension's wire name.
    fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::Both => "both",
        }
    }
}

/// The fixed screen corner or edge a [`Context::table`] anchors to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TablePosition {
    /// Top-left corner.
    TopLeft,
    /// Top-center edge.
    TopCenter,
    /// Top-right corner.
    TopRight,
    /// Middle-left edge.
    MiddleLeft,
    /// Center of the screen.
    MiddleCenter,
    /// Middle-right edge.
    MiddleRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-center edge.
    BottomCenter,
    /// Bottom-right corner.
    BottomRight,
}

impl TablePosition {
    /// Returns the position's wire name.
    fn name(self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopCenter => "top_center",
            Self::TopRight => "top_right",
            Self::MiddleLeft => "middle_left",
            Self::MiddleCenter => "middle_center",
            Self::MiddleRight => "middle_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomCenter => "bottom_center",
            Self::BottomRight => "bottom_right",
        }
    }
}

/// Presentation options of [`Context::line`].
#[derive(Clone, Debug, PartialEq)]
pub struct LineOptions {
    /// CSS hex stroke color.
    pub color: String,
    /// Stroke width in CSS pixels.
    pub width: u8,
    /// Stroke style.
    pub style: StrokeStyle,
    /// Endpoint extension.
    pub extend: LineExtend,
    /// Stable id replacing an existing line; allocated when `None`.
    pub id: Option<String>,
}

impl Default for LineOptions {
    /// Returns a one-pixel solid blue line without extension or id.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            width: 1,
            style: StrokeStyle::Solid,
            extend: LineExtend::None,
            id: None,
        }
    }
}

impl LineOptions {
    /// Returns these options with stroke `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with pixel `width`.
    pub fn width(mut self, width: u8) -> Self {
        self.width = width;
        self
    }
    /// Returns these options with stroke `style`.
    pub fn style(mut self, style: StrokeStyle) -> Self {
        self.style = style;
        self
    }
    /// Returns these options with endpoint `extend`.
    pub fn extend(mut self, extend: LineExtend) -> Self {
        self.extend = extend;
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::polyline`].
#[derive(Clone, Debug, PartialEq)]
pub struct PolylineOptions {
    /// CSS hex stroke color.
    pub color: String,
    /// Whether the final anchor connects back to the first.
    pub closed: bool,
    /// CSS hex polygon fill color.
    pub fill: Option<String>,
    /// Stable id replacing an existing polyline; allocated when `None`.
    pub id: Option<String>,
}

impl Default for PolylineOptions {
    /// Returns an open blue polyline without fill or id.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            closed: false,
            fill: None,
            id: None,
        }
    }
}

impl PolylineOptions {
    /// Returns these options with stroke `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options `closed` or open.
    pub fn closed(mut self, closed: bool) -> Self {
        self.closed = closed;
        self
    }
    /// Returns these options filled with `fill`.
    pub fn fill(mut self, fill: impl Into<String>) -> Self {
        self.fill = Some(fill.into());
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::box`].
#[derive(Clone, Debug, PartialEq)]
pub struct BoxOptions {
    /// CSS hex border and fill color.
    pub color: String,
    /// Fill alpha, zero through one.
    pub opacity: f64,
    /// Plain-text label, shown up to 300 characters.
    pub text: String,
    /// Stable id replacing an existing box; allocated when `None`.
    pub id: Option<String>,
}

impl Default for BoxOptions {
    /// Returns a 15%-opaque blue box without text or id.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            opacity: 0.15,
            text: String::new(),
            id: None,
        }
    }
}

impl BoxOptions {
    /// Returns these options with border and fill `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with fill alpha `opacity`.
    pub fn opacity(mut self, opacity: f64) -> Self {
        self.opacity = opacity;
        self
    }
    /// Returns these options with the plain-text label `text`.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::label`].
#[derive(Clone, Debug, PartialEq)]
pub struct LabelOptions {
    /// UTC millisecond anchor; the current bar's start when `None`.
    pub time_ms: Option<i64>,
    /// Price anchor; the current bar's close when `None`.
    pub price: Option<f64>,
    /// CSS hex text color.
    pub color: String,
    /// Position relative to the price anchor.
    pub position: MarkerPosition,
    /// Stable id replacing an existing label; allocated when `None`.
    pub id: Option<String>,
}

impl Default for LabelOptions {
    /// Returns a light label at the current bar's close, without id.
    fn default() -> Self {
        Self {
            time_ms: None,
            price: None,
            color: "#e4edf1".to_owned(),
            position: MarkerPosition::At,
            id: None,
        }
    }
}

impl LabelOptions {
    /// Returns these options anchored at `time_ms`.
    pub fn time_ms(mut self, time_ms: i64) -> Self {
        self.time_ms = Some(time_ms);
        self
    }
    /// Returns these options anchored at the price `price`.
    pub fn price(mut self, price: f64) -> Self {
        self.price = Some(price);
        self
    }
    /// Returns these options with text `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options at `position`.
    pub fn position(mut self, position: MarkerPosition) -> Self {
        self.position = position;
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::table`].
#[derive(Clone, Debug, PartialEq)]
pub struct TableOptions {
    /// Fixed screen anchor.
    pub position: TablePosition,
    /// CSS hex text color.
    pub color: String,
    /// CSS hex cell background color.
    pub background: String,
}

impl Default for TableOptions {
    /// Returns a light table on the dark cell background, top right.
    fn default() -> Self {
        Self {
            position: TablePosition::TopRight,
            color: "#e4edf1".to_owned(),
            background: "#122431".to_owned(),
        }
    }
}

impl TableOptions {
    /// Returns these options anchored at `position`.
    pub fn position(mut self, position: TablePosition) -> Self {
        self.position = position;
        self
    }
    /// Returns these options with text `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with cell background `background`.
    pub fn background(mut self, background: impl Into<String>) -> Self {
        self.background = background.into();
        self
    }
}

/// Presentation options of [`Context::hline`].
#[derive(Clone, Debug, PartialEq)]
pub struct HlineOptions {
    /// CSS hex stroke color.
    pub color: String,
    /// Stroke style.
    pub style: StrokeStyle,
}

impl Default for HlineOptions {
    /// Returns a dashed gray level.
    fn default() -> Self {
        Self {
            color: "#8fa5b3".to_owned(),
            style: StrokeStyle::Dashed,
        }
    }
}

impl HlineOptions {
    /// Returns these options with stroke `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with stroke `style`.
    pub fn style(mut self, style: StrokeStyle) -> Self {
        self.style = style;
        self
    }
}

/// Presentation options of [`Context::fill`].
#[derive(Clone, Debug, PartialEq)]
pub struct FillOptions {
    /// CSS hex fill color.
    pub color: String,
    /// Fill alpha, zero through one.
    pub opacity: f64,
    /// Stable fill id; derived from both names when `None`.
    pub id: Option<String>,
}

impl Default for FillOptions {
    /// Returns a 15%-opaque blue fill without id.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            opacity: 0.15,
            id: None,
        }
    }
}

impl FillOptions {
    /// Returns these options with fill `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with fill alpha `opacity`.
    pub fn opacity(mut self, opacity: f64) -> Self {
        self.opacity = opacity;
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::linefill`].
#[derive(Clone, Debug, PartialEq)]
pub struct LinefillOptions {
    /// CSS hex fill color.
    pub color: String,
    /// Fill alpha, zero through one.
    pub opacity: f64,
}

impl Default for LinefillOptions {
    /// Returns a 15%-opaque blue linefill.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            opacity: 0.15,
        }
    }
}

impl LinefillOptions {
    /// Returns these options with fill `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options with fill alpha `opacity`.
    pub fn opacity(mut self, opacity: f64) -> Self {
        self.opacity = opacity;
        self
    }
}

/// Presentation options of [`Context::plotshape`].
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeOptions {
    /// The marker shape.
    pub shape: VisualShape,
    /// Plain-text character or caption, shown up to 80 characters.
    pub text: String,
    /// Position relative to the source close.
    pub position: MarkerPosition,
    /// CSS hex marker and text color.
    pub color: String,
    /// Stable marker id; allocated when `None`.
    pub id: Option<String>,
}

impl Default for ShapeOptions {
    /// Returns a blue circle below the close, without caption or id.
    fn default() -> Self {
        Self {
            shape: VisualShape::Circle,
            text: String::new(),
            position: MarkerPosition::Below,
            color: DEFAULT_COLOR.to_owned(),
            id: None,
        }
    }
}

impl ShapeOptions {
    /// Returns these options with the marker `shape`.
    pub fn shape(mut self, shape: VisualShape) -> Self {
        self.shape = shape;
        self
    }
    /// Returns these options with the caption `text`.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }
    /// Returns these options at `position`.
    pub fn position(mut self, position: MarkerPosition) -> Self {
        self.position = position;
        self
    }
    /// Returns these options with marker `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options replacing the object `id`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// Presentation options of [`Context::plotchar`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlotcharOptions {
    /// CSS hex text color.
    pub color: String,
    /// Position relative to the source close.
    pub position: MarkerPosition,
}

impl Default for PlotcharOptions {
    /// Returns a blue character below the close.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            position: MarkerPosition::Below,
        }
    }
}

impl PlotcharOptions {
    /// Returns these options with text `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options at `position`.
    pub fn position(mut self, position: MarkerPosition) -> Self {
        self.position = position;
        self
    }
}

/// Presentation options of [`Context::plotarrow`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlotarrowOptions {
    /// CSS hex arrow color.
    pub color: String,
}

impl Default for PlotarrowOptions {
    /// Returns a blue arrow.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
        }
    }
}

impl PlotarrowOptions {
    /// Returns these options with arrow `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
}

/// Presentation options of [`Context::plotcandle`] and [`Context::plotbar`].
#[derive(Clone, Debug, PartialEq)]
pub struct CandleOptions {
    /// CSS hex candle or bar color.
    pub color: String,
    /// Whether to draw OHLC bars instead of candle bodies and wicks.
    pub bars: bool,
}

impl Default for CandleOptions {
    /// Returns a blue candle.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            bars: false,
        }
    }
}

impl CandleOptions {
    /// Returns these options with `color`.
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
    /// Returns these options drawn as OHLC `bars`.
    pub fn bars(mut self, bars: bool) -> Self {
        self.bars = bars;
        self
    }
}

/// One OHLCV field of a declared additional series, mirroring the field
/// names Python's `Context.request` accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestField {
    /// The open price.
    Open,
    /// The high price.
    High,
    /// The low price.
    Low,
    /// The close price.
    Close,
    /// The bar volume.
    Volume,
}

impl RequestField {
    /// Returns the field's value on `bar`.
    fn value(self, bar: &Bar) -> f64 {
        match self {
            Self::Open => bar.open,
            Self::High => bar.high,
            Self::Low => bar.low,
            Self::Close => bar.close,
            Self::Volume => bar.volume,
        }
    }
}

/// Closed-bar history, inputs and the visual and alert API of one run.
#[derive(Debug)]
pub struct Context {
    /// Role of the running script.
    role: Role,
    /// Every bar of the run; only `..=cursor` is visible.
    bars: Vec<Bar>,
    /// Strategies: the bar magnifier's lower-timeframe bars inside each
    /// chart bar, aligned with `bars`; the emulator reads them, scripts
    /// never see them.
    intrabars: Vec<Vec<Bar>>,
    /// Number of visible bars.
    visible: usize,
    /// Resolved input values.
    inputs: Inputs,
    /// Canonical instrument being evaluated.
    instrument_id: String,
    /// Source resolution.
    timeframe: String,
    /// Declared additional series, by alias; the host fetched them before
    /// the run and scripts read them with [`Context::request`].
    extra_series: BTreeMap<String, Vec<Bar>>,
    /// Declared calendar periods, by period; each bar's `[start, next]`
    /// bounds in milliseconds, read with [`Context::period`].
    periods: BTreeMap<String, Vec<(i64, i64)>>,
    /// Read cursors of [`Context::intrabars`], by alias.
    intrabar_cursors: BTreeMap<String, usize>,
    /// Read cursors of [`Context::closed_bar`], by alias; -1 before the
    /// first read.
    closed_cursors: BTreeMap<String, i64>,
    /// Filter market snapshot.
    snapshot: Map<String, Value>,
    /// Plot series in first-plotted order.
    plots: Vec<PlotSeries>,
    /// Presentation of each plot series.
    plot_styles: BTreeMap<String, PlotStyling>,
    /// Alert events, oldest first.
    alerts: Vec<AlertEvent>,
    /// Visual objects, in creation order.
    visuals: Vec<Visual>,
    /// Positions of the visual ids, for replacement.
    visual_ids: HashMap<String, usize>,
    /// Per-bar visual objects, in creation order.
    bar_visuals: Vec<Visual>,
    /// Positions of the per-bar visual ids, for replacement.
    bar_visual_ids: HashMap<String, usize>,
    /// Strategies: the run's broker settings.
    settings: RunSettings,
}

impl Context {
    /// Returns a context for `role` over the bars of `input` with `inputs`,
    /// before any bar is visible.
    pub(crate) fn new(role: Role, inputs: Inputs, input: GuestInput) -> Self {
        let settings = input.settings();
        Self {
            role,
            bars: input.bars,
            intrabars: input.intrabars,
            visible: 0,
            inputs,
            instrument_id: input.instrument_id,
            timeframe: input.timeframe,
            extra_series: input.extra_series,
            periods: input.periods,
            intrabar_cursors: BTreeMap::new(),
            closed_cursors: BTreeMap::new(),
            snapshot: input.snapshot,
            plots: Vec::new(),
            plot_styles: BTreeMap::new(),
            alerts: Vec::new(),
            visuals: Vec::new(),
            visual_ids: HashMap::new(),
            bar_visuals: Vec::new(),
            bar_visual_ids: HashMap::new(),
            settings,
        }
    }

    /// Returns the number of bars in the run.
    pub fn total_bars(&self) -> usize {
        self.bars.len()
    }

    /// Makes the next bar visible; returns false when every bar is already
    /// visible.
    pub(crate) fn advance(&mut self) -> bool {
        if self.visible >= self.bars.len() {
            return false;
        }
        self.visible += 1;
        true
    }

    /// Returns the role of the running script.
    pub fn role(&self) -> Role {
        self.role
    }

    /// Returns the current bar.
    ///
    /// # Panics
    ///
    /// Panics when no bar is visible, which only happens in
    /// [`crate::Filter::matches`] of a snapshot-only scan; use
    /// [`Context::last_bar`] there.
    pub fn bar(&self) -> &Bar {
        self.last_bar()
            .expect("a bar is visible while on_bar runs; snapshot-only filters use last_bar")
    }

    /// Returns the current bar, or `None` before the first bar.
    pub fn last_bar(&self) -> Option<&Bar> {
        self.history().last()
    }

    /// Returns the visible bars, oldest first, through the current bar.
    pub fn history(&self) -> &[Bar] {
        &self.bars[..self.visible]
    }

    /// Returns the zero-based index of the current bar, or `None` before
    /// the first bar.
    pub fn bar_index(&self) -> Option<usize> {
        self.visible.checked_sub(1)
    }

    /// Returns whether the current bar is the first one.
    pub fn is_first(&self) -> bool {
        self.visible == 1
    }

    /// Returns whether the current bar is the last bar of the run.
    pub fn is_last(&self) -> bool {
        self.visible == self.bars.len()
    }

    /// Returns whether the current bar is closed and confirmed.
    pub fn is_confirmed(&self) -> bool {
        self.last_bar().is_some_and(|bar| bar.is_final)
    }

    /// Returns the canonical instrument id.
    pub fn instrument_id(&self) -> &str {
        &self.instrument_id
    }

    /// Returns the source resolution, such as "1h".
    pub fn timeframe(&self) -> &str {
        &self.timeframe
    }

    /// Returns the declared additional series `alias`, oldest first, or
    /// `None` when the script declares no such request.
    pub fn extra_series(&self, alias: &str) -> Option<&[Bar]> {
        self.extra_series.get(alias).map(Vec::as_slice)
    }

    /// Returns the `field` values of declared series `alias` whose bars
    /// were already closed at the current bar's close, oldest first.
    ///
    /// This is the no-look-ahead read of another symbol or resolution: the
    /// host fetched the series, and only bars closed by the current bar's
    /// close time are returned. Mirrors Python's
    /// `ctx.request(alias, field)`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `alias` is not one the
    /// script declared.
    pub fn request(&self, alias: &str, field: RequestField) -> Result<Vec<f64>, ScriptError> {
        self.request_window(alias, field, None)
    }

    /// Returns the `field` values of declared series `alias` restricted to
    /// the lower-timeframe bars inside the current chart bar, oldest
    /// first. Mirrors Python's `ctx.request(alias, field, intrabars=True)`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `alias` is not one the
    /// script declared.
    pub fn request_intrabars(
        &self,
        alias: &str,
        field: RequestField,
    ) -> Result<Vec<f64>, ScriptError> {
        let bar = self.bar();
        self.request_window(alias, field, Some(bar.time_ms))
    }

    /// Returns the `field` values of declared series `alias` whose bars
    /// closed by the current bar's close, optionally also starting at or
    /// after `start`.
    fn request_window(
        &self,
        alias: &str,
        field: RequestField,
        start: Option<i64>,
    ) -> Result<Vec<f64>, ScriptError> {
        let series = self
            .extra_series
            .get(alias)
            .ok_or_else(|| ScriptError::InvalidInput {
                name: alias.to_owned(),
                reason:
                    "is not a declared request; declare the requested series alias in the script"
                        .to_owned(),
            })?;
        let end = self.bar().end_ms.unwrap_or(self.bar().time_ms);
        Ok(series
            .iter()
            .filter(|bar| {
                bar.end_ms.unwrap_or(bar.time_ms) <= end
                    && start.is_none_or(|start| bar.time_ms >= start)
            })
            .map(|bar| field.value(bar))
            .collect())
    }

    /// Returns the declared lower-timeframe bars inside the current chart
    /// bar, oldest first; empty where the host fetched none. Successive
    /// calls advance a cursor, so a whole run reads each intrabar once.
    /// Mirrors Python's `ctx.intrabars(alias)`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `alias` is not one the
    /// script declared.
    pub fn intrabars(&mut self, alias: &str) -> Result<Vec<Bar>, ScriptError> {
        let series = self
            .extra_series
            .get(alias)
            .ok_or_else(|| ScriptError::InvalidInput {
                name: alias.to_owned(),
                reason:
                    "is not a declared request; declare the requested series alias in the script"
                        .to_owned(),
            })?;
        let bar = self.bar();
        let start = bar.time_ms;
        let end = bar.end_ms.unwrap_or(start);
        let index = self
            .intrabar_cursors
            .get(alias)
            .copied()
            .unwrap_or_default();
        let mut index = index;
        while index < series.len() && series[index].time_ms < start {
            index += 1;
        }
        self.intrabar_cursors.insert(alias.to_owned(), index);
        let mut found = Vec::new();
        while index < series.len() && series[index].end_ms.unwrap_or(series[index].time_ms) <= end {
            found.push(series[index].clone());
            index += 1;
        }
        Ok(found)
    }

    /// Returns the latest declared-series bar closed by the current close,
    /// or `None` before the first one. Mirrors Python's
    /// `ctx.closed_bar(alias)`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `alias` is not one the
    /// script declared.
    pub fn closed_bar(&mut self, alias: &str) -> Result<Option<Bar>, ScriptError> {
        let series = self
            .extra_series
            .get(alias)
            .ok_or_else(|| ScriptError::InvalidInput {
                name: alias.to_owned(),
                reason:
                    "is not a declared request; declare the requested series alias in the script"
                        .to_owned(),
            })?;
        let bar = self.bar();
        let end = bar.end_ms.unwrap_or(bar.time_ms);
        let mut index = self.closed_cursors.get(alias).copied().unwrap_or(-1);
        while index + 1 < series.len() as i64 {
            let next = &series[(index + 1) as usize];
            if next.end_ms.unwrap_or(next.time_ms) > end {
                break;
            }
            index += 1;
        }
        self.closed_cursors.insert(alias.to_owned(), index);
        Ok(if index >= 0 {
            Some(series[index as usize].clone())
        } else {
            None
        })
    }

    /// Returns the bar of declared series `alias` that starts at the
    /// current chart bar, or `None` when that series has no bar starting
    /// then.
    ///
    /// This is the secondary-series read of the built-in indicators'
    /// alignment contract: a cross-symbol study such as `correlation` pairs
    /// each chart bar with the second symbol's bar of the same start
    /// through `joseph_indicators::Study::update_with`, and nothing is
    /// carried forward, so a gap in the second symbol stays a missing
    /// value. A bar of the series that starts between two chart bars never
    /// pairs. Declare the request on the chart's resolution with
    /// [`crate::Request::symbol`] so the starts line up; the host fetches
    /// that symbol's closed bars into the series.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `alias` is not one the
    /// script declared.
    pub fn secondary_bar(&self, alias: &str) -> Result<Option<Bar>, ScriptError> {
        let series = self
            .extra_series
            .get(alias)
            .ok_or_else(|| ScriptError::InvalidInput {
                name: alias.to_owned(),
                reason:
                    "is not a declared request; declare the requested series alias in the script"
                        .to_owned(),
            })?;
        let start = self.bar().time_ms;
        Ok(series
            .binary_search_by_key(&start, |bar| bar.time_ms)
            .ok()
            .map(|index| series[index].clone()))
    }

    /// Returns the `[start, next start]` bounds, in UTC milliseconds, of
    /// the calendar period `tf` containing the current bar, on the
    /// instrument's session calendar. Mirrors Python's `ctx.period(tf)`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidInput`] when `tf` is not one the
    /// script declared, or the host computed no bounds for it.
    pub fn period(&self, tf: &str) -> Result<(i64, i64), ScriptError> {
        let bounds = self
            .periods
            .get(tf)
            .ok_or_else(|| ScriptError::InvalidInput {
                name: tf.to_owned(),
                reason: "is not a declared period; declare it in the script".to_owned(),
            })?;
        let index = self
            .visible
            .checked_sub(1)
            .ok_or_else(|| ScriptError::InvalidJob("no bar is visible".to_owned()))?;
        bounds
            .get(index)
            .copied()
            .ok_or_else(|| ScriptError::InvalidInput {
                name: tf.to_owned(),
                reason: "the host computed no bounds for this period".to_owned(),
            })
    }

    /// Returns the filter's market snapshot; empty for other roles.
    pub fn snapshot(&self) -> &Map<String, Value> {
        &self.snapshot
    }

    /// Returns snapshot field `key` as a number, reading decimal strings;
    /// `None` when absent, null or not numeric.
    pub fn snapshot_number(&self, key: &str) -> Option<f64> {
        match self.snapshot.get(key)? {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
        .filter(|value: &f64| value.is_finite())
    }

    /// Returns the resolved inputs of the run.
    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    /// Returns price `source` over the visible history, oldest first.
    pub fn series(&self, source: PriceSource) -> Vec<f64> {
        self.history().iter().map(|bar| bar.price(source)).collect()
    }

    /// Returns the simple average of `source` over the last `length` bars,
    /// or `None` while fewer bars are visible; `length` must be 1 through
    /// [`MAX_SMA_LENGTH`].
    pub fn sma(&self, source: PriceSource, length: usize) -> Result<Option<f64>, ScriptError> {
        if !(1..=MAX_SMA_LENGTH).contains(&length) {
            return Err(ScriptError::InvalidOutput(format!(
                "sma length must be between 1 and {MAX_SMA_LENGTH}"
            )));
        }
        let history = self.history();
        if history.len() < length {
            return Ok(None);
        }
        let sum: f64 = history[history.len() - length..]
            .iter()
            .map(|bar| bar.price(source))
            .sum();
        Ok(Some(sum / length as f64))
    }

    /// Plots `value` on the current bar in series `name` with default
    /// options; `None` and `NaN` leave a gap.
    pub fn plot(&mut self, name: &str, value: impl Into<Option<f64>>) -> Result<(), ScriptError> {
        self.plot_with(name, value, &Plot::default())
    }

    /// Plots `value` on the current bar in series `name` drawn with
    /// `options`; `None` and `NaN` leave a gap and a repeated call on the
    /// same bar replaces the point.
    pub fn plot_with(
        &mut self,
        name: &str,
        value: impl Into<Option<f64>>,
        options: &Plot,
    ) -> Result<(), ScriptError> {
        let invalid = |reason: &str| Err(ScriptError::InvalidOutput(reason.to_owned()));
        let index = self.plots.iter().position(|plot| plot.name == name);
        if name.is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || (index.is_none() && self.plots.len() >= MAX_PLOTS)
        {
            return invalid("plots need a name of 1 to 64 characters and at most 64 series");
        }
        let value = value.into().filter(|value| !value.is_nan());
        if value.is_some_and(|value| !value.is_finite() || value.abs() > MAX_PLOT_VALUE) {
            return invalid("plot values must be finite and bounded");
        }
        if !is_hex_color(&options.color)
            || !(1..=5).contains(&options.width)
            || !(-500..=500).contains(&options.offset)
        {
            return invalid("invalid plot color, width or offset");
        }
        self.plot_styles.insert(
            name.to_owned(),
            PlotStyling {
                color: options.color.clone(),
                style: options.style,
                width: options.width,
                offset: options.offset,
                display: (options.display != PlotDisplay::All).then_some(options.display),
            },
        );
        let point = PlotPoint {
            time_ms: self.bar().time_ms,
            value,
            color: options.color.clone(),
        };
        let index = index.unwrap_or_else(|| {
            self.plots.push(PlotSeries {
                name: name.to_owned(),
                points: Vec::new(),
            });
            self.plots.len() - 1
        });
        let points = &mut self.plots[index].points;
        match points.last_mut() {
            Some(last) if last.time_ms == point.time_ms => *last = point,
            _ => points.push(point),
        }
        Ok(())
    }

    /// Records alert `message` under condition `name` with `severity` on the
    /// current bar. Provisional bars are ignored; a repeated condition on
    /// the same bar replaces the earlier event; beyond [`ALERT_LIMIT`]
    /// events the oldest are dropped. Filters cannot alert.
    pub fn alert(
        &mut self,
        message: &str,
        name: &str,
        severity: Severity,
    ) -> Result<(), ScriptError> {
        if self.role == Role::Filter {
            return Err(ScriptError::RoleViolation {
                role: self.role,
                action: "publish alerts",
            });
        }
        let message_chars = message.chars().count();
        let name_chars = name.chars().count();
        if !(1..=MAX_ALERT_MESSAGE_CHARS).contains(&message_chars)
            || !(1..=MAX_NAME_CHARS).contains(&name_chars)
        {
            return Err(ScriptError::InvalidOutput(
                "alerts need a message of 1 to 500 and a name of 1 to 64 characters".to_owned(),
            ));
        }
        let bar = self.bar();
        if !bar.is_final {
            return Ok(());
        }
        let event = AlertEvent {
            name: name.to_owned(),
            message: message.to_owned(),
            time_ms: bar.time_ms,
            severity,
        };
        match self.alerts.last_mut() {
            Some(last) if last.name == event.name && last.time_ms == event.time_ms => *last = event,
            _ => {
                self.alerts.push(event);
                if self.alerts.len() > ALERT_LIMIT {
                    self.alerts.remove(0);
                }
            }
        }
        Ok(())
    }

    /// Records alert `message` under condition `title` with `severity` when
    /// `condition` holds, like [`Context::alert`].
    pub fn alert_condition(
        &mut self,
        condition: bool,
        title: &str,
        message: &str,
        severity: Severity,
    ) -> Result<(), ScriptError> {
        if condition {
            self.alert(message, title, severity)
        } else {
            Ok(())
        }
    }

    /// Creates or replaces a bounded declarative visual object of category
    /// `kind` with JSON `data`, mirroring Python's `ctx.visual`. An omitted
    /// or empty `id` allocates `{kind}-{n}`, where `n` counts every object
    /// kept so far. Per-bar categories (`bgcolor`, `barcolor`, `shape`,
    /// `candle`, `bar`) live in a separately bounded store.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an unknown category, an
    /// oversized id or object, or a full visual store.
    pub fn visual(
        &mut self,
        kind: &str,
        id: Option<&str>,
        data: Value,
    ) -> Result<String, ScriptError> {
        if !matches!(
            kind,
            "line"
                | "polyline"
                | "box"
                | "label"
                | "table"
                | "fill"
                | "hline"
                | "linefill"
                | "barcolor"
                | "bgcolor"
                | "shape"
                | "candle"
                | "bar"
        ) {
            return Err(ScriptError::InvalidOutput(
                "unknown visual category".to_owned(),
            ));
        }
        let generated = format!("{kind}-{}", self.visuals.len() + self.bar_visuals.len());
        let visual_id = id
            .filter(|id| !id.is_empty())
            .unwrap_or(&generated)
            .to_owned();
        let json = match serde_json::to_string(&data) {
            Ok(json) => json,
            Err(_) => {
                return Err(ScriptError::InvalidOutput(
                    "visual data must be finite JSON".to_owned(),
                ));
            }
        };
        if visual_id.chars().count() > MAX_VISUAL_ID_CHARS || json.len() > MAX_VISUAL_DATA_BYTES {
            return Err(ScriptError::InvalidOutput(
                "visual id or object size limit exceeded".to_owned(),
            ));
        }
        let object = Visual {
            id: visual_id.clone(),
            kind: kind.to_owned(),
            data,
        };
        if matches!(kind, "bgcolor" | "barcolor" | "shape" | "candle" | "bar") {
            store_visual(
                &mut self.bar_visuals,
                &mut self.bar_visual_ids,
                object,
                MAX_BAR_VISUALS,
            )?;
        } else {
            store_visual(&mut self.visuals, &mut self.visual_ids, object, MAX_VISUALS)?;
        }
        Ok(visual_id)
    }

    /// Removes the visual object `id`, wherever it lives; absent ids are
    /// ignored. Mirrors Python's `ctx.delete`.
    pub fn delete(&mut self, id: &str) {
        for (target, ids) in [
            (&mut self.visuals, &mut self.visual_ids),
            (&mut self.bar_visuals, &mut self.bar_visual_ids),
        ] {
            if let Some(index) = ids.remove(id) {
                target.remove(index);
                ids.clear();
                for (position, visual) in target.iter().enumerate() {
                    ids.insert(visual.id.clone(), position);
                }
            }
        }
    }

    /// Draws or updates a script-owned segment, ray or extended line
    /// between two UTC millisecond and price anchors; mirrors Python's
    /// `ctx.line`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn line(
        &mut self,
        from_ms: i64,
        from_price: f64,
        to_ms: i64,
        to_price: f64,
        options: &LineOptions,
    ) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        let id = options.id.clone();
        self.visual(
            "line",
            id.as_deref(),
            json!({
                "from_ms": from_ms,
                "from_price": from_price,
                "to_ms": to_ms,
                "to_price": to_price,
                "color": options.color,
                "width": options.width,
                "style": options.style.name(),
                "extend": options.extend.name(),
            }),
        )
    }

    /// Draws connected time and price anchors, optionally closing and
    /// filling them; mirrors Python's `ctx.polyline`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for fewer than two or more
    /// than sixty-four anchors, an invalid color or a visual-store limit.
    pub fn polyline(
        &mut self,
        points: &[(i64, f64)],
        options: &PolylineOptions,
    ) -> Result<String, ScriptError> {
        if !(2..=64).contains(&points.len()) {
            return Err(ScriptError::InvalidOutput(
                "polylines need two through sixty-four anchors".to_owned(),
            ));
        }
        check_colors(
            std::iter::once(options.color.as_str()).chain(options.fill.iter().map(String::as_str)),
        )?;
        let id = options.id.clone();
        self.visual(
            "polyline",
            id.as_deref(),
            json!({
                "points": points
                    .iter()
                    .map(|(ms, price)| json!([ms, price]))
                    .collect::<Vec<_>>(),
                "color": options.color,
                "closed": options.closed,
                "fill": options.fill,
            }),
        )
    }

    /// Draws or updates a rectangular price and time zone; mirrors Python's
    /// `ctx.box` (`box` is a Rust keyword, so the method is `r#box`).
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or
    /// opacity or a visual-store limit.
    pub fn r#box(
        &mut self,
        from_ms: i64,
        to_ms: i64,
        lower: f64,
        upper: f64,
        options: &BoxOptions,
    ) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        check_opacity(options.opacity)?;
        let id = options.id.clone();
        self.visual(
            "box",
            id.as_deref(),
            json!({
                "from_ms": from_ms,
                "to_ms": to_ms,
                "lower": lower,
                "upper": upper,
                "color": options.color,
                "opacity": options.opacity,
                "text": truncate_text(&options.text, MAX_VISUAL_TEXT_CHARS),
            }),
        )
    }

    /// Places a plain-text annotation at the given anchor, defaulting to
    /// the current bar's close; mirrors Python's `ctx.label`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn label(&mut self, text: &str, options: &LabelOptions) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        let bar = self.bar();
        let id = options.id.clone();
        self.visual(
            "label",
            id.as_deref(),
            json!({
                "text": truncate_text(text, MAX_VISUAL_TEXT_CHARS),
                "time_ms": options.time_ms.unwrap_or(bar.time_ms),
                "price": options.price.unwrap_or(bar.close),
                "color": options.color,
                "position": options.position.name(),
            }),
        )
    }

    /// Displays a fixed-position table of plain-text cells; mirrors Python's
    /// `ctx.table`. The `name` is the table's stable id.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for more than
    /// [`TABLE_MAX_ROWS`] rows or [`TABLE_MAX_COLUMNS`] columns, an invalid
    /// color or a visual-store limit.
    pub fn table(
        &mut self,
        name: &str,
        rows: &[Vec<String>],
        options: &TableOptions,
    ) -> Result<String, ScriptError> {
        if rows.len() > TABLE_MAX_ROWS || rows.iter().any(|row| row.len() > TABLE_MAX_COLUMNS) {
            return Err(ScriptError::InvalidOutput(format!(
                "tables support {TABLE_MAX_ROWS} rows and {TABLE_MAX_COLUMNS} columns"
            )));
        }
        check_colors([options.color.as_str(), options.background.as_str()])?;
        self.visual(
            "table",
            Some(name),
            json!({
                "rows": rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|cell| {
                                Value::String(truncate_text(cell, MAX_TABLE_CELL_CHARS))
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>(),
                "position": options.position.name(),
                "color": options.color,
                "background": options.background,
            }),
        )
    }

    /// Draws or updates a named horizontal level; mirrors Python's
    /// `ctx.hline`. The `name` is the level's stable id and display label.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn hline(
        &mut self,
        name: &str,
        price: f64,
        options: &HlineOptions,
    ) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        self.visual(
            "hline",
            Some(name),
            json!({
                "price": price,
                "color": options.color,
                "style": options.style.name(),
                "text": name,
            }),
        )
    }

    /// Shades the area between two named plots or horizontal levels;
    /// mirrors Python's `ctx.fill`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or
    /// opacity or a visual-store limit.
    pub fn fill(
        &mut self,
        first: &str,
        second: &str,
        options: &FillOptions,
    ) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        check_opacity(options.opacity)?;
        let id = options
            .id
            .clone()
            .unwrap_or_else(|| format!("fill:{first}:{second}"));
        self.visual(
            "fill",
            Some(&id),
            json!({
                "first": first,
                "second": second,
                "color": options.color,
                "opacity": options.opacity,
            }),
        )
    }

    /// Fills the overlapping interval between two existing line objects;
    /// mirrors Python's `ctx.linefill`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] when either reference is
    /// absent or not a line object, for an invalid color or opacity, or on
    /// a visual-store limit.
    pub fn linefill(
        &mut self,
        first: &str,
        second: &str,
        options: &LinefillOptions,
    ) -> Result<String, ScriptError> {
        let lines = self
            .visuals
            .iter()
            .filter(|visual| visual.kind == "line")
            .map(|visual| visual.id.clone())
            .collect::<Vec<_>>();
        if !lines.iter().any(|id| id == first) || !lines.iter().any(|id| id == second) {
            return Err(ScriptError::InvalidOutput(
                "linefill requires two existing line objects".to_owned(),
            ));
        }
        check_colors([options.color.as_str()])?;
        check_opacity(options.opacity)?;
        self.visual(
            "linefill",
            Some(&format!("linefill:{first}:{second}")),
            json!({
                "first": first,
                "second": second,
                "color": options.color,
                "opacity": options.opacity,
            }),
        )
    }

    /// Colors the current bar's chart background; mirrors Python's
    /// `ctx.bgcolor`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or
    /// opacity or a visual-store limit.
    pub fn bgcolor(&mut self, color: &str, opacity: f64) -> Result<String, ScriptError> {
        check_colors([color])?;
        check_opacity(opacity)?;
        let bar = self.bar();
        self.visual(
            "bgcolor",
            Some(&format!("bg:{}", bar.time_ms)),
            json!({
                "time_ms": bar.time_ms,
                "color": color,
                "opacity": opacity,
            }),
        )
    }

    /// Overrides the current source candle's display color; mirrors
    /// Python's `ctx.barcolor`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn barcolor(&mut self, color: &str) -> Result<String, ScriptError> {
        check_colors([color])?;
        let bar = self.bar();
        self.visual(
            "barcolor",
            Some(&format!("bar:{}", bar.time_ms)),
            json!({
                "time_ms": bar.time_ms,
                "color": color,
                "open": bar.open,
                "high": bar.high,
                "low": bar.low,
                "close": bar.close,
            }),
        )
    }

    /// Marks the current candle with a shape, character or caption; mirrors
    /// Python's `ctx.plotshape`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn plotshape(&mut self, options: &ShapeOptions) -> Result<String, ScriptError> {
        check_colors([options.color.as_str()])?;
        let bar = self.bar();
        let id = options.id.clone();
        self.visual(
            "shape",
            id.as_deref(),
            json!({
                "shape": options.shape.name(),
                "text": truncate_text(&options.text, MAX_SHAPE_TEXT_CHARS),
                "position": options.position.name(),
                "color": options.color,
                "time_ms": bar.time_ms,
                "price": bar.close,
                "high": bar.high,
                "low": bar.low,
            }),
        )
    }

    /// Places a plain-text character on the current bar; mirrors Python's
    /// `ctx.plotchar`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn plotchar(
        &mut self,
        character: &str,
        options: &PlotcharOptions,
    ) -> Result<String, ScriptError> {
        self.plotshape(&ShapeOptions {
            shape: VisualShape::Character,
            text: character.to_owned(),
            position: options.position,
            color: options.color.clone(),
            id: None,
        })
    }

    /// Marks positive values upward and negative values downward; mirrors
    /// Python's `ctx.plotarrow`. A zero value draws no marker.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid color or a
    /// visual-store limit.
    pub fn plotarrow(
        &mut self,
        value: f64,
        options: &PlotarrowOptions,
    ) -> Result<Option<String>, ScriptError> {
        if value == 0.0 {
            return Ok(None);
        }
        let upward = value > 0.0;
        Ok(Some(self.plotshape(&ShapeOptions {
            shape: if upward {
                VisualShape::ArrowUp
            } else {
                VisualShape::ArrowDown
            },
            position: if upward {
                MarkerPosition::Below
            } else {
                MarkerPosition::Above
            },
            color: options.color.clone(),
            ..ShapeOptions::default()
        })?))
    }

    /// Plots synthetic candles or OHLC bars while retaining source
    /// provenance; mirrors Python's `ctx.plotcandle`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid name, OHLC
    /// values or color, or a visual-store limit.
    pub fn plotcandle(
        &mut self,
        name: &str,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        options: &CandleOptions,
    ) -> Result<String, ScriptError> {
        let values = [open, high, low, close];
        if !(1..=MAX_NAME_CHARS).contains(&name.chars().count())
            || values
                .iter()
                .any(|value| !value.is_finite() || value.abs() > MAX_PLOT_VALUE)
            || high < values.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            || low > values.iter().copied().fold(f64::INFINITY, f64::min)
        {
            return Err(ScriptError::InvalidOutput(
                "custom OHLC values must be finite and consistent".to_owned(),
            ));
        }
        check_colors([options.color.as_str()])?;
        let bar = self.bar();
        self.visual(
            if options.bars { "bar" } else { "candle" },
            Some(&format!("{name}:{}", bar.time_ms)),
            json!({
                "time_ms": bar.time_ms,
                "name": name,
                "open": open,
                "high": high,
                "low": low,
                "close": close,
                "color": options.color,
            }),
        )
    }

    /// Plots a named OHLC bar instead of a filled candle body; mirrors
    /// Python's `ctx.plotbar`.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::InvalidOutput`] for an invalid name, OHLC
    /// values or color, or a visual-store limit.
    pub fn plotbar(
        &mut self,
        name: &str,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        options: &CandleOptions,
    ) -> Result<String, ScriptError> {
        self.plotcandle(
            name,
            open,
            high,
            low,
            close,
            &CandleOptions {
                color: options.color.clone(),
                bars: true,
            },
        )
    }

    /// Returns the run's outputs, with `matched` and `unavailable` for a
    /// filter decision.
    pub(crate) fn finish(self, matched: Option<bool>, unavailable: Option<String>) -> RunResult {
        RunResult {
            plots: self.plots,
            plot_styles: self.plot_styles,
            alerts: self.alerts,
            visuals: self.visuals,
            bar_visuals: self.bar_visuals,
            matched,
            unavailable,
            ..RunResult::default()
        }
    }
}

/// Direction of a strategy entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    /// Hold a long position.
    Long,
    /// Hold a short position.
    Short,
}

/// A strategy entry intent with optional protective levels.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Direction.
    pub side: Side,
    /// Positive base-asset quantity, at most one billion.
    pub quantity: f64,
    /// Protective stop: below the close for a long, above it for a short.
    pub stop: Option<f64>,
    /// Profit target: above the close for a long, below it for a short.
    pub target: Option<f64>,
    /// Plain-text reason, at most 120 characters.
    pub comment: String,
}

impl Entry {
    /// Returns a long entry of `quantity` without levels.
    pub fn long(quantity: f64) -> Self {
        Self::new(Side::Long, quantity)
    }

    /// Returns a short entry of `quantity` without levels.
    pub fn short(quantity: f64) -> Self {
        Self::new(Side::Short, quantity)
    }

    /// Returns an entry to `side` of `quantity` without levels.
    pub fn new(side: Side, quantity: f64) -> Self {
        Self {
            side,
            quantity,
            stop: None,
            target: None,
            comment: String::new(),
        }
    }

    /// Returns this entry with protective `stop`.
    pub fn stop(mut self, stop: f64) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Returns this entry with profit `target`.
    pub fn target(mut self, target: f64) -> Self {
        self.target = Some(target);
        self
    }

    /// Returns this entry with the reason `comment`.
    pub fn comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = comment.into();
        self
    }
}

/// A [`Context`] with the broker emulator and the order API.
///
/// The strategy runs on `joseph-backtest`'s broker, the TradingView-style
/// emulator Pine strategies run on: [`StrategyContext::strategy`] places
/// the same orders as Pine's `strategy.*` calls and
/// [`StrategyContext::broker`] reads the broker. The original
/// [`StrategyContext::entry`] and [`StrategyContext::close`] still work and
/// map onto it. Orders fill on later bars; live activations forward the
/// market orders left waiting after the last bar to the execution engine,
/// which applies the risk gateway. Scripts never place broker orders.
#[derive(Debug)]
pub struct StrategyContext {
    /// The shared context.
    context: Context,
    /// The broker session and the record the host verifies.
    session: ScriptSession,
    /// The order-fill alert tracker of the run.
    alerts: FillAlerts,
    /// Whether each bar opens a trading session.
    sessions: Vec<bool>,
    /// Protective stop and target of the latest original-API entry, by
    /// side (long, short).
    levels: [(Option<f64>, Option<f64>); 2],
    /// Protective stop and target of the open position.
    position_levels: (Option<f64>, Option<f64>),
}

/// Returns the index of `levels` for an entry id, `long` 0 and `short` 1.
fn side_slot(id: &str) -> Option<usize> {
    match id {
        "long" => Some(0),
        "short" => Some(1),
        _ => None,
    }
}

/// Returns a refused order as a script error.
fn refused(error: joseph_backtest::ScriptError) -> ScriptError {
    ScriptError::InvalidOutput(error.to_string())
}

impl StrategyContext {
    /// Wraps `context` for a strategy that declared `declared` properties;
    /// the job's settings and the declared properties give the broker's.
    pub(crate) fn new(context: Context, declared: Map<String, Value>) -> Result<Self, ScriptError> {
        let first_open = context.bars.first().map_or(f64::NAN, |bar| bar.open);
        let props = script_props(&declared, &context.settings, first_open).map_err(|error| {
            ScriptError::InvalidInput {
                name: "strategy_properties".to_owned(),
                reason: error.to_string(),
            }
        })?;
        let times: Vec<i64> = context.bars.iter().map(|bar| bar.time_ms).collect();
        let sessions = match context.settings.timezone.as_deref() {
            Some(zone) => new_sessions_in(&times, &context.timeframe, zone),
            None => new_sessions(&times, &context.timeframe),
        };
        Ok(Self {
            context,
            session: ScriptSession::new(props, declared),
            alerts: FillAlerts::new(None, ""),
            sessions,
            levels: [(None, None); 2],
            position_levels: (None, None),
        })
    }

    /// Makes the next bar visible and fills what was ordered before it;
    /// returns false when every bar is already visible.
    pub(crate) fn advance(&mut self) -> bool {
        if !self.context.advance() {
            return false;
        }
        let index = self.context.visible - 1;
        let bar = &self.context.bars[index];
        let intrabar: Vec<joseph_backtest::Bar> = self
            .context
            .intrabars
            .get(index)
            .map(|bars| {
                bars.iter()
                    .map(|bar| {
                        joseph_backtest::Bar::new(
                            bar.time_ms,
                            bar.open,
                            bar.high,
                            bar.low,
                            bar.close,
                            bar.volume,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let input = BarInput {
            intrabar,
            new_session: self.sessions.get(index).copied().unwrap_or(false),
            // The account currency's rate in effect at the bar's open,
            // from the run's rate feed; 1 when the run has none (the
            // strategy runs in the symbol's own currency).
            fx_rate: self
                .context
                .settings
                .currency_rates
                .as_deref()
                .and_then(|rates| fx_rate_at(rates, bar.time_ms))
                .unwrap_or(1.0),
            ..BarInput::from(joseph_backtest::Bar::new(
                bar.time_ms,
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.volume,
            ))
        };
        let before = self.session.session.broker().position_size();
        let fills = self.session.session.broker().fills.len();
        self.session.session.begin_bar(index, &input);
        self.track_levels(before, fills);
        self.raise_order_fill_alerts();
        true
    }

    /// Updates the position's protective levels after the fills from
    /// index `fills` on, with the position `before` them.
    fn track_levels(&mut self, before: f64, fills: usize) {
        let broker = self.session.session.broker();
        let now = broker.position_size();
        if now == 0.0 {
            self.position_levels = (None, None);
            return;
        }
        if before.signum() == now.signum() && before != 0.0 {
            return;
        }
        let side = if now > 0.0 { "long" } else { "short" };
        let opened = broker.fills[fills..]
            .iter()
            .any(|fill| !fill.exit && fill.id == side);
        self.position_levels = match side_slot(side) {
            Some(slot) if opened => self.levels[slot],
            _ => (None, None),
        };
    }

    /// Starts the next calculation on this bar; returns false once the bar
    /// has closed.
    pub(crate) fn next_stage(&mut self) -> bool {
        let stage = self.session.session.next_stage();
        self.raise_order_fill_alerts();
        stage.is_some()
    }

    /// Sets the alert-message template the strategy's order fills raise
    /// (`None` uses TradingView's default) and the ticker `{{ticker}}`
    /// resolves to.
    pub(crate) fn configure_order_alerts(&mut self, template: Option<&str>, ticker: &str) {
        self.alerts.configure(template, ticker);
    }

    /// Appends the order-fill alerts of the fills made since the last
    /// check, one per order, as TradingView does.
    ///
    /// A reversal raises one alert for both of its legs; an order with
    /// `disable_alert` raises none; the alerts render the run's
    /// `ALERT_MESSAGE` template.
    fn raise_order_fill_alerts(&mut self) {
        if !self.context.bar().is_final {
            return;
        }
        let broker = self.session.session.broker();
        for fill in self.alerts.fill_alerts(broker) {
            let event = AlertEvent {
                name: ORDER_FILL_ALERT.to_owned(),
                // TradingView clips the message to five hundred
                // characters and falls back to the alert's name when
                // empty.
                message: if fill.message.is_empty() {
                    ORDER_FILL_ALERT.to_owned()
                } else {
                    fill.message.chars().take(MAX_ALERT_MESSAGE_CHARS).collect()
                },
                time_ms: fill.time_ms,
                severity: Severity::Info,
            };
            // Keep the first event per name and time, as the Pine host's
            // result mapping does.
            if self
                .context
                .alerts
                .iter()
                .any(|seen| seen.name == event.name && seen.time_ms == event.time_ms)
            {
                continue;
            }
            self.context.alerts.push(event);
            // Keep the newest events: alert jobs and previews act on
            // the latest bars, so a long history must not fail the run.
            if self.context.alerts.len() > ALERT_LIMIT {
                self.context.alerts.remove(0);
            }
        }
    }

    /// Returns the run's outputs with the record the host verifies.
    pub(crate) fn finish(self) -> RunResult {
        let (_, record) = self.session.finish();
        let mut result = self.context.finish(None, None);
        result.backtest = Some(record);
        result
    }

    /// Returns the broker as it stands: position, open and closed trades,
    /// waiting orders, fills, equity and the strategy's properties.
    pub fn broker(&self) -> &Broker {
        self.session.session.broker()
    }

    /// Returns the order API, the counterpart of Pine's `strategy.*` calls
    /// and Python's `ctx.strategy`.
    pub fn strategy(&mut self) -> Orders<'_> {
        Orders {
            session: &mut self.session,
            alerts: &mut self.alerts,
        }
    }

    /// Returns the signed position.
    pub fn position_size(&self) -> f64 {
        self.broker().position_size()
    }

    /// Returns the protective stop the original [`StrategyContext::entry_with`]
    /// gave the open position, if any.
    pub fn position_stop(&self) -> Option<f64> {
        self.position_levels.0
    }

    /// Returns the profit target the original
    /// [`StrategyContext::entry_with`] gave the open position, if any.
    pub fn position_target(&self) -> Option<f64> {
        self.position_levels.1
    }

    /// Returns the equity minus the position's value at the current close.
    pub fn cash(&self) -> f64 {
        let close = self.context.last_bar().map_or(0.0, |bar| bar.close);
        self.equity() - self.position_size() * close
    }

    /// Returns the equity marked at the current close: initial capital
    /// plus closed and open profit.
    pub fn equity(&self) -> f64 {
        let close = self.context.last_bar().map_or(0.0, |bar| bar.close);
        self.broker().equity_at(close)
    }

    /// Enters `side` with `quantity` at the next bar's open.
    pub fn entry(&mut self, side: Side, quantity: f64) -> Result<(), ScriptError> {
        self.entry_with(Entry::new(side, quantity))
    }

    /// Enters with `entry` at the next bar's open. It is a market
    /// `strategy.entry` named after its side (`long` or `short`), so it
    /// reverses an opposite position; it replaces this bar's earlier
    /// original-API call. Its stop and target must lie on the protective
    /// side of the close; they are not orders but travel with live entry
    /// signals and come back through [`StrategyContext::position_stop`] and
    /// [`StrategyContext::position_target`].
    pub fn entry_with(&mut self, entry: Entry) -> Result<(), ScriptError> {
        if !entry.quantity.is_finite() || entry.quantity <= 0.0 || entry.quantity > 1e9 {
            return Err(ScriptError::InvalidOutput(
                "quantity must be finite and positive".to_owned(),
            ));
        }
        let close = self.context.bar().close;
        let direction = match entry.side {
            Side::Long => 1.0,
            Side::Short => -1.0,
        };
        for (name, level, toward) in [
            ("stop", entry.stop, -direction),
            ("target", entry.target, direction),
        ] {
            let Some(level) = level else { continue };
            if !level.is_finite() || level <= 0.0 {
                return Err(ScriptError::InvalidOutput(format!(
                    "{name} must be a finite positive price"
                )));
            }
            if (level - close) * toward <= 0.0 {
                return Err(ScriptError::InvalidOutput(format!(
                    "{name} is on the wrong side of the close for this entry"
                )));
            }
        }
        let (direction, id) = match entry.side {
            Side::Long => (Direction::Long, "long"),
            Side::Short => (Direction::Short, "short"),
        };
        self.target(Some(direction), entry.quantity, &entry.comment)?;
        self.session.protect(id, entry.stop, entry.target);
        if let Some(slot) = side_slot(id) {
            self.levels[slot] = (entry.stop, entry.target);
        }
        Ok(())
    }

    /// Closes the whole position at the next bar's open with the reason
    /// `comment` (a `strategy.close_all`), replacing this bar's earlier
    /// original-API call.
    pub fn close(&mut self, comment: &str) -> Result<(), ScriptError> {
        self.target(None, 0.0, comment)?;
        self.session.protect("", None, None);
        Ok(())
    }

    /// Withdraws the original-API entries still waiting (`long` and
    /// `short`); returns whether there was one. A close can't be withdrawn.
    pub fn cancel(&mut self) -> bool {
        let waiting: Vec<String> = self
            .broker()
            .pending
            .iter()
            .filter(|order| order.kind == OrderKind::Entry && side_slot(&order.id).is_some())
            .map(|order| order.id.clone())
            .collect();
        for id in &waiting {
            if self
                .session
                .send(Command::Cancel { id: id.clone() })
                .is_err()
            {
                return false;
            }
        }
        if !waiting.is_empty() {
            self.session.protect("", None, None);
        }
        !waiting.is_empty()
    }

    /// Sends the commands of an original-API entry (`Some` side) or close.
    fn target(
        &mut self,
        direction: Option<Direction>,
        quantity: f64,
        comment: &str,
    ) -> Result<(), ScriptError> {
        if comment.chars().count() > MAX_COMMENT_CHARS {
            return Err(ScriptError::InvalidOutput(
                "order comments are limited to 120 characters".to_owned(),
            ));
        }
        let commands = target_commands(self.broker(), direction, quantity, comment);
        for command in &commands {
            check_command(command).map_err(refused)?;
        }
        for command in commands {
            self.session.send(command).map_err(refused)?;
        }
        Ok(())
    }
}

/// The order API of a running strategy, from [`StrategyContext::strategy`].
///
/// Each call is one of Pine's `strategy.*` calls, with the same names and
/// rules (see `crates/backtest/README.md`, "Fill rules"); Python strategies
/// have the same calls on `ctx.strategy`. A call whose arguments break the
/// SDK's bounds (an empty or overlong id, a quantity or price that is not
/// above zero, a percentage above 100) returns an error instead of placing
/// nothing.
#[derive(Debug)]
pub struct Orders<'a> {
    /// The strategy's session.
    session: &'a mut ScriptSession,
    /// The run's order-fill alert tracker.
    alerts: &'a mut FillAlerts,
}

impl Orders<'_> {
    /// Sends any `command`, recording what it says about the alerts its
    /// fills raise. A command whose `when` argument is false never
    /// reaches the broker; the named calls skip it themselves, as
    /// TradingView does.
    pub fn send(&mut self, command: Command) -> Result<(), ScriptError> {
        if let Some(alerts) = order_alerts_of(&command) {
            self.alerts.note(alerts);
        }
        self.session.send(command).map_err(refused)
    }

    /// `strategy.entry`: enters, reversing an opposite position; market
    /// without `limit` or `stop`, otherwise limit, stop or stop-limit.
    /// A `when` of false places nothing.
    pub fn entry(&mut self, args: EntryArgs) -> Result<(), ScriptError> {
        if args.when == Some(false) {
            return Ok(());
        }
        self.send(Command::Entry(args))
    }

    /// `strategy.order`: buys or sells, netting against the position. A
    /// `when` of false places nothing.
    pub fn order(&mut self, args: EntryArgs) -> Result<(), ScriptError> {
        if args.when == Some(false) {
            return Ok(());
        }
        self.send(Command::Order(args))
    }

    /// `strategy.exit`: a bracket with a target, a stop and a trailing
    /// stop on open entries. A `when` of false places nothing.
    pub fn exit(&mut self, args: ExitArgs) -> Result<(), ScriptError> {
        if args.when == Some(false) {
            return Ok(());
        }
        self.send(Command::Exit(args))
    }

    /// `strategy.close`: closes the entry `args.id` at market. A `when`
    /// of false places nothing.
    pub fn close(&mut self, args: CloseArgs) -> Result<(), ScriptError> {
        if args.when == Some(false) {
            return Ok(());
        }
        self.send(Command::Close(args))
    }

    /// `strategy.close_all`: closes the whole position at market. A
    /// `when` of false places nothing.
    pub fn close_all(&mut self, args: CloseAllArgs) -> Result<(), ScriptError> {
        if args.when == Some(false) {
            return Ok(());
        }
        self.send(Command::CloseAll(args))
    }

    /// `strategy.cancel`: cancels the waiting entries, orders and exits
    /// called `id`.
    pub fn cancel(&mut self, id: &str) -> Result<(), ScriptError> {
        self.send(Command::Cancel { id: id.to_owned() })
    }

    /// `strategy.cancel_all`: cancels every waiting entry, order and exit.
    pub fn cancel_all(&mut self) -> Result<(), ScriptError> {
        self.send(Command::CancelAll)
    }

    /// `strategy.risk.*`: sets one risk rule.
    pub fn risk(&mut self, rule: RiskRule) -> Result<(), ScriptError> {
        self.send(Command::Risk(rule))
    }

    /// Returns the broker the orders fill against.
    fn broker(&self) -> &Broker {
        self.session.session.broker()
    }

    /// `strategy.account_currency`: the run's account currency, or the
    /// empty string when the run declares none and carries no instrument
    /// quote.
    pub fn account_currency(&self) -> String {
        self.broker().props.currency.clone().unwrap_or_default()
    }

    /// `strategy.position_entry_name`: the id of the entry that opened the
    /// position, or the empty string when flat.
    pub fn position_entry_name(&self) -> String {
        self.broker().position_entry_name().to_owned()
    }

    /// `strategy.default_entry_qty`: the default entry size if an order
    /// filled at `price`.
    ///
    /// Args:
    ///     price: Fill price.
    ///
    /// Returns:
    ///     Contracts from the run's default quantity settings.
    pub fn default_entry_qty(&self, price: f64) -> f64 {
        self.broker().default_qty(price)
    }

    /// `strategy.convert_to_account`: `value` from the symbol's currency
    /// to the account's.
    pub fn convert_to_account(&self, value: f64) -> f64 {
        self.broker().convert_to_account(value)
    }

    /// `strategy.convert_to_symbol`: `value` from the account's currency
    /// to the symbol's.
    pub fn convert_to_symbol(&self, value: f64) -> f64 {
        self.broker().convert_to_symbol(value)
    }

    /// `strategy.avg_trade`: the mean profit of the closed trades, or
    /// `None` when there are none.
    pub fn avg_trade(&self) -> Option<f64> {
        self.broker().avg_trade()
    }

    /// `strategy.avg_trade_percent`: [`Orders::avg_trade`] as percents of
    /// each trade's entry value.
    pub fn avg_trade_percent(&self) -> Option<f64> {
        self.broker().avg_trade_percent()
    }

    /// `strategy.avg_winning_trade`: the mean profit of the winning
    /// trades, or `None` when there are none.
    pub fn avg_winning_trade(&self) -> Option<f64> {
        self.broker().avg_winning_trade()
    }

    /// `strategy.avg_winning_trade_percent`: [`Orders::avg_winning_trade`]
    /// as percents of each trade's entry value.
    pub fn avg_winning_trade_percent(&self) -> Option<f64> {
        self.broker().avg_winning_trade_percent()
    }

    /// `strategy.avg_losing_trade`: the mean profit of the losing trades,
    /// or `None` when there are none.
    pub fn avg_losing_trade(&self) -> Option<f64> {
        self.broker().avg_losing_trade()
    }

    /// `strategy.avg_losing_trade_percent`: [`Orders::avg_losing_trade`]
    /// as percents of each trade's entry value.
    pub fn avg_losing_trade_percent(&self) -> Option<f64> {
        self.broker().avg_losing_trade_percent()
    }

    /// `strategy.grossprofit`: the sum of the winning trades' profits.
    pub fn gross_profit(&self) -> f64 {
        self.broker().gross_profit()
    }

    /// `strategy.grossprofit_percent`: [`Orders::gross_profit`] as a
    /// percent of the initial capital.
    pub fn gross_profit_percent(&self) -> f64 {
        self.broker().gross_profit_percent()
    }

    /// `strategy.grossloss`: the sum of the losing trades' losses, as a
    /// positive amount.
    pub fn gross_loss(&self) -> f64 {
        self.broker().gross_loss()
    }

    /// `strategy.grossloss_percent`: [`Orders::gross_loss`] as a percent
    /// of the initial capital.
    pub fn gross_loss_percent(&self) -> f64 {
        self.broker().gross_loss_percent()
    }

    /// `strategy.wintrades`: the number of closed trades with a positive
    /// profit.
    pub fn win_trades(&self) -> usize {
        self.broker().wins()
    }

    /// `strategy.losstrades`: the number of closed trades with a negative
    /// profit.
    pub fn loss_trades(&self) -> usize {
        self.broker().losses()
    }

    /// `strategy.eventrades`: the number of closed trades with a zero
    /// profit.
    pub fn even_trades(&self) -> usize {
        self.broker().even_trades()
    }

    /// `strategy.max_runup`: the largest close-to-close run-up of equity
    /// so far.
    pub fn max_runup(&self) -> f64 {
        self.broker().max_runup
    }

    /// `strategy.max_runup_percent`: [`Orders::max_runup`] as a percentage
    /// of the trough it rose from.
    pub fn max_runup_percent(&self) -> f64 {
        self.broker().max_runup_pct
    }

    /// `strategy.max_drawdown`: the largest close-to-close drawdown of
    /// equity so far.
    pub fn max_drawdown(&self) -> f64 {
        self.broker().max_drawdown
    }

    /// `strategy.max_drawdown_percent`: [`Orders::max_drawdown`] as a
    /// percentage of the peak it fell from.
    pub fn max_drawdown_percent(&self) -> f64 {
        self.broker().max_drawdown_pct
    }

    /// `strategy.margin_liquidation_price`: the price that would liquidate
    /// the position, or `None` when flat or unleveraged.
    pub fn margin_liquidation_price(&self) -> Option<f64> {
        self.broker().liquidation_price()
    }

    /// `strategy.max_contracts_held_all`: the most contracts held at once,
    /// long plus short.
    pub fn max_contracts_held_all(&self) -> f64 {
        self.broker().max_contracts_held_all()
    }

    /// `strategy.max_contracts_held_long`: the most contracts held long
    /// at once.
    pub fn max_contracts_held_long(&self) -> f64 {
        self.broker().max_contracts_held_long()
    }

    /// `strategy.max_contracts_held_short`: the most contracts held short
    /// at once.
    pub fn max_contracts_held_short(&self) -> f64 {
        self.broker().max_contracts_held_short()
    }
}

impl Deref for StrategyContext {
    type Target = Context;

    /// Returns the shared context.
    fn deref(&self) -> &Context {
        &self.context
    }
}

impl DerefMut for StrategyContext {
    /// Returns the shared context mutably.
    fn deref_mut(&mut self) -> &mut Context {
        &mut self.context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Declaration;

    /// Returns a context for `role` over four rising bars, the last one
    /// provisional, before any bar is visible.
    fn context(role: Role) -> Context {
        let mut bars: Vec<Bar> = (0..4)
            .map(|index| {
                let price = 10.0 + index as f64;
                Bar::new(
                    index * 60_000,
                    price,
                    price + 1.0,
                    price - 1.0,
                    price,
                    100.0,
                )
            })
            .collect();
        bars[3].is_final = false;
        let input = GuestInput {
            abi: crate::ABI_VERSION,
            role,
            params: Map::new(),
            bars,
            intrabars: Vec::new(),
            extra_series: BTreeMap::new(),
            periods: BTreeMap::new(),
            instrument_id: "test:spot:AAA".into(),
            timeframe: "1m".into(),
            snapshot: Map::new(),
            simulation: crate::wire::Simulation::default(),
            strategy_settings: None,
        };
        let inputs = Inputs::resolve(&Declaration::new("t"), &Map::new()).expect("no inputs");
        Context::new(role, inputs, input)
    }

    /// Checks that history grows one bar at a time and never shows a later
    /// bar, and that averages wait for a full window.
    #[test]
    fn history_hides_future_bars() {
        let mut ctx = context(Role::Indicator);
        assert!(ctx.last_bar().is_none());
        assert!(ctx.advance());
        assert!(ctx.is_first());
        assert_eq!(ctx.history().len(), 1);
        assert_eq!(ctx.sma(PriceSource::Close, 2), Ok(None));
        assert!(ctx.advance());
        assert_eq!(ctx.sma(PriceSource::Close, 2), Ok(Some(10.5)));
        assert_eq!(ctx.series(PriceSource::High), vec![11.0, 12.0]);
        assert!(ctx.sma(PriceSource::Close, 0).is_err());
        assert!(ctx.advance() && ctx.advance());
        assert!(ctx.is_last() && !ctx.is_confirmed());
        assert!(!ctx.advance());
    }

    /// Checks plot replacement on one bar, gaps and bound checks.
    #[test]
    fn plots_replace_points_and_check_bounds() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        ctx.plot("A", 1.0).expect("valid");
        ctx.plot("A", 2.0).expect("valid");
        ctx.advance();
        ctx.plot_with("A", f64::NAN, &Plot::color("#fff").style(PlotStyle::Step))
            .expect("valid");
        let result = ctx.finish(None, None);
        let points = &result.plots[0].points;
        assert_eq!(points.len(), 2);
        assert_eq!((points[0].value, points[1].value), (Some(2.0), None));
        assert_eq!(result.plot_styles["A"].style, PlotStyle::Step);
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        assert!(ctx.plot("", 1.0).is_err());
        assert!(ctx.plot("B", f64::INFINITY).is_err());
        assert!(ctx.plot_with("B", 1.0, &Plot::color("blue")).is_err());
        for index in 0..MAX_PLOTS {
            ctx.plot(&format!("p{index}"), 1.0)
                .expect("within the limit");
        }
        assert!(ctx.plot("overflow", 1.0).is_err());
    }

    /// Checks that alerts skip provisional bars, replace same-bar repeats
    /// and are refused to filters.
    #[test]
    fn alerts_follow_confirmed_bar_rules() {
        let mut ctx = context(Role::Alert);
        ctx.advance();
        ctx.alert("first", "a", Severity::Info).expect("valid");
        ctx.alert("again", "a", Severity::Warning).expect("valid");
        ctx.alert_condition(false, "b", "never", Severity::Info)
            .expect("valid");
        ctx.advance();
        ctx.advance();
        ctx.advance();
        ctx.alert("provisional", "a", Severity::Info)
            .expect("ignored");
        assert!(ctx.alert("", "a", Severity::Info).is_err());
        let result = ctx.finish(None, None);
        assert_eq!(result.alerts.len(), 1);
        assert_eq!(result.alerts[0].message, "again");
        let mut filter = context(Role::Filter);
        filter.advance();
        assert!(matches!(
            filter.alert("x", "a", Severity::Info),
            Err(ScriptError::RoleViolation { .. })
        ));
    }

    /// Returns a strategy context over the bars of [`context`].
    fn strategy() -> StrategyContext {
        StrategyContext::new(context(Role::Strategy), Map::new()).expect("default properties")
    }

    /// Advances `ctx` to its next bar and opens its closing calculation.
    fn step(ctx: &mut StrategyContext) {
        while ctx.next_stage() {}
        assert!(ctx.advance());
        assert!(ctx.next_stage());
    }

    /// Checks the original entry API: validation, protective levels, the
    /// last call on a bar winning, cancellation and fills.
    #[test]
    fn original_entries_validate_and_fill() {
        let mut ctx = strategy();
        assert!(ctx.advance() && ctx.next_stage());
        assert!(ctx.entry(Side::Long, 0.0).is_err());
        assert!(ctx.entry_with(Entry::long(1.0).stop(12.0)).is_err());
        assert!(ctx.entry_with(Entry::short(1.0).target(11.0)).is_err());
        ctx.entry_with(Entry::short(3.0).stop(12.0)).expect("valid");
        ctx.entry_with(Entry::long(1.0).stop(9.0).target(12.0).comment("go"))
            .expect("valid, and it replaces the short");
        assert_eq!(ctx.broker().pending.len(), 1);
        step(&mut ctx);
        assert_eq!(ctx.position_size(), 1.0);
        assert_eq!(ctx.position_stop(), Some(9.0));
        assert_eq!(ctx.position_target(), Some(12.0));
        assert_eq!(ctx.broker().fills[0].price, 11.0);
        assert!((ctx.cash() - (10_000.0 - 11.0)).abs() < 1e-9);
        ctx.close("done").expect("valid");
        assert!(!ctx.cancel(), "a close can't be withdrawn");
        ctx.entry(Side::Short, 2.0).expect("valid");
        assert!(ctx.cancel());
        step(&mut ctx);
        assert_eq!(ctx.position_size(), 0.0);
        assert_eq!(ctx.position_stop(), None);
        let result = ctx.finish();
        let record = result.backtest.expect("a strategy reports its record");
        assert_eq!(record.fills.len(), 2);
        assert_eq!(record.protections.len(), 1);
        assert!(result.fills.is_empty() && result.orders.is_empty());
    }

    /// Checks the order API's refusals and that only strategies get it.
    #[test]
    fn the_order_api_refuses_out_of_bounds_calls() {
        let mut ctx = strategy();
        assert!(ctx.advance() && ctx.next_stage());
        assert!(
            ctx.strategy()
                .entry(EntryArgs::new("", Direction::Long))
                .is_err()
        );
        assert!(
            ctx.strategy()
                .exit(ExitArgs::new("X", "L").qty_percent(101.0))
                .is_err()
        );
        ctx.strategy()
            .entry(EntryArgs::new("L", Direction::Long).limit(9.5))
            .expect("a limit entry");
        ctx.strategy().cancel("L").expect("cancel");
        assert!(ctx.broker().pending.is_empty());
        let declared: Map<String, Value> =
            serde_json::from_str(r#"{"calc_on_order_fills": true}"#).unwrap();
        assert!(
            StrategyContext::new(context(Role::Strategy), declared).is_ok(),
            "calc_on_order_fills is an accepted SDK property now"
        );
        let unknown: Map<String, Value> =
            serde_json::from_str(r#"{"not_a_property": true}"#).unwrap();
        assert!(matches!(
            StrategyContext::new(context(Role::Strategy), unknown),
            Err(ScriptError::InvalidInput { .. })
        ));
    }

    /// Returns a context over eight hourly chart bars with a declared 4h
    /// series (`htf`), a declared 5m series (`deep`) and a `1d` period,
    /// advanced through `visible` bars.
    fn request_context(visible: usize) -> Context {
        let bars: Vec<Bar> = (0..8)
            .map(|index| {
                let mut bar = Bar::new(
                    index * 3_600_000,
                    100.0 + index as f64,
                    101.0,
                    99.0,
                    100.0 + index as f64,
                    10.0,
                );
                bar.end_ms = Some((index + 1) * 3_600_000);
                bar
            })
            .collect();
        let htf: Vec<Bar> = (0..2)
            .map(|index| {
                let mut bar = Bar::new(
                    index * 14_400_000,
                    100.0,
                    105.0,
                    95.0,
                    102.0 + index as f64,
                    20.0,
                );
                bar.end_ms = Some((index + 1) * 14_400_000);
                bar
            })
            .collect();
        let deep: Vec<Bar> = (0..24)
            .map(|index| {
                let mut bar = Bar::new(index * 300_000, 100.0, 100.5, 99.5, 100.0, 1.0);
                bar.end_ms = Some((index + 1) * 300_000);
                bar
            })
            .collect();
        let mut extra_series = BTreeMap::new();
        extra_series.insert("htf".into(), htf);
        extra_series.insert("deep".into(), deep);
        let mut periods = BTreeMap::new();
        periods.insert("1d".into(), vec![(0, 86_400_000); 8]);
        let input = GuestInput {
            abi: crate::ABI_VERSION,
            role: Role::Indicator,
            params: Map::new(),
            bars,
            intrabars: Vec::new(),
            extra_series,
            periods,
            instrument_id: "test:spot:AAA".into(),
            timeframe: "1h".into(),
            snapshot: Map::new(),
            simulation: crate::wire::Simulation::default(),
            strategy_settings: None,
        };
        let inputs = Inputs::resolve(&Declaration::new("t"), &Map::new()).expect("no inputs");
        let mut ctx = Context::new(Role::Indicator, inputs, input);
        for _ in 0..visible {
            ctx.advance();
        }
        ctx
    }

    /// Checks that requested series read only bars closed by the current
    /// bar's close, mirroring Python's `ctx.request`.
    #[test]
    fn requests_read_only_closed_bars() {
        // Chart bar 0 (closes at 1h): the 4h bar started at 0 is not closed.
        let ctx = request_context(1);
        assert_eq!(ctx.request("htf", RequestField::Close), Ok(vec![]));
        // Chart bar 3 (closes at 4h): the first 4h bar just closed.
        let ctx = request_context(4);
        assert_eq!(ctx.request("htf", RequestField::Close), Ok(vec![102.0]));
        assert_eq!(ctx.request("htf", RequestField::Open), Ok(vec![100.0]));
        // Chart bar 7 (closes at 8h): both 4h bars closed.
        let ctx = request_context(8);
        assert_eq!(
            ctx.request("htf", RequestField::Close),
            Ok(vec![102.0, 103.0])
        );
        // An undeclared alias stops the run.
        assert!(matches!(
            ctx.request("missing", RequestField::Close),
            Err(ScriptError::InvalidInput { .. })
        ));
    }

    /// Checks that the intrabar reads advance their cursors like Python's.
    #[test]
    fn intrabar_reads_advance_their_cursors() {
        let mut ctx = request_context(1);
        assert_eq!(ctx.intrabars("deep").expect("declared").len(), 12);
        // A second read at the same bar re-reads the same window.
        assert_eq!(ctx.intrabars("deep").expect("declared").len(), 12);
        // The next chart bar reads the next window, so a whole run reads
        // each intrabar once.
        assert!(ctx.advance());
        assert_eq!(ctx.intrabars("deep").expect("declared").len(), 12);
        assert!(matches!(
            ctx.intrabars("missing"),
            Err(ScriptError::InvalidInput { .. })
        ));
    }

    /// Checks that closed_bar reads the latest closed series bar.
    #[test]
    fn closed_bar_reads_the_latest_closed_bar() {
        let mut ctx = request_context(1);
        assert_eq!(ctx.closed_bar("htf").expect("declared"), None);
        let mut ctx = request_context(4);
        assert_eq!(
            ctx.closed_bar("htf")
                .expect("declared")
                .map(|bar| bar.close),
            Some(102.0)
        );
        let mut ctx = request_context(8);
        assert_eq!(
            ctx.closed_bar("htf")
                .expect("declared")
                .map(|bar| bar.close),
            Some(103.0)
        );
    }

    /// Returns a context over six hourly chart bars with a declared `peer`
    /// series of the same resolution. The peer skips the chart's fourth bar
    /// and prints one bar starting half an hour after the third, which no
    /// chart bar starts at. With `forming_last`, the last chart bar and its
    /// same-start peer bar stay forming.
    fn secondary_context(visible: usize, forming_last: bool) -> Context {
        const HOUR_MS: i64 = 3_600_000;
        let mut bars: Vec<Bar> = (0..6)
            .map(|index| {
                let mut bar = Bar::new(
                    index * HOUR_MS,
                    100.0,
                    101.0,
                    99.0,
                    100.0 + index as f64,
                    10.0,
                );
                bar.end_ms = Some((index + 1) * HOUR_MS);
                bar
            })
            .collect();
        // Peer closes are 200 plus the chart index they start at; the
        // misaligned bar closes 299.
        let mut peer: Vec<Bar> = [0, 1, 2, 4, 5]
            .into_iter()
            .map(|index| {
                let mut bar = Bar::new(
                    index * HOUR_MS,
                    200.0,
                    201.0,
                    199.0,
                    200.0 + index as f64,
                    20.0,
                );
                bar.end_ms = Some((index + 1) * HOUR_MS);
                bar
            })
            .collect();
        let mut misaligned = Bar::new(2 * HOUR_MS + HOUR_MS / 2, 200.0, 201.0, 199.0, 299.0, 20.0);
        misaligned.end_ms = Some(3 * HOUR_MS);
        peer.insert(3, misaligned);
        if forming_last {
            bars[5].is_final = false;
            peer[5].is_final = false;
        }
        let mut extra_series = BTreeMap::new();
        extra_series.insert("peer".into(), peer);
        let input = GuestInput {
            abi: crate::ABI_VERSION,
            role: Role::Indicator,
            params: Map::new(),
            bars,
            intrabars: Vec::new(),
            extra_series,
            periods: BTreeMap::new(),
            instrument_id: "test:spot:AAA".into(),
            timeframe: "1h".into(),
            snapshot: Map::new(),
            simulation: crate::wire::Simulation::default(),
            strategy_settings: None,
        };
        let inputs = Inputs::resolve(&Declaration::new("t"), &Map::new()).expect("no inputs");
        let mut ctx = Context::new(Role::Indicator, inputs, input);
        for _ in 0..visible {
            ctx.advance();
        }
        ctx
    }

    /// Checks that secondary_bar pairs by bar start, never carries a gap
    /// forward, and never pairs a bar no chart bar starts at.
    #[test]
    fn secondary_bar_pairs_by_bar_start() {
        let ctx = secondary_context(1, false);
        assert_eq!(
            ctx.secondary_bar("peer")
                .expect("declared")
                .map(|bar| bar.close),
            Some(200.0)
        );
        let ctx = secondary_context(3, false);
        assert_eq!(
            ctx.secondary_bar("peer")
                .expect("declared")
                .map(|bar| bar.close),
            Some(202.0)
        );
        // The peer skips the chart's fourth bar: the gap stays missing and
        // the half-hour bar never pairs. A second read agrees.
        let ctx = secondary_context(4, false);
        assert_eq!(ctx.secondary_bar("peer").expect("declared"), None);
        assert_eq!(ctx.secondary_bar("peer").expect("declared"), None);
        let ctx = secondary_context(5, false);
        assert_eq!(
            ctx.secondary_bar("peer")
                .expect("declared")
                .map(|bar| bar.close),
            Some(204.0)
        );
        let ctx = secondary_context(6, false);
        assert_eq!(
            ctx.secondary_bar("peer")
                .expect("declared")
                .map(|bar| bar.close),
            Some(205.0)
        );
        // An undeclared alias stops the run.
        assert!(matches!(
            ctx.secondary_bar("missing"),
            Err(ScriptError::InvalidInput { .. })
        ));
    }

    /// Checks that a forming chart bar pairs with the forming bar of the
    /// second symbol of the same start, and that repeated reads agree.
    #[test]
    fn secondary_bar_pairs_forming_bars() {
        let ctx = secondary_context(6, true);
        assert!(!ctx.is_confirmed());
        let paired = ctx.secondary_bar("peer").expect("declared");
        assert_eq!(
            paired.as_ref().map(|bar| (bar.close, bar.is_final)),
            Some((205.0, false))
        );
        assert_eq!(ctx.secondary_bar("peer").expect("declared"), paired);
    }

    /// Checks that period reads the declared calendar period's bounds and
    /// request_intrabars restricts to the current chart bar.
    #[test]
    fn period_and_intrabar_requests() {
        let ctx = request_context(3);
        assert_eq!(ctx.period("1d"), Ok((0, 86_400_000)));
        assert!(matches!(
            ctx.period("1w"),
            Err(ScriptError::InvalidInput { .. })
        ));
        // The 5m bars inside chart bar 0 start at or after it and close by it.
        let ctx = request_context(1);
        assert_eq!(
            ctx.request_intrabars("deep", RequestField::Close),
            Ok(vec![100.0; 12])
        );
        assert_eq!(ctx.extra_series("deep").map(<[Bar]>::len), Some(24));
        assert_eq!(ctx.extra_series("missing"), None);
    }

    /// Checks that allocated visual ids count every object, explicit ids
    /// replace in place and delete removes from either store.
    #[test]
    fn visuals_allocate_replace_and_delete() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        assert_eq!(
            ctx.line(0, 10.0, 60_000, 11.0, &LineOptions::default()),
            Ok("line-0".to_owned())
        );
        assert_eq!(
            ctx.hline("lvl", 10.5, &HlineOptions::default()),
            Ok("lvl".to_owned())
        );
        // The allocated id counts every object kept so far.
        assert_eq!(
            ctx.r#box(0, 60_000, 9.0, 12.0, &BoxOptions::default()),
            Ok("box-2".to_owned())
        );
        // An explicit id replaces the object in place, keeping its position.
        assert_eq!(
            ctx.line(0, 10.0, 60_000, 12.0, &LineOptions::default().id("line-0")),
            Ok("line-0".to_owned())
        );
        ctx.delete("line-0");
        // Deleting an absent id does nothing.
        ctx.delete("missing");
        let result = ctx.finish(None, None);
        let ids = result
            .visuals
            .iter()
            .map(|visual| visual.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["lvl", "box-2"]);
        assert_eq!(result.visuals.len(), 2);
    }

    /// Checks the visual categories, colors, ids, sizes and opacity.
    #[test]
    fn visuals_check_categories_colors_and_sizes() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        assert!(matches!(
            ctx.visual("polygon", None, json!({})),
            Err(ScriptError::InvalidOutput(_))
        ));
        assert!(
            ctx.line(0, 10.0, 60_000, 11.0, &LineOptions::default().color("blue"))
                .is_err()
        );
        assert!(
            ctx.r#box(0, 60_000, 9.0, 12.0, &BoxOptions::default().opacity(1.5))
                .is_err()
        );
        let long_id = "x".repeat(MAX_VISUAL_ID_CHARS + 1);
        assert!(ctx.hline(&long_id, 10.0, &HlineOptions::default()).is_err());
        let big = json!({"text": "x".repeat(MAX_VISUAL_DATA_BYTES)});
        assert!(matches!(
            ctx.visual("label", None, big),
            Err(ScriptError::InvalidOutput(_))
        ));
        // An empty explicit id allocates one, like Python's falsy id.
        assert_eq!(
            ctx.hline("", 10.0, &HlineOptions::default()),
            Ok("hline-0".to_owned())
        );
    }

    /// Checks the persistent and per-bar visual store limits.
    #[test]
    fn visuals_enforce_store_limits() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        for index in 0..MAX_VISUALS {
            ctx.hline(&format!("h{index}"), 10.0, &HlineOptions::default())
                .expect("within the limit");
        }
        assert!(
            ctx.hline("overflow", 10.0, &HlineOptions::default())
                .is_err()
        );
        // Replacing an existing object still works at the limit.
        assert!(ctx.hline("h0", 11.0, &HlineOptions::default()).is_ok());
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        for index in 0..MAX_BAR_VISUALS {
            ctx.visual("bgcolor", Some(&format!("bg-{index}")), json!({}))
                .expect("within the limit");
        }
        assert!(ctx.visual("bgcolor", Some("overflow"), json!({})).is_err());
        // Replacing an existing object still works at the limit.
        assert!(ctx.visual("bgcolor", Some("bg-0"), json!({})).is_ok());
    }

    /// Checks that box, label, shape and table text truncate like Python.
    #[test]
    fn visuals_truncate_their_texts() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        let box_id = ctx
            .r#box(
                0,
                60_000,
                9.0,
                12.0,
                &BoxOptions::default().text("x".repeat(400)),
            )
            .expect("valid");
        let label_id = ctx
            .label(&"y".repeat(400), &LabelOptions::default())
            .expect("valid");
        let table_id = ctx
            .table("t", &[vec!["z".repeat(130)]], &TableOptions::default())
            .expect("valid");
        let shape_id = ctx
            .plotshape(&ShapeOptions::default().text("w".repeat(100)))
            .expect("valid");
        let result = ctx.finish(None, None);
        let text_of = |id: &str| {
            result
                .visuals
                .iter()
                .find(|visual| visual.id == id)
                .expect("stored")
                .data
                .get("text")
                .expect("text field")
                .as_str()
                .expect("text")
                .to_owned()
        };
        assert_eq!(text_of(&box_id).chars().count(), MAX_VISUAL_TEXT_CHARS);
        assert_eq!(text_of(&label_id).chars().count(), MAX_VISUAL_TEXT_CHARS);
        let cells = result
            .visuals
            .iter()
            .find(|visual| visual.id == table_id)
            .expect("stored")
            .data
            .get("rows")
            .expect("rows")
            .as_array()
            .expect("array")
            .clone();
        assert_eq!(
            cells[0][0].as_str().expect("cell").chars().count(),
            MAX_TABLE_CELL_CHARS
        );
        let shape = result
            .bar_visuals
            .iter()
            .find(|visual| visual.id == shape_id)
            .expect("stored");
        assert_eq!(
            shape
                .data
                .get("text")
                .expect("text")
                .as_str()
                .expect("text")
                .chars()
                .count(),
            MAX_SHAPE_TEXT_CHARS
        );
    }

    /// Checks the shape, character and arrow markers of the current bar.
    #[test]
    fn shapes_and_arrows_anchor_to_the_current_bar() {
        let mut ctx = request_context(2);
        assert_eq!(ctx.plotarrow(0.0, &PlotarrowOptions::default()), Ok(None));
        let up = ctx
            .plotarrow(1.0, &PlotarrowOptions::default())
            .expect("valid")
            .expect("drawn");
        let down = ctx
            .plotarrow(-2.0, &PlotarrowOptions::default())
            .expect("valid")
            .expect("drawn");
        let char = ctx
            .plotchar("!", &PlotcharOptions::default())
            .expect("valid");
        let result = ctx.finish(None, None);
        let shape_of = |id: &str| {
            result
                .bar_visuals
                .iter()
                .find(|visual| visual.id == id)
                .expect("stored")
                .data
                .clone()
        };
        let up = shape_of(&up);
        assert_eq!(up.get("shape").expect("shape").as_str(), Some("arrow_up"));
        assert_eq!(
            up.get("position").expect("position").as_str(),
            Some("below")
        );
        assert_eq!(up.get("price").expect("price").as_f64(), Some(101.0));
        let down = shape_of(&down);
        assert_eq!(
            down.get("shape").expect("shape").as_str(),
            Some("arrow_down")
        );
        assert_eq!(
            down.get("position").expect("position").as_str(),
            Some("above")
        );
        let char = shape_of(&char);
        assert_eq!(
            char.get("shape").expect("shape").as_str(),
            Some("character")
        );
        assert_eq!(char.get("text").expect("text").as_str(), Some("!"));
    }

    /// Checks the synthetic candle and bar validation and ids.
    #[test]
    fn candles_validate_ohlc_and_names() {
        let mut ctx = request_context(1);
        assert!(
            ctx.plotcandle("", 100.0, 101.0, 99.0, 100.0, &CandleOptions::default())
                .is_err()
        );
        assert!(
            ctx.plotcandle("s", 102.0, 101.0, 99.0, 100.0, &CandleOptions::default())
                .is_err()
        );
        // A close below the declared low is inconsistent, like Python's check.
        assert!(
            ctx.plotcandle("s", 100.0, 101.0, 99.0, 97.0, &CandleOptions::default())
                .is_err()
        );
        assert!(
            ctx.plotcandle("s", f64::NAN, 101.0, 99.0, 100.0, &CandleOptions::default())
                .is_err()
        );
        let candle = ctx
            .plotcandle("s", 100.0, 101.0, 99.0, 100.0, &CandleOptions::default())
            .expect("valid");
        let bar = ctx
            .plotbar("b", 100.0, 101.0, 99.0, 100.0, &CandleOptions::default())
            .expect("valid");
        assert_eq!(candle, "s:0");
        assert_eq!(bar, "b:0");
        let result = ctx.finish(None, None);
        assert_eq!(result.bar_visuals[0].kind, "candle");
        assert_eq!(result.bar_visuals[1].kind, "bar");
        assert_eq!(
            result.bar_visuals[1]
                .data
                .get("close")
                .expect("close")
                .as_f64(),
            Some(100.0)
        );
    }

    /// Checks the polyline anchor bounds, the table dimensions and the
    /// linefill line requirement.
    #[test]
    fn polyline_table_and_linefill_bounds() {
        let mut ctx = request_context(1);
        assert!(
            ctx.polyline(&[(0, 10.0)], &PolylineOptions::default())
                .is_err()
        );
        let points: Vec<(i64, f64)> = (0..64).map(|index| (index * 1000, 10.0)).collect();
        assert!(ctx.polyline(&points, &PolylineOptions::default()).is_ok());
        assert!(
            ctx.table(
                "t",
                &[vec!["x".to_owned(); TABLE_MAX_COLUMNS + 1]],
                &TableOptions::default()
            )
            .is_err()
        );
        let rows: Vec<Vec<String>> = (0..TABLE_MAX_ROWS + 1)
            .map(|_| vec!["x".to_owned()])
            .collect();
        assert!(ctx.table("t", &rows, &TableOptions::default()).is_err());
        // A linefill needs two existing line objects.
        assert!(ctx.linefill("a", "b", &LinefillOptions::default()).is_err());
        ctx.line(0, 10.0, 1000, 11.0, &LineOptions::default().id("a"))
            .expect("valid");
        ctx.line(1000, 11.0, 2000, 12.0, &LineOptions::default().id("b"))
            .expect("valid");
        assert_eq!(
            ctx.linefill("a", "b", &LinefillOptions::default()),
            Ok("linefill:a:b".to_owned())
        );
    }

    /// Checks the per-bar background and candle colors and that strategies
    /// keep their visuals.
    #[test]
    fn per_bar_colors_and_strategy_visuals() {
        let mut ctx = request_context(1);
        assert_eq!(ctx.bgcolor("#ff0000", 0.2), Ok("bg:0".to_owned()));
        // The same bar colors its background again, replacing the object.
        assert_eq!(ctx.bgcolor("#00ff00", 0.3), Ok("bg:0".to_owned()));
        assert!(ctx.advance());
        assert_eq!(ctx.barcolor("#ff0000"), Ok("bar:3600000".to_owned()));
        let result = ctx.finish(None, None);
        assert_eq!(result.bar_visuals.len(), 2);
        assert_eq!(
            result.bar_visuals[0]
                .data
                .get("opacity")
                .expect("opacity")
                .as_f64(),
            Some(0.3)
        );
        let bar = result.bar_visuals[1].data.clone();
        assert_eq!(bar.get("open").expect("open").as_f64(), Some(101.0));
        assert_eq!(bar.get("close").expect("close").as_f64(), Some(101.0));
        // Strategies draw through their shared context too.
        let mut ctx = strategy();
        assert!(ctx.advance());
        ctx.plotshape(&ShapeOptions::default()).expect("valid");
        let result = ctx.finish();
        let record = result.backtest.expect("a strategy reports its record");
        assert_eq!(result.bar_visuals.len() + record.fills.len(), 1);
    }
}
