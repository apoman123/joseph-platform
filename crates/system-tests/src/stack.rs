// SPDX-License-Identifier: MIT
//! The system-test topology: market engine, execution engine and the
//! execution engines started on first use.
//!
//! Mirrors the `services`, `clocked`, `clocked_queue` and `live` fixtures of
//! `system-tests/tests/conftest.py`, including every environment variable.
//! Each service runs as the Python service (default) or its Rust binary
//! (`JOSEPH_SYSTEM_MARKET_ENGINE`, `JOSEPH_SYSTEM_EXECUTION_ENGINE`): the
//! Rust Execution service gets the same `JOSEPH_*` variables plus
//! `JOSEPH_EXECUTION_BIND`, and its clocked instances run
//! `joseph-system-clocked-execution`; the Rust Market service serves the
//! DEMO venue (`mock`) with the harness tokens and runs the catalog scripts
//! in the market engine's Python environment.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};

use data_encoding::BASE64;
use reqwest::blocking::Client;

use crate::clock::now_ms;
use crate::config::{ExternalUrls, Implementation, SpawnConfig, Target};
use crate::engine::{EngineProcess, EngineSpec, free_port, wait_for_health};
use crate::error::HarnessError;
use crate::postgres::{PYTHON_DRIVER, Schemas};
use crate::{
    MAX_ANCHORED_BARS, ORDERS_PROBE_SOURCE, PROBE_SOURCE, SERVICE_TOKEN, STEP_UP_SECRET, TENANT_A, TENANT_B, TOKEN_A,
    TOKEN_B,
};

/// Market engine project directory.
pub const MARKET: &str = "joseph-market-engine";
/// Execution engine project directory.
pub const EXECUTION: &str = "joseph-execution-engine";
/// Uvicorn factory of the market engine.
pub const MARKET_APP: &str = "joseph.bootstrap:create_application";
/// Uvicorn factory of the execution engine.
pub const EXECUTION_APP: &str = "joseph_execution.bootstrap:create_application";
/// Uvicorn factory of the clocked execution engine (in the launchers dir).
pub const CLOCKED_APP: &str = "clocked_execution:create_application";
/// Rust Market service binary.
pub const RUST_MARKET_BIN: &str = "joseph-market-engine";
/// Rust Execution service binary.
pub const RUST_EXECUTION_BIN: &str = "joseph-execution-engine";
/// Rust Execution service on a settable clock (this crate).
pub const RUST_CLOCKED_BIN: &str = "joseph-system-clocked-execution";
/// Packages whose binaries the Rust services need.
const RUST_PACKAGES: [&str; 3] = [
    "joseph-market-engine",
    "joseph-execution-engine",
    "joseph-system-tests",
];

/// Execution engines that start on first use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    /// Settable clock; closed markets `reject`.
    Clocked,
    /// Settable clock; closed markets `queue`.
    ClockedQueue,
    /// Stock entry point with the LIVE gate open and a step-up secret.
    Live,
}

impl Extra {
    /// Returns the instance name (log file stem) of the extra engine.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clocked => "execution-clocked",
            Self::ClockedQueue => "execution-queue",
            Self::Live => "execution-live",
        }
    }

    /// Returns the variable that names a running instance in URL mode.
    pub fn url_variable(self) -> &'static str {
        match self {
            Self::Clocked => crate::config::CLOCKED_URL,
            Self::ClockedQueue => crate::config::CLOCKED_QUEUE_URL,
            Self::Live => crate::config::LIVE_URL,
        }
    }
}

/// A running system-test stack.
#[derive(Debug)]
pub struct Stack {
    /// Market engine base URL.
    market_url: String,
    /// Main execution engine base URL.
    execution_url: String,
    /// How the stack was obtained.
    target: Target,
    /// Connection pool shared by every client.
    http: Client,
    /// Processes this harness started, in start order.
    processes: Mutex<Vec<EngineProcess>>,
    /// The clocked (`reject`) engine, once requested.
    clocked: OnceLock<Result<Option<String>, String>>,
    /// The clocked (`queue`) engine, once requested.
    clocked_queue: OnceLock<Result<Option<String>, String>>,
    /// The LIVE-gate-open engine, once requested.
    live: OnceLock<Result<Option<String>, String>>,
    /// Directory of the Rust service binaries, when any service is Rust.
    rust_bin: Option<PathBuf>,
    /// PostgreSQL schemas of the engines, when they use PostgreSQL.
    schemas: Option<Schemas>,
}

