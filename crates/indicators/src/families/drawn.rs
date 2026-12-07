// SPDX-License-Identifier: MIT
//! Studies that draw lines, labels and channels: Zig Zag, Auto Fib
//! Retracement, Auto Fib Extension, Pivot Points Standard and Linear
//! Regression Channel.
//!
//! None of them plots a series. Each keeps its state bar by bar like the
//! other built-ins and hands the chart segments, labels and fills through
//! [`Study::drawings`] in chart time and price coordinates.
//!
//! Zig Zag and both Auto Fib studies share one swing engine. A swing high
//! needs half the depth in bars on each side: it must be strictly above every
//! bar on its left and no lower than every bar on its right, so the first of
//! equal highs wins (lows mirror this). A swing in the same direction as the
//! last pivot replaces it when it goes further, and a swing in the other
//! direction becomes a new pivot only when it moves at least the deviation
//! percentage from the last one. Pivot Points Standard computes the
//! published floor-trader formulas from the previous anchor period, with
//! periods bounded in the exchange time zone. Linear Regression Channel fits
//! a least-squares line over the window ending at the latest bar.
//!
//! Drawing colors follow each color input's default: [`Params`] exposes no
//! color accessor yet, so color overrides are accepted but not applied.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/drawn.rs (MIT).
//! Implementation written from the published definitions.

use std::collections::VecDeque;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan};

use crate::bar::{Bar, PriceSource};
use crate::clone_checkpoint;
use crate::params::{Params, Value};
use crate::spec::{
    Category, Format, InputKind, InputSpec, LineStyle, Placement, Rgba, Spec, choice, flag, float,
    int, length, palette, source,
};
use crate::study::{Builtin, Context, Drawing, Step, Study};

/// Default Zig Zag line color.
const ZIGZAG_COLOR: Rgba = palette::BLUE;
/// Default Pivot Points Standard line and label color.
const PIVOT_COLOR: Rgba = Rgba::rgb(0xfb, 0x8c, 0x00);
/// Opaque base of the default upper regression channel color.
const CHANNEL_UPPER: Rgba = Rgba::rgb(0x21, 0x96, 0xf3);
/// Opaque base of the default lower regression channel color.
const CHANNEL_LOWER: Rgba = Rgba::rgb(0xff, 0x52, 0x52);
/// Color of the dashed legs an Auto Fib study measures.
const LEG_COLOR: Rgba = palette::GRAY;
/// Alpha of 85% transparency, as charting platforms write translucent fills.
const TRANSLUCENT_ALPHA: u8 = 38;
/// Most recent Zig Zag legs drawn.
const ZIGZAG_MAX_LEGS: usize = 500;

/// Returns `color` at 85% transparency.
const fn translucent(color: Rgba) -> Rgba {
    color.with_alpha(TRANSLUCENT_ALPHA)
}

/// Returns `color` fully opaque.
const fn opaque(color: Rgba) -> Rgba {
    color.with_alpha(0xff)
}

/// Returns a color input `id` labelled `title` defaulting to `default`.
fn color(id: &'static str, title: &'static str, default: Rgba) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Color,
        default: Value::Color(default.0),
        group: None,
    }
}

/// Returns `text` without trailing fractional zeros or a dangling point.
fn trim_fraction(text: &str) -> &str {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    }
}

/// Returns `value` as drawings print prices: two decimals from 1000 up, four
/// from 1 up and six below, trailing zeros trimmed, thousands grouped with
/// commas, and a dash when `value` is not finite.
fn price_text(value: f64) -> String {
    if !value.is_finite() {
        return "\u{2014}".into();
    }
    let magnitude = value.abs();
    let decimals = if magnitude >= 1000.0 {
        2
    } else if magnitude >= 1.0 {
        4
    } else {
        6
    };
    let fixed = format!("{value:.decimals$}");
    let trimmed = trim_fraction(&fixed);
    let (sign, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) if rest != "0" => ("-", rest),
        Some(rest) => ("", rest),
        None => ("", trimmed),
    };
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let mut text = String::from(sign);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    if let Some(fraction) = fraction {
        text.push('.');
        text.push_str(fraction);
    }
    text
}

/// Returns `volume` abbreviated with K, M or B and at most two decimals.
fn volume_text(volume: f64) -> String {
    let magnitude = volume.abs();
    let (divisor, suffix) = if magnitude >= 1e9 {
        (1e9, "B")
    } else if magnitude >= 1e6 {
        (1e6, "M")
    } else if magnitude >= 1e3 {
        (1e3, "K")
    } else {
        (1.0, "")
    };
    let fixed = format!("{:.2}", volume / divisor);
    format!("{}{suffix}", trim_fraction(&fixed))
}

/// Returns a solid or dashed segment from (`from_ms`, `from_price`) to
/// (`to_ms`, `to_price`) in `color`, `width` pixels wide, with no extension.
fn segment(
    (from_ms, from_price): (i64, f64),
    (to_ms, to_price): (i64, f64),
    color: Rgba,
    width: u8,
    style: LineStyle,
) -> Drawing {
    Drawing::Segment {
        from_ms,
        from_price,
        to_ms,
        to_price,
        extend_left: false,
        extend_right: false,
        width,
        color,
        style,
    }
}

/// Returns `drawing` extended left and right as `extend` says, when it is a
/// segment or a fill; other drawings are returned unchanged.
fn extended(mut drawing: Drawing, extend: (bool, bool)) -> Drawing {
    match &mut drawing {
        Drawing::Segment {
            extend_left,
            extend_right,
            ..
        }
        | Drawing::Fill {
            extend_left,
            extend_right,
            ..
        } => {
            (*extend_left, *extend_right) = extend;
        }
        _ => {}
    }
    drawing
}

// ------------------------------------------------------------------ swings

/// A confirmed Zig Zag pivot.
#[derive(Clone, Debug, PartialEq)]
struct Pivot {
    /// Start time of the pivot bar in UTC epoch milliseconds.
    time_ms: i64,
    /// Pivot price: the bar's high for a high pivot, its low otherwise.
    price: f64,
    /// Whether the pivot is a swing high.
    is_high: bool,
    /// Volume traded after the previous pivot's bar up to this pivot's bar.
    volume: f64,
}

/// One bar of the pivot search window.
#[derive(Clone, Copy, Debug)]
struct SwingBar {
    /// Bar start time in UTC epoch milliseconds.
    time_ms: i64,
    /// Bar high.
    high: f64,
    /// Bar low.
    low: f64,
    /// Bar volume, zero when the source publishes none.
    volume: f64,
}

impl SwingBar {
    /// Returns the high when `is_high`, otherwise the low.
    fn extreme(&self, is_high: bool) -> f64 {
        if is_high { self.high } else { self.low }
    }
}

/// Returns whether `price` lies strictly beyond `reference` in the swing
/// direction: above for highs when `is_high`, below for lows otherwise.
fn beyond(price: f64, reference: f64, is_high: bool) -> bool {
    if is_high {
        price > reference
    } else {
        price < reference
    }
}

/// Returns whether `price` reaches `reference` in the swing direction:
/// at or above for highs when `is_high`, at or below for lows otherwise.
fn reaches(price: f64, reference: f64, is_high: bool) -> bool {
    if is_high {
        price >= reference
    } else {
        price <= reference
    }
}

/// Alternating swing highs and lows separated by a minimum percentage move.
#[derive(Clone, Debug)]
struct SwingEngine {
    /// Minimum move, in percent of the last pivot, that confirms a turn.
    deviation: f64,
    /// Bars required on each side of a pivot.
    legs: usize,
    /// The latest `2 * legs + 1` bars, oldest first.
    window: VecDeque<SwingBar>,
    /// Confirmed pivots, oldest first.
    pivots: VecDeque<Pivot>,
    /// Most pivots kept; older ones are dropped.
    retained: usize,
    /// Volume since the bar after the last pivot.
    pending_volume: f64,
}

impl SwingEngine {
    /// Returns an engine turning on `deviation` percent with `depth / 2`
    /// bars on each side of a pivot, keeping the latest `retained` pivots.
    fn new(deviation: f64, depth: usize, retained: usize) -> Self {
        let legs = (depth / 2).max(1);
        Self {
            deviation,
            legs,
            window: VecDeque::with_capacity(2 * legs + 1),
            pivots: VecDeque::new(),
            retained: retained.max(1),
            pending_volume: 0.0,
        }
    }

    /// Consumes `bar` and records the pivot `legs` bars back, if any.
    fn update(&mut self, bar: &Bar) {
        let span = 2 * self.legs + 1;
        let volume = if bar.volume.is_finite() {
            bar.volume
        } else {
            0.0
        };
        if self.window.len() == span {
            self.window.pop_front();
        }
        self.window.push_back(SwingBar {
            time_ms: bar.time_ms,
            high: bar.high,
            low: bar.low,
            volume,
        });
        self.pending_volume += volume;
        if self.window.len() < span {
            return;
        }
        let candidate = self.window[self.legs];
        // Volume after the pivot bar belongs to the next leg.
        let after: f64 = self
            .window
            .iter()
            .skip(self.legs + 1)
            .map(|swing| swing.volume)
            .sum();
        for is_high in [true, false] {
            if self.is_swing(is_high) {
                self.record(
                    candidate.time_ms,
                    candidate.extreme(is_high),
                    is_high,
                    after,
                );
            }
        }
    }

