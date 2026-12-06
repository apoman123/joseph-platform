// SPDX-License-Identifier: MIT
//! Bybit v5 ticker snapshots, field for field as the Python adapter.
//!
//! One `GET /v5/market/tickers?category=&symbol=` per snapshot: spot
//! (`S_` IDs), linear perpetual and inverse perpetual (`I_` IDs, whose
//! `volume24h` is in contracts and `turnover24h` in the base coin, so they
//! swap). `price24hPcnt` is a fraction and becomes percent. Snapshots are
//! labelled `POLL` and `bybit.rest`. Unlike Python, no catalog is loaded:
//! an unlisted symbol is rejected by the ticker itself (code 10001).
//! [Bybit tickers](https://bybit-exchange.github.io/docs/v5/market/tickers)
//!
//! The helpers below ([`opt_decimal`], [`change_pct`], [`Ticker`]) are
//! shared by the other polled public venues (OKX, Coinbase, Kraken).

use crate::{
    bybit::market,
    http::{self, MAX_RESPONSE_BYTES},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument, MarketType, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{MarketSnapshot, SnapshotPort},
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use std::sync::Arc;

/// Joseph prefix of inverse contract IDs.
const INVERSE_PREFIX: &str = "I_";
/// Significant digits of Python's default decimal context.
const PYTHON_DIGITS: u32 = 28;
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Bybit, Transport::Rest);

/// Parses an optional venue number like Python's `opt_dec`: missing, null
/// and empty text are `None`; text may carry surrounding spaces or an
/// exponent; JSON numbers keep their text. Anything else is Unavailable.
pub(crate) fn opt_decimal(value: Option<&Value>) -> Result<Option<Decimal>, MarketError> {
    let text = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        Some(_) => return Err(MarketError::Unavailable),
    };
    if text.is_empty() {
        return Ok(None);
    }
    let parsed = if text.contains(['e', 'E']) {
        Decimal::from_scientific(&text)
    } else {
        Decimal::from_str_exact(&text)
    };
    parsed.map(Some).map_err(|_| MarketError::Unavailable)
}

/// Returns `(last - reference) / reference * 100` rounded, as Python's
/// default decimal context rounds the quotient, to 28 significant digits
/// (half to even); `None` without both prices or with a zero reference.
pub(crate) fn change_pct(last: Option<Decimal>, reference: Option<Decimal>) -> Option<Decimal> {
    let (last, reference) = (last?, reference?);
    if reference.is_zero() {
        return None;
    }
    // Scaling by 100 before dividing keeps the digits Python rounds to.
    let quotient = (last - reference)
        .checked_mul(Decimal::ONE_HUNDRED)?
        .checked_div(reference)?;
    Some(
        quotient
            .round_sf_with_strategy(PYTHON_DIGITS, RoundingStrategy::MidpointNearestEven)
            .unwrap_or(quotient),
    )
}

/// Ticker values of a polled public venue, as Python's
/// `PublicVenueAdapter.snapshot` takes them.
#[derive(Default)]
pub(crate) struct Ticker {
    /// Last traded price.
    pub last: Option<Decimal>,
    /// Best bid.
    pub best_bid: Option<Decimal>,
    /// Best ask.
    pub best_ask: Option<Decimal>,
    /// Rolling 24-hour base volume.
    pub volume_24h_base: Option<Decimal>,
    /// Rolling 24-hour quote turnover.
    pub turnover_24h_quote: Option<Decimal>,
    /// Rolling 24-hour change in percent.
    pub change_24h_pct: Option<Decimal>,
    /// Mark price (derivatives only).
    pub mark: Option<Decimal>,
    /// Index price (derivatives only).
    pub index: Option<Decimal>,
}