/// Returns the cargo profile directory this process runs from
/// (`<target>/<profile>`), for test binaries in `deps/` too.
fn own_profile_dir() -> Result<PathBuf, HarnessError> {
    let exe =
        std::env::current_exe().map_err(|err| HarnessError::io("locating the test binary", err))?;
    let mut dir = exe
        .parent()
        .ok_or_else(|| HarnessError::Config("the test binary has no directory".into()))?
        .to_path_buf();
    if dir.file_name().is_some_and(|name| name == "deps") {
        dir.pop();
    }
    Ok(dir)
}

/// Returns the directory of the Rust service binaries: the configured one,
/// or this process's own profile directory after `cargo build` has brought
/// the binaries up to date there.
///
/// # Errors
///
/// Returns [`HarnessError::Config`] when the build fails or a binary is
/// missing.
pub fn rust_binaries(spawn: &SpawnConfig) -> Result<PathBuf, HarnessError> {
    let dir = match &spawn.rust_bin_dir {
        Some(dir) => dir.clone(),
        None => {
            let profile_dir = own_profile_dir()?;
            let target = profile_dir.parent().ok_or_else(|| {
                HarnessError::Config("the profile directory has no target directory".into())
            })?;
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let mut command = Command::new(cargo);
            command
                .current_dir(&spawn.root)
                .args(["build", "--locked", "--bins", "--target-dir"])
                .arg(target);
            match profile_dir.file_name().and_then(|name| name.to_str()) {
                Some("debug") | None => {}
                Some("release") => {
                    command.arg("--release");
                }
                Some(profile) => {
                    command.args(["--profile", profile]);
                }
            }
            for package in RUST_PACKAGES {
                command.args(["-p", package]);
            }
            let status = command
                .status()
                .map_err(|err| HarnessError::io("running cargo build", err))?;
            if !status.success() {
                return Err(HarnessError::Config(format!(
                    "cargo build of the Rust services failed ({status})"
                )));
            }
            profile_dir
        }
    };
    for binary in [RUST_MARKET_BIN, RUST_EXECUTION_BIN, RUST_CLOCKED_BIN] {
        if !dir.join(binary).is_file() {
            return Err(HarnessError::Config(format!(
                "{} is missing; build it with `cargo build --bins -p joseph-market-engine \
                 -p joseph-execution-engine -p joseph-system-tests`",
                dir.join(binary).display()
            )));
        }
    }
    Ok(dir)
}

/// Returns `count` random bytes, base64-encoded.
fn random_key(count: usize) -> Result<String, HarnessError> {
    let mut bytes = vec![0_u8; count];
    getrandom::fill(&mut bytes).map_err(|err| {
        HarnessError::Config(format!(
            "no operating-system randomness for test keys: {err}"
        ))
    })?;
    Ok(BASE64.encode(&bytes))
}

/// Returns the variables every engine instance shares.
fn common_env() -> Vec<(String, String)> {
    vec![
        (
            "JOSEPH_DEV_TOKENS".into(),
            format!("{TOKEN_A}:{TENANT_A}:user-a,{TOKEN_B}:{TENANT_B}:user-b"),
        ),
        ("JOSEPH_SERVICE_TOKEN".into(), SERVICE_TOKEN.into()),
        ("JOSEPH_LIVE_TRADING_ENABLED".into(), "false".into()),
        ("JOSEPH_CORS_ORIGINS".into(), "http://localhost:3000".into()),
    ]
}

/// Returns the environment of an execution engine on `database_url`,
/// against `market_url`, with `extra` variables last.
fn execution_env_url(
    database_url: &str,
    market_url: &str,
    extra: &[(&str, String)],
) -> Result<Vec<(String, String)>, HarnessError> {
    let mut env = common_env();
    env.extend([
        ("JOSEPH_DATABASE_URL".into(), database_url.into()),
        ("JOSEPH_MARKET_URL".into(), market_url.into()),
        ("JOSEPH_VAULT_MASTER_KEY".into(), random_key(32)?),
        ("JOSEPH_PREVIEW_SECRET".into(), random_key(32)?),
        ("JOSEPH_MARKET_GATEWAY".into(), "http".into()),
        ("JOSEPH_BACKGROUND_TASKS".into(), "true".into()),
        ("JOSEPH_TICK_INTERVAL_MS".into(), "500".into()),
    ]);
    for (key, value) in extra {
        env.retain(|(existing, _)| existing != key);
        env.push(((*key).to_owned(), value.clone()));
    }
    Ok(env)
}

