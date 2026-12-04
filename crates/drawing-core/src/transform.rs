// SPDX-License-Identifier: AGPL-3.0-only
//! Chart coordinates: time ↔ x and price ↔ y.
//!
//! `joseph-chart-core` lays candles out with [`joseph_chart_core::layout`] but
//! exposes no reusable transform, so this module provides it and stays
//! consistent with that layout: [`TimeAxis::from_layout`] and
//! [`PriceAxis::from_layout`] reproduce its candle centers and price scale
//! exactly (see the tests).
//!
//! The time axis works in *bar index* space. With the loaded bar open times
//! it maps a time between two bars proportionally and extrapolates past
//! either end by the bar interval, so gaps (weekends, halts) take no room,
//! as in TradingView and OpenTern. Without bars (or with one) it is linear
//! in time from an origin, which is chart-core's layout: absent bars leave
//! space.

use joseph_chart_core::{Bar, CandleLayout};
use rust_decimal::prelude::FromPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use thiserror::Error;

use crate::anchor::Anchor;
use crate::geom::{Point, Rect};

/// Why a transform cannot be built.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum TransformError {
    /// The bar interval is not a positive number of milliseconds.
    #[error("bar interval must be positive, got {0} ms")]
    Interval(i64),
    /// The bar spacing or plot size is not a positive finite number.
    #[error("{0} must be positive and finite")]
    Size(&'static str),
    /// The bar open times are not strictly increasing.
    #[error("bar times must be strictly increasing")]
    Unordered,
    /// The price range is empty, inverted or invalid for the scale mode.
    #[error("invalid price range {bottom} to {top}")]
    PriceRange {
        /// Price at the bottom edge.
        bottom: f64,
        /// Price at the top edge.
        top: f64,
    },
}

/// Maps times to bar indexes and x pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeAxis {
    /// Open times of the loaded bars, strictly increasing (may be empty).
    bar_times: Vec<i64>,
    /// Time of index 0 when fewer than two bars are loaded.
    origin_ms: i64,
    /// Nominal bar duration, used to extrapolate past the bars.
    interval_ms: i64,
    /// X of bar index 0, in CSS pixels.
    origin_x: f64,
    /// Pixels from one bar to the next.
    bar_spacing: f64,
}

