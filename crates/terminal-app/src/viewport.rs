// SPDX-License-Identifier: AGPL-3.0-only
//! The chart viewport (pan, zoom, follow the latest bar) and the frame it
//! produces: candle glyphs laid out by `joseph-chart-core`, price and time
//! scales, indicator overlays and panes, and the `joseph-drawing-core`
//! transform that places drawings on the same pixels.
//!
//! Everything here is in CSS pixels; the renderer scales by the device
//! pixel ratio once.

use crate::market::Candle;
use crate::studies::{PlotKind, StudySeries};
use joseph_chart_core::{Bar, PriceStyle, layout};
use joseph_drawing_core::{PriceAxis, PriceScaleMode, TimeAxis, Viewport};
use std::ops::Range;

/// Width of the price scale at the right edge.
pub const PRICE_SCALE_W: f64 = 72.0;
/// Height of the time scale at the bottom edge.
pub const TIME_SCALE_H: f64 = 24.0;
/// Narrowest bar spacing.
pub const MIN_SPACING: f64 = 1.5;
/// Widest bar spacing.
pub const MAX_SPACING: f64 = 64.0;
/// Bar spacing of a new chart.
pub const DEFAULT_SPACING: f64 = 8.0;
/// Empty bar slots kept right of the latest bar when following it.
pub const RIGHT_MARGIN_BARS: f64 = 4.0;
/// How close (in bars) the left edge may get to the oldest bar before
/// older history is requested.
pub const PAGING_THRESHOLD_BARS: f64 = 30.0;
/// Shortest price pane.
const MIN_PLOT_H: f64 = 100.0;
/// Gap between panes.
const PANE_GAP: f64 = 1.0;

/// An axis-aligned rectangle in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

impl Rect {
    /// Returns whether `(x, y)` lies inside.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Returns the bottom edge.
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// The visible time window and bar spacing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Pixels from one bar slot to the next.
    pub spacing: f64,
    /// Time at the right edge of the plot, UTC epoch milliseconds.
    pub end_ms: f64,
    /// Whether the view keeps the latest bar in sight as bars arrive.
    pub follow: bool,
}

impl Default for View {
    /// Returns a following view with the default spacing.
    fn default() -> Self {
        View {
            spacing: DEFAULT_SPACING,
            end_ms: 0.0,
            follow: true,
        }
    }
}

impl View {
    /// Returns the time of the plot's left edge for a plot `plot_w` wide
    /// and bars `interval_ms` long.
    pub fn start_ms(&self, plot_w: f64, interval_ms: i64) -> f64 {
        self.end_ms - plot_w / self.spacing * interval_ms as f64
    }

    /// Returns the x of time `time_ms` on a plot `plot_w` wide.
    pub fn x_of(&self, time_ms: f64, plot_w: f64, interval_ms: i64) -> f64 {
        plot_w - (self.end_ms - time_ms) / interval_ms as f64 * self.spacing
    }

    /// Returns the time at pixel `x` on a plot `plot_w` wide.
    pub fn time_at(&self, x: f64, plot_w: f64, interval_ms: i64) -> f64 {
        self.end_ms - (plot_w - x) / self.spacing * interval_ms as f64
    }

    /// Shows the latest bar, starting at `last_start_ms`, with the right
    /// margin, and follows it from now on.
    pub fn show_latest(&mut self, last_start_ms: i64, interval_ms: i64) {
        self.end_ms = last_start_ms as f64 + interval_ms as f64 * (1.0 + RIGHT_MARGIN_BARS);
        self.follow = true;
    }

    /// Resets spacing and shows the latest bar.
    pub fn reset(&mut self, last_start_ms: i64, interval_ms: i64) {
        self.spacing = DEFAULT_SPACING;
        self.show_latest(last_start_ms, interval_ms);
    }

    /// Moves the content `dx` pixels right (into the past for positive
    /// `dx`) and stops following.
    pub fn pan(&mut self, dx: f64, interval_ms: i64) {
        if dx.is_finite() && dx != 0.0 {
            self.end_ms -= dx / self.spacing * interval_ms as f64;
            self.follow = false;
        }
    }

