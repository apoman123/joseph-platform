// SPDX-License-Identifier: MIT
//! OKX v5 ticker snapshots, field for field as the Python adapter.
//!
//! One `GET /api/v5/market/ticker?instId=` per snapshot. The 24-hour change
//! is computed from `open24h` as Python does; `vol24h` and `volCcy24h` are
//! the spot base volume and quote turnover. USDT swaps use the same ticker,
//! where `vol24h` counts contracts and `volCcy24h` the base currency, so
//! their base volume is `volCcy24h` and their turnover stays empty (Python
//! serves no OKX swaps). Snapshots are labelled `POLL` and `okx.rest`.
//! Unlike Python, no catalog is loaded: OKX rejects an unlisted instrument
//! itself (code 51001).
//! [OKX ticker](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-ticker)

use crate::{
    bybit_ticker::{Ticker, change_pct, opt_decimal},
    http::{self, MAX_RESPONSE_BYTES},
    okx::inst_id,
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
const REST: Source = Source::new(Venue::Okx, Transport::Rest);

/// Public OKX REST origin.
#[derive(Clone)]
pub struct OkxTickerEndpoints {
    /// HTTP origin serving `/api/v5/market/ticker`.
    pub rest: String,
}

impl Default for OkxTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://www.okx.com".into(),
        }
    }
}

/// Builds OKX snapshots from the v5 ticker.
pub struct OkxTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured endpoints.
    endpoints: OkxTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl OkxTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data with
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: OkxTickerEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Fetches the ticker of `instrument` and converts it.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let (id, swap) = inst_id(instrument)?;
        let url = format!(
            "{}/api/v5/market/ticker",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[("instId", id)]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let ticker = parse_ticker(reply.status, &reply.body, swap)?;
        Ok(ticker.snapshot(instrument, REST, self.clock.now_ms()))
    }
}

impl SnapshotPort for OkxTicker {
    /// Returns the polled ticker snapshot of `instrument`.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Parses a ticker reply with HTTP `status` and `body`; `swap` selects the
/// swap volume fields. HTTP 429 or code 50011 return RateLimited, code
/// 51001 InvalidRequest, an empty `data` and other failures Unavailable.
pub(crate) fn parse_ticker(status: u16, body: &[u8], swap: bool) -> Result<Ticker, MarketError> {
    if status == 429 {
        return Err(MarketError::RateLimited);
    }
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply["code"].as_str() {
        Some("0") if status == 200 => {}
        Some("50011") => return Err(MarketError::RateLimited),
        Some("51001") => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let row = reply["data"]
        .as_array()
        .and_then(|rows| rows.first())
        .ok_or(MarketError::Unavailable)?;
    let field = |name: &str| opt_decimal(row.get(name));
    let last = field("last")?;
    let (volume, turnover) = if swap {
        (field("volCcy24h")?, None)
    } else {
        (field("vol24h")?, field("volCcy24h")?)
    };
    Ok(Ticker {
        last,
        best_bid: field("bidPx")?,
        best_ask: field("askPx")?,
        volume_24h_base: volume,
        turnover_24h_quote: turnover,
        change_24h_pct: change_pct(last, field("open24h")?),
        mark: None,
        index: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bybit_ticker::golden;

    /// Replays the Python goldens of `fixtures/snapshots/okx/`.
    #[tokio::test]
    async fn replays_python_goldens() {
        golden::replay("okx", |rest, clock| {
            OkxTicker::new(OkxTickerEndpoints { rest }, clock).unwrap()
        })
        .await;
    }

    /// Reads swap volumes in the base currency and maps failures.
    #[test]
    fn parses_swaps_and_failures() {
        let body = br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT-SWAP","last":"100","bidPx":"99.9","askPx":"100.1","open24h":"80","vol24h":"1234","volCcy24h":"12.34"}]}"#;
        let swap = parse_ticker(200, body, true).unwrap();
        assert_eq!(swap.volume_24h_base.unwrap().to_string(), "12.34");
        assert_eq!(swap.turnover_24h_quote, None);
        assert_eq!(swap.change_24h_pct.unwrap().normalize().to_string(), "25");
        let spot = parse_ticker(200, body, false).unwrap();
        assert_eq!(spot.volume_24h_base.unwrap().to_string(), "1234");
        assert!(matches!(
            parse_ticker(200, br#"{"code":"50011","msg":"x","data":[]}"#, false),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_ticker(200, br#"{"code":"0","msg":"","data":[]}"#, false),
            Err(MarketError::Unavailable)
        ));
        assert!(inst_id(&"okx:spot:BTC-USDT-SWAP".parse().unwrap()).is_err());
    }
}