impl TimeAxis {
    /// Returns an axis over the bar open times `bar_times` with nominal
    /// `interval_ms`, placing bar index 0 at `origin_x` and one bar every
    /// `bar_spacing` pixels. With fewer than two bars the axis is linear in
    /// time from the first bar (or from 0 without bars).
    pub fn new(
        bar_times: Vec<i64>,
        interval_ms: i64,
        origin_x: f64,
        bar_spacing: f64,
    ) -> Result<TimeAxis, TransformError> {
        if interval_ms <= 0 {
            return Err(TransformError::Interval(interval_ms));
        }
        if !bar_spacing.is_finite() || bar_spacing <= 0.0 || !origin_x.is_finite() {
            return Err(TransformError::Size("bar spacing"));
        }
        if bar_times.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(TransformError::Unordered);
        }
        let origin_ms = bar_times.first().copied().unwrap_or(0);
        let bar_times = if bar_times.len() < 2 {
            Vec::new()
        } else {
            bar_times
        };
        Ok(TimeAxis {
            bar_times,
            origin_ms,
            interval_ms,
            origin_x,
            bar_spacing,
        })
    }

    /// Returns a linear axis: time `origin_ms` at `origin_x`, `interval_ms`
    /// per `bar_spacing` pixels, with no gaps collapsed.
    pub fn linear(
        origin_ms: i64,
        interval_ms: i64,
        origin_x: f64,
        bar_spacing: f64,
    ) -> Result<TimeAxis, TransformError> {
        let mut axis = TimeAxis::new(Vec::new(), interval_ms, origin_x, bar_spacing)?;
        axis.origin_ms = origin_ms;
        Ok(axis)
    }

    /// Returns the linear axis `joseph_chart_core::layout` uses for `bars`
    /// of `interval_ms` in a plot `width` pixels wide: the first bar's
    /// center at half a slot, absent bars leaving space. `None` for no bars.
    pub fn from_layout(bars: &[Bar], interval_ms: i64, width: f64) -> Option<TimeAxis> {
        let (first, last) = (bars.first()?.start_ms, bars.last()?.start_ms);
        let span = last - first + interval_ms as f64;
        let spacing = width * interval_ms as f64 / span;
        TimeAxis::linear(first as i64, interval_ms, spacing / 2.0, spacing).ok()
    }

    /// Returns the nominal bar duration in milliseconds.
    pub fn interval_ms(&self) -> i64 {
        self.interval_ms
    }

    /// Returns the pixels between consecutive bars.
    pub fn bar_spacing(&self) -> f64 {
        self.bar_spacing
    }

    /// Returns the fractional bar index of `time_ms`: exact at bar opens,
    /// proportional between bars and extrapolated by the interval outside.
    pub fn index(&self, time_ms: i64) -> f64 {
        let step = self.interval_ms as f64;
        let bars = &self.bar_times;
        let (Some(&first), Some(&last)) = (bars.first(), bars.last()) else {
            return (time_ms as f64 - self.origin_ms as f64) / step;
        };
        if time_ms <= first {
            return (time_ms - first) as f64 / step;
        }
        let last_index = bars.len() - 1;
        if time_ms >= last {
            return last_index as f64 + (time_ms - last) as f64 / step;
        }
        match bars.binary_search(&time_ms) {
            Ok(i) => i as f64,
            Err(i) => {
                let (a, b) = (bars[i - 1], bars[i]);
                (i - 1) as f64 + (time_ms - a) as f64 / (b - a) as f64
            }
        }
    }

    /// Returns the time at fractional bar `index`, the inverse of
    /// [`TimeAxis::index`], rounded to the millisecond (half away from zero).
    pub fn time(&self, index: f64) -> i64 {
        let step = self.interval_ms as f64;
        let bars = &self.bar_times;
        let (Some(&first), Some(&last)) = (bars.first(), bars.last()) else {
            return self.origin_ms.saturating_add((index * step).round() as i64);
        };
        let last_index = (bars.len() - 1) as f64;
        if index <= 0.0 {
            return first.saturating_add((index * step).round() as i64);
        }
        if index >= last_index {
            return last.saturating_add(((index - last_index) * step).round() as i64);
        }
        let i = index.floor() as usize;
        let (a, b) = (bars[i], bars[i + 1]);
        a + ((index - i as f64) * (b - a) as f64).round() as i64
    }

    /// Returns the open time of the bar slot nearest to fractional `index`
    /// (a loaded bar, or a whole number of intervals past either end).
    pub fn bar_time(&self, index: f64) -> i64 {
        self.time(index.round())
    }

    /// Returns the x pixel of `time_ms`.
    pub fn x(&self, time_ms: i64) -> f64 {
        self.x_of_index(self.index(time_ms))
    }

    /// Returns the x pixel of fractional bar `index`.
    pub fn x_of_index(&self, index: f64) -> f64 {
        self.origin_x + index * self.bar_spacing
    }

    /// Returns the fractional bar index at pixel `x`.
    pub fn index_at(&self, x: f64) -> f64 {
        (x - self.origin_x) / self.bar_spacing
    }
}

/// How prices map to the vertical axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PriceScaleMode {
    /// Equal price steps take equal pixels.
    #[default]
    Linear,
    /// Equal ratios take equal pixels; prices must be positive.
    Logarithmic,
}

/// Maps prices to y pixels for one pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriceAxis {
    /// Price at the top edge (`y = 0`).
    top: f64,
    /// Price at the bottom edge (`y = height`).
    bottom: f64,
    /// Pane height in CSS pixels.
    height: f64,
    /// Linear or logarithmic.
    mode: PriceScaleMode,
}

impl PriceAxis {
    /// Returns an axis showing `bottom` to `top` over `height` pixels in
    /// `mode`; `top` must exceed `bottom` (and both be positive when
    /// logarithmic).
    pub fn new(
        bottom: f64,
        top: f64,
        height: f64,
        mode: PriceScaleMode,
    ) -> Result<PriceAxis, TransformError> {
        if !height.is_finite() || height <= 0.0 {
            return Err(TransformError::Size("plot height"));
        }
        let valid = bottom.is_finite()
            && top.is_finite()
            && top > bottom
            && (mode == PriceScaleMode::Linear || bottom > 0.0);
        if !valid {
            return Err(TransformError::PriceRange { bottom, top });
        }
        Ok(PriceAxis {
            top,
            bottom,
            height,
            mode,
        })
    }

    /// Returns the linear axis of a `joseph_chart_core::layout` result drawn
    /// `height` pixels tall.
    pub fn from_layout(layout: &CandleLayout, height: f64) -> Result<PriceAxis, TransformError> {
        PriceAxis::new(
            layout.min_price,
            layout.max_price,
            height,
            PriceScaleMode::Linear,
        )
    }

    /// Returns the pane height in pixels.
    pub fn height(&self) -> f64 {
        self.height
    }

    /// Returns the scale mode.
    pub fn mode(&self) -> PriceScaleMode {
        self.mode
    }

    /// Returns `price` on the scale's axis (the log for logarithmic).
    fn scaled(&self, price: f64) -> f64 {
        match self.mode {
            PriceScaleMode::Linear => price,
            PriceScaleMode::Logarithmic => price.ln(),
        }
    }

