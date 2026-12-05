// SPDX-License-Identifier: MIT
//! Parsers for Yahoo's chart, spark and batch-quote replies.
//!
//! Prices arrive as binary floating-point numbers that Yahoo rounded to
//! single precision (`350.95001220703125`). They are read exactly from the
//! JSON text and rounded to the reply's `priceHint` decimals plus two, never
//! beyond the seven significant digits a single-precision value carries, and
//! never below `priceHint`. A row with any missing price is a slot without a
//! bar; a missing volume reads as zero.

use crate::normalize::number_decimal;
use joseph_market_core::MarketError;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Number;
use std::collections::{BTreeMap, HashMap};

use super::client::NOT_FOUND;

/// Decimals used when a reply carries no `priceHint`.
const DEFAULT_PRICE_HINT: u32 = 2;
/// Significant digits of a single-precision value.
const SINGLE_DIGITS: u32 = 7;

/// One bar as Yahoo sent it, before calendar placement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RawBar {
    /// Start time in UTC epoch milliseconds.
    pub ts_ms: u64,
    /// Opening price.
    pub open: Decimal,
    /// Highest price.
    pub high: Decimal,
    /// Lowest price.
    pub low: Decimal,
    /// Closing price.
    pub close: Decimal,
    /// Traded shares.
    pub volume: Decimal,
}

/// A listed split or bonus issue.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SplitEvent {
    /// Event time in UTC epoch milliseconds (the ex-date's session).
    pub ts_ms: u64,
    /// New shares per old share (`2` for a 2-for-1 split).
    pub ratio: Decimal,
}

/// The `meta` fields used from a chart reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ChartMeta {
    /// Yahoo ticker.
    pub symbol: String,
    /// Bar length Yahoo actually used, such as `1d` or `1h`.
    pub granularity: Option<String>,
    /// Latest regular-session price.
    pub regular_market_price: Option<Decimal>,
    /// Time of the latest regular-session price in UTC epoch milliseconds.
    pub regular_market_time_ms: Option<u64>,
    /// Decimals Yahoo quotes the symbol with.
    pub price_hint: u32,
}

/// A parsed chart reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Chart {
    /// Symbol details.
    pub meta: ChartMeta,
    /// Bars in time order, without empty slots or repeated times.
    pub bars: Vec<RawBar>,
    /// Split and bonus events in time order.
    pub splits: Vec<SplitEvent>,
}

/// One symbol's spark: daily closes and Yahoo's own day change.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Spark {
    /// Daily bar start times in UTC epoch milliseconds, ascending.
    pub times: Vec<u64>,
    /// Daily closes aligned with `times`; None for an empty slot.
    pub closes: Vec<Option<Decimal>>,
    /// Latest trade, extended hours included (`fulldayPrice`).
    pub fullday_price: Option<Decimal>,
    /// Yahoo's day change in percent (`fulldayChangePercent`).
    pub fullday_change_percent: Option<Decimal>,
}

/// One row of a batch quote.
#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    /// Yahoo ticker.
    pub symbol: String,
    /// Yahoo exchange code, such as `NMS` or `NSI`.
    pub exchange: Option<String>,
    /// Yahoo instrument type, such as `EQUITY` or `ETF`.
    pub quote_type: Option<String>,
    /// Latest regular-session price.
    pub price: Option<Decimal>,
    /// Market capitalization in the quote currency.
    pub market_cap: Option<Decimal>,
    /// Time of the latest price in UTC epoch milliseconds.
    pub time_ms: Option<u64>,
    /// Delay Yahoo reports for the exchange's data, in minutes.
    pub delayed_by_minutes: Option<u64>,
}

/// Rounds a Yahoo `value` read from single precision to `hint` decimals plus
/// two, keeping at most seven significant digits but never fewer decimals
/// than `hint`.
pub(crate) fn round_price(value: Decimal, hint: u32) -> Decimal {
    let integer_digits = value
        .abs()
        .trunc()
        .to_string()
        .trim_start_matches('0')
        .len() as u32;
    let decimals = (hint + 2).min(SINGLE_DIGITS.saturating_sub(integer_digits).max(hint));
    value.round_dp(decimals).normalize()
}

/// Parses an optional JSON number `raw` exactly.
fn decimal(raw: Option<&Number>) -> Option<Decimal> {
    raw.and_then(|raw| number_decimal(raw).ok())
}

/// Converts whole UTC epoch `seconds` to milliseconds, or None when negative.
fn seconds_ms(seconds: i64) -> Option<u64> {
    u64::try_from(seconds).ok()?.checked_mul(1_000)
}

/// Chart reply envelope.
#[derive(Deserialize)]
struct ChartEnvelope {
    /// Result or error.
    chart: ChartBody,
}