    /// Moves the view by `bars` bar slots; negative values go into the past.
    pub fn pan_bars(&mut self, bars: f64, interval_ms: i64) {
        self.pan(-bars * self.spacing, interval_ms);
    }

    /// Scales the spacing by `factor`, keeping the time under `anchor_x`
    /// fixed on a plot `plot_w` wide.
    pub fn zoom(&mut self, factor: f64, anchor_x: f64, plot_w: f64, interval_ms: i64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let pinned = self.time_at(anchor_x, plot_w, interval_ms);
        let spacing = (self.spacing * factor).clamp(MIN_SPACING, MAX_SPACING);
        if spacing == self.spacing {
            return;
        }
        self.spacing = spacing;
        self.end_ms = pinned + (plot_w - anchor_x) / spacing * interval_ms as f64;
    }

    /// Fits the times `from_ms` to `to_ms` across a plot `plot_w` wide.
    pub fn zoom_to(&mut self, from_ms: f64, to_ms: f64, plot_w: f64, interval_ms: i64) {
        let (from, to) = (from_ms.min(to_ms), from_ms.max(to_ms));
        let bars = ((to - from) / interval_ms as f64).max(2.0);
        self.spacing = (plot_w / bars).clamp(MIN_SPACING, MAX_SPACING);
        self.end_ms = to;
        self.follow = false;
    }

    /// Keeps at least a few bars of `first_start_ms` to `last_start_ms` on
    /// a plot `plot_w` wide; following resumes when the latest bar is back
    /// at the right edge.
    pub fn clamp(
        &mut self,
        first_start_ms: i64,
        last_start_ms: i64,
        plot_w: f64,
        interval_ms: i64,
    ) {
        let step = interval_ms as f64;
        let visible = plot_w / self.spacing * step;
        let low = first_start_ms as f64 + step * 3.0;
        let high = last_start_ms as f64 + step + visible * 0.8;
        self.end_ms = self.end_ms.clamp(low.min(high), high);
        if !self.follow && self.end_ms >= last_start_ms as f64 + step * (1.0 + RIGHT_MARGIN_BARS) {
            self.follow = true;
        }
    }

    /// Returns whether the left edge is near the oldest loaded bar
    /// `first_start_ms`, so older history should be requested.
    pub fn wants_history(&self, first_start_ms: i64, plot_w: f64, interval_ms: i64) -> bool {
        self.start_ms(plot_w, interval_ms)
            < first_start_ms as f64 + PAGING_THRESHOLD_BARS * interval_ms as f64
    }
}

/// Where the parts of the chart sit.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartLayout {
    /// Canvas width.
    pub width: f64,
    /// Canvas height.
    pub height: f64,
    /// The price pane, at the origin.
    pub plot: Rect,
    /// Indicator panes below it, in study order.
    pub panes: Vec<Rect>,
    /// The time scale under the panes.
    pub time_scale: Rect,
}

/// Returns the layout of a `width` by `height` canvas with `pane_count`
/// indicator panes, or `None` when it is too small to draw.
pub fn chart_layout(width: f64, height: f64, pane_count: usize) -> Option<ChartLayout> {
    let plot_w = width - PRICE_SCALE_W;
    let body_h = height - TIME_SCALE_H;
    if !(plot_w >= 40.0 && body_h >= 40.0) {
        return None;
    }
    let mut pane_h = (body_h * 0.2).clamp(60.0, 140.0);
    let n = pane_count as f64;
    if body_h - n * (pane_h + PANE_GAP) < MIN_PLOT_H.min(body_h) {
        pane_h = ((body_h - MIN_PLOT_H) / n.max(1.0) - PANE_GAP).max(0.0);
    }
    let pane_h = if pane_count == 0 { 0.0 } else { pane_h };
    let plot_h = (body_h - n * (pane_h + PANE_GAP)).max(20.0);
    let panes = (0..pane_count)
        .map(|i| Rect {
            x: 0.0,
            y: plot_h + PANE_GAP + i as f64 * (pane_h + PANE_GAP),
            w: plot_w,
            h: pane_h,
        })
        .collect();
    Some(ChartLayout {
        width,
        height,
        plot: Rect {
            x: 0.0,
            y: 0.0,
            w: plot_w,
            h: plot_h,
        },
        panes,
        time_scale: Rect {
            x: 0.0,
            y: body_h,
            w: plot_w,
            h: TIME_SCALE_H,
        },
    })
}

