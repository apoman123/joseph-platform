// SPDX-License-Identifier: MIT
//! Coinbase Exchange ticker snapshots, field for field as the Python adapter.
//!
//! One `GET /products/{product_id}/ticker` per snapshot: `price`, `bid`,
//! `ask` and the 24-hour base `volume`. The ticker has no 24-hour reference
//! price, so the change stays empty, as in Python. Snapshots are labelled
//! `POLL` and `coinbase.rest`. Unlike Python, no catalog is loaded: Coinbase
//! answers an unlisted product with HTTP 404.
//! [Coinbase product ticker](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductticker)

use crate::{
    bybit_ticker::{Ticker, opt_decimal},
    coinbase::product,
    http::{self, MAX_RESPONSE_BYTES},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{MarketSnapshot, SnapshotPort},
};
use serde_json::Value;
use std::sync::Arc;

/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Coinbase, Transport::Rest);

/// Public Coinbase Exchange REST origin.
#[derive(Clone)]
pub struct CoinbaseTickerEndpoints {
    /// HTTP origin serving `/products/{product_id}/ticker`.
    pub rest: String,
}

impl Default for CoinbaseTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.exchange.coinbase.com".into(),
        }
    }
}

/// Builds Coinbase snapshots from the product ticker.
pub struct CoinbaseTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured endpoints.
    endpoints: CoinbaseTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl CoinbaseTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data with
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: CoinbaseTickerEndpoints,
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
        let id = product(instrument)?;
        let url = format!(
            "{}/products/{id}/ticker",
            self.endpoints.rest.trim_end_matches('/')
        );
        let reply = http::send(self.http.get(url), MAX_RESPONSE_BYTES).await?;
        let ticker = parse_ticker(reply.status, &reply.body)?;
        Ok(ticker.snapshot(instrument, REST, self.clock.now_ms()))
    }
}

impl SnapshotPort for CoinbaseTicker {
    /// Returns the polled ticker snapshot of `instrument`.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Parses a ticker reply with HTTP `status` and `body`. HTTP 404 returns
/// InvalidRequest; other failures and malformed values Unavailable.
pub(crate) fn parse_ticker(status: u16, body: &[u8]) -> Result<Ticker, MarketError> {
    match status {
        200 => {}
        404 => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let row: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if !row.is_object() {
        return Err(MarketError::Unavailable);
    }
    let field = |name: &str| opt_decimal(row.get(name));
    Ok(Ticker {
        last: field("price")?,
        best_bid: field("bid")?,
        best_ask: field("ask")?,
        volume_24h_base: field("volume")?,
        ..Ticker::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bybit_ticker::golden;

    /// Replays the Python goldens of `fixtures/snapshots/coinbase/`.
    #[tokio::test]
    async fn replays_python_goldens() {
        golden::replay("coinbase", |rest, clock| {
            CoinbaseTicker::new(CoinbaseTickerEndpoints { rest }, clock).unwrap()
        })
        .await;
    }

    /// Maps failures and rejects malformed IDs.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_ticker(404, br#"{"message":"NotFound"}"#),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_ticker(200, b"[]"),
            Err(MarketError::Unavailable)
        ));
        assert!(matches!(
            parse_ticker(200, br#"{"price":"x"}"#),
            Err(MarketError::Unavailable)
        ));
        for bad in ["coinbase:perp:BTC-USD", "coinbase:spot:BTCUSD"] {
            assert!(product(&bad.parse().unwrap()).is_err(), "{bad}");
        }
    }
}
