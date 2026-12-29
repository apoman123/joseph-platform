// SPDX-License-Identifier: MIT
//! Yahoo Finance: keyless, delayed US and NSE stock history, batch quotes
//! and the S&P 500 and NIFTY 500 overview boards.
//!
//! **Opt-in, personal use only.** Yahoo is off unless a deployment sets
//! `JOSEPH_YAHOO_ENABLED=true`. Yahoo's API terms allow personal,
//! non-commercial use only, so this suits a personal or self-hosted
//! deployment. Its data is labelled delayed everywhere: the source label is
//! `yahoo.rest.delayed` and the feed state `DELAYED`, never `LIVE`. A
//! configured credentialed or licensed source (Alpaca, Upstox, the licensed
//! S&P 500 file) takes precedence over Yahoo.
//!
//! Instrument IDs keep Joseph's conventions (see [`symbols`]): US stocks and
//! ETFs in the Alpaca form (`nasdaq:stock:AAPL`, `nyse:stock:BRK.B`,
//! `nyse:etf:SPY`, `cboe:etf:GOVT`) and NSE listings by their NSE symbol
//! (`nse:stock:RELIANCE`, `nse:stock:M_M` for `M&M`).
//!
//! History comes from `GET /v8/finance/chart/{ticker}` with `period1` and
//! `period2`, regular hours only, with split events. Yahoo keeps 1-minute
//! bars for about a week, 5- to 30-minute bars for 60 days and hourly bars
//! for two years; daily bars go back to the listing. Joseph serves:
//!
//! | Timeframe | Basis | Depth |
//! | --- | --- | --- |
//! | 1m, 3m | Yahoo 1m, aggregated on the session grid | 7 days |
//! | 5m, 15m, 30m | Yahoo's own bars | 59 days |
//! | 1h to 12h | Yahoo 60m (session-aligned), aggregated | 729 days |
//! | 1d | Yahoo 1d on the exchange calendar | full history |
//! | 1w, 1M | 1d aggregated on the exchange calendar | full history |
//!
//! Requests before a depth are served from its start and the earlier span is
//! left uncovered, never filled. Bars off the session grid (Yahoo's closing
//! print and its "now" point) are dropped; a bar on a day the calendar
//! (XNYS, or XNSE for NSE) has no session is dropped too. A bar is final 15
//! minutes (Yahoo's usual exchange delay) plus two minutes after it ends; a
//! daily bar an hour after that. Live updates poll the current and previous
//! bars every [`DEFAULT_POLL_INTERVAL`] while the market is open and every
//! five minutes while it is closed.
//!
//! Prices are on Yahoo's split-adjusted basis (`SPLIT`) and checked by
//! [`corporate`]: splits and bonus issues Yahoo has not adjusted, or adjusted
//! only part of the way back, are corrected from the listed events and the
//! price evidence, and unresolved ranges are reported. Daily series use a
//! plan computed on the instrument's whole daily history (refreshed every six
//! hours), so every page shares one basis; intraday series are checked per
//! fetch, as Yahoo adjusts its intraday bars separately.

mod chart;
mod client;
pub mod corporate;
pub mod fundamentals;
pub mod overview;
pub mod statements;
pub mod symbols;

pub use chart::Quote;
pub use client::YahooEndpoints;
pub use corporate::{Anomaly, CorporateReport, Correction, Evidence};
pub use symbols::{nse_instrument, yahoo_ticker};

