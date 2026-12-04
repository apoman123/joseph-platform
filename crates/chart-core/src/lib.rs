// SPDX-License-Identifier: AGPL-3.0-only
//! Price transformations and pixel geometry shared by terminal renderers.

/// An OHLC observation projected from exact market prices for display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// Opening time in UTC epoch milliseconds.
    pub start_ms: f64,
    /// Opening price in quote currency.
    pub open: f64,
    /// Highest price in quote currency.
    pub high: f64,
    /// Lowest price in quote currency.
    pub low: f64,
    /// Closing or latest price in quote currency.
    pub close: f64,
}

/// Supported candlestick price transformations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceStyle {
    /// Display observed OHLC.
    Candles,
    /// Display smoothed Heikin-Ashi prices.
    HeikinAshi,
}

/// Pixel coordinates for one candle in the chart viewport.
pub struct CandleGlyph {
    /// Candle center measured from the left edge.
    pub x: f64,
    /// Opening price offset from the top edge.
    pub open_y: f64,
    /// Highest price offset from the top edge.
    pub high_y: f64,
    /// Lowest price offset from the top edge.
    pub low_y: f64,
    /// Closing price offset from the top edge.
    pub close_y: f64,
}

/// Layout for one linear time and price viewport.
pub struct CandleLayout {
    /// Lower bound of the visible price scale, including padding.
    pub min_price: f64,
    /// Upper bound of the visible price scale, including padding.
    pub max_price: f64,
    /// Width of the candle bodies in CSS pixels.
    pub body_width: f64,
    /// Glyphs in the same chronological order as the bars.
    pub candles: Vec<CandleGlyph>,
}

/// Projects `bars` in the given price `style` into a chart `width` and
/// `height` in CSS pixels. `interval_ms` is the nominal millisecond bar
/// duration. Absent bars leave space along the time axis. Returns `None`
/// for empty, invalid or unordered data, invalid dimensions or overflow.
pub fn layout(
    bars: &[Bar],
    style: PriceStyle,
    interval_ms: f64,
    width: f64,
    height: f64,
) -> Option<CandleLayout> {
    let first = bars.first()?.start_ms;
    let last = bars.last()?.start_ms;
    if [interval_ms, width, height]
        .into_iter()
        .any(|n| !n.is_finite() || n <= 0.0)
        || bars
            .windows(2)
            .any(|pair| pair[0].start_ms >= pair[1].start_ms)
        || bars.iter().any(|bar| {
            ![bar.start_ms, bar.open, bar.high, bar.low, bar.close]
                .into_iter()
                .all(f64::is_finite)
                || bar.high < bar.open.max(bar.close)
                || bar.low > bar.open.min(bar.close)
        })
    {
        return None;
    }

    let prices = transform(bars, style);
    let min = prices
        .iter()
        .map(|bar| bar.low)
        .fold(f64::INFINITY, f64::min);
    let max = prices
        .iter()
        .map(|bar| bar.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let padding = ((max - min) * 0.1).max(max.abs() * 0.000_01).max(0.000_01);
    let min = min - padding;
    let max = max + padding;
    let range = max - min;
    let span = last - first + interval_ms;
    if !range.is_finite() || !span.is_finite() || range <= 0.0 || span <= 0.0 {
        return None;
    }
    let y = |price| height * ((max - price) / range);
    let candles = prices
        .iter()
        .map(|bar| CandleGlyph {
            x: width * ((bar.start_ms - first + interval_ms / 2.0) / span),
            open_y: y(bar.open),
            high_y: y(bar.high),
            low_y: y(bar.low),
            close_y: y(bar.close),
        })
        .collect();
    Some(CandleLayout {
        min_price: min,
        max_price: max,
        body_width: (width * (interval_ms / span) * 0.66).clamp(1.0, 24.0),
        candles,
    })
}

/// Returns `bars` in the price `style`, in the same order and with the same
/// times. Heikin-Ashi smoothing starts from the first bar, so a renderer that
/// shows a window of a longer history transforms the whole history and lays
/// out the visible slice with [`PriceStyle::Candles`].
pub fn transform(bars: &[Bar], style: PriceStyle) -> Vec<Bar> {
    let mut previous = None;
    bars.iter()
        .map(|&bar| match style {
            PriceStyle::Candles => bar,
            PriceStyle::HeikinAshi => {
                let transformed = heikin_ashi(bar, previous);
                previous = Some(transformed);
                transformed
            }
        })
        .collect()
}

/// Transforms `bar` using the prior smoothed bar, or the observed open and
/// close for the first bar. The resulting candle retains the observation time.
fn heikin_ashi(bar: Bar, previous: Option<Bar>) -> Bar {
    let seed = previous.unwrap_or(bar);
    let open = seed.open * 0.5 + seed.close * 0.5;
    let close = bar.open * 0.25 + bar.high * 0.25 + bar.low * 0.25 + bar.close * 0.25;
    Bar {
        start_ms: bar.start_ms,
        open,
        close,
        high: bar.high.max(open).max(close),
        low: bar.low.min(open).min(close),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing bar leaves a gap between the first and third candle centers.
    #[test]
    fn preserves_missing_time_slots() {
        let first = Bar {
            start_ms: 0.0,
            open: 11.0,
            high: 13.0,
            low: 10.0,
            close: 12.0,
        };
        let last = Bar {
            start_ms: 120_000.0,
            ..first
        };
        let layout = layout(&[first, last], PriceStyle::Candles, 60_000.0, 300.0, 200.0).unwrap();
        assert_eq!(layout.candles[0].x, 50.0);
        assert_eq!(layout.candles[1].x, 250.0);
    }

    /// Transforming a whole series matches the layout of that series.
    #[test]
    fn transform_matches_layout_prices() {
        let bars = [
            Bar {
                start_ms: 0.0,
                open: 10.0,
                high: 18.0,
                low: 8.0,
                close: 14.0,
            },
            Bar {
                start_ms: 60_000.0,
                open: 24.0,
                high: 30.0,
                low: 20.0,
                close: 26.0,
            },
        ];
        let smoothed = transform(&bars, PriceStyle::HeikinAshi);
        assert_eq!((smoothed[1].open, smoothed[1].close), (12.25, 25.0));
        assert_eq!(transform(&bars, PriceStyle::Candles), bars);
        let direct = layout(&bars, PriceStyle::HeikinAshi, 60_000.0, 200.0, 100.0).unwrap();
        let staged = layout(&smoothed, PriceStyle::Candles, 60_000.0, 200.0, 100.0).unwrap();
        assert_eq!(direct.min_price, staged.min_price);
        assert_eq!(direct.candles[1].open_y, staged.candles[1].open_y);
    }

    /// A gap-up smoothed candle can open below the new bar's observed low.
    #[test]
    fn heikin_ashi_uses_previous_smoothed_prices() {
        let first = Bar {
            start_ms: 0.0,
            open: 10.0,
            high: 18.0,
            low: 8.0,
            close: 14.0,
        };
        let next = Bar {
            start_ms: 60_000.0,
            open: 24.0,
            high: 30.0,
            low: 20.0,
            close: 26.0,
        };
        let initial = heikin_ashi(first, None);
        assert_eq!((initial.open, initial.close), (12.0, 12.5));
        let transformed = heikin_ashi(next, Some(initial));
        assert_eq!((transformed.open, transformed.close), (12.25, 25.0));
        assert_eq!((transformed.low, transformed.high), (12.25, 30.0));
        assert_eq!(transformed.start_ms, next.start_ms);
    }
}
