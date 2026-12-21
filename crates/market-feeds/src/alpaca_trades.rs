// SPDX-License-Identifier: MIT
//! Alpaca US seconds bars: the [`TradePort`] and the native seconds history
//! and stream, ported from the Python service's Alpaca adapter (`_tape`,
//! `_seconds_history`, `fetch_trades`, `_seconds_stream`) and tape module
//! (`QuoteBook`, `classify`, `parse_trade`, `to_market_trade`).
//!
//! The consolidated tape publishes no aggressor side, so every trade is
//! classified Lee-Ready against the prevailing NBBO read from the quotes
//! endpoint (quotes from 10 s before the trades window give the first trades
//! a prevailing quote). Only price-updating trades feed the tick test; odd
//! lots and average price trades are classified but do not move the reference
//! price. The classified trades fold into session seconds bars with the
//! sale-condition rules of [`crate::us_trade_bars`]: condition-based
//! O/C/H/L/volume participation, no bar spanning a session boundary, no bar
//! for a quiet interval, the condition-`6` closing print joining the
//! session's last bar, and buy volume reported only when every
//! volume-updating trade of the bar was classified.
//!
//! History is on demand: at most the configured seconds window
//! ([`SECONDS_HISTORY_MS`] by default, `JOSEPH_ALPACA_SECONDS_HISTORY_MS`
//! overrides it) ending at the clock trailing the feed delay and the trade
//! publish lag, extended over a session close's closing window so the last
//! bar gets its print. The live stream subscribes to the symbol's trades
//! and quotes channels over the authenticated Alpaca
//! WebSocket; a reconnect starts a new coverage segment, quiet bars finalize
//! after the delivery grace, and the stream gives up after
//! [`MAX_FAILURES`] consecutive unhealthy connections.
//!
//! [`TradePort`] carries the classified trades (their side is the Lee-Ready
//! estimate, declared by [`TradeSupport::buy_volume_method`]); sale
//! conditions do not survive the [`Trade`] contract, so the faithful bar
//! builder is the native path: [`Alpaca::fetch_trades`] publishes the raw
//! trades with an unknown aggressor, and seconds series route through
//! [`Alpaca`]'s history and stream to the rules above.
//! [Alpaca market data](https://docs.alpaca.markets/docs/about-market-data-api)

use crate::{
    alpaca::{
        self, Alpaca, Inner, MISSING_KEYS, PAGE_LIMIT, REJECTED_KEYS, TRADE_PUBLISH_LAG_MS,
        parse_ms, rfc3339, symbol,
    },
    classification::{self, LeeReadyClassifier},
    normalize::number_decimal,
    us_trade_bars::{self, TapeTrade},
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    BuyVolumeMethod, Candle, FeedState, Instrument, Provider, Source, Transport,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Clock, MarketError, Series,
    calendar::{XNYS, for_instrument},
    coverage::candle_coverage,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade, TradeCoverage},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

/// Default longest window of seconds bars built on demand, as Python's
/// `seconds_history_ms` default; `JOSEPH_ALPACA_SECONDS_HISTORY_MS`
/// overrides it through [`crate::alpaca::AlpacaConfig::seconds_history_ms`].
pub const SECONDS_HISTORY_MS: u64 = 30 * 60_000;
/// Milliseconds of quotes read before a trades window, so the first trades
/// have a prevailing quote, as Python's `_tape`.
const QUOTE_SEED_MS: u64 = 10_000;
/// Milliseconds of delivery grace before a quiet bar finalizes, as Python's
/// `_seconds_stream`.
const GRACE_MS: u64 = 1_500;
/// Idle period between live finalize passes, as Python's 1 s ticks.
const TICK: Duration = Duration::from_secs(1);
/// Longest silence tolerated on the trade stream. Alpaca's server pings keep
/// the link alive, so this only backs off dead connections.
const STREAM_IDLE: Duration = Duration::from_secs(90);
/// A connection up this long was healthy even without trades (a quiet
/// market), as Python's `ws.HEALTHY_CONNECTION_MS`.
const HEALTHY_CONNECTION_MS: u64 = 30_000;
/// Consecutive failed connections before the stream reports the venue down.
const MAX_FAILURES: u32 = 5;
/// Largest stream message accepted, as the shared `ws` bound.
const MAX_STREAM_BYTES: usize = 64 * 1024;
/// Buckets kept behind the newest one on the live stream, as Python's
/// default.
const STREAM_RETENTION_BARS: u64 = 600;
/// Provenance label of REST-built seconds bars.
const REST_SOURCE: Source = Source::provider(Provider::Alpaca, Transport::TradesRest);
/// Provenance label of stream-built seconds bars.
const STREAM_SOURCE: Source = Source::provider(Provider::Alpaca, Transport::Trades);

/// Recent NBBO quotes of one symbol for Lee-Ready classification, as Python's
/// `tape.QuoteBook`.
#[derive(Debug)]
pub(crate) struct QuoteBook {
    /// Quotes kept; the oldest are dropped beyond it.
    capacity: usize,
    /// Quote times, ascending.
    times: Vec<u64>,
    /// ``(bid, ask)`` per time; None sides are absent quotes.
    quotes: Vec<(Option<Decimal>, Option<Decimal>)>,
}

