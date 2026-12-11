// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/terminal/workspaces`: each user's Terminal workspace set, as the
//! Python service serves it (`api/routers/workspaces.py` and
//! `workspaces/service.py`) on the same table, with the same checks in the
//! same order, field errors and status codes. Both routes require a bearer
//! token; a set belongs to one `(tenant_id, user_id)`.
//!
//! The Terminal owns the set's format, so a `PUT` body is checked only in
//! outline: at most 4 MiB and 64 levels of nesting, a JSON object (finite
//! numbers, no unpaired surrogates) whose `workspace_set` is an object with
//! an integer `schema_version` of at least 1 and 1 to 50 `workspaces`
//! objects. The set is stored as sent with insignificant whitespace
//! removed, so its members keep their order.

use super::{V1, auth::Authenticated, error::V1Error};
use axum::{
    Router,
    body::Body,
    extract::{FromRef, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use joseph_market_store::{WorkspaceSetRow, WorkspaceStore};
use serde_json::{Value, value::RawValue};
use std::{collections::HashMap, sync::Arc};

/// Largest accepted `PUT` body, in bytes (4 MiB).
pub const MAX_BODY_BYTES: usize = 4_194_304;
/// Deepest accepted nesting of arrays and objects in a `PUT` body.
pub const MAX_DEPTH: usize = 64;
/// Most workspaces one set may hold.
pub const MAX_WORKSPACES: usize = 50;

/// Message of every refused body; the field errors say why.
const INVALID_REQUEST: &str = "The request is invalid.";
/// Field message of a body that is not a JSON object.
const NOT_AN_OBJECT: &str = "must be a JSON object";
/// Field message of a missing or non-object `workspace_set`.
const SET_NOT_AN_OBJECT: &str = "must be an object";
/// Field message of an invalid `schema_version`.
const BAD_SCHEMA_VERSION: &str = "must be an integer of at least 1";
/// Envelope of a user who has not saved a set yet.
const EMPTY: &str = r#"{"workspace_set":null,"revision":0,"updated_at_ms":null}"#;

/// Returns the workspace routes for a router whose state yields the v1
/// services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new().route(
        "/v1/terminal/workspaces",
        get(get_workspaces).put(put_workspaces),
    )
}

/// Returns the 422 `VALIDATION_FAILED` error naming `field` and `message`.
fn invalid(field: &str, message: impl Into<String>) -> V1Error {
    V1Error::validation(INVALID_REQUEST).with_field(field, message)
}

/// Returns the workspace store of `v1`, or 422 `UNSUPPORTED` without a
/// database.
fn store(v1: &V1) -> Result<&Arc<dyn WorkspaceStore>, V1Error> {
    v1.workspaces.as_ref().ok_or_else(|| {
        V1Error::unsupported("terminal workspaces need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Logs the store failure `err` and returns the Python service's 500.
fn internal(err: impl std::fmt::Display) -> V1Error {
    eprintln!("workspace store failed: {err}");
    V1Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "Something went wrong on our side.",
        true,
    )
}

/// Returns the deepest nesting of arrays and objects in the JSON text
/// `raw`. Brackets inside strings do not count, and an unterminated string
/// runs to the end, so the result is defined for any bytes (the Python
/// `nesting_depth`).
pub fn nesting_depth(raw: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0_i64, 0_i64);
    let (mut in_string, mut escaped) = (false, false);
    for &byte in raw {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b']' | b'}' => depth -= 1,
            _ => {}
        }
    }
    usize::try_from(deepest).unwrap_or(0)
}

/// Returns whether every number in `value` fits a finite double, as the
/// Python parser requires.
fn finite_numbers(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some(),
        Value::Array(items) => items.iter().all(finite_numbers),
        Value::Object(map) => map.values().all(finite_numbers),
        _ => true,
    }
}