use chart::{Chart, RawBar, parse_chart, parse_quotes};
use client::Client;
use corporate::{Listed, Point};
use futures_util::future::BoxFuture;
use joseph_contracts::{
    Candle, FeedState, Instrument, PriceAdjustment, Provider, Source, Timeframe, Transport,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort,
    MarketError, Series,
    calendar::ExchangeCalendar,
    coverage::candle_coverage,
    price_basis::Factors,
    session_bars::{BarReceipt, BarValues, aggregate, is_intraday, session_candle},
};
use rust_decimal::Decimal;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Provenance label of every Yahoo observation.
pub const SOURCE: Source = Source::provider(Provider::Yahoo, Transport::Rest).delayed();
/// Delay between live polls while the market is open.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(15);
/// Delay between live polls while the market is closed.
const CLOSED_POLL_INTERVAL: Duration = Duration::from_secs(300);
/// Exchange data delay Yahoo usually applies (15 minutes).
const DELAY_MS: u64 = 900_000;
/// Time after its end at which an intraday bar stops changing.
const SETTLE_MS: u64 = 120_000;
/// Further time after which a daily bar stops changing.
const DAILY_SETTLE_MS: u64 = 3_600_000;
/// Bars one history request may return.
const HISTORY_PAGE: u64 = 5_000;
/// Lifetime of a daily corporate-action plan.
const PLAN_TTL_MS: u64 = 6 * 3_600_000;
/// Symbols per batch-quote request.
const QUOTE_BATCH: usize = 50;
/// One civil day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// Every v1 timeframe from one minute to one month.
const TIMEFRAMES: &[Timeframe] = &Timeframe::KLINES;

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the deployment enabled Yahoo (`JOSEPH_YAHOO_ENABLED`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct YahooConfig {
    /// True only when the deployment opted in. Default false.
    pub enabled: bool,
}

impl YahooConfig {
    /// Environment variable of the switch.
    pub const ENV: &'static str = "JOSEPH_YAHOO_ENABLED";

    /// Reads the switch through `lookup`: `1`, `true`, `yes` or `on` (any
    /// case, surrounding spaces ignored) enable Yahoo; unset, empty or any
    /// other value leaves it off, as the Python service reads it.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let enabled = lookup(Self::ENV).is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
        Self { enabled }
    }
}

/// Yahoo's interval for a timeframe, the native timeframe it yields and
/// how far back Yahoo keeps it.
struct Native {
    /// Yahoo interval name.
    interval: &'static str,
    /// Timeframe of the bars Yahoo returns.
    timeframe: Timeframe,
    /// History depth in milliseconds, or None for the full history.
    depth_ms: Option<u64>,
}

/// Returns the Yahoo basis of `timeframe`.
const fn native(timeframe: Timeframe) -> Native {
    let (interval, timeframe, depth_ms) = match timeframe {
        // Seconds bars are not offered; the arm only keeps the match total.
        Timeframe::Second
        | Timeframe::FiveSeconds
        | Timeframe::FifteenSeconds
        | Timeframe::ThirtySeconds
        | Timeframe::Minute
        | Timeframe::ThreeMinutes => ("1m", Timeframe::Minute, Some(7 * DAY_MS)),
        Timeframe::FiveMinutes | Timeframe::TenMinutes => {
            ("5m", Timeframe::FiveMinutes, Some(59 * DAY_MS))
        }
        Timeframe::FifteenMinutes | Timeframe::FortyFiveMinutes => {
            ("15m", Timeframe::FifteenMinutes, Some(59 * DAY_MS))
        }
        Timeframe::ThirtyMinutes => ("30m", Timeframe::ThirtyMinutes, Some(59 * DAY_MS)),
        Timeframe::Hour
        | Timeframe::TwoHours
        | Timeframe::FourHours
        | Timeframe::SixHours
        | Timeframe::EightHours
        | Timeframe::TwelveHours => ("60m", Timeframe::Hour, Some(729 * DAY_MS)),
        Timeframe::Day | Timeframe::Week | Timeframe::Month => ("1d", Timeframe::Day, None),
    };
    Native {
        interval,
        timeframe,
        depth_ms,
    }
}

/// Returns whether Yahoo's reported `granularity` is the `interval` asked.
fn same_granularity(granularity: Option<&str>, interval: &str) -> bool {
    match granularity {
        None => true,
        Some(granularity) => granularity == interval || (granularity == "1h" && interval == "60m"),
    }
}