    /// Returns the y pixel of `price`, or `None` when the price cannot be
    /// shown (not finite, or not positive on a log scale).
    pub fn y(&self, price: f64) -> Option<f64> {
        if !price.is_finite() || (self.mode == PriceScaleMode::Logarithmic && price <= 0.0) {
            return None;
        }
        let (top, bottom) = (self.scaled(self.top), self.scaled(self.bottom));
        Some(self.height * ((top - self.scaled(price)) / (top - bottom)))
    }

    /// Returns the price at pixel `y`, or `None` when `y` is not finite.
    pub fn price(&self, y: f64) -> Option<f64> {
        if !y.is_finite() {
            return None;
        }
        let (top, bottom) = (self.scaled(self.top), self.scaled(self.bottom));
        let scaled = top - y / self.height * (top - bottom);
        let price = match self.mode {
            PriceScaleMode::Linear => scaled,
            PriceScaleMode::Logarithmic => scaled.exp(),
        };
        price.is_finite().then_some(price)
    }
}

/// How a pixel price becomes an anchor price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceRounding {
    /// Fractional digits kept from the display float first (half away from
    /// zero); 10 as in the Terminal.
    pub decimals: u32,
    /// The instrument tick the price is then rounded to (half away from
    /// zero), if known.
    pub tick: Option<Decimal>,
}

impl Default for PriceRounding {
    /// Returns 10 decimals and no tick, the Terminal's `anchorPrice` default.
    fn default() -> Self {
        PriceRounding {
            decimals: 10,
            tick: None,
        }
    }
}

impl PriceRounding {
    /// Returns the exact anchor price for the display float `price`, or
    /// `None` when it is not finite or out of `Decimal`'s range.
    pub fn apply(&self, price: f64) -> Option<Decimal> {
        let value = Decimal::from_f64(price)?
            .round_dp_with_strategy(self.decimals, RoundingStrategy::MidpointAwayFromZero);
        Some(
            match self.tick {
                Some(tick) if tick > Decimal::ZERO => round_to_tick(value, tick),
                _ => value,
            }
            .normalize(),
        )
    }
}

/// Rounds `value` to the nearest multiple of the positive `tick`, half away
/// from zero; returns `value` unchanged for a non-positive tick.
pub fn round_to_tick(value: Decimal, tick: Decimal) -> Decimal {
    if tick <= Decimal::ZERO {
        return value;
    }
    (value / tick).round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero) * tick
}

/// The full transform of one chart pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewport {
    /// Time to x.
    pub time: TimeAxis,
    /// Price to y.
    pub price: PriceAxis,
    /// Pane width in CSS pixels.
    pub width: f64,
}

impl Viewport {
    /// Returns the pane `width` pixels wide over `time` and `price`.
    pub fn new(time: TimeAxis, price: PriceAxis, width: f64) -> Result<Viewport, TransformError> {
        if !width.is_finite() || width <= 0.0 {
            return Err(TransformError::Size("plot width"));
        }
        Ok(Viewport { time, price, width })
    }

    /// Returns the pane height in pixels.
    pub fn height(&self) -> f64 {
        self.price.height()
    }

    /// Returns the pane bounds, from the origin.
    pub fn bounds(&self) -> Rect {
        Rect::sized(self.width, self.height())
    }

    /// Returns the pixel position of `anchor`, or `None` when its price
    /// cannot be shown.
    pub fn point(&self, anchor: &Anchor) -> Option<Point> {
        Some(Point::new(
            self.time.x(anchor.time_ms),
            self.price.y(anchor.price_f64())?,
        ))
    }

    /// Returns the pixel positions of `anchors`, or `None` when any cannot
    /// be shown.
    pub fn points(&self, anchors: &[Anchor]) -> Option<Vec<Point>> {
        anchors.iter().map(|a| self.point(a)).collect()
    }

