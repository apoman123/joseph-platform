// SPDX-License-Identifier: MIT
//! Streaming study state, its per-bar output and batch evaluation.

use crate::bar::Bar;
use crate::params::{IndicatorError, Params, Value};
use crate::spec::{LineStyle, Rgba, Spec};
use jiff::tz::TimeZone;

/// Chart facts a study may need beyond its inputs.
#[derive(Clone, Debug)]
pub struct Context {
    /// Nominal bar width in milliseconds, or zero when irregular.
    pub interval_ms: i64,
    /// Exchange time zone used for session, day and calendar boundaries.
    pub time_zone: TimeZone,
}

impl Default for Context {
    /// Returns a UTC context with an unknown bar width.
    fn default() -> Self {
        Self {
            interval_ms: 0,
            time_zone: TimeZone::UTC,
        }
    }
}

/// Output of one bar: one value per declared plot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    /// Value of each plot in [`Spec::plots`] order; `NaN` when missing.
    pub values: Vec<f64>,
    /// Optional per-plot color override for this bar, in plot order. Empty
    /// when no plot changes color.
    pub colors: Vec<Option<Rgba>>,
    /// Optional per-fill color override for this bar, in [`Spec::fills`]
    /// order. Empty when no fill changes color.
    pub fill_colors: Vec<Option<Rgba>>,
}

impl Step {
    /// Returns a step holding `values` with default colors.
    pub fn of(values: Vec<f64>) -> Self {
        Self {
            values,
            colors: Vec::new(),
            fill_colors: Vec::new(),
        }
    }
}

/// One row of a volume-at-price profile.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileRow {
    /// Inclusive lower price bound.
    pub low: f64,
    /// Exclusive upper price bound.
    pub high: f64,
    /// Volume traded on up bars within the row.
    pub up_volume: f64,
    /// Volume traded on down bars within the row.
    pub down_volume: f64,
}

/// An object a study draws in chart coordinates instead of a series.
#[derive(Clone, Debug, PartialEq)]
pub enum Drawing {
    /// A segment between two time and price points.
    Line {
        /// Start time in UTC epoch milliseconds.
        from_ms: i64,
        /// Start price.
        from_price: f64,
        /// End time in UTC epoch milliseconds.
        to_ms: i64,
        /// End price.
        to_price: f64,
        /// Whether the segment extends to the right edge.
        extend_right: bool,
        /// Stroke color.
        color: Rgba,
        /// Dash pattern.
        style: LineStyle,
    },
    /// Text anchored at a time and price.
    Label {
        /// Anchor time in UTC epoch milliseconds.
        time_ms: i64,
        /// Anchor price.
        price: f64,
        /// Text shown.
        text: String,
        /// Text color.
        color: Rgba,
    },
    /// A rectangle between two time and price corners.
    Box {
        /// Left time in UTC epoch milliseconds.
        from_ms: i64,
        /// Right time in UTC epoch milliseconds.
        to_ms: i64,
        /// Upper price.
        top: f64,
        /// Lower price.
        bottom: f64,
        /// Fill color.
        color: Rgba,
    },
    /// A volume-at-price histogram over a time range.
    Profile {
        /// Left time in UTC epoch milliseconds.
        from_ms: i64,
        /// Right time in UTC epoch milliseconds.
        to_ms: i64,
        /// Rows in ascending price order.
        rows: Vec<ProfileRow>,
        /// Index into `rows` of the point of control.
        poc: usize,
        /// Inclusive range of `rows` indices in the value area.
        value_area: (usize, usize),
    },
    /// A table of text cells, such as a seasonality grid.
    Table {
        /// Column headings.
        header: Vec<String>,
        /// Rows of cells, each as long as `header`.
        rows: Vec<Vec<String>>,
    },
    /// A segment that may extend toward either edge, with a stroke width.
    Segment {
        /// Start time in UTC epoch milliseconds.
        from_ms: i64,
        /// Start price.
        from_price: f64,
        /// End time in UTC epoch milliseconds.
        to_ms: i64,
        /// End price.
        to_price: f64,
        /// Whether the segment extends past its start to the left edge.
        extend_left: bool,
        /// Whether the segment extends past its end to the right edge.
        extend_right: bool,
        /// Stroke width in CSS pixels.
        width: u8,
        /// Stroke color.
        color: Rgba,
        /// Dash pattern.
        style: LineStyle,
    },
    /// Text placed beside its anchor instead of centered on it.
    SideLabel {
        /// Anchor time in UTC epoch milliseconds.
        time_ms: i64,
        /// Anchor price.
        price: f64,
        /// Text shown; lines are separated by `\n`.
        text: String,
        /// Text color.
        color: Rgba,
        /// Side of the anchor the text sits on horizontally: `-1` left,
        /// `0` centered, `1` right.
        side_x: i8,
        /// Side of the anchor the text sits on vertically: `-1` below,
        /// `0` centered, `1` above.
        side_y: i8,
    },
    /// A shaded region between an upper and a lower segment spanning the
    /// same times, such as a sloped channel or a band between two levels.
    Fill {
        /// Left time in UTC epoch milliseconds.
        from_ms: i64,
        /// Right time in UTC epoch milliseconds.
        to_ms: i64,
        /// Upper edge price at `from_ms`.
        upper_from: f64,
        /// Upper edge price at `to_ms`.
        upper_to: f64,
        /// Lower edge price at `from_ms`.
        lower_from: f64,
        /// Lower edge price at `to_ms`.
        lower_to: f64,
        /// Whether both edges extend past `from_ms` to the left edge.
        extend_left: bool,
        /// Whether both edges extend past `to_ms` to the right edge.
        extend_right: bool,
        /// Fill color, usually translucent.
        color: Rgba,
    },
}