/// Chart result list; null (with an error object) for an unknown symbol.
#[derive(Deserialize)]
struct ChartBody {
    /// One result per symbol.
    result: Option<Vec<ChartResult>>,
}

/// One symbol's chart.
#[derive(Deserialize)]
struct ChartResult {
    /// Symbol details.
    meta: MetaBody,
    /// Bar times in UTC epoch seconds.
    #[serde(default)]
    timestamp: Vec<Option<i64>>,
    /// Price and volume columns.
    indicators: Indicators,
    /// Corporate events.
    #[serde(default)]
    events: Option<Events>,
}

/// Raw `meta` fields.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaBody {
    /// Yahoo ticker.
    #[serde(default)]
    symbol: String,
    /// Bar length used.
    data_granularity: Option<String>,
    /// Latest regular-session price.
    regular_market_price: Option<Number>,
    /// Time of that price in epoch seconds.
    regular_market_time: Option<i64>,
    /// Quoted decimals.
    price_hint: Option<u32>,
}

/// Indicator columns.
#[derive(Deserialize)]
struct Indicators {
    /// OHLCV columns (one entry).
    #[serde(default)]
    quote: Vec<Columns>,
}

/// OHLCV columns aligned with the timestamps.
#[derive(Default, Deserialize)]
struct Columns {
    /// Opens.
    #[serde(default)]
    open: Vec<Option<Number>>,
    /// Highs.
    #[serde(default)]
    high: Vec<Option<Number>>,
    /// Lows.
    #[serde(default)]
    low: Vec<Option<Number>>,
    /// Closes.
    #[serde(default)]
    close: Vec<Option<Number>>,
    /// Volumes.
    #[serde(default)]
    volume: Vec<Option<Number>>,
}

/// Corporate events keyed by event time.
#[derive(Deserialize)]
struct Events {
    /// Splits and bonus issues.
    #[serde(default)]
    splits: BTreeMap<String, SplitBody>,
}

/// One split event.
#[derive(Deserialize)]
struct SplitBody {
    /// Event time in epoch seconds.
    date: i64,
    /// New shares.
    numerator: Number,
    /// Old shares.
    denominator: Number,
}

/// Parses a chart reply `body`. Returns NOT_FOUND for Yahoo's error object
/// or an empty result and Unavailable for a malformed reply.
pub(crate) fn parse_chart(body: &[u8]) -> Result<Chart, MarketError> {
    let envelope: ChartEnvelope =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let Some(result) = envelope.chart.result.and_then(|mut list| {
        if list.is_empty() {
            None
        } else {
            Some(list.swap_remove(0))
        }
    }) else {
        return Err(NOT_FOUND);
    };
    let hint = result.meta.price_hint.unwrap_or(DEFAULT_PRICE_HINT).min(8);
    let meta = ChartMeta {
        symbol: result.meta.symbol,
        granularity: result.meta.data_granularity,
        regular_market_price: decimal(result.meta.regular_market_price.as_ref())
            .map(|price| round_price(price, hint)),
        regular_market_time_ms: result.meta.regular_market_time.and_then(seconds_ms),
        price_hint: hint,
    };
    let columns = result
        .indicators
        .quote
        .into_iter()
        .next()
        .unwrap_or_default();
    let cell = |column: &[Option<Number>], index: usize| decimal(column.get(index)?.as_ref());
    let mut bars: Vec<RawBar> = Vec::with_capacity(result.timestamp.len());
    for (index, stamp) in result.timestamp.iter().enumerate() {
        let Some(ts_ms) = stamp.and_then(seconds_ms) else {
            continue;
        };
        let (Some(open), Some(high), Some(low), Some(close)) = (
            cell(&columns.open, index),
            cell(&columns.high, index),
            cell(&columns.low, index),
            cell(&columns.close, index),
        ) else {
            continue;
        };
        if bars.last().is_some_and(|last| last.ts_ms >= ts_ms) {
            // Yahoo can repeat its last bar; a time going back is malformed.
            if bars.last().is_some_and(|last| last.ts_ms == ts_ms) {
                bars.pop();
            } else {
                return Err(MarketError::Unavailable);
            }
        }
        let volume = cell(&columns.volume, index).unwrap_or(Decimal::ZERO);
        bars.push(RawBar {
            ts_ms,
            open: round_price(open, hint),
            high: round_price(high, hint),
            low: round_price(low, hint),
            close: round_price(close, hint),
            volume: volume.max(Decimal::ZERO).trunc(),
        });
    }
    let mut splits: Vec<SplitEvent> = result
        .events
        .map(|events| events.splits.into_values().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|split| {
            let numerator = number_decimal(&split.numerator).ok()?;
            let denominator = number_decimal(&split.denominator).ok()?;
            if numerator <= Decimal::ZERO || denominator <= Decimal::ZERO {
                return None;
            }
            Some(SplitEvent {
                ts_ms: seconds_ms(split.date)?,
                ratio: numerator.checked_div(denominator)?,
            })
        })
        .collect();
    splits.sort_by_key(|split| split.ts_ms);
    Ok(Chart { meta, bars, splits })
}

