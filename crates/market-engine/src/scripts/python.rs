// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pool of Python script worker processes.
//!
//! Built-in and plugin scripts are Python `joseph_script` classes. Each
//! worker is a long-lived process of the Market service's Python
//! environment running `python/joseph_worker_driver.py`, which imports the
//! trusted catalog classes and runs host-built bundles on them (the Python
//! service's catalog processes do the same). The protocol is one JSON object
//! per line on standard input and output; see the driver.
//!
//! A worker handles one request at a time and stops a run that exceeds the
//! time limit itself (`Expired`). A worker that does not answer within
//! a grace period after the limit, sends a reply that is too large or
//! malformed, or exits is killed; the next request starts a new one. Workers
//! share the service's process group, so stopping the group stops them, and
//! an idle worker exits when the service closes its input.

use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Semaphore,
};

/// Source of the worker driver, run with `python -c`.
const DRIVER: &str = include_str!("../../python/joseph_worker_driver.py");
/// Largest request line, as the Python worker's bundle limit.
const MAX_REQUEST_BYTES: usize = 8_000_000;
/// Time a worker gets past the run limit to report its own timeout before
/// it is killed.
const RUN_GRACE: Duration = Duration::from_secs(5);
/// Largest reply line, as the Python worker's result limit.
const MAX_REPLY_BYTES: usize = 16_000_000;
/// Catalog ids that must load, read by the worker's catalog too.
const REQUIRED_ENV: &str = "JOSEPH_SCRIPT_PLUGINS_REQUIRED";
/// Id prefix of Wasm catalog scripts, which the worker does not load.
const WASM_PREFIX: &str = "plugin:wasm:";

/// Settings of the worker pool.
#[derive(Clone, Debug)]
pub struct WorkerSettings {
    /// Command prefix that starts the Python interpreter, such as
    /// `["/path/.venv/bin/python"]` or `["uv", "run", "--project", "...",
    /// "python"]`.
    pub command: Vec<String>,
    /// Variables set on every worker process on top of the inherited
    /// environment; an empty vector changes nothing. They replace the
    /// `env(1)` prefix, which Windows does not have.
    pub env: Vec<(String, String)>,
    /// Concurrent worker processes.
    pub processes: usize,
    /// Longest run.
    pub timeout: Duration,
    /// Longest worker startup (imports and catalog).
    pub startup: Duration,
}

/// A worker failure, reported to callers as a script failure.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WorkerError {
    /// The worker could not start or build its catalog.
    #[error("the Python script worker is unavailable: {0}")]
    Unavailable(String),
    /// The run took longer than the limit.
    #[error("script run exceeded {0} seconds")]
    Timeout(u64),
    /// The request or reply exceeded its size limit.
    #[error("{0}")]
    TooLarge(&'static str),
    /// The script raised; the text is `Type: message`.
    #[error("{0}")]
    Script(String),
}

/// One running worker process.
struct Worker {
    /// Child process, killed on drop.
    _child: Child,
    /// Request stream.
    stdin: ChildStdin,
    /// Reply stream.
    stdout: BufReader<ChildStdout>,
}

impl Worker {
    /// Starts a worker with `settings` and waits for its `ready` line.
    async fn start(settings: &WorkerSettings) -> Result<Self, WorkerError> {
        let (program, args) = settings
            .command
            .split_first()
            .ok_or_else(|| WorkerError::Unavailable("no Python command configured".into()))?;
        let mut command = Command::new(program);
        // The worker builds only the Python catalog; required Wasm ids are
        // checked by the host after it loads the Wasm modules.
        if let Ok(required) = std::env::var(REQUIRED_ENV) {
            let python: Vec<&str> = required
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty() && !id.starts_with(WASM_PREFIX))
                .collect();
            command.env(REQUIRED_ENV, python.join(","));
        }
        for (key, value) in &settings.env {
            command.env(key, value);
        }
        let mut child = command
            .args(args)
            .args(["-P", "-u", "-c", DRIVER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| WorkerError::Unavailable(format!("cannot start {program}: {err}")))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut worker = Self {
            _child: child,
            stdin,
            stdout,
        };
        let line = tokio::time::timeout(settings.startup, worker.read_line())
            .await
            .map_err(|_| WorkerError::Unavailable("the worker did not start in time".into()))??;
        let message: Value = serde_json::from_str(&line)
            .map_err(|_| WorkerError::Unavailable("the worker sent no ready line".into()))?;
        match message["op"].as_str() {
            Some("ready") => Ok(worker),
            _ => Err(WorkerError::Unavailable(
                message["error"]
                    .as_str()
                    .unwrap_or("the worker failed to start")
                    .to_owned(),
            )),
        }
    }

