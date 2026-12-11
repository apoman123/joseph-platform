// SPDX-License-Identifier: MIT
//! The shared test session: opt-in, one stack per test binary, serial runs.
//!
//! Every system test starts with `let Some(s) = session() else { return };`.
//! Without `JOSEPH_SYSTEM_TESTS=1` it returns `None` (the test passes as a
//! no-op, after printing why), so `cargo test -- --include-ignored` stays
//! offline. Otherwise the first call starts (or connects to) the stack and
//! later calls reuse it, like the Python session-scoped fixtures.
//!
//! The session also serializes the tests: the Python suite runs one test at
//! a time, and several cases change engine-wide state (the global kill
//! switch, pinned clocks), so parallel test threads would interfere.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{Api, SERVICE_TOKEN_HEADER};
use crate::config::{self, OPT_IN};
use crate::gaps::{RUN_KNOWN_GAPS, gaps_of};
use crate::schema::Contracts;
use crate::stack::{Extra, Stack};
use crate::{SERVICE_TOKEN, TOKEN_A, TOKEN_B};

/// The stack of this test binary (never dropped; see [`crate::engine`]).
static STACK: OnceLock<Result<Stack, String>> = OnceLock::new();
/// The contract validators of this test binary.
static CONTRACTS: OnceLock<Result<Contracts, String>> = OnceLock::new();
/// Lock that runs one system test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Timeout of market engine requests (candles and script runs are slow).
const MARKET_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout of execution engine requests.
const EXECUTION_TIMEOUT: Duration = Duration::from_secs(30);

/// An opted-in system test holding the serial lock.
#[derive(Debug)]
pub struct Session {
    /// The shared stack.
    stack: &'static Stack,
    /// Serial lock, released when the test ends.
    _serial: MutexGuard<'static, ()>,
}

/// Returns the session, or `None` when the system tests are not opted in.
///
/// # Panics
///
/// Panics when the stack cannot start (every test reports the same error).
pub fn session() -> Option<Session> {
    if !config::opted_in() {
        eprintln!(
            "skipped: set {OPT_IN}=1 to run the system tests (see crates/system-tests/README.md)"
        );
        return None;
    }
    if let Some(reason) = known_gap() {
        eprintln!(
            "skipped: known gap of the Rust services: {reason} (set {RUN_KNOWN_GAPS}=1 to run it)"
        );
        return None;
    }
    let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let stack = STACK.get_or_init(|| {
        config::target_from_env()
            .and_then(Stack::start)
            .map_err(|err| err.to_string())
    });
    match stack {
        Ok(stack) => Some(Session {
            stack,
            _serial: serial,
        }),
        Err(err) => panic!("system-test stack unavailable: {err}"),
    }
}

