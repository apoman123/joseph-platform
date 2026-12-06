// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Helpers for the tests that run a built app: a local web server with a
//! test page that probes the desktop shell and posts what it found, and the
//! environment of a supervised trial start.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::response::Html;
use axum::routing::{get, post};
use joseph_terminal_desktop::ui_source::{DIR_ENV, URL_ENV};
use joseph_terminal_desktop::update::install::{TRIAL_REPORT_ENV, TRIAL_TOKEN_ENV};
use serde_json::Value;

/// The test page. It records `window.__JOSEPH_DESKTOP__`, calls
/// `desktop_info`, tries `agent_run` (which the Terminal window may not
/// call) and stores, reads and clears a session token in the OS keychain,
/// then posts the results to `/report`.
pub const PROBE_PAGE: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>Joseph desktop probe</title>
<p id="state">probing</p>
<script>
(async () => {
  const run = new URLSearchParams(location.search).get("run") || "";
  const report = { run, desktop: window.__JOSEPH_DESKTOP__ ?? null };
  const invoke = window.__TAURI__?.core?.invoke;
  report.has_invoke = typeof invoke === "function";
  const attempt = async (name, call) => {
    try {
      report[name] = await call();
    } catch (error) {
      report[name + "_error"] = String(error);
    }
  };
  const withDeadline = (promise) =>
    Promise.race([
      promise,
      new Promise((_, reject) => setTimeout(() => reject(new Error("timed out")), 20000)),
    ]);
  if (report.has_invoke) {
    await attempt("info", () => invoke("desktop_info"));
    await attempt("agent", () => invoke("agent_run", { prompt: "hi" }));
    const key = { kind: "market", origin: "http://smoke.joseph.invalid" };
    await attempt("token_set", () =>
      withDeadline(invoke("session_token_set", { ...key, token: "smoke-token" }).then(() => true)));
    await attempt("token_get", () => withDeadline(invoke("session_token_get", key)));
    await attempt("token_clear", () =>
      withDeadline(invoke("session_token_clear", key).then(() => true)));
    await attempt("token_after_clear", () => withDeadline(invoke("session_token_get", key)));
  }
  await fetch("/report", { method: "POST", body: JSON.stringify(report) });
  document.getElementById("state").textContent = "reported";
})();
</script>
"#;

/// A static page for the asset-folder mode, where the content security
/// policy forbids posting to another origin.
pub const STATIC_PAGE: &str = "<!doctype html>\n<meta charset=\"utf-8\">\n<title>Joseph desktop asset probe</title>\n<p>Loaded from the joseph-ui protocol.</p>\n";

/// A local web server with [`PROBE_PAGE`] at `/` and its `/report` sink.
pub struct PageServer {
    /// Holds the server's base URL, `http://127.0.0.1:<port>`.
    pub base: String,
    /// Holds the runtime the server runs on.
    pub runtime: tokio::runtime::Runtime,
    /// Holds the reports posted by the page.
    reports: Mutex<Receiver<Value>>,
}

impl PageServer {
    /// Starts the server with the probe page, the report sink and the
    /// routes of `extra`.
    pub fn start(extra: Router) -> PageServer {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let (sender, receiver) = mpsc::channel();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("binds");
        let addr = listener.local_addr().expect("address");
        let app = extra.route("/", get(|| async { Html(PROBE_PAGE) })).route(
            "/report",
            post(move |body: String| {
                let sender = sender.clone();
                async move {
                    if let Ok(value) = serde_json::from_str::<Value>(&body) {
                        let _ = sender.send(value);
                    }
                    "ok"
                }
            }),
        );
        runtime.spawn(async move { axum::serve(listener, app).await });
        PageServer {
            base: format!("http://127.0.0.1:{}", addr.port()),
            runtime,
            reports: Mutex::new(receiver),
        }
    }

    /// Returns the probe page URL tagged with `run`.
    pub fn page_url(&self, run: &str) -> String {
        format!("{}/?run={run}", self.base)
    }

    /// Waits up to `timeout` for the report of `run`, skipping others.
    pub fn wait_report(&self, run: &str, timeout: Duration) -> Value {
        let reports = self.reports.lock().expect("reports");
        let started = Instant::now();
        loop {
            let left = timeout.saturating_sub(started.elapsed());
            match reports.recv_timeout(left) {
                Ok(report) if report["run"] == run => return report,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    panic!("no report from run `{run}` within {timeout:?}")
                }
                Err(RecvTimeoutError::Disconnected) => panic!("the page server stopped"),
            }
        }
    }
}

/// The environment of a supervised trial start: the app reports a healthy
/// start by writing `token` to `report` once its window has loaded.
pub struct TrialProbe {
    /// Holds the one-time token.
    pub token: String,
    /// Holds the file the app writes the token to.
    pub report: PathBuf,
}

impl TrialProbe {
    /// Returns a probe whose report file is `name` in `dir`.
    pub fn new(dir: &Path, name: &str) -> TrialProbe {
        TrialProbe {
            token: format!("{name}-{}", std::process::id()),
            report: dir.join(format!("{name}.report")),
        }
    }

    /// Adds the trial variables to `command`.
    pub fn apply(&self, command: &mut Command) {
        command
            .env(TRIAL_TOKEN_ENV, &self.token)
            .env(TRIAL_REPORT_ENV, &self.report);
    }

    /// Waits up to `timeout` for the healthy-start report, failing early
    /// when `child` exits.
    pub fn wait_healthy(&self, child: &mut Child, timeout: Duration) {
        let started = Instant::now();
        loop {
            if std::fs::read_to_string(&self.report).is_ok_and(|t| t.trim() == self.token) {
                return;
            }
            if let Some(status) = child.try_wait().expect("polls the app") {
                panic!("the app exited with {status} before reporting a healthy start");
            }
            assert!(
                started.elapsed() < timeout,
                "no healthy-start report within {timeout:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Returns a command for the app at `program` that shows the probe page at
/// `url` (and not a folder from the environment).
pub fn app_at_url(program: &Path, url: &str) -> Command {
    let mut command = Command::new(program);
    command.env(URL_ENV, url).env_remove(DIR_ENV);
    command
}

/// Returns a command for the app at `program` that shows the asset folder
/// `dir`.
pub fn app_at_dir(program: &Path, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.env(DIR_ENV, dir).env_remove(URL_ENV);
    command
}

/// Stops the app `child`, as quitting it would.
pub fn stop(mut child: Child) {
    // The app may have exited already; both calls are best effort.
    let _ = child.kill();
    let _ = child.wait();
    // Give the WebView's helper processes a moment to let go of files.
    std::thread::sleep(Duration::from_secs(2));
}

/// Returns the platform id the shell reports on this machine.
pub fn expected_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// Checks the facts a probe `report` holds about the shell: the injected
/// `__JOSEPH_DESKTOP__`, the same answer from `desktop_info`, `version`,
/// and the Terminal window's refusal to run the agent bridge.
pub fn check_desktop_facts(report: &Value, version: &str) {
    let desktop = &report["desktop"];
    assert_eq!(desktop["platform"], expected_platform(), "{report}");
    let modifier = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    assert_eq!(desktop["primary_modifier"], modifier, "{report}");
    assert_eq!(desktop["keeps_browser_reserved_keys"], true, "{report}");
    assert_eq!(desktop["version"], version, "{report}");
    assert_eq!(report["has_invoke"], true, "{report}");
    assert_eq!(&report["info"], desktop, "desktop_info matches: {report}");
    assert!(report.get("agent").is_none(), "agent_run ran: {report}");
    assert!(report["agent_error"].is_string(), "{report}");
}