/// Returns the `uv run --with` packages of a Python engine of `spawn`: the
/// PostgreSQL driver when the engines use PostgreSQL.
fn python_driver(spawn: &SpawnConfig) -> Vec<String> {
    if spawn.postgres_url.is_some() {
        vec![PYTHON_DRIVER.to_owned()]
    } else {
        Vec::new()
    }
}

/// Returns the environment of the Rust Market service of `spawn` on
/// `port`: the Python instance's `market_env` (database, execution URL,
/// tokens, strategy loop settings, probe plugin path) plus the bind
/// address, the deterministic DEMO venue (`mock`), the harness tokens under
/// the Rust service's names, the Python script worker (the market
/// engine's environment of `spawn`: `uv run`, or the pre-synced `.venv` with
/// this checkout's sources first on `PYTHONPATH`) and the directory of
/// the Rust strategy guest ([`wasm_guests`]).
fn rust_market_env(
    spawn: &SpawnConfig,
    port: u16,
    market_env: &[(String, String)],
) -> Vec<(String, String)> {
    let mut env = market_env.to_vec();
    let project = spawn.root.join(MARKET);
    let worker = match &spawn.engine_venvs {
        Some(venvs) => {
            let sources = project.join("src");
            if let Some((_, path)) = env.iter_mut().find(|(name, _)| name == "PYTHONPATH") {
                *path = format!("{}:{path}", sources.display());
            }
            vec![
                venvs
                    .join(MARKET)
                    .join(".venv")
                    .join("bin")
                    .join("python")
                    .display()
                    .to_string(),
            ]
        }
        None => vec![
            "uv".to_owned(),
            "run".to_owned(),
            "--frozen".to_owned(),
            "--project".to_owned(),
            project.display().to_string(),
            "python".to_owned(),
        ],
    };
    let database = market_env
        .iter()
        .find(|(name, _)| name == "JOSEPH_DATABASE_URL")
        .map(|(_, url)| url.clone())
        .unwrap_or_default();
    env.extend([
        ("JOSEPH_RUST_BIND".into(), format!("127.0.0.1:{port}")),
        ("JOSEPH_RUST_SOURCE".into(), "mock".into()),
        (
            "JOSEPH_RUST_PYTHON_WORKER".into(),
            serde_json::to_string(&worker).unwrap_or_default(),
        ),
        ("JOSEPH_RUST_DATABASE_URL".into(), database),
        (
            "JOSEPH_RUST_DEV_TOKENS".into(),
            format!("{TOKEN_A}:{TENANT_A}:user-a,{TOKEN_B}:{TENANT_B}:user-b"),
        ),
    ]);
    // The Rust strategy guest; without it, the SDK strategy system test
    // reports that the module is missing from the catalog.
    match wasm_guests(spawn) {
        Ok(dir) => env.push(("JOSEPH_SCRIPT_WASM_DIR".into(), dir.display().to_string())),
        Err(err) => eprintln!("the Rust strategy guest is not available: {err}"),
    }
    env
}

/// Writes the probe plugin module and its distribution metadata to `dir`.
///
/// `importlib.metadata` finds the `.dist-info` on `PYTHONPATH` like an
/// installed package's, so the market engine loads the probe through the
/// `joseph.scripts` entry-point group.
///
/// # Errors
///
/// Returns [`HarnessError::Io`] when a file cannot be written.
pub fn install_probe(dir: &Path) -> Result<(), HarnessError> {
    let info = dir.join("joseph_system_probe-1.0.dist-info");
    let write = |path: PathBuf, contents: &str| {
        fs::write(&path, contents)
            .map_err(|err| HarnessError::io(format!("writing {}", path.display()), err))
    };
    fs::create_dir_all(&info)
        .map_err(|err| HarnessError::io(format!("creating {}", info.display()), err))?;
    write(dir.join("joseph_system_probe.py"), PROBE_SOURCE)?;
    write(
        dir.join("joseph_system_probe_orders.py"),
        ORDERS_PROBE_SOURCE,
    )?;
    write(
        info.join("METADATA"),
        "Metadata-Version: 2.1\nName: joseph-system-probe\nVersion: 1.0\n",
    )?;
    write(
        info.join("entry_points.txt"),
        "[joseph.scripts]\nsystem-probe = joseph_system_probe:ProbeLong\n\
         system-probe-orders = joseph_system_probe_orders:OrdersStrategy\n",
    )
}

