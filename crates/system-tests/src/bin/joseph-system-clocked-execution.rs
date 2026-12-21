// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The Rust Execution service on a settable clock, for deterministic
//! system tests (Rust counterpart of `system-tests/launchers/
//! clocked_execution.py`).
//!
//! Builds the real engine as `joseph-execution-engine serve` does (settings
//! from the `JOSEPH_*` environment, the HTTP or static market gateway, the
//! writer lock and the background loops) but injects a `ManualClock`, so
//! exchange sessions, DAY expiry and settlement follow the time the suite
//! sets. The clock starts at `JOSEPH_SYSTEM_TEST_CLOCK_MS` (the wall clock
//! when unset) and stays there until `PUT /system-test/clock` with
//! `{"now_ms": <UTC epoch ms>}` and the `X-Joseph-Service-Token` header
//! moves it (backwards too); `GET` reads it without a token. The listen
//! address is `JOSEPH_EXECUTION_BIND`. Test infrastructure only: never
//! packaged or deployed.

use std::process::ExitCode;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::Clock;
use joseph_execution_engine::api;
use joseph_execution_engine::app::{Engine, Overrides};
use joseph_execution_engine::config::Settings;
use joseph_execution_engine::jobs::Jobs;
use joseph_execution_engine::redact;
use joseph_execution_engine::storage::MONITOR_INTERVAL;
use serde_json::{Value, json};

/// Route that reads (`GET`) and sets (`PUT`) the engine clock.
const CLOCK_PATH: &str = "/system-test/clock";

/// State of the clock routes.
#[derive(Clone)]
struct ClockState {
    /// Clock shared by every engine component.
    clock: Arc<ManualClock>,
    /// Token required to set it.
    service_token: Option<String>,
}

/// Returns the engine time.
async fn read_clock(State(state): State<ClockState>) -> Response {
    axum::Json(json!({"now_ms": state.clock.now_ms()})).into_response()
}

/// Compares `expected` with `presented` in time independent of where they
/// differ (Python `hmac.compare_digest`).
fn same_secret(expected: &str, presented: &str) -> bool {
    let (left, right) = (expected.as_bytes(), presented.as_bytes());
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Pins the engine time; 403 without the service token, 422 without a
/// non-negative integer `now_ms`.
async fn set_clock(
    State(state): State<ClockState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let presented = headers
        .get("x-joseph-service-token")
        .and_then(|value| value.to_str().ok());
    let allowed = match (&state.service_token, presented) {
        (Some(expected), Some(presented)) => same_secret(expected, presented),
        _ => false,
    };
    if !allowed {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"detail": "service token required"})),
        )
            .into_response();
    }
    let now_ms = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| value.get("now_ms").and_then(Value::as_i64))
        .filter(|now_ms| *now_ms >= 0);
    let Some(now_ms) = now_ms else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({"detail": "now_ms must be a non-negative integer"})),
        )
            .into_response();
    };
    state.clock.set(now_ms);
    axum::Json(json!({"now_ms": state.clock.now_ms()})).into_response()
}

/// Stops the process at once when the writer lock is lost.
fn writer_lock_lost() {
    redact::log("ERROR", "the execution writer lock was lost; stopping");
    std::process::exit(1);
}

/// Waits for Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    // Windows has no SIGTERM; Ctrl-C is the whole shutdown contract there.
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

/// Builds and serves the clocked engine until a shutdown signal.
async fn serve() -> Result<(), String> {
    let settings = Settings::from_env().map_err(|err| err.to_string())?;
    let start_ms = match std::env::var("JOSEPH_SYSTEM_TEST_CLOCK_MS") {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| "JOSEPH_SYSTEM_TEST_CLOCK_MS must be epoch milliseconds".to_owned())?,
        _ => joseph_execution_core::memory::SystemClock.now_ms(),
    };
    let clock = Arc::new(ManualClock::new(start_ms));
    let bind = settings.bind;
    let background = settings.background_tasks;
    let state = ClockState {
        clock: Arc::clone(&clock),
        service_token: settings.service_token.clone(),
    };
    let engine_clock: Arc<dyn Clock> = clock;
    let (engine, _lock) = tokio::task::spawn_blocking(move || {
        let engine = Engine::build(
            settings,
            Overrides {
                clock: Some(engine_clock),
                ..Overrides::default()
            },
        )
        .map_err(|err| err.to_string())?;
        let lock = engine
            .store
            .acquire_writer_lock("rust", MONITOR_INTERVAL, Arc::new(writer_lock_lost))
            .map_err(|err| err.to_string())?;
        Ok::<_, String>((engine, lock))
    })
    .await
    .map_err(|_| "engine build panicked".to_owned())??;
    let engine = Arc::new(engine);
    let jobs = background.then(|| Jobs::start(&engine));
    let clock_routes = Router::new()
        .route(CLOCK_PATH, get(read_clock).put(set_clock))
        .with_state(state);
    let app = clock_routes.merge(api::router(Arc::clone(&engine)));
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|err| format!("cannot listen on {bind}: {err}"))?;
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;
    if let Some(jobs) = jobs {
        jobs.shutdown().await;
    }
    served.map_err(|err| format!("server error: {err}"))
}

/// Runs the clocked engine.
#[tokio::main]
async fn main() -> ExitCode {
    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            redact::log("ERROR", &message);
            ExitCode::FAILURE
        }
    }
}
