// SPDX-License-Identifier: MIT
//! Market data port that dispatches each series to its venue and market-type provider.

use crate::{
    CandleCoverage, CandleStream, Capabilities, HistoryWindow, MarketDataPort, MarketError, Series,
    Span, Volume, price_basis::Factors,
};
use futures_util::future::{BoxFuture, ready};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, PriceAdjustment, Source, Transport, Venue,
};
use std::{collections::HashMap, sync::Arc};

/// Routes candle requests by venue and market type to registered providers.
/// Unregistered combinations are rejected as invalid requests.
#[derive(Clone, Default)]
pub struct MarketRouter {
    /// Provider serving each venue and market type.
    routes: HashMap<(Venue, MarketType), Arc<dyn MarketDataPort>>,
}

impl MarketRouter {
    /// Creates a router with no routes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the router with `provider` serving `venue` and `market_type`,
    /// replacing any earlier provider for that pair.
    pub fn route(
        mut self,
        venue: Venue,
        market_type: MarketType,
        provider: Arc<dyn MarketDataPort>,
    ) -> Self {
        self.routes.insert((venue, market_type), provider);
        self
    }

    /// Returns the registered venue and market-type pairs in sorted order.
    pub fn routes(&self) -> Vec<(Venue, MarketType)> {
        let mut routes: Vec<_> = self.routes.keys().copied().collect();
        routes.sort();
        routes
    }

    /// Returns the provider for `instrument` or InvalidRequest when none is registered.
    fn provider(&self, instrument: &Instrument) -> Result<&Arc<dyn MarketDataPort>, MarketError> {
        self.routes
            .get(&(instrument.venue(), instrument.market_type()))
            .ok_or(MarketError::InvalidRequest(
                "venue or market type is not served by the Rust slice",
            ))
    }
}

impl MarketDataPort for MarketRouter {
    /// Returns the routed provider's settle delay for `instrument`, or zero
    /// for an unrouted one.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.provider(instrument)
            .map_or(0, |provider| provider.settle_ms(instrument))
    }

    /// Returns the routed provider's capabilities for `instrument`.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.provider(instrument)?.capabilities(instrument)
    }

    /// Returns the routed provider's volume disclosure for `instrument`.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        self.provider(instrument)?.volume(instrument)
    }

    /// Returns the routed provider's validation of `series`.
    fn validate(&self, series: &Series) -> Result<Capabilities, MarketError> {
        self.provider(&series.instrument)?.validate(series)
    }

    /// Returns the routed provider's history provenance for `series`, or an
    /// unavailable REST label for an unrouted series.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.provider(&series.instrument).map_or_else(
            |_| {
                (
                    FeedState::Unavailable,
                    Source::new(series.instrument.venue(), Transport::Rest),
                )
            },
            |provider| provider.history_provenance(series),
        )
    }

    /// Validates `window.series` and forwards the history request.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        match self.validate(&window.series) {
            Ok(_) => match self.provider(&window.series.instrument) {
                Ok(provider) => provider.history(window),
                Err(err) => Box::pin(ready(Err(err))),
            },
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    /// Validates `series` and opens the routed provider's live stream.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        match self.validate(&series) {
            Ok(_) => match self.provider(&series.instrument) {
                Ok(provider) => provider.connect(series),
                Err(err) => Box::pin(ready(Err(err))),
            },
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    /// Validates `window.series` and forwards the coverage history request.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        match self.validate(&window.series) {
            Ok(_) => match self.provider(&window.series.instrument) {
                Ok(provider) => provider.history_coverage(window),
                Err(err) => Box::pin(ready(Err(err))),
            },
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    /// Returns the routed provider's closed-market spans of `series` in
    /// `[from_ms, to_ms)`, or None when the series is unrouted.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        self.provider(&series.instrument)
            .ok()?
            .closed_spans(series, from_ms, to_ms)
    }

    /// Returns the routed provider's price basis of `series`, RAW when unrouted.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        self.provider(&series.instrument)
            .map_or(PriceAdjustment::Raw, |provider| {
                provider.price_adjustment(series)
            })
    }

    /// Forwards the factor read for `instrument` in `[start_ms, end_ms)`.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.provider(instrument)
            .ok()?
            .price_basis(instrument, start_ms, end_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LiveMode;
    use joseph_contracts::Timeframe;
    use std::time::Duration;

    /// Provider that reports one venue as its history source.
    struct Labelled {
        /// Venue written into the provenance label.
        venue: Venue,
        /// Live mode reported in the capabilities.
        live: LiveMode,
    }

    impl MarketDataPort for Labelled {
        /// Serves one-minute and one-hour bars for any routed instrument.
        fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
            if instrument.venue_market_id().contains('/') {
                return Err(MarketError::InvalidRequest("bad market ID"));
            }
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute, Timeframe::Hour],
                history_page: 100,
                live: self.live,
            })
        }

        /// Labels history with the provider's venue.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::new(self.venue, Transport::Rest))
        }

        /// Returns no bars.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(ready(Ok(Vec::new())))
        }

        /// Fails because the test never streams.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(ready(Err(MarketError::Unavailable)))
        }
    }

    /// Builds a series for `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Dispatches by venue and market type and rejects anything unrouted.
    #[tokio::test]
    async fn dispatches_by_venue_and_market_type() {
        let router = MarketRouter::new()
            .route(
                Venue::Bybit,
                MarketType::Perp,
                Arc::new(Labelled {
                    venue: Venue::Bybit,
                    live: LiveMode::NativeWebSocket,
                }),
            )
            .route(
                Venue::Coinbase,
                MarketType::Spot,
                Arc::new(Labelled {
                    venue: Venue::Coinbase,
                    live: LiveMode::Polling {
                        interval: Duration::from_secs(5),
                    },
                }),
            );
        assert_eq!(
            router.routes(),
            [
                (Venue::Bybit, MarketType::Perp),
                (Venue::Coinbase, MarketType::Spot)
            ]
        );
        let bybit = series("bybit:perp:BTCUSDT", Timeframe::Minute);
        assert_eq!(
            router.history_provenance(&bybit).1.to_string(),
            "bybit.rest"
        );
        let coinbase = series("coinbase:spot:BTC-USD", Timeframe::Hour);
        assert!(matches!(
            router.validate(&coinbase).unwrap().live,
            LiveMode::Polling { .. }
        ));
        assert_eq!(
            router.volume(&coinbase.instrument).unwrap(),
            Volume::Reported
        );
        for rejected in [
            series("bybit:spot:S_BTCUSDT", Timeframe::Minute),
            series("kraken:spot:XBTUSD", Timeframe::Minute),
            series("bybit:perp:BTCUSDT", Timeframe::Week),
            series("coinbase:spot:BTC/USD", Timeframe::Minute),
        ] {
            assert!(matches!(
                router.validate(&rejected),
                Err(MarketError::InvalidRequest(_))
            ));
            if rejected.instrument.venue() == Venue::Kraken {
                assert!(router.volume(&rejected.instrument).is_err());
            }
            let window = HistoryWindow {
                series: rejected.clone(),
                from_ms: 0,
                to_ms: 60_000,
                limit: 1,
            };
            assert!(matches!(
                router.history(window).await,
                Err(MarketError::InvalidRequest(_))
            ));
            assert!(matches!(
                router.connect(rejected).await,
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert!(
            router
                .history(HistoryWindow {
                    series: bybit,
                    from_ms: 0,
                    to_ms: 60_000,
                    limit: 1,
                })
                .await
                .unwrap()
                .is_empty()
        );
    }
}
