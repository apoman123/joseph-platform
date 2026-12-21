// SPDX-License-Identifier: MIT
//! The six market-intel routes: `GET /v1/news`, `GET /v1/news/sentiment`,
//! `GET /v1/options/chain`, `GET /v1/options/unusual-activity`,
//! `GET /v1/overview/bitcoin-pulse` and `GET /v1/quotes/extended-hours`
//! with the Python service's query validation, status codes and bodies.
//!
//! Every route requires a bearer token: the news routes spend the
//! Marketaux free-tier daily budget and the Alpaca routes spend the API
//! budget, so the Python composition mounts them behind its
//! `get_principal` dependency.

use super::models::{
    BitcoinPulse, ExtendedHoursQuote, NewsSummary, OptionChain, SentimentReport, UnusualActivity,
};
use super::news::{NOT_CONFIGURED_MESSAGE, NewsClient};
use super::pulse;
use super::us_markets::{UsMarketsService, venue_unavailable};
use crate::api::{V1, auth::Authenticated, error::V1Error};
use axum::{
    Json, Router,
    extract::{FromRef, Query, State},
    http::StatusCode,
    routing::get,
};
use std::sync::Arc;

/// Ticker-shaped news query text: letters, digits, `. : ^ _ -` (the
/// Python news router's `_SYMBOL_PATTERN`).
const NEWS_SYMBOL_PATTERN: &str = "^[A-Za-z0-9.:^_-]+$";
/// Ticker-shaped symbol text: letters, digits, `. _ -`, at most ten
/// characters; the adapter upper-cases it (the Python us-markets
/// router's `_SYMBOL_PATTERN`).
const US_SYMBOL_PATTERN: &str = "^[A-Za-z][A-Za-z0-9._-]{0,9}$";
/// An option expiration date in `YYYY-MM-DD` (the Python us-markets
/// router's `_EXPIRY_PATTERN`).
const EXPIRY_PATTERN: &str = r"^\d{4}-\d{2}-\d{2}$";
/// The news categories the Python `NewsCategory` literal accepts.
const CATEGORIES: [&str; 3] = ["crypto", "stocks", "all"];

/// Returns the market-intel routes for a router whose state yields the
/// v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/news", get(news))
        .route("/v1/news/sentiment", get(sentiment))
        .route("/v1/options/chain", get(option_chain))
        .route("/v1/options/unusual-activity", get(unusual_activity))
        .route("/v1/overview/bitcoin-pulse", get(bitcoin_pulse))
        .route("/v1/quotes/extended-hours", get(extended_hours))
}

