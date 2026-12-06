// SPDX-License-Identifier: MIT
//! Coinbase Exchange public spot candles with REST polling for live bars.
//!
//! Joseph IDs use the product ID, such as `coinbase:spot:BTC-USD`. History
//! uses `GET /products/{product_id}/candles`. Coinbase Exchange publishes no
//! public candle channel, so live bars poll the same endpoint and report
//! `POLL`. [Coinbase product candles](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductcandles)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{
        Ohlcv, Receipt, candle, number_decimal, page_backward, rfc3339, seconds_to_ms,
        settled_final,
    },
};
use futures_util::future::BoxFuture;
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    POLL_SETTLE_MS, Series,
};
use serde::Deserialize;
use serde_json::Number;
use std::{sync::Arc, time::Duration};

/// Most candles one request may cover.
const PAGE: u64 = 300;
/// Default delay between live polls, within the public rate limit.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Provenance label for history and polled bars.
const REST: Source = Source::new(Venue::Coinbase, Transport::Rest);
/// Granularities, all of which fall on the shared UTC grid.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::Hour,
    Timeframe::SixHours,
    Timeframe::Day,
];

/// Public Coinbase Exchange REST origin.
pub struct CoinbaseEndpoints {
    /// HTTP origin serving `/products/{product_id}/candles`.
    pub rest: String,
}

impl Default for CoinbaseEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.exchange.coinbase.com".into(),
        }
    }
}

/// Converts Coinbase Exchange candles to Joseph candles and polls for live bars.
pub struct Coinbase {
    /// REST transport shared with live polling streams.
    rest: Arc<Rest>,
    /// Delay between live polls.
    poll_interval: Duration,
}

/// REST transport and receipt clock.
struct Rest {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: CoinbaseEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

/// Returns the product ID of `instrument` after checking that it is a
/// Coinbase spot `BASE-QUOTE` ID. Others return InvalidRequest.
pub(crate) fn product(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let valid = instrument.venue() == Venue::Coinbase
        && instrument.market_type() == MarketType::Spot
        && id.len() <= 32
        && id.split_once('-').is_some_and(|(base, quote)| {
            [base, quote].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            })
        });
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Coinbase product ID"))
    }
}

/// Returns the granularity in seconds for `timeframe`, if Coinbase has one.
fn granularity(timeframe: Timeframe) -> Option<u64> {
    Some(match timeframe {
        Timeframe::Minute => 60,
        Timeframe::FiveMinutes => 300,
        Timeframe::FifteenMinutes => 900,
        Timeframe::Hour => 3_600,
        Timeframe::SixHours => 21_600,
        Timeframe::Day => 86_400,
        _ => return None,
    })
}

impl Coinbase {
    /// Builds a reusable HTTP client for `endpoints`, timestamps data using
    /// `clock` and polls live bars every `poll_interval`. Returns Unavailable
    /// if the HTTP client cannot initialize.
    pub fn new(
        endpoints: CoinbaseEndpoints,
        clock: Arc<dyn Clock>,
        poll_interval: Duration,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            rest: Arc::new(Rest {
                http: http::client()?,
                endpoints,
                clock,
            }),
            poll_interval,
        })
    }

    /// Pages `window` backwards in requests of at most 300 candles.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, _| {
            self.rest.page(series, start, end, FeedState::Live)
        })
        .await
    }

    /// Returns a stream that polls the previous and current bars of `series`
    /// every poll interval. A failed poll ends the stream with its error, so
    /// the market application backfills and retries.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        product(&series.instrument)?;
        let rest = self.rest.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let timeframe = series.timeframe;
                let current = timeframe
                    .floor(rest.clock.now_ms())
                    .ok_or(MarketError::Unavailable)?;
                let start = timeframe.shift(current, -1).unwrap_or(current);
                let end = timeframe.end_of(current).ok_or(MarketError::Unavailable)?;
                for candle in rest.page(&series, start, end, FeedState::Poll).await? {
                    yield candle;
                }
                tokio::time::sleep(interval).await;
            }
        }))
    }
}

impl Rest {
    /// Requests candles of `series` opening in `[start, end)` and labels them
    /// with `feed_state`. Coinbase's inclusive bounds are set to the first and
    /// last bar openings; rows outside the window are dropped.
    async fn page(
        &self,
        series: &Series,
        start: u64,
        end: u64,
        feed_state: FeedState,
    ) -> Result<Vec<Candle>, MarketError> {
        let id = product(&series.instrument)?;
        let seconds = granularity(series.timeframe).ok_or(MarketError::InvalidRequest(
            "timeframe is not offered by the venue",
        ))?;
        let last = series
            .timeframe
            .floor(end - 1)
            .ok_or(MarketError::Unavailable)?;
        let url = format!(
            "{}/products/{id}/candles",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("granularity", seconds.to_string()),
            ("start", rfc3339(start)?),
            ("end", rfc3339(last)?),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let mut candles = parse_candles(
            reply.status,
            &reply.body,
            series,
            feed_state,
            self.clock.now_ms(),
        )?;
        candles.retain(|candle| candle.start_ms >= start && candle.start_ms < end);
        Ok(candles)
    }
}

impl MarketDataPort for Coinbase {
    /// Serves Coinbase spot products at the six granularities, polling live bars.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        product(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Returns [`POLL_SETTLE_MS`]: the venue's REST candles lag the bar's end.
    fn settle_ms(&self, _instrument: &Instrument) -> u64 {
        POLL_SETTLE_MS
    }

