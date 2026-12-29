// SPDX-License-Identifier: MIT
//! `GET /v1/fundamentals`: the delayed fundamentals board of the frozen
//! contract — market cap and share counts, valuation ratios, growth and
//! margins — served from the Yahoo source when `JOSEPH_YAHOO_ENABLED` is
//! set and from deterministic synthetic rows in demo and fixture runs.
//!
//! The route answers one row per requested symbol, in request order: a
//! symbol the feed cannot serve is a row carrying `error`, never an HTTP
//! failure. Every figure is optional and stays `null` when the feed
//! publishes none — never zero, never fabricated — and growth and margins
//! are fractions (0.12 = 12%). The board is always labelled delayed and
//! never live. A batch the shared Yahoo throttle stopped entirely is a
//! 429 the caller retries; without a configured provider the route
//! answers its 503, naming the switch (the marketaux pattern).

use crate::api::{V1, auth::Authenticated, error::V1Error, snapshot::parse_instrument};
use axum::{
    Json, Router,
    extract::{FromRef, Query, State},
    http::StatusCode,
    routing::get,
};
use joseph_contracts::Instrument;
use joseph_market_core::MarketError;
use joseph_market_feeds::yahoo::{
    SOURCE,
    fundamentals::{Fundamentals, YahooFundamentals, synthetic},
    statements,
};
use rust_decimal::Decimal;
use serde::{
    Serialize,
    ser::{Error as SerError, Serializer},
};
use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
};

/// Largest fundamentals batch one request may name (the frozen contract's
/// bound, like the quote batch).
const MAX_SYMBOLS: usize = 50;

/// Provenance label of the demo board, as the demo venue labels its rows.
const DEMO_SOURCE: &str = "mock";

/// Message of the 503 the unconfigured board answers, naming the switch
/// (the marketaux pattern).
const NOT_CONFIGURED_MESSAGE: &str = "Yahoo fundamentals are not configured: set \
JOSEPH_YAHOO_ENABLED=true for the keyless, delayed board (Yahoo's terms allow \
personal, non-commercial use only)";

/// Where the delayed fundamentals board's rows come from. A keyed or
/// licensed provider would win over Yahoo here when one is configured.
pub enum FundamentalsSource {
    /// Yahoo's delayed quoteSummary board over the shared client.
    Yahoo(Arc<YahooFundamentals>),
    /// Deterministic synthetic rows for demo and fixture runs.
    Demo,
}

/// The fundamentals board behind `GET /v1/fundamentals`.
pub struct FundamentalsService {
    /// The row source of the board.
    source: FundamentalsSource,
}

impl FundamentalsService {
    /// Builds the Yahoo-served board over `board`.
    pub fn yahoo(board: Arc<YahooFundamentals>) -> Self {
        Self {
            source: FundamentalsSource::Yahoo(board),
        }
    }

    /// Builds the demo-served board of deterministic synthetic rows.
    pub fn demo() -> Self {
        Self {
            source: FundamentalsSource::Demo,
        }
    }

    /// Returns one result per requested instrument of the
    /// `request.financial` period history for `financial_id` and
    /// `period`: `(effective_ms, value)` points stepped by publication
    /// time. Demo mode serves deterministic synthetic points.
    pub async fn statement_history(
        &self,
        instruments: &[Instrument],
        financial_id: &str,
        period: &str,
        now_ms: u64,
    ) -> HashMap<Instrument, Result<Vec<(i64, f64)>, MarketError>> {
        match &self.source {
            FundamentalsSource::Yahoo(board) => {
                board
                    .statement_history(instruments, financial_id, period)
                    .await
            }
            FundamentalsSource::Demo => instruments
                .iter()
                .map(|instrument| {
                    (
                        instrument.clone(),
                        Ok(statements::synthetic_points(
                            instrument,
                            financial_id,
                            period,
                            now_ms,
                        )),
                    )
                })
                .collect(),
        }
    }

    /// Returns the provenance label of the board: the frozen contract's
    /// delayed Yahoo source, or the demo venue's bare `mock`.
    pub fn source_label(&self) -> String {
        match &self.source {
            FundamentalsSource::Yahoo(_) => SOURCE.to_string(),
            FundamentalsSource::Demo => DEMO_SOURCE.to_owned(),
        }
    }

