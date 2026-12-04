// SPDX-License-Identifier: AGPL-3.0-only
//! Candles on an exchange session calendar and their aggregation.
//!
//! Sources that publish one-minute or daily bars derive every longer
//! interval here, on the instrument's session grid, after any corporate-action
//! normalization, so an aggregate never straddles two price bases.

use crate::{
    MarketError, Series,
    calendar::{ExchangeCalendar, intraday_ms},
};
use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Source, Timeframe};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

/// Prices and quantities of one bar before calendar placement.
#[derive(Clone, Debug, PartialEq)]
pub struct BarValues {
    /// Opening price.
    pub open: Decimal,
    /// Highest price, widened to contain open and close.
    pub high: Decimal,
    /// Lowest price, widened to contain open and close.
    pub low: Decimal,
    /// Closing price.
    pub close: Decimal,
    /// Base volume, clamped at zero.
    pub base_volume: Decimal,
    /// Optional quote turnover.
    pub quote_turnover: Option<Decimal>,
    /// Optional trade count.
    pub trade_count: Option<u64>,
    /// Optional source event time in UTC epoch milliseconds.
    pub event_ts_ms: Option<u64>,
}

impl BarValues {
    /// Returns values with the four prices `open`, `high`, `low` and `close`
    /// and `base_volume`, without turnover, count or event time.
    pub const fn ohlcv(
        open: Decimal,
        high: Decimal,
        low: Decimal,
        close: Decimal,
        base_volume: Decimal,
    ) -> Self {
        Self {
            open,
            high,
            low,
            close,
            base_volume,
            quote_turnover: None,
            trade_count: None,
            event_ts_ms: None,
        }
    }
}

/// Receipt metadata of a session bar.
#[derive(Clone, Copy, Debug)]
pub struct BarReceipt {
    /// Provenance label.
    pub source: Source,
    /// Provenance state.
    pub feed_state: FeedState,
    /// Receipt time in UTC epoch milliseconds.
    pub now_ms: u64,
    /// Explicit finality; None makes the bar final once it has ended.
    pub is_final: Option<bool>,
}

/// Builds the `series` candle starting at `start_ms` on `calendar` from
/// `values` and `receipt`. High and low are widened to contain open and
/// close and volume is clamped at zero. Returns Unavailable when no session
/// holds the start.
pub fn session_candle(
    calendar: &ExchangeCalendar,
    series: &Series,
    start_ms: u64,
    values: BarValues,
    receipt: BarReceipt,
) -> Result<Candle, MarketError> {
    let end_ms = calendar
        .end_of(series.timeframe, start_ms)
        .ok_or(MarketError::Unavailable)?;
    Ok(Candle {
        instrument_id: series.instrument.clone(),
        timeframe: series.timeframe,
        start_ms,
        end_ms,
        open: values.open,
        high: values.high.max(values.open).max(values.close),
        low: values.low.min(values.open).min(values.close),
        close: values.close,
        base_volume: values.base_volume.max(Decimal::ZERO),
        quote_turnover: values.quote_turnover,
        trade_count: values.trade_count,
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final: receipt.is_final.unwrap_or(end_ms <= receipt.now_ms),
        revision: 0,
        source: receipt.source,
        feed_state: receipt.feed_state,
        received_at_ms: receipt.now_ms,
        event_ts_ms: values.event_ts_ms,
    })
}

/// Returns the sum of `values`, or None when any is missing.
fn optional_sum(values: impl IntoIterator<Item = Option<Decimal>>) -> Option<Decimal> {
    values.into_iter().sum()
}

/// Merges the ascending constituents `group` of the `timeframe` bar starting
/// at `start_ms` on `calendar`. The aggregate is final once it has ended by
/// `now_ms` and by `covered_to_ms` and every constituent is final.
fn merge_group(
    group: &[Candle],
    calendar: &ExchangeCalendar,
    timeframe: Timeframe,
    start_ms: u64,
    now_ms: u64,
    covered_to_ms: u64,
    source: Option<Source>,
) -> Result<Candle, MarketError> {
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        return Err(MarketError::Unavailable);
    };
    let end_ms = calendar
        .end_of(timeframe, start_ms)
        .ok_or(MarketError::Unavailable)?;
    let counts: Option<Vec<u64>> = group.iter().map(|bar| bar.trade_count).collect();
    let mut methods: Vec<Option<BuyVolumeMethod>> = Vec::new();
    for bar in group {
        if !methods.contains(&bar.taker_buy_method) {
            methods.push(bar.taker_buy_method);
        }
    }
    let one_method = methods.len() == 1;
    let taker = optional_sum(group.iter().map(|bar| bar.taker_buy_base_volume));
    let volume: Decimal = group.iter().map(|bar| bar.base_volume).sum();
    let taker = taker
        .filter(|_| one_method)
        .map(|taker| taker.max(Decimal::ZERO).min(volume));
    Ok(Candle {
        instrument_id: first.instrument_id.clone(),
        timeframe,
        start_ms,
        end_ms,
        open: first.open,
        high: group.iter().map(|bar| bar.high).max().unwrap_or(first.high),
        low: group.iter().map(|bar| bar.low).min().unwrap_or(first.low),
        close: last.close,
        base_volume: volume.max(Decimal::ZERO),
        quote_turnover: optional_sum(group.iter().map(|bar| bar.quote_turnover)),
        trade_count: counts.map(|counts| counts.iter().sum()),
        taker_buy_method: taker.and(methods.first().copied().flatten()),
        taker_buy_base_volume: taker,
        is_final: end_ms <= now_ms
            && end_ms <= covered_to_ms
            && group.iter().all(|bar| bar.is_final),
        revision: 0,
        source: source.unwrap_or(first.source),
        feed_state: first.feed_state,
        received_at_ms: now_ms,
        event_ts_ms: group.iter().filter_map(|bar| bar.event_ts_ms).max(),
    })
}

