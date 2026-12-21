// SPDX-License-Identifier: MIT
//! One engine as a local process: a Python service under `uvicorn` or a
//! Rust service binary.
//!
//! Commands match `_command` and `_start` in
//! `system-tests/tests/conftest.py`: `uv run --frozen uvicorn <app>
//! --factory --host 127.0.0.1 --port <port> --log-level warning` from the
//! engine's project directory, or `<venvs>/<project>/.venv/bin/python -m
//! uvicorn ...` with this checkout's sources first on `PYTHONPATH` when
//! `JOSEPH_SYSTEM_ENGINE_VENVS` is set. A Rust service runs its binary
//! (`EngineSpec::program`) from the repository root with no arguments; its
//! listen address comes from its environment.
//!
//! Each engine runs in its own process group, so stopping it reaches `uv`
//! and the Python server under it. A small `sh` watchdog per engine stops
//! the group when the harness process is gone, because a stack held in a
//! `static` (as the test session does) is never dropped.

use std::ffi::OsString;
use std::fs::{self, File};
use std::net::TcpListener;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::HarnessError;

/// Time a stopped engine gets to exit before it is killed.
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long [`EngineProcess::stop`] waits for a killed group to disappear.
#[cfg(unix)]
const GROUP_EXIT_WAIT: Duration = Duration::from_secs(2);
/// Interval between health probes.
const HEALTH_POLL: Duration = Duration::from_millis(500);
/// Bytes of server log quoted in a startup error.
const LOG_TAIL_BYTES: usize = 4_000;

/// What to run for one engine instance.
#[derive(Clone, Debug)]
pub struct EngineSpec {
    /// Instance name (log file stem).
    pub name: String,
    /// Project directory name under the repository root.
    pub project: String,
    /// Uvicorn application factory path.
    pub app: String,
    /// Extra directory searched for `app` (the launchers).
    pub app_dir: Option<PathBuf>,
    /// Port to bind.
    pub port: u16,
    /// Variables added to the inherited environment.
    pub env: Vec<(String, String)>,
    /// Binary to run instead of `uvicorn` (a Rust service), from the
    /// repository root; `project`, `app` and `app_dir` are then unused.
    pub program: Option<PathBuf>,
    /// Extra packages for `uv run --with` (the PostgreSQL driver).
    pub uv_with: Vec<String>,
}

/// Program, arguments and `PYTHONPATH` that run one engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// Program to execute.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// `PYTHONPATH` to set, if it changes.
    pub pythonpath: Option<OsString>,
}

/// Returns the uvicorn arguments of `spec`.
pub fn uvicorn_args(spec: &EngineSpec) -> Vec<String> {
    let mut args = vec![
        spec.app.clone(),
        "--factory".into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        spec.port.to_string(),
        "--log-level".into(),
        "warning".into(),
    ];
    if let Some(app_dir) = &spec.app_dir {
        args.push("--app-dir".into());
        args.push(app_dir.display().to_string());
    }
    args
}

/// Builds the launch of `spec` from `root`, the optional `venvs` checkout and
/// the `PYTHONPATH` the engine would otherwise get (`base_pythonpath`).
pub fn launch(
    spec: &EngineSpec,
    root: &Path,
    venvs: Option<&Path>,
    base_pythonpath: Option<OsString>,
) -> Launch {
    if let Some(program) = &spec.program {
        return Launch {
            program: program.clone(),
            args: Vec::new(),
            pythonpath: base_pythonpath,
        };
    }
    let uvicorn = uvicorn_args(spec);
    match venvs {
        None => Launch {
            program: PathBuf::from("uv"),
            args: ["run", "--frozen"]
                .into_iter()
                .map(String::from)
                .chain(
                    spec.uv_with
                        .iter()
                        .flat_map(|package| ["--with".to_owned(), package.clone()]),
                )
                .chain(std::iter::once("uvicorn".to_owned()))
                .chain(uvicorn)
                .collect(),
            pythonpath: base_pythonpath,
        },
        Some(venvs) => {
            let sources = root.join(&spec.project).join("src");
            let mut entries = vec![sources];
            if let Some(existing) = &base_pythonpath {
                entries.extend(std::env::split_paths(existing));
            }
            Launch {
                program: venvs
                    .join(&spec.project)
                    .join(".venv")
                    .join("bin")
                    .join("python"),
                args: ["-m", "uvicorn"]
                    .into_iter()
                    .map(String::from)
                    .chain(uvicorn)
                    .collect(),
                pythonpath: std::env::join_paths(entries).ok(),
            }
        }
    }
}

