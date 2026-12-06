// SPDX-License-Identifier: MIT
//! Exact decimal parsing, candle normalization and backward history paging.

use jiff::Timestamp;
use joseph_contracts::{Candle, FeedState, Source};
use joseph_market_core::POLL_SETTLE_MS;
use joseph_market_core::{HistoryWindow, MarketError, Series};
use rust_decimal::Decimal;
use serde_json::Number;
use std::future::Future;

/// Tolerated venue clock lead, in milliseconds, for a pushed closed bar.
const CLOSE_SKEW_MS: u64 = 1_000;

/// Parses a venue decimal string without rounding and normalizes trailing
/// zeros for the v1 wire representation. Returns Unavailable on precision loss
/// or for text other than an optional sign, digits and one point.
pub(crate) fn exact_decimal(raw: &str) -> Result<Decimal, MarketError> {
    if !raw
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
    {
        return Err(MarketError::Unavailable);
    }
    Decimal::from_str_exact(raw)
        .map(|value| value.normalize())
        .map_err(|_| MarketError::Unavailable)
}

/// Parses a JSON number `raw` from its original text, so binary floating
/// point never rounds the value. Accepts an exponent, as some venues emit for
/// small quantities. Returns Unavailable for values outside Decimal's range.
pub(crate) fn number_decimal(raw: &Number) -> Result<Decimal, MarketError> {
    let text = raw.to_string();
    if text.contains(['e', 'E']) {
        return Decimal::from_scientific(&text)
            .map(|value| value.normalize())
            .map_err(|_| MarketError::Unavailable);
    }
    exact_decimal(&text)
}

/// Parses an unsigned decimal integer string `raw` such as a millisecond time.
pub(crate) fn integer(raw: &str) -> Result<u64, MarketError> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(MarketError::Unavailable);
    }
    raw.parse().map_err(|_| MarketError::Unavailable)
}

/// Converts whole UTC epoch `seconds` to milliseconds, rejecting overflow.
pub(crate) fn seconds_to_ms(seconds: u64) -> Result<u64, MarketError> {
    seconds.checked_mul(1_000).ok_or(MarketError::Unavailable)
}

/// Converts an RFC 3339 UTC timestamp `raw` to epoch milliseconds, rejecting
/// times before the epoch and sub-millisecond residues.
pub(crate) fn rfc3339_ms(raw: &str) -> Result<u64, MarketError> {
    let time: Timestamp = raw.parse().map_err(|_| MarketError::Unavailable)?;
    if time.subsec_nanosecond() % 1_000_000 != 0 {
        return Err(MarketError::Unavailable);
    }
    u64::try_from(time.as_millisecond()).map_err(|_| MarketError::Unavailable)
}

/// Formats UTC epoch `ms` as an RFC 3339 timestamp for a venue query.
pub(crate) fn rfc3339(ms: u64) -> Result<String, MarketError> {
    let ms = i64::try_from(ms).map_err(|_| MarketError::Unavailable)?;
    Timestamp::from_millisecond(ms)
        .map(|time| time.to_string())
        .map_err(|_| MarketError::Unavailable)
}

/// Returns whether a REST bar ending at `end_ms` has closed by `now_ms`.
pub(crate) const fn rest_final(end_ms: u64, now_ms: u64) -> bool {
    end_ms <= now_ms
}

/// Returns whether a REST bar ending at `end_ms` of a polled venue has
/// settled by `now_ms`, [`POLL_SETTLE_MS`] after its end.
pub(crate) const fn settled_final(end_ms: u64, now_ms: u64) -> bool {
    end_ms.saturating_add(POLL_SETTLE_MS) <= now_ms
}

/// Returns whether a pushed bar ending at `end_ms` is final at receipt time
/// `now_ms`, given the venue's `confirmed` flag. A closure announced more
/// than a second before the local end is treated as still forming.
pub(crate) const fn pushed_final(confirmed: bool, end_ms: u64, now_ms: u64) -> bool {
    confirmed && end_ms <= now_ms.saturating_add(CLOSE_SKEW_MS)
}

/// Venue bar values, already converted to exact decimals and UTC milliseconds.
pub(crate) struct Ohlcv {
    /// Inclusive bar start in UTC epoch milliseconds.
    pub start_ms: u64,
    /// Optional venue-reported exclusive end, cross-checked against the grid.
    pub end_ms: Option<u64>,
    /// Opening price.
    pub open: Decimal,
    /// Highest price.
    pub high: Decimal,
    /// Lowest price.
    pub low: Decimal,
    /// Latest or closing price.
    pub close: Decimal,
    /// Volume in the base asset.
    pub base_volume: Decimal,
    /// Optional turnover in the quote asset.
    pub quote_turnover: Option<Decimal>,
    /// Optional count of trades.
    pub trade_count: Option<u64>,
}

/// Receipt metadata attached to a normalized bar.
pub(crate) struct Receipt {
    /// Venue and transport label.
    pub source: Source,
    /// Provenance state.
    pub feed_state: FeedState,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
    /// Optional venue event time in UTC epoch milliseconds.
    pub event_ts_ms: Option<u64>,
    /// Whether the bar is closed.
    pub is_final: bool,
}