/// The Rust strategy guest the Rust Market service loads: built once per
/// test process into the work directory, or the build error.
static WASM_GUESTS: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Builds the Rust strategy guest `guest-strategy-orders` for Wasm (release,
/// locked, offline, as `joseph_script_runner::guest_build` does) once, and
/// returns the directory holding only its module, for
/// `JOSEPH_SCRIPT_WASM_DIR`.
///
/// # Errors
///
/// Returns [`HarnessError::Config`] when the build fails (no
/// `wasm32-unknown-unknown` target, or dependencies missing offline).
pub fn wasm_guests(spawn: &SpawnConfig) -> Result<PathBuf, HarnessError> {
    WASM_GUESTS
        .get_or_init(|| {
            let target = spawn.work_dir.join("wasm-target");
            let out = spawn.work_dir.join("wasm-guests");
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let status = Command::new(cargo)
                .current_dir(&spawn.root)
                .env_remove("RUSTFLAGS")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "--offline",
                    "--target",
                    "wasm32-unknown-unknown",
                    "-p",
                    "guest-strategy-orders",
                    "--manifest-path",
                ])
                .arg(spawn.root.join("crates/script-sdk/guests/Cargo.toml"))
                .arg("--target-dir")
                .arg(&target)
                .status()
                .map_err(|err| format!("running cargo build of the Wasm guest: {err}"))?;
            if !status.success() {
                return Err(format!("cargo build of the Wasm guest failed ({status})"));
            }
            fs::create_dir_all(&out).map_err(|err| format!("creating {}: {err}", out.display()))?;
            let module = "guest_strategy_orders.wasm";
            fs::copy(
                target.join("wasm32-unknown-unknown/release").join(module),
                out.join(module),
            )
            .map_err(|err| format!("copying {module}: {err}"))?;
            Ok(out)
        })
        .clone()
        .map_err(HarnessError::Config)
}