    /// Returns one result per requested instrument, in the order asked:
    /// the cached or freshly fetched fundamentals, the per-symbol
    /// transport error, or the deterministic synthetic rows in demo mode.
    pub async fn fundamentals(
        &self,
        instruments: &[Instrument],
        now_ms: u64,
    ) -> HashMap<Instrument, Result<Fundamentals, MarketError>> {
        match &self.source {
            FundamentalsSource::Yahoo(board) => board.fundamentals(instruments).await,
            FundamentalsSource::Demo => instruments
                .iter()
                .map(|instrument| (instrument.clone(), Ok(synthetic(instrument, now_ms))))
                .collect(),
        }
    }
}

/// One optional figure on the wire: a JSON number written from the
/// decimal's exact text, or null when the feed published none. The frozen
/// contract types every figure `n|null`, never a decimal string.
struct Figure(Option<Decimal>);

impl Serialize for Figure {
    /// Writes the figure as a JSON number, or null.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Some(value) => match serde_json::Number::from_str(&value.to_string()) {
                Ok(number) => number.serialize(serializer),
                Err(_) => Err(SerError::custom("decimal is not JSON number text")),
            },
            None => serializer.serialize_none(),
        }
    }
}

/// One point of a `request.financial` period history: the value from
/// the fiscal period that became visible at `effective_ms`.
#[derive(Serialize)]
pub struct HistoryPoint {
    /// Publication time (or the conservative fallback) in UTC ms.
    effective_ms: i64,
    /// The period's value.
    value: f64,
}

/// One instrument's delayed fundamentals row, in the frozen contract's
/// field order. A value the feed does not publish stays `null`; a symbol
/// the feed cannot serve answers `error` instead of failing the request.
/// With `financial_id` and `period` the row additionally carries the
/// period `history` (additive; absent otherwise).
#[derive(Serialize)]
pub struct FundamentalsRow {
    /// Canonical Joseph instrument id of the row.
    instrument: String,
    /// Quote currency the feed published, empty when it published none.
    currency: String,
    /// Reporting currency of the financials, or null.
    financial_currency: Option<String>,
    /// Latest delayed price in `currency`.
    price: Figure,
    /// Market capitalization.
    market_cap: Figure,
    /// Shares outstanding.
    shares_outstanding: Figure,
    /// Floating shares.
    float_shares: Figure,
    /// Trailing price-to-earnings ratio.
    trailing_pe: Figure,
    /// Enterprise value.
    enterprise_value: Figure,
    /// Enterprise value over EBITDA.
    ev_ebitda: Figure,
    /// Earnings before interest, taxes, depreciation and amortization.
    ebitda: Figure,
    /// Latest annual revenue.
    revenue: Figure,
    /// Revenue growth as a fraction.
    revenue_growth: Figure,
    /// Gross margin as a fraction.
    gross_margin: Figure,
    /// EBITDA margin as a fraction.
    ebitda_margin: Figure,
    /// Operating margin as a fraction.
    operating_margin: Figure,
    /// Profit margin as a fraction.
    profit_margin: Figure,
    /// Latest annual net income.
    net_income: Figure,
    /// Observation time in UTC epoch milliseconds.
    as_of_ms: u64,
    /// Why the feed could not serve this symbol, or null.
    error: Option<String>,
    /// Period history when the request named a financial id and period.
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<Vec<HistoryPoint>>,
}

/// The delayed fundamentals board of one bounded request.
#[derive(Serialize)]
pub struct FundamentalsBoard {
    /// One row per requested symbol, in request order.
    fundamentals: Vec<FundamentalsRow>,
    /// Board creation time in UTC epoch milliseconds.
    as_of_ms: u64,
    /// Whether the prices are delayed: always, for this board.
    delayed: bool,
    /// Provenance label, fixed for the board's source.
    source: String,
}

