// SPDX-License-Identifier: MIT
//! `joseph-execution-engine`: the Rust Execution service binary.
//!
//! ```text
//! joseph-execution-engine [serve]        # HTTP/WS API and background loops
//! joseph-execution-engine migrate        # apply pending schema migrations, then exit
//! joseph-execution-engine handover-report  # print the cutover report (JSON)
//! ```
//!
//! Configuration is the Python service's `JOSEPH_*` environment (see
//! `docs/migration/RUST_EXECUTION.md`); the listen address is
//! `JOSEPH_EXECUTION_BIND` (default `127.0.0.1:8100`). LIVE trading stays
//! refused: this service has no venue adapter. `serve` takes the
//! database's cross-process writer lock (shared with the Python service)
//! and refuses to start while another engine holds it; `migrate` and
//! `handover-report` do not take it.

use std::process::ExitCode;
use std::sync::Arc;

use joseph_execution_engine::api;
use joseph_execution_engine::app::{Engine, Overrides};
use joseph_execution_engine::config::Settings;
use joseph_execution_engine::handover;
use joseph_execution_engine::jobs::Jobs;
use joseph_execution_engine::redact;
use joseph_execution_engine::storage::MONITOR_INTERVAL;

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

/// Stops the process at once when the PostgreSQL writer lock is lost:
/// another engine may already be the writer, so nothing may be drained.
fn writer_lock_lost() {
    redact::log(
        "ERROR",
        "the execution writer lock was lost; stopping without draining",
    );
    std::process::exit(1);
}

/// Serves the API until a shutdown signal, then stops the loops.
///
/// The database's cross-process writer lock is taken before the listener
/// opens and held until the process ends; a held lock fails the start.
async fn serve(settings: Settings) -> Result<(), String> {
    let bind = settings.bind;
    let background = settings.background_tasks;
    redact::log("INFO", &format!("starting execution engine: {settings:?}"));
    let (engine, _writer_lock) = tokio::task::spawn_blocking(move || {
        let engine =
            Engine::build(settings, Overrides::default()).map_err(|err| err.to_string())?;
        let lock = engine
            .store
            .acquire_writer_lock("rust", MONITOR_INTERVAL, Arc::new(writer_lock_lost))
            .map_err(|err| err.to_string())?;
        // The simulators resume from the database before any loop or
        // request runs.
        engine
            .restore_simulators()
            .map_err(|err| format!("cannot restore the simulators: {}", err.message))?;
        Ok::<_, String>((engine, lock))
    })
    .await
    .map_err(|_| "engine build panicked".to_owned())??;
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
