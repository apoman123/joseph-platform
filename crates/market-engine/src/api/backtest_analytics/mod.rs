// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The backtest analytics routes: `POST /v1/backtests/compare` (the
//! strategy race), `POST /v1/backtests/tearsheet` (the self-contained
//! HTML export of a metrics contract bundle) and
//! `POST /v1/backtests/walk-forward` (the fold validation). Ports of
//! the Python service's `api/routers/backtests.py` tearsheet route,
//! `scripts/compare.py` and `scripts/walk_forward.py` routers, with
//! their bodies, status codes and messages. Every route needs a bearer
//! token.

use super::{
    V1,
    auth::Authenticated,
    error::{Params, V1Error},
};
use crate::scripts::models::parse_body;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

pub mod bundle;
pub mod compare;
pub mod tearsheet;
pub mod walk_forward;

pub use bundle::AnalyticsBundle;
pub use compare::{CompareRequest, CompareResponse, FailedEntry, LeaderboardRow};
pub use walk_forward::{FoldResult, WalkForwardRequest, WalkForwardResponse};

/// The JSON envelope around a rendered tearsheet, MCP-safe (Python
/// `analytics.TearsheetExport`).
#[derive(Serialize)]
struct TearsheetExport {
    /// The suggested download filename.
    filename: String,
    /// The document's media type.
    content_type: &'static str,
    /// The document's UTF-8 byte length.
    size_bytes: usize,
    /// The rendered document.
    html: String,
}

/// Returns the backtest analytics routes for a router whose state
/// yields the v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/backtests/compare", post(race))
        .route("/v1/backtests/tearsheet", post(export_tearsheet))
        .route("/v1/backtests/walk-forward", post(validate))
}

/// `POST /v1/backtests/compare`: the ranked leaderboard, best first.
pub async fn race(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: CompareRequest = parse_body(&body)?;
    request.check()?;
    Ok(Json(
        compare::compare_race(&v1, &principal, &request).await?,
    ))
}

/// `POST /v1/backtests/tearsheet`: the tearsheet document
/// (`mode=html`) or its JSON envelope (`mode=json`, the default).
///
/// The document inlines every asset and opens offline. MCP callers
/// should pass `mode=json` to receive the
/// `{filename, content_type, size_bytes, html}` envelope; browsers and
/// the terminal's download button use `mode=html`.
pub async fn export_tearsheet(
    Authenticated(_principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
    body: Bytes,
) -> Result<Response, V1Error> {
    let bundle: AnalyticsBundle = parse_body(&body)?;
    bundle.check()?;
    let params = Params::new(pairs);
    let mode = params.text("mode");
    params.finish()?;
    let mode = match mode.as_deref() {
        None | Some("json") => "json",
        Some("html") => "html",
        Some(_) => {
            return Err(V1Error::validation("The request is invalid.")
                .with_field("query.mode", "Input should be 'html' or 'json'"));
        }
    };
    let document = tearsheet::render_tearsheet(&bundle);
    let size_bytes = document.len();
    let filename = tearsheet::filename_for(&bundle.meta);
    if mode == "html" {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            "text/html; charset=utf-8"
                .parse()
                .expect("a valid media type"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\"")
                .parse()
                .expect("a valid disposition"),
        );
        headers.insert(
            header::CONTENT_LENGTH,
            size_bytes.to_string().parse().expect("a length"),
        );
        return Ok((headers, document).into_response());
    }
    Ok(Json(TearsheetExport {
        filename,
        content_type: "text/html",
        size_bytes,
        html: document,
    })
    .into_response())
}

/// `POST /v1/backtests/walk-forward`: the fold results and the
/// robustness verdict.
pub async fn validate(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: WalkForwardRequest = parse_body(&body)?;
    request.check()?;
    Ok(Json(
        walk_forward::walk_forward(&v1, &principal, &request).await?,
    ))
}