/// One candle ready to paint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CandleMark {
    /// Center x.
    pub x: f64,
    /// Open y.
    pub open_y: f64,
    /// High y.
    pub high_y: f64,
    /// Low y.
    pub low_y: f64,
    /// Close y.
    pub close_y: f64,
    /// Whether it closed at or above its open.
    pub up: bool,
    /// Whether the bar is confirmed.
    pub is_final: bool,
}

/// A labelled position on a scale.
#[derive(Clone, Debug, PartialEq)]
pub struct Tick {
    /// Pixel position along the scale (y for price, x for time).
    pub at: f64,
    /// Label text.
    pub label: String,
}

/// Something an indicator draws.
#[derive(Clone, Debug, PartialEq)]
pub enum PlotMark {
    /// Connected line segments, broken where values are missing.
    Line {
        /// CSS color.
        color: String,
        /// Stroke width.
        width: f64,
        /// Runs of connected points.
        runs: Vec<Vec<(f64, f64)>>,
    },
    /// Columns from a baseline.
    Columns {
        /// Column width.
        width: f64,
        /// Baseline y.
        base_y: f64,
        /// Center x, top y and CSS color of each column.
        items: Vec<(f64, f64, String)>,
    },
    /// Isolated dots.
    Dots {
        /// CSS color.
        color: String,
        /// Centers.
        points: Vec<(f64, f64)>,
    },
    /// A dashed horizontal reference line.
    Level {
        /// CSS color.
        color: String,
        /// Its y.
        y: f64,
    },
}

/// One indicator pane.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneFrame {
    /// Where it is.
    pub rect: Rect,
    /// Legend title.
    pub title: String,
    /// Study key, for the remove button.
    pub key: u32,
    /// What it draws, in pane-absolute pixels.
    pub marks: Vec<PlotMark>,
    /// Value scale labels.
    pub ticks: Vec<Tick>,
    /// Value at the top edge.
    pub top: f64,
    /// Value at the bottom edge.
    pub bottom: f64,
}

/// Everything one paint of the chart needs.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Part positions.
    pub layout: ChartLayout,
    /// Visible candles.
    pub candles: Vec<CandleMark>,
    /// Candle body width.
    pub body_width: f64,
    /// Price scale labels.
    pub price_ticks: Vec<Tick>,
    /// Time scale labels.
    pub time_ticks: Vec<Tick>,
    /// Overlay indicators on the price pane.
    pub overlays: Vec<PlotMark>,
    /// Indicator panes.
    pub panes: Vec<PaneFrame>,
    /// Latest price tag: y, label and direction.
    pub last_price: Option<(f64, String, bool)>,
    /// Indexes of the visible bars in the loaded series.
    pub visible: Range<usize>,
    /// Price at the top and bottom of the price pane.
    pub price_range: (f64, f64),
    /// Price step of the scale labels, for label precision.
    pub price_step: f64,
    /// The drawing transform of the price pane.
    pub viewport: Option<Viewport>,
    /// Nominal bar duration.
    pub interval_ms: i64,
    /// The view the frame was built for.
    pub view: View,
}

/// What the crosshair shows at the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Crosshair {
    /// Vertical line x, at the center of the bar slot under the pointer.
    pub x: f64,
    /// Horizontal line y.
    pub y: f64,
    /// Price or indicator value under the pointer, if over a pane.
    pub value_label: Option<String>,
    /// Time of the bar slot.
    pub time_label: String,
    /// Index of the loaded bar under the pointer, if any.
    pub bar: Option<usize>,
}

/// Returns a "nice" step (1, 2 or 5 times a power of ten) no smaller than
/// `raw`.
pub fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let power = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * power)
        .find(|step| *step >= raw * (1.0 - 1e-9))
        .unwrap_or(10.0 * power)
}

/// Returns the fractional digits that show multiples of `step` exactly
/// (at most 8).
pub fn decimals_for(step: f64) -> usize {
    if !step.is_finite() || step <= 0.0 || step >= 1.0 {
        return 0;
    }
    ((-step.log10()).ceil() as usize).min(8)
}

