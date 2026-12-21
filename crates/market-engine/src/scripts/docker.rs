// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Isolated execution of tenant Python source in single-use Docker
//! containers: a port of the Python service's `scripts/runner.py`.
//!
//! The runner image (`joseph-market-engine/script-runner/Dockerfile`) runs
//! the Python service's `worker.py`, which reads one length-prefixed JSON
//! bundle on standard input, evaluates it and prints one JSON reply. The
//! image ships the `joseph_script` SDK beside it with the two Rust
//! extensions the scripts run on: `joseph_backtest`, the broker emulator,
//! and `joseph_indicators`, the built-ins `joseph_script.ta` calls. Each
//! container is created ahead of use with no network, a read-only root, an
//! unprivileged user, no capabilities, 256 MB of memory, one CPU, 32
//! processes and a private 16 MB `/tmp`, and is removed after one request,
//! so no process or file survives between requests or tenants. Replacements
//! are created in the background.
//!
//! The service talks to the Docker Engine API over its Unix socket
//! (`DOCKER_HOST=unix://...`, default `/var/run/docker.sock`) with plain
//! HTTP/1.1, so it needs neither the Docker CLI nor an HTTP client crate.
//!
//! The daemon transport is a Unix socket; on other platforms the runner
//! keeps this module's public behavior and reports the daemon as
//! unavailable for every enabled run.

use crate::api::error::V1Error;
use serde_json::Value;
#[cfg(unix)]
use serde_json::json;
#[cfg(unix)]
use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(unix)]
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::Semaphore,
    task::JoinHandle,
};

/// Deadline of Docker control calls (image lookup, create, start, logs).
#[cfg(unix)]
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest bundle, as the Python runner's.
const MAX_INPUT: usize = 8_000_000;
/// Largest reply, as the Python runner's.
const MAX_OUTPUT: usize = 16_000_000;
/// Largest Docker API response read, with room for log framing.
#[cfg(unix)]
const MAX_RESPONSE: usize = 2 * MAX_OUTPUT;
/// Message of a disabled runtime (Python `DockerRunner.run`).
pub const DISABLED: &str = "enable JOSEPH_SCRIPT_RUNTIME=docker and rebuild the runner image";

/// Settings of the isolated runtime, read from the Python service's
/// variables.
#[derive(Clone, Debug, PartialEq)]
pub struct DockerSettings {
    /// Whether tenant source may run (`JOSEPH_SCRIPT_RUNTIME=docker`).
    pub enabled: bool,
    /// Runner image (`JOSEPH_SCRIPT_RUNNER_IMAGE`).
    pub image: String,
    /// Wall-clock limit of one job, 1 to 30 seconds
    /// (`JOSEPH_SCRIPT_TIMEOUT_S`).
    pub timeout: Duration,
    /// Parallel containers, 1 to 16 (`JOSEPH_SCRIPT_WORKERS`).
    pub workers: usize,
    /// Docker daemon socket (`DOCKER_HOST`).
    pub socket: PathBuf,
}

impl Default for DockerSettings {
    /// Returns the Python defaults with the runtime disabled.
    fn default() -> Self {
        Self {
            enabled: false,
            image: "joseph-python-runner:1".into(),
            timeout: Duration::from_secs(10),
            workers: 2,
            socket: PathBuf::from("/var/run/docker.sock"),
        }
    }
}

impl DockerSettings {
    /// Reads the settings with `lookup` (an environment reader).
    ///
    /// # Errors
    ///
    /// Returns why a value is invalid: an unknown runtime, a worker count
    /// outside 1 to 16, a timeout that is not a number or a `DOCKER_HOST`
    /// that is not a Unix socket.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let value = |name: &str| lookup(name).filter(|text| !text.trim().is_empty());
        let defaults = Self::default();
        let enabled = match value("JOSEPH_SCRIPT_RUNTIME").as_deref().map(str::trim) {
            None | Some("disabled") => false,
            Some("docker") => true,
            Some(_) => return Err("JOSEPH_SCRIPT_RUNTIME must be docker or disabled".into()),
        };
        let timeout: f64 = match value("JOSEPH_SCRIPT_TIMEOUT_S") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SCRIPT_TIMEOUT_S must be a number of seconds")?,
            None => 10.0,
        };
        if !timeout.is_finite() {
            return Err("JOSEPH_SCRIPT_TIMEOUT_S must be a number of seconds".into());
        }
        let workers: usize = match value("JOSEPH_SCRIPT_WORKERS") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SCRIPT_WORKERS must be between 1 and 16")?,
            None => defaults.workers,
        };
        if !(1..=16).contains(&workers) {
            return Err("JOSEPH_SCRIPT_WORKERS must be between 1 and 16".into());
        }
        let socket = match value("DOCKER_HOST") {
            Some(host) => PathBuf::from(
                host.trim()
                    .strip_prefix("unix://")
                    .ok_or("DOCKER_HOST must name a unix:// socket")?,
            ),
            None => defaults.socket,
        };
        Ok(Self {
            enabled,
            image: value("JOSEPH_SCRIPT_RUNNER_IMAGE").unwrap_or(defaults.image),
            timeout: Duration::from_secs_f64(timeout.clamp(1.0, 30.0)),
            workers,
            socket,
        })
    }
}