/// `GET /v1/news`: the licensed news feed (`NewsSummary`).
pub async fn news(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<NewsSummary>, V1Error> {
    let mut params = IntelParams::new(pairs);
    let symbol = params.bounded_text("symbol", 16, NEWS_SYMBOL_PATTERN, is_news_symbol);
    let category = params.category("category", "stocks");
    let limit = params.integer("limit", Some(1), Some(50)).unwrap_or(10);
    params.finish()?;
    let client = news_client(&v1).ok_or_else(not_configured)?;
    Ok(Json(
        client.news(symbol.as_deref(), &category, limit).await?,
    ))
}

/// `GET /v1/news/sentiment`: the news-driven verdict (`SentimentReport`).
pub async fn sentiment(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<SentimentReport>, V1Error> {
    let mut params = IntelParams::new(pairs);
    let symbol = params.required_bounded_text("symbol", 16, NEWS_SYMBOL_PATTERN, is_news_symbol);
    let category = params.category("category", "all");
    params.finish()?;
    let client = news_client(&v1).ok_or_else(not_configured)?;
    let Some(symbol) = symbol else {
        // Unreachable: a missing required field already failed `finish`.
        return Err(V1Error::validation("The request is invalid."));
    };
    Ok(Json(client.sentiment(&symbol, &category).await?))
}

/// `GET /v1/options/chain`: one expiry's calls and puts (`OptionChain`).
pub async fn option_chain(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<OptionChain>, V1Error> {
    let mut params = IntelParams::new(pairs);
    let symbol = params.required_bounded_text("symbol", 10, US_SYMBOL_PATTERN, is_us_symbol);
    let expiry = params.bounded_text("expiry", 10, EXPIRY_PATTERN, is_expiry);
    params.finish()?;
    let service = us_markets_service(&v1)?;
    let Some(symbol) = symbol else {
        // Unreachable: a missing required field already failed `finish`.
        return Err(V1Error::validation("The request is invalid."));
    };
    Ok(Json(
        service.option_chain(&symbol, expiry.as_deref()).await?,
    ))
}

/// `GET /v1/options/unusual-activity`: the volume-over-open-interest
/// screen (`UnusualActivity`).
pub async fn unusual_activity(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<UnusualActivity>, V1Error> {
    let mut params = IntelParams::new(pairs);
    let symbol = params.required_bounded_text("symbol", 10, US_SYMBOL_PATTERN, is_us_symbol);
    let top_n = params.integer("top_n", Some(1), Some(50)).unwrap_or(10);
    let min_volume = params
        .integer("min_volume", Some(0), Some(1_000_000))
        .unwrap_or(100);
    let expiries = params.integer("expiries", Some(1), Some(12)).unwrap_or(4);
    params.finish()?;
    let service = us_markets_service(&v1)?;
    let Some(symbol) = symbol else {
        // Unreachable: a missing required field already failed `finish`.
        return Err(V1Error::validation("The request is invalid."));
    };
    Ok(Json(
        service
            .unusual_activity(&symbol, top_n, min_volume, expiries)
            .await?,
    ))
}

/// `GET /v1/overview/bitcoin-pulse`: the single-call Bitcoin pulse
/// (`BitcoinPulse`); upstream failures are listed in `errors`, so the
/// route never fails for a venue problem.
pub async fn bitcoin_pulse(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
) -> Json<BitcoinPulse> {
    let coins = v1
        .market_intel
        .as_ref()
        .and_then(|intel| intel.coins.clone());
    let pulse = pulse::build(
        v1.snapshots.as_ref(),
        v1.clock.as_ref(),
        v1.stale_after_ms,
        coins.as_deref(),
    )
    .await;
    Json(pulse)
}

/// `GET /v1/quotes/extended-hours`: the session prices
/// (`ExtendedHoursQuote`).
pub async fn extended_hours(
    State(v1): State<Arc<V1>>,
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<ExtendedHoursQuote>, V1Error> {
    let mut params = IntelParams::new(pairs);
    let symbol = params.required_bounded_text("symbol", 10, US_SYMBOL_PATTERN, is_us_symbol);
    params.finish()?;
    let service = us_markets_service(&v1)?;
    let Some(symbol) = symbol else {
        // Unreachable: a missing required field already failed `finish`.
        return Err(V1Error::validation("The request is invalid."));
    };
    Ok(Json(service.extended_hours(&symbol).await?))
}

/// Returns the licensed news client, or the missing-token 503.
fn news_client(v1: &V1) -> Option<Arc<NewsClient>> {
    v1.market_intel
        .as_ref()
        .and_then(|intel| intel.news.clone())
}

/// Returns the US reads, or the missing-venue 503.
fn us_markets_service(v1: &V1) -> Result<Arc<UsMarketsService>, V1Error> {
    v1.market_intel
        .as_ref()
        .and_then(|intel| intel.us_markets.clone())
        .ok_or_else(venue_unavailable)
}

/// The 503 `VENUE_UNAVAILABLE` of the missing Marketaux token.
fn not_configured() -> V1Error {
    V1Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "VENUE_UNAVAILABLE",
        NOT_CONFIGURED_MESSAGE,
        false,
    )
}

/// Query parameters with FastAPI's validation messages, extended with
/// the string constraints the market-intel routes declare.
///
/// The last value of a repeated parameter wins, and every invalid field
/// is collected before the request fails; within one string field the
/// length constraint is checked before the pattern, like pydantic.
pub struct IntelParams {
    /// Raw `(name, value)` pairs in request order.
    pairs: Vec<(String, String)>,
    /// Field errors found so far, named `query.{name}`.
    errors: Vec<(String, String)>,
}

impl IntelParams {
    /// Wraps the decoded query `pairs`.
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        Self {
            pairs,
            errors: Vec::new(),
        }
    }

    /// Returns the last raw value of parameter `name`, if present.
    fn text(&self, name: &str) -> Option<String> {
        self.pairs
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    /// Records `message` for query field `name`.
    fn fail(&mut self, name: &str, message: &str) {
        self.errors
            .push((format!("query.{name}"), message.to_owned()));
    }

    /// Returns required parameter `name`, recording `Field required`
    /// when absent.
    pub fn required(&mut self, name: &str) -> Option<String> {
        let value = self.text(name);
        if value.is_none() {
            self.fail(name, "Field required");
        }
        value
    }

    /// Returns optional parameter `name` within `max_len` characters
    /// matching `pattern`, recording the pydantic message of the first
    /// violated constraint.
    pub fn bounded_text(
        &mut self,
        name: &str,
        max_len: usize,
        pattern: &str,
        valid: fn(&str) -> bool,
    ) -> Option<String> {
        let value = self.text(name)?;
        self.bounded_value(name, max_len, pattern, valid, value)
    }

    /// Returns required parameter `name` within `max_len` characters
    /// matching `pattern`, recording `Field required` when absent.
    pub fn required_bounded_text(
        &mut self,
        name: &str,
        max_len: usize,
        pattern: &str,
        valid: fn(&str) -> bool,
    ) -> Option<String> {
        let value = self.required(name)?;
        self.bounded_value(name, max_len, pattern, valid, value)
    }

    /// Applies the length and pattern constraints of an existing value.
    fn bounded_value(
        &mut self,
        name: &str,
        max_len: usize,
        pattern: &str,
        valid: fn(&str) -> bool,
        value: String,
    ) -> Option<String> {
        if value.chars().count() > max_len {
            self.fail(
                name,
                &format!("String should have at most {max_len} characters"),
            );
            return None;
        }
        if !valid(&value) {
            self.fail(name, &format!("String should match pattern '{pattern}'"));
            return None;
        }
        Some(value)
    }

    /// Returns integer parameter `name` within the inclusive `min` and
    /// `max` bounds, recording FastAPI's message when it is invalid.
    pub fn integer(&mut self, name: &str, min: Option<i64>, max: Option<i64>) -> Option<i64> {
        let raw = self.text(name)?;
        let Ok(value) = raw.trim().parse::<i64>() else {
            self.fail(
                name,
                "Input should be a valid integer, unable to parse string as an integer",
            );
            return None;
        };
        if let Some(min) = min.filter(|min| value < *min) {
            self.fail(
                name,
                &format!("Input should be greater than or equal to {min}"),
            );
            return None;
        }
        if let Some(max) = max.filter(|max| value > *max) {
            self.fail(
                name,
                &format!("Input should be less than or equal to {max}"),
            );
            return None;
        }
        Some(value)
    }

    /// Returns the enum parameter `name`, defaulting when absent and
    /// recording the pydantic message of an unknown member.
    pub fn category(&mut self, name: &str, default: &str) -> String {
        match self.text(name) {
            None => default.to_owned(),
            Some(value) if CATEGORIES.contains(&value.as_str()) => value,
            Some(_) => {
                self.fail(name, "Input should be 'crypto', 'stocks' or 'all'");
                default.to_owned()
            }
        }
    }

    /// Returns the FastAPI `The request is invalid.` error when any
    /// field failed.
    pub fn finish(self) -> Result<(), V1Error> {
        if self.errors.is_empty() {
            return Ok(());
        }
        let mut error = V1Error::validation("The request is invalid.");
        for (field, message) in self.errors {
            error = error.with_field(field, message);
        }
        Err(error)
    }
}

/// Returns whether `value` matches the news ticker pattern
/// `^[A-Za-z0-9.:^_-]+$`.
fn is_news_symbol(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | ':' | '^' | '_' | '-'))
}

/// Returns whether `value` matches the US symbol pattern
/// `^[A-Za-z][A-Za-z0-9._-]{0,9}$`.
fn is_us_symbol(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    rest.len() <= 9
        && rest
            .iter()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// Returns whether `value` matches the expiration pattern
/// `^\d{4}-\d{2}-\d{2}$` (Unicode decimal digits, like Python's `\d`).
fn is_expiry(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() != 10 {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| chars[range].iter().all(|ch| ch.is_numeric());
    digits(0..4) && chars[4] == '-' && digits(5..7) && chars[7] == '-' && digits(8..10)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the Python query patterns.
    #[test]
    fn validates_query_patterns() {
        assert!(is_news_symbol("BRK.B"));
        assert!(is_news_symbol("BTC-USD"));
        assert!(!is_news_symbol("not a ticker!"));
        assert!(!is_news_symbol(""));
        assert!(is_us_symbol("SPY"));
        assert!(is_us_symbol("BRK-B"));
        assert!(!is_us_symbol("1bad"));
        assert!(!is_us_symbol("toolongsymbol"));
        assert!(is_expiry("2026-12-16"));
        assert!(!is_expiry("tomorrow"));
        assert!(!is_expiry("2026-12-1"));
    }

    /// Collects the field errors in declaration order.
    #[test]
    fn collects_field_errors() {
        let mut params = IntelParams::new(vec![
            ("symbol".to_owned(), "not a ticker!".to_owned()),
            ("limit".to_owned(), "0".to_owned()),
        ]);
        assert!(
            params
                .bounded_text("symbol", 16, NEWS_SYMBOL_PATTERN, is_news_symbol)
                .is_none()
        );
        assert!(params.integer("limit", Some(1), Some(50)).is_none());
        let error = params.finish().unwrap_err();
        assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.code(), "VALIDATION_FAILED");
    }
}