/// Returns the `calendar`-aligned fetch start for `[start_ms, end_ms)` at
/// `timeframe` honoring the newest `limit` bars; `start_ms` outside the
/// calendar's coverage.
fn window(
    calendar: &ExchangeCalendar,
    timeframe: Timeframe,
    start_ms: u64,
    end_ms: u64,
    limit: Option<u64>,
) -> u64 {
    let Some(mut first) = calendar.shift(timeframe, start_ms, 0) else {
        return start_ms;
    };
    if let Some(limit) = limit {
        let lookback = i64::try_from(limit.saturating_sub(1)).unwrap_or(i64::MAX);
        match calendar
            .floor(timeframe, end_ms.saturating_sub(1))
            .and_then(|newest| calendar.shift(timeframe, newest, -lookback))
        {
            Some(newest_first) => first = first.max(newest_first),
            None => return start_ms,
        }
    }
    first
}

/// Daily corporate-action plan of one instrument.
struct DailyPlan {
    /// When it was computed, UTC epoch milliseconds.
    loaded_ms: u64,
    /// Listed splits on their exchange dates.
    splits: Vec<Listed>,
    /// Corrections and anomalies.
    report: Arc<CorporateReport>,
}

/// Transport and caches of one Yahoo source.
struct Inner {
    /// Yahoo client shared with the overview boards.
    client: Arc<Client>,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Daily plans by instrument.
    plans: Mutex<HashMap<Instrument, Arc<DailyPlan>>>,
    /// Delayed fundamentals board sharing this source's client, throttle
    /// and six-hour cache.
    fundamentals: Arc<fundamentals::YahooFundamentals>,
}

/// Yahoo history and polled updates for Nasdaq, NYSE, Cboe BZX and NSE
/// stocks and ETFs. Construct it only when [`YahooConfig::enabled`] is set.
pub struct Yahoo {
    /// State shared with live polling streams.
    inner: Arc<Inner>,
    /// Delay between live polls while the market is open.
    poll_interval: Duration,
}

impl Yahoo {
    /// Builds a source for `endpoints` timestamping data with `clock`.
    /// Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: YahooEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        let client = Arc::new(Client::new(endpoints, clock.clone())?);
        Ok(Self::with_client(client, clock))
    }

    /// Builds a source over an existing `client`.
    fn with_client(client: Arc<Client>, clock: Arc<dyn Clock>) -> Self {
        let fundamentals = Arc::new(fundamentals::YahooFundamentals::new(
            client.clone(),
            clock.clone(),
        ));
        Self {
            inner: Arc::new(Inner {
                client,
                clock,
                plans: Mutex::default(),
                fundamentals,
            }),
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    /// Returns the overview boards sharing this source's client and throttle.
    pub fn overview(&self) -> overview::YahooOverview {
        overview::YahooOverview::new(self.inner.client.clone(), self.inner.clock.clone())
    }

    /// Returns the delayed fundamentals board sharing this source's
    /// client, throttle and six-hour cache.
    pub fn fundamentals(&self) -> Arc<fundamentals::YahooFundamentals> {
        self.inner.fundamentals.clone()
    }

    /// Returns the latest batch quotes of `instruments` by instrument, read
    /// fifty at a time with the session crumb. Instruments Yahoo does not
    /// know are left out. Returns InvalidRequest for an instrument Yahoo
    /// does not serve and the transport errors of the client.
    pub async fn quotes(
        &self,
        instruments: &[Instrument],
    ) -> Result<HashMap<Instrument, Quote>, MarketError> {
        let mut by_ticker = HashMap::new();
        for instrument in instruments {
            by_ticker.insert(yahoo_ticker(instrument)?, instrument.clone());
        }
        let tickers: Vec<String> = by_ticker.keys().cloned().collect();
        let quotes = batch_quotes(&self.inner.client, &tickers).await?;
        Ok(quotes
            .into_iter()
            .filter_map(|quote| Some((by_ticker.get(&quote.symbol)?.clone(), quote)))
            .collect())
    }

    /// Returns the daily corporate-action report of `instrument`: the
    /// corrections applied and the anomaly ranges left unresolved. Loads the
    /// instrument's daily history when no fresh plan is cached.
    pub async fn corporate_report(
        &self,
        instrument: &Instrument,
    ) -> Result<Arc<CorporateReport>, MarketError> {
        Ok(self.inner.daily_plan(instrument).await?.report.clone())
    }

    /// Returns a stream polling the previous and current bars of `series`.
    /// A failed poll ends the stream with its error, so the market
    /// application backfills and retries.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        yahoo_ticker(&series.instrument)?;
        let inner = self.inner.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            let calendar = symbols::calendar(&series.instrument);
            loop {
                let timeframe = series.timeframe;
                let now = inner.clock.now_ms();
                let current = calendar.floor(timeframe, now).ok_or(MarketError::Unavailable)?;
                let start = calendar.shift(timeframe, current, -1).unwrap_or(current);
                let end = calendar.end_of(timeframe, current).ok_or(MarketError::Unavailable)?;
                let fetched = inner.fetch(&series, start, end, None).await?;
                let settled = fetched.candles.iter().all(|candle| candle.is_final);
                for mut candle in fetched.candles {
                    candle.feed_state = FeedState::Delayed;
                    yield candle;
                }
                let idle = settled && !calendar.is_open(now);
                tokio::time::sleep(if idle { CLOSED_POLL_INTERVAL.max(interval) } else { interval }).await;
            }
        }))
    }
}