/// Formats `value` with `decimals` fractional digits and thousands separators.
pub fn format_value(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, value.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mut grouped = String::new();
    for (i, digit) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if value < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        "-"
    } else {
        ""
    };
    if frac.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{frac}")
    }
}

/// Returns ticks for values `bottom` to `top` over `height` pixels starting
/// at `y0`, roughly every 48 pixels, and the step used.
pub fn value_ticks(top: f64, bottom: f64, y0: f64, height: f64) -> (Vec<Tick>, f64) {
    let range = top - bottom;
    if !(range > 0.0 && height > 0.0) {
        return (Vec::new(), 1.0);
    }
    let step = nice_step(range / (height / 48.0).max(1.0));
    let decimals = decimals_for(step);
    let mut ticks = Vec::new();
    let mut value = (bottom / step).ceil() * step;
    while value <= top && ticks.len() < 64 {
        let at = y0 + height * (top - value) / range;
        ticks.push(Tick {
            at,
            label: format_value(value, decimals),
        });
        value += step;
    }
    (ticks, step)
}

/// Calendar date of `days` since 1970-01-01: (year, month 1–12, day).
pub fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// English month abbreviations.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Formats `time_ms` (UTC) for a time scale whose ticks are `step_ms` apart.
pub fn format_time(time_ms: i64, step_ms: i64) -> String {
    let days = time_ms.div_euclid(86_400_000);
    let of_day = time_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_date(days);
    let month_name = MONTHS[(month - 1) as usize];
    if step_ms < 86_400_000 {
        if of_day == 0 {
            format!("{day} {month_name}")
        } else {
            format!(
                "{:02}:{:02}",
                of_day / 3_600_000,
                of_day % 3_600_000 / 60_000
            )
        }
    } else if step_ms < 28 * 86_400_000 {
        if day == 1 {
            month_name.to_string()
        } else {
            format!("{day} {month_name}")
        }
    } else if month == 1 {
        year.to_string()
    } else {
        format!("{month_name} {year}")
    }
}

/// Formats `time_ms` (UTC) fully, for the crosshair label.
pub fn format_timestamp(time_ms: i64, interval_ms: i64) -> String {
    let days = time_ms.div_euclid(86_400_000);
    let of_day = time_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_date(days);
    let date = format!("{day} {} {year}", MONTHS[(month - 1) as usize]);
    if interval_ms >= 86_400_000 {
        date
    } else {
        format!(
            "{date} {:02}:{:02}",
            of_day / 3_600_000,
            of_day % 3_600_000 / 60_000
        )
    }
}

/// Tick spacings tried for the time scale, shortest first.
const TIME_STEPS: [i64; 19] = [
    60_000,
    300_000,
    900_000,
    1_800_000,
    3_600_000,
    7_200_000,
    14_400_000,
    21_600_000,
    43_200_000,
    86_400_000,
    2 * 86_400_000,
    7 * 86_400_000,
    14 * 86_400_000,
    30 * 86_400_000,
    91 * 86_400_000,
    182 * 86_400_000,
    365 * 86_400_000,
    2 * 365 * 86_400_000,
    5 * 365 * 86_400_000,
];

/// Returns the time ticks of `view` on a plot `plot_w` wide, at least 90
/// pixels apart, aligned to UTC days, months or years.
fn time_ticks(view: &View, plot_w: f64, interval_ms: i64) -> Vec<Tick> {
    let px_per_ms = view.spacing / interval_ms as f64;
    let step = TIME_STEPS
        .into_iter()
        .find(|step| *step as f64 * px_per_ms >= 90.0)
        .unwrap_or(TIME_STEPS[TIME_STEPS.len() - 1]);
    let start = view.start_ms(plot_w, interval_ms).floor() as i64;
    let end = view.end_ms.ceil() as i64;
    let mut ticks = Vec::new();
    if step >= 28 * 86_400_000 {
        // Month starts, every `months` months.
        let months = (step / (30 * 86_400_000)).max(1);
        let (mut year, mut month, _) = civil_date(start.div_euclid(86_400_000));
        loop {
            let time = days_from_civil(year, month, 1) * 86_400_000;
            if time > end || ticks.len() > 64 {
                break;
            }
            let index = year * 12 + i64::from(month) - 1;
            if time >= start && index % months == 0 {
                ticks.push(Tick {
                    at: view.x_of(time as f64, plot_w, interval_ms),
                    label: format_time(time, step),
                });
            }
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
        }
    } else {
        let mut time = start.div_euclid(step) * step;
        while time <= end && ticks.len() <= 64 {
            if time >= start {
                ticks.push(Tick {
                    at: view.x_of(time as f64, plot_w, interval_ms),
                    label: format_time(time, step),
                });
            }
            time += step;
        }
    }
    ticks
}