/// Joins `first` with the inherited `PYTHONPATH`, if any.
fn pythonpath_with(first: &Path) -> String {
    let mut entries = vec![first.to_path_buf()];
    if let Some(existing) = std::env::var_os("PYTHONPATH") {
        entries.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(entries).map_or_else(
        |_| first.display().to_string(),
        |joined| joined.to_string_lossy().into_owned(),
    )
}

impl Stack {
    /// Starts or connects to the stack described by `target`.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError`] when an engine cannot start or is unhealthy.
    pub fn start(target: Target) -> Result<Self, HarnessError> {
        let http = Client::builder().build()?;
        match &target {
            Target::External(urls) => {
                for url in [&urls.market, &urls.execution] {
                    wait_for_health(
                        &http,
                        &format!("{url}/health"),
                        urls.startup_timeout,
                        &mut || None,
                    )?;
                }
                Ok(Self::assemble(
                    urls.market.clone(),
                    urls.execution.clone(),
                    target.clone(),
                    http,
                    Vec::new(),
                    None,
                    None,
                ))
            }
            Target::Spawn(spawn) => Self::spawn(spawn, target.clone(), http),
        }
    }

    /// Builds a stack value from its parts.
    fn assemble(
        market_url: String,
        execution_url: String,
        target: Target,
        http: Client,
        processes: Vec<EngineProcess>,
        rust_bin: Option<PathBuf>,
        schemas: Option<Schemas>,
    ) -> Self {
        Self {
            market_url,
            execution_url,
            target,
            http,
            processes: Mutex::new(processes),
            clocked: OnceLock::new(),
            clocked_queue: OnceLock::new(),
            live: OnceLock::new(),
            rust_bin,
            schemas,
        }
    }

    /// Starts the market and the main execution engine as `services` does.
    fn spawn(spawn: &SpawnConfig, target: Target, http: Client) -> Result<Self, HarnessError> {
        let work = &spawn.work_dir;
        let probe = work.join("probe-plugin");
        fs::create_dir_all(&probe)
            .map_err(|err| HarnessError::io(format!("creating {}", probe.display()), err))?;
        install_probe(&probe)?;
        let (market_port, exec_port) = (free_port()?, free_port()?);
        let market_url = format!("http://127.0.0.1:{market_port}");
        let exec_url = format!("http://127.0.0.1:{exec_port}");
        let rust_bin = if spawn.uses_rust() {
            Some(rust_binaries(spawn)?)
        } else {
            None
        };
        let rust_program = |name: &str| rust_bin.as_ref().map(|dir| dir.join(name));
        let schemas = spawn.postgres_url.as_deref().map(Schemas::new);
        let database = |instance: &str, file: &Path| match &schemas {
            Some(schemas) => schemas.create(instance),
            None => Ok(format!("sqlite:///{}", file.display())),
        };
        let mut market_env = common_env();
        market_env.extend([
            ("PYTHONPATH".into(), pythonpath_with(&probe)),
            (
                "JOSEPH_DATABASE_URL".into(),
                database(MARKET, &work.join("market.db"))?,
            ),
            ("JOSEPH_EXECUTION_URL".into(), exec_url.clone()),
            ("JOSEPH_ENABLED_VENUES".into(), "mock".into()),
            ("JOSEPH_DEMO_ONLY".into(), "true".into()),
            ("JOSEPH_STRATEGY_INTERVAL_S".into(), "2".into()),
            (
                "JOSEPH_MAX_ANCHORED_BARS".into(),
                MAX_ANCHORED_BARS.to_string(),
            ),
        ]);
        let market = match spawn.market_engine {
            Implementation::Python => EngineSpec {
                name: MARKET.into(),
                project: MARKET.into(),
                app: MARKET_APP.into(),
                app_dir: None,
                port: market_port,
                env: market_env,
                program: None,
                uv_with: python_driver(spawn),
            },
            Implementation::Rust => EngineSpec {
                name: MARKET.into(),
                project: MARKET.into(),
                app: String::new(),
                app_dir: None,
                port: market_port,
                env: rust_market_env(spawn, market_port, &market_env),
                program: rust_program(RUST_MARKET_BIN),
                uv_with: Vec::new(),
            },
        };
        let mut exec_env = execution_env_url(
            &database(EXECUTION, &work.join("execution.db"))?,
            &market_url,
            &[],
        )?;
        let exec_program = match spawn.execution_engine {
            Implementation::Python => None,
            Implementation::Rust => {
                exec_env.push((
                    "JOSEPH_EXECUTION_BIND".into(),
                    format!("127.0.0.1:{exec_port}"),
                ));
                rust_program(RUST_EXECUTION_BIN)
            }
        };
        let execution = EngineSpec {
            name: EXECUTION.into(),
            project: EXECUTION.into(),
            app: EXECUTION_APP.into(),
            app_dir: None,
            port: exec_port,
            env: exec_env,
            program: exec_program,
            uv_with: python_driver(spawn),
        };
        let mut processes = Vec::new();
        for spec in [market, execution] {
            let mut process =
                EngineProcess::start(&spec, &spawn.root, spawn.engine_venvs.as_deref(), work)?;
            // On failure `processes` drops, which stops what already runs.
            process.wait_healthy(&http, spawn.startup_timeout)?;
            processes.push(process);
        }
        Ok(Self::assemble(
            market_url, exec_url, target, http, processes, rust_bin, schemas,
        ))
    }

    /// Returns the market engine base URL.
    pub fn market_url(&self) -> &str {
        &self.market_url
    }

    /// Returns the main execution engine base URL.
    pub fn execution_url(&self) -> &str {
        &self.execution_url
    }

    /// Returns the shared HTTP connection pool.
    pub fn http(&self) -> &Client {
        &self.http
    }

    /// Returns how the engines were started, when this harness started
    /// them (`None` in URL mode).
    pub fn spawn_config(&self) -> Option<&SpawnConfig> {
        match &self.target {
            Target::Spawn(spawn) => Some(spawn),
            Target::External(_) => None,
        }
    }

    /// Returns the work directory with the databases and server logs, when
    /// this harness started the engines.
    pub fn work_dir(&self) -> Option<&Path> {
        match &self.target {
            Target::Spawn(spawn) => Some(&spawn.work_dir),
            Target::External(_) => None,
        }
    }

    /// Returns the server logs of the engines this harness started.
    pub fn logs(&self) -> Vec<(String, PathBuf)> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|process| (process.name().to_owned(), process.log_path().to_path_buf()))
            .collect()
    }

    /// Returns the base URL of `extra`, starting it on first use.
    ///
    /// `Ok(None)` means the extra engine is not available: a running stack
    /// was targeted without its URL variable.
    ///
    /// # Errors
    ///
    /// Returns why the engine could not start (the same message on every
    /// call).
    pub fn extra(&self, extra: Extra) -> Result<Option<&str>, &str> {
        let cell = match extra {
            Extra::Clocked => &self.clocked,
            Extra::ClockedQueue => &self.clocked_queue,
            Extra::Live => &self.live,
        };
        cell.get_or_init(|| self.start_extra(extra).map_err(|err| err.to_string()))
            .as_ref()
            .map(Option::as_deref)
            .map_err(String::as_str)
    }

    /// Starts (or looks up) the extra engine `extra`.
    fn start_extra(&self, extra: Extra) -> Result<Option<String>, HarnessError> {
        let spawn = match &self.target {
            Target::External(urls) => return self.external_extra(urls, extra),
            Target::Spawn(spawn) => spawn,
        };
        let work = spawn.work_dir.join(extra.name());
        fs::create_dir_all(&work)
            .map_err(|err| HarnessError::io(format!("creating {}", work.display()), err))?;
        let database = work.join("execution.db");
        let (app, app_dir, overrides): (&str, Option<PathBuf>, Vec<(&str, String)>) = match extra {
            Extra::Clocked => (
                CLOCKED_APP,
                Some(spawn.root.join("system-tests").join("launchers")),
                vec![("JOSEPH_SYSTEM_TEST_CLOCK_MS", now_ms().to_string())],
            ),
            Extra::ClockedQueue => (
                CLOCKED_APP,
                Some(spawn.root.join("system-tests").join("launchers")),
                vec![
                    ("JOSEPH_SYSTEM_TEST_CLOCK_MS", now_ms().to_string()),
                    ("JOSEPH_EQUITY_CLOSED_MARKET_ORDERS", "queue".into()),
                ],
            ),
            Extra::Live => (
                EXECUTION_APP,
                None,
                vec![
                    ("JOSEPH_LIVE_TRADING_ENABLED", "true".into()),
                    ("JOSEPH_STEP_UP_TOTP_SECRET", STEP_UP_SECRET.into()),
                    ("JOSEPH_LIVE_STREAMS", "false".into()),
                ],
            ),
        };
        let port = free_port()?;
        let database_url = match &self.schemas {
            Some(schemas) => schemas.create(extra.name())?,
            None => format!("sqlite:///{}", database.display()),
        };
        let mut env = execution_env_url(&database_url, &self.market_url, &overrides)?;
        let program = match (spawn.execution_engine, &self.rust_bin) {
            (Implementation::Rust, Some(dir)) => {
                env.push(("JOSEPH_EXECUTION_BIND".into(), format!("127.0.0.1:{port}")));
                Some(dir.join(match extra {
                    Extra::Clocked | Extra::ClockedQueue => RUST_CLOCKED_BIN,
                    Extra::Live => RUST_EXECUTION_BIN,
                }))
            }
            _ => None,
        };
        let spec = EngineSpec {
            name: extra.name().into(),
            project: EXECUTION.into(),
            app: app.into(),
            app_dir,
            port,
            env,
            program,
            uv_with: python_driver(spawn),
        };
        let mut process =
            EngineProcess::start(&spec, &spawn.root, spawn.engine_venvs.as_deref(), &work)?;
        process.wait_healthy(&self.http, spawn.startup_timeout)?;
        let url = process.url().to_owned();
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(process);
        Ok(Some(url))
    }

    /// Returns the configured URL of `extra` in URL mode, after a health check.
    fn external_extra(
        &self,
        urls: &ExternalUrls,
        extra: Extra,
    ) -> Result<Option<String>, HarnessError> {
        let url = match extra {
            Extra::Clocked => &urls.clocked,
            Extra::ClockedQueue => &urls.clocked_queue,
            Extra::Live => &urls.live,
        };
        let Some(url) = url else {
            return Ok(None);
        };
        wait_for_health(
            &self.http,
            &format!("{url}/health"),
            urls.startup_timeout,
            &mut || None,
        )?;
        Ok(Some(url.clone()))
    }

    /// Stops every engine this harness started, newest first.
    pub fn shutdown(&self) {
        let mut processes = self
            .processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while let Some(mut process) = processes.pop() {
            process.stop();
        }
        if let Some(schemas) = &self.schemas {
            schemas.drop_all();
        }
    }
}

