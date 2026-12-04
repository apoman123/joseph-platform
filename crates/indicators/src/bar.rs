// SPDX-License-Identifier: AGPL-3.0-only
//! OHLCV input bars and the price sources derived from them.

/// One closed or still-forming bar in the analysis domain.
///
/// Prices and volume are `f64` because indicator math is approximate by
/// nature; order paths keep exact decimals and never read these values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// Inclusive bar start in UTC epoch milliseconds.
    pub time_ms: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing or latest price.
    pub close: f64,
    /// Traded volume, or `NaN` when the source publishes none.
    pub volume: f64,
}

impl Bar {
    /// Returns a bar starting at `time_ms` with the given OHLCV values.
    pub const fn new(
        time_ms: i64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
    ) -> Self {
        Self {
            time_ms,
            open,
            high,
            low,
            close,
            volume,
        }
    }
}

/// A per-bar price series selectable as an indicator input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PriceSource {
    /// Opening price.
    Open,
    /// Highest price.
    High,
    /// Lowest price.
    Low,
    /// Closing price.
    Close,
    /// Mean of high and low.
    Hl2,
    /// Mean of high, low and close.
    Hlc3,
    /// Mean of open, high, low and close.
    Ohlc4,
    /// Mean of high, low and twice the close.
    Hlcc4,
    /// Traded volume.
    Volume,
}

impl PriceSource {
    /// Every source, in the order input menus list them.
    pub const ALL: [Self; 9] = [
        Self::Open,
        Self::High,
        Self::Low,
        Self::Close,
        Self::Hl2,
        Self::Hlc3,
        Self::Ohlc4,
        Self::Hlcc4,
        Self::Volume,
    ];

    /// Returns the stable lowercase name used in inputs and saved settings.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::High => "high",
            Self::Low => "low",
            Self::Close => "close",
            Self::Hl2 => "hl2",
            Self::Hlc3 => "hlc3",
            Self::Ohlc4 => "ohlc4",
            Self::Hlcc4 => "hlcc4",
            Self::Volume => "volume",
        }
    }

    /// Parses the stable `name` of a source.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.name() == name)
    }

    /// Returns this source's value on `bar`.
    pub fn of(self, bar: &Bar) -> f64 {
        match self {
            Self::Open => bar.open,
            Self::High => bar.high,
            Self::Low => bar.low,
            Self::Close => bar.close,
            Self::Hl2 => (bar.high + bar.low) / 2.0,
            Self::Hlc3 => (bar.high + bar.low + bar.close) / 3.0,
            Self::Ohlc4 => (bar.open + bar.high + bar.low + bar.close) / 4.0,
            Self::Hlcc4 => (bar.high + bar.low + 2.0 * bar.close) / 4.0,
            Self::Volume => bar.volume,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks derived sources and the name round trip.
    #[test]
    fn derives_sources_and_round_trips_names() {
        let bar = Bar::new(0, 1.0, 4.0, 0.0, 3.0, 10.0);
        assert_eq!(PriceSource::Hl2.of(&bar), 2.0);
        assert_eq!(PriceSource::Hlc3.of(&bar), 7.0 / 3.0);
        assert_eq!(PriceSource::Ohlc4.of(&bar), 2.0);
        assert_eq!(PriceSource::Hlcc4.of(&bar), 2.5);
        for source in PriceSource::ALL {
            assert_eq!(PriceSource::from_name(source.name()), Some(source));
        }
        assert_eq!(PriceSource::from_name("vwap"), None);
    }
}
