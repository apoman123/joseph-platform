// SPDX-License-Identifier: MIT
//! Harness configuration from environment variables.
//!
//! | Variable | Effect |
//! |---|---|
//! | `JOSEPH_SYSTEM_TESTS=1` | Opt-in: without it every system test returns at once |
//! | `JOSEPH_SYSTEM_MARKET_URL`, `JOSEPH_SYSTEM_EXECUTION_URL` | Target a running stack instead of starting one (both or neither) |
//! | `JOSEPH_SYSTEM_CLOCKED_URL`, `JOSEPH_SYSTEM_CLOCKED_QUEUE_URL`, `JOSEPH_SYSTEM_LIVE_URL` | Extra execution engines of a running stack; tests that need a missing one are skipped |
//! | `JOSEPH_SYSTEM_ENGINE_VENVS` | Checkout whose `<engine>/.venv` runs this checkout's engine sources (as in the Python suite) |
//! | `JOSEPH_SYSTEM_WORK_DIR` | Directory for databases, the probe plugin and server logs (default: a new temporary directory) |
//! | `JOSEPH_SYSTEM_STARTUP_TIMEOUT_S` | Health-check budget per engine in seconds (default 120) |
//! | `JOSEPH_SYSTEM_ROOT` | Repository root (default: two levels above this crate) |
//! | `JOSEPH_SYSTEM_MARKET_ENGINE` | `python` (default) or `rust`: which Market service to start |
//! | `JOSEPH_SYSTEM_EXECUTION_ENGINE` | `python` (default) or `rust`: which Execution service to start (every execution instance) |
//! | `JOSEPH_SYSTEM_POSTGRES_URL` | `postgres://` server: every engine instance gets its own new schema there instead of a SQLite file (Python engines run with `uv run --with psycopg[binary]`); schemas are dropped when the stack stops |
//! | `JOSEPH_SYSTEM_RUST_BIN_DIR` | Directory with prebuilt `joseph-market-engine`, `joseph-execution-engine` and `joseph-system-clocked-execution`; when unset the harness builds them with `cargo build` into its own target directory |

use std::env;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::HarnessError;

/// Opt-in variable of the system tests.
pub const OPT_IN: &str = "JOSEPH_SYSTEM_TESTS";
/// Market engine URL of a running stack.
pub const MARKET_URL: &str = "JOSEPH_SYSTEM_MARKET_URL";
/// Execution engine URL of a running stack.
pub const EXECUTION_URL: &str = "JOSEPH_SYSTEM_EXECUTION_URL";
/// URL of a running clocked execution engine (closed markets: `reject`).
pub const CLOCKED_URL: &str = "JOSEPH_SYSTEM_CLOCKED_URL";
/// URL of a running clocked execution engine (closed markets: `queue`).
pub const CLOCKED_QUEUE_URL: &str = "JOSEPH_SYSTEM_CLOCKED_QUEUE_URL";
/// URL of a running execution engine with the LIVE gate open.
pub const LIVE_URL: &str = "JOSEPH_SYSTEM_LIVE_URL";
/// Checkout holding pre-synced `<engine>/.venv` environments.
pub const ENGINE_VENVS: &str = "JOSEPH_SYSTEM_ENGINE_VENVS";
/// Work directory override.
pub const WORK_DIR: &str = "JOSEPH_SYSTEM_WORK_DIR";
/// Health-check budget override in seconds.
pub const STARTUP_TIMEOUT_S: &str = "JOSEPH_SYSTEM_STARTUP_TIMEOUT_S";
/// Repository root override.
pub const ROOT: &str = "JOSEPH_SYSTEM_ROOT";
/// Market implementation to start.
pub const MARKET_ENGINE: &str = "JOSEPH_SYSTEM_MARKET_ENGINE";
/// Execution implementation to start.
pub const EXECUTION_ENGINE: &str = "JOSEPH_SYSTEM_EXECUTION_ENGINE";
/// PostgreSQL server for the engines' databases.
pub const POSTGRES_URL: &str = "JOSEPH_SYSTEM_POSTGRES_URL";
/// Directory of prebuilt Rust service binaries.
pub const RUST_BIN_DIR: &str = "JOSEPH_SYSTEM_RUST_BIN_DIR";
/// Default health-check budget per engine.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Which implementation of a service the harness starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Implementation {
    /// The Python service under `uv`/`uvicorn`.
    #[default]
    Python,
    /// The Rust service binary.
    Rust,
}

