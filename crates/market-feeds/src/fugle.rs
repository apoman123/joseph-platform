// SPDX-License-Identifier: MIT
//! Fugle Taiwan stock and ETF candles with confirmed corporate-action adjustment.
//!
//! Joseph IDs are `twse:{stock,etf}:{code}` and `tpex:{stock,etf}:{code}`,
//! such as `twse:etf:0050`. History reads Fugle's per-symbol market-data API
//! (`/marketdata/v1.0/stock/{intraday,historical}/candles/{symbol}`) with the
//! `X-API-KEY` header: one-minute bars from 2023-05-23 and daily bars from
//! 2010. Longer intervals are aggregated on the XTAI session calendar.
//! [Fugle historical candles](https://developer.fugle.tw/docs/data/http-api/historical/candles/)
//!
//! With `JOSEPH_FUGLE_ADJUSTED_DAILY` on (the default), daily history uses
//! Fugle's confirmed adjusted values, and historical minute OHLC is scaled by
//! the same symbol's same-day "adjusted daily close / raw daily close" before
//! any aggregation, so hourly, weekly and monthly bars never straddle two
//! price bases. Volume and turnover stay as reported, today's bars stay
//! native, and missing, mismatched or unconfirmed evidence is a data error
//! rather than a raw value labelled adjusted. Without the setting every
//! interval stays raw. Fugle publishes no bar for a quiet minute, so fetches
//! state the spans they delivered completely.
//!
//! The free tier allows 60 requests a minute: requests are paced one per
//! second, a fetch makes at most twelve history calls (newest first), and
//! live bars poll today's intraday candles every ten seconds while the
//! market is open.

use crate::{
    credentials::Secret,
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{exact_decimal, number_decimal},
};
use futures_util::future::BoxFuture;
use jiff::{civil::Date, tz::TimeZone};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, PriceAdjustment, Provider, Source, Timeframe,
    Transport, Venue,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort,
    MarketError, Series, Span,
    calendar::XTAI,
    coverage,
    price_basis::{DailyPriceNormalizer, Factors, daily_factors},
    session_bars::{self, BarReceipt, BarValues},
};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// Path of the stock market-data API below the origin.
const PATH: &str = "/marketdata/v1.0/stock";
/// First date with one-minute history.
const MINUTE_START: Date = Date::constant(2023, 5, 23);
/// First date with daily history.
const DAILY_START: Date = Date::constant(2010, 1, 1);
/// History calls one fetch may make.
const MAX_CALLS: usize = 12;
/// Days of minute history per request.
const MINUTE_STEP_DAYS: i64 = 30;
/// Days of daily history per request.
const DAILY_STEP_DAYS: i64 = 300;
/// Delay between requests within the free tier's 60 per minute.
const REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// Default delay between live polls while the market is open.
pub const POLL_INTERVAL: Duration = Duration::from_secs(10);
/// Delay between live polls while the market is closed.
const CLOSED_POLL_INTERVAL: Duration = Duration::from_secs(300);
/// Largest number of bars one history request is asked for.
const HISTORY_PAGE: u64 = 5_000;
/// Provenance label of Fugle history and polls.
const REST: Source = Source::provider(Provider::Fugle, Transport::Rest);
/// One civil day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// Taipei's offset from UTC in milliseconds.
const TAIPEI_OFFSET_MS: u64 = 8 * 3_600_000;
/// Session open after Taipei midnight, as an offset from UTC midnight.
const OPEN_AFTER_UTC_MIDNIGHT_MS: u64 = 3_600_000;
/// Taipei time of the closing auction within its day.
const AUCTION_MS_OF_DAY: u64 = (13 * 60 + 30) * 60_000;
/// Age past its start after which a minute bar is final.
const MINUTE_FINAL_LAG_MS: u64 = 120_000;
/// Message for a request without a configured key.
const MISSING_KEY: &str =
    "Fugle data needs a key: configure JOSEPH_FUGLE_API_KEY or JOSEPH_FUGLE_API_KEY_FILE";
/// Message for a key Fugle rejected.
const REJECTED_KEY: &str = "Fugle rejected the API key; check JOSEPH_FUGLE_API_KEY";
/// Message for missing daily adjustment evidence.
const MISSING_EVIDENCE: &str = "Fugle daily adjustment evidence is unavailable";

/// Fugle market-data origin.
pub struct FugleEndpoints {
    /// HTTP origin serving `/marketdata/v1.0/stock`.
    pub rest: String,
}

impl Default for FugleEndpoints {
    /// Uses the production origin.
    fn default() -> Self {
        Self {
            rest: "https://api.fugle.tw".into(),
        }
    }
}

/// Returns the `JOSEPH_FUGLE_ADJUSTED_DAILY` setting for the raw `value`:
/// true when unset or empty, true for `1`, `true`, `yes` or `on` in any case
/// with surrounding spaces, and false for any other value.
pub fn adjusted_daily_setting(value: Option<&str>) -> bool {
    match value {
        None | Some("") => true,
        Some(text) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
    }
}

/// Spaces requests at least one interval apart.
struct Pacer {
    /// Minimum delay between requests.
    interval: Duration,
    /// Earliest start of the next request.
    next: tokio::sync::Mutex<Option<tokio::time::Instant>>,
}