impl Ticker {
    /// Returns the `POLL` snapshot of `instrument` from `source` at
    /// receipt time `now_ms`, without funding or open interest.
    pub(crate) fn snapshot(
        self,
        instrument: &Instrument,
        source: Source,
        now_ms: u64,
    ) -> MarketSnapshot {
        MarketSnapshot {
            instrument: instrument.clone(),
            feed_state: FeedState::Poll,
            source: source.to_string(),
            as_of_ms: now_ms,
            last: self.last,
            mark: self.mark,
            index: self.index,
            best_bid: self.best_bid,
            best_ask: self.best_ask,
            turnover_24h_quote: self.turnover_24h_quote,
            volume_24h_base: self.volume_24h_base,
            change_24h_pct: self.change_24h_pct,
            funding: None,
            open_interest: None,
        }
    }
}

/// Public Bybit REST origin.
#[derive(Clone)]
pub struct BybitTickerEndpoints {
    /// HTTP origin serving `/v5/market/tickers`.
    pub rest: String,
}

impl Default for BybitTickerEndpoints {
    /// Uses the public mainnet origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.bybit.com".into(),
        }
    }
}

/// Builds Bybit snapshots from the v5 ticker.
pub struct BybitTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured endpoints.
    endpoints: BybitTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

/// Returns the v5 category and native symbol of `instrument`: spot `S_`
/// IDs, inverse perpetual `I_` IDs and linear perpetuals. Others return
/// InvalidRequest.
fn target(instrument: &Instrument) -> Result<(&'static str, &str), MarketError> {
    if instrument.venue() == Venue::Bybit
        && instrument.market_type() == MarketType::Perp
        && let Some(symbol) = instrument.venue_market_id().strip_prefix(INVERSE_PREFIX)
    {
        let valid = !symbol.is_empty()
            && symbol.len() <= 32
            && symbol
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
        return if valid {
            Ok(("inverse", symbol))
        } else {
            Err(MarketError::InvalidRequest("invalid Bybit market ID"))
        };
    }
    let market = market(instrument)?;
    Ok((market.category(), market.symbol))
}

impl BybitTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data with
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: BybitTickerEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Fetches the ticker of `instrument` and converts it.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let (category, symbol) = target(instrument)?;
        let url = format!(
            "{}/v5/market/tickers",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self
            .http
            .get(url)
            .query(&[("category", category), ("symbol", symbol)]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let ticker = parse_ticker(reply.status, &reply.body, category)?;
        Ok(ticker.snapshot(instrument, REST, self.clock.now_ms()))
    }
}