/// Returns why the running test (named by its thread, as the test harness
/// names it) cannot pass against the configured Rust engines, unless
/// `JOSEPH_SYSTEM_RUN_KNOWN_GAPS=1`.
///
/// # Panics
///
/// Panics when an implementation variable is invalid.
fn known_gap() -> Option<String> {
    if std::env::var(RUN_KNOWN_GAPS).is_ok_and(|value| value.trim() == "1") {
        return None;
    }
    let (market, execution) = match config::implementations_from_env() {
        Ok(implementations) => implementations,
        Err(err) => panic!("{err}"),
    };
    let thread = std::thread::current();
    let gaps = gaps_of(thread.name()?, market, execution);
    (!gaps.is_empty()).then(|| {
        gaps.iter()
            .map(|gap| gap.reason)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

/// An execution engine whose clock the tests set.
#[derive(Clone, Debug)]
pub struct ClockedEngine {
    /// Client authenticated as tenant A.
    pub client: Api,
}

impl ClockedEngine {
    /// Pins the engine clock to `now_ms` and asserts that the engine echoes it.
    ///
    /// Pinned times must not lie after the wall clock: the market engine
    /// stamps quotes with the wall clock, so a later engine time would make
    /// every quote stale.
    ///
    /// # Panics
    ///
    /// Panics when `now_ms` is in the future or the engine refuses it.
    pub fn set_clock(&self, now_ms: i64) {
        assert!(now_ms <= crate::clock::now_ms(), "pin a time in the past");
        let reply = self.client.put_with(
            "/system-test/clock",
            &json!({"now_ms": now_ms}),
            &[(SERVICE_TOKEN_HEADER, SERVICE_TOKEN)],
        );
        let body = reply.expect_json(&[200]);
        assert_eq!(body["now_ms"].as_i64(), Some(now_ms), "{body}");
    }
}

impl Session {
    /// Returns the stack.
    pub fn stack(&self) -> &'static Stack {
        self.stack
    }

    /// Returns a client for `base` with `token` and `timeout`.
    fn api(&self, base: &str, token: Option<&str>, timeout: Duration) -> Api {
        Api::new(self.stack.http().clone(), base, token, timeout)
    }

    /// Returns a market engine client authenticated as tenant A.
    pub fn market(&self) -> Api {
        self.api(self.stack.market_url(), Some(TOKEN_A), MARKET_TIMEOUT)
    }

    /// Returns a market engine client authenticated as tenant B.
    pub fn market_b(&self) -> Api {
        self.api(self.stack.market_url(), Some(TOKEN_B), MARKET_TIMEOUT)
    }

    /// Returns an execution engine client authenticated as tenant A.
    pub fn execution(&self) -> Api {
        self.api(self.stack.execution_url(), Some(TOKEN_A), EXECUTION_TIMEOUT)
    }

    /// Returns an execution engine client authenticated as tenant B.
    pub fn execution_b(&self) -> Api {
        self.api(self.stack.execution_url(), Some(TOKEN_B), EXECUTION_TIMEOUT)
    }

    /// Returns an unauthenticated market engine client.
    pub fn anonymous_market(&self) -> Api {
        self.api(self.stack.market_url(), None, EXECUTION_TIMEOUT)
    }

    /// Returns an unauthenticated execution engine client.
    pub fn anonymous_execution(&self) -> Api {
        self.api(self.stack.execution_url(), None, EXECUTION_TIMEOUT)
    }

    /// Returns the base URL of `extra`, or `None` (after printing why) when
    /// a running stack was targeted without it.
    ///
    /// # Panics
    ///
    /// Panics when the engine cannot start.
    fn extra_url(&self, extra: Extra) -> Option<&'static str> {
        match self.stack.extra(extra) {
            Ok(Some(url)) => Some(url),
            Ok(None) => {
                eprintln!(
                    "skipped: {} is not set for the running stack",
                    extra.url_variable()
                );
                None
            }
            Err(err) => panic!("{} unavailable: {err}", extra.name()),
        }
    }

    /// Returns the clocked engine (closed markets: `reject`).
    ///
    /// # Panics
    ///
    /// Panics when the engine cannot start.
    pub fn clocked(&self) -> Option<ClockedEngine> {
        let url = self.extra_url(Extra::Clocked)?;
        Some(ClockedEngine {
            client: self.api(url, Some(TOKEN_A), EXECUTION_TIMEOUT),
        })
    }

    /// Returns the clocked engine (closed markets: `queue`).
    ///
    /// # Panics
    ///
    /// Panics when the engine cannot start.
    pub fn clocked_queue(&self) -> Option<ClockedEngine> {
        let url = self.extra_url(Extra::ClockedQueue)?;
        Some(ClockedEngine {
            client: self.api(url, Some(TOKEN_A), EXECUTION_TIMEOUT),
        })
    }

    /// Returns a tenant A client of the engine with the LIVE gate open.
    ///
    /// # Panics
    ///
    /// Panics when the engine cannot start.
    pub fn live(&self) -> Option<Api> {
        let url = self.extra_url(Extra::Live)?;
        Some(self.api(url, Some(TOKEN_A), EXECUTION_TIMEOUT))
    }

    /// Asserts that `instance` conforms to `definition` of `schema_file`
    /// (for example `market.schema.json`, `Candle`).
    ///
    /// # Panics
    ///
    /// Panics with every validation error on a mismatch.
    pub fn validate(&self, schema_file: &str, definition: &str, instance: &Value) {
        let contracts = CONTRACTS
            .get_or_init(|| Contracts::load(&contracts_dir()).map_err(|err| err.to_string()));
        let contracts = contracts
            .as_ref()
            .unwrap_or_else(|err| panic!("contract schemas unavailable: {err}"));
        if let Err(errors) = contracts.check(schema_file, definition, instance) {
            panic!(
                "{schema_file}#/$defs/{definition} rejects the instance:\n{errors}\ninstance: {instance}"
            );
        }
    }
}

/// Returns the contract schema directory of this checkout.
pub fn contracts_dir() -> PathBuf {
    repo_root().join("joseph-terminal/packages/contracts/schemas")
}

/// Returns the contract fixture directory of this checkout.
pub fn fixtures_dir() -> PathBuf {
    repo_root().join("joseph-terminal/packages/contracts/fixtures")
}

/// Returns the repository root (`JOSEPH_SYSTEM_ROOT` or this checkout).
fn repo_root() -> PathBuf {
    std::env::var_os(config::ROOT).map_or_else(config::default_root, PathBuf::from)
}