/// A Market and an Execution service of their own, on their own databases,
/// for crash drills: both can be killed with SIGKILL at once and started
/// again on the same databases and ports, the Execution service as either
/// implementation.
#[derive(Debug)]
pub struct CrashPair {
    /// How the harness starts engines.
    spawn: SpawnConfig,
    /// Connection pool for health checks.
    http: Client,
    /// Directory of the pair's SQLite files and logs.
    work: PathBuf,
    /// The Market service.
    market_spec: EngineSpec,
    /// Environment of the Execution service (keys kept across restarts).
    execution_env: Vec<(String, String)>,
    /// Port of the Execution service.
    execution_port: u16,
    /// Directory of the Rust service binaries.
    rust_bin: PathBuf,
    /// The running Market service.
    market: Option<EngineProcess>,
    /// The running Execution service.
    execution: Option<EngineProcess>,
    /// PostgreSQL schemas of the pair, when it uses PostgreSQL.
    schemas: Option<Schemas>,
    /// Starts so far (log file suffix).
    starts: usize,
}

impl CrashPair {
    /// Starts a pair under `spawn` with the Execution service as
    /// `execution`; `extra` adds Execution variables.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError`] when an engine cannot start or is unhealthy.
    pub fn start(
        spawn: &SpawnConfig,
        execution: Implementation,
        extra: &[(&str, String)],
    ) -> Result<Self, HarnessError> {
        let work = spawn.work_dir.join("crash-pair");
        fs::create_dir_all(&work)
            .map_err(|err| HarnessError::io(format!("creating {}", work.display()), err))?;
        let probe = work.join("probe-plugin");
        fs::create_dir_all(&probe)
            .map_err(|err| HarnessError::io(format!("creating {}", probe.display()), err))?;
        install_probe(&probe)?;
        let rust_bin = rust_binaries(spawn)?;
        let schemas = spawn.postgres_url.as_deref().map(Schemas::new);
        let database = |instance: &str, file: &Path| match &schemas {
            Some(schemas) => schemas.create(instance),
            None => Ok(format!("sqlite:///{}", file.display())),
        };
        let (market_port, execution_port) = (free_port()?, free_port()?);
        let market_url = format!("http://127.0.0.1:{market_port}");
        let mut market_env = common_env();
        market_env.extend([
            ("PYTHONPATH".into(), pythonpath_with(&probe)),
            (
                "JOSEPH_DATABASE_URL".into(),
                database("crash-market", &work.join("market.db"))?,
            ),
            (
                "JOSEPH_EXECUTION_URL".into(),
                format!("http://127.0.0.1:{execution_port}"),
            ),
            ("JOSEPH_ENABLED_VENUES".into(), "mock".into()),
            ("JOSEPH_DEMO_ONLY".into(), "true".into()),
            (
                "JOSEPH_MAX_ANCHORED_BARS".into(),
                MAX_ANCHORED_BARS.to_string(),
            ),
        ]);
        let market_spec = match spawn.market_engine {
            Implementation::Python => EngineSpec {
                name: "crash-market".into(),
                project: MARKET.into(),
                app: MARKET_APP.into(),
                app_dir: None,
                port: market_port,
                env: market_env,
                program: None,
                uv_with: python_driver(spawn),
            },
            Implementation::Rust => EngineSpec {
                name: "crash-market".into(),
                project: MARKET.into(),
                app: String::new(),
                app_dir: None,
                port: market_port,
                env: rust_market_env(spawn, market_port, &market_env),
                program: Some(rust_bin.join(RUST_MARKET_BIN)),
                uv_with: Vec::new(),
            },
        };
        let execution_env = execution_env_url(
            &database("crash-execution", &work.join("execution.db"))?,
            &market_url,
            extra,
        )?;
        let mut pair = Self {
            spawn: spawn.clone(),
            http: Client::builder().build()?,
            work,
            market_spec,
            execution_env,
            execution_port,
            rust_bin,
            market: None,
            execution: None,
            schemas,
            starts: 0,
        };
        pair.restart(execution)?;
        Ok(pair)
    }