/// Reads batch quotes of Yahoo `tickers` fifty at a time with the session
/// crumb. Returns the client's errors.
pub(crate) async fn batch_quotes(
    client: &Client,
    tickers: &[String],
) -> Result<Vec<Quote>, MarketError> {
    let mut quotes = Vec::new();
    for batch in tickers.chunks(QUOTE_BATCH) {
        let body = client
            .get(
                "/v7/finance/quote",
                &[
                    ("symbols", batch.join(",")),
                    (
                        "fields",
                        "marketCap,regularMarketPrice,regularMarketTime,exchange,quoteType"
                            .to_owned(),
                    ),
                ],
                true,
            )
            .await?;
        quotes.extend(parse_quotes(&body)?);
    }
    Ok(quotes)
}

impl Inner {
    /// Reads the chart of `ticker` at Yahoo `interval` for `[from_ms,
    /// to_ms)`, with split events.
    async fn chart(
        &self,
        ticker: &str,
        interval: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Chart, MarketError> {
        let path = format!("/v8/finance/chart/{}", encode(ticker));
        let body = self
            .client
            .get(
                &path,
                &[
                    ("period1", (from_ms / 1_000).to_string()),
                    ("period2", to_ms.div_ceil(1_000).to_string()),
                    ("interval", interval.to_owned()),
                    ("includePrePost", "false".to_owned()),
                    ("events", "split".to_owned()),
                ],
                false,
            )
            .await?;
        let chart = parse_chart(&body)?;
        if !same_granularity(chart.meta.granularity.as_deref(), interval) {
            return Err(MarketError::DataError(
                "Yahoo sent bars of another length than requested",
            ));
        }
        Ok(chart)
    }

    /// Places Yahoo `rows` of `instrument` on its calendar as `native` bars
    /// received at `now_ms`. Intraday rows off the session grid and daily
    /// rows on days without a session are dropped.
    fn candles(
        instrument: &Instrument,
        native: Timeframe,
        rows: &[RawBar],
        now_ms: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let calendar = symbols::calendar(instrument);
        let series = Series {
            instrument: instrument.clone(),
            timeframe: native,
        };
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let (start_ms, is_final) = if is_intraday(native) {
                if !calendar.is_open(row.ts_ms) || !calendar.is_aligned(native, row.ts_ms) {
                    continue;
                }
                let end = calendar
                    .end_of(native, row.ts_ms)
                    .ok_or(MarketError::Unavailable)?;
                (row.ts_ms, end + DELAY_MS + SETTLE_MS <= now_ms)
            } else {
                // Daily stamps are the session open; the margin keeps a
                // stamp made at local midnight on its own date.
                let Some(session) = calendar
                    .local_day(row.ts_ms + 3 * 3_600_000)
                    .and_then(|day| calendar.session(day))
                else {
                    continue;
                };
                (
                    session.open_ms,
                    session.close_ms + DELAY_MS + DAILY_SETTLE_MS <= now_ms,
                )
            };
            let values = BarValues::ohlcv(row.open, row.high, row.low, row.close, row.volume);
            out.push(session_candle(
                calendar,
                &series,
                start_ms,
                values,
                BarReceipt {
                    source: SOURCE,
                    feed_state: FeedState::Delayed,
                    now_ms,
                    is_final: Some(is_final),
                },
            )?);
        }
        out.dedup_by_key(|candle| candle.start_ms);
        Ok(out)
    }