impl Pacer {
    /// Waits until the next request may start and reserves the slot after it.
    async fn wait(&self) {
        if self.interval.is_zero() {
            return;
        }
        let mut next = self.next.lock().await;
        let now = tokio::time::Instant::now();
        let start = next.filter(|at| *at > now).unwrap_or(now);
        if start > now {
            tokio::time::sleep_until(start).await;
        }
        *next = Some(start + self.interval);
    }
}

/// Fugle candles for Taiwan stocks and ETFs, polled for live bars.
pub struct Fugle {
    /// Transport, settings and caches shared with live polls.
    inner: Arc<Inner>,
    /// Delay between live polls while the market is open.
    poll_interval: Duration,
}

/// Shared Fugle transport and normalization state.
struct Inner {
    /// Bounded HTTP client.
    http: reqwest::Client,
    /// Configured origin.
    endpoints: FugleEndpoints,
    /// API key, read on every request; None when unconfigured.
    api_key: Option<Secret>,
    /// Whether historical OHLC is normalized for corporate actions.
    adjusted_daily: bool,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Daily factor cache shared across timeframes.
    normalizer: DailyPriceNormalizer,
    /// Request pacing within the free tier.
    pacer: Pacer,
}

impl Fugle {
    /// Builds a Fugle source for `endpoints` with the optional `api_key`,
    /// normalizing historical OHLC when `adjusted_daily` is set and
    /// timestamping data with `clock`. Returns Unavailable if the HTTP client
    /// cannot initialize. A missing key is reported per request.
    pub fn new(
        endpoints: FugleEndpoints,
        api_key: Option<Secret>,
        adjusted_daily: bool,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Self::build(
            endpoints,
            api_key,
            adjusted_daily,
            clock,
            REQUEST_INTERVAL,
            POLL_INTERVAL,
        )
    }

    /// Builds a source like `new` with the request spacing `request_interval`
    /// and live poll delay `poll_interval`.
    fn build(
        endpoints: FugleEndpoints,
        api_key: Option<Secret>,
        adjusted_daily: bool,
        clock: Arc<dyn Clock>,
        request_interval: Duration,
        poll_interval: Duration,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            inner: Arc::new(Inner {
                http: http::client()?,
                endpoints,
                api_key,
                adjusted_daily,
                normalizer: DailyPriceNormalizer::new(clock.clone()),
                clock,
                pacer: Pacer {
                    interval: request_interval,
                    next: tokio::sync::Mutex::default(),
                },
            }),
            poll_interval,
        })
    }

    /// Returns a stream polling the previous and current bars of `series`,
    /// slowly while the market is closed. A failed poll ends the stream with
    /// its error, so the market application backfills and retries.
    fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        symbol(&series.instrument)?;
        if self.inner.api_key.is_none() {
            return Err(MarketError::NotConfigured(MISSING_KEY));
        }
        let inner = self.inner.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let now = inner.clock.now_ms();
                let timeframe = series.timeframe;
                let current = XTAI.floor(timeframe, now).ok_or(MarketError::Unavailable)?;
                let start = XTAI.shift(timeframe, current, -1).unwrap_or(current);
                let end = XTAI.end_of(timeframe, current).ok_or(MarketError::Unavailable)?;
                let fetched = inner.coverage(&series, start, end, None).await?;
                for mut candle in fetched.candles {
                    candle.feed_state = FeedState::Poll;
                    yield candle;
                }
                let delay = if XTAI.is_open(now) {
                    interval
                } else {
                    CLOSED_POLL_INTERVAL.max(interval)
                };
                tokio::time::sleep(delay).await;
            }
        }))
    }
}

/// Returns the Fugle symbol of `instrument` after checking that it is a TWSE
/// or TPEx stock or ETF with an uppercase alphanumeric code; others return
/// InvalidRequest.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let valid = matches!(instrument.venue(), Venue::Twse | Venue::Tpex)
        && matches!(
            instrument.market_type(),
            MarketType::Stock | MarketType::Etf
        )
        && id.len() <= 12
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest(
            "invalid Fugle Taiwan stock code",
        ))
    }
}

/// Returns the Taipei date of UTC epoch `ms`.
fn taipei_date(ms: u64) -> Result<Date, MarketError> {
    XTAI.local_day(ms).ok_or(MarketError::Unavailable)
}

/// Returns the 09:00 Taipei regular open on `day` in UTC epoch milliseconds.
fn at_open(day: Date) -> Result<u64, MarketError> {
    let midnight = day
        .at(0, 0, 0, 0)
        .to_zoned(TimeZone::UTC)
        .map_err(|_| MarketError::Unavailable)?
        .timestamp()
        .as_millisecond();
    u64::try_from(midnight)
        .map(|ms| ms + OPEN_AFTER_UTC_MIDNIGHT_MS)
        .map_err(|_| MarketError::Unavailable)
}

/// Returns `day` moved by `days` civil days.
fn add_days(day: Date, days: i64) -> Result<Date, MarketError> {
    day.checked_add(jiff::Span::new().days(days))
        .map_err(|_| MarketError::Unavailable)
}

/// Parses a Fugle number or decimal string `value` exactly.
fn decimal(value: &Value) -> Result<Decimal, MarketError> {
    match value {
        Value::Number(number) => number_decimal(number),
        Value::String(text) => exact_decimal(text),
        _ => Err(MarketError::Unavailable),
    }
}

/// Returns the field `name` of `row` as a decimal.
fn field(row: &Map<String, Value>, name: &str) -> Result<Decimal, MarketError> {
    decimal(row.get(name).ok_or(MarketError::Unavailable)?)
}