impl Implementation {
    /// Returns the lower-case name (`python` or `rust`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Rust => "rust",
        }
    }
}

/// Reads the implementation variable `name` through `lookup`.
fn implementation(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &str,
) -> Result<Implementation, HarnessError> {
    match lookup(name).as_deref().map(str::trim) {
        None | Some("" | "python") => Ok(Implementation::Python),
        Some("rust") => Ok(Implementation::Rust),
        Some(other) => Err(HarnessError::Config(format!(
            "{name}={other:?} must be python or rust"
        ))),
    }
}

/// Returns the Market and Execution implementations named by the
/// environment (also in URL mode, where they describe the running stack).
///
/// # Errors
///
/// Returns [`HarnessError::Config`] for a value other than `python` or
/// `rust`.
pub fn implementations_from_env() -> Result<(Implementation, Implementation), HarnessError> {
    let lookup = |name: &str| env::var(name).ok();
    Ok((
        implementation(&lookup, MARKET_ENGINE)?,
        implementation(&lookup, EXECUTION_ENGINE)?,
    ))
}

/// Where the system tests find the engines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Start the engines as local processes.
    Spawn(SpawnConfig),
    /// Use a stack that is already running.
    External(ExternalUrls),
}

/// Settings for starting the engines as local processes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnConfig {
    /// Repository root (holds the engine projects and `system-tests`).
    pub root: PathBuf,
    /// Checkout whose `<engine>/.venv` environments run the engines.
    pub engine_venvs: Option<PathBuf>,
    /// Directory for databases, the probe plugin and logs.
    pub work_dir: PathBuf,
    /// Health-check budget per engine.
    pub startup_timeout: Duration,
    /// Market service to start.
    pub market_engine: Implementation,
    /// Execution service to start (every execution instance).
    pub execution_engine: Implementation,
    /// Prebuilt Rust binaries; `None` builds them on first use.
    pub rust_bin_dir: Option<PathBuf>,
    /// PostgreSQL server for the databases; `None` uses SQLite files.
    pub postgres_url: Option<String>,
}

impl SpawnConfig {
    /// Returns whether any service runs as a Rust binary.
    pub fn uses_rust(&self) -> bool {
        self.market_engine == Implementation::Rust || self.execution_engine == Implementation::Rust
    }
}

/// Base URLs of an already running stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalUrls {
    /// Market engine.
    pub market: String,
    /// Main execution engine (wall clock, LIVE off).
    pub execution: String,
    /// Clocked execution engine (closed markets: `reject`), if any.
    pub clocked: Option<String>,
    /// Clocked execution engine (closed markets: `queue`), if any.
    pub clocked_queue: Option<String>,
    /// Execution engine with the LIVE gate open, if any.
    pub live: Option<String>,
    /// Health-check budget for each engine.
    pub startup_timeout: Duration,
}

/// Returns whether `JOSEPH_SYSTEM_TESTS` is `1`.
pub fn opted_in() -> bool {
    env::var(OPT_IN).is_ok_and(|value| value.trim() == "1")
}

/// Returns the repository root this crate belongs to.
pub fn default_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Reads a non-empty variable through `lookup`, trimming trailing slashes.
fn url(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(name)
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
}