/// Collects the repeated `symbol` parameters of the query in request
/// order, validating the frozen contract's bounds and deduplicating.
///
/// # Errors
///
/// Returns the FastAPI-shaped 422 when the batch is empty or over the
/// bound, or when a symbol is not a canonical instrument id.
fn collect_instruments(pairs: &[(String, String)]) -> Result<Vec<Instrument>, V1Error> {
    let symbols: Vec<&str> = pairs
        .iter()
        .filter(|(name, _)| name == "symbol")
        .map(|(_, value)| value.as_str())
        .collect();
    let mut error = V1Error::validation("The request is invalid.");
    let mut failed = false;
    if symbols.is_empty() {
        error = error.with_field("query.symbol", "Field required");
        failed = true;
    } else if symbols.len() > MAX_SYMBOLS {
        error = error.with_field(
            "query.symbol",
            format!(
                "List should have at most {MAX_SYMBOLS} items after validation, not {}",
                symbols.len()
            ),
        );
        failed = true;
    }
    if failed {
        return Err(error);
    }
    let mut seen = HashSet::new();
    let mut instruments = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let instrument = parse_instrument(symbol)?;
        if seen.insert(instrument.clone()) {
            instruments.push(instrument);
        }
    }
    Ok(instruments)
}

/// Returns whether the shared throttle stopped the whole batch: every
/// outcome failed with `RateLimited` and nothing was served.
fn fully_throttled(results: &HashMap<Instrument, Result<Fundamentals, MarketError>>) -> bool {
    !results.is_empty()
        && results
            .values()
            .all(|result| matches!(result, Err(MarketError::RateLimited)))
}

/// Builds one contract row from a symbol's batch outcome at board time
/// `now_ms`: the published figures with their observation time, or the
/// symbol's error with the board time and no figures.
fn row(
    instrument: &Instrument,
    result: Option<&Result<Fundamentals, MarketError>>,
    history: Option<&Result<Vec<(i64, f64)>, MarketError>>,
    now_ms: u64,
) -> FundamentalsRow {
    let (values, error) = match result {
        Some(Ok(values)) => (Some(values), None),
        Some(Err(error)) => (None, Some(error.to_string())),
        None => (None, Some(MarketError::Unavailable.to_string())),
    };
    FundamentalsRow {
        instrument: instrument.to_string(),
        currency: values
            .and_then(|values| values.currency.clone())
            .unwrap_or_default(),
        financial_currency: values.and_then(|values| values.financial_currency.clone()),
        price: Figure(values.and_then(|values| values.price)),
        market_cap: Figure(values.and_then(|values| values.market_cap)),
        shares_outstanding: Figure(values.and_then(|values| values.shares_outstanding)),
        float_shares: Figure(values.and_then(|values| values.float_shares)),
        trailing_pe: Figure(values.and_then(|values| values.trailing_pe)),
        enterprise_value: Figure(values.and_then(|values| values.enterprise_value)),
        ev_ebitda: Figure(values.and_then(|values| values.ev_ebitda)),
        ebitda: Figure(values.and_then(|values| values.ebitda)),
        revenue: Figure(values.and_then(|values| values.revenue)),
        revenue_growth: Figure(values.and_then(|values| values.revenue_growth)),
        gross_margin: Figure(values.and_then(|values| values.gross_margin)),
        ebitda_margin: Figure(values.and_then(|values| values.ebitda_margin)),
        operating_margin: Figure(values.and_then(|values| values.operating_margin)),
        profit_margin: Figure(values.and_then(|values| values.profit_margin)),
        net_income: Figure(values.and_then(|values| values.net_income)),
        as_of_ms: values.map_or(now_ms, |values| values.as_of_ms),
        error,
        history: history
            .and_then(|result| result.as_ref().ok())
            .map(|points| {
                points
                    .iter()
                    .map(|(effective_ms, value)| HistoryPoint {
                        effective_ms: *effective_ms,
                        value: *value,
                    })
                    .collect()
            }),
    }
}

/// Returns the 503 `VENUE_UNAVAILABLE` of the unconfigured board, naming
/// the switch (the marketaux pattern).
fn not_configured() -> V1Error {
    V1Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "VENUE_UNAVAILABLE",
        NOT_CONFIGURED_MESSAGE,
        false,
    )
}

/// Returns the fundamentals routes for a router whose state yields the
/// v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new().route("/v1/fundamentals", get(fundamentals))
}