/// Returns a localhost TCP port that is free at the time of the call.
///
/// # Errors
///
/// Returns [`HarnessError::Io`] when no port can be bound.
pub fn free_port() -> Result<u16, HarnessError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|err| HarnessError::io("binding a free port", err))?;
    let port = listener
        .local_addr()
        .map_err(|err| HarnessError::io("reading a bound port", err))?
        .port();
    Ok(port)
}

/// A running engine process.
#[derive(Debug)]
pub struct EngineProcess {
    /// Instance name.
    name: String,
    /// Base URL.
    url: String,
    /// Server log (stdout and stderr).
    log_path: PathBuf,
    /// The `uv` (or Python) process, leader of its own process group.
    child: Child,
    /// Watchdog that stops the group once the harness process is gone.
    watchdog: Option<Child>,
}

impl EngineProcess {
    /// Starts `spec` from `root` with its log in `log_dir`.
    ///
    /// The log file is the process's stdout and stderr; the harness closes
    /// its own handles once the process has started.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError::Io`] when the log cannot be created or the
    /// program cannot be started.
    pub fn start(
        spec: &EngineSpec,
        root: &Path,
        venvs: Option<&Path>,
        log_dir: &Path,
    ) -> Result<Self, HarnessError> {
        fs::create_dir_all(log_dir)
            .map_err(|err| HarnessError::io(format!("creating {}", log_dir.display()), err))?;
        let log_path = log_dir.join(format!("{}.log", spec.name));
        let log = File::create(&log_path)
            .map_err(|err| HarnessError::io(format!("creating {}", log_path.display()), err))?;
        let log_err = log
            .try_clone()
            .map_err(|err| HarnessError::io("duplicating the log handle", err))?;
        let base_pythonpath = spec
            .env
            .iter()
            .find(|(key, _)| key == "PYTHONPATH")
            .map(|(_, value)| OsString::from(value))
            .or_else(|| std::env::var_os("PYTHONPATH"));
        let launch = launch(spec, root, venvs, base_pythonpath);
        let child = {
            let mut command = Command::new(&launch.program);
            let cwd = if spec.program.is_some() {
                root.to_path_buf()
            } else {
                root.join(&spec.project)
            };
            command
                .args(&launch.args)
                .current_dir(cwd)
                // A uv environment chosen for another project must not leak
                // into the engines, which are separate uv projects.
                .env_remove("UV_PROJECT_ENVIRONMENT")
                .env_remove("VIRTUAL_ENV")
                .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(log_err));
            #[cfg(unix)]
            command.process_group(0);
            // Windows has no process-group signals; the new group keeps
            // console Ctrl+C away from the engine and `stop`/`kill` end
            // its tree with `taskkill` instead.
            #[cfg(windows)]
            command.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
            if let Some(pythonpath) = &launch.pythonpath {
                command.env("PYTHONPATH", pythonpath);
            }
            command.spawn().map_err(|err| {
                HarnessError::io(
                    format!("starting {} ({})", spec.name, launch.program.display()),
                    err,
                )
            })?
        };
        let watchdog = spawn_watchdog(std::process::id(), child.id());
        Ok(Self {
            name: spec.name.clone(),
            url: format!("http://127.0.0.1:{}", spec.port),
            log_path,
            child,
            watchdog,
        })
    }

    /// Returns the base URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Returns the instance name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the server log path.
    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Polls `/health` until it answers 200, the process exits or `timeout`
    /// passes.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError::Unhealthy`] with the log tail on failure.
    pub fn wait_healthy(
        &mut self,
        http: &reqwest::blocking::Client,
        timeout: Duration,
    ) -> Result<(), HarnessError> {
        let url = format!("{}/health", self.url);
        let child = &mut self.child;
        let mut exited = || child.try_wait().ok().flatten();
        let result = wait_for_health(http, &url, timeout, &mut exited);
        result.map_err(|mut err| {
            if let HarnessError::Unhealthy { log_tail, .. } = &mut err {
                *log_tail = read_tail(&self.log_path);
            }
            err
        })
    }

    /// Kills the engine at once without running any shutdown (a crash) and
    /// waits for it to disappear: SIGKILL to the process group on Unix,
    /// `taskkill /T /F` to the whole tree on Windows.
    pub fn kill(&mut self) {
        if let Some(mut watchdog) = self.watchdog.take() {
            let _ = watchdog.kill();
            let _ = watchdog.wait();
        }
        #[cfg(unix)]
        {
            let group = format!("-{}", self.child.id());
            signal_group("-KILL", &group);
            let _ = self.child.wait();
            let deadline = Instant::now() + GROUP_EXIT_WAIT;
            while group_alive(&group) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
        }
        #[cfg(windows)]
        {
            kill_tree(self.child.id());
            let _ = self.child.wait();
        }
    }

    /// Stops the engine: on Unix the process group gets TERM, then KILL
    /// after the grace period; on Windows `taskkill /T /F` ends the whole
    /// tree at once because Windows has no SIGTERM.
    pub fn stop(&mut self) {
        if let Some(mut watchdog) = self.watchdog.take() {
            // The watchdog is a plain `sh`; it needs no grace period.
            let _ = watchdog.kill();
            let _ = watchdog.wait();
        }
        #[cfg(unix)]
        {
            let group = format!("-{}", self.child.id());
            if self.child.try_wait().ok().flatten().is_none() {
                signal_group("-TERM", &group);
                let deadline = Instant::now() + STOP_GRACE;
                while Instant::now() < deadline {
                    if self.child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            // Also reaches a server that outlived its `uv` parent.
            signal_group("-KILL", &group);
            let _ = self.child.wait();
            // Killed grandchildren exist until their new parent reaps them.
            let deadline = Instant::now() + GROUP_EXIT_WAIT;
            while group_alive(&group) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
        }
        #[cfg(windows)]
        {
            kill_tree(self.child.id());
            let _ = self.child.wait();
        }
    }
}

impl Drop for EngineProcess {
    /// Stops the engine when its handle goes away.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Polls `url` until it answers 200, `exited` reports an exit status or
/// `timeout` passes.
///
/// # Errors
///
/// Returns [`HarnessError::Unhealthy`] (with an empty log tail).
pub fn wait_for_health(
    http: &reqwest::blocking::Client,
    url: &str,
    timeout: Duration,
    exited: &mut dyn FnMut() -> Option<ExitStatus>,
) -> Result<(), HarnessError> {
    let started = Instant::now();
    let mut last_error = String::from("no response");
    let mut exit = String::from("running");
    while started.elapsed() < timeout {
        if let Some(status) = exited() {
            exit = status.to_string();
            break;
        }
        match http.get(url).timeout(Duration::from_secs(2)).send() {
            Ok(response) if response.status().as_u16() == 200 => return Ok(()),
            Ok(response) => last_error = format!("HTTP {}", response.status()),
            Err(err) => last_error = err.to_string(),
        }
        thread::sleep(HEALTH_POLL);
    }
    Err(HarnessError::Unhealthy {
        url: url.to_owned(),
        elapsed_s: started.elapsed().as_secs_f64(),
        exit,
        last_error,
        log_tail: String::new(),
    })
}

/// Sends `signal` (such as `-TERM`) to the process group `group` (`-<pgid>`).
#[cfg(unix)]
fn signal_group(signal: &str, group: &str) {
    let _ = Command::new("kill")
        .args([signal, "--", group])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Checks whether any process of `group` (a negative process group ID)
/// still exists.
#[cfg(unix)]
fn group_alive(group: &str) -> bool {
    Command::new("kill")
        .args(["-0", "--", group])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Starts a watchdog that stops process group `pgid` once process `parent`
/// (the harness) is gone.
///
/// It runs the external `kill` (through `env`): the `kill` built into some
/// `sh` implementations (dash) rejects `--` before a negative process group.
///
/// Returns `None` when `sh` cannot be started; the engine then relies on the
/// harness dropping it.
#[cfg(unix)]
fn spawn_watchdog(parent: u32, pgid: u32) -> Option<Child> {
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 1; done
env kill -TERM -- "-$2" 2>/dev/null
sleep 10
env kill -KILL -- "-$2" 2>/dev/null"#;
    Command::new("sh")
        .args([
            "-c",
            script,
            "joseph-system-watchdog",
            &parent.to_string(),
            &pgid.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()
}

/// Ends the process tree of `pid` at once (the Windows counterpart of
/// killing a whole process group).
#[cfg(windows)]
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Returns `None` on every platform without `sh`: the engine then relies on
/// the harness dropping it, exactly as when `sh` cannot be started.
#[cfg(not(unix))]
fn spawn_watchdog(_parent: u32, _pgid: u32) -> Option<Child> {
    None
}

/// Returns the last [`LOG_TAIL_BYTES`] of the log at `path`, lossily decoded.
fn read_tail(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    let start = bytes.len().saturating_sub(LOG_TAIL_BYTES);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a spec for the market engine on port 8000.
    fn spec() -> EngineSpec {
        EngineSpec {
            name: "market".into(),
            project: "joseph-market-engine".into(),
            app: "joseph.bootstrap:create_application".into(),
            app_dir: None,
            port: 8000,
            env: Vec::new(),
            program: None,
            uv_with: Vec::new(),
        }
    }

    /// Checks that a Rust service runs its binary without arguments.
    #[test]
    fn launches_rust_binaries_directly() {
        let mut rust = spec();
        rust.program = Some(PathBuf::from("/bin/joseph-market-engine"));
        let launch = launch(&rust, Path::new("/repo"), Some(Path::new("/venvs")), None);
        assert_eq!(launch.program, PathBuf::from("/bin/joseph-market-engine"));
        assert!(launch.args.is_empty());
        assert_eq!(launch.pythonpath, None);
    }

    /// Checks the default command: `uv run --frozen uvicorn ...`.
    #[test]
    fn launches_through_uv_by_default() {
        let launch = launch(&spec(), Path::new("/repo"), None, None);
        assert_eq!(launch.program, PathBuf::from("uv"));
        assert_eq!(
            launch.args,
            [
                "run",
                "--frozen",
                "uvicorn",
                "joseph.bootstrap:create_application",
                "--factory",
                "--host",
                "127.0.0.1",
                "--port",
                "8000",
                "--log-level",
                "warning",
            ]
        );
        assert_eq!(launch.pythonpath, None);
    }

    /// Checks the pre-synced environment command and its `PYTHONPATH`.
    /// The pre-synced launch mode spells its interpreter as the Unix
    /// `.venv/bin/python` with a `:`-separated `PYTHONPATH`; Windows
    /// engines run as program binaries or through `uv`, so the check is
    /// Unix-only.
    #[cfg(unix)]
    #[test]
    fn launches_with_presynced_environments() {
        let mut clocked = spec();
        clocked.project = "joseph-execution-engine".into();
        clocked.app = "clocked_execution:create_application".into();
        clocked.app_dir = Some(PathBuf::from("/repo/system-tests/launchers"));
        let launch = launch(
            &clocked,
            Path::new("/repo"),
            Some(Path::new("/main")),
            Some(OsString::from("/probe")),
        );
        assert_eq!(
            launch.program,
            PathBuf::from("/main/joseph-execution-engine/.venv/bin/python")
        );
        assert_eq!(
            &launch.args[..3],
            ["-m", "uvicorn", "clocked_execution:create_application"]
        );
        assert_eq!(
            &launch.args[launch.args.len() - 2..],
            ["--app-dir", "/repo/system-tests/launchers"]
        );
        assert_eq!(
            launch.pythonpath,
            Some(OsString::from("/repo/joseph-execution-engine/src:/probe"))
        );
    }

    /// Checks that a free port can be bound again. Tests running in
    /// parallel can take a released port before it is bound again, so
    /// one of a few attempts must succeed.
    #[test]
    fn free_port_is_bindable() {
        let bound = (0..5).any(|_| {
            let port = free_port().expect("a free port");
            TcpListener::bind(("127.0.0.1", port)).is_ok()
        });
        assert!(bound);
    }

    /// Checks that a dead server fails the health wait with its exit status.
    #[test]
    fn health_wait_reports_an_exited_process() {
        let http = reqwest::blocking::Client::new();
        #[cfg(unix)]
        let mut child = Command::new("sh")
            .args(["-c", "exit 3"])
            .spawn()
            .expect("sh starts");
        #[cfg(windows)]
        let mut child = Command::new("cmd")
            .args(["/C", "exit 3"])
            .spawn()
            .expect("cmd starts");
        let status = child.wait().expect("the shell exits");
        let mut exited = || Some(status);
        let port = free_port().expect("a free port");
        let err = wait_for_health(
            &http,
            &format!("http://127.0.0.1:{port}/health"),
            Duration::from_secs(5),
            &mut exited,
        )
        .expect_err("the process exited");
        #[cfg(unix)]
        assert!(err.to_string().contains("exit status: 3"), "{err}");
        // Windows' `ExitStatus` displays as "exit code: 3".
        #[cfg(windows)]
        assert!(err.to_string().contains("exit code: 3"), "{err}");
    }

    /// Checks that the watchdog stops a process group once its parent is gone.
    #[cfg(unix)]
    #[test]
    fn watchdog_stops_the_group_of_a_vanished_parent() {
        let mut parent = Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("sh starts");
        let parent_pid = parent.id();
        parent.wait().expect("sh exits");
        let mut group = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .expect("sleep starts");
        let mut watchdog = spawn_watchdog(parent_pid, group.id()).expect("watchdog starts");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut status = None;
        while Instant::now() < deadline && status.is_none() {
            status = group.try_wait().expect("status");
            thread::sleep(Duration::from_millis(50));
        }
        let _ = group.kill();
        let _ = group.wait();
        let _ = watchdog.kill();
        let _ = watchdog.wait();
        assert!(status.is_some(), "the watchdog left the group running");
    }

    /// Checks that a started process logs to its file and stops with its group.
    #[cfg(unix)]
    #[test]
    fn engine_process_logs_and_stops_its_group() {
        let dir =
            std::env::temp_dir().join(format!("joseph-system-engine-test-{}", std::process::id()));
        let project = dir.join("project");
        fs::create_dir_all(&project).expect("project dir");
        let script = project.join("serve.sh");
        fs::write(&script, "echo child ready\nsleep 300 &\nwait\n").expect("script");
        let launch_spec = EngineSpec {
            name: "probe".into(),
            project: "project".into(),
            app: String::new(),
            app_dir: None,
            port: 1,
            env: vec![("PROBE".into(), "1".into())],
            program: None,
            uv_with: Vec::new(),
        };
        // Run `sh serve.sh` through the venvs path: `<venvs>/project/.venv/bin/python`.
        let bin = dir.join("venvs/project/.venv/bin");
        fs::create_dir_all(&bin).expect("bin dir");
        let fake_python = bin.join("python");
        fs::write(
            &fake_python,
            format!("#!/bin/sh\nexec sh {}\n", script.display()),
        )
        .expect("fake python");
        let status = Command::new("chmod")
            .args(["+x", &fake_python.display().to_string()])
            .status()
            .expect("chmod runs");
        assert!(status.success());
        let mut process = EngineProcess::start(
            &launch_spec,
            &dir,
            Some(&dir.join("venvs")),
            &dir.join("logs"),
        )
        .expect("process starts");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline
            && !fs::read_to_string(process.log_path())
                .unwrap_or_default()
                .contains("child ready")
        {
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            fs::read_to_string(process.log_path()).expect("log").trim(),
            "child ready"
        );
        let pgid = process.child.id();
        process.stop();
        let alive = Command::new("kill")
            .args(["-0", "--", &format!("-{pgid}")])
            .stderr(Stdio::null())
            .status()
            .expect("kill runs");
        assert!(!alive.success(), "process group {pgid} survived stop()");
        let _ = fs::remove_dir_all(&dir);
    }
}