/// One symbol's raw spark.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SparkBody {
    /// Bar times in epoch seconds.
    #[serde(default)]
    timestamp: Vec<Option<i64>>,
    /// Closes.
    #[serde(default)]
    close: Vec<Option<Number>>,
    /// Latest trade.
    fullday_price: Option<Number>,
    /// Day change in percent.
    fullday_change_percent: Option<Number>,
}

/// Parses a spark reply `body` keyed by Yahoo ticker. Symbols whose entry
/// is malformed are left out. Returns Unavailable when the body is not a
/// JSON object.
pub(crate) fn parse_spark(body: &[u8]) -> Result<HashMap<String, Spark>, MarketError> {
    let raw: HashMap<String, serde_json::Value> =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let mut out = HashMap::new();
    for (ticker, value) in raw {
        let Ok(spark) = serde_json::from_value::<SparkBody>(value) else {
            continue;
        };
        if spark.timestamp.len() != spark.close.len() {
            continue;
        }
        let mut times = Vec::with_capacity(spark.timestamp.len());
        let mut closes = Vec::with_capacity(spark.close.len());
        for (stamp, close) in spark.timestamp.iter().zip(&spark.close) {
            let Some(ts_ms) = stamp.and_then(seconds_ms) else {
                continue;
            };
            if times.last().is_some_and(|last| *last >= ts_ms) {
                continue;
            }
            times.push(ts_ms);
            closes
                .push(decimal(close.as_ref()).map(|price| round_price(price, DEFAULT_PRICE_HINT)));
        }
        out.insert(
            ticker,
            Spark {
                times,
                closes,
                fullday_price: decimal(spark.fullday_price.as_ref())
                    .map(|price| round_price(price, DEFAULT_PRICE_HINT)),
                fullday_change_percent: decimal(spark.fullday_change_percent.as_ref()),
            },
        );
    }
    Ok(out)
}

/// Batch-quote envelope.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuoteEnvelope {
    /// Results.
    quote_response: QuoteResults,
}

/// Batch-quote result list.
#[derive(Deserialize)]
struct QuoteResults {
    /// One row per known symbol.
    #[serde(default)]
    result: Vec<QuoteBody>,
}

/// One raw quote row.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuoteBody {
    /// Yahoo ticker.
    symbol: String,
    /// Exchange code.
    exchange: Option<String>,
    /// Instrument type.
    quote_type: Option<String>,
    /// Latest regular-session price.
    regular_market_price: Option<Number>,
    /// Market capitalization.
    market_cap: Option<Number>,
    /// Time of the latest price in epoch seconds.
    regular_market_time: Option<i64>,
    /// Data delay in minutes.
    exchange_data_delayed_by: Option<u64>,
    /// Quoted decimals.
    price_hint: Option<u32>,
}