/// Bar-by-bar state of one indicator instance.
///
/// Feed closed bars in time order. To evaluate a still-forming bar, call
/// [`Study::checkpoint`] first and update the copy; restore it on each new
/// tick of the same bar, so provisional values never leak into closed state.
///
/// # Secondary series
///
/// A study whose [`Spec`] declares symbol inputs (see
/// [`Spec::symbol_inputs`]) also reads one bar of each of those symbols per
/// chart bar, passed to [`Study::update_with`]. The caller, normally the
/// Market service feeding the Terminal, owns the alignment and must keep
/// this contract:
///
/// - Both series use the chart's timeframe. `secondary[i]` belongs to the
///   `i`-th symbol input and is that symbol's bar whose `time_ms` equals the
///   chart bar's `time_ms` (the same `[start_ms, end_ms)` bar), or `None`
///   when that symbol has no bar starting then.
/// - A missing secondary bar is `None`, never the previous bar carried
///   forward. Studies turn `None` into a missing value; a value is
///   forward-filled only when the upstream source itself publishes a bar
///   for that start, which the study cannot tell apart.
/// - A still-forming chart bar is paired with the other symbol's forming bar
///   of the same start, under the same checkpoint discipline.
///
/// [`align`] pairs two bar series by this contract. Calling
/// [`Study::update`] is the same as passing no secondary bars, so every
/// secondary value is missing.
pub trait Study: Send {
    /// Consumes the next `bar` and returns its output.
    fn update(&mut self, bar: &Bar) -> Step;

    /// Consumes the next `bar` together with the `secondary` bars aligned to
    /// it, one per declared symbol input, and returns its output. An entry
    /// past the end of `secondary` counts as `None`. Studies that read only
    /// the chart series keep the default, which ignores `secondary`.
    fn update_with(&mut self, bar: &Bar, secondary: &[Option<Bar>]) -> Step {
        let _ = secondary;
        self.update(bar)
    }

    /// Returns an independent copy of the current state.
    fn checkpoint(&self) -> Box<dyn Study>;

    /// Returns the objects to draw after the latest update. Series-only
    /// studies keep the default, which draws nothing.
    fn drawings(&self) -> Vec<Drawing> {
        Vec::new()
    }
}

/// Implements [`Study::checkpoint`] for a study type that is `Clone`.
#[macro_export]
macro_rules! clone_checkpoint {
    () => {
        /// Returns a boxed clone of this study's state.
        fn checkpoint(&self) -> Box<dyn $crate::Study> {
            Box::new(self.clone())
        }
    };
}

/// A registered built-in: its declaration and its study factory.
pub struct Builtin {
    /// Declaration shown to users and validated against.
    pub spec: Spec,
    /// Creates a fresh study from validated `params` and the chart `context`.
    pub create: fn(&Params, &Context) -> Box<dyn Study>,
}

impl Builtin {
    /// Returns a fresh study with `overrides` applied to the defaults.
    pub fn instantiate(
        &self,
        overrides: &[(&str, Value)],
        context: &Context,
    ) -> Result<Box<dyn Study>, IndicatorError> {
        let params = Params::resolve(&self.spec, overrides)?;
        Ok((self.create)(&params, context))
    }
}