impl Default for QuoteBook {
    /// Returns a book of the Python default capacity.
    fn default() -> Self {
        Self::new(4_096)
    }
}

impl QuoteBook {
    /// Returns an empty book keeping `capacity` quotes.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            times: Vec::new(),
            quotes: Vec::new(),
        }
    }

    /// Records a quote stamped at `ts_ms`; absent sides are None.
    ///
    /// # Args
    ///
    /// - `ts_ms`: quote time, epoch milliseconds.
    /// - `bid`: best bid, None when absent.
    /// - `ask`: best ask, None when absent.
    pub(crate) fn add(&mut self, ts_ms: u64, bid: Option<Decimal>, ask: Option<Decimal>) {
        // Quotes can arrive out of order: insert by time from the end.
        let mut index = self.times.len();
        while index > 0 && self.times[index - 1] > ts_ms {
            index -= 1;
        }
        self.times.insert(index, ts_ms);
        self.quotes.insert(index, (bid, ask));
        if self.times.len() > self.capacity {
            self.times.remove(0);
            self.quotes.remove(0);
        }
    }

    /// Returns the newest quote stamped strictly before `ts_ms`.
    ///
    /// # Args
    ///
    /// - `ts_ms`: trade time, epoch milliseconds.
    ///
    /// # Returns
    ///
    /// `(bid, ask)`, `(None, None)` without one.
    pub(crate) fn prevailing(&self, ts_ms: u64) -> (Option<Decimal>, Option<Decimal>) {
        let mut lo = 0;
        let mut hi = self.times.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.times[mid] < ts_ms {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            (None, None)
        } else {
            self.quotes[lo - 1]
        }
    }
}

/// One Alpaca quote object `{bp, ap, t}`: a REST row or a `q` stream message.
#[derive(Deserialize)]
struct QuoteRow {
    /// Best bid, 0 or null when absent.
    bp: Option<serde_json::Number>,
    /// Best ask, 0 or null when absent.
    ap: Option<serde_json::Number>,
    /// RFC 3339 quote time.
    t: String,
}

impl QuoteRow {
    /// Returns `(ts_ms, bid, ask)`; 0 and absent sides become None, as
    /// Python's `base.opt_dec(row.get("bp")) or None`.
    ///
    /// # Returns
    ///
    /// The quote time and sides, or Unavailable for a malformed stamp.
    fn parts(&self) -> Result<(u64, Option<Decimal>, Option<Decimal>), MarketError> {
        let side = |raw: &Option<serde_json::Number>| -> Result<Option<Decimal>, MarketError> {
            match raw {
                None => Ok(None),
                Some(number) => {
                    let value = number_decimal(number)?;
                    Ok((!value.is_zero()).then_some(value))
                }
            }
        };
        Ok((parse_ms(&self.t)?, side(&self.bp)?, side(&self.ap)?))
    }
}

/// Converts an Alpaca trade row (REST `{c,i,p,s,t,x,z,u}` or a `t` stream
/// message) to a tape trade with the given side, as Python's
/// `tape.parse_trade`: the id is the exchange code and trade id.
///
/// # Args
///
/// - `row`: the trade row.
/// - `side`: classified side.
///
/// # Returns
///
/// The tape trade, or Unavailable for a malformed price, size or stamp.
pub(crate) fn parse_trade(
    row: &alpaca::TradeRow,
    side: AggressorSide,
) -> Result<TapeTrade, MarketError> {
    Ok(TapeTrade {
        trade_id: format!("{}:{}", row.x.as_deref().unwrap_or(""), row.i),
        ts_ms: parse_ms(&row.t)?,
        price: number_decimal(&row.p)?,
        size: number_decimal(&row.s)?,
        conditions: row.c.clone().unwrap_or_default(),
        tape: row.z.clone(),
        side,
    })
}

/// Converts a tape trade to a public trade, as Python's
/// `tape.to_market_trade`: the tape publishes no aggressor side, so the
/// public trade carries Unknown even when the classification decided one.
///
/// # Args
///
/// - `trade`: tape trade.
/// - `now_ms`: receipt time, epoch milliseconds.
///
/// # Returns
///
/// The public trade.
pub(crate) fn to_market_trade(trade: &TapeTrade, now_ms: u64) -> Trade {
    Trade {
        trade_id: trade.trade_id.clone(),
        ts_ms: trade.ts_ms,
        received_at_ms: now_ms,
        price: trade.price,
        quantity: trade.size,
        quote_quantity: None,
        side: AggressorSide::Unknown,
        aggregated: false,
    }
}

/// Converts a classified tape trade to a venue record carrying the Lee-Ready
/// estimate as its side, for [`TradePort`] consumers.
///
/// # Args
///
/// - `trade`: classified tape trade.
/// - `now_ms`: receipt time, epoch milliseconds.
///
/// # Returns
///
/// The trade with the classified side.
pub(crate) fn classified_trade(trade: &TapeTrade, now_ms: u64) -> Trade {
    Trade {
        trade_id: trade.trade_id.clone(),
        ts_ms: trade.ts_ms,
        received_at_ms: now_ms,
        price: trade.price,
        quantity: trade.size,
        quote_quantity: None,
        side: trade.side,
        aggregated: false,
    }
}