    /// Returns the check points of `candles` of `instrument`.
    fn points(instrument: &Instrument, candles: &[Candle]) -> Vec<Point> {
        let calendar = symbols::calendar(instrument);
        candles
            .iter()
            .filter_map(|candle| Some(Point::of(candle, calendar.local_day(candle.start_ms)?)))
            .collect()
    }

    /// Returns `splits` of `instrument` on their exchange dates.
    fn listed(instrument: &Instrument, chart: &Chart) -> Vec<Listed> {
        let calendar = symbols::calendar(instrument);
        chart
            .splits
            .iter()
            .filter_map(|split| {
                Some(Listed {
                    day: calendar.local_day(split.ts_ms + 3 * 3_600_000)?,
                    ratio: split.ratio,
                })
            })
            .collect()
    }

    /// Returns the cached daily plan of `instrument`, or computes it from
    /// its whole daily history and split events.
    async fn daily_plan(&self, instrument: &Instrument) -> Result<Arc<DailyPlan>, MarketError> {
        let now = self.clock.now_ms();
        if let Some(plan) = lock(&self.plans).get(instrument)
            && now.saturating_sub(plan.loaded_ms) < PLAN_TTL_MS
        {
            return Ok(plan.clone());
        }
        let ticker = yahoo_ticker(instrument)?;
        let chart = self.chart(&ticker, "1d", 0, now).await?;
        let rows = Self::candles(instrument, Timeframe::Day, &chart.bars, now)?;
        let splits = Self::listed(instrument, &chart);
        let report = corporate::plan(&Self::points(instrument, &rows), &splits);
        let plan = Arc::new(DailyPlan {
            loaded_ms: now,
            splits,
            report: Arc::new(report),
        });
        lock(&self.plans).insert(instrument.clone(), plan.clone());
        Ok(plan)
    }

