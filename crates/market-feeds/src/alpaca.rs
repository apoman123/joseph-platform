// SPDX-License-Identifier: MIT
//! Alpaca US stock and ETF candles (Nasdaq, NYSE, Cboe BZX listings).
//!
//! Joseph IDs are `nasdaq:stock:AAPL`, `nyse:etf:SPY` or `cboe:etf:GOVT`.
//! Listings are validated by the Alpaca symbol syntax `^[A-Z]{1,5}(\.[A-Z])?$`
//! only; the Python service's Nasdaq Trader symbol directory is not ported.
//! Market data needs an Alpaca key pair (`JOSEPH_ALPACA_KEY_ID`,
//! `JOSEPH_ALPACA_SECRET_KEY`, or their `_FILE` variants); without one the
//! venue reports itself unavailable instead of failing startup.
//!
//! Bars come from `GET /v2/stocks/{symbol}/bars` with `adjustment=split`, so
//! history is on Alpaca's split-adjusted basis (`SPLIT`). Alpaca's `end` is
//! inclusive, so an exclusive end is sent 1 ms earlier. Alpaca's 1-hour bars
//! are clock aligned, so every intraday interval is aggregated from session
//! minute bars on the XNYS grid; daily bars are re-stamped from New York
//! midnight to the XNYS session and aggregated into weeks and months. Minutes
//! outside the regular session are dropped. A minute bar is final 60 s after
//! its end, as late trades revise it for about 30 s.
//!
//! Closing prints. The closing cross is stamped just after the close, so
//! Alpaca puts it in the minute after the session together with post-market
//! trades. On the consolidated feeds (`sip`, `delayed_sip`) each session's
//! closing window `[close, close + 60 s)` is read once per symbol from
//! `GET /v2/stocks/{symbol}/trades`, and its condition-`6` prints fold into
//! the session's last minute bar under the sale-condition update rules, so
//! every intraday aggregate and the daily bar close at the official close.
//! Early closes (13:00) move the window. A history fetch sends at most
//! [`CLOSING_REQUESTS_PER_FETCH`] such requests (newest sessions first) and
//! all fetches and polls together at most [`CLOSING_REQUESTS_PER_MINUTE`] per
//! rolling minute. A session whose prints are not known yet keeps its last
//! minute open and out of coverage. The raw tape prints are converted to the
//! split basis with the same feed's raw and split daily closes before they
//! fold; the current exchange date keeps native prices. The `iex` feed has
//! no closing cross for these listings and reads nothing.
//!
//! Live updates: intraday bars (minute to twelve hours) stream over the
//! authenticated multiplexed Alpaca WebSocket ([`crate::alpaca_minutes`]),
//! mirroring the Python service: REST-seeded minutes revised by `b`/`u`
//! messages, trade previews for the current minute and closing prints folded
//! into each session's last minute. Daily, weekly and monthly bars still
//! poll the recent bars every [`DEFAULT_POLL_INTERVAL`]. Seconds bars are
//! the exception: the consolidated tape publishes no sub-minute bars, so
//! they are built from trades — 30 minutes of history on demand from the REST
//! tape and quotes, and live from the authenticated Alpaca trade and quote
//! stream, under the sale-condition rules of [`crate::us_trade_bars`] with
//! Lee-Ready classified buy volume ([`crate::classification`]). See
//! [`crate::alpaca_trades`].
//! [Alpaca market data](https://docs.alpaca.markets/docs/about-market-data-api)

use crate::{
    credentials::Secret,
    http::{self, client},
    normalize::number_decimal,
    us_trade_bars::{CLOSING_TRADE, CLOSING_WINDOW_MS, TapeTrade, update_rule},
};
use futures_util::future::{BoxFuture, join_all};
use jiff::{Timestamp, tz::TimeZone};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, PriceAdjustment, Provider, Source, Timeframe,
    Transport, Venue,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort,
    MarketError, Series, Span,
    calendar::XNYS,
    coverage::{candle_coverage, subtract_spans},
    price_basis::{DailyPriceNormalizer, Factors, daily_factors, python_div, python_mul},
    session_bars::{BarReceipt, BarValues, aggregate, is_intraday, session_candle},
    trades::AggressorSide,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Number;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Rows per REST page (Alpaca's maximum).
pub(crate) const PAGE_LIMIT: u64 = 10_000;
/// REST pages read per call; the oldest data is kept when the cap truncates.
pub const MAX_PAGES: usize = 20;
/// Age after its end at which a minute bar is final.
pub(crate) const BAR_SETTLE_MS: u64 = 60_000;
/// Delay of the `delayed_sip` feed (15 minutes).
const DELAY_MS: u64 = 900_000;
/// Closing-window requests one history fetch may send (newest first).
pub const CLOSING_REQUESTS_PER_FETCH: usize = 20;
/// Closing-window requests per rolling minute, all symbols (of 200/min).
pub const CLOSING_REQUESTS_PER_MINUTE: usize = 60;
/// A stream retries an unanswered closing window after this long, as
/// Python's `_CLOSING_RETRY_MS`.
pub(crate) const CLOSING_RETRY_MS: u64 = 15_000;
/// Symbol sessions whose closing prints are kept (oldest dropped).
const CLOSING_CACHE_SESSIONS: usize = 100_000;
/// Time after which a trade is published completely.
pub(crate) const TRADE_PUBLISH_LAG_MS: u64 = 1_000;
/// Largest response body accepted, in bytes.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// One civil day in milliseconds.
pub(crate) const DAY_MS: u64 = 86_400_000;
/// Default delay between live polls, within Alpaca's 200 requests per minute.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Delay between polls while the session is closed and the bars are final.
const CLOSED_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Provenance label for history and polled bars.
const REST: Source = Source::provider(Provider::Alpaca, Transport::Rest);
/// Provenance label for bars the live minute stream published, as Python's
/// `alpaca.ws`.
pub(crate) const WS: Source = Source::provider(Provider::Alpaca, Transport::WebSocket);
/// Every timeframe Alpaca serves: the seconds intervals built from the tape,
/// then the klines, as Python's `_TF` lists them.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Second,
    Timeframe::FiveSeconds,
    Timeframe::FifteenSeconds,
    Timeframe::ThirtySeconds,
    Timeframe::Minute,
    Timeframe::ThreeMinutes,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::TwoHours,
    Timeframe::FourHours,
    Timeframe::SixHours,
    Timeframe::EightHours,
    Timeframe::TwelveHours,
    Timeframe::Day,
    Timeframe::Week,
    Timeframe::Month,
];
/// Error message without configured credentials.
pub(crate) const MISSING_KEYS: &str =
    "market data comes from Alpaca: configure JOSEPH_ALPACA_KEY_ID and JOSEPH_ALPACA_SECRET_KEY";
/// Error message when Alpaca rejects the credentials.
pub(crate) const REJECTED_KEYS: &str = "alpaca rejected the request: check the Alpaca keys and that the subscription covers JOSEPH_ALPACA_FEED";

/// Locks `mutex`, recovering the data of a panicked holder.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Alpaca stock data feed (`JOSEPH_ALPACA_FEED`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Feed {
    /// Real time, IEX trades and quotes only (free).
    #[default]
    Iex,
    /// Real-time consolidated tape (paid).
    Sip,
    /// Consolidated tape delayed at least 15 minutes (free).
    DelayedSip,
}

impl FromStr for Feed {
    type Err = MarketError;

    /// Parses `value` as `iex`, `sip` or `delayed_sip`, ignoring case and
    /// surrounding spaces; anything else returns InvalidRequest.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "iex" => Ok(Self::Iex),
            "sip" => Ok(Self::Sip),
            "delayed_sip" => Ok(Self::DelayedSip),
            _ => Err(MarketError::InvalidRequest(
                "JOSEPH_ALPACA_FEED must be iex, sip or delayed_sip",
            )),
        }
    }
}

impl Feed {
    /// Returns the historical `feed` parameter, `iex` or `sip`.
    pub(crate) const fn rest(self) -> &'static str {
        match self {
            Self::Iex => "iex",
            Self::Sip | Self::DelayedSip => "sip",
        }
    }

    /// Returns the stream feed of this feed, as Python's `Feed.value`.
    pub(crate) const fn stream(self) -> &'static str {
        match self {
            Self::Iex => "iex",
            Self::Sip => "sip",
            Self::DelayedSip => "delayed_sip",
        }
    }

    /// Returns how far behind real time the entitled data is, in milliseconds.
    pub(crate) const fn delay_ms(self) -> u64 {
        match self {
            Self::DelayedSip => DELAY_MS,
            Self::Iex | Self::Sip => 0,
        }
    }

    /// Returns whether minute bars get the closing prints folded in; only
    /// the consolidated feeds carry the listing exchange's closing cross.
    pub(crate) const fn closing_prints(self) -> bool {
        !matches!(self, Self::Iex)
    }
}

/// Alpaca credentials and feed choice. Debug output redacts the keys.
#[derive(Clone, Debug)]
pub struct AlpacaConfig {
    /// API key id, None when not configured.
    pub key_id: Option<Secret>,
    /// API secret, None when not configured.
    pub secret_key: Option<Secret>,
    /// Data feed.
    pub feed: Feed,
    /// Longest window of seconds bars built on demand from the REST tape,
    /// in milliseconds, as Python's `seconds_history_ms`.
    pub seconds_history_ms: u64,
}

impl Default for AlpacaConfig {
    /// Returns an unconfigured config on the default feed with the Python
    /// default seconds history window.
    fn default() -> Self {
        Self {
            key_id: None,
            secret_key: None,
            feed: Feed::default(),
            seconds_history_ms: crate::alpaca_trades::SECONDS_HISTORY_MS,
        }
    }
}

impl AlpacaConfig {
    /// Reads `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` (or their
    /// `_FILE` variants), `JOSEPH_ALPACA_FEED` and
    /// `JOSEPH_ALPACA_SECONDS_HISTORY_MS` through `lookup`. Returns
    /// InvalidRequest for an unknown feed or a malformed window.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, MarketError> {
        let feed = match lookup("JOSEPH_ALPACA_FEED").filter(|value| !value.trim().is_empty()) {
            Some(value) => value.parse()?,
            None => Feed::Iex,
        };
        let seconds_history_ms = match lookup("JOSEPH_ALPACA_SECONDS_HISTORY_MS") {
            None => crate::alpaca_trades::SECONDS_HISTORY_MS,
            Some(value) => value.trim().parse().map_err(|_| {
                MarketError::InvalidRequest(
                    "JOSEPH_ALPACA_SECONDS_HISTORY_MS must be an integer of milliseconds",
                )
            })?,
        };
        Ok(Self {
            key_id: Secret::from_lookup("JOSEPH_ALPACA_KEY_ID", &lookup),
            secret_key: Secret::from_lookup("JOSEPH_ALPACA_SECRET_KEY", &lookup),
            feed,
            seconds_history_ms,
        })
    }

    /// Returns whether both credentials are configured.
    pub const fn configured(&self) -> bool {
        self.key_id.is_some() && self.secret_key.is_some()
    }
}

/// Alpaca market data origin.
pub struct AlpacaEndpoints {
    /// HTTP origin serving `/v2/stocks/{symbol}/bars` and `/trades`.
    pub data: String,
    /// Stream origin override; None uses the production market-data stream.
    pub stream: Option<String>,
}

impl Default for AlpacaEndpoints {
    /// Uses the production market data origin.
    fn default() -> Self {
        Self {
            data: "https://data.alpaca.markets".into(),
            stream: None,
        }
    }
}