    /// Returns whether the middle bar of the full window is a swing high
    /// when `is_high`, or a swing low otherwise.
    fn is_swing(&self, is_high: bool) -> bool {
        let Some(candidate) = self.window.get(self.legs) else {
            return false;
        };
        let price = candidate.extreme(is_high);
        if price.is_nan() {
            return false;
        }
        let left_blocks = self
            .window
            .iter()
            .take(self.legs)
            .any(|swing| reaches(swing.extreme(is_high), price, is_high));
        let right_blocks = self
            .window
            .iter()
            .skip(self.legs + 1)
            .any(|swing| beyond(swing.extreme(is_high), price, is_high));
        !left_blocks && !right_blocks
    }

    /// Records a swing at `time_ms` and `price`, high when `is_high`, with
    /// `after` volume traded on the bars after it.
    fn record(&mut self, time_ms: i64, price: f64, is_high: bool, after: f64) {
        let leg_volume = (self.pending_volume - after).max(0.0);
        match self.pivots.back_mut() {
            None => {
                self.pivots.push_back(Pivot {
                    time_ms,
                    price,
                    is_high,
                    volume: 0.0,
                });
                self.pending_volume = after;
            }
            Some(last) if last.is_high == is_high => {
                if beyond(price, last.price, is_high) {
                    last.time_ms = time_ms;
                    last.price = price;
                    last.volume += leg_volume;
                    self.pending_volume = after;
                }
            }
            Some(last) => {
                let change = 100.0 * (price - last.price) / last.price.abs();
                if change.abs() >= self.deviation {
                    self.pivots.push_back(Pivot {
                        time_ms,
                        price,
                        is_high,
                        volume: leg_volume,
                    });
                    self.pending_volume = after;
                    while self.pivots.len() > self.retained {
                        self.pivots.pop_front();
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ Zig Zag

/// Zig Zag: segments joining alternating swing pivots.
#[derive(Clone)]
struct ZigZag {
    /// Pivot detection.
    engine: SwingEngine,
    /// Segment and label color.
    color: Rgba,
    /// Whether a segment joins the last pivot to the latest close.
    extend_to_last: bool,
    /// Whether labels show the pivot price.
    show_price: bool,
    /// Whether labels show the leg's cumulative volume.
    show_volume: bool,
    /// Whether labels show the change from the previous pivot.
    show_change: bool,
    /// Whether the change is a percentage rather than a price difference.
    percent_change: bool,
    /// Time and close of the latest bar.
    last_bar: Option<(i64, f64)>,
}

impl ZigZag {
    /// Returns the label text of `pivot` given the `previous` pivot: price and
    /// change on the first line, cumulative volume on the second.
    fn label_text(&self, pivot: &Pivot, previous: Option<&Pivot>) -> String {
        let mut first_line = Vec::new();
        if self.show_price {
            first_line.push(price_text(pivot.price));
        }
        let mut lines = Vec::new();
        if let Some(previous) = previous {
            if self.show_change {
                let difference = pivot.price - previous.price;
                first_line.push(if self.percent_change {
                    format!("({:+.2}%)", 100.0 * difference / previous.price.abs())
                } else {
                    let sign = if difference >= 0.0 { "+" } else { "" };
                    format!("({sign}{})", price_text(difference))
                });
            }
            if self.show_volume {
                lines.push(volume_text(pivot.volume));
            }
        }
        if !first_line.is_empty() {
            lines.insert(0, first_line.join(" "));
        }
        lines.join("\n")
    }
}

impl Study for ZigZag {
    /// Feeds `bar` to the swing engine; Zig Zag plots no series.
    fn update(&mut self, bar: &Bar) -> Step {
        self.engine.update(bar);
        self.last_bar = Some((bar.time_ms, bar.close));
        Step::default()
    }

    clone_checkpoint!();

    /// Returns the legs between the latest pivots, the optional extension to
    /// the latest close, and a label above each high and below each low.
    fn drawings(&self) -> Vec<Drawing> {
        let pivots = &self.engine.pivots;
        let first = pivots.len().saturating_sub(ZIGZAG_MAX_LEGS);
        let mut segments = Vec::new();
        let mut labels = Vec::new();
        for index in first..pivots.len() {
            let pivot = &pivots[index];
            let previous = index.checked_sub(1).and_then(|back| pivots.get(back));
            if let Some(previous) = previous {
                segments.push(segment(
                    (previous.time_ms, previous.price),
                    (pivot.time_ms, pivot.price),
                    self.color,
                    2,
                    LineStyle::Solid,
                ));
            }
            let text = self.label_text(pivot, previous);
            if !text.is_empty() {
                labels.push(Drawing::SideLabel {
                    time_ms: pivot.time_ms,
                    price: pivot.price,
                    text,
                    color: self.color,
                    side_x: 0,
                    side_y: if pivot.is_high { 1 } else { -1 },
                });
            }
        }
        if self.extend_to_last
            && let (Some(last), Some((time_ms, close))) = (pivots.back(), self.last_bar)
            && time_ms > last.time_ms
        {
            segments.push(segment(
                (last.time_ms, last.price),
                (time_ms, close),
                self.color,
                2,
                LineStyle::Solid,
            ));
        }
        segments.extend(labels);
        segments
    }
}

/// Creates a Zig Zag from `params`; `context` is unused.
fn create_zigzag(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(ZigZag {
        engine: SwingEngine::new(
            params.float("dev"),
            params.len("depth"),
            ZIGZAG_MAX_LEGS + 1,
        ),
        color: params.color("color"),
        extend_to_last: params.bool("extend"),
        show_price: params.bool("show_price"),
        show_volume: params.bool("show_vol"),
        show_change: params.bool("show_change"),
        percent_change: params.text("diff") == "Percent",
        last_bar: None,
    })
}

// ------------------------------------------------------------------ Auto Fib

/// Fibonacci levels: input ID, input title, ratio and line color.
const FIB_LEVELS: [(&str, &str, f64, Rgba); 11] = [
    ("l0", "0", 0.0, Rgba::rgb(0x78, 0x7b, 0x86)),
    ("l0236", "0.236", 0.236, Rgba::rgb(0xf4, 0x43, 0x36)),
    ("l0382", "0.382", 0.382, Rgba::rgb(0x81, 0xc7, 0x84)),
    ("l05", "0.5", 0.5, Rgba::rgb(0x4c, 0xaf, 0x50)),
    ("l0618", "0.618", 0.618, Rgba::rgb(0x00, 0x96, 0x88)),
    ("l0786", "0.786", 0.786, Rgba::rgb(0x64, 0xb5, 0xf6)),
    ("l1", "1", 1.0, Rgba::rgb(0x78, 0x7b, 0x86)),
    ("l1618", "1.618", 1.618, Rgba::rgb(0x29, 0x62, 0xff)),
    ("l2618", "2.618", 2.618, Rgba::rgb(0xf4, 0x43, 0x36)),
    ("l3618", "3.618", 3.618, Rgba::rgb(0x9c, 0x27, 0xb0)),
    ("l4236", "4.236", 4.236, Rgba::rgb(0xe9, 0x1e, 0x63)),
];

/// What an Auto Fib study measures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FibMode {
    /// Retraces the last leg: 0 at its end, 1 at its start.
    Retracement,
    /// Projects the leg before last (A to B) from the last pivot C: 0 at C,
    /// 1 at C + (B - A).
    Extension,
}

/// Auto Fib Retracement or Extension over the latest Zig Zag pivots.
#[derive(Clone)]
struct AutoFib {
    /// Pivot detection.
    engine: SwingEngine,
    /// Retracement or extension.
    mode: FibMode,
    /// Whether 0 and 1 swap ends.
    reverse: bool,
    /// Whether levels and fills extend to the left edge.
    extend_left: bool,
    /// Whether levels and fills extend to the right edge.
    extend_right: bool,
    /// Whether labels show each level's price.
    show_prices: bool,
    /// Whether labels show each level's ratio.
    show_levels: bool,
    /// Whether ratios print as percentages.
    percent_levels: bool,
    /// Whether labels sit left of the levels rather than right.
    labels_left: bool,
    /// Whether translucent fills shade between adjacent shown levels.
    background: bool,
    /// Whether each of [`FIB_LEVELS`] is shown.
    shown: [bool; FIB_LEVELS.len()],
    /// Time of the latest bar.
    last_time_ms: Option<i64>,
}

impl AutoFib {
    /// Returns the label text of a level at `ratio` and `price`.
    fn label_text(&self, ratio: f64, price: f64) -> String {
        let mut parts = Vec::new();
        if self.show_levels {
            parts.push(if self.percent_levels {
                format!("{}%", price_text(ratio * 100.0))
            } else {
                price_text(ratio)
            });
        }
        if self.show_prices {
            parts.push(format!("({})", price_text(price)));
        }
        parts.join(" ")
    }
}

impl Study for AutoFib {
    /// Feeds `bar` to the swing engine; Auto Fib plots no series.
    fn update(&mut self, bar: &Bar) -> Step {
        self.engine.update(bar);
        self.last_time_ms = Some(bar.time_ms);
        Step::default()
    }

    clone_checkpoint!();

    /// Returns each shown level from the anchor pivot to the latest bar with
    /// its fill and label, then the measured legs dashed.
    fn drawings(&self) -> Vec<Drawing> {
        let needed = match self.mode {
            FibMode::Retracement => 2,
            FibMode::Extension => 3,
        };
        let pivots = &self.engine.pivots;
        let Some(last_time_ms) = self.last_time_ms else {
            return Vec::new();
        };
        if pivots.len() < needed {
            return Vec::new();
        }
        let measured: Vec<&Pivot> = pivots.iter().skip(pivots.len() - needed).collect();
        // `zero` is the price at ratio 0 and `span` the move from 0 to 1.
        let (anchor, zero, span) = match self.mode {
            FibMode::Retracement => {
                let (start, end) = if self.reverse {
                    (measured[1].price, measured[0].price)
                } else {
                    (measured[0].price, measured[1].price)
                };
                (measured[0], end, start - end)
            }
            FibMode::Extension => {
                let leg = measured[1].price - measured[0].price;
                let last = measured[2];
                if self.reverse {
                    (last, last.price + leg, -leg)
                } else {
                    (last, last.price, leg)
                }
            }
        };
        let from_ms = anchor.time_ms;
        let to_ms = last_time_ms.max(from_ms);
        let extend = (self.extend_left, self.extend_right);
        let mut drawings = Vec::new();
        let mut previous_price = None;
        for (&(_, _, ratio, level_color), _) in FIB_LEVELS
            .iter()
            .zip(self.shown)
            .filter(|(_, shown)| *shown)
        {
            let price = zero + span * ratio;
            if self.background
                && let Some(previous_price) = previous_price
            {
                let (top, bottom) = if price >= previous_price {
                    (price, previous_price)
                } else {
                    (previous_price, price)
                };
                drawings.push(extended(
                    Drawing::Fill {
                        from_ms,
                        to_ms,
                        upper_from: top,
                        upper_to: top,
                        lower_from: bottom,
                        lower_to: bottom,
                        extend_left: false,
                        extend_right: false,
                        color: translucent(level_color),
                    },
                    extend,
                ));
            }
            previous_price = Some(price);
            drawings.push(extended(
                segment(
                    (from_ms, price),
                    (to_ms, price),
                    level_color,
                    1,
                    LineStyle::Solid,
                ),
                extend,
            ));
            let text = self.label_text(ratio, price);
            if !text.is_empty() {
                let (time_ms, side_x) = if self.labels_left {
                    (from_ms, -1)
                } else {
                    (to_ms, 1)
                };
                drawings.push(Drawing::SideLabel {
                    time_ms,
                    price,
                    text,
                    color: level_color,
                    side_x,
                    side_y: 0,
                });
            }
        }
        for pair in measured.windows(2) {
            drawings.push(segment(
                (pair[0].time_ms, pair[0].price),
                (pair[1].time_ms, pair[1].price),
                LEG_COLOR,
                1,
                LineStyle::Dashed,
            ));
        }
        drawings
    }
}

/// Returns an Auto Fib study in `mode` from `params`.
fn auto_fib(params: &Params, mode: FibMode) -> Box<dyn Study> {
    let mut shown = [true; FIB_LEVELS.len()];
    for (level_shown, (id, _, _, _)) in shown.iter_mut().zip(FIB_LEVELS) {
        *level_shown = params.bool(id);
    }
    Box::new(AutoFib {
        engine: SwingEngine::new(params.float("dev"), params.len("depth"), 3),
        mode,
        reverse: params.bool("reverse"),
        extend_left: params.bool("extend_left"),
        extend_right: params.bool("extend_right"),
        show_prices: params.bool("prices"),
        show_levels: params.bool("levels"),
        percent_levels: params.text("levels_format") == "Percent",
        labels_left: params.text("labels_pos") == "Left",
        background: params.bool("background"),
        shown,
        last_time_ms: None,
    })
}

/// Creates an Auto Fib Retracement from `params`; `context` is unused.
fn create_auto_fib(params: &Params, _context: &Context) -> Box<dyn Study> {
    auto_fib(params, FibMode::Retracement)
}

/// Creates an Auto Fib Extension from `params`; `context` is unused.
fn create_auto_fib_ext(params: &Params, _context: &Context) -> Box<dyn Study> {
    auto_fib(params, FibMode::Extension)
}

/// Returns the inputs shared by both Auto Fib studies.
fn fib_inputs() -> Vec<InputSpec> {
    let mut inputs = vec![
        float("dev", "Deviation", 3.0, 0.00001, 100.0, 0.5),
        int("depth", "Depth", 10, 2, 500),
        flag("reverse", "Reverse", false),
        flag("extend_left", "Extend left", false),
        flag("extend_right", "Extend right", true),
        flag("prices", "Prices", true),
        flag("levels", "Levels", true),
        choice(
            "levels_format",
            "Levels format",
            "Values",
            &["Values", "Percent"],
        ),
        choice("labels_pos", "Labels position", "Left", &["Left", "Right"]),
        flag("background", "Background", true),
    ];
    inputs.extend(
        FIB_LEVELS
            .iter()
            .map(|&(id, title, _, _)| flag(id, title, true).in_group("Levels")),
    );
    inputs
}

// ------------------------------------------------------------------ Pivot Points Standard

/// Pivot point formula options, in menu order.
const PIVOT_TYPES: &[&str] = &[
    "Traditional",
    "Fibonacci",
    "Woodie",
    "Classic",
    "DM",
    "Camarilla",
];

/// Anchor timeframe options, in menu order.
const PIVOT_TIMEFRAMES: &[&str] = &["Auto", "Daily", "Weekly", "Monthly", "Quarterly", "Yearly"];

/// One minute in milliseconds.
const MINUTE_MS: i64 = 60_000;
/// One day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// Pivot point formula family.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PivotKind {
    /// Floor-trader pivots with five resistance and support levels.
    Traditional,
    /// Pivot plus Fibonacci fractions of the previous range.
    Fibonacci,
    /// Pivot weighted toward the current period's open.
    Woodie,
    /// Pivot plus whole multiples of the previous range.
    Classic,
    /// Tom DeMark's pivots, which depend on the previous close against its open.
    DeMark,
    /// Levels from the previous close in twelfths of 1.1 ranges.
    Camarilla,
}

impl PivotKind {
    /// Returns the kind named `name` in [`PIVOT_TYPES`], or Traditional.
    fn from_name(name: &str) -> Self {
        match name {
            "Fibonacci" => Self::Fibonacci,
            "Woodie" => Self::Woodie,
            "Classic" => Self::Classic,
            "DM" => Self::DeMark,
            "Camarilla" => Self::Camarilla,
            _ => Self::Traditional,
        }
    }
}

/// Calendar period whose previous values give the pivot levels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Anchor {
    /// A calendar day.
    Daily,
    /// A week starting on Monday.
    Weekly,
    /// A calendar month.
    Monthly,
    /// A calendar quarter.
    Quarterly,
    /// A calendar year.
    Yearly,
}

impl Anchor {
    /// Returns the anchor named `name` in [`PIVOT_TIMEFRAMES`], choosing one
    /// from the bar width `interval_ms` for "Auto".
    fn resolve(name: &str, interval_ms: i64) -> Self {
        match name {
            "Daily" => Self::Daily,
            "Weekly" => Self::Weekly,
            "Monthly" => Self::Monthly,
            "Quarterly" => Self::Quarterly,
            "Yearly" => Self::Yearly,
            _ => Self::auto(interval_ms),
        }
    }

    /// Returns the automatic anchor for bars `interval_ms` wide, following
    /// the charting-platform convention: daily up to 15 minutes, weekly for
    /// other intraday bars, monthly for daily bars, and yearly for weekly,
    /// monthly or irregular bars.
    fn auto(interval_ms: i64) -> Self {
        match interval_ms {
            width if width <= 0 => Self::Yearly,
            width if width <= 15 * MINUTE_MS => Self::Daily,
            width if width < DAY_MS => Self::Weekly,
            width if width < 7 * DAY_MS => Self::Monthly,
            _ => Self::Yearly,
        }
    }

    /// Returns the bounds `[start_ms, end_ms)` of the period holding
    /// `time_ms` in `time_zone`, or `None` outside the supported calendar.
    fn bounds(self, time_ms: i64, time_zone: &TimeZone) -> Option<(i64, i64)> {
        let date = Timestamp::from_millisecond(time_ms)
            .ok()?
            .to_zoned(time_zone.clone())
            .date();
        let (start, length): (Date, Span) = match self {
            Self::Daily => (date, 1.day()),
            Self::Weekly => {
                let back = i64::from(date.weekday().to_monday_zero_offset());
                (date.checked_sub(back.days()).ok()?, 1.week())
            }
            Self::Monthly => (date.first_of_month(), 1.month()),
            Self::Quarterly => {
                let month = (date.month() - 1) / 3 * 3 + 1;
                (Date::new(date.year(), month, 1).ok()?, 3.months())
            }
            Self::Yearly => (date.first_of_year(), 1.year()),
        };
        let end = start.checked_add(length).ok()?;
        let to_ms = |day: Date| {
            day.to_zoned(time_zone.clone())
                .ok()
                .map(|zoned| zoned.timestamp().as_millisecond())
        };
        Some((to_ms(start)?, to_ms(end)?))
    }
}

/// Open, high, low and close of one anchor period.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PeriodPrices {
    /// Period start in UTC epoch milliseconds.
    start_ms: i64,
    /// First open.
    open: f64,
    /// Highest high.
    high: f64,
    /// Lowest low.
    low: f64,
    /// Latest close.
    close: f64,
}

/// Named pivot levels, such as `("P", 101.5)`, pivot first then resistance
/// and support pairs outward.
type Levels = Vec<(&'static str, f64)>;

/// Returns the `kind` levels for a period from the `previous` period's prices
/// and the new period's `current_open`.
fn pivot_levels(kind: PivotKind, previous: &PeriodPrices, current_open: f64) -> Levels {
    let PeriodPrices {
        open,
        high,
        low,
        close,
        ..
    } = *previous;
    let range = high - low;
    let typical = (high + low + close) / 3.0;
    match kind {
        PivotKind::Traditional => {
            let pivot = typical;
            vec![
                ("P", pivot),
                ("R1", 2.0 * pivot - low),
                ("S1", 2.0 * pivot - high),
                ("R2", pivot + range),
                ("S2", pivot - range),
                ("R3", high + 2.0 * (pivot - low)),
                ("S3", low - 2.0 * (high - pivot)),
                ("R4", 3.0 * pivot + (high - 3.0 * low)),
                ("S4", 3.0 * pivot - (3.0 * high - low)),
                ("R5", 4.0 * pivot + (high - 4.0 * low)),
                ("S5", 4.0 * pivot - (4.0 * high - low)),
            ]
        }
        PivotKind::Fibonacci => {
            let pivot = typical;
            vec![
                ("P", pivot),
                ("R1", pivot + 0.382 * range),
                ("S1", pivot - 0.382 * range),
                ("R2", pivot + 0.618 * range),
                ("S2", pivot - 0.618 * range),
                ("R3", pivot + range),
                ("S3", pivot - range),
            ]
        }
        PivotKind::Woodie => {
            let pivot = (high + low + 2.0 * current_open) / 4.0;
            let r3 = high + 2.0 * (pivot - low);
            let s3 = low - 2.0 * (high - pivot);
            vec![
                ("P", pivot),
                ("R1", 2.0 * pivot - low),
                ("S1", 2.0 * pivot - high),
                ("R2", pivot + range),
                ("S2", pivot - range),
                ("R3", r3),
                ("S3", s3),
                ("R4", r3 + range),
                ("S4", s3 - range),
            ]
        }
        PivotKind::Classic => {
            let pivot = typical;
            vec![
                ("P", pivot),
                ("R1", 2.0 * pivot - low),
                ("S1", 2.0 * pivot - high),
                ("R2", pivot + range),
                ("S2", pivot - range),
                ("R3", pivot + 2.0 * range),
                ("S3", pivot - 2.0 * range),
                ("R4", pivot + 3.0 * range),
                ("S4", pivot - 3.0 * range),
            ]
        }
        PivotKind::DeMark => {
            let x = if close < open {
                high + 2.0 * low + close
            } else if close > open {
                2.0 * high + low + close
            } else {
                high + low + 2.0 * close
            };
            vec![
                ("P", x / 4.0),
                ("R1", x / 2.0 - low),
                ("S1", x / 2.0 - high),
            ]
        }
        PivotKind::Camarilla => {
            let step = 1.1 * range;
            let (r3, s3) = (close + step / 4.0, close - step / 4.0);
            let (r4, s4) = (close + step / 2.0, close - step / 2.0);
            vec![
                ("P", typical),
                ("R1", close + step / 12.0),
                ("S1", close - step / 12.0),
                ("R2", close + step / 6.0),
                ("S2", close - step / 6.0),
                ("R3", r3),
                ("S3", s3),
                ("R4", r4),
                ("S4", s4),
                ("R5", r4 + 1.168 * (r4 - r3)),
                ("S5", s4 - 1.168 * (s3 - s4)),
            ]
        }
    }
}

/// Levels drawn across one anchor period.
#[derive(Clone, Debug, PartialEq)]
struct PivotPeriod {
    /// Period start in UTC epoch milliseconds.
    from_ms: i64,
    /// Next period's start in UTC epoch milliseconds.
    to_ms: i64,
    /// Levels from the period before.
    levels: Levels,
}

/// Pivot Points Standard: support and resistance levels per anchor period.
#[derive(Clone)]
struct PivotPoints {
    /// Formula family.
    kind: PivotKind,
    /// Anchor period.
    anchor: Anchor,
    /// Exchange time zone bounding periods.
    time_zone: TimeZone,
    /// Most periods drawn.
    back: usize,
    /// Whether labels show level names.
    show_labels: bool,
    /// Whether labels show level prices.
    show_prices: bool,
    /// Whether labels sit left of the period rather than right.
    labels_left: bool,
    /// Line width in pixels.
    width: u8,
    /// Line and label color.
    color: Rgba,
    /// Prices of the period in progress.
    current: Option<PeriodPrices>,
    /// Latest periods with levels, oldest first.
    periods: VecDeque<PivotPeriod>,
}

impl PivotPoints {
    /// Returns the label text of level `name` at `price`, or an empty string
    /// when neither names nor prices are shown.
    fn label_text(&self, name: &str, price: f64) -> String {
        match (self.show_labels, self.show_prices) {
            (true, true) => format!("{name} ({})", price_text(price)),
            (true, false) => name.to_owned(),
            (false, true) => format!("({})", price_text(price)),
            (false, false) => String::new(),
        }
    }
}

impl Study for PivotPoints {
    /// Folds `bar` into its period and, on a new period, derives the
    /// period's levels from the one before; plots no series.
    fn update(&mut self, bar: &Bar) -> Step {
        let Some((start_ms, end_ms)) = self.anchor.bounds(bar.time_ms, &self.time_zone) else {
            return Step::default();
        };
        match &mut self.current {
            Some(period) if period.start_ms == start_ms => {
                period.high = period.high.max(bar.high);
                period.low = period.low.min(bar.low);
                period.close = bar.close;
            }
            current => {
                if let Some(previous) = current.take() {
                    self.periods.push_back(PivotPeriod {
                        from_ms: start_ms,
                        to_ms: end_ms,
                        levels: pivot_levels(self.kind, &previous, bar.open),
                    });
                    while self.periods.len() > self.back {
                        self.periods.pop_front();
                    }
                }
                *current = Some(PeriodPrices {
                    start_ms,
                    open: bar.open,
                    high: bar.high,
                    low: bar.low,
                    close: bar.close,
                });
            }
        }
        Step::default()
    }

    clone_checkpoint!();

    /// Returns each level across its period with a label beside it.
    fn drawings(&self) -> Vec<Drawing> {
        let mut drawings = Vec::new();
        for period in &self.periods {
            for &(name, price) in &period.levels {
                drawings.push(segment(
                    (period.from_ms, price),
                    (period.to_ms, price),
                    self.color,
                    self.width,
                    LineStyle::Solid,
                ));
                let text = self.label_text(name, price);
                if !text.is_empty() {
                    let (time_ms, side_x) = if self.labels_left {
                        (period.from_ms, -1)
                    } else {
                        (period.to_ms, 1)
                    };
                    drawings.push(Drawing::SideLabel {
                        time_ms,
                        price,
                        text,
                        color: self.color,
                        side_x,
                        side_y: 0,
                    });
                }
            }
        }
        drawings
    }
}

/// Creates Pivot Points Standard from `params`, bounding periods in the
/// `context` time zone and resolving "Auto" from its bar width.
fn create_pivots_std(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(PivotPoints {
        kind: PivotKind::from_name(params.text("type")),
        anchor: Anchor::resolve(params.text("tf"), context.interval_ms),
        time_zone: context.time_zone.clone(),
        back: params.len("back"),
        show_labels: params.bool("labels"),
        show_prices: params.bool("prices"),
        labels_left: params.text("labels_pos") == "Left",
        width: u8::try_from(params.int("width")).unwrap_or(1),
        color: params.color("color"),
        current: None,
        periods: VecDeque::new(),
    })
}

// ------------------------------------------------------------------ Linear Regression Channel

/// One bar of the regression window.
#[derive(Clone, Copy, Debug)]
struct ChannelBar {
    /// Bar start time in UTC epoch milliseconds.
    time_ms: i64,
    /// Selected source value.
    value: f64,
    /// Bar high.
    high: f64,
    /// Bar low.
    low: f64,
}

/// A least-squares fit over the regression window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ChannelFit {
    /// Fitted value at the oldest bar.
    start: f64,
    /// Fitted value at the newest bar.
    end: f64,
    /// Standard deviation of the residuals with `n - 1` degrees of freedom.
    stdev: f64,
    /// Largest distance of a high above the fit.
    up_deviation: f64,
    /// Largest distance of a low below the fit.
    down_deviation: f64,
    /// Pearson correlation between the source and the fitted values.
    pearson: f64,
}

/// Returns the least-squares fit over `window` (oldest first), or `None`
/// with fewer than two bars or a non-finite result.
fn fit_channel(window: &VecDeque<ChannelBar>) -> Option<ChannelFit> {
    let n = window.len();
    if n < 2 {
        return None;
    }
    let count = n as f64;
    // Abscissae count bars back from the newest, starting at 1, as in the
    // published script; the slope is therefore per bar into the past.
    let (mut sum_x, mut sum_y, mut sum_xx, mut sum_xy) = (0.0, 0.0, 0.0, 0.0);
    for (back, bar) in window.iter().rev().enumerate() {
        let x = back as f64 + 1.0;
        sum_x += x;
        sum_y += bar.value;
        sum_xx += x * x;
        sum_xy += x * bar.value;
    }
    let slope = (count * sum_xy - sum_x * sum_y) / (count * sum_xx - sum_x * sum_x);
    let average = sum_y / count;
    let end = average - slope * sum_x / count + slope;
    let start = end + slope * (count - 1.0);
    let middle = end + slope * (count - 1.0) / 2.0;
    let (mut up_deviation, mut down_deviation) = (0.0_f64, 0.0_f64);
    let (mut residuals, mut source_spread, mut fit_spread, mut covariance) = (0.0, 0.0, 0.0, 0.0);
    let mut fitted = end;
    for bar in window.iter().rev() {
        up_deviation = up_deviation.max(bar.high - fitted);
        down_deviation = down_deviation.max(fitted - bar.low);
        let residual = bar.value - fitted;
        residuals += residual * residual;
        let source_offset = bar.value - average;
        let fit_offset = fitted - middle;
        source_spread += source_offset * source_offset;
        fit_spread += fit_offset * fit_offset;
        covariance += source_offset * fit_offset;
        fitted += slope;
    }
    let stdev = (residuals / (count - 1.0)).sqrt();
    let pearson = if source_spread == 0.0 || fit_spread == 0.0 {
        0.0
    } else {
        covariance / (source_spread * fit_spread).sqrt()
    };
    let fit = ChannelFit {
        start,
        end,
        stdev,
        up_deviation,
        down_deviation,
        pearson,
    };
    [start, end, stdev, up_deviation, down_deviation, pearson]
        .iter()
        .all(|value| value.is_finite())
        .then_some(fit)
}

/// Returns `value` with up to sixteen decimals, trailing zeros trimmed.
fn pearson_text(value: f64) -> String {
    let fixed = format!("{value:.16}");
    let trimmed = trim_fraction(&fixed);
    if trimmed == "-0" {
        "0".into()
    } else {
        trimmed.into()
    }
}

/// Linear Regression Channel over the latest `length` bars.
#[derive(Clone)]
struct LinregChannel {
    /// Bars in the fit.
    length: usize,
    /// Source fitted.
    source: PriceSource,
    /// Upper offset in standard deviations, or `None` for the largest high
    /// above the fit.
    upper_multiplier: Option<f64>,
    /// Lower offset in standard deviations, or `None` for the largest low
    /// below the fit.
    lower_multiplier: Option<f64>,
    /// Whether a label shows Pearson's R below the channel's start.
    show_pearson: bool,
    /// Whether the lines and fills extend to the left edge.
    extend_left: bool,
    /// Whether the lines and fills extend to the right edge.
    extend_right: bool,
    /// Upper fill color; its opaque form strokes the upper line.
    upper_color: Rgba,
    /// Lower fill color; its opaque form strokes the base and lower lines.
    lower_color: Rgba,
    /// The latest `length` bars, oldest first.
    window: VecDeque<ChannelBar>,
}

impl Study for LinregChannel {
    /// Adds `bar` to the regression window; plots no series.
    fn update(&mut self, bar: &Bar) -> Step {
        if self.window.len() == self.length {
            self.window.pop_front();
        }
        self.window.push_back(ChannelBar {
            time_ms: bar.time_ms,
            value: self.source.of(bar),
            high: bar.high,
            low: bar.low,
        });
        Step::default()
    }

    clone_checkpoint!();

    /// Returns the channel fills, the base, upper and lower lines and the
    /// optional Pearson's R label once the window is full.
    fn drawings(&self) -> Vec<Drawing> {
        if self.window.len() < self.length {
            return Vec::new();
        }
        let (Some(first), Some(last), Some(fit)) = (
            self.window.front(),
            self.window.back(),
            fit_channel(&self.window),
        ) else {
            return Vec::new();
        };
        let (from_ms, to_ms) = (first.time_ms, last.time_ms);
        let up = self
            .upper_multiplier
            .map_or(fit.up_deviation, |multiplier| multiplier * fit.stdev);
        let down = self
            .lower_multiplier
            .map_or(fit.down_deviation, |multiplier| multiplier * fit.stdev);
        let extend = (self.extend_left, self.extend_right);
        let fill = |upper: (f64, f64), lower: (f64, f64), color: Rgba| {
            extended(
                Drawing::Fill {
                    from_ms,
                    to_ms,
                    upper_from: upper.0,
                    upper_to: upper.1,
                    lower_from: lower.0,
                    lower_to: lower.1,
                    extend_left: false,
                    extend_right: false,
                    color,
                },
                extend,
            )
        };
        let line = |offset: f64, color: Rgba| {
            extended(
                segment(
                    (from_ms, fit.start + offset),
                    (to_ms, fit.end + offset),
                    opaque(color),
                    1,
                    LineStyle::Solid,
                ),
                extend,
            )
        };
        let base = (fit.start, fit.end);
        let mut drawings = vec![
            fill((base.0 + up, base.1 + up), base, self.upper_color),
            fill(base, (base.0 - down, base.1 - down), self.lower_color),
            line(0.0, self.lower_color),
            line(up, self.upper_color),
            line(-down, self.lower_color),
        ];
        if self.show_pearson {
            drawings.push(Drawing::SideLabel {
                time_ms: from_ms,
                price: fit.start - down,
                text: pearson_text(fit.pearson),
                color: opaque(self.upper_color),
                side_x: 0,
                side_y: -1,
            });
        }
        drawings
    }
}

/// Creates a Linear Regression Channel from `params`; `context` is unused.
fn create_linreg_channel(params: &Params, _context: &Context) -> Box<dyn Study> {
    let length = params.len("length");
    Box::new(LinregChannel {
        length,
        source: params.source("source"),
        upper_multiplier: params.bool("use_up").then(|| params.float("up")),
        lower_multiplier: params.bool("use_dn").then(|| params.float("dn")),
        show_pearson: params.bool("pearson"),
        extend_left: params.bool("extend_left"),
        extend_right: params.bool("extend_right"),
        upper_color: params.color("upper"),
        lower_color: params.color("lower"),
        window: VecDeque::with_capacity(length),
    })
}

// ------------------------------------------------------------------ registry

/// Returns an overlay declaration with `inputs` and no plots.
fn drawing_spec(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    inputs: Vec<InputSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        // OpenTern lists its drawn studies under Trend.
        category: Category::Trend,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs,
        plots: Vec::new(),
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    let channel = "Channel settings";
    let display = "Display settings";
    vec![
        Builtin {
            spec: drawing_spec(
                "zigzag",
                "Zig Zag",
                "ZigZag",
                vec![
                    float(
                        "dev",
                        "Price deviation for reversals (%)",
                        5.0,
                        0.00001,
                        100.0,
                        0.5,
                    ),
                    int("depth", "Pivot legs", 10, 2, 500),
                    color("color", "Line color", ZIGZAG_COLOR),
                    flag("extend", "Extend to last bar", true),
                    flag("show_price", "Display reversal price", true),
                    flag("show_vol", "Display cumulative volume", true),
                    flag("show_change", "Display reversal price change", true),
                    choice("diff", "Difference", "Absolute", &["Absolute", "Percent"]),
                ],
            ),
            create: create_zigzag,
        },
        Builtin {
            spec: drawing_spec("auto_fib", "Auto Fib Retracement", "Auto Fib", fib_inputs()),
            create: create_auto_fib,
        },
        Builtin {
            spec: drawing_spec(
                "auto_fib_ext",
                "Auto Fib Extension",
                "Auto Fib Ext",
                fib_inputs(),
            ),
            create: create_auto_fib_ext,
        },
        Builtin {
            spec: drawing_spec(
                "pivots_std",
                "Pivot Points Standard",
                "Pivots",
                vec![
                    choice("type", "Type", "Traditional", PIVOT_TYPES),
                    choice("tf", "Pivots timeframe", "Auto", PIVOT_TIMEFRAMES),
                    int("back", "Number of pivots back", 15, 1, 5000),
                    flag("labels", "Show labels", true),
                    flag("prices", "Show prices", true),
                    choice("labels_pos", "Labels position", "Left", &["Left", "Right"]),
                    int("width", "Line width", 1, 1, 10),
                    color("color", "Color", PIVOT_COLOR),
                ],
            ),
            create: create_pivots_std,
        },
        Builtin {
            spec: drawing_spec(
                "linreg_channel",
                "Linear Regression Channel",
                "LinReg",
                vec![
                    length(100),
                    source("close"),
                    flag("use_up", "Upper deviation", true).in_group(channel),
                    float("up", "Upper multiplier", 2.0, 0.0, 100.0, 0.1).in_group(channel),
                    flag("use_dn", "Lower deviation", true).in_group(channel),
                    float("dn", "Lower multiplier", 2.0, 0.0, 100.0, 0.1).in_group(channel),
                    flag("pearson", "Show Pearson's R", true).in_group(display),
                    flag("extend_left", "Extend lines left", false).in_group(display),
                    flag("extend_right", "Extend lines right", true).in_group(display),
                    color("upper", "Upper color", translucent(CHANNEL_UPPER)),
                    color("lower", "Lower color", translucent(CHANNEL_LOWER)),
                ],
            ),
            create: create_linreg_channel,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::families::testing::{MINUTE_MS, assert_close, run};
    use crate::study::run_batch;

    /// Start of the generated test bars: 2024-01-01T00:00Z, a Monday.
    const START_MS: i64 = 1_704_067_200_000;
    /// One hour in milliseconds.
    const HOUR_MS: i64 = 3_600_000;

    /// Returns one-minute bars whose open and close are each of `path`, with
    /// high half a point above, low half a point below and volume 10.
    fn path_bars(path: &[f64]) -> Vec<Bar> {
        path.iter()
            .enumerate()
            .map(|(index, &price)| {
                Bar::new(
                    START_MS + index as i64 * MINUTE_MS,
                    price,
                    price + 0.5,
                    price - 0.5,
                    price,
                    10.0,
                )
            })
            .collect()
    }

    /// Returns the time of test bar `index`.
    fn minute(index: i64) -> i64 {
        START_MS + index * MINUTE_MS
    }

    /// Returns a path with swing high 110 at bar 4, swing low 95 at bar 8 and
    /// swing high 105 at bar 12, confirmed two bars later each.
    fn three_swings() -> Vec<f64> {
        vec![
            100.0, 101.0, 102.0, 103.0, 110.0, 103.0, 102.0, 101.0, 95.0, 96.0, 97.0, 98.0, 105.0,
            104.0, 103.0,
        ]
    }

    /// Returns a one-minute UTC test context.
    fn minute_context() -> Context {
        Context {
            interval_ms: MINUTE_MS,
            ..Context::default()
        }
    }

    /// Returns the drawings of `id` over `bars` with `overrides` in `context`.
    fn drawn(
        id: &str,
        overrides: &[(&str, Value)],
        bars: &[Bar],
        context: &Context,
    ) -> Vec<Drawing> {
        let builtin = crate::by_id(id).expect("registered built-in");
        run_batch(builtin, overrides, context, bars)
            .expect("valid test overrides")
            .drawings
    }

    /// Asserts that streaming `id` over `bars`, with a provisional update of
    /// a disturbed copy of each bar on a checkpoint first, draws after every
    /// bar exactly what a batch run over the bars so far draws.
    fn assert_streamed_drawings_match(
        id: &str,
        overrides: &[(&str, Value)],
        bars: &[Bar],
        context: &Context,
    ) {
        let builtin = crate::by_id(id).expect("registered built-in");
        let mut study = builtin
            .instantiate(overrides, context)
            .expect("valid test overrides");
        for (index, bar) in bars.iter().enumerate() {
            let mut provisional = study.checkpoint();
            let mut wobble = *bar;
            wobble.high += 3.0;
            wobble.low -= 3.0;
            wobble.close += 0.5;
            provisional.update(&wobble);
            let _ = provisional.drawings();
            study.update(bar);
            assert_eq!(
                study.drawings(),
                drawn(id, overrides, &bars[..=index], context),
                "`{id}` after bar {index}"
            );
        }
    }

    /// Returns the segments among `drawings` as start and end points.
    fn segments(drawings: &[Drawing]) -> Vec<((i64, f64), (i64, f64))> {
        drawings
            .iter()
            .filter_map(|drawing| match drawing {
                Drawing::Segment {
                    from_ms,
                    from_price,
                    to_ms,
                    to_price,
                    ..
                } => Some(((*from_ms, *from_price), (*to_ms, *to_price))),
                _ => None,
            })
            .collect()
    }

    /// Returns the text of every label among `drawings`.
    fn label_texts(drawings: &[Drawing]) -> Vec<String> {
        drawings
            .iter()
            .filter_map(|drawing| match drawing {
                Drawing::SideLabel { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Checks that exactly this family's IDs are registered, as drawing
    /// overlays listed under Trend like OpenTern's.
    #[test]
    fn registers_exactly_the_drawn_ids() {
        let mut ids: Vec<&str> = builtins().iter().map(|builtin| builtin.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "auto_fib",
                "auto_fib_ext",
                "linreg_channel",
                "pivots_std",
                "zigzag"
            ]
        );
        for id in ids {
            let builtin = crate::by_id(id).expect("registered built-in");
            assert_eq!(builtin.spec.category, Category::Trend);
            assert_eq!(builtin.spec.placement, Placement::Overlay);
            assert!(builtin.spec.plots.is_empty());
            assert!(run(id, &[], &path_bars(&three_swings())).plots.is_empty());
        }
    }

    /// Checks price and volume label formatting.
    #[test]
    fn formats_prices_and_volumes() {
        assert_eq!(price_text(1_234_567.891), "1,234,567.89");
        assert_eq!(price_text(-0.5), "-0.5");
        assert_eq!(price_text(101.666_666), "101.6667");
        assert_eq!(price_text(-0.000_000_1), "0");
        assert_eq!(price_text(f64::NAN), "\u{2014}");
        assert_eq!(volume_text(150.0), "150");
        assert_eq!(volume_text(12_345.0), "12.35K");
        assert_eq!(volume_text(2_000_000.0), "2M");
        assert_eq!(pearson_text(1.0), "1");
        assert_eq!(pearson_text(-0.0), "0");
    }

    /// Checks Zig Zag pivots, legs, extension and labels on a known path.
    #[test]
    fn zigzag_joins_confirmed_swings() {
        let bars = path_bars(&three_swings());
        let overrides = [("depth", 4.into())];
        let drawings = drawn("zigzag", &overrides, &bars, &minute_context());
        assert_eq!(
            segments(&drawings),
            [
                ((minute(4), 110.5), (minute(8), 94.5)),
                ((minute(8), 94.5), (minute(12), 105.5)),
                ((minute(12), 105.5), (minute(14), 103.0)),
            ]
        );
        assert_eq!(
            label_texts(&drawings),
            ["110.5", "94.5 (-16)\n40", "105.5 (+11)\n40"]
        );
        let sides: Vec<(i8, i8)> = drawings
            .iter()
            .filter_map(|drawing| match drawing {
                Drawing::SideLabel { side_x, side_y, .. } => Some((*side_x, *side_y)),
                _ => None,
            })
            .collect();
        assert_eq!(sides, [(0, 1), (0, -1), (0, 1)]);
        assert!(drawings.iter().all(|drawing| !matches!(
            drawing,
            Drawing::Segment { width, .. } if *width != 2
        )));
        let percent = drawn(
            "zigzag",
            &[
                ("depth", 4.into()),
                ("diff", "Percent".into()),
                ("show_vol", false.into()),
                ("extend", false.into()),
            ],
            &bars,
            &minute_context(),
        );
        assert_eq!(
            label_texts(&percent),
            ["110.5", "94.5 (-14.48%)", "105.5 (+11.64%)"]
        );
        assert_eq!(segments(&percent).len(), 2);
        let no_price = drawn(
            "zigzag",
            &[("depth", 4.into()), ("show_price", false.into())],
            &bars,
            &minute_context(),
        );
        assert_eq!(label_texts(&no_price), ["(-16)\n40", "(+11)\n40"]);
        assert_streamed_drawings_match("zigzag", &overrides, &bars, &minute_context());
    }

    /// Checks that a move below the deviation is no turn and that a further
    /// swing in the same direction replaces the last pivot.
    #[test]
    fn zigzag_turns_only_past_the_deviation() {
        let overrides = [("depth", 4.into()), ("dev", 20.0.into())];
        let small_turn = drawn(
            "zigzag",
            &overrides,
            &path_bars(&three_swings()),
            &minute_context(),
        );
        assert_eq!(label_texts(&small_turn), ["110.5"]);
        assert_eq!(
            segments(&small_turn),
            [((minute(4), 110.5), (minute(14), 103.0))]
        );
        let mut higher = three_swings();
        higher[12] = 115.0;
        let bars = path_bars(&higher);
        let replaced = drawn("zigzag", &overrides, &bars, &minute_context());
        assert_eq!(label_texts(&replaced), ["115.5"]);
        assert_eq!(
            segments(&replaced),
            [((minute(12), 115.5), (minute(14), 103.0))]
        );
        assert_streamed_drawings_match("zigzag", &overrides, &bars, &minute_context());
    }

    /// Checks that Zig Zag draws nothing before a pivot can be confirmed or
    /// on a flat series.
    #[test]
    fn zigzag_draws_nothing_without_pivots() {
        let context = minute_context();
        let overrides = [("depth", 4.into())];
        let few = path_bars(&three_swings()[..4]);
        assert!(drawn("zigzag", &overrides, &few, &context).is_empty());
        let flat = path_bars(&[100.0; 20]);
        assert!(drawn("zigzag", &overrides, &flat, &context).is_empty());
        assert!(drawn("auto_fib", &overrides, &flat, &context).is_empty());
        assert!(drawn("auto_fib_ext", &overrides, &flat, &context).is_empty());
        assert_streamed_drawings_match("zigzag", &overrides, &flat, &context);
    }

    /// Returns the flat level prices among `drawings`, in drawing order.
    fn level_prices(drawings: &[Drawing]) -> Vec<f64> {
        segments(drawings)
            .into_iter()
            .filter(|(from, to)| from.1 == to.1)
            .map(|(from, _)| from.1)
            .collect()
    }

    /// Checks Auto Fib Retracement anchors, levels, labels, fills and legs.
    #[test]
    fn auto_fib_retraces_the_last_leg() {
        let bars = path_bars(&three_swings());
        let context = minute_context();
        let overrides = [("depth", 4.into())];
        let drawings = drawn("auto_fib", &overrides, &bars, &context);
        // Leg 94.5 -> 105.5: 0 at its end, 1 at its start.
        let expected: Vec<f64> = FIB_LEVELS
            .iter()
            .map(|level| 105.5 - 11.0 * level.2)
            .collect();
        let prices = level_prices(&drawings);
        assert_close(&prices[..11], &expected);
        assert_eq!(
            segments(&drawings)[0],
            ((minute(8), 105.5), (minute(14), 105.5))
        );
        let labels = label_texts(&drawings);
        assert_eq!(labels.len(), 11);
        assert!(labels.contains(&"0.618 (98.702)".to_owned()), "{labels:?}");
        assert!(labels.contains(&"1 (94.5)".to_owned()), "{labels:?}");
        let fills = drawings
            .iter()
            .filter(|drawing| matches!(drawing, Drawing::Fill { .. }))
            .count();
        assert_eq!(fills, 10);
        assert!(drawings.iter().any(|drawing| matches!(
            drawing,
            Drawing::Segment {
                extend_left: false,
                extend_right: true,
                width: 1,
                ..
            }
        )));
        let legs: Vec<_> = drawings
            .iter()
            .filter(|drawing| {
                matches!(
                    drawing,
                    Drawing::Segment {
                        style: LineStyle::Dashed,
                        ..
                    }
                )
            })
            .cloned()
            .collect();
        assert_eq!(segments(&legs), [((minute(8), 94.5), (minute(12), 105.5))]);
        assert!(drawings.iter().any(|drawing| matches!(
            drawing,
            Drawing::SideLabel { time_ms, side_x: -1, .. } if *time_ms == minute(8)
        )));
        assert_streamed_drawings_match("auto_fib", &overrides, &bars, &context);
    }

    /// Checks reversed, percent-labelled, right-placed and filtered levels.
    #[test]
    fn auto_fib_options_change_levels_and_labels() {
        let bars = path_bars(&three_swings());
        let context = minute_context();
        let reversed = drawn(
            "auto_fib",
            &[
                ("depth", 4.into()),
                ("reverse", true.into()),
                ("levels_format", "Percent".into()),
                ("labels_pos", "Right".into()),
                ("background", false.into()),
                ("extend_left", true.into()),
            ],
            &bars,
            &context,
        );
        assert_close(&level_prices(&reversed)[..3], &[94.5, 97.096, 98.702]);
        assert!(label_texts(&reversed).contains(&"61.8% (101.298)".to_owned()));
        assert!(
            reversed
                .iter()
                .all(|drawing| !matches!(drawing, Drawing::Fill { .. }))
        );
        assert!(reversed.iter().any(|drawing| matches!(
            drawing,
            Drawing::SideLabel { time_ms, side_x: 1, .. } if *time_ms == minute(14)
        )));
        assert!(reversed.iter().any(|drawing| matches!(
            drawing,
            Drawing::Segment {
                extend_left: true,
                extend_right: true,
                ..
            }
        )));
        let sparse = drawn(
            "auto_fib",
            &[
                ("depth", 4.into()),
                ("prices", false.into()),
                ("l0236", false.into()),
                ("l2618", false.into()),
            ],
            &bars,
            &context,
        );
        assert_eq!(
            label_texts(&sparse),
            [
                "0", "0.382", "0.5", "0.618", "0.786", "1", "1.618", "3.618", "4.236"
            ]
        );
        let unlabelled = drawn(
            "auto_fib",
            &[
                ("depth", 4.into()),
                ("prices", false.into()),
                ("levels", false.into()),
            ],
            &bars,
            &context,
        );
        assert!(label_texts(&unlabelled).is_empty());
    }

    /// Checks that Auto Fib waits for two pivots and its extension for three.
    #[test]
    fn auto_fib_needs_enough_pivots() {
        let context = minute_context();
        let overrides = [("depth", 4.into())];
        // Eleven bars confirm only the swings at bars 4 and 8.
        let two_pivots = path_bars(&three_swings()[..11]);
        assert!(!drawn("auto_fib", &overrides, &two_pivots, &context).is_empty());
        assert!(drawn("auto_fib_ext", &overrides, &two_pivots, &context).is_empty());
        let one_pivot = path_bars(&three_swings()[..9]);
        assert!(drawn("auto_fib", &overrides, &one_pivot, &context).is_empty());
    }

    /// Checks Auto Fib Extension projecting A to B from C, and reversed.
    #[test]
    fn auto_fib_ext_projects_the_leg_before_last() {
        let bars = path_bars(&three_swings());
        let context = minute_context();
        let overrides = [("depth", 4.into())];
        let drawings = drawn("auto_fib_ext", &overrides, &bars, &context);
        // A = 110.5, B = 94.5, C = 105.5: 0 at C, 1 at C + (B - A) = 89.5.
        let expected: Vec<f64> = FIB_LEVELS
            .iter()
            .map(|level| 105.5 - 16.0 * level.2)
            .collect();
        assert_close(&level_prices(&drawings)[..11], &expected);
        assert_eq!(
            segments(&drawings)[0],
            ((minute(12), 105.5), (minute(14), 105.5))
        );
        assert!(label_texts(&drawings).contains(&"1.618 (79.612)".to_owned()));
        let dashed = drawings
            .iter()
            .filter(|drawing| {
                matches!(
                    drawing,
                    Drawing::Segment {
                        style: LineStyle::Dashed,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(dashed, 2);
        let reversed = drawn(
            "auto_fib_ext",
            &[("depth", 4.into()), ("reverse", true.into())],
            &bars,
            &context,
        );
        assert_close(&level_prices(&reversed)[..2], &[89.5, 89.5 + 16.0 * 0.236]);
        assert_close(&[level_prices(&reversed)[6]], &[105.5]);
        assert_streamed_drawings_match("auto_fib_ext", &overrides, &bars, &context);
    }

    /// Returns 24 hourly bars of UTC day `day` (0 from 2024-01-01) opening
    /// at `open`, reaching `high` at hour 5 and `low` at hour 10, and closing
    /// at `close`.
    fn day_bars(day: i64, open: f64, high: f64, low: f64, close: f64) -> Vec<Bar> {
        (0..24)
            .map(|hour| {
                let last = if hour == 23 { close } else { open };
                let mut bar = Bar::new(
                    START_MS + day * DAY_MS + hour * HOUR_MS,
                    open,
                    open.max(last),
                    open.min(last),
                    last,
                    10.0,
                );
                if hour == 5 {
                    bar.high = high;
                }
                if hour == 10 {
                    bar.low = low;
                }
                bar
            })
            .collect()
    }

    /// Returns three UTC days of hourly bars: the first with O 100, H 110,
    /// L 90, C 105, then days opening at 106 and 104.
    fn three_days() -> Vec<Bar> {
        let mut bars = day_bars(0, 100.0, 110.0, 90.0, 105.0);
        bars.extend(day_bars(1, 106.0, 112.0, 100.0, 104.0));
        bars.extend(day_bars(2, 104.0, 108.0, 101.0, 107.0));
        bars
    }

    /// Returns an hourly test context in `time_zone`.
    fn hourly_context(time_zone: TimeZone) -> Context {
        Context {
            interval_ms: HOUR_MS,
            time_zone,
        }
    }

    /// Returns the value of level `name` in `levels`.
    fn level(levels: &Levels, name: &str) -> f64 {
        levels
            .iter()
            .find(|(level, _)| *level == name)
            .map(|(_, price)| *price)
            .unwrap_or_else(|| panic!("no level `{name}`"))
    }

    /// Checks every pivot formula against hand-computed values.
    #[test]
    fn pivot_levels_follow_each_formula() {
        let previous = PeriodPrices {
            start_ms: 0,
            open: 100.0,
            high: 110.0,
            low: 90.0,
            close: 105.0,
        };
        let pivot = 305.0 / 3.0;
        let traditional = pivot_levels(PivotKind::Traditional, &previous, 106.0);
        assert_eq!(traditional.len(), 11);
        assert_close(
            &traditional.iter().map(|level| level.1).collect::<Vec<_>>(),
            &[
                pivot,
                2.0 * pivot - 90.0,
                2.0 * pivot - 110.0,
                pivot + 20.0,
                pivot - 20.0,
                110.0 + 2.0 * (pivot - 90.0),
                90.0 - 2.0 * (110.0 - pivot),
                3.0 * pivot + 110.0 - 270.0,
                3.0 * pivot - 330.0 + 90.0,
                4.0 * pivot + 110.0 - 360.0,
                4.0 * pivot - 440.0 + 90.0,
            ],
        );
        let fibonacci = pivot_levels(PivotKind::Fibonacci, &previous, 106.0);
        assert_eq!(fibonacci.len(), 7);
        assert_close(&[level(&fibonacci, "R1")], &[pivot + 7.64]);
        assert_close(&[level(&fibonacci, "S3")], &[pivot - 20.0]);
        let woodie = pivot_levels(PivotKind::Woodie, &previous, 106.0);
        assert_close(&[level(&woodie, "P")], &[103.0]);
        assert_close(&[level(&woodie, "R4")], &[110.0 + 26.0 + 20.0]);
        let classic = pivot_levels(PivotKind::Classic, &previous, 106.0);
        assert_close(&[level(&classic, "S4")], &[pivot - 60.0]);
        let demark = pivot_levels(PivotKind::DeMark, &previous, 106.0);
        assert_close(
            &demark.iter().map(|level| level.1).collect::<Vec<_>>(),
            &[103.75, 117.5, 97.5],
        );
        let falling = PeriodPrices {
            close: 95.0,
            ..previous
        };
        assert_close(
            &[level(&pivot_levels(PivotKind::DeMark, &falling, 0.0), "P")],
            &[(110.0 + 180.0 + 95.0) / 4.0],
        );
        let camarilla = pivot_levels(PivotKind::Camarilla, &previous, 106.0);
        assert_close(&[level(&camarilla, "R4")], &[116.0]);
        assert_close(&[level(&camarilla, "S1")], &[105.0 - 22.0 / 12.0]);
        assert_close(&[level(&camarilla, "R5")], &[116.0 + 1.168 * 5.5]);
        assert_close(&[level(&camarilla, "S5")], &[94.0 - 1.168 * 5.5]);
    }

    /// Checks daily pivots: one set per finished day, drawn across the next
    /// day with labels, and streamed drawings matching batch.
    #[test]
    fn pivots_std_draws_each_period_from_the_previous() {
        let bars = three_days();
        let context = hourly_context(TimeZone::UTC);
        let overrides = [("tf", "Daily".into())];
        let drawings = drawn("pivots_std", &overrides, &bars, &context);
        let lines = segments(&drawings);
        assert_eq!(lines.len(), 2 * 11);
        let pivot = 305.0 / 3.0;
        assert_eq!(lines[0].0.0, START_MS + DAY_MS);
        assert_eq!(lines[0].1.0, START_MS + 2 * DAY_MS);
        assert_close(&[lines[0].0.1, lines[0].1.1], &[pivot, pivot]);
        assert_close(&[lines[11].0.1], &[(112.0 + 100.0 + 104.0) / 3.0]);
        let labels = label_texts(&drawings);
        assert_eq!(labels[0], "P (101.6667)");
        assert_eq!(labels[1], "R1 (113.3333)");
        assert!(drawings.iter().any(|drawing| matches!(
            drawing,
            Drawing::SideLabel { time_ms, side_x: -1, .. } if *time_ms == START_MS + DAY_MS
        )));
        assert_streamed_drawings_match("pivots_std", &overrides, &bars, &context);
    }

    /// Checks the pivot type, back count, label and width options.
    #[test]
    fn pivots_std_options_change_the_output() {
        let bars = three_days();
        let context = hourly_context(TimeZone::UTC);
        let woodie = drawn(
            "pivots_std",
            &[
                ("tf", "Daily".into()),
                ("type", "Woodie".into()),
                ("back", 1.into()),
                ("labels", false.into()),
                ("labels_pos", "Right".into()),
                ("width", 3.into()),
            ],
            &bars,
            &context,
        );
        let lines = segments(&woodie);
        assert_eq!(lines.len(), 9);
        // Only the last period: day 2 from day 1's prices and day 2's open.
        assert_eq!(lines[0].0.0, START_MS + 2 * DAY_MS);
        assert_close(&[lines[0].0.1], &[(112.0 + 100.0 + 2.0 * 104.0) / 4.0]);
        assert_eq!(label_texts(&woodie)[0], "(105)");
        assert!(woodie.iter().any(|drawing| matches!(
            drawing,
            Drawing::SideLabel { time_ms, side_x: 1, .. } if *time_ms == START_MS + 3 * DAY_MS
        )));
        assert!(
            woodie
                .iter()
                .all(|drawing| !matches!(drawing, Drawing::Segment { width, .. } if *width != 3))
        );
        let names_only = drawn(
            "pivots_std",
            &[
                ("tf", "Daily".into()),
                ("type", "DM".into()),
                ("prices", false.into()),
            ],
            &bars,
            &context,
        );
        assert_eq!(label_texts(&names_only)[..3], ["P", "R1", "S1"]);
        let bare = drawn(
            "pivots_std",
            &[
                ("tf", "Daily".into()),
                ("labels", false.into()),
                ("prices", false.into()),
            ],
            &bars,
            &context,
        );
        assert!(label_texts(&bare).is_empty());
    }

    /// Checks that periods are bounded in the exchange time zone.
    #[test]
    fn pivots_std_uses_the_exchange_time_zone() {
        let bars = three_days();
        let context = hourly_context(TimeZone::fixed(jiff::tz::offset(9)));
        let overrides = [("tf", "Daily".into())];
        let drawings = drawn("pivots_std", &overrides, &bars, &context);
        let starts: Vec<i64> = segments(&drawings).iter().map(|(from, _)| from.0).collect();
        // Days at UTC+9 start at 15:00 UTC; the first is partial.
        let first = START_MS + 15 * HOUR_MS;
        assert_eq!(starts[0], first);
        assert_eq!(starts[11], first + DAY_MS);
        assert_eq!(starts.len(), 3 * 11);
        assert_streamed_drawings_match("pivots_std", &overrides, &bars, &context);
    }

    /// Checks calendar period bounds and the automatic anchor choice.
    #[test]
    fn anchor_periods_follow_the_calendar() {
        let utc = TimeZone::UTC;
        // 2024-05-15T12:00Z, a Wednesday.
        let time_ms = 1_715_774_400_000;
        let day = |date: &str| {
            date.parse::<Date>()
                .expect("valid test date")
                .to_zoned(TimeZone::UTC)
                .expect("representable test date")
                .timestamp()
                .as_millisecond()
        };
        let cases = [
            (Anchor::Daily, "2024-05-15", "2024-05-16"),
            (Anchor::Weekly, "2024-05-13", "2024-05-20"),
            (Anchor::Monthly, "2024-05-01", "2024-06-01"),
            (Anchor::Quarterly, "2024-04-01", "2024-07-01"),
            (Anchor::Yearly, "2024-01-01", "2025-01-01"),
        ];
        for (anchor, start, end) in cases {
            assert_eq!(
                anchor.bounds(time_ms, &utc),
                Some((day(start), day(end))),
                "{anchor:?}"
            );
        }
        assert_eq!(Anchor::resolve("Auto", MINUTE_MS), Anchor::Daily);
        assert_eq!(Anchor::resolve("Auto", 15 * MINUTE_MS), Anchor::Daily);
        assert_eq!(Anchor::resolve("Auto", HOUR_MS), Anchor::Weekly);
        assert_eq!(Anchor::resolve("Auto", DAY_MS), Anchor::Monthly);
        assert_eq!(Anchor::resolve("Auto", 7 * DAY_MS), Anchor::Yearly);
        assert_eq!(Anchor::resolve("Auto", 0), Anchor::Yearly);
        assert_eq!(Anchor::resolve("Quarterly", MINUTE_MS), Anchor::Quarterly);
    }

    /// Checks that pivots need a finished period and stay flat on a flat series.
    #[test]
    fn pivots_std_handles_few_bars_and_flat_series() {
        let context = hourly_context(TimeZone::UTC);
        let overrides = [("tf", "Daily".into())];
        let one_day = day_bars(0, 100.0, 110.0, 90.0, 105.0);
        assert!(drawn("pivots_std", &overrides, &one_day, &context).is_empty());
        let mut flat = day_bars(0, 50.0, 50.0, 50.0, 50.0);
        flat.extend(day_bars(1, 50.0, 50.0, 50.0, 50.0));
        let drawings = drawn("pivots_std", &overrides, &flat, &context);
        let prices: Vec<f64> = segments(&drawings).iter().map(|(from, _)| from.1).collect();
        assert_close(&prices, &[50.0; 11]);
    }

    /// Checks the channel of a straight line: the fit is exact, deviations
    /// collapse and Pearson's R is 1.
    #[test]
    fn linreg_channel_fits_a_straight_line() {
        let path: Vec<f64> = (0..150).map(|index| 50.0 + 0.5 * index as f64).collect();
        let bars = path_bars(&path);
        let context = minute_context();
        let drawings = drawn("linreg_channel", &[], &bars, &context);
        let lines = segments(&drawings);
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].0.0, lines[0].1.0), (minute(50), minute(149)));
        assert_close(&[lines[0].0.1, lines[0].1.1], &[path[50], path[149]]);
        assert_close(&[lines[1].0.1, lines[2].1.1], &[path[50], path[149]]);
        assert_eq!(label_texts(&drawings), ["1"]);
        // Without deviations the offsets are the widest high and low.
        let widest = drawn(
            "linreg_channel",
            &[("use_up", false.into()), ("use_dn", false.into())],
            &bars,
            &context,
        );
        let lines = segments(&widest);
        assert_close(
            &[lines[1].0.1, lines[2].0.1],
            &[path[50] + 0.5, path[50] - 0.5],
        );
    }

    /// Checks a three-bar channel against a hand-computed fit.
    #[test]
    fn linreg_channel_matches_a_hand_fit() {
        let bars = path_bars(&[1.0, 3.0, 2.0]);
        let context = minute_context();
        let drawings = drawn(
            "linreg_channel",
            &[("length", 3.into()), ("extend_left", true.into())],
            &bars,
            &context,
        );
        // Fit 1.5, 2, 2.5; residuals -0.5, 1, -0.5; stdev sqrt(1.5 / 2).
        let offset = 2.0 * 0.75_f64.sqrt();
        let lines = segments(&drawings);
        assert_close(
            &[lines[0].0.1, lines[0].1.1, lines[1].0.1, lines[2].1.1],
            &[1.5, 2.5, 1.5 + offset, 2.5 - offset],
        );
        let texts = label_texts(&drawings);
        let pearson: f64 = texts[0].parse().expect("numeric label");
        assert_close(&[pearson], &[0.5]);
        assert!(drawings.iter().any(|drawing| matches!(
            drawing,
            Drawing::SideLabel { time_ms, side_y: -1, .. } if *time_ms == minute(0)
        )));
        let fills: Vec<&Drawing> = drawings
            .iter()
            .filter(|drawing| matches!(drawing, Drawing::Fill { .. }))
            .collect();
        assert_eq!(fills.len(), 2);
        assert!(matches!(
            fills[0],
            Drawing::Fill { extend_left: true, extend_right: true, color, .. }
                if *color == translucent(CHANNEL_UPPER)
        ));
        let widest = drawn(
            "linreg_channel",
            &[
                ("length", 3.into()),
                ("use_up", false.into()),
                ("use_dn", false.into()),
                ("pearson", false.into()),
            ],
            &bars,
            &context,
        );
        let lines = segments(&widest);
        assert_close(&[lines[1].0.1, lines[2].0.1], &[1.5 + 1.5, 1.5 - 1.0]);
        assert!(label_texts(&widest).is_empty());
        assert_streamed_drawings_match(
            "linreg_channel",
            &[("length", 3.into())],
            &path_bars(&[1.0, 3.0, 2.0, 5.0, 4.0, 4.5, 2.0]),
            &context,
        );
    }

    /// Checks that the channel waits for a full window, needs two bars, and
    /// collapses on a flat series.
    #[test]
    fn linreg_channel_handles_few_bars_and_flat_series() {
        let context = minute_context();
        let few = path_bars(&[1.0; 99]);
        assert!(drawn("linreg_channel", &[], &few, &context).is_empty());
        let single = drawn("linreg_channel", &[("length", 1.into())], &few, &context);
        assert!(single.is_empty());
        let flat = path_bars(&[7.0; 10]);
        let drawings = drawn("linreg_channel", &[("length", 5.into())], &flat, &context);
        let prices: Vec<f64> = segments(&drawings)
            .iter()
            .flat_map(|(from, to)| [from.1, to.1])
            .collect();
        assert_close(&prices, &[7.0; 6]);
        assert_eq!(label_texts(&drawings), ["0"]);
    }
}