    /// Fetches session-aligned history of `series` in `[start_ms, end_ms)`,
    /// keeping the newest `limit` bars, with the span every bar of which was
    /// delivered final. Spans before Yahoo's depth stay uncovered.
    async fn fetch(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<CandleCoverage, MarketError> {
        let instrument = &series.instrument;
        let ticker = yahoo_ticker(instrument)?;
        if end_ms <= start_ms {
            return Ok(CandleCoverage {
                complete: true,
                ..CandleCoverage::default()
            });
        }
        let calendar = symbols::calendar(instrument);
        let timeframe = series.timeframe;
        let basis = native(timeframe);
        let now = self.clock.now_ms();
        let first = window(calendar, timeframe, start_ms, end_ms, limit);
        let floor = basis.depth_ms.map_or(0, |depth| now.saturating_sub(depth));
        let from = if first < floor {
            calendar.ceil(timeframe, floor).unwrap_or(floor)
        } else {
            first
        };
        let stop = end_ms.min(now);
        if stop <= from {
            return Ok(CandleCoverage {
                complete: true,
                ..CandleCoverage::default()
            });
        }
        let chart = self.chart(&ticker, basis.interval, from, stop).await?;
        let mut rows: Vec<Candle> = Self::candles(instrument, basis.timeframe, &chart.bars, now)?
            .into_iter()
            .filter(|bar| bar.start_ms >= from && bar.start_ms < stop)
            .collect();
        if basis.timeframe == Timeframe::Day {
            self.daily_plan(instrument).await?.report.apply(&mut rows);
        } else {
            let splits = Self::listed(instrument, &chart);
            if !splits.is_empty() {
                corporate::plan(&Self::points(instrument, &rows), &splits).apply(&mut rows);
            }
        }
        let proven = if is_intraday(basis.timeframe) {
            stop.min(now.saturating_sub(DELAY_MS + SETTLE_MS))
        } else {
            let today = calendar
                .local_midnight(now.saturating_sub(DELAY_MS + DAILY_SETTLE_MS))
                .ok_or(MarketError::Unavailable)?;
            stop.min(today)
        };
        if timeframe != basis.timeframe {
            let covered_to = if is_intraday(basis.timeframe) {
                proven
            } else {
                rows.iter()
                    .filter(|bar| bar.is_final)
                    .map(|bar| bar.end_ms)
                    .max()
                    .unwrap_or(0)
            };
            rows = aggregate(&rows, calendar, timeframe, now, covered_to, None)?;
        }
        let covered = (proven > from).then_some((from, proven));
        Ok(candle_coverage(
            rows, start_ms, end_ms, limit, covered, true,
        ))
    }

    /// Returns the split factors of `instrument` for the sessions in
    /// `[start_ms, end_ms)`: per session, the product of `1 / ratio` over
    /// the later listed splits, with the ratio confirmed by the plan.
    async fn factors(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Factors, MarketError> {
        let plan = self.daily_plan(instrument).await?;
        let calendar = symbols::calendar(instrument);
        let effective: Vec<(jiff::civil::Date, Decimal)> = plan
            .splits
            .iter()
            .map(|split| {
                let ratio = plan
                    .report
                    .corrections
                    .iter()
                    .find(|correction| {
                        correction.split_day == split.day
                            && correction.evidence == Evidence::CleanGap
                    })
                    .map_or(split.ratio, |correction| correction.factor);
                (split.day, ratio)
            })
            .collect();
        let mut factors = Factors::new();
        for session in calendar.sessions(start_ms, end_ms) {
            let mut factor = Decimal::ONE;
            for (day, ratio) in &effective {
                if *day > session.day && *ratio > Decimal::ZERO {
                    factor = factor.checked_div(*ratio).ok_or(MarketError::Unavailable)?;
                }
            }
            factors.insert(session.open_ms, factor);
        }
        Ok(factors)
    }
}

/// Percent-encodes a Yahoo `ticker` for a URL path segment.
fn encode(ticker: &str) -> String {
    let mut out = String::with_capacity(ticker.len());
    for byte in ticker.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

impl MarketDataPort for Yahoo {
    /// Serves Nasdaq, NYSE, Cboe BZX and NSE stocks and ETFs at every
    /// timeframe from one minute to one month, polling live bars.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        yahoo_ticker(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: HISTORY_PAGE,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Labels Yahoo history delayed.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Delayed, SOURCE)
    }

    /// Returns the candles of [`MarketDataPort::history_coverage`].
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move { Ok(self.history_coverage(window).await?.candles) })
    }

    /// Fetches session-aligned history with its proven coverage.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        Box::pin(async move {
            self.inner
                .fetch(
                    &window.series,
                    window.from_ms,
                    window.to_ms,
                    Some(window.limit),
                )
                .await
        })
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }

    /// Reports Yahoo's split-adjusted basis.
    fn price_adjustment(&self, _series: &Series) -> PriceAdjustment {
        PriceAdjustment::Split
    }

    /// Reads the split factors of `instrument` in `[start_ms, end_ms)` from
    /// the listed events confirmed by the daily plan.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        let instrument = instrument.clone();
        Some(Box::pin(async move {
            if end_ms <= start_ms {
                return Ok(Factors::new());
            }
            yahoo_ticker(&instrument)?;
            self.inner.factors(&instrument, start_ms, end_ms).await
        }))
    }
}

#[cfg(test)]
mod tests;