/// Requests allowed per rolling minute: a hard cap, never a wait.
pub struct RequestBudget {
    /// Requests allowed in any 60 s.
    per_minute: usize,
    /// UTC clock.
    clock: Arc<dyn Clock>,
    /// Send times of the requests of the last minute, oldest first.
    sent: Mutex<VecDeque<u64>>,
}

impl RequestBudget {
    /// Creates an unused budget of `per_minute` requests on `clock`.
    pub fn new(clock: Arc<dyn Clock>, per_minute: usize) -> Self {
        Self {
            per_minute,
            clock,
            sent: Mutex::default(),
        }
    }

    /// Spends one request if the last minute leaves room; returns whether
    /// the request may be sent.
    pub fn take(&self) -> bool {
        let now = self.clock.now_ms();
        let mut sent = lock(&self.sent);
        while sent.front().is_some_and(|first| *first + 60_000 <= now) {
            sent.pop_front();
        }
        if sent.len() >= self.per_minute {
            return false;
        }
        sent.push_back(now);
        true
    }
}

/// Reopens the final `rows` overlapping a slot in `holes` whose data is
/// still incomplete, such as a pending closing print.
pub fn unsettled(rows: Vec<Candle>, holes: &[Span]) -> Vec<Candle> {
    rows.into_iter()
        .map(|mut bar| {
            if bar.is_final
                && holes
                    .iter()
                    .any(|&(low, high)| low < bar.end_ms && bar.start_ms < high)
            {
                bar.is_final = false;
            }
            bar
        })
        .collect()
}

/// Alpaca bar object `{t,o,h,l,c,v,n}` with exact JSON numbers.
#[derive(Deserialize)]
pub(crate) struct BarRow {
    /// RFC 3339 bar time.
    t: String,
    /// Open.
    o: Number,
    /// High.
    h: Number,
    /// Low.
    l: Number,
    /// Close.
    c: Number,
    /// Volume in shares.
    v: Number,
    /// Optional trade count.
    n: Option<u64>,
}

/// One page of bars.
#[derive(Deserialize)]
struct BarsPage {
    /// Bars, null when empty.
    bars: Option<Vec<BarRow>>,
    /// Token of the next page, null on the last one.
    next_page_token: Option<String>,
}

/// Alpaca trade object `{c,i,p,s,t,x,z,u}`: a REST row or a `t` stream
/// message.
#[derive(Deserialize)]
pub(crate) struct TradeRow {
    /// Sale conditions.
    pub(crate) c: Option<Vec<String>>,
    /// Trade id, unique per exchange.
    pub(crate) i: u64,
    /// Price.
    pub(crate) p: Number,
    /// Size in shares.
    pub(crate) s: Number,
    /// RFC 3339 trade time with up to nanoseconds.
    pub(crate) t: String,
    /// Exchange code of the trade.
    pub(crate) x: Option<String>,
    /// Tape.
    pub(crate) z: Option<String>,
    /// Update marker of a canceled or corrected print.
    pub(crate) u: Option<String>,
}

/// One page of trades.
#[derive(Deserialize)]
struct TradesPage {
    /// Trades, null when empty.
    trades: Option<Vec<TradeRow>>,
}

/// Parses RFC 3339 `text` with up to nanosecond precision to UTC epoch
/// milliseconds, truncating the sub-millisecond part.
pub(crate) fn parse_ms(text: &str) -> Result<u64, MarketError> {
    let time: Timestamp = text.parse().map_err(|_| MarketError::Unavailable)?;
    u64::try_from(time.as_millisecond()).map_err(|_| MarketError::Unavailable)
}

/// Formats UTC epoch `ms` as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub(crate) fn rfc3339(ms: u64) -> Result<String, MarketError> {
    let millis = i64::try_from(ms).map_err(|_| MarketError::Unavailable)?;
    let time = Timestamp::from_millisecond(millis)
        .map_err(|_| MarketError::Unavailable)?
        .to_zoned(TimeZone::UTC);
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.year(),
        time.month(),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
        ms % 1_000
    ))
}

/// Returns the New York date of `ms` as `YYYY-MM-DD`.
pub(crate) fn ny_date(ms: u64) -> Result<String, MarketError> {
    XNYS.local_day(ms)
        .map(|day| day.to_string())
        .ok_or(MarketError::Unavailable)
}

/// Returns the last minute `(start, close)` of the session closing at `close_ms`.
pub(crate) fn closing_slot(close_ms: u64) -> Span {
    let start = XNYS
        .floor(Timeframe::Minute, close_ms.saturating_sub(1))
        .unwrap_or(close_ms.saturating_sub(60_000));
    (start, close_ms)
}

/// Keeps the condition-`6` prints of `trades` stamped in the closing window
/// of the session closing at `close_ms`, in time order.
fn closing_prints(trades: Vec<TapeTrade>, close_ms: u64) -> Vec<TapeTrade> {
    let mut kept: Vec<TapeTrade> = trades
        .into_iter()
        .filter(|trade| {
            trade.conditions.iter().any(|code| code == CLOSING_TRADE)
                && close_ms <= trade.ts_ms
                && trade.ts_ms < close_ms + CLOSING_WINDOW_MS
        })
        .collect();
    kept.sort_by_key(|trade| trade.ts_ms);
    kept
}

/// Folds the closing `prints` of a session into its last bar `bar` of
/// `series` starting at `start_ms`. Each print updates only what its
/// conditions allow; quote turnover and buy volume are dropped when prints
/// add volume. `source` labels a bar created from prints alone. Returns
/// `bar` with finality `is_final` when no print applies, or None when there
/// is neither a bar nor a price-updating print.
pub(crate) fn fold_closing_prints(
    bar: Option<&Candle>,
    prints: &[TapeTrade],
    series: &Series,
    start_ms: u64,
    now_ms: u64,
    is_final: bool,
    source: Source,
) -> Result<Option<Candle>, MarketError> {
    let mut open = bar.map(|bar| bar.open);
    let mut high = bar.map(|bar| bar.high);
    let mut low = bar.map(|bar| bar.low);
    let mut close = bar.map(|bar| bar.close);
    let mut count = bar.map_or(Some(0), |bar| bar.trade_count);
    let mut event_ts = bar.and_then(|bar| bar.event_ts_ms);
    let mut added = Decimal::ZERO;
    let mut folded = false;
    for trade in prints {
        let rule = update_rule(&trade.conditions, trade.tape.as_deref());
        if rule.open_close {
            open = open.or(Some(trade.price));
            close = Some(trade.price);
        }
        if rule.high_low {
            high = Some(high.map_or(trade.price, |high| high.max(trade.price)));
            low = Some(low.map_or(trade.price, |low| low.min(trade.price)));
        }
        if rule.volume {
            added += trade.size;
            count = count.map(|count| count + 1);
        }
        if rule.open_close || rule.high_low || rule.volume {
            folded = true;
            event_ts = Some(event_ts.map_or(trade.ts_ms, |ts| ts.max(trade.ts_ms)));
        }
    }
    let (Some(open), Some(close)) = (open, close) else {
        return Ok(None);
    };
    if let Some(bar) = bar
        && !folded
    {
        let mut kept = bar.clone();
        kept.is_final = is_final;
        return Ok(Some(kept));
    }
    let kept = bar.filter(|_| added.is_zero());
    let values = BarValues {
        open,
        high: high.unwrap_or(open),
        low: low.unwrap_or(open),
        close,
        base_volume: bar.map_or(Decimal::ZERO, |bar| bar.base_volume) + added,
        quote_turnover: kept.and_then(|bar| bar.quote_turnover),
        trade_count: count,
        event_ts_ms: event_ts,
    };
    let receipt = BarReceipt {
        source: bar.map_or(source, |bar| bar.source),
        feed_state: bar.map_or(FeedState::Live, |bar| bar.feed_state),
        now_ms,
        is_final: Some(is_final),
    };
    let mut candle = session_candle(&XNYS, series, start_ms, values, receipt)?;
    candle.taker_buy_base_volume = kept.and_then(|bar| bar.taker_buy_base_volume);
    candle.taker_buy_method = kept.and_then(|bar| bar.taker_buy_method);
    Ok(Some(candle))
}

/// Folds the closing `prints` per session close into the sessions' last
/// minute bars of `minutes` and reopens the last minutes of the `pending`
/// closes. A last minute created from prints alone is final once its close
/// is at or before `settled_ms`; `source` labels such a bar.
pub(crate) fn with_closing_prints(
    minutes: Vec<Candle>,
    series: &Series,
    prints: &BTreeMap<u64, Vec<TapeTrade>>,
    pending: &[u64],
    now_ms: u64,
    settled_ms: u64,
    source: Source,
) -> Result<Vec<Candle>, MarketError> {
    let mut by_start: BTreeMap<u64, Candle> =
        minutes.into_iter().map(|bar| (bar.start_ms, bar)).collect();
    for (close, trades) in prints {
        let (start, _) = closing_slot(*close);
        let bar = by_start.get(&start);
        let is_final = bar.map_or(*close <= settled_ms, |bar| bar.is_final);
        if let Some(folded) =
            fold_closing_prints(bar, trades, series, start, now_ms, is_final, source)?
        {
            by_start.insert(start, folded);
        }
    }
    for close in pending {
        if let Some(bar) = by_start.get_mut(&closing_slot(*close).0) {
            bar.is_final = false;
        }
    }
    Ok(by_start.into_values().collect())
}

/// Bars of one REST range and how far they are complete.
#[derive(Default)]
pub(crate) struct Fetched {
    /// Ascending session bars (minute bars without closing prints).
    pub(crate) rows: Vec<Candle>,
    /// Bars starting before this time were all delivered and are final.
    pub proven_ms: u64,
    /// False when the page cap cut the range short.
    pub complete: bool,
    /// Raw closing prints per close of the sessions ending in the range.
    pub(crate) prints: BTreeMap<u64, Vec<TapeTrade>>,
    /// Closes of sessions ending in the range whose prints are not known.
    pub(crate) pending: Vec<u64>,
}

/// Closing prints per symbol and session close, bounded in insertion order.
#[derive(Default)]
struct ClosingCache {
    /// Prints by symbol and close.
    prints: HashMap<(String, u64), Vec<TapeTrade>>,
    /// Keys in insertion order, oldest first.
    order: VecDeque<(String, u64)>,
}

/// Converts Alpaca bars to Joseph candles and polls for live bars. One
/// instance serves the Nasdaq, NYSE and Cboe BZX routes with one key, one
/// closing-print cache and one request budget.
pub struct Alpaca {
    /// State shared with live polling streams.
    pub(crate) inner: Arc<Inner>,
    /// Delay between live polls.
    poll_interval: Duration,
}

/// Transport, credentials and caches of one Alpaca source.
pub(crate) struct Inner {
    /// Bounded HTTP client.
    pub(crate) http: reqwest::Client,
    /// Market data origin.
    pub(crate) endpoints: AlpacaEndpoints,
    /// Credentials and feed.
    pub(crate) config: AlpacaConfig,
    /// UTC receipt clock.
    pub(crate) clock: Arc<dyn Clock>,
    /// Closing prints read so far.
    closing: Mutex<ClosingCache>,
    /// Budget of closing-window requests.
    budget: RequestBudget,
    /// Daily split-factor cache for raw tape prices.
    pub(crate) normalizer: DailyPriceNormalizer,
    /// Multiplexed minute stream shared by the live streams, created on
    /// first use.
    stream: Mutex<Option<Arc<crate::alpaca_stream::AlpacaStream>>>,
}