/// A failure talking to the Docker daemon.
#[derive(Debug)]
enum DockerError {
    /// The socket is missing or refused the connection.
    Unavailable,
    /// The runner image is not present.
    #[cfg(unix)]
    ImageMissing,
    /// A call took longer than its deadline.
    #[cfg(unix)]
    Timeout,
    /// The daemon answered something unexpected.
    #[cfg(unix)]
    Protocol(String),
}

impl DockerError {
    /// Maps the failure to the Python runner's API error.
    fn into_v1(self) -> V1Error {
        match self {
            Self::Unavailable => V1Error::unsupported(
                "Python runner is unavailable; check Docker setup and permissions",
            ),
            #[cfg(unix)]
            Self::ImageMissing => V1Error::unsupported(
                "rebuild the trusted Python runner image; see README script setup",
            ),
            #[cfg(unix)]
            Self::Timeout => V1Error::validation("script exceeded its wall-clock limit"),
            #[cfg(unix)]
            Self::Protocol(detail) => {
                eprintln!("Docker control call failed: {detail}");
                V1Error::unsupported("Docker control connection failed")
            }
        }
    }
}

/// A Docker API response.
#[cfg(unix)]
struct Response {
    /// HTTP status.
    status: u16,
    /// Decoded body.
    body: Vec<u8>,
}

#[cfg(unix)]
impl Response {
    /// Returns the body as JSON, or a protocol error.
    fn json(&self) -> Result<Value, DockerError> {
        serde_json::from_slice(&self.body)
            .map_err(|_| DockerError::Protocol("malformed JSON from Docker".into()))
    }
}

