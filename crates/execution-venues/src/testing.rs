// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Fakes for venue adapter tests (port of `testing/venue_fakes.py`).
//!
//! [`ScriptedConnector`] plays scripted connections: each connection is a
//! list of frames and an optional terminal error; it records every frame
//! the client sent per connection, so tests can assert logins,
//! subscriptions, pings and resubscription after a reconnect. Idle reads
//! advance the [`ManualTimer`] by 30 s, like Python's `FakeConnection`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use joseph_execution_core::error::ExecutionError;
use joseph_execution_core::ports::PortResult;

use crate::errors;
use crate::timer::ManualTimer;
use crate::ws::{Connector, Frame, WsConnection};

/// One scripted connection.
#[derive(Debug, Clone, Default)]
pub struct Script {
    /// Frames delivered in order.
    pub frames: Vec<Frame>,
    /// Returned after the frames (`None`: idle until timeout).
    pub error: Option<ExecutionError>,
    /// Returned on connect instead of opening.
    pub refuse: Option<ExecutionError>,
}

impl Script {
    /// Returns a connection delivering the text `frames`, then idling.
    pub fn text(frames: &[&str]) -> Self {
        Self {
            frames: frames
                .iter()
                .map(|f| Frame::Text((*f).to_owned()))
                .collect(),
            ..Self::default()
        }
    }
}

/// What the connector observed.
#[derive(Debug, Default)]
struct Observed {
    /// URLs opened.
    urls: Vec<String>,
    /// Frames sent per opened connection.
    sent: Vec<Arc<Mutex<Vec<String>>>>,
}

/// A connector serving scripted connections in order.
pub struct ScriptedConnector {
    /// Scripts not yet used.
    scripts: Mutex<VecDeque<Script>>,
    /// Clock advanced while idle.
    timer: Arc<ManualTimer>,
    /// URLs and sent frames.
    observed: Arc<Mutex<Observed>>,
}

impl std::fmt::Debug for ScriptedConnector {
    /// Writes the remaining script count.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedConnector").finish_non_exhaustive()
    }
}

impl ScriptedConnector {
    /// Returns a connector playing `scripts` (one per connection attempt)
    /// on `timer`.
    pub fn new(scripts: Vec<Script>, timer: Arc<ManualTimer>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into()),
            timer,
            observed: Arc::new(Mutex::new(Observed::default())),
        }
    }

    /// Returns the URLs opened so far.
    pub fn urls(&self) -> Vec<String> {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .urls
            .clone()
    }

    /// Returns the frames sent on each opened connection.
    pub fn sent(&self) -> Vec<Vec<String>> {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sent
            .iter()
            .map(|frames| {
                frames
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            })
            .collect()
    }
}

/// A connection replaying a script.
struct ScriptedConnection {
    /// Frames still to deliver.
    frames: VecDeque<Frame>,
    /// Terminal error.
    error: Option<ExecutionError>,
    /// Clock advanced while idle.
    timer: Arc<ManualTimer>,
    /// Frames sent by the client.
    sent: Arc<Mutex<Vec<String>>>,
}

impl Connector for ScriptedConnector {
    /// Opens the next scripted connection; fails when none is left.
    fn connect(&self, url: String) -> BoxFuture<'static, PortResult<Box<dyn WsConnection>>> {
        let script = self
            .scripts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        let mut observed = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        observed.urls.push(url);
        let result = match script {
            None => Err(errors::unavailable("no more scripted connections")),
            Some(Script {
                refuse: Some(err), ..
            }) => Err(err),
            Some(script) => {
                let sent = Arc::new(Mutex::new(Vec::new()));
                observed.sent.push(Arc::clone(&sent));
                Ok(Box::new(ScriptedConnection {
                    frames: script.frames.into(),
                    error: script.error,
                    timer: Arc::clone(&self.timer),
                    sent,
                }) as Box<dyn WsConnection>)
            }
        };
        Box::pin(std::future::ready(result))
    }
}

impl WsConnection for ScriptedConnection {
    /// Records `message`.
    fn send(&mut self, message: String) -> BoxFuture<'_, PortResult<()>> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
        Box::pin(std::future::ready(Ok(())))
    }

    /// Returns the next frame, then the terminal error, then idles
    /// (advancing the clock by 30 s and answering `None`).
    fn recv(&mut self, _timeout_s: f64) -> BoxFuture<'_, PortResult<Option<Frame>>> {
        let result = if let Some(frame) = self.frames.pop_front() {
            Ok(Some(frame))
        } else if let Some(err) = self.error.take() {
            Err(err)
        } else {
            self.timer.advance(30.0);
            Ok(None)
        };
        Box::pin(std::future::ready(result))
    }
}