impl Inner {
    /// Returns the shared multiplexed stream connection, creating it on the
    /// first use; NotConfigured without keys.
    pub(crate) fn stream(&self) -> Result<Arc<crate::alpaca_stream::AlpacaStream>, MarketError> {
        let mut cached = lock(&self.stream);
        if let Some(stream) = cached.as_ref() {
            return Ok(stream.clone());
        }
        let (Some(key_id), Some(secret_key)) = (&self.config.key_id, &self.config.secret_key)
        else {
            return Err(MarketError::NotConfigured(MISSING_KEYS));
        };
        let url = self.endpoints.stream.clone().unwrap_or_else(|| {
            crate::alpaca_stream::STREAM_URL.replace("{feed}", self.config.feed.stream())
        });
        let stream = Arc::new(crate::alpaca_stream::AlpacaStream::new(
            key_id.clone(),
            secret_key.clone(),
            url,
            self.clock.clone(),
            crate::alpaca_stream::Timing::default(),
        ));
        *cached = Some(stream.clone());
        Ok(stream)
    }
}

/// Returns the symbol of `instrument` after checking that it is a Nasdaq,
/// NYSE or Cboe BZX stock or ETF with an Alpaca symbol such as `BRK.B`.
pub(crate) fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let (base, class) = match id.split_once('.') {
        Some((base, class)) => (base, Some(class)),
        None => (id, None),
    };
    let letters = |text: &str| text.bytes().all(|byte| byte.is_ascii_uppercase());
    let valid = matches!(
        instrument.venue(),
        Venue::Nasdaq | Venue::Nyse | Venue::Cboe
    ) && matches!(
        instrument.market_type(),
        MarketType::Stock | MarketType::Etf
    ) && (1..=5).contains(&base.len())
        && letters(base)
        && class.is_none_or(|class| class.len() == 1 && letters(class));
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest(
            "invalid Alpaca stock or ETF ID",
        ))
    }
}

impl Alpaca {
    /// Builds a client for `endpoints` with the credentials and feed of
    /// `config`, timestamping data with `clock`. Returns Unavailable if the
    /// HTTP client cannot initialize; missing keys are reported per request.
    pub fn new(
        endpoints: AlpacaEndpoints,
        config: AlpacaConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            inner: Arc::new(Inner {
                http: client()?,
                endpoints,
                config,
                budget: RequestBudget::new(clock.clone(), CLOSING_REQUESTS_PER_MINUTE),
                normalizer: DailyPriceNormalizer::new(clock.clone()),
                clock,
                closing: Mutex::default(),
                stream: Mutex::default(),
            }),
            poll_interval: DEFAULT_POLL_INTERVAL,
        })
    }

    /// Rebases raw archived or restarted constituents `bars` of one stock to
    /// the split-adjusted REST basis: prices times the daily factor, shares
    /// divided by it; the current exchange date stays native. Returns
    /// DataError when daily factor evidence is missing.
    pub async fn adjust_historical(&self, bars: Vec<Candle>) -> Result<Vec<Candle>, MarketError> {
        let Some(first) = bars.first() else {
            return Ok(bars);
        };
        let instrument = first.instrument_id.clone();
        symbol(&instrument)?;
        let inner = &self.inner;
        inner
            .normalizer
            .adjust(
                bars,
                &XNYS,
                |start, end| inner.daily_price_factors(&instrument, start, end),
                true,
            )
            .await
    }

    /// Returns a stream polling the previous and current bars of `series`.
    /// A failed poll ends the stream with its error, so the market
    /// application backfills and retries.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        symbol(&series.instrument)?;
        if !self.inner.config.configured() {
            return Err(MarketError::NotConfigured(MISSING_KEYS));
        }
        let inner = self.inner.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let timeframe = series.timeframe;
                let now = inner.clock.now_ms();
                let current = XNYS.floor(timeframe, now).ok_or(MarketError::Unavailable)?;
                let start = XNYS.shift(timeframe, current, -1).unwrap_or(current);
                let end = XNYS.end_of(timeframe, current).ok_or(MarketError::Unavailable)?;
                let fetched = inner.fetch(&series, start, end, None).await?;
                let settled = fetched.candles.iter().all(|candle| candle.is_final);
                for mut candle in fetched.candles {
                    candle.feed_state = FeedState::Poll;
                    yield candle;
                }
                let idle = settled && !XNYS.is_open(now);
                tokio::time::sleep(if idle { CLOSED_POLL_INTERVAL.max(interval) } else { interval }).await;
            }
        }))
    }
}