    /// Returns the Market service base URL.
    pub fn market_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.market_spec.port)
    }

    /// Returns the Execution service base URL.
    pub fn execution_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.execution_port)
    }

    /// Returns the server logs of the current processes.
    pub fn logs(&self) -> Vec<PathBuf> {
        [&self.market, &self.execution]
            .into_iter()
            .flatten()
            .map(|process| process.log_path().to_path_buf())
            .collect()
    }

    /// Kills both services at once with SIGKILL, as a power loss would.
    pub fn kill(&mut self) {
        let processes = [self.execution.take(), self.market.take()];
        for mut process in processes.into_iter().flatten() {
            process.kill();
        }
    }

    /// Starts both services again on the same databases and ports, the
    /// Execution service as `execution`.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError`] when an engine cannot start or is unhealthy.
    pub fn restart(&mut self, execution: Implementation) -> Result<(), HarnessError> {
        self.kill();
        self.starts += 1;
        let mut market = self.market_spec.clone();
        market.name = format!("crash-market-{}", self.starts);
        let mut env = self.execution_env.clone();
        let program = match execution {
            Implementation::Python => None,
            Implementation::Rust => {
                env.push((
                    "JOSEPH_EXECUTION_BIND".into(),
                    format!("127.0.0.1:{}", self.execution_port),
                ));
                Some(self.rust_bin.join(RUST_EXECUTION_BIN))
            }
        };
        let execution = EngineSpec {
            name: format!("crash-execution-{}-{}", self.starts, execution.name()),
            project: EXECUTION.into(),
            app: EXECUTION_APP.into(),
            app_dir: None,
            port: self.execution_port,
            env,
            program,
            uv_with: python_driver(&self.spawn),
        };
        let venvs = self.spawn.engine_venvs.clone();
        let mut process =
            EngineProcess::start(&market, &self.spawn.root, venvs.as_deref(), &self.work)?;
        process.wait_healthy(&self.http, self.spawn.startup_timeout)?;
        self.market = Some(process);
        let mut process =
            EngineProcess::start(&execution, &self.spawn.root, venvs.as_deref(), &self.work)?;
        process.wait_healthy(&self.http, self.spawn.startup_timeout)?;
        self.execution = Some(process);
        Ok(())
    }
}