/// Classifies trades with Lee-Ready against the prevailing quote, as Python's
/// `tape.classify`. Only price-updating trades feed the tick test (odd lots
/// and average price trades are classified but do not move the reference
/// price).
///
/// # Args
///
/// - `rows`: Alpaca trades in time order.
/// - `quotes`: recent quotes.
/// - `classifier`: per-symbol classifier.
///
/// # Returns
///
/// The classified tape trades, or Unavailable for a malformed row.
pub(crate) fn classify(
    rows: &[alpaca::TradeRow],
    quotes: &QuoteBook,
    classifier: &mut LeeReadyClassifier,
) -> Result<Vec<TapeTrade>, MarketError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let price = number_decimal(&row.p)?;
        let ts_ms = parse_ms(&row.t)?;
        let (bid, ask) = quotes.prevailing(ts_ms);
        let conditions = row.c.clone().unwrap_or_default();
        let rule = us_trade_bars::update_rule(&conditions, row.z.as_deref());
        let side = if rule.high_low {
            classifier.classify(price, bid, ask)
        } else {
            classification::lee_ready(price, bid, ask, classifier.ticks.reference(price))
        };
        out.push(parse_trade(row, side)?);
    }
    Ok(out)
}

/// One Alpaca stream message that matters to the trade path.
pub(crate) enum FrameItem {
    /// A quote of the symbol: `(ts_ms, bid, ask)`.
    Quote(u64, Option<Decimal>, Option<Decimal>),
    /// A trade of the symbol.
    Trade(alpaca::TradeRow),
    /// A terminal stream error: failed auth, connection limit exceeded or
    /// insufficient subscription.
    Error(MarketError),
}