/// Days since 1970-01-01 of `year`-`month`-`day`.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Returns the display bars of `bars` in `style`, smoothed over the whole
/// loaded history.
pub fn display_bars(bars: &[Candle], style: PriceStyle) -> Vec<Bar> {
    let raw: Vec<Bar> = bars
        .iter()
        .map(|c| Bar {
            start_ms: c.start_ms as f64,
            open: c.open,
            high: c.high,
            low: c.low,
            close: c.close,
        })
        .collect();
    joseph_chart_core::transform(&raw, style)
}

/// Builds the frame of `view` for a `width` by `height` canvas from the
/// loaded `bars`, their `display` form (same length, see [`display_bars`]),
/// bars `interval_ms` long and computed `studies`. `None` when the canvas
/// is too small.
pub fn build_frame(
    view: &View,
    width: f64,
    height: f64,
    bars: &[Candle],
    display: &[Bar],
    interval_ms: i64,
    studies: &[StudySeries],
) -> Option<Frame> {
    let pane_count = studies.iter().filter(|s| !s.overlay).count();
    let layout_parts = chart_layout(width, height, pane_count)?;
    let plot = layout_parts.plot;
    let step = interval_ms as f64;
    let start_ms = view.start_ms(plot.w, interval_ms);
    let first = display.partition_point(|bar| bar.start_ms + step <= start_ms);
    let last = display.partition_point(|bar| bar.start_ms < view.end_ms);
    let visible = first..last.max(first);
    let slice = &display[visible.clone()];
    let mut frame = Frame {
        layout: layout_parts.clone(),
        candles: Vec::new(),
        body_width: 1.0,
        price_ticks: Vec::new(),
        time_ticks: time_ticks(view, plot.w, interval_ms),
        overlays: Vec::new(),
        panes: Vec::new(),
        last_price: None,
        visible: visible.clone(),
        price_range: (1.0, 0.0),
        price_step: 1.0,
        viewport: None,
        interval_ms,
        view: *view,
    };
    let (Some(first_bar), Some(last_bar)) = (slice.first(), slice.last()) else {
        return Some(frame);
    };
    let span_w = (last_bar.start_ms - first_bar.start_ms + step) / step * view.spacing;
    let geometry = layout(slice, PriceStyle::Candles, step, span_w, plot.h)?;
    let x0 = view.x_of(first_bar.start_ms, plot.w, interval_ms);
    frame.body_width = geometry.body_width.min(view.spacing * 0.8).max(1.0);
    frame.candles = geometry
        .candles
        .iter()
        .zip(slice)
        .zip(&bars[visible.clone()])
        .map(|((glyph, bar), candle)| CandleMark {
            x: x0 + glyph.x,
            open_y: glyph.open_y,
            high_y: glyph.high_y,
            low_y: glyph.low_y,
            close_y: glyph.close_y,
            up: bar.close >= bar.open,
            is_final: candle.is_final,
        })
        .collect();
    let (top, bottom) = (geometry.max_price, geometry.min_price);
    frame.price_range = (top, bottom);
    let (ticks, price_step) = value_ticks(top, bottom, 0.0, plot.h);
    frame.price_ticks = ticks;
    frame.price_step = price_step;
    let price_axis = PriceAxis::from_layout(&geometry, plot.h).ok();
    let y_of = |price: f64| plot.h * (top - price) / (top - bottom);
    if let Some(latest) = bars.last() {
        let decimals = decimals_for(price_step).max(2);
        frame.last_price = Some((
            y_of(latest.close),
            format_value(latest.close, decimals),
            latest.close >= latest.open,
        ));
    }
    let time_axis = TimeAxis::linear(
        first_bar.start_ms as i64,
        interval_ms,
        x0 + view.spacing / 2.0,
        view.spacing,
    )
    .ok();
    frame.viewport = match (time_axis, price_axis) {
        (Some(time), Some(price)) => Viewport::new(time, price, plot.w).ok(),
        _ => None,
    };
    let bar_x = |index: usize, offset: i64| {
        let start = display.get(index).map(|bar| bar.start_ms).unwrap_or(0.0);
        view.x_of(start + step * (offset as f64 + 0.5), plot.w, interval_ms)
    };
    // Shifted plots may reach a few bars beyond the visible range.
    let wide = visible.start.saturating_sub(64)..(visible.end + 64).min(display.len());
    let mut panes = layout_parts.panes.iter();
    for study in studies {
        if study.overlay {
            frame.overlays.extend(study_marks(
                study,
                &wide,
                &bar_x,
                &|v| Some(y_of(v)),
                frame.body_width,
                plot.h,
            ));
            continue;
        }
        let Some(rect) = panes.next().copied() else {
            continue;
        };
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for plot in &study.plots {
            for index in visible.clone() {
                if let Some(value) = plot.values.get(index).filter(|v| v.is_finite()) {
                    low = low.min(*value);
                    high = high.max(*value);
                }
            }
            if matches!(plot.kind, PlotKind::Columns) {
                low = low.min(0.0);
                high = high.max(0.0);
            }
        }
        for level in &study.levels {
            low = low.min(level.0);
            high = high.max(level.0);
        }
        if !(low.is_finite() && high.is_finite()) {
            (low, high) = (0.0, 1.0);
        }
        let pad = ((high - low) * 0.1).max(high.abs().max(1.0) * 1e-6);
        let (top, bottom) = (high + pad, low - pad);
        let inner = rect.h.max(1.0);
        let y = move |value: f64| Some(rect.y + inner * (top - value) / (top - bottom));
        let mut marks = study_marks(
            study,
            &wide,
            &bar_x,
            &y,
            frame.body_width,
            rect.y + inner * top / (top - bottom),
        );
        for (value, color) in &study.levels {
            marks.push(PlotMark::Level {
                color: color.clone(),
                y: y(*value).unwrap_or(rect.y),
            });
        }
        frame.panes.push(PaneFrame {
            rect,
            title: study.title.clone(),
            key: study.key,
            marks,
            ticks: value_ticks(top, bottom, rect.y, rect.h).0,
            top,
            bottom,
        });
    }
    Some(frame)
}

