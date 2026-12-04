// SPDX-License-Identifier: AGPL-3.0-only
//! Browser-side chart geometry and market overview layout.

use joseph_chart_core::{Bar, PriceStyle, layout};
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
mod heatmap;

/// Projects OHLC bars onto a chart of `width` by `height` CSS pixels.
///
/// `bars` contains repeating [UTC milliseconds, open, high, low, close].
/// `interval_ms` is the nominal bar duration and determines candle width.
/// Returns [price min, price max, bar width] followed by repeated
/// [center x, open y, high y, low y, close y]. Invalid inputs return an empty
/// vector. Time without a bar remains visible as horizontal space.
#[wasm_bindgen]
pub fn candle_layout(bars: &[f64], interval_ms: f64, width: f64, height: f64) -> Vec<f64> {
    project_candles(bars, PriceStyle::Candles, interval_ms, width, height)
}

/// Projects Heikin-Ashi candles derived from `bars`, packed as UTC
/// milliseconds, open, high, low and close. Dimensions are CSS pixels and
/// `interval_ms` is the nominal duration. Returns the same geometry as
/// [`candle_layout`] or an empty vector for invalid input.
#[wasm_bindgen]
pub fn heikin_ashi_layout(bars: &[f64], interval_ms: f64, width: f64, height: f64) -> Vec<f64> {
    project_candles(bars, PriceStyle::HeikinAshi, interval_ms, width, height)
}

/// Converts packed `bars` into the chart core model with the given `style`,
/// nominal duration `interval_ms` and viewport dimensions in CSS pixels.
/// Returns packed browser geometry or an empty vector when layout is unavailable.
fn project_candles(
    bars: &[f64],
    style: PriceStyle,
    interval_ms: f64,
    width: f64,
    height: f64,
) -> Vec<f64> {
    let (values, remainder) = bars.as_chunks::<5>();
    if !remainder.is_empty() {
        return Vec::new();
    }
    let series: Vec<_> = values
        .iter()
        .map(|&[start_ms, open, high, low, close]| Bar {
            start_ms,
            open,
            high,
            low,
            close,
        })
        .collect();
    let Some(chart) = layout(&series, style, interval_ms, width, height) else {
        return Vec::new();
    };
    let mut packed = Vec::with_capacity(3 + bars.len());
    packed.extend([chart.min_price, chart.max_price, chart.body_width]);
    for candle in chart.candles {
        packed.extend([
            candle.x,
            candle.open_y,
            candle.high_y,
            candle.low_y,
            candle.close_y,
        ]);
    }
    packed
}

/// Squarifies `weights` in a `width` by `height` pixel rectangle.
///
/// Weights must be finite and greater than zero. Returns [x, y, width,
/// height] per tile in input order, in pixel coordinates. Invalid dimensions
/// or weights return an empty vector.
#[wasm_bindgen]
pub fn treemap_layout(weights: &[f64], width: f64, height: f64) -> Vec<f64> {
    if weights.is_empty()
        || [width, height, width * height]
            .into_iter()
            .any(|n| !n.is_finite() || n <= 0.0)
        || weights
            .iter()
            .any(|weight| !weight.is_finite() || *weight <= 0.0)
    {
        return Vec::new();
    }

    let mut tiles: Vec<_> = weights.iter().copied().enumerate().collect();
    tiles.sort_by(|left, right| right.1.total_cmp(&left.1));
    let top = tiles[0].1;
    let sum = weights.iter().map(|weight| weight / top).sum::<f64>();
    for (_, weight) in &mut tiles {
        *weight = (*weight / top) * (width * height / sum);
    }

    let mut result = vec![0.0; weights.len() * 4];
    let (mut x, mut y, mut remaining_w, mut remaining_h) = (0.0, 0.0, width, height);
    let mut remaining = tiles.as_slice();
    while let Some(&(_, largest)) = remaining.first() {
        let short_edge = remaining_w.min(remaining_h);
        if short_edge <= 0.0 || largest <= 0.0 {
            break;
        }
        let mut area = largest;
        let mut len = 1;
        let mut worst = worst_aspect(area, largest, largest, short_edge);
        for &(_, next) in &remaining[1..] {
            let candidate = worst_aspect(area + next, largest, next, short_edge);
            if candidate > worst {
                break;
            }
            worst = candidate;
            area += next;
            len += 1;
        }
        let strip = area / short_edge;
        let vertical = remaining_w >= remaining_h;
        let mut offset = 0.0;
        for &(index, area) in &remaining[..len] {
            let extent = area / strip;
            let bounds = if vertical {
                [x, y + offset, strip, extent]
            } else {
                [x + offset, y, extent, strip]
            };
            result[index * 4..index * 4 + 4].copy_from_slice(&bounds);
            offset += extent;
        }
        if vertical {
            x += strip;
            remaining_w -= strip;
        } else {
            y += strip;
            remaining_h -= strip;
        }
        remaining = &remaining[len..];
    }
    result
}

/// Returns the worst tile aspect ratio of a row with area `sum`, largest
/// and smallest tile areas `max` and `min`, and row length `side`.
fn worst_aspect(sum: f64, max: f64, min: f64, side: f64) -> f64 {
    let ratio = (side / sum).powi(2);
    (ratio * max).max(1.0 / (ratio * min))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that layout preserves proportional areas, bounds and input order.
    #[test]
    fn treemap_preserves_areas_and_does_not_overlap() {
        let weights = [1.0, 10.0, 4.0, 3.0, 2.0];
        let result = treemap_layout(&weights, 300.0, 200.0);
        let rectangles: Vec<_> = result.as_chunks::<4>().0.iter().collect();
        for (index, rect) in rectangles.iter().enumerate() {
            assert!((rect[2] * rect[3] - weights[index] * 3000.0).abs() < 0.000_1);
            assert!(rect[0] >= 0.0 && rect[1] >= 0.0);
            assert!(rect[0] + rect[2] <= 300.000_1 && rect[1] + rect[3] <= 200.000_1);
            for other in &rectangles[..index] {
                assert!(
                    rect[0] + rect[2] <= other[0] + 0.000_1
                        || other[0] + other[2] <= rect[0] + 0.000_1
                        || rect[1] + rect[3] <= other[1] + 0.000_1
                        || other[1] + other[3] <= rect[1] + 0.000_1
                );
            }
        }
    }

    /// Verifies that an absent bar keeps a gap in the chart coordinate system.
    #[test]
    fn chart_keeps_time_gaps() {
        let values = [
            0.0, 11.0, 13.0, 10.0, 12.0, 120_000.0, 12.0, 14.0, 10.0, 11.0,
        ];
        let geometry = candle_layout(&values, 60_000.0, 300.0, 200.0);
        assert_eq!(geometry[3], 50.0);
        assert_eq!(geometry[8], 250.0);
    }
}
