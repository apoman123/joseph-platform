// SPDX-License-Identifier: AGPL-3.0-only
//! `GET /v1/candles`: the contract `CandleBatch` with the Python route's
//! parameter validation, error codes and messages.

use super::{
    V1,
    error::{Params, V1Error, py_repr},
    snapshot::parse_instrument,
};
use axum::{
    Json,
    extract::{Query, State},
};
use joseph_contracts::{CandleBatch, Timeframe};
use joseph_market_core::{HistoryQuery, Series};
use serde_json::Value;
use std::sync::Arc;

/// Largest number of bars in one batch.
const MAX_LIMIT: i64 = 5_000;

/// Parses the contract timeframe token `raw`, failing with Python's message.
pub fn parse_timeframe(raw: &str) -> Result<Timeframe, V1Error> {
    serde_json::from_value(Value::String(raw.to_owned()))
        .map_err(|_| V1Error::validation(format!("unsupported timeframe: {}", py_repr(raw))))
}

/// Returns `raw` when it is a contract `FeedMode`, or a 422 error naming the field.
pub fn parse_feed_mode(raw: Option<String>) -> Result<Option<String>, V1Error> {
    match raw.as_deref() {
        None | Some("") => Ok(None),
        Some("AUTO" | "NATIVE_WS" | "REST_POLL" | "EXTERNAL_VENDOR" | "REPLAY") => Ok(raw),
        Some(other) => Err(V1Error::validation(format!(
            "feed_mode has an unsupported value {}",
            py_repr(other)
        ))),
    }
}

/// Returns historical candles of `instrument_id` at `tf` within the optional
/// `from_ms`, `to_ms` and `limit` bounds, with provenance and gaps.
pub async fn candles(
    State(v1): State<Arc<V1>>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<CandleBatch>, V1Error> {
    let mut params = Params::new(pairs);
    let instrument = params.required("instrument_id");
    let timeframe = params.required("tf");
    let from_ms = params.integer("from_ms", None, None);
    let to_ms = params.integer("to_ms", None, None);
    let limit = params.integer("limit", None, None);
    let feed_mode = params.text("feed_mode");
    params.finish()?;
    let mode = parse_feed_mode(feed_mode)?;
    let instrument = parse_instrument(&instrument.unwrap_or_default())?;
    let timeframe = parse_timeframe(&timeframe.unwrap_or_default())?;
    if limit.is_some_and(|limit| !(1..=MAX_LIMIT).contains(&limit)) {
        return Err(V1Error::validation(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    v1.check_venue(instrument.venue())?;
    if let (Some(from), Some(to)) = (from_ms, to_ms)
        && to <= from
    {
        return Err(V1Error::validation("to_ms must be after from_ms"));
    }
    let bound = |value: Option<i64>| {
        value
            .map(|value| {
                u64::try_from(value).map_err(|_| V1Error::validation("invalid candle time range"))
            })
            .transpose()
    };
    let query = HistoryQuery {
        from_ms: bound(from_ms)?,
        to_ms: bound(to_ms)?,
        limit: limit.and_then(|limit| u64::try_from(limit).ok()),
    };
    if mode.as_deref() == Some("REPLAY") {
        return Err(V1Error::missing_data("no replay source configured"));
    }
    let series = Series {
        instrument,
        timeframe,
    };
    Ok(Json(v1.market.history(series, query).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses timeframes and feed modes with Python's error messages.
    #[test]
    fn validates_tokens_with_python_messages() {
        assert_eq!(parse_timeframe("1M").unwrap(), Timeframe::Month);
        assert_eq!(
            parse_timeframe("7m").unwrap_err().message(),
            "unsupported timeframe: '7m'"
        );
        assert_eq!(parse_feed_mode(Some(String::new())).unwrap(), None);
        assert_eq!(
            parse_feed_mode(Some("FAST".into())).unwrap_err().message(),
            "feed_mode has an unsupported value 'FAST'"
        );
    }
}