/// Returns the JSON text `raw` without whitespace outside strings.
fn compact(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let (mut in_string, mut escaped) = (false, false);
    for ch in raw.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if matches!(ch, ' ' | '\t' | '\n' | '\r') {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Validates the `PUT` body `raw` and returns its `workspace_set` as
/// compact JSON text, members in the order sent.
///
/// # Errors
///
/// Returns the 422 of the first failed check: size, nesting, JSON object,
/// `workspace_set`, `schema_version`, `workspaces`.
pub fn parse_put_body(raw: &[u8]) -> Result<String, V1Error> {
    if raw.len() > MAX_BODY_BYTES {
        return Err(invalid(
            "body",
            format!("must be at most {MAX_BODY_BYTES} bytes"),
        ));
    }
    if nesting_depth(raw) > MAX_DEPTH {
        return Err(invalid(
            "body",
            format!("must nest arrays and objects at most {MAX_DEPTH} levels deep"),
        ));
    }
    let body: Value = serde_json::from_slice(raw)
        .ok()
        .filter(finite_numbers)
        .ok_or_else(|| invalid("body", NOT_AN_OBJECT))?;
    let Value::Object(body) = body else {
        return Err(invalid("body", NOT_AN_OBJECT));
    };
    let Some(Value::Object(set)) = body.get("workspace_set") else {
        return Err(invalid("body.workspace_set", SET_NOT_AN_OBJECT));
    };
    if set
        .get("schema_version")
        .and_then(Value::as_i64)
        .is_none_or(|version| version < 1)
    {
        return Err(invalid(
            "body.workspace_set.schema_version",
            BAD_SCHEMA_VERSION,
        ));
    }
    let workspaces_ok = set
        .get("workspaces")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            (1..=MAX_WORKSPACES).contains(&items.len()) && items.iter().all(Value::is_object)
        });
    if !workspaces_ok {
        return Err(invalid(
            "body.workspace_set.workspaces",
            format!("must be an array of 1 to {MAX_WORKSPACES} objects"),
        ));
    }
    // The parsed value sorts members; the raw text keeps the client's
    // order. A repeated member counts once, the last one, in both.
    let members: HashMap<String, &RawValue> =
        serde_json::from_slice(raw).map_err(|_| invalid("body", NOT_AN_OBJECT))?;
    let set = members
        .get("workspace_set")
        .ok_or_else(|| invalid("body.workspace_set", SET_NOT_AN_OBJECT))?;
    Ok(compact(set.get()))
}

/// Returns the response of both routes for `stored` (`None` before the
/// first save), the set spliced in as stored.
pub fn envelope(stored: Option<&WorkspaceSetRow>) -> String {
    match stored {
        None => EMPTY.to_owned(),
        Some(row) => format!(
            r#"{{"workspace_set":{},"revision":{},"updated_at_ms":{}}}"#,
            row.body, row.revision, row.updated_at_ms
        ),
    }
}

/// Returns `text` as a 200 JSON response.
fn json_response(text: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], text).into_response()
}