    /// Returns the anchor at pixel `point`: the exact time under it (`snap`
    /// false) or the open time of the nearest bar slot (`snap` true), and
    /// the price rounded per `rounding`. `None` when the point has no price.
    pub fn anchor(&self, point: Point, snap: bool, rounding: PriceRounding) -> Option<Anchor> {
        if !point.x.is_finite() {
            return None;
        }
        let index = self.time.index_at(point.x);
        let time_ms = if snap {
            self.time.bar_time(index)
        } else {
            self.time.time(index)
        };
        let price = rounding.apply(self.price.price(point.y)?)?;
        Some(Anchor::new(time_ms, price))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_chart_core::{PriceStyle, layout};

    /// Returns bars an hour apart with a two-hour gap after the third.
    fn gapped() -> TimeAxis {
        let h = 3_600_000;
        TimeAxis::new(vec![0, h, 2 * h, 5 * h, 6 * h], h, 10.0, 8.0).unwrap()
    }

    /// Gaps between bars take one slot, and times extrapolate past the ends.
    #[test]
    fn bar_index_collapses_gaps() {
        let axis = gapped();
        let h = 3_600_000;
        assert_eq!(axis.index(2 * h), 2.0);
        assert_eq!(axis.index(5 * h), 3.0);
        assert!((axis.index(3 * h + h / 2) - (2.0 + 1.5 / 3.0)).abs() < 1e-12);
        assert_eq!(axis.index(8 * h), 6.0);
        assert_eq!(axis.index(-h), -1.0);
        assert_eq!(axis.x(5 * h), 10.0 + 3.0 * 8.0);
    }

    /// `time` inverts `index` at bars, between bars and past both ends.
    #[test]
    fn time_inverts_index() {
        let axis = gapped();
        for t in [
            -7_200_000,
            0,
            1_800_000,
            3 * 3_600_000 + 17,
            5 * 3_600_000,
            9 * 3_600_000,
        ] {
            assert_eq!(axis.time(axis.index(t)), t, "{t}");
        }
        assert_eq!(axis.bar_time(2.6), 5 * 3_600_000);
    }

    /// The layout transform matches chart-core's candle centers and prices.
    #[test]
    fn matches_chart_core_layout() {
        let bar = |start_ms: f64, close: f64| Bar {
            start_ms,
            open: 10.0,
            high: close.max(10.0) + 1.0,
            low: close.min(10.0) - 1.0,
            close,
        };
        let bars = [bar(0.0, 11.0), bar(60_000.0, 12.0), bar(180_000.0, 9.0)];
        let laid = layout(&bars, PriceStyle::Candles, 60_000.0, 400.0, 300.0).unwrap();
        let time = TimeAxis::from_layout(&bars, 60_000, 400.0).unwrap();
        let price = PriceAxis::from_layout(&laid, 300.0).unwrap();
        for (bar, glyph) in bars.iter().zip(&laid.candles) {
            assert!((time.x(bar.start_ms as i64) - glyph.x).abs() < 1e-9);
            assert!((price.y(bar.close).unwrap() - glyph.close_y).abs() < 1e-9);
            assert!((price.y(bar.high).unwrap() - glyph.high_y).abs() < 1e-9);
        }
    }

    /// Log scales put equal ratios at equal distances and invert exactly.
    #[test]
    fn log_scale() {
        let axis = PriceAxis::new(10.0, 1000.0, 200.0, PriceScaleMode::Logarithmic).unwrap();
        assert!((axis.y(100.0).unwrap() - 100.0).abs() < 1e-9);
        assert!((axis.price(50.0).unwrap() - 316.227_766_016_837_9).abs() < 1e-6);
        assert_eq!(axis.y(-1.0), None);
        assert!(PriceAxis::new(0.0, 10.0, 100.0, PriceScaleMode::Logarithmic).is_err());
    }

    /// Pixel anchors keep 10 decimals, then round to the tick; snapping
    /// moves the time to the nearest bar slot.
    #[test]
    fn pixel_to_anchor() {
        let time = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let price = PriceAxis::new(100.0, 200.0, 100.0, PriceScaleMode::Linear).unwrap();
        let view = Viewport::new(time, price, 500.0).unwrap();
        let point = Point::new(26.0, 33.333);
        let exact = view.anchor(point, false, PriceRounding::default()).unwrap();
        assert_eq!(exact.time_ms, 156_000);
        assert_eq!(exact.price.to_string(), "166.667");
        let tick = PriceRounding {
            tick: Some(Decimal::new(5, 1)),
            ..PriceRounding::default()
        };
        let snapped = view.anchor(point, true, tick).unwrap();
        assert_eq!(snapped.time_ms, 180_000);
        assert_eq!(snapped.price.to_string(), "166.5");
        assert_eq!(view.point(&snapped).unwrap().x, 30.0);
    }

    /// Invalid inputs are reported, not turned into NaN pixels.
    #[test]
    fn rejects_invalid_axes() {
        assert_eq!(
            TimeAxis::new(vec![2, 1], 1, 0.0, 1.0),
            Err(TransformError::Unordered)
        );
        assert_eq!(
            TimeAxis::new(vec![], 0, 0.0, 1.0),
            Err(TransformError::Interval(0))
        );
        assert!(PriceAxis::new(5.0, 5.0, 100.0, PriceScaleMode::Linear).is_err());
        assert_eq!(
            round_to_tick(Decimal::new(1_234, 2), Decimal::new(5, 2)).to_string(),
            "12.35"
        );
    }
}
