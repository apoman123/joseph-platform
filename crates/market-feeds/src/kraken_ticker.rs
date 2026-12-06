// SPDX-License-Identifier: MIT
//! Kraken spot ticker snapshots, field for field as the Python adapter.
//!
//! One `GET /0/public/Ticker?pair={altname}` per snapshot. Kraken keys the
//! result by its own pair name (`XXBTZUSD` for `XBTUSD`), so the first
//! entry other than `last` is read: `c[0]` last trade, `b[0]` bid, `a[0]`
//! ask and `v[1]` the rolling 24-hour base volume. No 24-hour change is
//! derived, as in Python. Snapshots are labelled `POLL` and `kraken.rest`.
//! Unlike Python, no catalog is loaded: Kraken rejects an unlisted pair
//! itself (`EQuery:Unknown asset pair`).
//! [Kraken ticker](https://docs.kraken.com/api/docs/rest-api/get-ticker-information)

use crate::{
    bybit_ticker::{Ticker, opt_decimal},
    http::{self, MAX_RESPONSE_BYTES},
    kraken::{error, pair},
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
const REST: Source = Source::new(Venue::Kraken, Transport::Rest);

/// Public Kraken REST origin.
#[derive(Clone)]
pub struct KrakenTickerEndpoints {
    /// HTTP origin serving `/0/public/Ticker`.
    pub rest: String,
}

impl Default for KrakenTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.kraken.com".into(),
        }
    }
}

/// Builds Kraken snapshots from the public ticker.
pub struct KrakenTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured endpoints.
    endpoints: KrakenTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl KrakenTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data with
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: KrakenTickerEndpoints,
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
        let alt = pair(instrument)?;
        let url = format!(
            "{}/0/public/Ticker",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[("pair", alt)]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let ticker = parse_ticker(reply.status, &reply.body)?;
        Ok(ticker.snapshot(instrument, REST, self.clock.now_ms()))
    }
}

impl SnapshotPort for KrakenTicker {
    /// Returns the polled ticker snapshot of `instrument`.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Returns item `index` of the array `name` of `row`, or `None` when the
/// array is missing, empty or shorter.
fn item<'a>(row: &'a Value, name: &str, index: usize) -> Option<&'a Value> {
    row.get(name)?.as_array()?.get(index)
}

/// Parses a ticker reply with HTTP `status` and `body`. Kraken's `error`
/// list maps throttles to RateLimited and an unknown pair to
/// NotFound; a result without a pair and other failures return
/// Unavailable.
pub(crate) fn parse_ticker(status: u16, body: &[u8]) -> Result<Ticker, MarketError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let errors: Vec<String> = reply
        .get("error")
        .and_then(Value::as_array)
        .map(|errors| {
            errors
                .iter()
                .map(|error| error.as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default();
    if !errors.is_empty() {
        // An unknown pair is an unlisted instrument, as Python reports it.
        return Err(match error(&errors) {
            MarketError::InvalidRequest(reason) => MarketError::NotFound(reason),
            other => other,
        });
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    let row = reply
        .get("result")
        .and_then(Value::as_object)
        .and_then(|result| {
            result
                .iter()
                .find(|(key, _)| key.as_str() != "last")
                .map(|(_, row)| row)
        })
        .ok_or(MarketError::Unavailable)?;
    Ok(Ticker {
        last: opt_decimal(item(row, "c", 0))?,
        best_bid: opt_decimal(item(row, "b", 0))?,
        best_ask: opt_decimal(item(row, "a", 0))?,
        volume_24h_base: opt_decimal(item(row, "v", 1))?,
        ..Ticker::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bybit_ticker::golden;

    /// Replays the Python goldens of `fixtures/snapshots/kraken/`.
    #[tokio::test]
    async fn replays_python_goldens() {
        golden::replay("kraken", |rest, clock| {
            KrakenTicker::new(KrakenTickerEndpoints { rest }, clock).unwrap()
        })
        .await;
    }

    /// Maps throttles and empty results, and rejects malformed pairs.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_ticker(200, br#"{"error":["EAPI:Rate limit exceeded"]}"#),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_ticker(200, br#"{"error":[],"result":{"last":1}}"#),
            Err(MarketError::Unavailable)
        ));
        assert!(pair(&"kraken:perp:XBTUSD".parse().unwrap()).is_err());
    }
}