/// `GET /v1/terminal/workspaces`: the caller's set
/// (`TerminalWorkspaceSetEnvelope`).
pub async fn get_workspaces(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Response, V1Error> {
    let stored = store(&v1)?
        .workspace_set(&principal.tenant_id, &principal.user_id)
        .await
        .map_err(internal)?;
    Ok(json_response(envelope(stored.as_ref())))
}

/// `PUT /v1/terminal/workspaces`: validates and stores the caller's set;
/// answers the stored `TerminalWorkspaceSetEnvelope`.
pub async fn put_workspaces(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Body,
) -> Result<Response, V1Error> {
    let store = store(&v1)?;
    // One byte past the limit is enough to refuse the body.
    let raw = axum::body::to_bytes(body, MAX_BODY_BYTES + 1)
        .await
        .map_err(|_| invalid("body", format!("must be at most {MAX_BODY_BYTES} bytes")))?;
    let body = parse_put_body(&raw)?;
    let now_ms = i64::try_from(v1.clock.now_ms()).map_err(internal)?;
    let revision = store
        .save_workspace_set(&principal.tenant_id, &principal.user_id, &body, now_ms)
        .await
        .map_err(internal)?;
    Ok(json_response(envelope(Some(&WorkspaceSetRow {
        revision,
        body,
        updated_at_ms: now_ms,
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the single field error of the refused body `raw`.
    fn refusal(raw: &[u8]) -> (String, String) {
        let response = parse_put_body(raw).unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = futures_util::FutureExt::now_or_never(axum::body::to_bytes(
            response.into_body(),
            usize::MAX,
        ))
        .unwrap()
        .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "VALIDATION_FAILED");
        assert_eq!(body["message"], INVALID_REQUEST);
        let fields = body["field_errors"].as_array().unwrap();
        assert_eq!(fields.len(), 1);
        (
            fields[0]["field"].as_str().unwrap().to_owned(),
            fields[0]["message"].as_str().unwrap().to_owned(),
        )
    }

    /// Returns a valid body whose set has `count` workspaces.
    fn with_workspaces(count: usize) -> String {
        let items = vec!["{}"; count].join(",");
        format!(r#"{{"workspace_set":{{"schema_version":1,"workspaces":[{items}]}}}}"#)
    }

    /// Counts nesting outside strings, whatever the bytes.
    #[test]
    fn measures_nesting_outside_strings() {
        assert_eq!(nesting_depth(b""), 0);
        assert_eq!(nesting_depth(br#"{"a":[[1],{"b":2}]}"#), 3);
        assert_eq!(nesting_depth(br#"{"a":"[[[\"{{"}"#), 1);
        assert_eq!(nesting_depth(br#"[["unterminated [[[["#), 2);
        assert_eq!(nesting_depth(b"]]][[[["), 1);
    }

    /// Keeps member order and string contents, dropping only whitespace.
    #[test]
    fn stores_the_set_in_the_order_sent() {
        let raw = "{ \"workspace_set\" : { \"z\" : 1, \"schema_version\" : 2,\n\
                   \"workspaces\" : [ { \"name\" : \"a b\\\" c\", \"x\" : 1E2 } ] } }";
        assert_eq!(
            parse_put_body(raw.as_bytes()).unwrap(),
            r#"{"z":1,"schema_version":2,"workspaces":[{"name":"a b\" c","x":1E2}]}"#
        );
        let repeated =
            br#"{"workspace_set":1,"workspace_set":{"schema_version":1,"workspaces":[{}]}}"#;
        assert_eq!(
            parse_put_body(repeated).unwrap(),
            r#"{"schema_version":1,"workspaces":[{}]}"#
        );
    }

    /// Refuses each invalid outline with the Python service's field error.
    #[test]
    fn refuses_invalid_bodies_like_the_python_service() {
        let body = ("body", NOT_AN_OBJECT);
        let set = ("body.workspace_set", SET_NOT_AN_OBJECT);
        let version = ("body.workspace_set.schema_version", BAD_SCHEMA_VERSION);
        let list = (
            "body.workspace_set.workspaces",
            "must be an array of 1 to 50 objects",
        );
        let cases: Vec<(String, (&str, &str))> = vec![
            ("".into(), body),
            ("[]".into(), body),
            ("{".into(), body),
            ("\u{feff}{}".into(), body),
            (r#"{"a":NaN}"#.into(), body),
            (r#"{"a":1e400}"#.into(), body),
            (r#"{"a":"\ud800"}"#.into(), body),
            ("{}".into(), set),
            (r#"{"workspace_set":[]}"#.into(), set),
            (r#"{"workspace_set":{"workspaces":[{}]}}"#.into(), version),
            (
                r#"{"workspace_set":{"schema_version":0,"workspaces":[{}]}}"#.into(),
                version,
            ),
            (
                r#"{"workspace_set":{"schema_version":1.0,"workspaces":[{}]}}"#.into(),
                version,
            ),
            (
                r#"{"workspace_set":{"schema_version":true,"workspaces":[{}]}}"#.into(),
                version,
            ),
            (
                r#"{"workspace_set":{"schema_version":9223372036854775808,"workspaces":[{}]}}"#
                    .into(),
                version,
            ),
            (r#"{"workspace_set":{"schema_version":1}}"#.into(), list),
            (with_workspaces(0), list),
            (with_workspaces(51), list),
            (
                r#"{"workspace_set":{"schema_version":1,"workspaces":[1]}}"#.into(),
                list,
            ),
        ];
        for (raw, (field, message)) in cases {
            assert_eq!(
                refusal(raw.as_bytes()),
                (field.to_owned(), message.to_owned()),
                "{raw}"
            );
        }
        assert!(parse_put_body(with_workspaces(50).as_bytes()).is_ok());
        let huge = format!(r#"{{"a":{}}}"#, "9".repeat(400));
        for raw in [b"\xff{}".as_slice(), huge.as_bytes()] {
            assert_eq!(refusal(raw), (body.0.to_owned(), body.1.to_owned()));
        }
        let deep = format!("{}{}", "[".repeat(65), "]".repeat(65));
        assert_eq!(
            refusal(deep.as_bytes()).1,
            "must nest arrays and objects at most 64 levels deep"
        );
        let mut exact = with_workspaces(1).into_bytes();
        exact.resize(MAX_BODY_BYTES, b' ');
        assert!(parse_put_body(&exact).is_ok());
        exact.push(b' ');
        assert_eq!(
            refusal(&exact),
            (
                "body".to_owned(),
                "must be at most 4194304 bytes".to_owned()
            )
        );
    }
}
