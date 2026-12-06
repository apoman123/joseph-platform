// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The Shioaji sidecar: a child process that hosts the Python-only SDK and
//! speaks a versioned JSON-lines protocol over stdio (protocol 1; see
//! `joseph_execution/adapters/brokers/shioaji_sidecar.py` and the crate
//! README).
//!
//! [`Bridge`] starts the process through a [`Launcher`], checks its hello,
//! sends requests and matches answers by id, queues SDK callback events in
//! arrival order and forwards the sidecar's standard error to the log
//! (masked). A dead or wedged sidecar is reported as an error of type
//! `SidecarExited` or `SidecarTimeout`; the adapter then starts a new one
//! and logs in again.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::base::lock;
use crate::log::log;

/// Protocol version this adapter speaks.
pub const PROTOCOL: i64 = 1;

/// The pipes of a started sidecar.
pub struct Pipes {
    /// Request stream (the sidecar's standard input).
    pub input: Box<dyn Write + Send>,
    /// Answer and event stream (the sidecar's protocol output).
    pub output: Box<dyn Read + Send>,
    /// Diagnostic stream (the sidecar's standard error), if any.
    pub diagnostics: Option<Box<dyn Read + Send>>,
    /// The child process, when the sidecar is one.
    pub child: Option<Child>,
}

impl std::fmt::Debug for Pipes {
    /// Writes whether a child process is attached.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipes")
            .field("child", &self.child.as_ref().map(Child::id))
            .finish_non_exhaustive()
    }
}

/// Starts sidecars (a process in production, an in-process fake in tests).
pub trait Launcher: Send + Sync {
    /// Starts a sidecar.
    ///
    /// # Errors
    ///
    /// When it cannot be started.
    fn launch(&self) -> std::io::Result<Pipes>;
}

/// Runs the sidecar as `program args...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessLauncher {
    /// Program (e.g. `python3`).
    pub program: String,
    /// Arguments (e.g. `-m joseph_execution.adapters.brokers.shioaji_sidecar`).
    pub args: Vec<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
}

impl ProcessLauncher {
    /// Returns a launcher for the whitespace-separated `command`; `None`
    /// for an empty command.
    pub fn from_command(command: &str) -> Option<Self> {
        let mut parts = command.split_whitespace().map(str::to_owned);
        let program = parts.next()?;
        Some(Self {
            program,
            args: parts.collect(),
            env: Vec::new(),
        })
    }
}

impl Launcher for ProcessLauncher {
    /// Spawns the process with piped standard streams.
    fn launch(&self) -> std::io::Result<Pipes> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let missing = || std::io::Error::other("sidecar pipes are missing");
        let input = child.stdin.take().ok_or_else(missing)?;
        let output = child.stdout.take().ok_or_else(missing)?;
        let diagnostics = child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>);
        Ok(Pipes {
            input: Box::new(input),
            output: Box::new(output),
            diagnostics,
            child: Some(child),
        })
    }
}

/// An SDK callback forwarded by the sidecar, or its end.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarEvent {
    /// The order/deal callback.
    Order {
        /// `sj.OrderState` text (`SORDER`, `SDEAL`, ...).
        state: String,
        /// Event mapping.
        event: Value,
        /// The sidecar's view of the trade, when it knows it.
        trade: Option<Value>,
    },
    /// The session callback.
    Session {
        /// Session event code.
        event_code: i64,
        /// Text (may name accounts).
        info: String,
    },
    /// The sidecar's output ended.
    Exited,
}

/// A failed sidecar call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The SDK (or the sidecar before it) raised; the exception's type
    /// name.
    Sdk(String),
    /// The sidecar did not answer: `SidecarExited`, `SidecarTimeout` or
    /// `SidecarProtocolError`.
    Bridge(&'static str),
}

impl CallError {
    /// Returns the error type name reported in messages.
    pub fn name(&self) -> &str {
        match self {
            Self::Sdk(name) => name,
            Self::Bridge(name) => name,
        }
    }
}

