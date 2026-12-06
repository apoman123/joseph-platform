// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `GET /v1/calendars/{calendar_id}/sessions`: the contract `SessionList`
//! of an exchange calendar, with the Python route's validation, errors and
//! messages (`market_data/app/service.calendar_sessions`).
//!
//! The window `[from_ms, to_ms)` must be non-empty, non-negative and at
//! most 400 days; `24x7` never closes and lists no sessions. The calendars
//! are `joseph-market-core`'s (`XTAI`, `XNYS`, `USBOND` follow the Python
//! tables; `XNSE` exists only here, the Python service answers 404).

use super::error::{Params, V1Error, py_repr};
use axum::{
    Json,
    extract::{Path, Query},
};
use joseph_market_core::calendar::{ExchangeCalendar, USBOND, XNSE, XNYS, XTAI};
use serde_json::{Value, json};

/// Longest window in milliseconds (400 days), as in Python.
pub const MAX_SESSION_WINDOW_MS: i64 = 400 * 86_400_000;
/// Calendar ids in Python's error message order, then the Rust-only ones.
const CALENDAR_IDS: &str = "24x7, XTAI, XNYS, USBOND, XNSE";

/// Returns the calendar `id`: `Ok(None)` for `24x7`, an error for an
/// unknown (or wrongly cased) id.
fn calendar(id: &str) -> Result<Option<&'static ExchangeCalendar>, V1Error> {
    match id {
        "24x7" => Ok(None),
        "XTAI" => Ok(Some(&XTAI)),
        "XNYS" => Ok(Some(&XNYS)),
        "USBOND" => Ok(Some(&USBOND)),
        "XNSE" => Ok(Some(&XNSE)),
        other => Err(V1Error::not_found(format!(
            "unknown calendar {}; expected one of {CALENDAR_IDS}",
            py_repr(other)
        ))),
    }
}

/// Lists the sessions of `calendar_id` overlapping `[from_ms, to_ms)`.
///
/// # Errors
///
/// 422 for a missing, malformed or negative bound, an empty or reversed
/// window or one longer than 400 days; 404 for an unknown calendar.
pub async fn sessions(
    Path(calendar_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let _ = params.required("from_ms");
    let _ = params.required("to_ms");
    let from_ms = params.integer("from_ms", Some(0), None);
    let to_ms = params.integer("to_ms", Some(0), None);
    params.finish()?;
    let (Some(from_ms), Some(to_ms)) = (from_ms, to_ms) else {
        return Err(V1Error::validation("The request is invalid."));
    };
    let calendar = calendar(&calendar_id)?;
    if from_ms < 0 || to_ms <= from_ms {
        return Err(V1Error::validation(
            "to_ms must be after from_ms (both non-negative)",
        ));
    }
    if to_ms - from_ms > MAX_SESSION_WINDOW_MS {
        return Err(V1Error::validation(
            "session window exceeds 400 days; request shorter windows",
        ));
    }
    let listed: Vec<Value> = calendar
        .map(|calendar| {
            calendar
                .sessions(from_ms.unsigned_abs(), to_ms.unsigned_abs())
                .into_iter()
                .map(|session| {
                    json!({
                        "day": session.day.to_string(),
                        "open_ms": session.open_ms,
                        "close_ms": session.close_ms,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(json!({
        "calendar": calendar_id,
        "sessions": listed,
        "from_ms": from_ms,
        "to_ms": to_ms,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists sessions, refuses bad windows and unknown calendars with the
    /// Python codes and messages.
    #[tokio::test]
    async fn lists_sessions_with_python_validation() {
        let query = |pairs: &[(&str, &str)]| {
            Query(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect::<Vec<_>>(),
            )
        };
        // 2026-11-23 .. 2026-11-30 New York: Thanksgiving, then an early close.
        let Json(body) = sessions(
            Path("XNYS".into()),
            query(&[("from_ms", "1795410000000"), ("to_ms", "1796014800000")]),
        )
        .await
        .unwrap();
        let days: Vec<&str> = body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["day"].as_str().unwrap())
            .collect();
        assert_eq!(
            days,
            ["2026-11-23", "2026-11-24", "2026-11-25", "2026-11-27"]
        );
        let Json(none) = sessions(
            Path("24x7".into()),
            query(&[("from_ms", "0"), ("to_ms", "9")]),
        )
        .await
        .unwrap();
        assert_eq!(none["sessions"], json!([]));
        let unknown = sessions(
            Path("xnys".into()),
            query(&[("from_ms", "0"), ("to_ms", "9")]),
        )
        .await
        .unwrap_err();
        assert_eq!(unknown.code(), "NOT_FOUND");
        assert_eq!(
            unknown.message(),
            "unknown calendar 'xnys'; expected one of 24x7, XTAI, XNYS, USBOND, XNSE"
        );
        for bad in [
            vec![("from_ms", "5000"), ("to_ms", "5000")],
            vec![("from_ms", "9000"), ("to_ms", "5000")],
            vec![("from_ms", "-1"), ("to_ms", "5000")],
            vec![("from_ms", "5000")],
            vec![("from_ms", "0"), ("to_ms", "34646400000")],
        ] {
            let err = sessions(Path("XNYS".into()), query(&bad))
                .await
                .unwrap_err();
            assert_eq!(err.code(), "VALIDATION_FAILED", "{bad:?}");
        }
    }
}