    /// Reports live REST provenance for Coinbase history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Positional candle: start seconds, low, high, open, close and base volume,
/// as JSON numbers.
#[derive(Deserialize)]
struct Row(u64, Number, Number, Number, Number, Number);

/// Error body of a rejected request.
#[derive(Deserialize)]
struct ErrorBody {
    /// Venue error message such as `NotFound`.
    message: String,
}

/// Parses a candles response with HTTP `status` and `body` for `series`,
/// labelled with `feed_state`, at receipt time `now_ms`. HTTP 429 returns
/// RateLimited; HTTP 404 rejects the product and returns InvalidRequest; other failures and malformed data
/// return Unavailable. Rows come back ascending.
pub(crate) fn parse_candles(
    status: u16,
    body: &[u8],
    series: &Series,
    feed_state: FeedState,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    if status != 200 {
        let message = serde_json::from_slice::<ErrorBody>(body).map(|error| error.message);
        return Err(match (status, message.as_deref()) {
            (429, _) => MarketError::RateLimited,
            (404, _) | (400, Ok("NotFound")) => {
                MarketError::InvalidRequest("instrument is not listed by the venue")
            }
            _ => MarketError::Unavailable,
        });
    }
    let rows: Vec<Row> = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let mut candles = rows
        .into_iter()
        .map(|Row(time, low, high, open, close, volume)| {
            let start_ms = seconds_to_ms(time)?;
            let end_ms = series
                .timeframe
                .end_of(start_ms)
                .ok_or(MarketError::Unavailable)?;
            candle(
                series,
                Ohlcv {
                    start_ms,
                    end_ms: None,
                    open: number_decimal(&open)?,
                    high: number_decimal(&high)?,
                    low: number_decimal(&low)?,
                    close: number_decimal(&close)?,
                    base_volume: number_decimal(&volume)?,
                    quote_turnover: None,
                    trade_count: None,
                },
                Receipt {
                    source: REST,
                    feed_state,
                    received_at_ms: now_ms,
                    event_ts_ms: None,
                    is_final: settled_final(end_ms, now_ms),
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|candle| candle.start_ms);
    if candles
        .windows(2)
        .any(|pair| pair[0].start_ms == pair[1].start_ms)
    {
        return Err(MarketError::Unavailable);
    }
    Ok(candles)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Accepts product IDs and rejects other shapes.
    #[test]
    fn resolves_products() {
        assert_eq!(
            product(&"coinbase:spot:BTC-USD".parse().unwrap()).unwrap(),
            "BTC-USD"
        );
        for rejected in [
            "coinbase:spot:BTCUSD",
            "coinbase:perp:BTC-USD",
            "coinbase:spot:btc-usd",
        ] {
            assert!(matches!(
                product(&rejected.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(granularity(Timeframe::SixHours), Some(21_600));
        assert!(granularity(Timeframe::ThirtyMinutes).is_none());
    }

    /// Parses JSON-number rows exactly, in Coinbase's low-high-open-close order.
    #[test]
    fn parses_rest_fixture() {
        let series = series("coinbase:spot:BTC-USD", Timeframe::Minute);
        let body = include_bytes!("../fixtures/coinbase/candles_1m.json");
        let candles =
            parse_candles(200, body, &series, FeedState::Poll, 1_700_000_150_000).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_699_999_980_000);
        assert_eq!(candles[0].open.to_string(), "37002.01");
        assert_eq!(candles[0].low.to_string(), "36999.1");
        assert_eq!(candles[0].base_volume.to_string(), "12.30458211");
        assert_eq!(candles[0].feed_state, FeedState::Poll);
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "coinbase.rest");
    }

    /// Keeps a closed bar open until Coinbase's lagging candles have settled,
    /// fifteen seconds after its end.
    #[test]
    fn finalizes_bars_once_settled() {
        let series = series("coinbase:spot:BTC-USD", Timeframe::Minute);
        let body = include_bytes!("../fixtures/coinbase/candles_1m.json");
        let end = parse_candles(200, body, &series, FeedState::Poll, 0).unwrap()[1].end_ms;
        let at = |now_ms| parse_candles(200, body, &series, FeedState::Poll, now_ms).unwrap();
        assert!(!at(end + 5_000)[1].is_final);
        assert!(!at(end + 14_999)[1].is_final);
        assert!(at(end + 15_000)[1].is_final);
    }

    /// Maps throttles and unknown products and rejects malformed rows.
    #[test]
    fn maps_rest_failures() {
        let series = series("coinbase:spot:BTC-USD", Timeframe::Minute);
        let throttled = include_bytes!("../fixtures/coinbase/rate_limited.json");
        assert!(matches!(
            parse_candles(429, throttled, &series, FeedState::Live, 0),
            Err(MarketError::RateLimited)
        ));
        let missing = include_bytes!("../fixtures/coinbase/not_found.json");
        assert!(matches!(
            parse_candles(404, missing, &series, FeedState::Live, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_candles(
                400,
                br#"{"message":"granularity too small"}"#,
                &series,
                FeedState::Live,
                0
            ),
            Err(MarketError::Unavailable)
        ));
        for malformed in [
            &b"[[1700000010, 1, 1, 1, 1, 1]]"[..],
            b"[[1700000040, 1, 1, 1, 1, -1]]",
            b"[[1700000040, \"1\", 1, 1, 1, 1]]",
            b"[[1700000040, 1, 1, 1, 1, 1], [1700000040, 1, 1, 1, 1, 1]]",
            b"{\"message\":\"ok\"}",
        ] {
            assert!(matches!(
                parse_candles(200, malformed, &series, FeedState::Live, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }
}