/// Mutable bridge state.
#[derive(Debug, Default)]
struct State {
    /// Next request id.
    next_id: u64,
    /// Answers by request id.
    answers: HashMap<u64, Result<Value, CallError>>,
    /// Callback events in arrival order.
    events: VecDeque<SidecarEvent>,
    /// The hello line, once read.
    hello: Option<Value>,
    /// The output is still open.
    alive: bool,
}

/// Masks identifiers in sidecar diagnostics before they are logged.
pub type Masker = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// A running sidecar.
pub struct Bridge {
    /// Request stream; `None` once shut down.
    input: Mutex<Option<Box<dyn Write + Send>>>,
    /// Answers, events and liveness.
    state: Mutex<State>,
    /// Signalled on every answer, event and exit.
    changed: Condvar,
    /// The child process, if any.
    child: Mutex<Option<Child>>,
}

impl std::fmt::Debug for Bridge {
    /// Writes liveness.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("alive", &self.is_alive())
            .finish_non_exhaustive()
    }
}

/// Why a sidecar could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The process could not be started (OS error kind).
    Launch(String),
    /// No hello within the timeout, or the output ended first.
    NoHello,
    /// The sidecar speaks another protocol version.
    Protocol(i64),
    /// The `shioaji` package is not installed next to the sidecar.
    SdkMissing,
}

impl Bridge {
    /// Starts a sidecar with `launcher`, waiting up to `hello_timeout` for
    /// its hello; diagnostics are logged through `mask`.
    ///
    /// # Errors
    ///
    /// A [`StartError`] (the sidecar is stopped then).
    pub fn start(
        launcher: &dyn Launcher,
        mask: Masker,
        hello_timeout: Duration,
    ) -> Result<Arc<Self>, StartError> {
        let pipes = launcher
            .launch()
            .map_err(|e| StartError::Launch(format!("{:?}", e.kind())))?;
        let bridge = Arc::new(Self {
            input: Mutex::new(Some(pipes.input)),
            state: Mutex::new(State {
                alive: true,
                ..State::default()
            }),
            changed: Condvar::new(),
            child: Mutex::new(pipes.child),
        });
        let reader = Arc::clone(&bridge);
        let output = pipes.output;
        let spawned = std::thread::Builder::new()
            .name("shioaji-sidecar".to_owned())
            .spawn(move || reader.read_output(output));
        if spawned.is_err() {
            bridge.shutdown();
            return Err(StartError::Launch("thread".to_owned()));
        }
        if let Some(diagnostics) = pipes.diagnostics {
            let _ = std::thread::Builder::new()
                .name("shioaji-stderr".to_owned())
                .spawn(move || forward_diagnostics(diagnostics, &mask));
        }
        let hello = bridge.wait_hello(hello_timeout);
        let checked = match hello {
            None => Err(StartError::NoHello),
            Some(hello) => {
                let protocol = hello.get("protocol").and_then(Value::as_i64).unwrap_or(0);
                if protocol != PROTOCOL {
                    Err(StartError::Protocol(protocol))
                } else if hello.get("sdk_available") != Some(&Value::Bool(true)) {
                    Err(StartError::SdkMissing)
                } else {
                    Ok(())
                }
            }
        };
        match checked {
            Ok(()) => Ok(bridge),
            Err(error) => {
                bridge.shutdown();
                Err(error)
            }
        }
    }

    /// Waits for the hello line.
    fn wait_hello(&self, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        loop {
            if let Some(hello) = &state.hello {
                return Some(hello.clone());
            }
            let now = Instant::now();
            if !state.alive || now >= deadline {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
    }

    /// Reads protocol lines until the output ends.
    fn read_output(&self, output: Box<dyn Read + Send>) {
        let reader = BufReader::new(output);
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                log("WARNING", "Shioaji sidecar wrote a line that is not JSON");
                continue;
            };
            self.route(message);
        }
        let mut state = lock(&self.state);
        state.alive = false;
        state.events.push_back(SidecarEvent::Exited);
        drop(state);
        self.changed.notify_all();
    }