impl Drop for CrashPair {
    /// Stops both services and drops the pair's schemas.
    fn drop(&mut self) {
        for process in [&mut self.execution, &mut self.market]
            .into_iter()
            .flatten()
        {
            process.stop();
        }
        if let Some(schemas) = &self.schemas {
            schemas.drop_all();
        }
    }
}

impl Drop for Stack {
    /// Stops the engines in reverse start order, as the Python `ExitStack`.
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that the probe plugin files match the Python fixture's layout.
    #[test]
    fn installs_the_probe_plugin() {
        let dir = std::env::temp_dir().join(format!("joseph-probe-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        install_probe(&dir).expect("probe installs");
        let module = fs::read_to_string(dir.join("joseph_system_probe.py")).expect("module");
        assert!(module.contains("class ProbeLong(joseph_script.Strategy):"));
        let orders = fs::read_to_string(dir.join("joseph_system_probe_orders.py")).expect("module");
        assert!(orders.contains("class OrdersStrategy(joseph_script.Strategy):"));
        let entry =
            fs::read_to_string(dir.join("joseph_system_probe-1.0.dist-info/entry_points.txt"))
                .expect("entry points");
        assert_eq!(
            entry,
            "[joseph.scripts]\nsystem-probe = joseph_system_probe:ProbeLong\n\
             system-probe-orders = joseph_system_probe_orders:OrdersStrategy\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Checks that overrides replace the defaults of the execution engine.
    #[test]
    fn execution_env_applies_overrides() {
        let env = execution_env_url(
            "sqlite:////tmp/x.db",
            "http://127.0.0.1:1",
            &[("JOSEPH_LIVE_TRADING_ENABLED", "true".into())],
        )
        .expect("env builds");
        let live: Vec<_> = env
            .iter()
            .filter(|(key, _)| key == "JOSEPH_LIVE_TRADING_ENABLED")
            .collect();
        assert_eq!(
            live,
            [&("JOSEPH_LIVE_TRADING_ENABLED".to_owned(), "true".to_owned())]
        );
        let key = &env
            .iter()
            .find(|(key, _)| key == "JOSEPH_VAULT_MASTER_KEY")
            .expect("vault key")
            .1;
        assert_eq!(BASE64.decode(key.as_bytes()).expect("base64").len(), 32);
    }
}