/// Returns the index just past the `\r\n\r\n` ending the head of `data`.
#[cfg(unix)]
fn head_end(data: &[u8]) -> Option<usize> {
    data.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

/// Decodes a chunked transfer-encoded `body`.
#[cfg(unix)]
fn dechunk(mut body: &[u8]) -> Result<Vec<u8>, DockerError> {
    let malformed = || DockerError::Protocol("malformed chunked body".into());
    let mut out = Vec::new();
    loop {
        let line = body
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(malformed)?;
        let size_text = std::str::from_utf8(&body[..line]).map_err(|_| malformed())?;
        let size_text = size_text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| malformed())?;
        body = &body[line + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size + 2 {
            return Err(malformed());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

/// Parses a complete HTTP/1.1 `response`.
#[cfg(unix)]
fn parse_response(response: &[u8]) -> Result<Response, DockerError> {
    let end = head_end(response)
        .ok_or_else(|| DockerError::Protocol("incomplete response head".into()))?;
    let head = String::from_utf8_lossy(&response[..end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| DockerError::Protocol("malformed status line".into()))?;
    let chunked = lines.any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = &response[end..];
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    Ok(Response { status, body })
}

/// Returns the length of the complete response at the start of `data`, or
/// None while more is needed: by `Content-Length`, by the chunked framing,
/// or at the head for statuses without a body.
#[cfg(unix)]
fn response_length(data: &[u8]) -> Option<usize> {
    let end = head_end(data)?;
    let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())?;
    if (100..200).contains(&status) || status == 204 || status == 304 {
        return Some(end);
    }
    if let Some(length) = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
    {
        return (data.len() >= end + length).then_some(end + length);
    }
    if !head.contains("transfer-encoding: chunked") {
        return None;
    }
    let mut at = end;
    loop {
        let line = data[at..].windows(2).position(|window| window == b"\r\n")?;
        let size_text = std::str::from_utf8(&data[at..at + line]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        at += line + 2;
        if size == 0 {
            return (data.len() >= at + 2).then_some(at + 2);
        }
        at += size + 2;
        if data.len() < at {
            return None;
        }
    }
}

/// Joins the stdout payloads of a multiplexed log `stream` (8-byte frame
/// headers: stream type, three zero bytes, big-endian length).
#[cfg(unix)]
fn demux(stream: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = stream;
    while rest.len() >= 8 {
        let size = u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
        let end = (8 + size).min(rest.len());
        if rest[0] == 1 {
            out.extend_from_slice(&rest[8..end]);
        }
        rest = &rest[end..];
    }
    out
}

/// A Docker API client over the daemon's Unix socket.
#[cfg(unix)]
#[derive(Clone)]
struct Docker {
    /// Daemon socket.
    socket: PathBuf,
}

#[cfg(unix)]
impl Docker {
    /// Opens a connection to the daemon.
    async fn connect(&self) -> Result<UnixStream, DockerError> {
        UnixStream::connect(&self.socket)
            .await
            .map_err(|_| DockerError::Unavailable)
    }

    /// Returns the request head of `method` `path` with `extra` headers and
    /// a body of `length` bytes.
    fn head(method: &str, path: &str, extra: &str, length: usize) -> String {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: docker\r\nUser-Agent: joseph-market-engine\r\n\
             Content-Type: application/json\r\nContent-Length: {length}\r\n{extra}\r\n"
        )
    }

    /// Sends `method` `path` with an optional JSON `body` and reads the
    /// whole response, within `deadline`.
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        deadline: Duration,
    ) -> Result<Response, DockerError> {
        let payload = body.map(Value::to_string).unwrap_or_default();
        let exchange = async {
            let mut stream = self.connect().await?;
            // The daemon may hold a closing connection open after answering,
            // so the response ends where its framing says, not at EOF.
            let head = Self::head(method, path, "", payload.len());
            stream
                .write_all(head.as_bytes())
                .await
                .map_err(|_| DockerError::Unavailable)?;
            stream
                .write_all(payload.as_bytes())
                .await
                .map_err(|_| DockerError::Unavailable)?;
            let mut response = Vec::new();
            let mut chunk = [0_u8; 64 * 1024];
            loop {
                let read = stream
                    .read(&mut chunk)
                    .await
                    .map_err(|err| DockerError::Protocol(err.to_string()))?;
                if read == 0 {
                    break;
                }
                response.extend_from_slice(&chunk[..read]);
                if response.len() > MAX_RESPONSE {
                    return Err(DockerError::Protocol("response too large".into()));
                }
                if let Some(length) = response_length(&response) {
                    response.truncate(length);
                    break;
                }
            }
            parse_response(&response)
        };
        tokio::time::timeout(deadline, exchange)
            .await
            .map_err(|_| DockerError::Timeout)?
    }

    /// Checks that `image` is present.
    async fn image(&self, image: &str) -> Result<(), DockerError> {
        let response = self
            .call(
                "GET",
                &format!("/images/{image}/json"),
                None,
                CONTROL_TIMEOUT,
            )
            .await?;
        match response.status {
            200 => Ok(()),
            404 => Err(DockerError::ImageMissing),
            status => Err(DockerError::Protocol(format!("image lookup HTTP {status}"))),
        }
    }

    /// Creates and starts a restricted single-use container of `image`
    /// waiting for its stdin frame; returns its id.
    async fn create(&self, image: &str) -> Result<String, DockerError> {
        self.image(image).await?;
        let spec = json!({
            "Image": image,
            "Cmd": ["--stdin"],
            "OpenStdin": true,
            "User": "65534:65534",
            "Labels": {"joseph.script-worker": "single-use"},
            "HostConfig": {
                "NetworkMode": "none",
                "ReadonlyRootfs": true,
                "CapDrop": ["ALL"],
                "SecurityOpt": ["no-new-privileges:true"],
                "Memory": 268_435_456_u64,
                "MemorySwap": 268_435_456_u64,
                "NanoCpus": 1_000_000_000_u64,
                "PidsLimit": 32,
                "Tmpfs": {"/tmp": "rw,noexec,nosuid,size=16m"},
                "LogConfig": {"Type": "json-file", "Config": {"max-size": "16m", "max-file": "1"}},
            },
        });
        let created = self
            .call("POST", "/containers/create", Some(&spec), CONTROL_TIMEOUT)
            .await?;
        match created.status {
            201 => {}
            404 => return Err(DockerError::ImageMissing),
            status => return Err(DockerError::Protocol(format!("create HTTP {status}"))),
        }
        let id = created.json()?["Id"]
            .as_str()
            .ok_or_else(|| DockerError::Protocol("create returned no id".into()))?
            .to_owned();
        let started = self
            .call(
                "POST",
                &format!("/containers/{id}/start"),
                None,
                CONTROL_TIMEOUT,
            )
            .await;
        if !matches!(&started, Ok(response) if matches!(response.status, 204 | 304)) {
            self.remove(&id).await;
            return Err(started
                .err()
                .unwrap_or(DockerError::Protocol("start failed".into())));
        }
        Ok(id)
    }

    /// Returns whether container `id` is still running.
    async fn running(&self, id: &str) -> Result<bool, DockerError> {
        let response = self
            .call(
                "GET",
                &format!("/containers/{id}/json"),
                None,
                CONTROL_TIMEOUT,
            )
            .await?;
        Ok(response.status == 200 && response.json()?["State"]["Running"] == true)
    }

    /// Writes `frame` to the stdin of container `id` over a hijacked attach
    /// connection, then closes it.
    async fn send(&self, id: &str, frame: &[u8], deadline: Duration) -> Result<(), DockerError> {
        let exchange = async {
            let mut stream = self.connect().await?;
            let head = Self::head(
                "POST",
                &format!("/containers/{id}/attach?stdin=1&stream=1"),
                "Connection: Upgrade\r\nUpgrade: tcp\r\n",
                0,
            );
            stream
                .write_all(head.as_bytes())
                .await
                .map_err(|_| DockerError::Unavailable)?;
            let mut response = Vec::new();
            let mut byte = [0_u8; 1];
            while head_end(&response).is_none() {
                let read = stream
                    .read(&mut byte)
                    .await
                    .map_err(|err| DockerError::Protocol(err.to_string()))?;
                if read == 0 || response.len() > 8_192 {
                    return Err(DockerError::Protocol("attach was refused".into()));
                }
                response.push(byte[0]);
            }
            let status = parse_response(&response)?.status;
            if !matches!(status, 101 | 200) {
                return Err(DockerError::Protocol(format!("attach HTTP {status}")));
            }
            stream
                .write_all(frame)
                .await
                .map_err(|err| DockerError::Protocol(err.to_string()))?;
            let _ = stream.shutdown().await;
            Ok(())
        };
        tokio::time::timeout(deadline, exchange)
            .await
            .map_err(|_| DockerError::Timeout)?
    }

    /// Waits up to `deadline` for container `id` to exit; returns its status.
    async fn wait(&self, id: &str, deadline: Duration) -> Result<i64, DockerError> {
        let response = self
            .call("POST", &format!("/containers/{id}/wait"), None, deadline)
            .await?;
        Ok(response.json()?["StatusCode"].as_i64().unwrap_or(-1))
    }

    /// Returns the standard output container `id` wrote.
    async fn stdout(&self, id: &str) -> Result<Vec<u8>, DockerError> {
        let response = self
            .call(
                "GET",
                &format!("/containers/{id}/logs?stdout=1&stderr=0"),
                None,
                CONTROL_TIMEOUT,
            )
            .await?;
        if response.status != 200 {
            return Err(DockerError::Protocol(format!(
                "logs HTTP {}",
                response.status
            )));
        }
        Ok(demux(&response.body))
    }

    /// Removes container `id` and everything in it, ignoring failures.
    async fn remove(&self, id: &str) {
        let _ = self
            .call(
                "DELETE",
                &format!("/containers/{id}?force=1"),
                None,
                CONTROL_TIMEOUT,
            )
            .await;
    }
}

/// Checks a worker's bounded JSON reply `output` and the container's exit
/// `status` (Python `runner.read_reply`) and returns the worker's result.
///
/// The reply is untrusted. A failed tenant run's reply (one carrying a
/// `diagnostics` list) becomes a script error with only the valid
/// diagnostics and a valid console; other failures keep the plain
/// validation error. A non-text `error` reads as "script execution failed".
///
/// # Errors
///
/// `VALIDATION_FAILED` for a failed run or an empty, oversized or
/// malformed reply.
pub fn read_reply(output: &[u8], status: i64) -> Result<Value, V1Error> {
    if output.is_empty() || output.len() > MAX_OUTPUT {
        return Err(V1Error::validation(
            "script stopped or exceeded its output/memory limit",
        ));
    }
    let reply: Value = serde_json::from_slice(output)
        .map_err(|_| V1Error::validation("script produced malformed output"))?;
    if !reply.is_object() {
        return Err(V1Error::validation("invalid script output"));
    }
    if reply["ok"] != true || status != 0 {
        let message: String = match &reply["error"] {
            Value::String(text) => text.chars().take(400).collect(),
            _ => "script execution failed".to_owned(),
        };
        if reply["diagnostics"].is_array() {
            return Err(V1Error::script(
                message,
                super::models::diagnostics_of(&reply["diagnostics"]),
                super::models::console_of(&reply["console"]),
            ));
        }
        return Err(V1Error::validation(message));
    }
    match reply.get("result") {
        Some(result @ Value::Object(_)) => Ok(result.clone()),
        _ => Err(V1Error::validation("script returned an invalid result")),
    }
}

/// A container being created for the next lease.
#[cfg(unix)]
type Prewarm = JoinHandle<Result<String, DockerError>>;

/// Runs parallel isolated jobs in prestarted single-use containers
/// (Python `DockerRunner`).
#[cfg(unix)]
pub struct DockerRunner {
    /// Settings.
    settings: DockerSettings,
    /// Daemon client.
    docker: Docker,
    /// One permit per parallel container.
    slots: Semaphore,
    /// Containers created for the next leases.
    idle: Mutex<VecDeque<Prewarm>>,
    /// Whether prewarming started.
    started: AtomicBool,
    /// Whether the runner was closed.
    closed: AtomicBool,
}

#[cfg(unix)]
impl DockerRunner {
    /// Creates a runner with `settings`; nothing contacts Docker until
    /// [`DockerRunner::start`] or the first run.
    pub fn new(settings: DockerSettings) -> Arc<Self> {
        Arc::new(Self {
            docker: Docker {
                socket: settings.socket.clone(),
            },
            slots: Semaphore::new(settings.workers.clamp(1, 16)),
            settings,
            idle: Mutex::new(VecDeque::new()),
            started: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        })
    }

    /// Returns whether tenant source may run.
    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Starts creating one container per worker, once.
    pub fn start(&self) {
        if !self.settings.enabled
            || self.closed.load(Ordering::SeqCst)
            || self.started.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..self.settings.workers {
            idle.push_back(self.prewarm());
        }
    }

    /// Starts creating one container.
    fn prewarm(&self) -> Prewarm {
        let docker = self.docker.clone();
        let image = self.settings.image.clone();
        tokio::spawn(async move { docker.create(&image).await })
    }

    /// Runs `bundle` in an exclusive container and returns the worker's
    /// result (Python `DockerRunner.run`). The container is removed
    /// afterwards, also when the caller goes away.
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED` when the runtime is disabled or Docker or the image is
    /// missing; `VALIDATION_FAILED` for oversized input, a script error, a
    /// timeout or malformed output.
    pub async fn run(self: &Arc<Self>, bundle: &Value) -> Result<Value, V1Error> {
        if !self.settings.enabled || self.closed.load(Ordering::SeqCst) {
            return Err(V1Error::unsupported(DISABLED));
        }
        let serialized = serde_json::to_vec(bundle)
            .map_err(|_| V1Error::validation("script input is not finite JSON"))?;
        if serialized.len() > MAX_INPUT {
            return Err(V1Error::validation("script input exceeds eight MB"));
        }
        let mut frame = (serialized.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(&serialized);
        let runner = self.clone();
        tokio::spawn(async move {
            let _slot = runner
                .slots
                .acquire()
                .await
                .map_err(|_| V1Error::unsupported(DISABLED))?;
            runner.start();
            let lease = runner
                .idle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let lease = lease.unwrap_or_else(|| runner.prewarm());
            if !runner.closed.load(Ordering::SeqCst) {
                let next = runner.prewarm();
                runner
                    .idle
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(next);
            }
            let id = match tokio::time::timeout(CONTROL_TIMEOUT, lease).await {
                Ok(Ok(Ok(id))) => id,
                Ok(Ok(Err(err))) => return Err(err.into_v1()),
                Ok(Err(_)) => return Err(DockerError::Unavailable.into_v1()),
                Err(_) => return Err(DockerError::Timeout.into_v1()),
            };
            let outcome = runner.lease(&id, &frame).await;
            runner.docker.remove(&id).await;
            outcome
        })
        .await
        .map_err(|_| V1Error::validation("script execution failed"))?
    }

    /// Runs `frame` in container `id`, replacing it first when it already
    /// exited (Python `_ready` and `_exchange`).
    async fn lease(&self, id: &str, frame: &[u8]) -> Result<Value, V1Error> {
        if self.docker.running(id).await.unwrap_or(false) {
            return self.exchange(id, frame).await;
        }
        let fresh = self
            .docker
            .create(&self.settings.image)
            .await
            .map_err(DockerError::into_v1)?;
        let outcome = self.exchange(&fresh, frame).await;
        self.docker.remove(&fresh).await;
        outcome
    }

    /// Sends `frame` to container `id` and validates its bounded reply.
    async fn exchange(&self, id: &str, frame: &[u8]) -> Result<Value, V1Error> {
        let timeout = self.settings.timeout;
        self.docker
            .send(id, frame, timeout)
            .await
            .map_err(|err| match err {
                DockerError::Timeout => V1Error::validation("script exceeded its wall-clock limit"),
                other => other.into_v1(),
            })?;
        let status = self
            .docker
            .wait(id, timeout)
            .await
            .map_err(|err| match err {
                DockerError::Timeout | DockerError::Protocol(_) => V1Error::validation(
                    "script exceeded its wall-clock limit or Docker interrupted the wait",
                ),
                other => other.into_v1(),
            })?;
        let output = self.docker.stdout(id).await.map_err(DockerError::into_v1)?;
        read_reply(&output, status)
    }

    /// Stops leasing and removes every container created ahead of use.
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let pending: Vec<Prewarm> = self
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for handle in pending {
            if let Ok(Ok(id)) = handle.await {
                self.docker.remove(&id).await;
            }
        }
    }
}

/// Runs isolated jobs where the Docker daemon's Unix socket transport does
/// not exist: like the Python runner with an unreachable daemon, every
/// enabled run reports the runtime as unavailable.
#[cfg(not(unix))]
pub struct DockerRunner {
    /// Settings.
    settings: DockerSettings,
    /// Whether the runner was closed.
    closed: AtomicBool,
}

#[cfg(not(unix))]
impl DockerRunner {
    /// Creates a runner with `settings`; no container is ever created
    /// because this platform has no daemon socket transport.
    pub fn new(settings: DockerSettings) -> Arc<Self> {
        Arc::new(Self {
            settings,
            closed: AtomicBool::new(false),
        })
    }

    /// Returns whether tenant source may run.
    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Starts prewarming; a no-op without a daemon socket transport.
    pub fn start(&self) {}

    /// Runs `bundle`: applies the Unix runner's input checks and then
    /// reports the daemon as unreachable, as the Python runner does when
    /// its socket is missing.
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED` with [`DISABLED`] when the runtime is disabled or the
    /// runner is closed; `VALIDATION_FAILED` for non-finite JSON or input
    /// over the size limit; otherwise the unreachable-daemon `UNSUPPORTED`.
    // `unused_async`: the signature stays `async` so the callers in
    // `scripts` compile unchanged on every platform.
    #[allow(clippy::unused_async)]
    pub async fn run(self: &Arc<Self>, bundle: &Value) -> Result<Value, V1Error> {
        if !self.settings.enabled || self.closed.load(Ordering::SeqCst) {
            return Err(V1Error::unsupported(DISABLED));
        }
        let serialized = serde_json::to_vec(bundle)
            .map_err(|_| V1Error::validation("script input is not finite JSON"))?;
        if serialized.len() > MAX_INPUT {
            return Err(V1Error::validation("script input exceeds eight MB"));
        }
        Err(DockerError::Unavailable.into_v1())
    }

    /// Marks the runner closed; no container exists to remove here.
    // `unused_async`: the signature stays `async` for caller parity.
    #[allow(clippy::unused_async)]
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(unix))]
    use serde_json::json;
    #[cfg(unix)]
    use std::sync::atomic::AtomicUsize;
    #[cfg(unix)]
    use tokio::net::UnixListener;

    /// A fake Docker daemon speaking the calls the runner makes.
    #[cfg(unix)]
    #[derive(Default)]
    struct Fake {
        /// Whether the runner image exists.
        image: bool,
        /// Containers created so far.
        created: AtomicUsize,
        /// Bundles received on stdin, in order.
        frames: Mutex<Vec<Value>>,
        /// Containers removed.
        removed: Mutex<Vec<String>>,
    }

    /// Reads one request head and body from `stream`.
    #[cfg(unix)]
    async fn request(stream: &mut UnixStream) -> Option<(String, String, Vec<u8>)> {
        let mut data = Vec::new();
        let mut byte = [0_u8; 1];
        while head_end(&data).is_none() {
            if stream.read(&mut byte).await.ok()? == 0 {
                return None;
            }
            data.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&data).to_string();
        let mut words = head.split_whitespace();
        let method = words.next()?.to_owned();
        let path = words.next()?.to_owned();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        let mut body = vec![0_u8; length];
        stream.read_exact(&mut body).await.ok()?;
        Some((method, path, body))
    }

    /// Answers one connection of the fake daemon.
    #[cfg(unix)]
    async fn answer(fake: Arc<Fake>, mut stream: UnixStream) {
        let Some((method, path, _)) = request(&mut stream).await else {
            return;
        };
        let reply = |status: &str, body: &str| {
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes()
        };
        let id = path.split('/').nth(2).unwrap_or_default().to_owned();
        let response = match (method.as_str(), path.as_str()) {
            ("GET", path) if path.starts_with("/images/") => {
                if fake.image {
                    reply("200 OK", "{}")
                } else {
                    reply("404 Not Found", "{\"message\":\"No such image\"}")
                }
            }
            ("POST", "/containers/create") => {
                let number = fake.created.fetch_add(1, Ordering::SeqCst);
                reply("201 Created", &format!("{{\"Id\":\"c{number}\"}}"))
            }
            ("POST", path) if path.ends_with("/start") => reply("204 No Content", ""),
            ("GET", path) if path.ends_with("/json") => {
                reply("200 OK", "{\"State\":{\"Running\":true}}")
            }
            ("POST", path) if path.contains("/attach") => {
                let upgrade =
                    "HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n";
                let _ = stream.write_all(upgrade.as_bytes()).await;
                let mut size = [0_u8; 4];
                if stream.read_exact(&mut size).await.is_ok() {
                    let mut bundle = vec![0_u8; u32::from_be_bytes(size) as usize];
                    if stream.read_exact(&mut bundle).await.is_ok() {
                        let parsed = serde_json::from_slice(&bundle).unwrap_or(Value::Null);
                        fake.frames.lock().unwrap().push(parsed);
                    }
                }
                return;
            }
            ("POST", path) if path.ends_with("/wait") => reply("200 OK", "{\"StatusCode\":0}"),
            ("GET", path) if path.contains("/logs") => {
                let bundle = fake.frames.lock().unwrap().last().cloned();
                let output = match bundle {
                    Some(bundle) if bundle["fail"] == true => {
                        json!({"ok": false, "error": "ValueError: boom"})
                    }
                    Some(bundle) => json!({"ok": true, "result": {"echo": bundle}}),
                    None => json!({"ok": false}),
                }
                .to_string();
                let mut framed = vec![1, 0, 0, 0];
                framed.extend_from_slice(&(output.len() as u32).to_be_bytes());
                framed.extend_from_slice(output.as_bytes());
                let mut body = format!("{:x}\r\n", framed.len()).into_bytes();
                body.extend_from_slice(&framed);
                body.extend_from_slice(b"\r\n0\r\n\r\n");
                let mut response =
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                        .to_vec();
                response.extend_from_slice(&body);
                response
            }
            ("DELETE", _) => {
                fake.removed.lock().unwrap().push(id);
                reply("204 No Content", "")
            }
            _ => reply("404 Not Found", "{}"),
        };
        let _ = stream.write_all(&response).await;
        let _ = stream.shutdown().await;
    }

    /// Serves a fake daemon with or without the `image`; returns the runner
    /// settings pointing at it and its state.
    #[cfg(unix)]
    fn fake(image: bool) -> (DockerSettings, Arc<Fake>) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let socket = std::env::temp_dir().join(format!(
            "joseph-fake-docker-{}-{}.sock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Fake {
            image,
            ..Fake::default()
        });
        let served = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(served.clone(), stream));
            }
        });
        let settings = DockerSettings {
            enabled: true,
            timeout: Duration::from_secs(5),
            workers: 1,
            socket,
            ..DockerSettings::default()
        };
        (settings, state)
    }

    /// Runs bundles in single-use containers and removes each of them.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_each_bundle_in_a_fresh_container() {
        let (settings, state) = fake(true);
        let runner = DockerRunner::new(settings.clone());
        let first = runner
            .run(&json!({"kind": "indicator", "n": 1}))
            .await
            .unwrap();
        assert_eq!(first["echo"]["n"], 1);
        let failed = runner.run(&json!({"fail": true})).await.unwrap_err();
        assert_eq!(
            (failed.code(), failed.message()),
            ("VALIDATION_FAILED", "ValueError: boom")
        );
        runner.close().await;
        let removed = state.removed.lock().unwrap().clone();
        assert!(removed.len() >= 2, "{removed:?}");
        assert_eq!(removed.len(), state.created.load(Ordering::SeqCst));
        let _ = std::fs::remove_file(&settings.socket);
    }

    /// Reports a missing image, a disabled runtime and an absent daemon.
    #[cfg(unix)]
    #[tokio::test]
    async fn reports_missing_docker_like_python() {
        let (settings, _) = fake(false);
        let missing = DockerRunner::new(settings.clone()).run(&json!({})).await;
        assert!(
            missing
                .unwrap_err()
                .message()
                .contains("rebuild the trusted")
        );
        let _ = std::fs::remove_file(&settings.socket);
        let disabled = DockerRunner::new(DockerSettings::default())
            .run(&json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            (disabled.code(), disabled.message()),
            ("UNSUPPORTED", DISABLED)
        );
        let gone = DockerRunner::new(DockerSettings {
            enabled: true,
            socket: std::env::temp_dir().join("joseph-no-such-docker.sock"),
            ..DockerSettings::default()
        })
        .run(&json!({}))
        .await
        .unwrap_err();
        assert!(gone.message().contains("check Docker setup"));
    }

    /// Describes and runs tenant source — including a `joseph_script.ta`
    /// built-in — in the real runner image; needs Docker and
    /// `make script-runner`, so it runs only with `JOSEPH_SCRIPT_TESTS=1`,
    /// like the Python service's Docker tests.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runs_tenant_source_in_the_runner_image() {
        if std::env::var("JOSEPH_SCRIPT_TESTS").as_deref() != Ok("1") {
            eprintln!("skipping: set JOSEPH_SCRIPT_TESTS=1 after building the runner image");
            return;
        }
        let settings = DockerSettings::from_lookup(|name| match name {
            "JOSEPH_SCRIPT_RUNTIME" => Some("docker".into()),
            other => std::env::var(other).ok(),
        })
        .unwrap();
        let runner = DockerRunner::new(DockerSettings {
            workers: 1,
            ..settings
        });
        let source = "import joseph_script\n\n\nclass Plot(joseph_script.Indicator):\n    \
                      ID = 'plot'\n\n    def on_bar(self, ctx):\n        \
                      ctx.plot('Close', ctx.bar['close'])\n";
        let described = runner
            .run(&json!({"describe": {"modules": {}, "scripts": [
                {"script_id": "imported", "kind": "indicator", "source": source, "module": null}]}}))
            .await;
        let bars: Vec<Value> = (0..3)
            .map(|index| {
                json!({"time_ms": index * 60_000, "end_ms": (index + 1) * 60_000,
                    "is_final": true, "open": 1.0, "high": 2.0, "low": 0.5,
                    "close": 1.5, "volume": 10.0})
            })
            .collect();
        let result = runner
            .run(
                &json!({"script_id": "plot", "kind": "indicator", "source": source,
                "source_hash": "sha256:test", "libraries": {}, "modules": {}, "module": null,
                "bars": bars, "inputs": {}, "instrument_id": "mock:perp:BTCUSD",
                "timeframe": "1m", "extra_series": {}, "initial_equity": 10_000.0,
                "commission_bps": 0.0, "slippage_bps": 0.0, "overlay": true}),
            )
            .await;
        let failed = runner
            .run(
                &json!({"script_id": "x", "kind": "indicator", "source": "raise ValueError('boom')",
                "source_hash": "sha256:x", "libraries": {}, "bars": [], "inputs": {}}),
            )
            .await;
        let printing = "import joseph_script\n\n\nclass Printing(joseph_script.Indicator):\n    \
                        def on_bar(self, ctx):\n        print('close', ctx.bar['close'])\n";
        let printed = runner
            .run(
                &json!({"script_id": "printing", "kind": "indicator", "source": printing,
                "source_hash": "sha256:printing", "libraries": {}, "bars": bars, "inputs": {},
                "_console": true}),
            )
            .await;
        // The image ships the Rust built-ins: joseph_script.ta evaluates
        // one on them (sma length 2 over the three flat bars: the warm-up
        // bar has no value, then the means 1.5 and 1.5).
        let builtin = "import joseph_script\nfrom joseph_script import ta\n\n\
                       class BuiltIn(joseph_script.Indicator):\n    ID = 'builtin'\n\n    \
                       def on_bar(self, ctx):\n        values = ta.step(ctx, \"sma\", length=2).values\n        \
                       ctx.plot(\"MA\", values[\"ma\"])\n";
        let evaluated = runner
            .run(
                &json!({"script_id": "builtin", "kind": "indicator", "source": builtin,
                "source_hash": "sha256:builtin", "libraries": {}, "modules": {}, "module": null,
                "bars": bars, "inputs": {}, "instrument_id": "mock:perp:BTCUSD",
                "timeframe": "1m", "extra_series": {}, "initial_equity": 10_000.0,
                "commission_bps": 0.0, "slippage_bps": 0.0, "overlay": true}),
            )
            .await;
        // Remove the prewarmed containers before any assertion can fail.
        runner.close().await;
        assert_eq!(
            described.unwrap()["scripts"][0]["declarations"]["id"],
            "plot"
        );
        assert_eq!(
            result.unwrap()["plots"][0]["points"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
        let failed = failed.unwrap_err();
        assert!(failed.message().contains("boom"), "{}", failed.message());
        let script = failed.script_failure().expect("a located script error");
        assert_eq!(
            (
                &script.diagnostics[0]["line"],
                &script.diagnostics[0]["code"]
            ),
            (&json!(1), &json!("ValueError"))
        );
        assert_eq!(script.console, json!({"lines": [], "truncated": false}));
        let printed = printed.unwrap();
        assert_eq!(
            printed["console"],
            json!({"lines": ["close 1.5", "close 1.5", "close 1.5"], "truncated": false})
        );
        let evaluated = evaluated.unwrap();
        let points = evaluated["plots"][0]["points"]
            .as_array()
            .expect("plot points");
        assert_eq!(points.len(), 3);
        assert!(points[0]["value"].is_null(), "the warm-up bar has no value");
        assert_eq!(points[1]["value"], json!(1.5));
        assert_eq!(points[2]["value"], json!(1.5));
    }

    /// The non-Unix stub reports the disabled runtime and the unreachable
    /// daemon exactly like the Python runner does.
    #[cfg(not(unix))]
    #[tokio::test]
    async fn stub_reports_like_python_when_disabled() {
        let disabled = DockerRunner::new(DockerSettings::default())
            .run(&json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            (disabled.code(), disabled.message()),
            ("UNSUPPORTED", DISABLED)
        );
        let enabled = DockerRunner::new(DockerSettings {
            enabled: true,
            ..DockerSettings::default()
        })
        .run(&json!({}))
        .await
        .unwrap_err();
        assert!(enabled.message().contains("check Docker setup"));
    }

    /// Reads the Python service's variables.
    #[test]
    fn reads_the_python_settings() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        let read = DockerSettings::from_lookup(env(&[
            ("JOSEPH_SCRIPT_RUNTIME", "docker"),
            ("JOSEPH_SCRIPT_TIMEOUT_S", "90"),
            ("JOSEPH_SCRIPT_WORKERS", "3"),
            ("DOCKER_HOST", "unix:///run/docker.sock"),
        ]))
        .unwrap();
        assert!(read.enabled);
        assert_eq!(read.timeout, Duration::from_secs(30));
        assert_eq!(read.workers, 3);
        assert_eq!(read.socket, PathBuf::from("/run/docker.sock"));
        assert!(DockerSettings::from_lookup(env(&[("JOSEPH_SCRIPT_WORKERS", "17")])).is_err());
        assert!(!DockerSettings::from_lookup(env(&[])).unwrap().enabled);
    }

    /// Decodes chunked bodies and multiplexed logs.
    #[cfg(unix)]
    #[test]
    fn decodes_docker_framing() {
        assert_eq!(
            dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").unwrap(),
            b"abcde"
        );
        let mut stream = vec![2, 0, 0, 0, 0, 0, 0, 1, b'x'];
        stream.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 2, b'o', b'k']);
        assert_eq!(demux(&stream), b"ok");
        let chunked: &[u8] =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        assert_eq!(response_length(&chunked[..chunked.len() - 2]), None);
        assert_eq!(response_length(chunked), Some(chunked.len()));
        let sized: &[u8] = b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(response_length(sized), Some(sized.len()));
        assert_eq!(response_length(&sized[..sized.len() - 1]), None);
        assert_eq!(
            response_length(b"HTTP/1.1 204 No Content\r\n\r\n"),
            Some(27)
        );
    }
}