/// Rejects a `body` that names another exchange than `instrument`'s venue.
fn check_exchange(body: &Map<String, Value>, instrument: &Instrument) -> Result<(), MarketError> {
    let exchange = body
        .get("exchange")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if exchange.eq_ignore_ascii_case(instrument.venue().as_str()) {
        Ok(())
    } else {
        Err(MarketError::DataError(
            "fugle response exchange differs from the requested venue",
        ))
    }
}

/// Returns whether `body` confirms adjusted prices.
fn confirms_adjusted(body: &Map<String, Value>) -> bool {
    body.get("adjusted") == Some(&Value::Bool(true))
}

/// Returns the end of the newest final bar in `bars`, or zero.
fn final_end(bars: &[Candle]) -> u64 {
    bars.iter()
        .filter(|bar| bar.is_final)
        .map(|bar| bar.end_ms)
        .max()
        .unwrap_or(0)
}

/// Returns the span from the first bar's start to the last bar's end.
fn delivered(bars: &[Candle]) -> Option<Span> {
    Some((bars.first()?.start_ms, bars.last()?.end_ms))
}

impl Inner {
    /// Returns the label of normalized aggregates and daily bars.
    fn adjusted_source(&self) -> Source {
        if self.adjusted_daily {
            REST.adjusted()
        } else {
            REST
        }
    }