    /// Files one protocol message.
    fn route(&self, message: Value) {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let mut state = lock(&self.state);
        match kind {
            "hello" => state.hello = Some(message),
            "result" => {
                if let Some(id) = message.get("id").and_then(Value::as_u64) {
                    let answer = if message.get("ok") == Some(&Value::Bool(true)) {
                        Ok(message.get("result").cloned().unwrap_or(Value::Null))
                    } else {
                        let name = message
                            .get("error")
                            .and_then(|e| e.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("SidecarError");
                        Err(CallError::Sdk(name.to_owned()))
                    };
                    state.answers.insert(id, answer);
                }
            }
            "order" => state.events.push_back(SidecarEvent::Order {
                state: message
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                event: message.get("event").cloned().unwrap_or(Value::Null),
                trade: message.get("trade").filter(|t| !t.is_null()).cloned(),
            }),
            "session" => state.events.push_back(SidecarEvent::Session {
                event_code: message
                    .get("event_code")
                    .and_then(Value::as_i64)
                    .unwrap_or(-1),
                info: message
                    .get("info")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            _ => {}
        }
        drop(state);
        self.changed.notify_all();
    }

    /// Returns whether the sidecar's output is still open.
    pub fn is_alive(&self) -> bool {
        lock(&self.state).alive
    }

    /// Calls `method` with `params`, waiting up to `timeout` for the answer.
    /// A sidecar that does not answer in time is stopped.
    ///
    /// # Errors
    ///
    /// The SDK's error type, or a bridge failure.
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, CallError> {
        let id = {
            let mut state = lock(&self.state);
            if !state.alive {
                return Err(CallError::Bridge("SidecarExited"));
            }
            state.next_id += 1;
            state.next_id
        };
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        {
            let mut input = lock(&self.input);
            let Some(writer) = input.as_mut() else {
                return Err(CallError::Bridge("SidecarExited"));
            };
            let written = writer
                .write_all(line.as_bytes())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush());
            if written.is_err() {
                return Err(CallError::Bridge("SidecarExited"));
            }
        }
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        loop {
            if let Some(answer) = state.answers.remove(&id) {
                return answer;
            }
            if !state.alive {
                return Err(CallError::Bridge("SidecarExited"));
            }
            let now = Instant::now();
            if now >= deadline {
                drop(state);
                log(
                    "WARNING",
                    &format!("Shioaji sidecar did not answer {method} in time; stopping it"),
                );
                self.shutdown();
                return Err(CallError::Bridge("SidecarTimeout"));
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
    }

    /// Returns and clears the queued events.
    pub fn take_events(&self) -> Vec<SidecarEvent> {
        lock(&self.state).events.drain(..).collect()
    }

    /// Waits up to `timeout` for queued events; true when some are queued.
    pub fn wait_events(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        loop {
            if !state.events.is_empty() {
                return true;
            }
            let now = Instant::now();
            if !state.alive || now >= deadline {
                return !state.events.is_empty();
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
    }

    /// Stops the sidecar: closes its input (it exits at end of input) and
    /// kills the process if it is still running after two seconds.
    pub fn shutdown(&self) {
        drop(lock(&self.input).take());
        let child = lock(&self.child).take();
        if let Some(mut child) = child {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
    }
}

/// Logs the sidecar's diagnostic lines, masked, until the stream ends.
fn forward_diagnostics(diagnostics: Box<dyn Read + Send>, mask: &Masker) {
    for line in BufReader::new(diagnostics).lines() {
        let Ok(line) = line else {
            break;
        };
        if !line.trim().is_empty() {
            log("INFO", &format!("Shioaji sidecar: {}", mask(&line)));
        }
    }
}