/// Returns the marks of `study` for loaded bar indexes `range`, placing bar
/// `i` shifted by `offset` bars at `bar_x(i, offset)` and values at `y`.
/// Columns are `body` wide from `base_y`.
fn study_marks(
    study: &StudySeries,
    range: &Range<usize>,
    bar_x: &dyn Fn(usize, i64) -> f64,
    y: &dyn Fn(f64) -> Option<f64>,
    body: f64,
    base_y: f64,
) -> Vec<PlotMark> {
    let mut marks = Vec::new();
    for plot in &study.plots {
        let points = range.clone().map(|index| {
            let value = plot.values.get(index).copied().unwrap_or(f64::NAN);
            let at = value
                .is_finite()
                .then(|| y(value))
                .flatten()
                .map(|y| (bar_x(index, plot.offset), y));
            (index, at)
        });
        match plot.kind {
            PlotKind::Line => {
                let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
                let mut run = Vec::new();
                for (_, at) in points {
                    match at {
                        Some(point) => run.push(point),
                        None if !run.is_empty() => runs.push(std::mem::take(&mut run)),
                        None => {}
                    }
                }
                if !run.is_empty() {
                    runs.push(run);
                }
                marks.push(PlotMark::Line {
                    color: plot.color.clone(),
                    width: plot.width,
                    runs,
                });
            }
            PlotKind::Columns => marks.push(PlotMark::Columns {
                width: body,
                base_y,
                items: points
                    .filter_map(|(index, at)| {
                        let (x, y) = at?;
                        let color = plot
                            .colors
                            .get(index)
                            .cloned()
                            .flatten()
                            .unwrap_or_else(|| plot.color.clone());
                        Some((x, y, color))
                    })
                    .collect(),
            }),
            PlotKind::Dots => marks.push(PlotMark::Dots {
                color: plot.color.clone(),
                points: points.filter_map(|(_, at)| at).collect(),
            }),
        }
    }
    marks
}

