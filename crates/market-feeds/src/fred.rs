// SPDX-License-Identifier: AGPL-3.0-only
//! FRED daily Treasury yield observations under `treasury:rate:FRED_*` IDs.
//!
//! FRED series are separate instruments from the Treasury par yield curve:
//! `treasury:rate:FRED_DGS10` never silently replaces `UST10Y`. Only the
//! whitelisted [`SERIES`] are served, from `GET /fred/series/observations`
//! with the free API key (`JOSEPH_FRED_API_KEY` or its `_FILE` path, read on
//! every request). Daily observations sit on the USBOND session calendar;
//! a `.` value means FRED has no observation and no bar is invented. Weekly
//! and monthly bars are aggregated from the daily ones. No intraday bar is
//! inferred. [FRED observations](https://fred.stlouisfed.org/docs/api/fred/series_observations.html)

use crate::{
    credentials::Secret,
    exact_decimal,
    http::{self, client},
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Provider, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    Clock, MarketError, Series,
    calendar::USBOND,
    coverage::clip_range,
    session_bars::{BarReceipt, BarValues, aggregate, session_candle},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::sync::Arc;

/// Provenance label of FRED observations.
pub const SOURCE: Source = Source::provider(Provider::Fred, Transport::Rest);
/// Prefix of FRED series IDs within the Treasury venue.
const PREFIX: &str = "FRED_";
/// Largest observations response accepted.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Message returned while no FRED key is configured.
const MISSING_KEY: &str =
    "configure JOSEPH_FRED_API_KEY (or JOSEPH_FRED_API_KEY_FILE) to read FRED series";

/// Whitelisted FRED series codes and their descriptions.
pub const SERIES: [(&str, &str); 13] = [
    ("DGS1MO", "1-month constant-maturity Treasury yield"),
    ("DGS3MO", "3-month constant-maturity Treasury yield"),
    ("DGS6MO", "6-month constant-maturity Treasury yield"),
    ("DGS1", "1-year constant-maturity Treasury yield"),
    ("DGS2", "2-year constant-maturity Treasury yield"),
    ("DGS5", "5-year constant-maturity Treasury yield"),
    ("DGS10", "10-year constant-maturity Treasury yield"),
    ("DGS20", "20-year constant-maturity Treasury yield"),
    ("DGS30", "30-year constant-maturity Treasury yield"),
    ("T10Y2Y", "10-year minus 2-year Treasury yield spread"),
    ("T10Y3M", "10-year minus 3-month Treasury yield spread"),
    ("DFII10", "10-year inflation-indexed Treasury yield"),
    ("T10YIE", "10-year breakeven inflation rate"),
];

/// Public FRED REST origin.
pub struct FredEndpoints {
    /// HTTP origin serving `/fred/series/observations`.
    pub rest: String,
}

impl Default for FredEndpoints {
    /// Uses the production FRED API origin.
    fn default() -> Self {
        Self {
            rest: "https://api.stlouisfed.org".into(),
        }
    }
}

/// Reads whitelisted FRED daily observations for Treasury rate charts.
pub struct Fred {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured FRED origin.
    endpoints: FredEndpoints,
    /// API key, None when FRED is not configured.
    api_key: Option<Secret>,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

/// Returns whether `instrument` is a Treasury rate in the `FRED_` namespace.
pub(crate) fn is_fred(instrument: &Instrument) -> bool {
    instrument.venue() == Venue::Treasury
        && instrument.market_type() == MarketType::Rate
        && instrument.venue_market_id().starts_with(PREFIX)
}

/// Returns the whitelisted FRED series code of `instrument`, or None for
/// another ID or an unlisted code.
pub fn series_id(instrument: &Instrument) -> Option<&'static str> {
    if !is_fred(instrument) {
        return None;
    }
    let code = instrument.venue_market_id().strip_prefix(PREFIX)?;
    SERIES
        .iter()
        .find(|(listed, _)| *listed == code)
        .map(|(listed, _)| *listed)
}

/// FRED observations response.
#[derive(Deserialize)]
struct Observations {
    /// Dated observations in ascending order.
    observations: Vec<Observation>,
}

/// One dated FRED observation.
#[derive(Deserialize)]
struct Observation {
    /// ISO observation date.
    date: String,
    /// Decimal value as text, or `.` when missing.
    value: Option<String>,
}

/// Returns the UTC civil date of epoch `ms`.
fn utc_date(ms: u64) -> Result<Date, MarketError> {
    let ms =
        i64::try_from(ms).map_err(|_| MarketError::InvalidRequest("invalid candle time range"))?;
    Timestamp::from_millisecond(ms)
        .map(|time| time.to_zoned(TimeZone::UTC).date())
        .map_err(|_| MarketError::InvalidRequest("invalid candle time range"))
}

/// Converts the observations `body` of `series` to daily USBOND bars at
/// receipt time `now_ms`, skipping missing values and non-session dates.
/// Returns Unavailable for a malformed body or value.
fn parse_observations(
    body: &[u8],
    series: &Series,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let parsed: Observations =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let daily = Series {
        instrument: series.instrument.clone(),
        timeframe: Timeframe::Day,
    };
    let mut bars = Vec::new();
    for row in parsed.observations {
        let Some(value) = row.value.filter(|value| value != ".") else {
            continue;
        };
        let day: Date = row.date.parse().map_err(|_| MarketError::Unavailable)?;
        let Some(session) = USBOND.session(day) else {
            continue;
        };
        let rate = exact_decimal(&value)?;
        bars.push(session_candle(
            &USBOND,
            &daily,
            session.open_ms,
            BarValues::ohlcv(rate, rate, rate, rate, Decimal::ZERO),
            BarReceipt {
                source: SOURCE,
                feed_state: FeedState::Live,
                now_ms,
                is_final: Some(true),
            },
        )?);
    }
    Ok(bars)
}

impl Fred {
    /// Builds a FRED reader for `endpoints` with the optional `api_key`,
    /// timestamping data with `clock`. Returns Unavailable if the HTTP client
    /// cannot initialize; no request is made.
    pub fn new(
        endpoints: FredEndpoints,
        api_key: Option<Secret>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: client()?,
            endpoints,
            api_key,
            clock,
        })
    }

    /// Returns whether an API key is configured.
    pub(crate) fn configured(&self) -> bool {
        self.api_key.is_some()
    }

    /// Fetches the daily observations of `series` for `[start_ms, end_ms)`
    /// and aggregates weekly or monthly bars, keeping the newest `limit`.
    /// Returns InvalidRequest for an unlisted series or an intraday
    /// timeframe, NotConfigured without a usable key, and Unavailable or
    /// RateLimited for provider failures.
    pub(crate) async fn fetch(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<Vec<Candle>, MarketError> {
        let code = series_id(&series.instrument)
            .ok_or(MarketError::InvalidRequest("unknown FRED series"))?;
        let timeframe = series.timeframe;
        if !matches!(
            timeframe,
            Timeframe::Day | Timeframe::Week | Timeframe::Month
        ) {
            return Err(MarketError::InvalidRequest(
                "FRED observations are daily only",
            ));
        }
        let key = self
            .api_key
            .as_ref()
            .ok_or(MarketError::NotConfigured(MISSING_KEY))?
            .read(MISSING_KEY)
            .await?;
        if end_ms <= start_ms {
            return Ok(Vec::new());
        }
        let now = self.clock.now_ms();
        let grid_start = USBOND.floor(timeframe, start_ms).unwrap_or(start_ms);
        let from_day = utc_date(grid_start.min(start_ms))?;
        let to_day = utc_date((end_ms - 1).min(now))?;
        if from_day > to_day {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/fred/series/observations",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("series_id", code.to_owned()),
            ("api_key", key),
            ("file_type", "json".to_owned()),
            ("observation_start", from_day.to_string()),
            ("observation_end", to_day.to_string()),
            ("sort_order", "asc".to_owned()),
            ("limit", "100000".to_owned()),
        ]);
        let reply = http::send(request, MAX_BODY_BYTES).await?;
        match reply.status {
            200 => {}
            401 | 403 => {
                return Err(MarketError::NotConfigured(
                    "FRED rejected JOSEPH_FRED_API_KEY; check the key",
                ));
            }
            _ => return Err(MarketError::Unavailable),
        }
        let now = self.clock.now_ms();
        let mut bars = parse_observations(&reply.body, series, now)?;
        if timeframe != Timeframe::Day {
            let covered = bars.iter().map(|bar| bar.end_ms).max().unwrap_or(0);
            bars = aggregate(&bars, &USBOND, timeframe, now, covered, Some(SOURCE))?;
        }
        Ok(clip_range(bars, start_ms, end_ms, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use serde_json::{Value, json};
    use std::{collections::HashMap, sync::Mutex};

    /// 2026-11-26 00:00 UTC.
    const NOW: u64 = 1_795_651_200_000;
    /// 2026-11-23 00:00 UTC.
    const START: u64 = 1_795_392_000_000;

    /// Fixed clock at `NOW`.
    struct FixedClock;

    impl Clock for FixedClock {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            NOW
        }
    }

    /// Returns the DGS10 series at `timeframe`.
    fn dgs10(timeframe: Timeframe) -> Series {
        Series {
            instrument: "treasury:rate:FRED_DGS10".parse().unwrap(),
            timeframe,
        }
    }

    /// Serves two values and one missing observation, recording each query.
    async fn serve(
        requests: Arc<Mutex<Vec<HashMap<String, String>>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/fred/series/observations",
            get(move |Query(query): Query<HashMap<String, String>>| {
                let requests = requests.clone();
                async move {
                    requests.lock().unwrap().push(query);
                    Json::<Value>(json!({"observations": [
                        {"date": "2026-11-23", "value": "4.10"},
                        {"date": "2026-11-24", "value": "."},
                        {"date": "2026-11-25", "value": "4.20"}
                    ]}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Preserves FRED provenance and never invents a bar for a missing day.
    #[tokio::test]
    async fn daily_observations_skip_missing_values() {
        let requests = Arc::default();
        let (origin, server) = serve(Arc::clone(&requests)).await;
        let fred = Fred::new(
            FredEndpoints { rest: origin },
            Some(Secret::Value("fred-test-key".into())),
            Arc::new(FixedClock),
        )
        .unwrap();
        let rows = fred
            .fetch(&dgs10(Timeframe::Day), START, NOW, None)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.close).collect::<Vec<_>>(),
            [Decimal::new(41, 1), Decimal::new(42, 1)]
        );
        assert!(rows.iter().all(|row| row.source.to_string() == "fred.rest"));
        assert!(
            rows.iter()
                .all(|row| row.base_volume.is_zero() && row.is_final)
        );
        assert_eq!(
            rows[0].start_ms,
            USBOND
                .session("2026-11-23".parse().unwrap())
                .unwrap()
                .open_ms
        );
        {
            let seen = requests.lock().unwrap();
            assert_eq!(seen[0]["series_id"], "DGS10");
            assert_eq!(seen[0]["file_type"], "json");
            assert_eq!(seen[0]["api_key"], "fred-test-key");
            // The Monday 00:00 UTC start floors to Friday's session, as in Python.
            assert_eq!(seen[0]["observation_start"], "2026-11-20");
            assert_eq!(seen[0]["observation_end"], "2026-11-25");
        }
        let weeks = fred
            .fetch(&dgs10(Timeframe::Week), START, NOW, None)
            .await
            .unwrap();
        assert_eq!(weeks.len(), 1);
        assert_eq!(
            (weeks[0].open, weeks[0].close),
            (Decimal::new(41, 1), Decimal::new(42, 1))
        );
        assert!(matches!(
            fred.fetch(&dgs10(Timeframe::Hour), START, NOW, None).await,
            Err(MarketError::InvalidRequest(
                "FRED observations are daily only"
            ))
        ));
        server.abort();
    }

    /// Keeps FRED series distinct from the par yields and refuses unlisted codes.
    #[test]
    fn series_are_whitelisted_and_namespaced() {
        let parse = |text: &str| text.parse::<Instrument>().unwrap();
        assert_eq!(series_id(&parse("treasury:rate:FRED_DGS10")), Some("DGS10"));
        assert_eq!(
            series_id(&parse("treasury:rate:FRED_T10YIE")),
            Some("T10YIE")
        );
        assert_eq!(series_id(&parse("treasury:rate:UST10Y")), None);
        assert_eq!(series_id(&parse("treasury:rate:FRED_SP500")), None);
        assert!(is_fred(&parse("treasury:rate:FRED_SP500")));
        assert!(!is_fred(&parse("binance:spot:FRED_X")));
    }

    /// Requires a key, without contacting FRED, and rejects malformed bodies.
    #[tokio::test]
    async fn requires_a_key_and_well_formed_observations() {
        let fred = Fred::new(FredEndpoints::default(), None, Arc::new(FixedClock)).unwrap();
        assert!(!fred.configured());
        assert!(matches!(
            fred.fetch(&dgs10(Timeframe::Day), START, NOW, None).await,
            Err(MarketError::NotConfigured(MISSING_KEY))
        ));
        let series = dgs10(Timeframe::Day);
        for body in [
            &b"{}"[..],
            b"{\"observations\": [{\"date\": \"2026-11-23\", \"value\": \"abc\"}]}",
            b"<html>",
        ] {
            assert!(matches!(
                parse_observations(body, &series, NOW),
                Err(MarketError::Unavailable)
            ));
        }
        let weekend = br#"{"observations": [{"date": "2026-11-22", "value": "4.0"}, {"date": "2026-11-20", "value": null}]}"#;
        assert!(
            parse_observations(weekend, &series, NOW)
                .unwrap()
                .is_empty()
        );
    }
}