    /// Requests `path` below the stock API with query `params`. Returns None
    /// for Fugle's no-data 404, NotConfigured without a key or for a rejected
    /// key, RateLimited for throttles and Unavailable for other failures or a
    /// body that is not a JSON object.
    async fn request(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Option<Map<String, Value>>, MarketError> {
        let key = self
            .api_key
            .as_ref()
            .ok_or(MarketError::NotConfigured(MISSING_KEY))?
            .read(MISSING_KEY)
            .await?;
        self.pacer.wait().await;
        let url = format!("{}{PATH}/{path}", self.endpoints.rest.trim_end_matches('/'));
        let request = self.http.get(url).query(params).header("X-API-KEY", key);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        match reply.status {
            404 => Ok(None),
            401 | 403 => Err(MarketError::NotConfigured(REJECTED_KEY)),
            200..=299 => match serde_json::from_slice(&reply.body) {
                Ok(Value::Object(body)) => Ok(Some(body)),
                _ => Err(MarketError::Unavailable),
            },
            _ => Err(MarketError::Unavailable),
        }
    }

    /// Requests historical candles of `code` from `from` to `to` inclusive at
    /// the minute or daily `timeframe`, adjusted when `adjusted` is set.
    async fn historical(
        &self,
        code: &str,
        from: Date,
        to: Date,
        timeframe: Timeframe,
        adjusted: bool,
    ) -> Result<Option<Map<String, Value>>, MarketError> {
        let resolution = if timeframe == Timeframe::Minute {
            "1"
        } else {
            "D"
        };
        self.request(
            &format!("historical/candles/{code}"),
            &[
                ("from", from.to_string()),
                ("to", to.to_string()),
                ("timeframe", resolution.into()),
                ("sort", "asc".into()),
                ("adjusted", adjusted.to_string()),
            ],
        )
        .await
    }

    /// Rejects daily history at `timeframe` whose `body` does not confirm the
    /// adjustment this source asked for, rather than mixing price bases.
    fn check_adjustment(
        &self,
        body: &Map<String, Value>,
        timeframe: Timeframe,
    ) -> Result<(), MarketError> {
        if timeframe == Timeframe::Day && self.adjusted_daily && !confirms_adjusted(body) {
            return Err(MarketError::DataError(
                "Fugle did not confirm adjusted history; refusing to mix price bases",
            ));
        }
        Ok(())
    }

    /// Parses the `data` rows of `body` for `instrument` at the minute or
    /// daily `timeframe`, folding the separate 13:30 closing auction into the
    /// 13:29 minute and converting minute volume from lots to shares.
    /// Returns DataError for another exchange or symbol and Unavailable for
    /// malformed rows.
    fn bars(
        &self,
        body: &Map<String, Value>,
        instrument: &Instrument,
        timeframe: Timeframe,
    ) -> Result<Vec<Candle>, MarketError> {
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .ok_or(MarketError::Unavailable)?;
        check_exchange(body, instrument)?;
        match body.get("symbol") {
            None | Some(Value::Null) => {}
            Some(Value::String(code)) if code == instrument.venue_market_id() => {}
            Some(_) => {
                return Err(MarketError::DataError(
                    "fugle response symbol differs from request",
                ));
            }
        }
        let mut rows = data
            .iter()
            .map(|row| {
                let row = row.as_object().ok_or(MarketError::Unavailable)?;
                let date = match row.get("date") {
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                    None => return Err(MarketError::Unavailable),
                };
                Ok((date, row))
            })
            .collect::<Result<Vec<_>, MarketError>>()?;
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        let series = Series {
            instrument: instrument.clone(),
            timeframe,
        };
        let source = if timeframe == Timeframe::Day && confirms_adjusted(body) {
            REST.adjusted()
        } else {
            REST
        };
        let now = self.clock.now_ms();
        let mut by_start: BTreeMap<u64, Candle> = BTreeMap::new();
        for (date, row) in rows {
            let (start, auction) = if timeframe == Timeframe::Minute {
                let moment: jiff::Timestamp = date
                    .parse()
                    .map_err(|_| MarketError::DataError("fugle minute lacks timezone"))?;
                let raw =
                    u64::try_from(moment.as_millisecond()).map_err(|_| MarketError::Unavailable)?;
                let auction = (raw + TAIPEI_OFFSET_MS) % DAY_MS == AUCTION_MS_OF_DAY;
                let start = XTAI
                    .floor(Timeframe::Minute, if auction { raw - 1 } else { raw })
                    .ok_or(MarketError::Unavailable)?;
                (start, auction)
            } else {
                let day: Date = date.parse().map_err(|_| MarketError::Unavailable)?;
                (at_open(day)?, false)
            };
            let mut volume = match row.get("volume") {
                Some(value) => decimal(value)?,
                None => Decimal::ZERO,
            };
            if timeframe == Timeframe::Minute {
                volume *= Decimal::from(1_000);
            }
            let (open, high, low, close) = (
                field(row, "open")?,
                field(row, "high")?,
                field(row, "low")?,
                field(row, "close")?,
            );
            let previous = by_start.get(&start).filter(|_| auction);
            let values = match previous {
                Some(previous) => BarValues::ohlcv(
                    previous.open,
                    previous.high.max(high),
                    previous.low.min(low),
                    close,
                    volume + previous.base_volume,
                ),
                None => BarValues::ohlcv(open, high, low, close, volume),
            };
            let is_final = timeframe != Timeframe::Minute || start + MINUTE_FINAL_LAG_MS < now;
            let candle = session_bars::session_candle(
                &XTAI,
                &series,
                start,
                values,
                BarReceipt {
                    source,
                    feed_state: FeedState::Live,
                    now_ms: now,
                    is_final: Some(is_final),
                },
            )?;
            by_start.insert(start, candle);
        }
        Ok(by_start.into_values().collect())
    }

    /// Fetches `series` history in `[start_ms, end_ms)`, newest at most
    /// `limit` bars: today's minutes from the intraday endpoint, then older
    /// ranges newest first within the call budget. Minute constituents are
    /// normalized before aggregation. `complete` is false when the budget
    /// truncated the range.
    async fn coverage(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<CandleCoverage, MarketError> {
        let instrument = &series.instrument;
        let code = symbol(instrument)?;
        let complete = CandleCoverage {
            complete: true,
            ..CandleCoverage::default()
        };
        if end_ms <= start_ms {
            return Ok(complete);
        }
        let timeframe = series.timeframe;
        let source_tf = if session_bars::is_intraday(timeframe) {
            Timeframe::Minute
        } else {
            Timeframe::Day
        };
        let earliest = if source_tf == Timeframe::Minute {
            MINUTE_START
        } else {
            DAILY_START
        };
        let first_day = taipei_date(start_ms)?.max(earliest);
        let last_day = taipei_date(end_ms - 1)?;
        let now = self.clock.now_ms();
        let today = taipei_date(now)?;
        if first_day > last_day {
            return Ok(complete);
        }
        let mut bars = Vec::new();
        let mut covered = Vec::new();
        let mut day = last_day.min(today);
        let mut calls = 0;
        if day == today {
            let body = self
                .request(
                    &format!("intraday/candles/{code}"),
                    &[("timeframe", "1".into())],
                )
                .await?;
            if let Some(body) = body {
                let mut parsed = self.bars(&body, instrument, Timeframe::Minute)?;
                if source_tf == Timeframe::Day {
                    parsed = session_bars::aggregate(
                        &parsed,
                        &XTAI,
                        Timeframe::Day,
                        now,
                        final_end(&parsed),
                        Some(self.adjusted_source()),
                    )?;
                }
                covered.extend(delivered(&parsed));
                bars.extend(parsed);
            }
            day = add_days(day, -1)?;
            calls += 1;
        }
        while day >= first_day && calls < MAX_CALLS {
            let step = if source_tf == Timeframe::Minute {
                MINUTE_STEP_DAYS
            } else {
                DAILY_STEP_DAYS
            };
            let from_day = first_day.max(add_days(day, 1 - step)?);
            let adjusted = source_tf == Timeframe::Day && self.adjusted_daily;
            let body = self
                .historical(code, from_day, day, source_tf, adjusted)
                .await?;
            if let Some(body) = body {
                self.check_adjustment(&body, source_tf)?;
                let parsed = self.bars(&body, instrument, source_tf)?;
                covered.extend(delivered(&parsed));
                bars.extend(parsed);
            }
            day = add_days(from_day, -1)?;
            calls += 1;
        }
        let complete = day < first_day;
        let mut ordered = coverage::sort_unique(bars);
        if source_tf == Timeframe::Minute && self.adjusted_daily {
            ordered = self
                .normalizer
                .adjust(
                    ordered,
                    &XTAI,
                    |start, end| self.daily_factors(instrument, start, end),
                    false,
                )
                .await?;
        }
        if timeframe != source_tf {
            ordered = session_bars::aggregate(
                &ordered,
                &XTAI,
                timeframe,
                now,
                final_end(&ordered),
                Some(self.adjusted_source()),
            )?;
            if !complete {
                // The call cap stopped before `first_day`: a period that
                // starts before the oldest day read lacks its first
                // sessions, so it is left out rather than served partial.
                let horizon = at_open(add_days(day, 1)?)?;
                ordered.retain(|bar| bar.start_ms >= horizon);
            }
        }
        Ok(coverage::candle_coverage(
            ordered, start_ms, end_ms, limit, covered, complete,
        ))
    }

    /// Reads the same symbol's raw and adjusted daily closes for the sessions
    /// in `[start_ms, end_ms)` and returns their ratios. Fugle's ratio covers
    /// splits, dividends and capital changes; no symbol list, fixed ratio or
    /// price-jump heuristic is used. Returns DataError when either basis is
    /// unavailable, unconfirmed or for another symbol or session set.
    async fn daily_factors(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Factors, MarketError> {
        let code = symbol(instrument)?;
        let mut factors = Factors::new();
        if end_ms <= start_ms {
            return Ok(factors);
        }
        let mut first = taipei_date(start_ms)?;
        let last = taipei_date(end_ms - 1)?;
        while first <= last {
            let stop = last.min(add_days(first, DAILY_STEP_DAYS - 1)?);
            let mut paired = Vec::with_capacity(2);
            for adjusted in [false, true] {
                let body = self
                    .historical(code, first, stop, Timeframe::Day, adjusted)
                    .await?
                    .ok_or(MarketError::DataError(MISSING_EVIDENCE))?;
                if adjusted {
                    self.check_adjustment(&body, Timeframe::Day)?;
                } else if confirms_adjusted(&body) {
                    return Err(MarketError::DataError(
                        "Fugle returned adjusted prices for the raw basis",
                    ));
                }
                paired.push(self.bars(&body, instrument, Timeframe::Day)?);
            }
            factors.extend(daily_factors(&paired[0], &paired[1])?);
            first = add_days(stop, 1)?;
        }
        Ok(factors)
    }

    /// Fetches the history of `window` with its coverage.
    async fn fetch(&self, window: HistoryWindow) -> Result<CandleCoverage, MarketError> {
        self.coverage(
            &window.series,
            window.from_ms,
            window.to_ms,
            Some(window.limit),
        )
        .await
    }
}

impl MarketDataPort for Fugle {
    /// Serves TWSE and TPEx stocks and ETFs at every v1 timeframe, polling
    /// live bars.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        symbol(instrument)?;
        Ok(Capabilities {
            timeframes: &Timeframe::KLINES,
            history_page: HISTORY_PAGE,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Reports live Fugle REST provenance, or unavailable without a key.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        if self.inner.api_key.is_some() {
            (FeedState::Live, REST)
        } else {
            (FeedState::Unavailable, REST)
        }
    }

    /// Returns the candles of `history_coverage` for `window`.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move { Ok(self.inner.fetch(window).await?.candles) })
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move { self.open(series) })
    }

    /// Fetches the sparse history of `window` with the spans it proved.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        Box::pin(self.inner.fetch(window))
    }

    /// Reports ALL for every interval when normalization is on, else RAW.
    fn price_adjustment(&self, _series: &Series) -> PriceAdjustment {
        if self.inner.adjusted_daily {
            PriceAdjustment::All
        } else {
            PriceAdjustment::Raw
        }
    }

    /// Reads the current daily factors of `instrument` in `[start_ms,
    /// end_ms)` when normalization is on; None in raw mode.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        if !self.inner.adjusted_daily {
            return None;
        }
        let instrument = instrument.clone();
        Some(Box::pin(async move {
            self.inner
                .daily_factors(&instrument, start_ms, end_ms)
                .await
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::Query,
        http::{HeaderMap, StatusCode, Uri},
    };
    use futures_util::StreamExt;
    use std::{
        collections::HashMap,
        sync::{
            Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    /// Query parameters of one request.
    type Params = HashMap<String, String>;
    /// Mock response for a request path and its parameters.
    type Respond = Arc<dyn Fn(&str, &Params) -> (u16, Value) + Send + Sync>;

    /// One request the mock server received.
    #[derive(Clone, Debug)]
    struct Recorded {
        /// Request path.
        path: String,
        /// Query parameters.
        params: Params,
        /// `X-API-KEY` header value.
        key: Option<String>,
    }

    /// Manually advanced UTC test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Returns Taipei wall time `hour`:`minute` on `day` as UTC milliseconds.
    fn tpe(day: &str, hour: u64, minute: u64) -> u64 {
        let date: Date = day.parse().unwrap();
        at_open(date).unwrap() - 9 * 3_600_000 + (hour * 60 + minute) * 60_000
    }

    /// Serves `respond` on a local port and returns its origin and the log
    /// of received requests.
    async fn serve(respond: Respond) -> (String, Arc<Mutex<Vec<Recorded>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let respond = respond.clone();
            let log = log.clone();
            async move {
                let params: Params = Query::<Params>::try_from_uri(&uri)
                    .map(|query| query.0)
                    .unwrap_or_default();
                log.lock().unwrap().push(Recorded {
                    path: uri.path().to_owned(),
                    params: params.clone(),
                    key: headers
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                });
                let (status, body) = respond(uri.path(), &params);
                (StatusCode::from_u16(status).unwrap(), Json(body))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, seen)
    }

    /// Builds an unpaced source on `origin` with a key, in `adjusted` mode,
    /// at Taipei time `now`.
    fn source(origin: &str, adjusted: bool, now: u64) -> Fugle {
        Fugle::build(
            FugleEndpoints {
                rest: origin.into(),
            },
            Some(Secret::Value("free-key".into())),
            adjusted,
            Arc::new(ManualClock(AtomicU64::new(now))),
            Duration::ZERO,
            Duration::from_millis(10),
        )
        .unwrap()
    }

    /// Returns the series of `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Fetches `id` at `timeframe` in `[start, end)` without a limit.
    async fn fetch(
        fugle: &Fugle,
        id: &str,
        timeframe: Timeframe,
        start: u64,
        end: u64,
    ) -> Result<CandleCoverage, MarketError> {
        fugle
            .inner
            .coverage(&series(id, timeframe), start, end, None)
            .await
    }

    /// Parses decimal `text`.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Keeps Fugle's separate 13:30 auction on the XTAI session grid.
    #[tokio::test]
    async fn intraday_auction_folds_into_last_minute() {
        let (origin, seen) = serve(Arc::new(|_, _| {
            (
                200,
                serde_json::json!({"exchange": "TWSE", "data": [
                    {"date": "2026-11-25T13:29:00.000+08:00", "open": 100, "high": 101, "low": 99, "close": 100, "volume": 2},
                    {"date": "2026-11-25T13:30:00.000+08:00", "open": 102, "high": 102, "low": 102, "close": 102, "volume": 3}
                ]}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
        let start = tpe("2026-11-25", 13, 29);
        let fetched = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Minute,
            start,
            tpe("2026-11-25", 13, 31),
        )
        .await
        .unwrap();
        assert_eq!(fetched.candles.len(), 1);
        let candle = &fetched.candles[0];
        assert_eq!((candle.start_ms, candle.end_ms), (start, start + 60_000));
        assert_eq!(candle.open, Decimal::from(100));
        assert_eq!(candle.close, Decimal::from(102));
        assert_eq!(candle.base_volume, Decimal::from(5_000));
        assert_eq!(candle.source.to_string(), "fugle.rest");
        assert!(candle.is_final && fetched.complete);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].path,
            "/marketdata/v1.0/stock/intraday/candles/2330"
        );
        assert_eq!(requests[0].key.as_deref(), Some("free-key"));
    }

    /// Keeps the real 0050 split continuous with confirmed provider OHLC and
    /// raw volumes, and keeps the raw-price opt-out raw.
    #[tokio::test]
    async fn split_0050_uses_confirmed_provider_adjustment() {
        for adjusted in [true, false] {
            let (origin, seen) = serve(Arc::new(move |_, params: &Params| {
                let prices = if params["adjusted"] == "true" {
                    ["45.90", "46.30"]
                } else {
                    ["188.65", "47.50"]
                };
                let rows: Vec<Value> = ["2025-06-10", "2025-06-18"]
                    .iter()
                    .zip(prices)
                    .map(|(day, price)| {
                        serde_json::json!({"date": day, "open": price, "high": price, "low": price, "close": price, "volume": 10})
                    })
                    .collect();
                (
                    200,
                    serde_json::json!({"exchange": "TWSE", "adjusted": params["adjusted"] == "true", "data": rows}),
                )
            }))
            .await;
            let fugle = source(&origin, adjusted, tpe("2026-11-25", 13, 35));
            let fetched = fetch(
                &fugle,
                "twse:etf:0050",
                Timeframe::Day,
                tpe("2025-06-10", 0, 0),
                tpe("2025-06-19", 0, 0),
            )
            .await
            .unwrap();
            let requests = seen.lock().unwrap().clone();
            assert!(requests.iter().all(|request| {
                request.params["adjusted"] == adjusted.to_string()
                    && request.params["timeframe"] == "D"
            }));
            let [before, after] = &fetched.candles[..] else {
                panic!("expected two daily bars");
            };
            let change = (after.open / before.close - Decimal::ONE).abs();
            assert_eq!(change < dec("0.03"), adjusted);
            assert_eq!(before.base_volume, Decimal::from(10));
            assert_eq!(after.base_volume, Decimal::from(10));
            let expected = if adjusted {
                PriceAdjustment::All
            } else {
                PriceAdjustment::Raw
            };
            for timeframe in [Timeframe::Day, Timeframe::Week, Timeframe::Minute] {
                assert_eq!(
                    fugle.price_adjustment(&series("twse:etf:0050", timeframe)),
                    expected
                );
            }
            let label = if adjusted {
                "fugle.rest.adjusted"
            } else {
                "fugle.rest"
            };
            assert_eq!(before.source.to_string(), label);
        }
    }

    /// Leaves out a month whose first sessions lie before the oldest day the
    /// capped fetch read, instead of serving a partial month as final. The
    /// twelfth call of a ten-year window reads from 2017-01-22, so January
    /// 2017 holds only two of its sessions; the Python adapter's
    /// `test_capped_fetch_leaves_out_partial_leading_periods` asserts the
    /// same.
    #[tokio::test]
    async fn capped_fetch_leaves_out_partial_leading_periods() {
        let (origin, seen) = serve(Arc::new(|_, params: &Params| {
            let rows: Vec<Value> = [
                "2016-12-30",
                "2017-01-03",
                "2017-01-23",
                "2017-01-24",
                "2017-02-02",
                "2017-02-03",
            ]
            .iter()
            .filter(|day| params["from"].as_str() <= **day && **day <= params["to"].as_str())
            .map(|day| {
                serde_json::json!({"date": day, "open": 100, "high": 101, "low": 99, "close": 100, "volume": 10})
            })
            .collect();
            (
                200,
                serde_json::json!({"exchange": "TWSE", "adjusted": true, "data": rows}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-12-06", 12, 0));
        let fetched = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Month,
            tpe("2016-10-18", 0, 0),
            tpe("2026-12-01", 0, 0),
        )
        .await
        .unwrap();
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), MAX_CALLS);
        assert_eq!(requests.last().unwrap().params["from"], "2017-01-22");
        assert!(!fetched.complete);
        let starts: Vec<u64> = fetched.candles.iter().map(|bar| bar.start_ms).collect();
        assert_eq!(starts, [tpe("2017-02-02", 9, 0)]);
    }

    /// Rejects an ignored adjustment request rather than label raw data adjusted.
    #[tokio::test]
    async fn unconfirmed_adjustment_fails_instead_of_mixing_prices() {
        let (origin, _) = serve(Arc::new(|_, _| {
            (
                200,
                serde_json::json!({"exchange": "TWSE", "adjusted": false, "data": []}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
        let result = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Day,
            tpe("2026-11-24", 9, 0),
            tpe("2026-11-24", 13, 30),
        )
        .await;
        assert!(
            matches!(result, Err(MarketError::DataError(message)) if message.contains("did not confirm"))
        );
    }

    /// Does not attach a same-code TPEx response to a TWSE instrument.
    #[tokio::test]
    async fn rejects_another_exchange() {
        let (origin, _) = serve(Arc::new(|_, _| {
            (200, serde_json::json!({"exchange": "TPEX", "data": []}))
        }))
        .await;
        let fugle = source(&origin, false, tpe("2026-11-25", 10, 0));
        let result = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Day,
            tpe("2026-11-24", 9, 0),
            tpe("2026-11-24", 13, 30),
        )
        .await;
        assert!(
            matches!(result, Err(MarketError::DataError(message)) if message.contains("exchange differs"))
        );
    }

    /// A bounded fetch keeps the newest chart history available.
    #[tokio::test]
    async fn long_history_fetches_newest_ranges_first() {
        let (origin, seen) = serve(Arc::new(|_, _| (404, Value::Null))).await;
        let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
        let fetched = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Minute,
            tpe("2023-05-23", 0, 0),
            tpe("2026-11-24", 13, 31),
        )
        .await
        .unwrap();
        assert!(!fetched.complete);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests[0].params["to"], "2026-11-24");
        assert_eq!(requests.len(), 12);
    }

    /// Normalizes split, dividend and reverse-split examples on every interval
    /// before aggregation, keeping volume and provenance.
    #[tokio::test]
    async fn all_timeframes_share_evidenced_prices_before_aggregation() {
        for (id, factor) in [
            ("twse:etf:0050", "0.25"),
            ("twse:stock:2330", "0.98"),
            ("tpex:stock:6488", "4"),
        ] {
            let instrument: Instrument = id.parse().unwrap();
            let ratio = dec(factor);
            let code = instrument.venue_market_id().to_owned();
            let exchange = instrument.venue().as_str().to_ascii_uppercase();
            let (origin, seen) = serve(Arc::new(move |_, params: &Params| {
                let daily = params["timeframe"] == "D";
                let adjusted = params.get("adjusted").is_some_and(|value| value == "true");
                let rows: Vec<Value> = ["2025-06-10", "2025-06-18"]
                    .iter()
                    .enumerate()
                    .map(|(index, day)| {
                        let mut price = Decimal::from(if index == 0 { 100 } else { 102 });
                        if index == 1 || adjusted {
                            price *= ratio;
                        }
                        let date = if daily {
                            (*day).to_owned()
                        } else {
                            format!("{day}T09:00:00+08:00")
                        };
                        let text = price.to_string();
                        serde_json::json!({"date": date, "open": text, "high": text, "low": text,
                            "close": text, "volume": if daily { 2_000 } else { 2 }})
                    })
                    .collect();
                (
                    200,
                    serde_json::json!({"symbol": code, "exchange": exchange, "adjusted": adjusted, "data": rows}),
                )
            }))
            .await;
            for timeframe in Timeframe::KLINES {
                seen.lock().unwrap().clear();
                let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
                let fetched = fetch(
                    &fugle,
                    id,
                    timeframe,
                    tpe("2025-06-01", 0, 0),
                    tpe("2025-07-01", 0, 0),
                )
                .await
                .unwrap();
                let bars = &fetched.candles;
                assert!(!bars.is_empty(), "{id} {timeframe}");
                assert_eq!(
                    bars.iter().map(|bar| bar.low).min(),
                    Some(Decimal::from(100) * ratio)
                );
                assert_eq!(
                    bars.iter().map(|bar| bar.high).max(),
                    Some(Decimal::from(102) * ratio)
                );
                assert_eq!(
                    bars.iter().map(|bar| bar.base_volume).sum::<Decimal>(),
                    Decimal::from(4_000),
                    "{id} {timeframe}"
                );
                assert!(
                    bars.iter().all(|bar| bar.source.is_adjusted()),
                    "{id} {timeframe}"
                );
                assert_eq!(
                    fugle.price_adjustment(&series(id, timeframe)),
                    PriceAdjustment::All
                );
                if session_bars::is_intraday(timeframe) {
                    let requests = seen.lock().unwrap().clone();
                    let daily: std::collections::BTreeSet<&str> = requests
                        .iter()
                        .filter(|request| request.params["timeframe"] == "D")
                        .map(|request| request.params["adjusted"].as_str())
                        .collect();
                    assert_eq!(daily, ["false", "true"].into_iter().collect());
                }
            }
        }
    }

    /// Reports the provider's current factors as the price basis, and none
    /// in raw mode.
    #[tokio::test]
    async fn reports_daily_factors_as_the_price_basis() {
        let (origin, _) = serve(Arc::new(|_, params: &Params| {
            let adjusted = params["adjusted"] == "true";
            let first = if adjusted { "25" } else { "100" };
            (
                200,
                serde_json::json!({"exchange": "TWSE", "adjusted": adjusted, "data": [
                    {"date": "2025-06-10", "open": first, "high": first, "low": first, "close": first, "volume": 1},
                    {"date": "2025-06-18", "open": "26", "high": "26", "low": "26", "close": "26", "volume": 1}
                ]}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
        let instrument: Instrument = "twse:etf:0050".parse().unwrap();
        let (before, after) = (tpe("2025-06-10", 9, 0), tpe("2025-06-18", 9, 0));
        let factors = fugle
            .price_basis(&instrument, before, after + 60_000)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            factors,
            Factors::from([(before, dec("0.25")), (after, Decimal::ONE)])
        );
        let raw = source(&origin, false, tpe("2026-11-25", 13, 35));
        assert!(raw.price_basis(&instrument, before, after).is_none());
    }

    /// Requires daily evidence before bridging a historical split.
    #[tokio::test]
    async fn intraday_missing_daily_evidence_fails_without_guessing() {
        let (origin, _) = serve(Arc::new(|_, params: &Params| {
            if params["timeframe"] == "D" {
                return (404, Value::Null);
            }
            (
                200,
                serde_json::json!({"exchange": "TWSE", "data": [
                    {"date": "2026-11-24T09:00:00+08:00", "open": 100, "high": 100, "low": 100, "close": 100, "volume": 1}
                ]}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
        let result = fetch(
            &fugle,
            "twse:stock:2330",
            Timeframe::Hour,
            tpe("2026-11-24", 9, 0),
            tpe("2026-11-24", 13, 30),
        )
        .await;
        assert!(matches!(
            result,
            Err(MarketError::DataError(MISSING_EVIDENCE))
        ));
    }

    /// Without a key the venue is unavailable instead of failing startup.
    #[tokio::test]
    async fn reports_a_missing_key_as_not_configured() {
        let fugle = Fugle::new(
            FugleEndpoints::default(),
            None,
            true,
            Arc::new(ManualClock(AtomicU64::new(tpe("2026-11-25", 10, 0)))),
        )
        .unwrap();
        let series = series("tpex:etf:00679B", Timeframe::Day);
        assert!(fugle.validate(&series).is_ok());
        assert_eq!(fugle.history_provenance(&series).0, FeedState::Unavailable);
        let window = HistoryWindow {
            series: series.clone(),
            from_ms: tpe("2026-11-20", 9, 0),
            to_ms: tpe("2026-11-25", 9, 0),
            limit: 5,
        };
        assert!(matches!(
            fugle.history(window).await,
            Err(MarketError::NotConfigured(MISSING_KEY))
        ));
        assert!(matches!(
            fugle.connect(series).await,
            Err(MarketError::NotConfigured(MISSING_KEY))
        ));
        for rejected in [
            "binance:spot:BTCUSDT",
            "twse:stock:2330.TW",
            "nasdaq:stock:AAPL",
        ] {
            assert!(
                fugle.capabilities(&rejected.parse().unwrap()).is_err(),
                "{rejected}"
            );
        }
    }

    /// Maps a rejected key to a configuration error and a throttle to RateLimited.
    #[tokio::test]
    async fn maps_rejected_keys_and_throttles() {
        for (status, expected) in [(401, "config"), (403, "config"), (429, "rate")] {
            let (origin, _) = serve(Arc::new(move |_, _| (status, Value::Null))).await;
            let fugle = source(&origin, true, tpe("2026-11-25", 13, 35));
            let result = fetch(
                &fugle,
                "twse:stock:2330",
                Timeframe::Minute,
                tpe("2026-11-25", 9, 0),
                tpe("2026-11-25", 9, 5),
            )
            .await;
            match expected {
                "config" => assert!(matches!(
                    result,
                    Err(MarketError::NotConfigured(REJECTED_KEY))
                )),
                _ => assert!(matches!(result, Err(MarketError::RateLimited))),
            }
        }
    }

    /// Polls today's minutes with POLL provenance.
    #[tokio::test]
    async fn polls_live_minutes() {
        let (origin, _) = serve(Arc::new(|_, _| {
            (
                200,
                serde_json::json!({"exchange": "TWSE", "data": [
                    {"date": "2026-11-25T10:00:00+08:00", "open": 100, "high": 101, "low": 99, "close": 100, "volume": 2}
                ]}),
            )
        }))
        .await;
        let fugle = source(&origin, true, tpe("2026-11-25", 10, 0) + 30_000);
        let mut stream = fugle
            .connect(series("twse:stock:2330", Timeframe::Minute))
            .await
            .unwrap();
        let candle = stream.next().await.unwrap().unwrap();
        assert_eq!(candle.start_ms, tpe("2026-11-25", 10, 0));
        assert_eq!(candle.feed_state, FeedState::Poll);
        assert!(!candle.is_final);
    }

    /// Parses `JOSEPH_FUGLE_ADJUSTED_DAILY` like the Python settings.
    #[test]
    fn parses_the_adjusted_daily_setting() {
        for (value, expected) in [
            (None, true),
            (Some(""), true),
            (Some(" TRUE "), true),
            (Some("1"), true),
            (Some("yes"), true),
            (Some("On"), true),
            (Some("false"), false),
            (Some("0"), false),
            (Some("off"), false),
        ] {
            assert_eq!(adjusted_daily_setting(value), expected, "{value:?}");
        }
    }
}