impl Frame {
    /// Returns the crosshair for the pointer at `(x, y)`, using the loaded
    /// `display` bars, or `None` outside the panes.
    pub fn crosshair(&self, x: f64, y: f64, display: &[Bar]) -> Option<Crosshair> {
        let plot = self.layout.plot;
        if !(x >= 0.0 && x < plot.w && y >= 0.0 && y < self.layout.time_scale.y) {
            return None;
        }
        let step = self.interval_ms as f64;
        let time = self.view.time_at(x, plot.w, self.interval_ms);
        let slot = (time / step).floor() * step;
        let index = display
            .partition_point(|bar| bar.start_ms + step <= time)
            .min(display.len().saturating_sub(1));
        let bar = display
            .get(index)
            .filter(|bar| bar.start_ms <= time && time < bar.start_ms + step)
            .map(|_| index);
        let center = match bar {
            Some(i) => display[i].start_ms + step / 2.0,
            None => slot + step / 2.0,
        };
        let value_label = if plot.contains(x, y) {
            let (top, bottom) = self.price_range;
            (top > bottom).then(|| {
                let price = top - y / plot.h * (top - bottom);
                format_value(price, decimals_for(self.price_step).max(2))
            })
        } else {
            self.panes
                .iter()
                .find(|pane| pane.rect.contains(x, y))
                .map(|pane| {
                    let value =
                        pane.top - (y - pane.rect.y) / pane.rect.h * (pane.top - pane.bottom);
                    format_value(value, 2)
                })
        };
        Some(Crosshair {
            x: self.view.x_of(center, plot.w, self.interval_ms),
            y,
            value_label,
            time_label: format_timestamp(
                bar.map(|i| display[i].start_ms as i64)
                    .unwrap_or(slot as i64),
                self.interval_ms,
            ),
            bar,
        })
    }
}