impl SnapshotPort for BybitTicker {
    /// Returns the polled ticker snapshot of `instrument`.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Parses a tickers reply with HTTP `status` and `body` for `category`.
/// HTTP 403 and codes 10006 and 10018 return RateLimited, code 10001
/// InvalidRequest, an empty list and other failures Unavailable.
pub(crate) fn parse_ticker(
    status: u16,
    body: &[u8],
    category: &str,
) -> Result<Ticker, MarketError> {
    if status == 403 {
        return Err(MarketError::RateLimited);
    }
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply["retCode"].as_i64() {
        Some(0) if status == 200 => {}
        Some(10006 | 10018) => return Err(MarketError::RateLimited),
        Some(10001) => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let row = reply["result"]["list"]
        .as_array()
        .and_then(|rows| rows.first())
        .ok_or(MarketError::Unavailable)?;
    let field = |name: &str| opt_decimal(row.get(name));
    let (mut volume, mut turnover) = (field("volume24h")?, field("turnover24h")?);
    if category == "inverse" {
        std::mem::swap(&mut volume, &mut turnover);
    }
    Ok(Ticker {
        last: field("lastPrice")?,
        best_bid: field("bid1Price")?,
        best_ask: field("ask1Price")?,
        volume_24h_base: volume,
        turnover_24h_quote: turnover,
        change_24h_pct: field("price24hPcnt")?.map(|change| change * Decimal::ONE_HUNDRED),
        mark: field("markPrice")?,
        index: field("indexPrice")?,
    })
}

/// Test helpers shared by the polled public venues' golden replays.
#[cfg(test)]
pub(crate) mod golden {
    use super::*;
    use crate::snapshot_fixtures;

    /// Clock fixed at a case's `now_ms`.
    pub(crate) struct Fixed(pub u64);

    impl Clock for Fixed {
        /// Returns the fixed time.
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    /// Returns whether `err` stands for Python's error `code`. Python finds
    /// an unlisted instrument in its catalog (`NOT_FOUND`) and an empty
    /// ticker (`MISSING_DATA`); the Rust adapters read neither, so the
    /// venue's rejection and an Unavailable answer stand for them.
    fn same_error(code: &str, err: &MarketError) -> bool {
        match err {
            MarketError::InvalidRequest(_) => matches!(code, "NOT_FOUND" | "VALIDATION_FAILED"),
            MarketError::RateLimited => code == "RATE_LIMITED",
            _ => matches!(code, "MISSING_DATA" | "VENUE_UNAVAILABLE"),
        }
    }

    /// Replays every Python golden of `venue` through the port built by
    /// `build` from the mock server's base URL and the case's clock.
    pub(crate) async fn replay<P: SnapshotPort>(
        venue: &str,
        build: impl Fn(String, Arc<dyn Clock>) -> P,
    ) {
        for (name, case) in snapshot_fixtures::cases(venue) {
            let (base, server) = snapshot_fixtures::serve(&case).await;
            let clock: Arc<dyn Clock> = Arc::new(Fixed(case["now_ms"].as_u64().unwrap()));
            let port = build(base, clock);
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let result = port.snapshot(&instrument).await;
            match (case["expected"]["error"].as_str(), &result) {
                (Some(code), Err(err)) => {
                    assert!(same_error(code, err), "{name}: {err:?} for {code}")
                }
                _ => snapshot_fixtures::check(&name, &case, result),
            }
            server.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replays the Python goldens of `fixtures/snapshots/bybit/`.
    #[tokio::test]
    async fn replays_python_goldens() {
        golden::replay("bybit", |rest, clock| {
            BybitTicker::new(BybitTickerEndpoints { rest }, clock).unwrap()
        })
        .await;
    }

    /// Resolves spot, linear and inverse IDs and rejects others.
    #[test]
    fn resolves_categories() {
        let resolve = |id: &str| target(&id.parse().unwrap()).map(|(c, s)| (c, s.to_owned()));
        assert_eq!(
            resolve("bybit:spot:S_BTCUSDT").unwrap(),
            ("spot", "BTCUSDT".into())
        );
        assert_eq!(
            resolve("bybit:perp:BTCUSDT").unwrap(),
            ("linear", "BTCUSDT".into())
        );
        assert_eq!(
            resolve("bybit:perp:I_BTCUSD").unwrap(),
            ("inverse", "BTCUSD".into())
        );
        for bad in ["bybit:spot:BTCUSDT", "bybit:perp:I_", "okx:spot:BTC-USDT"] {
            assert!(resolve(bad).is_err(), "{bad}");
        }
    }

    /// Parses numbers like Python and rounds changes to 28 digits.
    #[test]
    fn parses_like_python() {
        let value = |raw: Value| opt_decimal(Some(&raw)).unwrap();
        assert_eq!(value(Value::from("")), None);
        assert_eq!(value(Value::from(" 1.50 ")).unwrap().to_string(), "1.50");
        assert_eq!(
            value(Value::from("1E-5")).unwrap().normalize().to_string(),
            "0.00001"
        );
        assert!(opt_decimal(Some(&Value::from("x"))).is_err());
        assert!(opt_decimal(Some(&Value::Bool(true))).is_err());
        let change = change_pct(
            Some("45990.1".parse().unwrap()),
            Some("45312.7".parse().unwrap()),
        );
        assert_eq!(change.unwrap().to_string(), "1.494945125759444923829301719");
        assert_eq!(change_pct(Some(Decimal::ONE), Some(Decimal::ZERO)), None);
        assert!(matches!(
            parse_ticker(403, b"", "spot"),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_ticker(200, br#"{"retCode":10006,"result":{}}"#, "spot"),
            Err(MarketError::RateLimited)
        ));
    }
}