/// `GET /v1/fundamentals`: the delayed fundamentals board
/// (`FundamentalsBoard`).
///
/// Every figure is optional and a symbol the feed cannot serve answers a
/// row carrying `error`, never a batch failure. A batch the shared
/// throttle stopped entirely is a 429 the caller retries.
pub async fn fundamentals(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<FundamentalsBoard>, V1Error> {
    let instruments = collect_instruments(&pairs)?;
    let service = v1.fundamentals.clone().ok_or_else(not_configured)?;
    let now_ms = v1.clock.now_ms();
    let financial_id = pairs
        .iter()
        .find(|(name, _)| name == "financial_id")
        .map(|(_, value)| value.clone());
    let period = pairs
        .iter()
        .find(|(name, _)| name == "period")
        .map(|(_, value)| value.clone());
    let histories = match (&financial_id, &period) {
        (None, None) => None,
        (Some(financial_id), Some(period)) => {
            let Some(spec) = statements::spec_for(financial_id) else {
                return Err(V1Error::validation("The request is invalid.")
                    .with_field("query.financial_id", "unknown financial id"));
            };
            if !matches!(period.as_str(), "FQ" | "FY" | "TTM") || spec.kind == "snapshot" {
                return Err(V1Error::validation("The request is invalid.")
                    .with_field("query.period", "period is not served for this financial id"));
            }
            Some(
                service
                    .statement_history(&instruments, financial_id, period, now_ms)
                    .await,
            )
        }
        _ => {
            return Err(V1Error::validation("The request is invalid.")
                .with_field("query.financial_id", "financial_id and period go together"));
        }
    };
    let results = service.fundamentals(&instruments, now_ms).await;
    if fully_throttled(&results) {
        return Err(V1Error::from(MarketError::RateLimited));
    }
    let rows = instruments
        .iter()
        .map(|instrument| {
            row(
                instrument,
                results.get(instrument),
                histories.as_ref().and_then(|h| h.get(instrument)),
                now_ms,
            )
        })
        .collect();
    Ok(Json(FundamentalsBoard {
        fundamentals: rows,
        as_of_ms: now_ms,
        delayed: true,
        source: service.source_label(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Validating the repeated symbol batch.
    #[test]
    fn validates_the_symbol_batch() {
        let error = collect_instruments(&[]).unwrap_err();
        assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.code(), "VALIDATION_FAILED");
        assert_eq!(error.message(), "The request is invalid.");
        assert_eq!(
            error.field_errors(),
            [("query.symbol".to_owned(), "Field required".to_owned())].as_slice()
        );
        let pairs: Vec<(String, String)> = (0..=MAX_SYMBOLS)
            .map(|index| ("symbol".to_owned(), format!("nasdaq:stock:SYM{index}")))
            .collect();
        let error = collect_instruments(&pairs).unwrap_err();
        assert_eq!(
            error.field_errors(),
            [(
                "query.symbol".to_owned(),
                "List should have at most 50 items after validation, not 51".to_owned()
            )]
            .as_slice()
        );
        let error =
            collect_instruments(&[("symbol".to_owned(), "not an id".to_owned())]).unwrap_err();
        assert_eq!(error.message(), "invalid instrument id: 'not an id'");
        let pairs = vec![
            ("symbol".to_owned(), "nasdaq:stock:AAPL".to_owned()),
            ("symbol".to_owned(), "nse:stock:RELIANCE".to_owned()),
            ("symbol".to_owned(), "nasdaq:stock:AAPL".to_owned()),
        ];
        let instruments = collect_instruments(&pairs).unwrap();
        assert_eq!(instruments.len(), 2);
        assert_eq!(instruments[0].to_string(), "nasdaq:stock:AAPL");
        assert_eq!(instruments[1].to_string(), "nse:stock:RELIANCE");
    }

    /// Mapping batch outcomes to contract rows.
    #[test]
    fn rows_carry_their_outcome() {
        let instrument: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let values = Fundamentals {
            currency: Some("USD".to_owned()),
            price: Some(Decimal::from_str("2852.66666667").unwrap()),
            market_cap: Some(Decimal::from_str("4000000000000").unwrap()),
            as_of_ms: 1_700_000_000_000,
            ..Fundamentals::default()
        };
        let served = row(&instrument, Some(&Ok(values)), None, 1_800_000_000_000);
        assert_eq!(served.instrument, "nasdaq:stock:AAPL");
        assert_eq!(served.currency, "USD");
        assert_eq!(served.as_of_ms, 1_700_000_000_000);
        assert!(served.error.is_none());
        // Figures are JSON numbers, never decimal strings.
        let json = serde_json::to_string(&served).unwrap();
        assert!(json.contains("\"price\":2852.66666667"));
        assert!(json.contains("\"market_cap\":4000000000000"));
        assert!(json.contains("\"revenue_growth\":null"));
        let failed = row(
            &instrument,
            Some(&Err(MarketError::NotFound("no board"))),
            None,
            1_800_000_000_000,
        );
        assert_eq!(failed.currency, "");
        assert_eq!(failed.error.as_deref(), Some("no board"));
        assert_eq!(failed.as_of_ms, 1_800_000_000_000);
        assert!(failed.market_cap.0.is_none());
        let missing = row(&instrument, None, None, 1_800_000_000_000);
        assert_eq!(missing.error.as_deref(), Some("venue data unavailable"));
    }

    /// A history request adds period points additively; errors stay
    /// error rows and the demo history is deterministic.
    #[tokio::test]
    async fn history_rows_are_additive_and_demo_is_deterministic() {
        let instrument: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let points = vec![(1_700_000_000_000, 100.0), (1_800_000_000_000, 120.0)];
        let served = row(
            &instrument,
            None,
            Some(&Ok(points.clone())),
            1_900_000_000_000,
        );
        let json = serde_json::to_string(&served).unwrap();
        assert!(json.contains("\"history\""));
        assert!(json.contains("\"effective_ms\":1700000000000"));
        assert_eq!(served.history.as_ref().unwrap().len(), 2);
        let plain = row(&instrument, None, None, 1_900_000_000_000);
        assert!(plain.history.is_none());
        let service = FundamentalsService::demo();
        let first = service
            .statement_history(
                std::slice::from_ref(&instrument),
                "TOTAL_REVENUE",
                "FQ",
                1_900_000_000_000,
            )
            .await;
        let again = service
            .statement_history(
                std::slice::from_ref(&instrument),
                "TOTAL_REVENUE",
                "FQ",
                1_900_000_000_000,
            )
            .await;
        assert_eq!(
            first[&instrument].as_ref().unwrap(),
            again[&instrument].as_ref().unwrap()
        );
        assert_eq!(first[&instrument].as_ref().unwrap().len(), 6);
    }

    /// The all-throttled batch decision and its 429.
    #[test]
    fn an_all_rate_limited_batch_is_a_429() {
        let instrument: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let mut results = HashMap::new();
        results.insert(instrument.clone(), Err(MarketError::RateLimited));
        assert!(fully_throttled(&results));
        results.insert(instrument, Ok(Fundamentals::default()));
        assert!(!fully_throttled(&results));
        assert!(!fully_throttled(&HashMap::new()));
        let error = V1Error::from(MarketError::RateLimited);
        assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(error.code(), "RATE_LIMITED");
    }

    /// The demo board is deterministic per symbol.
    #[tokio::test]
    async fn demo_rows_are_deterministic() {
        let service = FundamentalsService::demo();
        let first: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let second: Instrument = "nse:stock:RELIANCE".parse().unwrap();
        let now_ms = 1_795_277_530_000;
        let batch = service
            .fundamentals(&[first.clone(), second.clone()], now_ms)
            .await;
        let again = service
            .fundamentals(std::slice::from_ref(&first), now_ms)
            .await;
        assert_eq!(
            batch[&first].as_ref().unwrap(),
            again[&first].as_ref().unwrap()
        );
        assert_eq!(batch[&first].as_ref().unwrap().as_of_ms, now_ms);
        assert_ne!(
            batch[&first].as_ref().unwrap().market_cap,
            batch[&second].as_ref().unwrap().market_cap
        );
        assert_eq!(service.source_label(), "mock");
        assert!(NOT_CONFIGURED_MESSAGE.contains("JOSEPH_YAHOO_ENABLED"));
    }
}