/// Parses a batch-quote reply `body`. Returns Unavailable when malformed.
pub(crate) fn parse_quotes(body: &[u8]) -> Result<Vec<Quote>, MarketError> {
    let envelope: QuoteEnvelope =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    Ok(envelope
        .quote_response
        .result
        .into_iter()
        .map(|row| {
            let hint = row.price_hint.unwrap_or(DEFAULT_PRICE_HINT).min(8);
            Quote {
                symbol: row.symbol,
                exchange: row.exchange,
                quote_type: row.quote_type,
                price: decimal(row.regular_market_price.as_ref())
                    .filter(|price| *price > Decimal::ZERO)
                    .map(|price| round_price(price, hint)),
                market_cap: decimal(row.market_cap.as_ref())
                    .filter(|cap| *cap > Decimal::ZERO)
                    .map(|cap| cap.trunc()),
                time_ms: row.regular_market_time.and_then(seconds_ms),
                delayed_by_minutes: row.exchange_data_delayed_by,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic daily chart in Yahoo's documented shape: a null slot, a
    /// repeated last bar and a 3-for-2 bonus listed as a split.
    const DAILY: &str = r#"{"chart":{"result":[{"meta":{"currency":"INR","symbol":"EXAMPLE.NS",
        "exchangeName":"NSI","regularMarketPrice":101.5000002,"regularMarketTime":1704785400,
        "priceHint":2,"dataGranularity":"1d","exchangeTimezoneName":"Asia/Kolkata"},
        "timestamp":[1704685500,1704771900,1704858300,1704858300],
        "events":{"splits":{"1704771900":{"date":1704771900,"numerator":3,"denominator":2,"splitRatio":"3:2"}}},
        "indicators":{"quote":[{"open":[100.0,null,99.25,99.25],"high":[102.5,null,101.0,101.0],
        "low":[99.0,null,98.5,98.5],"close":[101.12000274658203,null,100.0,100.5],
        "volume":[1200,null,null,1500]}]}}],"error":null}}"#;

    /// Reads bars, skips empty slots, keeps the repeated bar's latest values
    /// and divides the split ratio exactly.
    #[test]
    fn parses_chart_rows_and_events() {
        let chart = parse_chart(DAILY.as_bytes()).unwrap();
        assert_eq!(chart.meta.symbol, "EXAMPLE.NS");
        assert_eq!(chart.meta.granularity.as_deref(), Some("1d"));
        assert_eq!(chart.meta.regular_market_price, Some(Decimal::new(1015, 1)));
        assert_eq!(chart.bars.len(), 2);
        assert_eq!(chart.bars[0].close, Decimal::new(10112, 2));
        assert_eq!(chart.bars[0].ts_ms, 1_704_685_500_000);
        assert_eq!(chart.bars[1].close, Decimal::new(1005, 1));
        assert_eq!(chart.bars[1].volume, Decimal::from(1500));
        assert_eq!(chart.splits.len(), 1);
        assert_eq!(chart.splits[0].ratio, Decimal::new(15, 1));
    }

    /// Maps Yahoo's error object to a clear not-found error and rejects junk.
    #[test]
    fn reports_unknown_symbols_and_malformed_replies() {
        let missing = r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#;
        assert!(
            matches!(parse_chart(missing.as_bytes()), Err(MarketError::DataError(text)) if text.contains("no data"))
        );
        assert!(matches!(
            parse_chart(b"<html>"),
            Err(MarketError::Unavailable)
        ));
        let backwards = r#"{"chart":{"result":[{"meta":{"symbol":"X"},"timestamp":[20,10],
            "indicators":{"quote":[{"open":[1,1],"high":[1,1],"low":[1,1],"close":[1,1],"volume":[1,1]}]}}]}}"#;
        assert!(matches!(
            parse_chart(backwards.as_bytes()),
            Err(MarketError::Unavailable)
        ));
    }

    /// Reads several symbols' sparks and leaves a malformed one out.
    #[test]
    fn parses_spark_batches() {
        let body = r#"{"AAA":{"timestamp":[1704810600,1704897000],"symbol":"AAA","close":[10.5,null],
            "fulldayPrice":10.75,"fulldayChangePercent":2.381,"chartPreviousClose":10.0},
            "BAD":{"timestamp":[1],"close":[1,2]}}"#;
        let sparks = parse_spark(body.as_bytes()).unwrap();
        assert_eq!(sparks.len(), 1);
        let aaa = &sparks["AAA"];
        assert_eq!(aaa.times, [1_704_810_600_000, 1_704_897_000_000]);
        assert_eq!(aaa.closes, [Some(Decimal::new(105, 1)), None]);
        assert_eq!(aaa.fullday_price, Some(Decimal::new(1075, 2)));
        assert_eq!(aaa.fullday_change_percent, Some(Decimal::new(2381, 3)));
        assert!(!sparks.contains_key("BAD"));
    }

    /// Reads batch quotes with market caps, exchanges and delays.
    #[test]
    fn parses_batch_quotes() {
        let body = r#"{"quoteResponse":{"result":[
            {"symbol":"AAA","exchange":"NMS","quoteType":"EQUITY","regularMarketPrice":12.5,
             "marketCap":1250000.0,"regularMarketTime":1704897000,"exchangeDataDelayedBy":15,"priceHint":2},
            {"symbol":"FUND","exchange":"PCX","quoteType":"ETF","regularMarketPrice":0}],"error":null}}"#;
        let quotes = parse_quotes(body.as_bytes()).unwrap();
        assert_eq!(quotes[0].market_cap, Some(Decimal::from(1_250_000)));
        assert_eq!(quotes[0].time_ms, Some(1_704_897_000_000));
        assert_eq!(quotes[0].delayed_by_minutes, Some(15));
        assert_eq!(quotes[1].price, None);
        assert_eq!(quotes[1].quote_type.as_deref(), Some("ETF"));
    }

    /// Removes single-precision noise without rounding real decimals away.
    #[test]
    fn rounds_single_precision_prices() {
        let round = |text: &str, hint| round_price(text.parse().unwrap(), hint).to_string();
        assert_eq!(round("350.95001220703125", 2), "350.95");
        assert_eq!(round("356.13751220703125", 2), "356.1375");
        assert_eq!(round("2852.6669921875", 2), "2852.667");
        assert_eq!(round("140123.453125", 2), "140123.45");
        assert_eq!(round("0.51230001449584961", 4), "0.5123");
    }
}