/// Returns the linear drawing transform `PriceScaleMode` used by frames.
pub const SCALE_MODE: PriceScaleMode = PriceScaleMode::Linear;

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `n` one-minute candles rising by one from 100.
    fn candles(n: usize) -> Vec<Candle> {
        (0..n)
            .map(|i| {
                let open = 100.0 + i as f64;
                Candle {
                    start_ms: i as i64 * 60_000,
                    end_ms: (i as i64 + 1) * 60_000,
                    open,
                    high: open + 2.0,
                    low: open - 1.0,
                    close: open + 1.0,
                    volume: 10.0,
                    is_final: i + 1 < n,
                    revision: 0,
                    observed_ms: 0,
                }
            })
            .collect()
    }

    /// Panning moves time under the pointer; zoom keeps the anchor fixed.
    #[test]
    fn pan_and_zoom() {
        let mut view = View::default();
        view.show_latest(99 * 60_000, 60_000);
        assert!(view.follow);
        let before = view.time_at(300.0, 600.0, 60_000);
        view.zoom(2.0, 300.0, 600.0, 60_000);
        assert_eq!(view.spacing, DEFAULT_SPACING * 2.0);
        assert!((view.time_at(300.0, 600.0, 60_000) - before).abs() < 1e-6);
        view.zoom(1000.0, 300.0, 600.0, 60_000);
        assert_eq!(view.spacing, MAX_SPACING);
        let end = view.end_ms;
        view.pan(MAX_SPACING * 3.0, 60_000);
        assert_eq!(view.end_ms, end - 3.0 * 60_000.0);
        assert!(!view.follow);
        view.pan_bars(1.0, 60_000);
        assert_eq!(view.end_ms, end - 2.0 * 60_000.0);
    }

    /// Clamping keeps bars in sight and resumes following at the right edge.
    #[test]
    fn clamp_and_paging() {
        let mut view = View::default();
        view.show_latest(99 * 60_000, 60_000);
        view.pan(10_000.0, 60_000);
        view.clamp(0, 99 * 60_000, 600.0, 60_000);
        assert_eq!(view.end_ms, 3.0 * 60_000.0);
        assert!(view.wants_history(0, 600.0, 60_000));
        view.pan(-1e9, 60_000);
        view.clamp(0, 99 * 60_000, 600.0, 60_000);
        assert!(view.follow);
        assert!(!view.wants_history(0, 400.0, 60_000));
        view.zoom_to(60_000.0 * 10.0, 60_000.0 * 30.0, 400.0, 60_000);
        assert_eq!(view.spacing, 20.0);
        assert_eq!(view.end_ms, 60_000.0 * 30.0);
    }

    /// Panes take a share of the height and the price pane keeps the rest.
    #[test]
    fn layout_panes() {
        let layout = chart_layout(800.0, 600.0, 2).unwrap();
        assert_eq!(layout.plot.w, 800.0 - PRICE_SCALE_W);
        assert_eq!(layout.panes.len(), 2);
        assert!(layout.plot.h >= MIN_PLOT_H);
        assert!((layout.panes[1].bottom() - (600.0 - TIME_SCALE_H)).abs() < 1e-9);
        let crowded = chart_layout(800.0, 300.0, 6).unwrap();
        assert!(crowded.plot.h >= MIN_PLOT_H - 1e-9);
        assert!(chart_layout(50.0, 600.0, 0).is_none());
    }

    /// Candles land where chart-core puts them, shifted into the view, and
    /// the drawing transform agrees with the candle centers.
    #[test]
    fn frame_matches_chart_core() {
        let bars = candles(100);
        let display = display_bars(&bars, PriceStyle::Candles);
        let mut view = View::default();
        view.show_latest(99 * 60_000, 60_000);
        let frame = build_frame(&view, 600.0, 400.0, &bars, &display, 60_000, &[]).unwrap();
        let plot_w = 600.0 - PRICE_SCALE_W;
        let shown = (plot_w / DEFAULT_SPACING).ceil() as usize;
        assert!(frame.visible.len() >= shown - RIGHT_MARGIN_BARS as usize - 1);
        assert_eq!(frame.visible.end, 100);
        let last = frame.candles.last().unwrap();
        let expected = view.x_of(99.0 * 60_000.0 + 30_000.0, plot_w, 60_000);
        assert!((last.x - expected).abs() < 1e-6);
        assert!(!last.is_final);
        let viewport = frame.viewport.as_ref().unwrap();
        assert!((viewport.time.x(99 * 60_000) - last.x).abs() < 1e-6);
        let close_y = viewport.price.y(bars[99].close).unwrap();
        assert!((close_y - last.close_y).abs() < 1e-6);
        assert!(!frame.price_ticks.is_empty());
        assert!(!frame.time_ticks.is_empty());
        let hair = frame
            .crosshair(last.x + 1.0, 10.0, &display)
            .expect("inside the plot");
        assert_eq!(hair.bar, Some(99));
        assert!((hair.x - last.x).abs() < 1e-6);
        assert!(hair.value_label.is_some());
    }

    /// Heikin-Ashi bars are smoothed over the whole history, not the window.
    #[test]
    fn heikin_ashi_uses_full_history() {
        let bars = candles(50);
        let display = display_bars(&bars, PriceStyle::HeikinAshi);
        let window = display_bars(&bars[40..], PriceStyle::HeikinAshi);
        assert_ne!(display[40].open, window[0].open);
    }

    /// Labels use nice steps, separators and UTC dates.
    #[test]
    fn labels() {
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(7.0), 10.0);
        assert_eq!(decimals_for(0.05), 2);
        assert_eq!(format_value(1234567.891, 2), "1,234,567.89");
        assert_eq!(format_value(-0.001, 2), "0.00");
        assert_eq!(format_value(-12.5, 1), "-12.5");
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(20_454), (2026, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 5), 20_792);
        assert_eq!(
            format_time(20_792 * 86_400_000 + 3_600_000 * 13, 3_600_000),
            "13:00"
        );
        assert_eq!(format_time(20_792 * 86_400_000, 3_600_000), "5 Dec");
        assert_eq!(format_time(20_454 * 86_400_000, 30 * 86_400_000), "2026");
        assert_eq!(
            format_timestamp(20_792 * 86_400_000 + 60_000, 60_000),
            "5 Dec 2026 00:01"
        );
    }
}
