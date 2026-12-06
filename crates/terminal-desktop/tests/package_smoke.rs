// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Smoke test of a built app, run by the desktop workflow on Linux (under
//! Xvfb), macOS and Windows:
//!
//! ```text
//! JOSEPH_DESKTOP_APP=<app executable> JOSEPH_DESKTOP_VERSION=0.1.0 \
//!   [JOSEPH_SMOKE_KEYCHAIN=required] \
//!   cargo test -p joseph-terminal-desktop --test package_smoke -- --ignored
//! ```
//!
//! The app is started as a supervised trial, as an update would start it,
//! first on a test page served from a local URL and then on an asset
//! folder. The page checks `window.__JOSEPH_DESKTOP__`, `desktop_info`, the
//! refusal of `agent_run` and a session token round trip through the OS
//! keychain, and the app must report a healthy start in both modes.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use common::{PageServer, STATIC_PAGE, TrialProbe, app_at_dir, app_at_url, stop};

/// How long a cold start of the app may take on a CI runner.
const START: Duration = Duration::from_secs(180);

/// Launches the app named by `JOSEPH_DESKTOP_APP` on a URL and on an asset
/// folder and checks what the page and the trial report see.
#[test]
#[ignore = "needs a built app: set JOSEPH_DESKTOP_APP (see the file comment)"]
fn built_app_serves_the_terminal_page_and_starts_healthy() {
    let app = PathBuf::from(std::env::var_os("JOSEPH_DESKTOP_APP").expect("JOSEPH_DESKTOP_APP"));
    let version = std::env::var("JOSEPH_DESKTOP_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let keychain_required = std::env::var("JOSEPH_SMOKE_KEYCHAIN").as_deref() == Ok("required");
    let server = PageServer::start(Router::new());
    let dir = tempfile::tempdir().expect("temp dir");

    // A URL, as the Next.js Terminal is loaded today.
    let probe = TrialProbe::new(dir.path(), "url");
    let mut command = app_at_url(&app, &server.page_url("url"));
    probe.apply(&mut command);
    let mut child = command.spawn().expect("starts the app");
    let report = server.wait_report("url", START);
    probe.wait_healthy(&mut child, START);
    stop(child);
    println!("url report: {report}");
    common::check_desktop_facts(&report, &version);
    let keychain_ok = report["token_set"] == true
        && report["token_get"] == "smoke-token"
        && report["token_clear"] == true
        && report["token_after_clear"].is_null();
    if keychain_required {
        assert!(keychain_ok, "OS keychain round trip: {report}");
    } else if !keychain_ok {
        println!("OS keychain not available here: {report}");
    }

    // An asset folder, as a built Terminal is loaded.
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(&ui).expect("mkdir");
    std::fs::write(ui.join("index.html"), STATIC_PAGE).expect("writes the page");
    let probe = TrialProbe::new(dir.path(), "asset");
    let mut command = app_at_dir(&app, &ui);
    probe.apply(&mut command);
    let mut child = command.spawn().expect("starts the app");
    probe.wait_healthy(&mut child, START);
    stop(child);
}
