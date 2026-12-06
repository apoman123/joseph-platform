// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The async runtime behind the synchronous trading port.
//!
//! The core's ports are blocking; adapters run their HTTP and WebSocket
//! I/O on a [`VenueRuntime`] and the calling thread waits on a channel for
//! the answer (never `block_on`, so any thread may call, including one of
//! another runtime's blocking pool). The owned runtime shuts down in the
//! background when the last clone drops, so adapters may be dropped from
//! inside another runtime.

use std::future::Future;
use std::sync::Arc;

use joseph_execution_core::ports::PortResult;

use crate::errors;

/// Worker threads of an owned venue runtime.
const VENUE_THREADS: usize = 2;

/// An owned runtime, shut down in the background on drop.
struct Owned(Option<tokio::runtime::Runtime>);

impl Drop for Owned {
    /// Stops the runtime without waiting for its tasks.
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// A handle of the runtime that drives venue I/O.
#[derive(Clone)]
pub struct VenueRuntime {
    /// Handle tasks are spawned on.
    handle: tokio::runtime::Handle,
    /// The runtime itself when this value owns it.
    _owned: Option<Arc<Owned>>,
}

impl std::fmt::Debug for VenueRuntime {
    /// Writes whether the runtime is owned.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VenueRuntime")
            .field("owned", &self._owned.is_some())
            .finish()
    }
}

impl VenueRuntime {
    /// Returns a new owned multi-thread runtime named `venue-io`.
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` when the runtime cannot start.
    pub fn new() -> PortResult<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(VENUE_THREADS)
            .thread_name("venue-io")
            .enable_all()
            .build()
            .map_err(|err| errors::unavailable(format!("venue runtime unavailable: {err}")))?;
        Ok(Self {
            handle: runtime.handle().clone(),
            _owned: Some(Arc::new(Owned(Some(runtime)))),
        })
    }

    /// Returns a value driving I/O on the existing runtime of `handle`;
    /// callers must then never block on its worker threads.
    pub fn from_handle(handle: tokio::runtime::Handle) -> Self {
        Self {
            handle,
            _owned: None,
        }
    }

    /// Returns the runtime handle.
    pub fn handle(&self) -> &tokio::runtime::Handle {
        &self.handle
    }

    /// Runs `fut` on the runtime and waits for its output on this thread.
    ///
    /// # Errors
    ///
    /// The future's error, or an `AdapterTimeoutError` (outcome unknown:
    /// the call may have been sent) when the runtime stopped or the task
    /// died before answering.
    pub fn block<T, F>(&self, fut: F) -> PortResult<T>
    where
        F: Future<Output = PortResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.handle.spawn(async move {
            // The receiver only disappears when the caller gave up.
            let _ = sender.send(fut.await);
        });
        receiver
            .recv()
            .map_err(|_| errors::timeout("venue call ended without an answer; outcome unknown"))?
    }
}
