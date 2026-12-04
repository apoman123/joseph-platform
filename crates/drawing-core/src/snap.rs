// SPDX-License-Identifier: AGPL-3.0-only
//! The magnet: snapping the pointer to a bar's open, high, low or close.

use joseph_chart_core::Bar;

use crate::geom::Point;
use crate::transform::Viewport;

/// How strongly the pointer is pulled to prices.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Magnet {
    /// No snapping.
    #[default]
    Off,
    /// Snaps when the nearest OHLC price is within `radius_px` vertically.
    Weak {
        /// Reach in CSS pixels.
        radius_px: f64,
    },
    /// Always snaps to the nearest OHLC price of the bar under the pointer.
    Strong,
}

impl Magnet {
    /// The Terminal's weak magnet reach (`magnetSnap`'s default radius).
    pub const WEAK: Magnet = Magnet::Weak { radius_px: 18.0 };
}

/// Returns `point` snapped by `magnet` on `viewport`: moved to the open
/// time's x of the bar under it and to the y of that bar's nearest open,
/// high, low or close. `bars` are sorted by start time; a time at or after
/// a bar's start plus the interval is not under it. Returns `point`
/// unchanged when the magnet is off, no bar is under it or no price is
/// within reach.
pub fn snap(point: Point, viewport: &Viewport, bars: &[Bar], magnet: Magnet) -> Point {
    let reach = match magnet {
        Magnet::Off => return point,
        Magnet::Weak { radius_px } => radius_px,
        Magnet::Strong => f64::INFINITY,
    };
    let time = viewport.time.time(viewport.time.index_at(point.x)) as f64;
    let after = bars.partition_point(|bar| bar.start_ms <= time);
    let Some(bar) = after.checked_sub(1).map(|i| &bars[i]) else {
        return point;
    };
    if time >= bar.start_ms + viewport.time.interval_ms() as f64 {
        return point;
    }
    let mut best: Option<(f64, f64)> = None;
    for price in [bar.open, bar.high, bar.low, bar.close] {
        let Some(y) = viewport.price.y(price) else {
            continue;
        };
        let distance = (y - point.y).abs();
        if distance <= reach && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, y));
        }
    }
    match best {
        Some((_, y)) => Point::new(viewport.time.x(bar.start_ms as i64), y),
        None => point,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::{PriceAxis, PriceScaleMode, TimeAxis};

    /// Returns a 100 px tall viewport from price 0 to 100, one bar per
    /// minute every 10 px.
    fn view() -> Viewport {
        let time = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let price = PriceAxis::new(0.0, 100.0, 100.0, PriceScaleMode::Linear).unwrap();
        Viewport::new(time, price, 300.0).unwrap()
    }

    /// The weak magnet snaps within reach to the nearest price and the bar
    /// open; the strong one always snaps; off never does.
    #[test]
    fn snaps_to_ohlc() {
        let bars = [Bar {
            start_ms: 60_000.0,
            open: 40.0,
            high: 60.0,
            low: 30.0,
            close: 50.0,
        }];
        let view = view();
        let near_high = Point::new(14.0, 45.0);
        assert_eq!(
            snap(near_high, &view, &bars, Magnet::WEAK),
            Point::new(10.0, 40.0)
        );
        let far = Point::new(14.0, 5.0);
        assert_eq!(snap(far, &view, &bars, Magnet::WEAK), far);
        assert_eq!(
            snap(far, &view, &bars, Magnet::Strong),
            Point::new(10.0, 40.0)
        );
        assert_eq!(snap(near_high, &view, &bars, Magnet::Off), near_high);
        let past = Point::new(25.0, 45.0);
        assert_eq!(snap(past, &view, &bars, Magnet::Strong), past);
    }
}