/// Converts `bar` to a canonical `series` candle with `receipt` metadata.
/// Returns Unavailable for an off-grid start, a mismatched end, or negative
/// volume or turnover. High and low are widened to contain open and close.
pub(crate) fn candle(series: &Series, bar: Ohlcv, receipt: Receipt) -> Result<Candle, MarketError> {
    let end_ms = series
        .timeframe
        .end_of(bar.start_ms)
        .ok_or(MarketError::Unavailable)?;
    if bar.end_ms.is_some_and(|end| end != end_ms)
        || bar.base_volume < Decimal::ZERO
        || bar
            .quote_turnover
            .is_some_and(|quote| quote < Decimal::ZERO)
    {
        return Err(MarketError::Unavailable);
    }
    Ok(Candle {
        instrument_id: series.instrument.clone(),
        timeframe: series.timeframe,
        start_ms: bar.start_ms,
        end_ms,
        open: bar.open,
        high: bar.high.max(bar.open).max(bar.close),
        low: bar.low.min(bar.open).min(bar.close),
        close: bar.close,
        base_volume: bar.base_volume,
        quote_turnover: bar.quote_turnover,
        trade_count: bar.trade_count,
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final: receipt.is_final,
        revision: 0,
        source: receipt.source,
        feed_state: receipt.feed_state,
        received_at_ms: receipt.received_at_ms,
        event_ts_ms: receipt.event_ts_ms,
    })
}

/// Pages `window` backwards from its end in requests of at most `page_bars`
/// bar slots. `fetch(start, end, bars)` returns ascending candles opening in
/// `[start, end)`. Returns Unavailable when a page is out of order, out of
/// range or longer than requested; the result is ascending.
pub(crate) async fn page_backward<F, Fut>(
    window: &HistoryWindow,
    page_bars: u64,
    mut fetch: F,
) -> Result<Vec<Candle>, MarketError>
where
    F: FnMut(u64, u64, u64) -> Fut,
    Fut: Future<Output = Result<Vec<Candle>, MarketError>>,
{
    let timeframe = window.series.timeframe;
    let mut pages = Vec::new();
    let mut total = 0;
    let mut end = window.to_ms;
    while end > window.from_ms && total < window.limit {
        let bars = page_bars.min(window.limit - total);
        let last = timeframe.floor(end - 1).ok_or(MarketError::Unavailable)?;
        let lookback = i64::try_from(bars - 1).map_err(|_| MarketError::Unavailable)?;
        let start = timeframe
            .shift(last, -lookback)
            .map_or(window.from_ms, |start| start.max(window.from_ms));
        let rows = fetch(start, end, bars).await?;
        if rows.len() as u64 > bars
            || rows
                .iter()
                .any(|row| row.start_ms < start || row.start_ms >= end)
            || rows
                .windows(2)
                .any(|pair| pair[0].start_ms >= pair[1].start_ms)
        {
            return Err(MarketError::Unavailable);
        }
        total += rows.len() as u64;
        pages.push(rows);
        end = start;
    }
    Ok(pages.into_iter().rev().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_contracts::Timeframe;

    /// Verifies exact precision and rejects input outside the numeric slice.
    #[test]
    fn decimals_preserve_precision_or_reject() {
        assert_eq!(exact_decimal("59827.5000").unwrap().to_string(), "59827.5");
        assert_eq!(
            exact_decimal("0.0000000000000000000000000001")
                .unwrap()
                .scale(),
            28
        );
        assert!(exact_decimal("0.00000000000000000000000000001").is_err());
        assert!(exact_decimal("1e3").is_err());
        let number: Number = serde_json::from_str("30927.68066226").unwrap();
        assert_eq!(
            number_decimal(&number).unwrap().to_string(),
            "30927.68066226"
        );
        let small: Number = serde_json::from_str("1.5e-5").unwrap();
        assert_eq!(number_decimal(&small).unwrap().to_string(), "0.000015");
        assert!(integer("-1").is_err());
        assert_eq!(integer("1700000000000").unwrap(), 1_700_000_000_000);
    }

    /// Converts RFC 3339 venue times in both directions.
    #[test]
    fn converts_rfc3339_times() {
        assert_eq!(
            rfc3339_ms("2023-10-04T16:25:00.000000000Z").unwrap(),
            1_696_436_700_000
        );
        assert!(rfc3339_ms("2023-10-04T16:25:00.000000001Z").is_err());
        assert!(rfc3339_ms("1969-12-31T23:59:59Z").is_err());
        assert_eq!(rfc3339(1_696_436_700_000).unwrap(), "2023-10-04T16:25:00Z");
    }

    /// Requests aligned pages newest first and returns them in ascending order.
    #[tokio::test]
    async fn pages_backwards_over_aligned_windows() {
        let window = HistoryWindow {
            series: Series {
                instrument: "bybit:perp:BTCUSDT".parse().unwrap(),
                timeframe: Timeframe::Minute,
            },
            from_ms: 60_000,
            to_ms: 330_000,
            limit: 5,
        };
        let mut requests = Vec::new();
        let rows = page_backward(&window, 2, |start, end, bars| {
            requests.push((start, end, bars));
            let series = window.series.clone();
            async move {
                (start..end)
                    .step_by(60_000)
                    .map(|start_ms| {
                        candle(
                            &series,
                            Ohlcv {
                                start_ms,
                                end_ms: None,
                                open: Decimal::ONE,
                                high: Decimal::ONE,
                                low: Decimal::ONE,
                                close: Decimal::ONE,
                                base_volume: Decimal::ZERO,
                                quote_turnover: None,
                                trade_count: None,
                            },
                            Receipt {
                                source: Source::MOCK_REST,
                                feed_state: FeedState::Live,
                                received_at_ms: 0,
                                event_ts_ms: None,
                                is_final: true,
                            },
                        )
                    })
                    .collect()
            }
        })
        .await
        .unwrap();
        assert_eq!(
            requests,
            [
                (240_000, 330_000, 2),
                (120_000, 240_000, 2),
                (60_000, 120_000, 1)
            ]
        );
        let starts: Vec<_> = rows.iter().map(|row| row.start_ms).collect();
        assert_eq!(starts, [60_000, 120_000, 180_000, 240_000, 300_000]);
    }
}