/// Aggregates shorter `bars` of one series onto the `timeframe` grid of
/// `calendar`, one aggregate per grid bar with constituents. Duplicate starts
/// keep the last bar. `covered_to_ms` bounds the constituent data known to be
/// complete; `source` optionally relabels the aggregates. Returns
/// InvalidRequest when the constituents mix series or do not tile
/// `timeframe`.
pub fn aggregate(
    bars: &[Candle],
    calendar: &ExchangeCalendar,
    timeframe: Timeframe,
    now_ms: u64,
    covered_to_ms: u64,
    source: Option<Source>,
) -> Result<Vec<Candle>, MarketError> {
    let mut by_start: BTreeMap<u64, &Candle> = BTreeMap::new();
    for bar in bars {
        by_start.insert(bar.start_ms, bar);
    }
    let Some(first) = by_start.values().next() else {
        return Ok(Vec::new());
    };
    let (instrument, small) = (first.instrument_id.clone(), first.timeframe);
    if small != timeframe && !calendar.contains(timeframe, small) {
        return Err(MarketError::InvalidRequest(
            "constituent bars do not tile the requested timeframe",
        ));
    }
    let mut groups: BTreeMap<u64, Vec<Candle>> = BTreeMap::new();
    for bar in by_start.into_values() {
        if bar.instrument_id != instrument || bar.timeframe != small {
            return Err(MarketError::InvalidRequest(
                "aggregate needs bars of one series",
            ));
        }
        let start = calendar
            .floor(timeframe, bar.start_ms)
            .ok_or(MarketError::Unavailable)?;
        groups.entry(start).or_default().push(bar.clone());
    }
    groups
        .iter()
        .map(|(start, group)| {
            merge_group(
                group,
                calendar,
                timeframe,
                *start,
                now_ms,
                covered_to_ms,
                source,
            )
        })
        .collect()
}

/// Returns whether `timeframe` is shorter than one session.
pub const fn is_intraday(timeframe: Timeframe) -> bool {
    intraday_ms(timeframe).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::{XNYS, XTAI};

    /// 2026-11-25 09:00 Taipei in epoch milliseconds.
    const TPE_OPEN: u64 = 1_795_568_400_000;
    /// One minute in milliseconds.
    const MINUTE: u64 = 60_000;

    /// Builds a final minute bar of 2330 at `start` closing at `close` with `volume`.
    fn minute(start: u64, close: i64, volume: i64) -> Candle {
        let series = Series {
            instrument: "twse:stock:2330".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let price = Decimal::from(close);
        let mut values = BarValues::ohlcv(price, price, price, price, volume.into());
        values.trade_count = Some(1);
        session_candle(
            &XTAI,
            &series,
            start,
            values,
            BarReceipt {
                source: Source::MOCK_REST,
                feed_state: FeedState::Live,
                now_ms: TPE_OPEN + 86_400_000,
                is_final: None,
            },
        )
        .unwrap()
    }

    /// Cuts the last hour of a Taiwan session at 13:30 and sums quantities.
    #[test]
    fn aggregates_on_the_session_grid() {
        let last_hour = TPE_OPEN + 4 * 3_600_000;
        let bars = [
            minute(TPE_OPEN, 100, 1),
            minute(TPE_OPEN + MINUTE, 102, 2),
            minute(last_hour, 99, 3),
            minute(last_hour + 29 * MINUTE, 101, 4),
        ];
        let hours = aggregate(
            &bars,
            &XTAI,
            Timeframe::Hour,
            TPE_OPEN + 86_400_000,
            u64::MAX,
            None,
        )
        .unwrap();
        assert_eq!(hours.len(), 2);
        assert_eq!(
            (hours[0].open, hours[0].close, hours[0].high),
            (100.into(), 102.into(), 102.into())
        );
        assert_eq!(hours[1].end_ms, last_hour + 30 * MINUTE);
        assert_eq!(hours[1].trade_count, Some(2));
        assert!(hours.iter().all(|bar| bar.is_final));
        let day = aggregate(
            &bars,
            &XTAI,
            Timeframe::Day,
            TPE_OPEN + 86_400_000,
            u64::MAX,
            None,
        )
        .unwrap();
        assert_eq!(day[0].base_volume, Decimal::from(10));
        assert_eq!((day[0].low, day[0].high), (99.into(), 102.into()));
        let open = aggregate(
            &bars,
            &XTAI,
            Timeframe::Day,
            TPE_OPEN + 86_400_000,
            last_hour,
            None,
        )
        .unwrap();
        assert!(
            !open[0].is_final,
            "constituents are not complete through the close"
        );
    }

    /// Rejects constituents that do not tile or mix series.
    #[test]
    fn rejects_untileable_input() {
        let bars = [minute(TPE_OPEN, 100, 1)];
        let mut weekly = bars[0].clone();
        weekly.timeframe = Timeframe::Week;
        assert!(aggregate(&[weekly], &XNYS, Timeframe::Month, 0, 0, None).is_err());
        let mut other = minute(TPE_OPEN + MINUTE, 100, 1);
        other.timeframe = Timeframe::FiveMinutes;
        assert!(
            aggregate(
                &[bars[0].clone(), other],
                &XTAI,
                Timeframe::Hour,
                0,
                0,
                None
            )
            .is_err()
        );
        assert!(
            aggregate(&[], &XTAI, Timeframe::Hour, 0, 0, None)
                .unwrap()
                .is_empty()
        );
        assert!(is_intraday(Timeframe::TwelveHours) && !is_intraday(Timeframe::Day));
    }
}
