// SPDX-License-Identifier: MIT
//! The US options and extended-hours service: the thin Rust layer the
//! Python `us_markets.UsMarketsService` plays over the shared Alpaca
//! reads. Without an enabled US exchange venue (DEMO mode, or absent
//! `JOSEPH_ALPACA_KEY_ID`/`JOSEPH_ALPACA_SECRET_KEY`) the routes answer
//! [`venue_unavailable`] instead.

use super::alpaca::{AlpacaFeed, AlpacaHttp};
use super::num::ny_date;
use crate::api::error::V1Error;
use axum::http::StatusCode;
use jiff::civil::Date;
use joseph_market_core::Clock;
use std::sync::Arc;

/// The 503 message of the missing US venue, naming the environment
/// variables (the Python `UsMarketsService._reads`).
pub const US_VENUE_MESSAGE: &str = "US options and extended hours need an enabled US \
exchange venue (nasdaq, nyse or cboe) with Alpaca keys (JOSEPH_ALPACA_KEY_ID and \
JOSEPH_ALPACA_SECRET_KEY)";

/// Returns the 503 `VENUE_UNAVAILABLE` of a deployment without an
/// enabled US exchange venue; never retryable (setting the keys is an
/// operator action).
pub fn venue_unavailable() -> V1Error {
    V1Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "VENUE_UNAVAILABLE",
        US_VENUE_MESSAGE,
        false,
    )
}

/// Alpaca reads of US options chains and extended-hours prices (the
/// Python `UsMarketsService`): the shared source (HTTP seam, clock and
/// feed selection) behind the three adapter callables.
pub struct UsMarketsService {
    pub(crate) http: Arc<dyn AlpacaHttp>,
    pub(crate) clock: Arc<dyn Clock>,
    feed: AlpacaFeed,
}

impl UsMarketsService {
    /// Binds the Alpaca reads.
    pub fn new(http: Arc<dyn AlpacaHttp>, clock: Arc<dyn Clock>, feed: AlpacaFeed) -> Self {
        Self { http, clock, feed }
    }

    /// Returns the configured data feed.
    pub const fn feed(&self) -> AlpacaFeed {
        self.feed
    }

    /// Returns the New York date of the service clock (the Python
    /// `stamps.ny_date`).
    pub fn today(&self) -> Date {
        ny_date(self.clock.now_ms()).expect("valid service clock")
    }

    /// The feed of the underlying snapshots: the delayed consolidated
    /// tape when configured, the configuration's REST feed otherwise.
    pub fn underlying_feed(&self) -> &'static str {
        if self.feed == AlpacaFeed::DelayedSip {
            "delayed_sip"
        } else {
            self.feed.rest_feed()
        }
    }
}
