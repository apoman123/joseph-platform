// SPDX-License-Identifier: AGPL-3.0-only
//! `joseph-execution-engine`: the Rust Execution service binary.
//!
//! ```text
//! joseph-execution-engine [serve]        # HTTP/WS API and background loops
//! joseph-execution-engine migrate        # create missing tables, then exit
//! joseph-execution-engine handover-report  # print the cutover report (JSON)
//! ```
//!
//! Configuration is the Python service's `JOSEPH_*` environment (see
//! `docs/migration/RUST_EXECUTION.md`); the listen address is
//! `JOSEPH_EXECUTION_BIND` (default `127.0.0.1:8100`). LIVE trading stays
//! refused: this service has no venue adapter.

use std::process::ExitCode;
use std::sync::Arc;

use joseph_execution_engine::api;
use joseph_execution_engine::app::{Engine, Overrides};
use joseph_execution_engine::config::Settings;
use joseph_execution_engine::handover;
use joseph_execution_engine::jobs::Jobs;
use joseph_execution_engine::redact;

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
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

/// Serves the API until a shutdown signal, then stops the loops.
async fn serve(settings: Settings) -> Result<(), String> {
    let bind = settings.bind;
    let background = settings.background_tasks;
    redact::log("INFO", &format!("starting execution engine: {settings:?}"));
    let engine = tokio::task::spawn_blocking(move || Engine::build(settings, Overrides::default()))
        .await
        .map_err(|_| "engine build panicked".to_owned())?
        .map_err(|err| err.to_string())?;
    let engine = Arc::new(engine);
    let jobs = background.then(|| Jobs::start(&engine));
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|err| format!("cannot listen on {bind}: {err}"))?;
    redact::log("INFO", &format!("listening on {bind}"));
    let served = axum::serve(listener, api::router(Arc::clone(&engine)))
        .with_graceful_shutdown(shutdown_signal())
        .await;
    if let Some(jobs) = jobs {
        jobs.shutdown().await;
    }
    redact::log("INFO", "execution engine stopped");
    served.map_err(|err| format!("server error: {err}"))
}

/// Runs the command of the process arguments.
#[tokio::main]
async fn main() -> ExitCode {
    let command = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "serve".to_owned());
    let settings = match Settings::from_env() {
        Ok(settings) => settings,
        Err(err) => {
            redact::log("ERROR", &err.to_string());
            return ExitCode::FAILURE;
        }
    };
    let result = match command.as_str() {
        "serve" => serve(settings).await,
        "migrate" | "handover-report" => {
            let report = command == "handover-report";
            tokio::task::spawn_blocking(move || {
                let engine =
                    Engine::build(settings, Overrides::default()).map_err(|e| e.to_string())?;
                if report {
                    let value = handover::report(&engine.store).map_err(|e| e.message)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
                    );
                }
                Ok::<(), String>(())
            })
            .await
            .unwrap_or_else(|_| Err("command panicked".to_owned()))
        }
        other => Err(format!(
            "unknown command {other:?}; use serve, migrate or handover-report"
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            redact::log("ERROR", &message);
            ExitCode::FAILURE
        }
    }
}
