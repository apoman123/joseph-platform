// SPDX-License-Identifier: MIT
//! US Treasury par and par real yield series from the published tenors, as
//! the Python adapter's `_load_instruments` lists them: the 19 tenors need
//! no request, and the whitelisted FRED series join the list only when an
//! API key is configured. Rate series are non-tradable reference quotes:
//! percent-quoted, `UNKNOWN` status, `BOND` asset class, on the USBOND
//! calendar Python's `calendar_code` maps the venue to.

use super::VenueListing;
use crate::{fred, treasury};
use futures_util::future::BoxFuture;
use joseph_contracts::Venue;
use joseph_market_core::{Clock, MarketError};
use serde_json::{Value, json};
use std::sync::Arc;

/// Session calendar of every Treasury rate series (Python `calendar_code`).
const CALENDAR: &str = "USBOND";
/// Provenance of the par yield curve CSVs.
const CURVE_SOURCE: &str = "treasury.csv";
/// Provenance of the FRED daily observations.
const FRED_SOURCE: &str = "fred.rest";
/// Minimum price increment of a rate quote, as Python's `_TICK`.
const TICK: &str = "0.01";

/// Returns the contract `Instrument` body of one non-tradable rate series
/// `code` displayed as `display` and named `name` from `source`, fetched
/// at `now_ms`, as Python's `Instrument.to_contract` writes a rate listing.
fn body(code: &str, display: &str, name: &str, source: &'static str, now_ms: u64) -> Value {
    json!({
        "instrument_id": format!("treasury:rate:{code}"),
        "key": {
            "venue": Venue::Treasury.as_str(),
            "market_type": "rate",
            "venue_market_id": code,
            "canonical_base": code,
            "quote": "PCT",
            "settlement": "USD",
            "instrument_version": 1,
        },
        "display_symbol": display,
        "tick_size": TICK,
        "lot_size": "1",
        "min_qty": "0",
        "max_qty": null,
        "min_notional": null,
        "contract_multiplier": "1",
        "linear": true,
        "status": "UNKNOWN",
        "funding_interval_hours": null,
        "max_leverage": null,
        "asset_class": "BOND",
        "source": source,
        "as_of_ms": now_ms,
        "calendar": CALENDAR,
        "listing_exchange": null,
        "tick_ladder": [],
        "price_limit_pct": null,
        "board_lot": null,
        "name": name,
        "local_name": null,
    })
}

/// Lists the published Treasury rate series; no request is needed.
pub struct TreasuryListing {
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
    /// Whether the FRED series are listed, as Python lists them only with
    /// a configured key.
    fred: bool,
}

impl TreasuryListing {
    /// Builds the listing stamping fetch times with `clock`, listing the
    /// whitelisted FRED series when `fred` is set.
    pub fn new(clock: Arc<dyn Clock>, fred: bool) -> Self {
        Self { clock, fred }
    }
}

impl VenueListing for TreasuryListing {
    /// Returns Treasury.
    fn venue(&self) -> Venue {
        Venue::Treasury
    }

    /// Lists the tenors and, with a FRED key, the whitelisted FRED series.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        let now_ms = self.clock.now_ms();
        let mut bodies: Vec<Value> = treasury::TENORS
            .iter()
            .map(|tenor| {
                body(
                    tenor.code,
                    tenor.code,
                    &format!("US Treasury {}", tenor.name),
                    CURVE_SOURCE,
                    now_ms,
                )
            })
            .collect();
        if self.fred {
            bodies.extend(fred::SERIES.iter().map(|(code, name)| {
                body(
                    &format!("FRED_{code}"),
                    code,
                    &format!("FRED {name}"),
                    FRED_SOURCE,
                    now_ms,
                )
            }));
        }
        Box::pin(async move { Ok(bodies) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_market_core::Clock;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Fixed test clock.
    struct Fixed(AtomicU64);

    impl Clock for Fixed {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Builds the listing at 1,000 milliseconds.
    fn listing(fred: bool) -> TreasuryListing {
        TreasuryListing::new(Arc::new(Fixed(AtomicU64::new(1_000))), fred)
    }

    /// Lists the 19 published tenors as non-tradable USBOND rate series.
    #[tokio::test]
    async fn lists_the_published_tenors() {
        let bodies = listing(false).list().await.unwrap();
        assert_eq!(bodies.len(), treasury::TENORS.len());
        assert_eq!(bodies.len(), 19);
        // Every ID lies within the contract alphabet, `UST1.5M` included.
        for value in &bodies {
            let id = value["instrument_id"].as_str().unwrap();
            assert!(id.parse::<joseph_contracts::Instrument>().is_ok(), "{id}");
        }
        let ust10y = bodies
            .iter()
            .find(|value| value["instrument_id"] == "treasury:rate:UST10Y")
            .expect("the 10-year par yield");
        assert_eq!(ust10y["key"]["canonical_base"], "UST10Y");
        assert_eq!(ust10y["key"]["quote"], "PCT");
        assert_eq!(ust10y["key"]["settlement"], "USD");
        assert_eq!(ust10y["display_symbol"], "UST10Y");
        assert_eq!(ust10y["tick_size"], "0.01");
        assert_eq!(ust10y["min_qty"], "0");
        assert_eq!(ust10y["status"], "UNKNOWN");
        assert_eq!(ust10y["asset_class"], "BOND");
        assert_eq!(ust10y["source"], "treasury.csv");
        assert_eq!(ust10y["calendar"], "USBOND");
        assert_eq!(ust10y["name"], "US Treasury 10-year par yield");
        assert_eq!(ust10y["as_of_ms"], 1_000);
        // The 6-week tenor keeps its dotted native ID.
        assert!(
            bodies
                .iter()
                .any(|value| { value["instrument_id"] == "treasury:rate:UST1.5M" })
        );
    }

    /// Lists the whitelisted FRED series only with a configured key.
    #[tokio::test]
    async fn lists_fred_series_with_a_key() {
        assert!(listing(false).list().await.unwrap().iter().all(|value| {
            !value["instrument_id"]
                .as_str()
                .unwrap()
                .starts_with("treasury:rate:FRED_")
        }));
        let bodies = listing(true).list().await.unwrap();
        assert_eq!(bodies.len(), 19 + fred::SERIES.len());
        let dgs10 = bodies
            .iter()
            .find(|value| value["instrument_id"] == "treasury:rate:FRED_DGS10")
            .expect("the 10-year constant-maturity yield");
        assert_eq!(dgs10["key"]["canonical_base"], "FRED_DGS10");
        assert_eq!(dgs10["display_symbol"], "DGS10");
        assert_eq!(
            dgs10["name"],
            "FRED 10-year constant-maturity Treasury yield"
        );
        assert_eq!(dgs10["source"], "fred.rest");
        assert_eq!(dgs10["calendar"], "USBOND");
        for value in &bodies {
            let id = value["instrument_id"].as_str().unwrap();
            assert!(id.parse::<joseph_contracts::Instrument>().is_ok(), "{id}");
        }
    }
}