/// Batch output: every plot's full series plus the final drawings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    /// One series per plot in [`Spec::plots`] order, each as long as the input.
    pub plots: Vec<Vec<f64>>,
    /// Per-bar color overrides, one series per plot; `None` keeps the default.
    pub colors: Vec<Vec<Option<Rgba>>>,
    /// Per-bar color overrides, one series per fill; `None` keeps the default.
    pub fill_colors: Vec<Vec<Option<Rgba>>>,
    /// Objects drawn after the last bar.
    pub drawings: Vec<Drawing>,
}

/// Returns `other` aligned to `chart` under the [`Study`] secondary-series
/// contract: one entry per chart bar, holding the bar of `other` that starts
/// at the same `time_ms`, or `None` when `other` has none. Nothing is carried
/// forward. Both slices must be in ascending time order; a bar of `other`
/// with no chart bar at its start is dropped.
pub fn align(chart: &[Bar], other: &[Bar]) -> Vec<Option<Bar>> {
    let mut rest = other.iter().peekable();
    chart
        .iter()
        .map(|bar| {
            while rest
                .next_if(|candidate| candidate.time_ms < bar.time_ms)
                .is_some()
            {}
            rest.next_if(|candidate| candidate.time_ms == bar.time_ms)
                .copied()
        })
        .collect()
}

/// Evaluates `builtin` over `bars` with `overrides` in `context`, reading
/// chart bars only; every secondary series is missing.
pub fn run_batch(
    builtin: &Builtin,
    overrides: &[(&str, Value)],
    context: &Context,
    bars: &[Bar],
) -> Result<Output, IndicatorError> {
    run_batch_aligned(builtin, overrides, context, bars, &[])
}

/// Evaluates `builtin` over `bars` with `overrides` in `context`, passing
/// `secondaries[i][bar]` as the `i`-th secondary bar of each chart bar.
///
/// Each secondary series is aligned index by index to `bars`, as [`align`]
/// returns it; a series shorter than `bars`, or a series that is absent,
/// counts as missing for the remaining bars.
pub fn run_batch_aligned(
    builtin: &Builtin,
    overrides: &[(&str, Value)],
    context: &Context,
    bars: &[Bar],
    secondaries: &[&[Option<Bar>]],
) -> Result<Output, IndicatorError> {
    let mut study = builtin.instantiate(overrides, context)?;
    let plot_count = builtin.spec.plots.len();
    let fill_count = builtin.spec.fills.len();
    let mut output = Output {
        plots: vec![Vec::with_capacity(bars.len()); plot_count],
        colors: vec![Vec::with_capacity(bars.len()); plot_count],
        fill_colors: vec![Vec::with_capacity(bars.len()); fill_count],
        drawings: Vec::new(),
    };
    let mut secondary = Vec::with_capacity(secondaries.len());
    for (index, bar) in bars.iter().enumerate() {
        let step = if secondaries.is_empty() {
            study.update(bar)
        } else {
            secondary.clear();
            secondary.extend(
                secondaries
                    .iter()
                    .map(|series| series.get(index).copied().flatten()),
            );
            study.update_with(bar, &secondary)
        };
        debug_assert_eq!(
            step.values.len(),
            plot_count,
            "`{}` returned the wrong number of plot values",
            builtin.spec.id
        );
        for plot in 0..plot_count {
            output.plots[plot].push(step.values.get(plot).copied().unwrap_or(f64::NAN));
            output.colors[plot].push(step.colors.get(plot).copied().flatten());
        }
        for (fill, color) in output.fill_colors.iter_mut().enumerate().take(fill_count) {
            color.push(step.fill_colors.get(fill).copied().flatten());
        }
    }
    output.drawings = study.drawings();
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a bar starting at `time_ms` that closes at `close`.
    fn bar(time_ms: i64, close: f64) -> Bar {
        Bar::new(time_ms, close, close, close, close, 1.0)
    }

    /// Checks that alignment matches equal starts only, drops bars the chart
    /// lacks and leaves gaps missing instead of carrying a bar forward.
    #[test]
    fn align_matches_equal_starts_without_filling() {
        let chart = [bar(0, 1.0), bar(60, 2.0), bar(120, 3.0), bar(180, 4.0)];
        let other = [bar(0, 10.0), bar(30, 15.0), bar(120, 30.0), bar(240, 50.0)];
        let aligned = align(&chart, &other);
        let closes: Vec<Option<f64>> = aligned.iter().map(|b| b.map(|b| b.close)).collect();
        assert_eq!(closes, [Some(10.0), None, Some(30.0), None]);
        assert_eq!(align(&chart, &[]), [None; 4]);
        assert!(align(&[], &other).is_empty());
    }
}