    /// Reads one reply line, at most [`MAX_REPLY_BYTES`].
    async fn read_line(&mut self) -> Result<String, WorkerError> {
        let mut buffer = Vec::new();
        loop {
            let chunk = self
                .stdout
                .fill_buf()
                .await
                .map_err(|err| WorkerError::Unavailable(err.to_string()))?;
            if chunk.is_empty() {
                return Err(WorkerError::Unavailable("the worker exited".into()));
            }
            let (used, done) = match chunk.iter().position(|byte| *byte == b'\n') {
                Some(end) => (end + 1, true),
                None => (chunk.len(), false),
            };
            buffer.extend_from_slice(&chunk[..used]);
            self.stdout.consume(used);
            if buffer.len() > MAX_REPLY_BYTES {
                return Err(WorkerError::TooLarge("script output is too large"));
            }
            if done {
                return String::from_utf8(buffer)
                    .map_err(|_| WorkerError::Unavailable("the worker sent invalid text".into()));
            }
        }
    }

    /// Sends `request` and returns the reply's result.
    async fn call(&mut self, request: &[u8]) -> Result<Value, WorkerError> {
        self.stdin
            .write_all(request)
            .await
            .map_err(|err| WorkerError::Unavailable(err.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|err| WorkerError::Unavailable(err.to_string()))?;
        let line = self.read_line().await?;
        let mut reply: Value = serde_json::from_str(&line)
            .map_err(|_| WorkerError::Unavailable("the worker sent malformed JSON".into()))?;
        if reply["ok"] == true {
            Ok(reply["result"].take())
        } else {
            Err(WorkerError::Script(
                reply["error"]
                    .as_str()
                    .unwrap_or("script failed")
                    .to_owned(),
            ))
        }
    }
}

/// Shared state of the pool, owned by the request tasks.
struct Shared {
    /// Settings.
    settings: WorkerSettings,
    /// Idle workers.
    idle: Mutex<Vec<Worker>>,
    /// One permit per process.
    permits: Arc<Semaphore>,
}

impl Shared {
    /// Returns `worker` to the idle list.
    fn release(&self, worker: Worker) {
        self.idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(worker);
    }

    /// Runs one request line `text` on an idle or new worker. The worker is
    /// returned to the idle list unless it failed or ran out of time.
    async fn run(&self, text: Vec<u8>) -> Result<Value, WorkerError> {
        let idle = self
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let mut worker = match idle {
            Some(worker) => worker,
            None => Worker::start(&self.settings).await?,
        };
        let outcome =
            tokio::time::timeout(self.settings.timeout + RUN_GRACE, worker.call(&text)).await;
        match outcome {
            Ok(Ok(result)) => {
                self.release(worker);
                Ok(result)
            }
            // The script raised; the worker itself is fine.
            Ok(Err(WorkerError::Script(message))) => {
                self.release(worker);
                Err(WorkerError::Script(message))
            }
            // Dropping the worker kills it.
            Ok(Err(err)) => Err(err),
            Err(_) => Err(WorkerError::Timeout(self.settings.timeout.as_secs())),
        }
    }
}

/// Bounded pool of Python worker processes.
///
/// Each request runs in its own task that owns the worker, so a caller that
/// goes away (a client disconnect, an aborted scan) never kills a worker in
/// the middle of a run: the run finishes and the worker returns to the pool.
pub struct WorkerPool {
    /// State shared with the request tasks.
    shared: Arc<Shared>,
    /// Request ids.
    next_id: AtomicU64,
}

impl WorkerPool {
    /// Creates a pool with `settings`; workers start on first use.
    pub fn new(settings: WorkerSettings) -> Self {
        let processes = settings.processes.clamp(1, 32);
        Self {
            shared: Arc::new(Shared {
                settings,
                idle: Mutex::new(Vec::new()),
                permits: Arc::new(Semaphore::new(processes)),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    /// Sends `op` with `fields` to a worker and returns its result.
    pub async fn request(&self, op: &str, fields: Value) -> Result<Value, WorkerError> {
        let mut message = json!({"id": self.next_id.fetch_add(1, Ordering::Relaxed), "op": op});
        if let (Some(target), Value::Object(extra)) = (message.as_object_mut(), fields) {
            target.extend(extra);
        }
        let mut text = serde_json::to_vec(&message)
            .map_err(|_| WorkerError::Script("ValueError: inputs are not JSON".into()))?;
        if text.len() > MAX_REQUEST_BYTES {
            return Err(WorkerError::TooLarge("script input is too large"));
        }
        text.push(b'\n');
        let shared = self.shared.clone();
        let task = tokio::spawn(async move {
            let _permit = shared
                .permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| WorkerError::Unavailable("the pool is closed".into()))?;
            shared.run(text).await
        });
        task.await
            .map_err(|_| WorkerError::Unavailable("the worker task failed".into()))?
    }
}