impl Inner {
    /// Sends an authenticated GET of `path` with `query` and decodes JSON.
    /// Missing keys and HTTP 401/403 return NotConfigured; throttles return
    /// RateLimited; other failures return Unavailable.
    pub(crate) async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, MarketError> {
        let (Some(key_id), Some(secret)) = (&self.config.key_id, &self.config.secret_key) else {
            return Err(MarketError::NotConfigured(MISSING_KEYS));
        };
        let key_id = key_id.read(MISSING_KEYS).await?;
        let secret = secret.read(MISSING_KEYS).await?;
        let url = format!("{}{path}", self.endpoints.data.trim_end_matches('/'));
        let request = self
            .http
            .get(url)
            .header("APCA-API-KEY-ID", key_id)
            .header("APCA-API-SECRET-KEY", secret)
            .query(query);
        let reply = http::send(request, MAX_BODY_BYTES).await?;
        match reply.status {
            200..=299 => serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable),
            401 | 403 => Err(MarketError::NotConfigured(REJECTED_KEYS)),
            _ => Err(MarketError::Unavailable),
        }
    }

    /// Reads the bars of `path` with `query`, following `next_page_token`
    /// up to [`MAX_PAGES`]. Returns the rows oldest first and whether the
    /// last page was reached.
    async fn pages(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<(Vec<BarRow>, bool), MarketError> {
        let mut rows = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut params = query.to_vec();
            if let Some(token) = token.take() {
                params.push(("page_token", token));
            }
            let page: BarsPage = self.get(path, &params).await?;
            rows.extend(page.bars.unwrap_or_default());
            match page.next_page_token.filter(|token| !token.is_empty()) {
                Some(next) => token = Some(next),
                None => return Ok((rows, true)),
            }
        }
        Ok((rows, false))
    }

    /// Returns the time before which REST minute bars are final.
    fn settled_before(&self) -> u64 {
        self.clock
            .now_ms()
            .saturating_sub(self.config.feed.delay_ms() + BAR_SETTLE_MS)
    }

    /// Converts `row` to a `series` bar starting at `start_ms` with finality
    /// `is_final`, received at `now_ms` and labelled `source`.
    fn bar(
        series: &Series,
        row: &BarRow,
        start_ms: u64,
        now_ms: u64,
        is_final: bool,
        source: Source,
    ) -> Result<Candle, MarketError> {
        let mut values = BarValues::ohlcv(
            number_decimal(&row.o)?,
            number_decimal(&row.h)?,
            number_decimal(&row.l)?,
            number_decimal(&row.c)?,
            number_decimal(&row.v)?,
        );
        if values.base_volume < Decimal::ZERO {
            return Err(MarketError::Unavailable);
        }
        values.trade_count = row.n;
        session_candle(
            &XNYS,
            series,
            start_ms,
            values,
            BarReceipt {
                source,
                feed_state: FeedState::Live,
                now_ms,
                is_final: Some(is_final),
            },
        )
    }

    /// Converts a session minute `row` of `instrument`, final when it ends
    /// by `settled_ms` and labelled `source`; None for minutes outside the
    /// XNYS session.
    pub(crate) fn minute_bar(
        instrument: &Instrument,
        row: &BarRow,
        now_ms: u64,
        settled_ms: u64,
        source: Source,
    ) -> Result<Option<Candle>, MarketError> {
        let start = parse_ms(&row.t)?;
        if !XNYS.is_open(start) || !XNYS.is_aligned(Timeframe::Minute, start) {
            return Ok(None);
        }
        let end = XNYS
            .end_of(Timeframe::Minute, start)
            .ok_or(MarketError::Unavailable)?;
        let series = Series {
            instrument: instrument.clone(),
            timeframe: Timeframe::Minute,
        };
        Self::bar(&series, row, start, now_ms, end <= settled_ms, source).map(Some)
    }

    /// Re-stamps a daily `row` of `instrument` from New York midnight to its
    /// XNYS session; final once the New York day has ended plus `delay_ms`.
    /// None when the day is no session.
    fn daily_bar(
        instrument: &Instrument,
        row: &BarRow,
        now_ms: u64,
        delay_ms: u64,
    ) -> Result<Option<Candle>, MarketError> {
        // The hour of margin keeps a stamp made with the other DST offset on its day.
        let day = XNYS
            .local_day(parse_ms(&row.t)? + 3_600_000)
            .ok_or(MarketError::Unavailable)?;
        let Some(session) = XNYS.session(day) else {
            return Ok(None);
        };
        let day_end = XNYS
            .local_midnight(session.open_ms + DAY_MS)
            .ok_or(MarketError::Unavailable)?;
        let series = Series {
            instrument: instrument.clone(),
            timeframe: Timeframe::Day,
        };
        Self::bar(
            &series,
            row,
            session.open_ms,
            now_ms,
            day_end + delay_ms <= now_ms,
            REST,
        )
        .map(Some)
    }

    /// Reads the paired raw and split-adjusted daily bars of `instrument`
    /// for the sessions in `[start_ms, end_ms)` from the same feed and
    /// returns their split factors. Returns DataError when they disagree.
    pub(crate) async fn daily_price_factors(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Factors, MarketError> {
        let symbol = symbol(instrument)?;
        let path = format!("/v2/stocks/{symbol}/bars");
        let mut paired = Vec::new();
        for adjustment in ["raw", "split"] {
            let query = [
                ("timeframe", "1Day".to_owned()),
                ("start", ny_date(start_ms)?),
                ("end", rfc3339(end_ms.saturating_sub(1))?),
                ("adjustment", adjustment.to_owned()),
                ("feed", self.config.feed.rest().to_owned()),
                ("limit", PAGE_LIMIT.to_string()),
                ("sort", "asc".to_owned()),
            ];
            let (rows, _) = self.pages(&path, &query).await?;
            let now = self.clock.now_ms();
            let mut parsed = Vec::new();
            for row in &rows {
                parsed.extend(Self::daily_bar(
                    instrument,
                    row,
                    now,
                    self.config.feed.delay_ms(),
                )?);
            }
            paired.push(parsed);
        }
        daily_factors(&paired[0], &paired[1])
    }

    /// Converts the raw closing `prints` of `instrument` to the split basis:
    /// prices times the session's factor and sizes divided by it. The raw
    /// cached tape is unchanged; the current exchange date keeps native
    /// values. Returns DataError when past-session evidence is missing.
    pub(crate) async fn adjusted_closing_prices(
        &self,
        instrument: &Instrument,
        prints: &BTreeMap<u64, Vec<TapeTrade>>,
    ) -> Result<BTreeMap<u64, Vec<TapeTrade>>, MarketError> {
        let day = |close: u64| {
            XNYS.floor(Timeframe::Day, close.saturating_sub(1))
                .ok_or(MarketError::Unavailable)
        };
        let mut starts = BTreeSet::new();
        for (close, trades) in prints {
            if !trades.is_empty() {
                starts.insert(day(*close)?);
            }
        }
        if starts.is_empty() {
            return Ok(prints.clone());
        }
        let ratios = self
            .normalizer
            .ratios(instrument, &XNYS, &starts, |start, end| {
                self.daily_price_factors(instrument, start, end)
            })
            .await?;
        let mut adjusted = BTreeMap::new();
        for (close, trades) in prints {
            let factor = ratios.get(&day(*close)?).copied().unwrap_or(Decimal::ONE);
            let rebased = trades
                .iter()
                .map(|trade| {
                    let mut trade = trade.clone();
                    trade.price = python_mul(trade.price, factor);
                    trade.size = python_div(trade.size, factor).unwrap_or(trade.size);
                    trade
                })
                .collect();
            adjusted.insert(*close, rebased);
        }
        Ok(adjusted)
    }

    /// Reads the closing prints of `symbol` for the sessions closing at
    /// `closes`, each read once and cached. Uncached sessions are chosen
    /// newest first while `max_requests` and the shared per-minute budget
    /// allow and read concurrently; a failed read leaves its session
    /// unknown. Returns the prints per known close.
    pub(crate) async fn closing_prints(
        &self,
        symbol: &str,
        closes: &[u64],
        max_requests: usize,
    ) -> BTreeMap<u64, Vec<TapeTrade>> {
        let mut known = BTreeMap::new();
        let mut wanted = Vec::new();
        let ordered: BTreeSet<u64> = closes.iter().copied().collect();
        {
            let cache = lock(&self.closing);
            for close in ordered.into_iter().rev() {
                if let Some(prints) = cache.prints.get(&(symbol.to_owned(), close)) {
                    known.insert(close, prints.clone());
                } else if wanted.len() < max_requests && self.budget.take() {
                    wanted.push(close);
                }
            }
        }
        let read = join_all(
            wanted
                .iter()
                .map(|close| self.closing_window(symbol, *close)),
        )
        .await;
        let mut cache = lock(&self.closing);
        for (close, prints) in wanted.into_iter().zip(read) {
            let Some(prints) = prints else {
                continue;
            };
            let key = (symbol.to_owned(), close);
            if cache.prints.len() >= CLOSING_CACHE_SESSIONS
                && let Some(oldest) = cache.order.pop_front()
            {
                cache.prints.remove(&oldest);
            }
            if cache.prints.insert(key.clone(), prints.clone()).is_none() {
                cache.order.push_back(key);
            }
            known.insert(close, prints);
        }
        known
    }

    /// Reads the closing prints of the session of `symbol` closing at
    /// `close_ms`, or None when the request fails.
    async fn closing_window(&self, symbol: &str, close_ms: u64) -> Option<Vec<TapeTrade>> {
        let query = [
            ("feed", self.config.feed.rest().to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("sort", "asc".to_owned()),
            ("start", rfc3339(close_ms).ok()?),
            ("end", rfc3339(close_ms + CLOSING_WINDOW_MS - 1).ok()?),
        ];
        let page: TradesPage = self
            .get(&format!("/v2/stocks/{symbol}/trades"), &query)
            .await
            .ok()?;
        let mut trades = Vec::new();
        // `u` marks a trade update (a canceled or corrected print).
        for row in page
            .trades
            .unwrap_or_default()
            .iter()
            .filter(|row| row.u.is_none())
        {
            trades.push(TapeTrade {
                trade_id: format!("{}:{}", row.x.as_deref().unwrap_or(""), row.i),
                ts_ms: parse_ms(&row.t).ok()?,
                price: number_decimal(&row.p).ok()?,
                size: number_decimal(&row.s).ok()?,
                conditions: row.c.clone().unwrap_or_default(),
                tape: row.z.clone(),
                // The tape publishes no aggressor side; the closing prints
                // only feed prices and volume.
                side: AggressorSide::Unknown,
            });
        }
        Some(closing_prints(trades, close_ms))
    }

    /// Reads the closing prints of the sessions of `instrument` whose last
    /// minute starts in `[start_ms, end_ms)`, sending at most `max_requests`
    /// requests. Returns the prints per known close and the pending closes
    /// (window not passed yet, or unread within the budget); nothing on IEX.
    async fn closes(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_requests: usize,
    ) -> Result<(BTreeMap<u64, Vec<TapeTrade>>, Vec<u64>), MarketError> {
        if !self.config.feed.closing_prints() || end_ms <= start_ms {
            return Ok((BTreeMap::new(), Vec::new()));
        }
        let closes: Vec<u64> = XNYS
            .sessions(start_ms, end_ms)
            .into_iter()
            .map(|session| session.close_ms)
            .filter(|close| (start_ms..end_ms).contains(&closing_slot(*close).0))
            .collect();
        let horizon = self
            .clock
            .now_ms()
            .saturating_sub(self.config.feed.delay_ms() + CLOSING_WINDOW_MS + TRADE_PUBLISH_LAG_MS);
        let due: Vec<u64> = closes
            .iter()
            .copied()
            .filter(|close| *close <= horizon)
            .collect();
        let known = if due.is_empty() {
            BTreeMap::new()
        } else {
            self.closing_prints(symbol(instrument)?, &due, max_requests)
                .await
        };
        let pending = closes
            .into_iter()
            .filter(|close| !known.contains_key(close))
            .collect();
        Ok((known, pending))
    }

    /// Returns how far a REST range read until `settled_ms` is complete:
    /// `settled_ms`, or at most the start of the last row when the page cap
    /// cut the range short.
    fn proven(rows: &[BarRow], settled_ms: u64, complete: bool) -> Result<u64, MarketError> {
        match rows.last() {
            Some(last) if !complete => Ok(settled_ms.min(parse_ms(&last.t)?)),
            _ => Ok(settled_ms),
        }
    }

    /// Fetches the session minute bars of `instrument` in `[start_ms,
    /// end_ms)` and the closing prints of the sessions ending in the proven
    /// part. Sessions ending before the first bar returned read none.
    pub(crate) async fn minutes(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Fetched, MarketError> {
        let now = self.clock.now_ms();
        let stop = end_ms.min(now.saturating_sub(self.config.feed.delay_ms()));
        if stop <= start_ms {
            return Ok(Fetched {
                proven_ms: start_ms,
                complete: true,
                ..Fetched::default()
            });
        }
        let query = [
            ("timeframe", "1Min".to_owned()),
            ("adjustment", "split".to_owned()),
            ("feed", self.config.feed.rest().to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("sort", "asc".to_owned()),
            ("start", rfc3339(start_ms)?),
            ("end", rfc3339(stop - 1)?),
        ];
        let path = format!("/v2/stocks/{}/bars", symbol(instrument)?);
        let (rows, complete) = self.pages(&path, &query).await?;
        let settled = self.settled_before();
        let mut out = Vec::new();
        for row in &rows {
            if let Some(bar) = Self::minute_bar(instrument, row, now, settled, REST)?
                && (start_ms..end_ms).contains(&bar.start_ms)
            {
                out.push(bar);
            }
        }
        let proven = Self::proven(&rows, stop.min(settled), complete)?;
        let first = match rows.first() {
            Some(row) => start_ms.max(parse_ms(&row.t)?),
            None => proven,
        };
        let (prints, pending) = self
            .closes(
                instrument,
                first,
                end_ms.min(proven),
                CLOSING_REQUESTS_PER_FETCH,
            )
            .await?;
        Ok(Fetched {
            rows: out,
            proven_ms: proven,
            complete,
            prints,
            pending,
        })
    }

    /// Fetches the session daily bars of `instrument` in `[start_ms,
    /// end_ms)`, proven up to the start of the New York day still open.
    async fn days(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Fetched, MarketError> {
        let now = self.clock.now_ms();
        let delay = self.config.feed.delay_ms();
        let stop = end_ms.min(now.saturating_sub(delay));
        if stop <= start_ms {
            return Ok(Fetched {
                proven_ms: start_ms,
                complete: true,
                ..Fetched::default()
            });
        }
        // Daily bars are stamped at New York midnight, so the start's New
        // York date keeps the start's own day.
        let query = [
            ("timeframe", "1Day".to_owned()),
            ("start", ny_date(start_ms)?),
            ("end", rfc3339(stop - 1)?),
            ("adjustment", "split".to_owned()),
            ("feed", self.config.feed.rest().to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("sort", "asc".to_owned()),
        ];
        let path = format!("/v2/stocks/{}/bars", symbol(instrument)?);
        let (rows, complete) = self.pages(&path, &query).await?;
        let mut out = Vec::new();
        for row in &rows {
            if let Some(bar) = Self::daily_bar(instrument, row, now, delay)?
                && (start_ms..end_ms).contains(&bar.start_ms)
            {
                out.push(bar);
            }
        }
        let settled = XNYS
            .local_midnight(now.saturating_sub(delay))
            .ok_or(MarketError::Unavailable)?;
        Ok(Fetched {
            rows: out,
            proven_ms: Self::proven(&rows, stop.min(settled), complete)?,
            complete,
            ..Fetched::default()
        })
    }

    /// Fetches session-aligned history of `series` in `[start_ms, end_ms)`,
    /// keeping the newest `limit` bars, with the span in which every bar was
    /// delivered final. Intraday bars carry the sessions' closing prints;
    /// the last minute of a session whose prints are pending is left out of
    /// the span and the bars over it are not final. Seconds bars are built
    /// from the tape instead, as `crate::alpaca_trades` documents.
    async fn fetch(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<CandleCoverage, MarketError> {
        symbol(&series.instrument)?;
        if !self.config.configured() {
            return Err(MarketError::NotConfigured(MISSING_KEYS));
        }
        if end_ms <= start_ms {
            return Ok(CandleCoverage {
                complete: true,
                ..CandleCoverage::default()
            });
        }
        let timeframe = series.timeframe;
        if timeframe.is_seconds() {
            return self.seconds_history(series, start_ms, end_ms, limit).await;
        }
        let first = window(timeframe, start_ms, end_ms, limit);
        let now = self.clock.now_ms();
        let instrument = &series.instrument;
        let (rows, fetched, holes) = if is_intraday(timeframe) {
            let fetched = self.minutes(instrument, first, end_ms).await?;
            let settled = self.settled_before();
            let prints = self
                .adjusted_closing_prices(instrument, &fetched.prints)
                .await?;
            let minute = Series {
                instrument: instrument.clone(),
                timeframe: Timeframe::Minute,
            };
            let mut rows = with_closing_prints(
                fetched.rows.clone(),
                &minute,
                &prints,
                &fetched.pending,
                now,
                settled,
                REST,
            )?;
            let holes: Vec<Span> = fetched
                .pending
                .iter()
                .map(|close| closing_slot(*close))
                .collect();
            if timeframe != Timeframe::Minute {
                rows = unsettled(
                    aggregate(&rows, &XNYS, timeframe, now, settled, None)?,
                    &holes,
                );
            }
            (rows, fetched, holes)
        } else {
            let fetched = self.days(instrument, first, end_ms).await?;
            let mut rows = fetched.rows.clone();
            if timeframe != Timeframe::Day {
                let covered_to = rows
                    .iter()
                    .filter(|bar| bar.is_final)
                    .map(|bar| bar.end_ms)
                    .max()
                    .unwrap_or(0);
                rows = aggregate(&rows, &XNYS, timeframe, now, covered_to, None)?;
            }
            (rows, fetched, Vec::new())
        };
        Ok(candle_coverage(
            rows,
            start_ms,
            end_ms,
            limit,
            subtract_spans([(first, fetched.proven_ms)], holes),
            fetched.complete,
        ))
    }
}

/// Returns the XNYS-aligned fetch start for `[start_ms, end_ms)` at
/// `timeframe` honoring the newest `limit` bars; `start_ms` outside the
/// calendar's coverage.
fn window(timeframe: Timeframe, start_ms: u64, end_ms: u64, limit: Option<u64>) -> u64 {
    let Some(mut first) = XNYS.shift(timeframe, start_ms, 0) else {
        return start_ms;
    };
    if let Some(limit) = limit {
        let lookback = i64::try_from(limit.saturating_sub(1)).unwrap_or(i64::MAX);
        match XNYS
            .floor(timeframe, end_ms.saturating_sub(1))
            .and_then(|newest| XNYS.shift(timeframe, newest, -lookback))
        {
            Some(newest_first) => first = first.max(newest_first),
            None => return start_ms,
        }
    }
    first
}

impl MarketDataPort for Alpaca {
    /// Serves Nasdaq, NYSE and Cboe BZX stocks and ETFs at every timeframe
    /// from one minute to one month, polling live bars.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        symbol(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE_LIMIT,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Reports live Alpaca REST provenance, or Unavailable without keys.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        if self.inner.config.configured() {
            (FeedState::Live, REST)
        } else {
            (FeedState::Unavailable, REST)
        }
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

    /// Opens a polling stream for `series`, the multiplexed minute stream
    /// for intraday series, or the trade stream for seconds series, which
    /// the tape builds live.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        if series.timeframe.is_seconds() {
            let stream = crate::alpaca_trades::seconds_stream(self, series);
            return Box::pin(async move { Ok(stream) });
        }
        if is_intraday(series.timeframe) {
            // The checks are eager so a misconfigured series fails the
            // connect, as the polling path does.
            if let Err(err) = symbol(&series.instrument) {
                return Box::pin(futures_util::future::ready(Err(err)));
            }
            if !self.inner.config.configured() {
                return Box::pin(futures_util::future::ready(Err(
                    MarketError::NotConfigured(MISSING_KEYS),
                )));
            }
            let stream = crate::alpaca_minutes::minute_stream(self, series);
            return Box::pin(async move { Ok(stream) });
        }
        Box::pin(self.open(series))
    }

    /// Reports split-normalized history at every timeframe; quotes stay raw.
    fn price_adjustment(&self, _series: &Series) -> PriceAdjustment {
        PriceAdjustment::Split
    }

    /// Reads the current split factors of `instrument` in `[start_ms,
    /// end_ms)` from paired raw and split daily bars.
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
            self.inner
                .daily_price_factors(&instrument, start_ms, end_ms)
                .await
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::us_trade_bars::{ALL, NONE, VOLUME};
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        routing::get,
    };
    use joseph_market_core::{
        HistoryQuery, Market,
        calendar::{ExchangeCalendar, Session},
        coverage::merge_spans,
    };
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Manually advanced UTC clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl ManualClock {
        /// Sets the time to `ms`.
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }

    /// One minute in milliseconds.
    const MINUTE: u64 = 60_000;
    /// One hour in milliseconds.
    const HOUR: u64 = 3_600_000;

    /// Recorded request: endpoint kind, symbol and query.
    type Request = (String, String, HashMap<String, String>);

    /// Alpaca bars and trades endpoints over fixture rows.
    #[derive(Default)]
    struct Api {
        /// 1Min bars per symbol.
        minutes: Mutex<HashMap<String, Vec<Value>>>,
        /// 1Day bars per symbol.
        days: Mutex<HashMap<String, Vec<Value>>>,
        /// Trades per symbol.
        trades: Mutex<HashMap<String, Vec<Value>>>,
        /// Quotes per symbol.
        quotes: Mutex<HashMap<String, Vec<Value>>>,
        /// Every request in arrival order.
        requests: Mutex<Vec<Request>>,
    }

    impl Api {
        /// Returns the queries of every trades request.
        fn closing_requests(&self) -> Vec<HashMap<String, String>> {
            lock(&self.requests)
                .iter()
                .filter(|(kind, _, _)| kind == "trades")
                .map(|(_, _, params)| params.clone())
                .collect()
        }
    }

    /// Parses an Alpaca `start`/`end` parameter: RFC 3339 or a New York date.
    fn instant(text: &str) -> u64 {
        if text.len() == 10 {
            let noon = format!("{text}T12:00:00Z");
            return XNYS.local_midnight(parse_ms(&noon).unwrap()).unwrap();
        }
        parse_ms(text).unwrap()
    }

    /// Serves the rows of `kind` for `symbol` inside the inclusive window,
    /// as one page, recording the request.
    async fn serve(
        State(api): State<Arc<Api>>,
        Path((symbol, kind)): Path<(String, String)>,
        Query(params): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        lock(&api.requests).push((kind.clone(), symbol.clone(), params.clone()));
        let source = match (kind.as_str(), params.get("timeframe").map(String::as_str)) {
            ("bars", Some("1Day")) => &api.days,
            ("bars", _) => &api.minutes,
            ("quotes", _) => &api.quotes,
            _ => &api.trades,
        };
        let (first, last) = (instant(&params["start"]), instant(&params["end"]));
        let rows: Vec<Value> = lock(source)
            .get(&symbol)
            .into_iter()
            .flatten()
            .filter(|row| {
                let stamp = parse_ms(row["t"].as_str().unwrap()).unwrap();
                first <= stamp && stamp <= last
            })
            .cloned()
            .collect();
        let mut body = serde_json::Map::new();
        body.insert(kind, Value::Array(rows));
        body.insert("next_page_token".into(), Value::Null);
        body.insert("symbol".into(), Value::String(symbol));
        Json(Value::Object(body))
    }

    /// Starts the mock endpoints and returns their state and origin.
    async fn start() -> (Arc<Api>, String) {
        let api = Arc::new(Api::default());
        let app = Router::new()
            .route("/v2/stocks/{symbol}/{kind}", get(serve))
            .with_state(api.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, origin)
    }

    /// Returns the `key` rows of the fixture `text`.
    fn rows(text: &str, key: &str) -> Vec<Value> {
        serde_json::from_str::<Value>(text).unwrap()[key]
            .as_array()
            .unwrap()
            .clone()
    }

    /// Serves the closing-print fixtures for AAPL and GOVT.
    async fn fixture_api() -> (Arc<Api>, String) {
        let (api, origin) = start().await;
        let fixtures = [
            (
                &api.minutes,
                "AAPL",
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/alpaca/close_bars_1min.json"
                ),
                "bars",
            ),
            (
                &api.days,
                "AAPL",
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/alpaca/close_bars_1day.json"
                ),
                "bars",
            ),
            (
                &api.trades,
                "AAPL",
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/alpaca/close_trades.json"
                ),
                "trades",
            ),
            (
                &api.minutes,
                "GOVT",
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/alpaca/early_close_bars_1min.json"
                ),
                "bars",
            ),
            (
                &api.trades,
                "GOVT",
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/alpaca/early_close_trades.json"
                ),
                "trades",
            ),
        ];
        for (store, symbol, text, key) in fixtures {
            lock(store).insert(symbol.to_owned(), rows(text, key));
        }
        (api, origin)
    }

    /// Returns a configured config on `feed`.
    fn config(feed: Feed) -> AlpacaConfig {
        AlpacaConfig {
            key_id: Some(Secret::Value("kid".into())),
            secret_key: Some(Secret::Value("sek".into())),
            feed,
            seconds_history_ms: crate::alpaca_trades::SECONDS_HISTORY_MS,
        }
    }

    /// Builds an adapter for `origin` on `feed` with `clock`.
    fn adapter(origin: &str, feed: Feed, clock: &Arc<ManualClock>) -> Alpaca {
        Alpaca::new(
            AlpacaEndpoints {
                data: origin.to_owned(),
                stream: None,
            },
            config(feed),
            clock.clone(),
        )
        .unwrap()
    }

    /// Returns the XNYS session on `day`.
    fn session(calendar: &ExchangeCalendar, day: &str) -> Session {
        calendar.session(day.parse().unwrap()).unwrap()
    }

    /// Builds the `id` series at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Parses decimal `text`.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Price of the Nasdaq closing cross in `close_trades.json`.
    fn cross() -> Decimal {
        dec("231.1")
    }

    /// Volume of the folded prints (cross, odd lot, another market center).
    const PRINTED: u64 = 2_401_235;

    /// Fetches `series` in `[start, end)` without a limit.
    async fn fetch(alpaca: &Alpaca, series: &Series, start: u64, end: u64) -> CandleCoverage {
        alpaca.inner.fetch(series, start, end, None).await.unwrap()
    }

    /// The 15:59 bar closes at the cross; post-market trades stay out.
    #[tokio::test]
    async fn last_minute_gains_the_closing_print() {
        let (api, origin) = fixture_api().await;
        let day = session(&XNYS, "2026-11-20");
        let close = day.close_ms;
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 30 * MINUTE)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let aapl = series("nasdaq:stock:AAPL", Timeframe::Minute);
        let fetched = fetch(&alpaca, &aapl, close - 3 * MINUTE, close).await;
        let starts: Vec<u64> = fetched.candles.iter().map(|bar| bar.start_ms).collect();
        assert_eq!(
            starts,
            [close - 3 * MINUTE, close - 2 * MINUTE, close - MINUTE]
        );
        let last = fetched.candles.last().unwrap();
        assert_eq!(
            (last.open, last.high, last.low, last.close),
            (dec("231.08"), dec("231.15"), dec("230.98"), cross())
        );
        assert_eq!(last.base_volume, Decimal::from(301_200 + PRINTED));
        assert_eq!(last.trade_count, Some(3_420 + 3));
        assert!(last.is_final && last.end_ms == close);
        assert_eq!(last.source.to_string(), "alpaca.rest");
        assert_eq!(fetched.covered, [(close - 3 * MINUTE, close)]);
        let requests = api.closing_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["start"], "2026-11-20T21:00:00.000Z");
        assert_eq!(requests[0]["end"], "2026-11-20T21:00:59.999Z");
        assert_eq!(
            (requests[0]["feed"].as_str(), requests[0]["sort"].as_str()),
            ("sip", "asc")
        );
        assert_eq!(requests[0]["limit"], "10000");
        let bars = lock(&api.requests)
            .iter()
            .find(|(kind, _, _)| kind == "bars")
            .map(|(_, _, params)| params.clone())
            .unwrap();
        assert_eq!(bars["adjustment"], "split");
        assert_eq!(bars["end"], "2026-11-20T20:59:59.999Z");
        // The hour over the close aggregates the folded minute (cached print).
        let hours = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Hour),
            close - 30 * MINUTE,
            close,
        )
        .await;
        assert_eq!(hours.candles.len(), 1);
        let hour = &hours.candles[0];
        assert!(hour.start_ms == close - 30 * MINUTE && hour.is_final);
        assert_eq!((hour.close, hour.high), (cross(), dec("231.15")));
        assert_eq!(
            hour.base_volume,
            Decimal::from(120_500 + 152_300 + 168_400 + 301_200 + PRINTED)
        );
        assert_eq!(api.closing_requests().len(), 1);
    }

    /// 1m, 5m, 1h, 4h and 1d bars of the session all close at the cross.
    #[tokio::test]
    async fn hour_four_hour_and_day_closes_agree() {
        let (api, origin) = fixture_api().await;
        let day = session(&XNYS, "2026-11-20");
        let clock = Arc::new(ManualClock(AtomicU64::new(day.close_ms + 9 * HOUR)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        for timeframe in [
            Timeframe::Minute,
            Timeframe::FiveMinutes,
            Timeframe::Hour,
            Timeframe::FourHours,
            Timeframe::Day,
        ] {
            let rows = fetch(
                &alpaca,
                &series("nasdaq:stock:AAPL", timeframe),
                day.open_ms,
                day.close_ms,
            )
            .await
            .candles;
            let last = rows.last().unwrap();
            assert!(last.is_final, "{timeframe}");
            assert_eq!(last.end_ms, day.close_ms, "{timeframe}");
            assert_eq!(last.close, cross(), "{timeframe}");
        }
        let four = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::FourHours),
            day.open_ms,
            day.close_ms,
        )
        .await
        .candles;
        assert_eq!(
            four.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            [day.open_ms + 4 * HOUR]
        );
        let daily = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Day),
            day.open_ms,
            day.close_ms,
        )
        .await
        .candles;
        assert!(daily[0].high >= four[0].high && daily[0].low <= four[0].low);
        assert_eq!(daily[0].start_ms, day.open_ms);
        assert_eq!(api.closing_requests().len(), 1);
    }

    /// On a 13:00 close the window is 13:00-13:01 (Cboe BZX listing).
    #[tokio::test]
    async fn early_close_folds_into_the_1259_bar() {
        let (api, origin) = fixture_api().await;
        let close = session(&XNYS, "2025-11-28").close_ms;
        assert_eq!(close, parse_ms("2025-11-28T18:00:00Z").unwrap());
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 30 * MINUTE)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let rows = fetch(
            &alpaca,
            &series("cboe:etf:GOVT", Timeframe::Minute),
            close - 2 * MINUTE,
            close,
        )
        .await
        .candles;
        assert_eq!(
            rows.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            [close - 2 * MINUTE, close - MINUTE]
        );
        let last = rows.last().unwrap();
        assert_eq!((last.close, last.high), (dec("23.05"), dec("23.06")));
        assert_eq!(last.base_volume, Decimal::from(88_900 + 608_000));
        assert!(last.is_final);
        let requests = api.closing_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["start"], "2025-11-28T18:00:00.000Z");
        assert_eq!(requests[0]["end"], "2025-11-28T18:00:59.999Z");
        let symbols: Vec<String> = lock(&api.requests)
            .iter()
            .filter(|(kind, _, _)| kind == "trades")
            .map(|(_, symbol, _)| symbol.clone())
            .collect();
        assert_eq!(symbols, ["GOVT"]);
        let hours = fetch(
            &alpaca,
            &series("cboe:etf:GOVT", Timeframe::Hour),
            close - 30 * MINUTE,
            close,
        )
        .await
        .candles;
        assert_eq!(
            hours
                .iter()
                .map(|bar| (bar.start_ms, bar.end_ms))
                .collect::<Vec<_>>(),
            [(close - 30 * MINUTE, close)]
        );
        assert_eq!(hours[0].close, dec("23.05"));
    }

    /// Until its window has passed the last minute is open and uncovered.
    #[tokio::test]
    async fn pending_prints_keep_the_last_minute_open() {
        let (api, origin) = fixture_api().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 30_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let aapl = series("nasdaq:stock:AAPL", Timeframe::Minute);
        let start = close - 3 * MINUTE;
        let early = fetch(&alpaca, &aapl, start, close).await;
        let last = early.candles.last().unwrap();
        assert!(!last.is_final);
        assert_eq!(last.close, dec("231.02"));
        assert_eq!(early.covered, [(start, close - MINUTE)]);
        // Settled by the usual minute rule, but the window has not passed.
        clock.set(close + 60_500);
        let waiting = fetch(&alpaca, &aapl, start, close).await;
        assert!(!waiting.candles.last().unwrap().is_final);
        assert_eq!(waiting.covered, [(start, close - MINUTE)]);
        let hour = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Hour),
            close - 30 * MINUTE,
            close,
        )
        .await;
        assert!(!hour.candles.last().unwrap().is_final);
        assert!(api.closing_requests().is_empty());
        clock.set(close + 61_000);
        let done = fetch(&alpaca, &aapl, start, close).await;
        let last = done.candles.last().unwrap();
        assert!(last.is_final && last.close == cross());
        assert_eq!(done.covered, [(start, close)]);
        assert_eq!(api.closing_requests().len(), 1);
    }

    /// IEX runs no closing cross for these listings: nothing is read.
    #[tokio::test]
    async fn iex_feed_reads_no_closing_window() {
        let (api, origin) = fixture_api().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 30 * MINUTE)));
        let alpaca = adapter(&origin, Feed::Iex, &clock);
        let window = (close - 3 * MINUTE, close);
        let fetched = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Minute),
            window.0,
            window.1,
        )
        .await;
        let last = fetched.candles.last().unwrap();
        assert_eq!(last.close, dec("231.02"));
        assert!(last.is_final);
        assert_eq!(fetched.covered, [window]);
        assert!(api.closing_requests().is_empty());
        let bars = lock(&api.requests)[0].2.clone();
        assert_eq!(bars["feed"], "iex");
    }

    /// Builds a Nasdaq ("Q") tape row at `ts_ms`.
    fn tape_row(i: u64, ts_ms: u64, price: Value, size: u64, conditions: &[&str]) -> Value {
        json!({
            "i": i, "x": "Q", "p": price, "s": size, "c": conditions,
            "t": rfc3339(ts_ms).unwrap(), "z": "C",
        })
    }

    /// A window ending at the close reads on until the print has settled:
    /// the condition-6 cross joins the session's last seconds bar and the
    /// Form T print stays out.
    #[tokio::test]
    async fn seconds_history_reads_the_closing_print() {
        let (api, origin) = start().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        lock(&api.trades).insert(
            "AAPL".into(),
            vec![
                tape_row(1, close - 1_500, json!(230.0), 100, &["@"]),
                tape_row(2, close - 400, json!(230.1), 200, &["@"]),
                tape_row(3, close + 350, json!(230.4), 300, &["@", "6"]),
                tape_row(4, close + 4_000, json!(231.0), 400, &["@", "T"]),
            ],
        );
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 120 * 1_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let window = HistoryWindow {
            series: series("nasdaq:stock:AAPL", Timeframe::Second),
            from_ms: close - 2_000,
            to_ms: close,
            limit: 8,
        };
        let fetched = alpaca.history_coverage(window.clone()).await.unwrap();
        assert_eq!(
            fetched
                .candles
                .iter()
                .map(|bar| bar.start_ms)
                .collect::<Vec<_>>(),
            [close - 2_000, close - 1_000]
        );
        let first = &fetched.candles[0];
        assert_eq!(
            (first.open, first.high, first.low, first.close),
            (dec("230"), dec("230"), dec("230"), dec("230"))
        );
        assert_eq!(first.base_volume, Decimal::from(100));
        assert_eq!(first.trade_count, Some(1));
        // The first trade has no tick reference: the bar's buy volume is
        // unreported.
        assert_eq!(first.taker_buy_base_volume, None);
        assert_eq!(first.taker_buy_method, None);
        let last = fetched.candles.last().unwrap();
        assert_eq!(
            (last.open, last.high, last.low, last.close),
            (dec("230.1"), dec("230.4"), dec("230.1"), dec("230.4"))
        );
        assert_eq!(last.base_volume, Decimal::from(500));
        assert_eq!(last.trade_count, Some(2));
        // The upticking cross is a classified buy; every volume trade was
        // classified, so the buy volume is reported.
        assert_eq!(last.taker_buy_base_volume, Some(Decimal::from(500)));
        assert_eq!(
            last.taker_buy_method,
            Some(joseph_contracts::BuyVolumeMethod::Classified)
        );
        assert_eq!(last.source.to_string(), "alpaca.trades.rest");
        assert!(fetched.candles.iter().all(|bar| bar.is_final));
        assert_eq!(fetched.covered, [(close - 2_000, close)]);
        assert!(fetched.complete);
        // Until the closing window passed, the last bar stays open and out
        // of coverage.
        clock.set(close + 20_000);
        let pending = alpaca.history_coverage(window).await.unwrap();
        let last = pending.candles.last().unwrap();
        assert_eq!(last.close, dec("230.4"));
        assert!(!last.is_final);
        assert_eq!(pending.covered, [(close - 2_000, close - 1_000)]);
    }

    /// The on-demand window keeps the newest 30 minutes of the tape, extended
    /// over the closing window.
    #[tokio::test]
    async fn seconds_history_keeps_the_thirty_minute_window() {
        let (api, origin) = start().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        // One trade every minute over 45 minutes before the close, oldest
        // first as the `sort=asc` endpoint answers.
        let trades: Vec<Value> = (1..=45)
            .rev()
            .map(|minute| tape_row(minute, close - minute * 60_000, json!(200), 100, &["@"]))
            .collect();
        lock(&api.trades).insert("AAPL".into(), trades);
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 90_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let fetched = alpaca
            .history_coverage(HistoryWindow {
                series: series("nasdaq:stock:AAPL", Timeframe::Second),
                from_ms: close - 45 * MINUTE,
                to_ms: close,
                limit: 500,
            })
            .await
            .unwrap();
        // The window ends at the close plus the closing window and reads back
        // 30 minutes from there.
        let first = close + 60_000 - 30 * MINUTE;
        assert_eq!(fetched.covered, [(first, close)]);
        assert!(fetched.complete);
        assert!(fetched.candles.iter().all(|bar| bar.start_ms >= first));
        assert_eq!(fetched.candles.len(), 29);
    }

    /// Public trades keep the newest `limit` of the window, with the unknown
    /// aggressor of the tape.
    #[tokio::test]
    async fn fetch_trades_keeps_the_newest_of_the_window() {
        let (api, origin) = start().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        // One trade every minute over 45 minutes before the close, oldest
        // first as the `sort=asc` endpoint answers.
        let trades: Vec<Value> = (1..=45)
            .rev()
            .map(|minute| tape_row(minute, close - minute * 60_000, json!(200), 100, &["@"]))
            .collect();
        lock(&api.trades).insert("AAPL".into(), trades);
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 120_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let aapl = "nasdaq:stock:AAPL".parse().unwrap();
        let newest = alpaca
            .fetch_trades(&aapl, close - 60 * MINUTE, close, Some(2))
            .await
            .unwrap();
        assert_eq!(
            newest
                .iter()
                .map(|trade| trade.trade_id.as_str())
                .collect::<Vec<_>>(),
            ["Q:2", "Q:1"]
        );
        assert!(
            newest
                .iter()
                .all(|trade| trade.side == AggressorSide::Unknown)
        );
        assert!(
            alpaca
                .fetch_trades(&aapl, close - 60 * MINUTE, close, Some(0))
                .await
                .unwrap()
                .is_empty()
        );
        // A window entirely older than the on-demand reach reads nothing.
        let stale = alpaca
            .fetch_trades(&aapl, close - 90 * MINUTE, close - 80 * MINUTE, None)
            .await
            .unwrap();
        assert!(stale.is_empty());
    }

    /// The trade port returns the classified prefix of the on-demand window.
    #[tokio::test]
    async fn trade_history_classifies_the_window_prefix() {
        use joseph_market_core::seconds::TradePort;
        let (api, origin) = start().await;
        let close = session(&XNYS, "2026-11-20").close_ms;
        // Alternating prices make the tick test decide: the first trade of
        // the window is unclassified, then upticks buy and downticks sell.
        // Oldest first, as the `sort=asc` endpoint answers.
        let trades: Vec<Value> = (1..=45)
            .rev()
            .map(|minute| {
                let price = if minute % 2 == 0 {
                    json!(101)
                } else {
                    json!(100)
                };
                tape_row(minute, close - minute * 60_000, price, 100, &["@"])
            })
            .collect();
        lock(&api.trades).insert("AAPL".into(), trades);
        let clock = Arc::new(ManualClock(AtomicU64::new(close + 120_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let aapl = "nasdaq:stock:AAPL".parse().unwrap();
        let coverage = alpaca
            .trade_history(&aapl, close - 60 * MINUTE, close, 5)
            .await
            .unwrap();
        // The window ends at the closing window's end and reads back 30
        // minutes; the pages are complete, so nothing truncates the coverage.
        let first = close + 60_000 - 30 * MINUTE;
        assert_eq!(coverage.from_ms, first);
        assert_eq!(coverage.to_ms, close + 60_000);
        assert_eq!(coverage.trades.len(), 29);
        let sides: Vec<AggressorSide> = coverage.trades.iter().map(|trade| trade.side).collect();
        assert_eq!(sides[0], AggressorSide::Unknown);
        assert_eq!(sides[1], AggressorSide::Buy);
        assert_eq!(sides[2], AggressorSide::Sell);
        assert!(coverage.trades.iter().all(|trade| !trade.aggregated));
    }

    /// A window starting before the open aligns on the UTC grid and reads
    /// no previous session's tape.
    #[tokio::test]
    async fn seconds_history_starts_on_the_utc_grid() {
        let (api, origin) = start().await;
        let day = session(&XNYS, "2026-11-20");
        let open = day.open_ms;
        let previous = session(&XNYS, "2026-11-19");
        // One trade of the previous session, at its last second.
        lock(&api.trades).insert(
            "AAPL".into(),
            vec![tape_row(
                90,
                previous.close_ms - 1_000,
                json!(50),
                100,
                &["@"],
            )],
        );
        let clock = Arc::new(ManualClock(AtomicU64::new(open + 60_000)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let fetched = alpaca
            .history_coverage(HistoryWindow {
                series: series("nasdaq:stock:AAPL", Timeframe::Second),
                from_ms: open - 10 * MINUTE,
                to_ms: open,
                limit: 8,
            })
            .await
            .unwrap();
        assert!(fetched.candles.is_empty());
        assert_eq!(fetched.covered, [(open - 10 * MINUTE, open)]);
        let starts: Vec<String> = lock(&api.requests)
            .iter()
            .filter(|(kind, _, _)| kind == "trades")
            .map(|(_, _, params)| params["start"].clone())
            .collect();
        assert_eq!(starts, [rfc3339(open - 10 * MINUTE).unwrap()]);
    }

    /// Seconds join the klines in the served timeframes.
    #[test]
    fn capabilities_include_the_seconds_intervals() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let alpaca = Alpaca::new(AlpacaEndpoints::default(), config(Feed::Iex), clock).unwrap();
        let caps = alpaca
            .capabilities(&"nasdaq:stock:AAPL".parse().unwrap())
            .unwrap();
        for timeframe in Timeframe::SECONDS {
            assert!(caps.timeframes.contains(&timeframe));
        }
        assert!(caps.timeframes.contains(&Timeframe::Minute));
        assert!(caps.timeframes.contains(&Timeframe::Month));
        assert!(
            alpaca
                .capabilities(&"binance:spot:AAPL".parse().unwrap())
                .is_err()
        );
    }

    /// Returns `count` XNYS sessions ending with `last`, oldest first.
    fn sessions_before(last: Session, count: usize) -> Vec<Session> {
        let mut out = vec![last];
        while out.len() < count {
            let previous = XNYS.previous_session(&out[0]).unwrap();
            out.insert(0, previous);
        }
        out
    }

    /// Gives AAPL a last minute, a post-close minute and a cross per day:
    /// day `i` closes at `100 + i` and its cross prints at `100.5 + i`; the
    /// post-close minute and a Form T trade are at `200 + i`.
    fn serve_sessions(api: &Api, days: &[Session]) {
        let (mut minutes, mut daily, mut trades) = (Vec::new(), Vec::new(), Vec::new());
        for (index, day) in days.iter().enumerate() {
            let i = index as u64;
            let midnight = XNYS.local_midnight(day.open_ms).unwrap();
            daily.push(json!({
                "t": rfc3339(midnight).unwrap(), "o": 100 + i, "h": 101 + i, "l": 99 + i,
                "c": Decimal::from(100 + i) + dec("0.5"), "v": 1100, "n": 2,
            }));
            for (start, price) in [(day.close_ms - MINUTE, 100 + i), (day.close_ms, 200 + i)] {
                minutes.push(json!({
                    "t": rfc3339(start).unwrap(), "o": price, "h": price, "l": price, "c": price,
                    "v": 100, "n": 1, "vw": price,
                }));
            }
            trades.push(json!({
                "c": ["@", "6"], "i": i, "p": Decimal::from(100 + i) + dec("0.5"), "s": 1_000,
                "t": rfc3339(day.close_ms + 3).unwrap(), "x": "Q", "z": "C",
            }));
            trades.push(json!({
                "c": ["@", "T"], "i": 10_000 + i, "p": 200 + i, "s": 10,
                "t": rfc3339(day.close_ms + 2_000).unwrap(), "x": "D", "z": "C",
            }));
        }
        // Decimal values serialize as strings; Alpaca sends numbers.
        let numeric = |rows: Vec<Value>| -> Vec<Value> {
            rows.into_iter()
                .map(|mut row| {
                    for key in ["c", "p"] {
                        if let Some(text) = row[key].as_str().map(str::to_owned) {
                            row[key] = serde_json::from_str(&text).unwrap();
                        }
                    }
                    row
                })
                .collect()
        };
        lock(&api.minutes).insert("AAPL".into(), minutes);
        lock(&api.days).insert("AAPL".into(), numeric(daily));
        lock(&api.trades).insert("AAPL".into(), numeric(trades));
    }

    /// 20 sessions per fetch, newest first, 60 per minute, each read once.
    #[tokio::test]
    async fn closing_requests_stay_within_the_budget() {
        assert_eq!(
            (CLOSING_REQUESTS_PER_FETCH, CLOSING_REQUESTS_PER_MINUTE),
            (20, 60)
        );
        let (api, origin) = start().await;
        let last = session(&XNYS, "2026-11-20");
        let days = sessions_before(last, 30);
        serve_sessions(&api, &days);
        let clock = Arc::new(ManualClock(AtomicU64::new(last.close_ms + 9 * HOUR)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let hourly = series("nasdaq:stock:AAPL", Timeframe::Hour);
        let span = (days[0].open_ms, last.close_ms);
        let first = fetch(&alpaca, &hourly, span.0, span.1).await;
        let mut asked: Vec<String> = api
            .closing_requests()
            .iter()
            .map(|params| params["start"].clone())
            .collect();
        asked.sort();
        let mut expected: Vec<String> = days[10..]
            .iter()
            .map(|day| rfc3339(day.close_ms).unwrap())
            .collect();
        expected.sort();
        assert_eq!(asked, expected);
        let finals: Vec<bool> = first.candles.iter().map(|bar| bar.is_final).collect();
        assert_eq!(finals, [vec![false; 10], vec![true; 20]].concat());
        for (index, bar) in first.candles[10..].iter().enumerate() {
            assert_eq!(bar.close, Decimal::from(110 + index as u64) + dec("0.5"));
        }
        let holes: Vec<Span> = days[..10]
            .iter()
            .map(|day| (day.close_ms - MINUTE, day.close_ms))
            .collect();
        assert_eq!(first.covered, subtract_spans([span], holes));
        let second = fetch(&alpaca, &hourly, span.0, span.1).await;
        assert_eq!(api.closing_requests().len(), 30);
        assert!(second.candles.iter().all(|bar| bar.is_final));
        assert_eq!(second.candles[0].close, dec("100.5"));
        assert_eq!(second.covered, [span]);
        fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Minute),
            span.0,
            span.1,
        )
        .await;
        assert_eq!(api.closing_requests().len(), 30);
        // Across fetches and symbols at most 60 windows a minute are read.
        let many = sessions_before(last, 70);
        serve_sessions(&api, &many);
        let fresh = adapter(&origin, Feed::Sip, &clock);
        let wide = (many[0].open_ms, last.close_ms);
        let mut capped = CandleCoverage::default();
        for _ in 0..4 {
            capped = fetch(&fresh, &hourly, wide.0, wide.1).await;
        }
        assert_eq!(api.closing_requests().len(), 30 + 60);
        let finals: Vec<bool> = capped.candles.iter().map(|bar| bar.is_final).collect();
        assert_eq!(finals, [vec![false; 10], vec![true; 60]].concat());
        clock.set(clock.now_ms() + 60_000);
        let healed = fetch(&fresh, &hourly, wide.0, wide.1).await;
        assert_eq!(api.closing_requests().len(), 30 + 70);
        assert!(healed.candles.iter().all(|bar| bar.is_final));
    }

    /// Market batches report pending last minutes as gaps until a fetch
    /// reads their prints, and never re-read a known closing window.
    #[tokio::test]
    async fn market_repairs_pending_sessions_once() {
        let (api, origin) = start().await;
        let last = session(&XNYS, "2026-11-20");
        let days = sessions_before(last, 30);
        serve_sessions(&api, &days);
        let clock = Arc::new(ManualClock(AtomicU64::new(last.close_ms + 9 * HOUR)));
        let market = Market::new(Arc::new(adapter(&origin, Feed::Sip, &clock)), clock.clone());
        let query = || HistoryQuery {
            from_ms: Some(days[0].open_ms),
            to_ms: Some(last.close_ms),
            limit: None,
        };
        let hourly = series("nasdaq:stock:AAPL", Timeframe::Hour);
        let batch = market.history(hourly.clone(), query()).await.unwrap();
        assert!(!batch.complete);
        assert_eq!(batch.gaps.len(), 10);
        assert_eq!(batch.price_adjustment, PriceAdjustment::Split);
        let batch = market.history(hourly.clone(), query()).await.unwrap();
        assert!(batch.complete, "{:?}", batch.gaps);
        assert_eq!(batch.candles.len(), 30);
        assert_eq!(batch.candles[29].close, Decimal::from(129) + dec("0.5"));
        for _ in 0..3 {
            assert!(
                market
                    .history(hourly.clone(), query())
                    .await
                    .unwrap()
                    .complete
            );
        }
        assert_eq!(api.closing_requests().len(), 30);
    }

    /// Requests beyond the budget are refused until a minute has passed.
    #[test]
    fn request_budget_is_a_rolling_minute() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let budget = RequestBudget::new(clock.clone(), 2);
        assert!(budget.take() && budget.take() && !budget.take());
        clock.set(59_999);
        assert!(!budget.take());
        clock.set(60_000);
        assert!(budget.take() && budget.take() && !budget.take());
    }

    /// Builds a final AAPL bar at `start` of `timeframe` lasting `length`.
    fn plain_bar(start: u64, length: u64, timeframe: Timeframe) -> Candle {
        Candle {
            instrument_id: "nasdaq:stock:AAPL".parse().unwrap(),
            timeframe,
            start_ms: start,
            end_ms: start + length,
            open: Decimal::ONE,
            high: Decimal::ONE,
            low: Decimal::ONE,
            close: Decimal::ONE,
            base_volume: Decimal::ONE,
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: REST,
            feed_state: FeedState::Live,
            received_at_ms: 0,
            event_ts_ms: None,
        }
    }

    /// Only final bars overlapping a pending slot become non-final.
    #[test]
    fn unsettled_reopens_bars_over_pending_slots() {
        let open = session(&XNYS, "2026-11-20").open_ms;
        let bars = vec![
            plain_bar(open, HOUR, Timeframe::Hour),
            plain_bar(open + HOUR, HOUR, Timeframe::Hour),
        ];
        let out = unsettled(bars.clone(), &[(open + 2 * HOUR - MINUTE, open + 2 * HOUR)]);
        assert_eq!(
            out.iter().map(|bar| bar.is_final).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(unsettled(bars.clone(), &[]), bars);
    }

    /// Applies the strictest sale-condition rule, with tape-specific `B`.
    #[test]
    fn combines_sale_condition_rules() {
        let codes = |list: &[&str]| {
            list.iter()
                .map(|code| (*code).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(update_rule(&codes(&["@", "6"]), Some("C")), ALL);
        assert_eq!(update_rule(&codes(&["@", "6", "I"]), Some("C")), VOLUME);
        assert_eq!(update_rule(&codes(&["M"]), None), NONE);
        assert_eq!(update_rule(&codes(&["B"]), Some("A")), VOLUME);
        assert_eq!(update_rule(&codes(&["B"]), Some("C")), ALL);
        assert_eq!(update_rule(&codes(&["?"]), None), ALL);
    }

    /// Serves raw daily bars at twice the split-adjusted price (a 2:1 split
    /// after both sessions) for AAPL, plus a closing print per session.
    async fn split_api(days: &[Session]) -> (Arc<Api>, String) {
        let (api, origin) = start().await;
        let mut daily = Vec::new();
        for day in days {
            let midnight = XNYS.local_midnight(day.open_ms).unwrap();
            daily.push(json!({"t": rfc3339(midnight).unwrap(), "o": 100, "h": 100, "l": 100, "c": 100, "v": 10, "n": 1}));
        }
        lock(&api.days).insert("AAPL".into(), daily);
        lock(&api.minutes).insert(
            "AAPL".into(),
            days.iter()
                .map(|day| json!({"t": rfc3339(day.close_ms - MINUTE).unwrap(), "o": 100, "h": 100, "l": 100, "c": 100, "v": 100, "n": 1}))
                .collect(),
        );
        lock(&api.trades).insert(
            "AAPL".into(),
            days.iter()
                .map(|day| json!({"c": ["6"], "i": 1, "p": 202, "s": 50, "t": rfc3339(day.close_ms + 5).unwrap(), "x": "Q", "z": "C"}))
                .collect(),
        );
        (api, origin)
    }

    /// Doubles raw daily closes in the mock for `adjustment=raw` requests.
    async fn raw_doubling_api(days: &[Session]) -> (Arc<Api>, String) {
        let (api, _) = split_api(days).await;
        /// Serves raw bars at twice the split price, delegating otherwise.
        async fn split_serve(
            state: State<Arc<Api>>,
            path: Path<(String, String)>,
            Query(params): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            let raw = params.get("adjustment").map(String::as_str) == Some("raw");
            let Json(mut body) = serve(state, path, Query(params)).await;
            if raw && let Some(bars) = body["bars"].as_array_mut() {
                for bar in bars {
                    for key in ["o", "h", "l", "c"] {
                        bar[key] = json!(bar[key].as_u64().unwrap() * 2);
                    }
                }
            }
            Json(body)
        }
        let app = Router::new()
            .route("/v2/stocks/{symbol}/{kind}", get(split_serve))
            .with_state(api.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, origin)
    }

    /// Rebases past closing prints to the split basis, keeps today's native
    /// and reads factors from paired raw and split daily bars.
    #[tokio::test]
    async fn closing_prints_follow_the_split_basis() {
        let last = session(&XNYS, "2026-11-20");
        let days = sessions_before(last, 2);
        let (api, origin) = raw_doubling_api(&days).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(last.close_ms + HOUR)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let factors = alpaca
            .price_basis(
                &"nasdaq:stock:AAPL".parse().unwrap(),
                days[0].open_ms,
                last.close_ms,
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            factors,
            Factors::from([(days[0].open_ms, dec("0.5")), (last.open_ms, dec("0.5"))])
        );
        let minutes = fetch(
            &alpaca,
            &series("nasdaq:stock:AAPL", Timeframe::Minute),
            days[0].open_ms,
            last.close_ms,
        )
        .await
        .candles;
        assert_eq!(minutes.len(), 2);
        // Yesterday's raw print at 202 for 50 shares is 101 for 100 shares.
        assert_eq!(minutes[0].close, Decimal::from(101));
        assert_eq!(minutes[0].base_volume, Decimal::from(200));
        // Today's exchange date keeps the native tape.
        assert_eq!(minutes[1].close, Decimal::from(202));
        assert_eq!(minutes[1].base_volume, Decimal::from(150));
        let raw = lock(&api.requests)
            .iter()
            .filter(|(_, _, params)| params.get("adjustment").map(String::as_str) == Some("raw"))
            .count();
        assert!(raw >= 1);
    }

    /// Fails with a data error instead of mixing a raw print into split
    /// history when the daily evidence is missing.
    #[tokio::test]
    async fn missing_daily_evidence_is_a_data_error() {
        let last = session(&XNYS, "2026-11-20");
        let days = sessions_before(last, 2);
        let (api, origin) = split_api(&days).await;
        lock(&api.days).clear();
        let clock = Arc::new(ManualClock(AtomicU64::new(last.close_ms + HOUR)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let result = alpaca
            .inner
            .fetch(
                &series("nasdaq:stock:AAPL", Timeframe::Minute),
                days[0].open_ms,
                last.close_ms,
                None,
            )
            .await;
        assert!(
            matches!(result, Err(MarketError::DataError(_))),
            "{result:?}"
        );
    }

    /// Rebases restarted raw constituents with the inverse factor on shares.
    #[tokio::test]
    async fn adjusts_archived_constituents() {
        let last = session(&XNYS, "2026-11-20");
        let days = sessions_before(last, 2);
        let (_, origin) = raw_doubling_api(&days).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(last.close_ms + HOUR)));
        let alpaca = adapter(&origin, Feed::Sip, &clock);
        let mut past = plain_bar(days[0].open_ms, MINUTE, Timeframe::Minute);
        past.close = Decimal::from(10);
        past.base_volume = Decimal::from(30);
        let mut today = past.clone();
        today.start_ms = last.open_ms;
        today.end_ms = last.open_ms + MINUTE;
        let adjusted = alpaca.adjust_historical(vec![past, today]).await.unwrap();
        assert_eq!(
            (adjusted[0].close, adjusted[0].base_volume),
            (Decimal::from(5), Decimal::from(60))
        );
        assert_eq!(adjusted[0].source.to_string(), "alpaca.rest.adjusted");
        assert_eq!(
            (adjusted[1].close, adjusted[1].base_volume),
            (Decimal::from(10), Decimal::from(30))
        );
    }

    /// Without keys the venue is routed but reports itself unavailable.
    #[tokio::test]
    async fn missing_keys_report_not_configured() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let alpaca =
            Alpaca::new(AlpacaEndpoints::default(), AlpacaConfig::default(), clock).unwrap();
        let aapl = series("nasdaq:stock:AAPL", Timeframe::Minute);
        assert!(alpaca.capabilities(&aapl.instrument).is_ok());
        assert_eq!(alpaca.history_provenance(&aapl).0, FeedState::Unavailable);
        let window = HistoryWindow {
            series: aapl.clone(),
            from_ms: 0,
            to_ms: 60_000,
            limit: 1,
        };
        assert!(matches!(
            alpaca.history(window).await,
            Err(MarketError::NotConfigured(MISSING_KEYS))
        ));
        assert!(matches!(
            alpaca.connect(aapl).await,
            Err(MarketError::NotConfigured(_))
        ));
    }

    /// Maps rejected keys to a configuration error.
    #[tokio::test]
    async fn rejected_keys_report_not_configured() {
        let app = Router::new().route(
            "/v2/stocks/{symbol}/{kind}",
            get(|| async { (axum::http::StatusCode::FORBIDDEN, "forbidden") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let close = session(&XNYS, "2026-11-20").close_ms;
        let clock = Arc::new(ManualClock(AtomicU64::new(close)));
        let alpaca = adapter(&origin, Feed::Iex, &clock);
        let result = alpaca
            .inner
            .fetch(
                &series("nasdaq:stock:AAPL", Timeframe::Minute),
                close - MINUTE,
                close,
                None,
            )
            .await;
        assert!(matches!(
            result,
            Err(MarketError::NotConfigured(REJECTED_KEYS))
        ));
    }

    /// Reads keys, files and the feed, and validates symbols.
    #[test]
    fn parses_config_and_symbols() {
        let lookup = |key: &str| match key {
            "JOSEPH_ALPACA_KEY_ID" => Some("kid".to_owned()),
            "JOSEPH_ALPACA_SECRET_KEY_FILE" => Some("/run/secret".to_owned()),
            "JOSEPH_ALPACA_FEED" => Some(" Delayed_SIP ".to_owned()),
            "JOSEPH_ALPACA_SECONDS_HISTORY_MS" => Some(" 600000 ".to_owned()),
            _ => None,
        };
        let config = AlpacaConfig::from_lookup(lookup).unwrap();
        assert!(config.configured());
        assert_eq!(config.feed, Feed::DelayedSip);
        assert_eq!(config.seconds_history_ms, 600_000);
        assert_eq!(
            (config.feed.rest(), config.feed.delay_ms()),
            ("sip", DELAY_MS)
        );
        assert!(!format!("{config:?}").contains("kid"));
        let plain = AlpacaConfig::from_lookup(|_| None).unwrap();
        assert_eq!(plain.feed, Feed::Iex);
        assert_eq!(
            plain.seconds_history_ms,
            crate::alpaca_trades::SECONDS_HISTORY_MS
        );
        assert!(matches!(
            AlpacaConfig::from_lookup(|key| (key == "JOSEPH_ALPACA_FEED").then(|| "otc".to_owned())),
            Err(MarketError::InvalidRequest(_))
        ));
        for bad in ["", "abc", "-1"] {
            assert!(matches!(
                AlpacaConfig::from_lookup(
                    |key| (key == "JOSEPH_ALPACA_SECONDS_HISTORY_MS").then(|| bad.to_owned())
                ),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        for valid in ["nasdaq:stock:AAPL", "nyse:stock:BRK.B", "cboe:etf:GOVT"] {
            assert!(symbol(&valid.parse().unwrap()).is_ok(), "{valid}");
        }
        for invalid in [
            "nasdaq:stock:aapl",
            "nasdaq:stock:TOOLONG",
            "nyse:stock:ABR.PD",
            "binance:spot:AAPL",
            "nasdaq:rate:AAPL",
        ] {
            assert!(symbol(&invalid.parse().unwrap()).is_err(), "{invalid}");
        }
    }

    /// Formats and parses Alpaca timestamps, truncating nanoseconds.
    #[test]
    fn formats_and_parses_timestamps() {
        assert_eq!(
            parse_ms("2026-11-20T21:00:00.004211584Z").unwrap() % 1_000,
            4
        );
        assert_eq!(
            rfc3339(parse_ms("2026-11-20T21:00:59.999Z").unwrap()).unwrap(),
            "2026-11-20T21:00:59.999Z"
        );
        assert_eq!(
            ny_date(parse_ms("2026-11-21T04:59:00Z").unwrap()).unwrap(),
            "2026-11-20"
        );
        assert_eq!(
            merge_spans([closing_slot(session(&XNYS, "2025-11-28").close_ms)]).len(),
            1
        );
    }
}
