// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays `fixtures/v1/script-replies.json`, recorded from the Python
//! service by `tools/market_v1_goldens.py`: how the host reads a tenant
//! script runner's reply. The replies of real runs come from the Python
//! worker (runtime errors located at the script's line, printed console,
//! console limits); the others are hand-made, malformed ones included.
//! For each, the Rust `docker::read_reply` must return the same result, or
//! an error with the same status and `ErrorResponse` body (diagnostics and
//! console included), the trace id left out.

use axum::response::IntoResponse;
use joseph_market_engine::scripts::docker::read_reply;
use serde_json::{Value, json};

/// The recorded goldens.
const GOLDENS: &str = include_str!("../fixtures/v1/script-replies.json");

/// Reads every recorded worker reply exactly as the Python service does.
#[tokio::test]
async fn reads_worker_replies_like_python() {
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let cases = goldens["cases"].as_array().unwrap();
    assert!(cases.len() >= 20, "too few cases: {}", cases.len());
    for case in cases {
        let output = case["output"].as_str().unwrap();
        let status = case["status"].as_i64().unwrap();
        let actual = match read_reply(output.as_bytes(), status) {
            Ok(result) => json!({"result": result}),
            Err(err) => {
                let response = err.into_response();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let mut body: Value = serde_json::from_slice(&bytes).unwrap();
                body.as_object_mut().unwrap().remove("trace_id");
                json!({"status": status, "error": body})
            }
        };
        assert_eq!(actual, case["expected"], "case {}", case["name"]);
    }
}