/// Builds the target from variables read through `lookup`.
///
/// # Errors
///
/// Returns [`HarnessError::Config`] when only one of the two main URLs is
/// set or the startup timeout is not a positive number.
pub fn target_from(lookup: impl Fn(&str) -> Option<String>) -> Result<Target, HarnessError> {
    let startup_timeout = match lookup(STARTUP_TIMEOUT_S) {
        None => DEFAULT_STARTUP_TIMEOUT,
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(seconds) if seconds > 0 => Duration::from_secs(seconds),
            _ => {
                return Err(HarnessError::Config(format!(
                    "{STARTUP_TIMEOUT_S}={raw:?} is not a positive number of seconds"
                )));
            }
        },
    };
    match (url(&lookup, MARKET_URL), url(&lookup, EXECUTION_URL)) {
        (Some(market), Some(execution)) => Ok(Target::External(ExternalUrls {
            market,
            execution,
            clocked: url(&lookup, CLOCKED_URL),
            clocked_queue: url(&lookup, CLOCKED_QUEUE_URL),
            live: url(&lookup, LIVE_URL),
            startup_timeout,
        })),
        (None, None) => {
            let root = lookup(ROOT).map_or_else(default_root, PathBuf::from);
            let work_dir = lookup(WORK_DIR).map_or_else(fresh_work_dir, PathBuf::from);
            Ok(Target::Spawn(SpawnConfig {
                root,
                engine_venvs: lookup(ENGINE_VENVS)
                    .filter(|value| !value.trim().is_empty())
                    .map(PathBuf::from),
                work_dir,
                startup_timeout,
                market_engine: implementation(&lookup, MARKET_ENGINE)?,
                execution_engine: implementation(&lookup, EXECUTION_ENGINE)?,
                rust_bin_dir: lookup(RUST_BIN_DIR)
                    .filter(|value| !value.trim().is_empty())
                    .map(PathBuf::from),
                postgres_url: url(&lookup, POSTGRES_URL),
            }))
        }
        _ => Err(HarnessError::Config(format!(
            "set both {MARKET_URL} and {EXECUTION_URL}, or neither"
        ))),
    }
}

/// Builds the target from the process environment.
///
/// # Errors
///
/// See [`target_from`].
pub fn target_from_env() -> Result<Target, HarnessError> {
    target_from(|name| env::var(name).ok())
}

/// Returns a new, not yet created, directory path under the system temp dir.
fn fresh_work_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    env::temp_dir().join(format!(
        "joseph-system-tests-{}-{nanos}",
        std::process::id()
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Returns a lookup over `pairs`.
    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    /// Checks that no URL selects spawning with the defaults.
    #[test]
    fn spawns_by_default() {
        let Target::Spawn(spawn) = target_from(lookup(&[])).expect("defaults are valid") else {
            panic!("expected spawn mode");
        };
        assert_eq!(spawn.startup_timeout, DEFAULT_STARTUP_TIMEOUT);
        assert!(spawn.engine_venvs.is_none());
        assert!(spawn.root.join("system-tests").is_dir());
        assert_eq!(spawn.market_engine, Implementation::Python);
        assert_eq!(spawn.execution_engine, Implementation::Python);
        assert!(!spawn.uses_rust());
    }

    /// Checks that each service can run as its Rust binary.
    #[test]
    fn selects_rust_engines() {
        let Target::Spawn(spawn) = target_from(lookup(&[
            (EXECUTION_ENGINE, "rust"),
            (RUST_BIN_DIR, "/opt/joseph/bin"),
        ]))
        .expect("valid selection") else {
            panic!("expected spawn mode");
        };
        assert_eq!(spawn.market_engine, Implementation::Python);
        assert_eq!(spawn.execution_engine, Implementation::Rust);
        assert_eq!(spawn.rust_bin_dir, Some(PathBuf::from("/opt/joseph/bin")));
        assert!(spawn.uses_rust());
        assert!(target_from(lookup(&[(MARKET_ENGINE, "java")])).is_err());
    }

    /// Checks that both URLs select an external stack, trimmed.
    #[test]
    fn targets_a_running_stack_by_url() {
        let target = target_from(lookup(&[
            (MARKET_URL, "http://127.0.0.1:8000/"),
            (EXECUTION_URL, " http://127.0.0.1:8100 "),
            (LIVE_URL, "http://127.0.0.1:8200"),
            (STARTUP_TIMEOUT_S, "5"),
        ]))
        .expect("valid URLs");
        assert_eq!(
            target,
            Target::External(ExternalUrls {
                market: "http://127.0.0.1:8000".into(),
                execution: "http://127.0.0.1:8100".into(),
                clocked: None,
                clocked_queue: None,
                live: Some("http://127.0.0.1:8200".into()),
                startup_timeout: Duration::from_secs(5),
            })
        );
    }

    /// Checks that a single URL or a bad timeout is refused.
    #[test]
    fn refuses_half_configured_targets() {
        assert!(target_from(lookup(&[(MARKET_URL, "http://x")])).is_err());
        assert!(target_from(lookup(&[(STARTUP_TIMEOUT_S, "0")])).is_err());
        assert!(target_from(lookup(&[(STARTUP_TIMEOUT_S, "soon")])).is_err());
    }
}