/// Parses one stream `frame` of `symbol`. Alpaca sends an array of messages;
/// control messages, other symbols and corrections/cancels carry no trade,
/// and a frame that does not parse is an error (its trades are lost).
///
/// # Args
///
/// - `frame`: the received text frame.
/// - `symbol`: the subscribed symbol.
///
/// # Returns
///
/// The frame's items, or Unavailable when the frame does not parse.
pub(crate) fn parse_frame(frame: &str, symbol: &str) -> Result<Vec<FrameItem>, MarketError> {
    let value: Value = serde_json::from_str(frame).map_err(|_| MarketError::Unavailable)?;
    let Some(list) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for message in list {
        if message.get("T").and_then(Value::as_str) == Some("error") {
            // 402 auth failed, 406 connection limit exceeded and 409
            // insufficient subscription cannot heal by retrying.
            let code = message.get("code").and_then(Value::as_u64).unwrap_or(0);
            if code == 402 {
                out.push(FrameItem::Error(MarketError::NotConfigured(REJECTED_KEYS)));
            } else if matches!(code, 406 | 409) {
                out.push(FrameItem::Error(MarketError::InvalidRequest(
                    "alpaca stream subscription does not permit the feed",
                )));
            }
            continue;
        }
        if message.get("S").and_then(Value::as_str) != Some(symbol) {
            continue;
        }
        match message.get("T").and_then(Value::as_str).unwrap_or("") {
            "q" => {
                let row: QuoteRow = serde_json::from_value(message.clone())
                    .map_err(|_| MarketError::Unavailable)?;
                let (ts_ms, bid, ask) = row.parts()?;
                out.push(FrameItem::Quote(ts_ms, bid, ask));
            }
            "t" => {
                let row: alpaca::TradeRow = serde_json::from_value(message.clone())
                    .map_err(|_| MarketError::Unavailable)?;
                out.push(FrameItem::Trade(row));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Opens the authenticated Alpaca market-data stream of `symbol`, subscribed
/// to its trades and quotes channels. Python waits for the
/// ``authenticated`` confirmation frame before subscribing; the shared `ws`
/// channel sends the subscription right after the handshake, so the auth and
/// subscribe messages pipeline (Alpaca processes them in order).
///
/// # Args
///
/// - `inner`: shared Alpaca state.
/// - `symbol`: the subscribed symbol.
///
/// # Returns
///
/// The connection's text frames, or NotConfigured without keys.
async fn open_stream(inner: &Inner, symbol: &str) -> Result<ws::TextFrames, MarketError> {
    if !inner.config.configured() {
        return Err(MarketError::NotConfigured(MISSING_KEYS));
    }
    let (Some(key_id), Some(secret)) = (&inner.config.key_id, &inner.config.secret_key) else {
        return Err(MarketError::NotConfigured(MISSING_KEYS));
    };
    let auth = json!({
        "action": "auth",
        "key": key_id.read(MISSING_KEYS).await?,
        "secret": secret.read(MISSING_KEYS).await?,
    });
    let subscribe = json!({
        "action": "subscribe",
        "quotes": [symbol],
        "trades": [symbol],
    });
    let url = format!(
        "wss://stream.data.alpaca.markets/v2/{}",
        inner.config.feed.stream()
    );
    ws::open_text(
        ws::Channel {
            url,
            subscribe: Some(auth.to_string()),
            keepalive: None,
            idle: STREAM_IDLE,
        },
        MAX_STREAM_BYTES,
        vec![subscribe.to_string()],
    )
    .await
}

/// One event of the live seconds stream.
enum StreamEvent {
    /// A frame received from the venue.
    Frame(String),
    /// An idle second; Python's ticks finalize quiet bars.
    Tick,
    /// The connection ended with its error.
    End(MarketError),
}

/// Sleeps the reconnect backoff of `failures` attempts: 0.5 s doubling to
/// 30 s, jittered from the clock like the trade-stream decorator.
///
/// # Args
///
/// - `clock`: receipt clock, for the jitter.
/// - `failures`: consecutive failed connections.
async fn backoff(clock: &dyn Clock, failures: u32) {
    let nominal = (500u64 << (failures.saturating_sub(1)).min(6)).min(30_000);
    let jitter = 500 + clock.now_ms() % 500;
    tokio::time::sleep(Duration::from_millis(nominal * jitter / 1_000)).await;
}

/// Rebases stream `candles` to the split-adjusted basis, as Python's
/// `_seconds_stream` does with `adjusted_prices`.
///
/// # Args
///
/// - `inner`: shared Alpaca state.
/// - `candles`: bars of one instrument.
/// - `instrument`: their instrument.
///
/// # Returns
///
/// The split-normalized bars, or DataError when evidence is missing.
async fn adjust(
    inner: &Inner,
    candles: Vec<Candle>,
    instrument: &Instrument,
) -> Result<Vec<Candle>, MarketError> {
    inner
        .normalizer
        .adjust(
            candles,
            &XNYS,
            |start, end| inner.daily_price_factors(instrument, start, end),
            true,
        )
        .await
}

impl Inner {
    /// Reads `path` paging `next_page_token` up to `max_pages` pages and
    /// decoding each `key` array, as Python's `rest.AlpacaSource.pages`.
    ///
    /// # Args
    ///
    /// - `path`: request path under the data origin.
    /// - `query`: query parameters without a page token.
    /// - `key`: result array name (`trades` or `quotes`).
    /// - `max_pages`: page cap.
    ///
    /// # Returns
    ///
    /// The rows oldest first and whether the last page was reached.
    pub(crate) async fn paged<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        key: &str,
        max_pages: usize,
    ) -> Result<(Vec<T>, bool), MarketError> {
        let mut rows = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..max_pages {
            let mut params = query.to_vec();
            if let Some(token) = token.take() {
                params.push(("page_token", token));
            }
            let page: Value = self.get(path, &params).await?;
            if let Some(list) = page.get(key).and_then(Value::as_array) {
                for value in list {
                    rows.push(
                        serde_json::from_value(value.clone())
                            .map_err(|_| MarketError::Unavailable)?,
                    );
                }
            }
            match page
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
            {
                Some(next) => token = Some(next.to_owned()),
                None => return Ok((rows, true)),
            }
        }
        Ok((rows, false))
    }

    /// Fetches and classifies the trades of `[start_ms, end_ms)` against the
    /// prevailing quotes, as Python's adapter `_tape`.
    ///
    /// # Args
    ///
    /// - `instrument`: instrument.
    /// - `start_ms`: inclusive start, epoch milliseconds.
    /// - `end_ms`: exclusive end, epoch milliseconds.
    /// - `max_pages`: page cap of each endpoint, capped at
    ///   [`crate::alpaca::MAX_PAGES`].
    ///
    /// # Returns
    ///
    /// The classified trades below `covered` and `covered`, the end up to
    /// which both trades and quotes are complete (the page caps truncate it).
    pub(crate) async fn tape(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_pages: usize,
    ) -> Result<(Vec<TapeTrade>, u64), MarketError> {
        let symbol = symbol(instrument)?;
        let pages = max_pages.min(crate::alpaca::MAX_PAGES);
        let common = [
            ("feed", self.config.feed.rest().to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("sort", "asc".to_owned()),
        ];
        let mut trade_query = common.to_vec();
        trade_query.push(("start", rfc3339(start_ms)?));
        trade_query.push(("end", rfc3339(end_ms.saturating_sub(1))?));
        let (rows, _) = self
            .paged::<alpaca::TradeRow>(
                &format!("/v2/stocks/{symbol}/trades"),
                &trade_query,
                "trades",
                pages,
            )
            .await?;
        // Quotes from 10 s earlier give the first trades a prevailing quote.
        let mut quote_query = common.to_vec();
        quote_query.push(("start", rfc3339(start_ms.saturating_sub(QUOTE_SEED_MS))?));
        quote_query.push(("end", rfc3339(end_ms.saturating_sub(1))?));
        let (quotes, _) = self
            .paged::<QuoteRow>(
                &format!("/v2/stocks/{symbol}/quotes"),
                &quote_query,
                "quotes",
                pages,
            )
            .await?;
        // Python caps the covered end when the page count hit the cap: the
        // oldest data is kept and the range may continue past the last row.
        let cap = pages * usize::try_from(PAGE_LIMIT).unwrap_or(usize::MAX);
        let mut covered = end_ms;
        if rows.len() >= cap && !rows.is_empty() {
            covered = covered.min(parse_ms(&rows[rows.len() - 1].t)?);
        }
        if quotes.len() >= cap && !quotes.is_empty() {
            covered = covered.min(parse_ms(&quotes[quotes.len() - 1].t)?);
        }
        let mut book = QuoteBook::new(quotes.len() + 1);
        for quote in &quotes {
            let (ts_ms, bid, ask) = quote.parts()?;
            book.add(ts_ms, bid, ask);
        }
        // `u` marks a trade update (a canceled or corrected print).
        let valid: Vec<alpaca::TradeRow> = rows.into_iter().filter(|row| row.u.is_none()).collect();
        let classified = classify(&valid, &book, &mut LeeReadyClassifier::default())?;
        Ok((
            classified
                .into_iter()
                .filter(|trade| trade.ts_ms < covered)
                .collect(),
            covered,
        ))
    }

    /// Builds the seconds bars of `series` in `[start_ms, end_ms)` from the
    /// REST tape, as Python's adapter `_seconds_history`: at most
    /// [`SECONDS_HISTORY_MS`] of on-demand window, a range ending at a
    /// session close also reads the closing window, and the bars settle at
    /// the span their trades prove complete.
    ///
    /// # Args
    ///
    /// - `series`: seconds series of one instrument.
    /// - `start_ms`: inclusive start, epoch milliseconds.
    /// - `end_ms`: exclusive end, epoch milliseconds.
    /// - `limit`: optional maximum bars (newest kept).
    ///
    /// # Returns
    ///
    /// Ascending bars within the window and the span their trades settle
    /// completely, or InvalidRequest for a non-seconds timeframe.
    pub(crate) async fn seconds_history(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<CandleCoverage, MarketError> {
        let timeframe = series.timeframe;
        let now = self.clock.now_ms();
        let delay = self.config.feed.delay_ms();
        let calendar = for_instrument(&series.instrument);
        let stop = us_trade_bars::closing_window_end(calendar, end_ms)
            .min(now.saturating_sub(delay + TRADE_PUBLISH_LAG_MS));
        let window_start = stop.saturating_sub(self.config.seconds_history_ms);
        // Python aligns the window on the UTC grid, as `timeframe.floor`
        // does; the session calendar only places the trades.
        let first = timeframe
            .floor(start_ms)
            .unwrap_or(start_ms)
            .max(timeframe.floor(window_start).unwrap_or(window_start));
        if stop <= first {
            return Ok(CandleCoverage {
                complete: true,
                ..CandleCoverage::default()
            });
        }
        let (trades, covered) = self
            .tape(&series.instrument, first, stop, crate::alpaca::MAX_PAGES)
            .await?;
        let mut bars = us_trade_bars::bars_from_trades(
            &trades,
            &series.instrument,
            timeframe,
            first,
            covered,
            REST_SOURCE,
            now,
        )?;
        if !bars.is_empty() {
            let instrument = series.instrument.clone();
            bars = self
                .normalizer
                .adjust(
                    bars,
                    &XNYS,
                    |start, end| self.daily_price_factors(&instrument, start, end),
                    true,
                )
                .await?;
        }
        let settled = us_trade_bars::settled_until(calendar, timeframe, covered);
        Ok(candle_coverage(
            bars,
            start_ms,
            end_ms,
            limit,
            [(first, settled)],
            covered >= stop,
        ))
    }
}

impl Alpaca {
    /// Fetches the public trades of `instrument` in `[start_ms, end_ms)`, as
    /// Python's adapter `fetch_trades`: aggressor unknown (the tape publishes
    /// none), at most the configured seconds window ending at the delayed
    /// clock, the newest `limit` kept.
    ///
    /// # Args
    ///
    /// - `instrument`: instrument.
    /// - `start_ms`: inclusive start, epoch milliseconds.
    /// - `end_ms`: exclusive end, epoch milliseconds.
    /// - `limit`: optional maximum trades (newest kept); zero keeps none.
    ///
    /// # Returns
    ///
    /// Ascending trades within the window.
    pub async fn fetch_trades(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<Vec<Trade>, MarketError> {
        let symbol = symbol(instrument)?;
        let now = self.inner.clock.now_ms();
        let stop = end_ms.min(now.saturating_sub(self.inner.config.feed.delay_ms()));
        let first = start_ms.max(stop.saturating_sub(self.inner.config.seconds_history_ms));
        if stop <= first {
            return Ok(Vec::new());
        }
        let query = [
            ("feed", self.inner.config.feed.rest().to_owned()),
            ("limit", PAGE_LIMIT.to_string()),
            ("sort", "asc".to_owned()),
            ("start", rfc3339(first)?),
            ("end", rfc3339(stop - 1)?),
        ];
        let (rows, _) = self
            .inner
            .paged::<alpaca::TradeRow>(
                &format!("/v2/stocks/{symbol}/trades"),
                &query,
                "trades",
                crate::alpaca::MAX_PAGES,
            )
            .await?;
        let mut trades = Vec::new();
        for row in rows.iter().filter(|row| row.u.is_none()) {
            trades.push(to_market_trade(
                &parse_trade(row, AggressorSide::Unknown)?,
                now,
            ));
        }
        if let Some(limit) = limit {
            if limit == 0 {
                trades.clear();
            } else {
                let keep = usize::try_from(limit).unwrap_or(usize::MAX);
                if trades.len() > keep {
                    trades.drain(..trades.len() - keep);
                }
            }
        }
        Ok(trades)
    }
}

impl TradePort for Alpaca {
    /// Builds seconds bars of Nasdaq, NYSE and Cboe BZX stocks and ETFs from
    /// the consolidated tape: a REST trade and quote history, the live trade
    /// and quote stream, and Lee-Ready classified buy volume.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        symbol(instrument).ok()?;
        Some(TradeSupport {
            venue: instrument.venue(),
            history: true,
            max_pages: u32::try_from(crate::alpaca::MAX_PAGES).unwrap_or(u32::MAX),
            replays_recent: false,
            buy_volume_method: Some(BuyVolumeMethod::Classified),
        })
    }

    /// Collects the classified trades of `[start_ms, end_ms)` within
    /// `max_pages` requests: at most the configured seconds window ending
    /// at the clock trailing the feed delay and the trade publish lag,
    /// extended over a session close's closing window. The trades are a
    /// complete prefix of the window (Python's `_tape` keeps the oldest
    /// data when the page cap truncates); their side is the Lee-Ready
    /// classification.
    fn trade_history(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        let inner = self.inner.clone();
        let instrument = instrument.clone();
        Box::pin(async move {
            symbol(&instrument)?;
            let now = inner.clock.now_ms();
            let delay = inner.config.feed.delay_ms();
            let calendar = for_instrument(&instrument);
            let stop = us_trade_bars::closing_window_end(calendar, end_ms)
                .min(now.saturating_sub(delay + TRADE_PUBLISH_LAG_MS));
            let first = start_ms.max(stop.saturating_sub(inner.config.seconds_history_ms));
            if stop <= first {
                return Ok(TradeCoverage::empty(end_ms));
            }
            let (trades, covered) = inner
                .tape(&instrument, first, stop, max_pages as usize)
                .await?;
            let now = inner.clock.now_ms();
            let trades = trades
                .into_iter()
                .map(|trade| classified_trade(&trade, now))
                .collect();
            Ok(TradeCoverage {
                trades,
                from_ms: first,
                to_ms: covered,
            })
        })
    }

    /// Opens the authenticated Alpaca stream of `instrument`, subscribed to
    /// its trades and quotes: the quotes feed the Lee-Ready classification
    /// held per connection, and the frames carry the classified trades.
    /// Sale conditions do not survive the [`Trade`] contract; the native
    /// seconds path is the faithful bar builder.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let inner = self.inner.clone();
        let symbol = symbol(instrument).map(str::to_owned);
        Box::pin(async move {
            let symbol = symbol?;
            let frames = open_stream(&inner, &symbol).await?;
            let clock = inner.clock.clone();
            let trades: TradeFrames = Box::pin(async_stream::stream! {
                let mut book = QuoteBook::default();
                let mut classifier = LeeReadyClassifier::default();
                let mut frames = frames;
                while let Some(frame) = frames.next().await {
                    let now = clock.now_ms();
                    let items = match frame {
                        Err(err) => {
                            yield Err(err);
                            continue;
                        }
                        Ok(text) => match parse_frame(&text, &symbol) {
                            Ok(items) => items,
                            Err(_) => {
                                yield Ok(TradeFrame::Malformed);
                                continue;
                            }
                        },
                    };
                    let mut emitted = Vec::new();
                    let mut failed = None;
                    for item in items {
                        match item {
                            FrameItem::Quote(ts_ms, bid, ask) => book.add(ts_ms, bid, ask),
                            FrameItem::Trade(row) => {
                                match classify(&[row], &book, &mut classifier) {
                                    Ok(classified) => emitted.extend(
                                        classified
                                            .into_iter()
                                            .map(|trade| classified_trade(&trade, now)),
                                    ),
                                    Err(err) => {
                                        failed = Some(err);
                                        break;
                                    }
                                }
                            }
                            FrameItem::Error(err) => {
                                failed = Some(err);
                                break;
                            }
                        }
                    }
                    if let Some(err) = failed {
                        yield Err(err);
                        break;
                    }
                    yield Ok(TradeFrame::Trades(emitted));
                }
            });
            Ok(trades)
        })
    }
}

/// Streams the live seconds bars of `series` over the Alpaca trade and quote
/// stream, as Python's adapter `_seconds_stream`: trades fold into the
/// session's bars with the sale-condition rules against the prevailing
/// quotes (Lee-Ready), quiet bars finalize after the delivery grace, a
/// reconnect starts a new coverage segment, and the stream gives up after
/// [`MAX_FAILURES`] consecutive unhealthy connections. Bars carry the
/// split-adjusted basis of the REST history.
///
/// # Args
///
/// - `alpaca`: the venue adapter.
/// - `series`: seconds series of one instrument.
///
/// # Returns
///
/// The live candle stream, ending with its error when the venue is down.
pub(crate) fn seconds_stream(alpaca: &Alpaca, series: Series) -> CandleStream {
    let inner = alpaca.inner.clone();
    Box::pin(async_stream::stream! {
        let symbol = match symbol(&series.instrument) {
            Ok(symbol) => symbol.to_owned(),
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        let instrument = series.instrument.clone();
        let timeframe = series.timeframe;
        let mut builder = match us_trade_bars::SecondsBarBuilder::new(
            &instrument,
            timeframe,
            STREAM_SOURCE,
            FeedState::Live,
            STREAM_RETENTION_BARS,
        ) {
            Ok(builder) => builder,
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        builder.start_segment(None);
        // The quote book outlives reconnects, as Python's stream does; the
        // tick history does not.
        let mut book = QuoteBook::default();
        let mut classifier = LeeReadyClassifier::default();
        let delay = inner.config.feed.delay_ms();
        let mut failures = 0u32;
        let mut first = true;
        loop {
            let frames = match open_stream(&inner, &symbol).await {
                Ok(frames) => frames,
                Err(err) => {
                    failures += 1;
                    if failures >= MAX_FAILURES
                        || !matches!(
                            err,
                            MarketError::Unavailable | MarketError::Disconnected | MarketError::RateLimited
                        )
                    {
                        yield Err(err);
                        return;
                    }
                    backoff(inner.clock.as_ref(), failures).await;
                    continue;
                }
            };
            let connected_at = inner.clock.now_ms();
            let mut delivered = false;
            if !first {
                // A reconnect starts a new coverage segment and forgets the
                // tick history: nothing is filled across it.
                builder.start_segment(None);
                classifier.reset();
            }
            first = false;
            // Idle ticks finalize quiet bars every second, as Python's
            // `_events` timeouts do; the first follows the first second.
            type Events = std::pin::Pin<Box<dyn futures_util::Stream<Item = StreamEvent> + Send>>;
            let connection: Events = Box::pin(async_stream::stream! {
                let mut frames = frames;
                while let Some(frame) = frames.next().await {
                    yield match frame {
                        Ok(text) => StreamEvent::Frame(text),
                        Err(err) => StreamEvent::End(err),
                    };
                }
            });
            let ticks: Events = Box::pin(async_stream::stream! {
                loop {
                    tokio::time::sleep(TICK).await;
                    yield StreamEvent::Tick;
                }
            });
            let mut events = futures_util::stream::SelectAll::new();
            events.push(connection);
            events.push(ticks);
            let mut terminal = None;
            while let Some(event) = events.next().await {
                let now = inner.clock.now_ms();
                let mut candles = Vec::new();
                match event {
                    StreamEvent::Tick => {}
                    StreamEvent::End(err) => {
                        terminal = Some(err);
                        break;
                    }
                    StreamEvent::Frame(text) => {
                        let items = match parse_frame(&text, &symbol) {
                            Ok(items) => items,
                            // A frame that does not parse proves nothing.
                            Err(_) => continue,
                        };
                        delivered = true;
                        for item in items {
                            match item {
                                FrameItem::Quote(ts_ms, bid, ask) => book.add(ts_ms, bid, ask),
                                FrameItem::Trade(row) => {
                                    match classify(&[row], &book, &mut classifier) {
                                        Ok(classified) => {
                                            candles.extend(builder.add(&classified, now));
                                        }
                                        Err(err) => {
                                            terminal = Some(err);
                                            break;
                                        }
                                    }
                                }
                                FrameItem::Error(err) => {
                                    terminal = Some(err);
                                    break;
                                }
                            }
                        }
                        if terminal.is_some() {
                            break;
                        }
                    }
                }
                // Python finalizes on every frame and idle tick.
                let proven = now.saturating_sub(delay + GRACE_MS);
                candles.extend(builder.finalize_through(proven, now));
                if candles.is_empty() {
                    continue;
                }
                match adjust(&inner, candles, &instrument).await {
                    Ok(adjusted) => {
                        for candle in adjusted {
                            yield Ok(candle);
                        }
                    }
                    Err(err) => {
                        yield Err(err);
                        return;
                    }
                }
            }
            // A terminal error (failed auth, insufficient subscription) ends
            // the stream; anything else counts as a failed connection.
            if let Some(err) = terminal {
                yield Err(err);
                return;
            }
            let now = inner.clock.now_ms();
            let healthy = delivered
                || now.saturating_sub(connected_at) >= HEALTHY_CONNECTION_MS;
            failures = if healthy { 0 } else { failures + 1 };
            if failures >= MAX_FAILURES {
                yield Err(MarketError::Disconnected);
                return;
            }
            backoff(inner.clock.as_ref(), failures).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One minute in milliseconds.
    const MINUTE: u64 = 60_000;

    /// Parses RFC 3339 `text` to epoch milliseconds.
    fn ms(text: &str) -> u64 {
        parse_ms(text).unwrap()
    }

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Out-of-order quotes are sorted; ties belong to later trades.
    #[test]
    fn quote_book_returns_the_quote_strictly_before() {
        let mut book = QuoteBook::new(2);
        book.add(
            ms("2026-11-20T14:30:01Z"),
            Some(dec("10.1")),
            Some(dec("10.2")),
        );
        book.add(ms("2026-11-20T14:30:00Z"), None, Some(dec("10.15")));
        assert_eq!(book.prevailing(ms("2026-11-20T14:30:00Z")), (None, None));
        assert_eq!(
            book.prevailing(ms("2026-11-20T14:30:00.500Z")),
            (None, Some(dec("10.15")))
        );
        assert_eq!(
            book.prevailing(ms("2026-11-20T14:30:02Z")),
            (Some(dec("10.1")), Some(dec("10.2")))
        );
        book.add(
            ms("2026-11-20T14:30:02Z"),
            Some(dec("10.3")),
            Some(dec("10.4")),
        );
        assert_eq!(
            book.prevailing(ms("2026-11-20T14:30:00.500Z")),
            (None, None)
        );
    }

    /// Builds an Alpaca trade row on IEX ("V"), tape C, as the Python vectors.
    fn row(i: u64, ts: &str, price: &str, conditions: &[&str]) -> alpaca::TradeRow {
        serde_json::from_value(json!({
            "i": i,
            "x": "V",
            "p": serde_json::from_str::<Value>(price).unwrap(),
            "s": 1,
            "c": conditions,
            "t": ts,
            "z": "C",
        }))
        .unwrap()
    }

    /// Odd lots are classified but do not move the tick-test price.
    #[test]
    fn classify_keeps_odd_lots_out_of_the_tick_reference() {
        let book = QuoteBook::default();
        let mut classifier = LeeReadyClassifier::default();
        let rows = [
            row(1, "2026-11-20T14:30:01Z", "10.0", &["@"]),
            row(2, "2026-11-20T14:30:02Z", "10.5", &["@", "I"]),
            row(3, "2026-11-20T14:30:03Z", "10.2", &["@"]),
        ];
        let classified = classify(&rows, &book, &mut classifier).unwrap();
        assert_eq!(
            classified
                .iter()
                .map(|trade| trade.side)
                .collect::<Vec<_>>(),
            [
                AggressorSide::Unknown,
                AggressorSide::Buy,
                AggressorSide::Buy
            ]
        );
        assert_eq!(classified[1].trade_id, "V:2");
        assert_eq!(classified[1].tape.as_deref(), Some("C"));
    }

    /// Public trades carry the unknown aggressor; classified ones the estimate.
    #[test]
    fn trades_carry_their_side() {
        let trade = parse_trade(
            &row(1, "2026-11-20T14:30:01Z", "10.0", &["@"]),
            AggressorSide::Buy,
        )
        .unwrap();
        assert_eq!(to_market_trade(&trade, 7).side, AggressorSide::Unknown);
        assert_eq!(classified_trade(&trade, 7).side, AggressorSide::Buy);
        assert_eq!(to_market_trade(&trade, 7).trade_id, "V:1");
        assert!(!to_market_trade(&trade, 7).aggregated);
    }

    /// The stream frames carry the symbol's trades and quotes, and nothing
    /// else; a broken frame is an error.
    #[test]
    fn parses_stream_frames() {
        let frame = json!([
            {"T": "t", "S": "AAPL", "c": ["@"], "i": 1, "p": 230.1, "s": 100,
             "t": "2026-11-20T14:30:00.500Z", "x": "V", "z": "C"},
            {"T": "q", "S": "AAPL", "bp": 230.0, "ap": 230.2, "t": "2026-11-20T14:30:00Z"},
            {"T": "t", "S": "MSFT", "c": ["@"], "i": 2, "p": 1, "s": 1,
             "t": "2026-11-20T14:30:00Z", "x": "V", "z": "C"},
            {"T": "success", "msg": "connected"},
        ])
        .to_string();
        let items = parse_frame(&frame, "AAPL").unwrap();
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0], FrameItem::Trade(_)));
        match &items[1] {
            FrameItem::Quote(ts, bid, ask) => {
                assert_eq!(*ts, ms("2026-11-20T14:30:00Z"));
                assert_eq!(*bid, Some(dec("230")));
                assert_eq!(*ask, Some(dec("230.2")));
            }
            _ => panic!("expected a quote item"),
        }
        // Zero sides are absent quotes.
        let zero = json!([{"T": "q", "S": "AAPL", "bp": 0, "ap": 0,
                           "t": "2026-11-20T14:30:00Z"}])
        .to_string();
        assert!(matches!(
            parse_frame(&zero, "AAPL").unwrap()[0],
            FrameItem::Quote(_, None, None)
        ));
        // Failed auth and insufficient subscription are terminal.
        let denied =
            json!([{"T": "error", "code": 409, "msg": "insufficient subscription"}]).to_string();
        assert!(matches!(
            parse_frame(&denied, "AAPL").unwrap()[0],
            FrameItem::Error(_)
        ));
        let rejected = json!([{"T": "error", "code": 402, "msg": "auth failed"}]).to_string();
        assert!(matches!(
            parse_frame(&rejected, "AAPL").unwrap()[0],
            FrameItem::Error(_)
        ));
        // A transient error carries no trade and keeps the stream alive.
        let transient = json!([{"T": "error", "code": 500, "msg": "oops"}]).to_string();
        assert!(parse_frame(&transient, "AAPL").unwrap().is_empty());
        // A frame that does not parse is an error; an object frame carries none.
        assert!(parse_frame("{", "AAPL").is_err());
        assert!(
            parse_frame(r#"{"T": "success"}"#, "AAPL")
                .unwrap()
                .is_empty()
        );
    }

    /// A trade frame without the symbol's fields is lost, not fatal.
    #[test]
    fn malformed_trade_frames_are_errors() {
        let frame = json!([{"T": "t", "S": "AAPL", "i": 1}]).to_string();
        assert!(parse_frame(&frame, "AAPL").is_err());
    }

    /// The 30-minute window is the Python default.
    #[test]
    fn seconds_window_is_thirty_minutes() {
        assert_eq!(SECONDS_HISTORY_MS, 30 * MINUTE);
    }
}
