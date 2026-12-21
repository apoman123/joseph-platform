// SPDX-License-Identifier: MIT
//! Stale-while-revalidate caching of slow public heatmap sources, ported
//! from the Python `market_data/app/heatmap_cache.py`.
//!
//! A request waits for a load only while no value is cached, and then at
//! most its time budget; the load keeps running in the background so the
//! next request finds it. A stale value is served at once while it
//! refreshes. Load failures are kept as messages beside the last good
//! value, never replacing it with invented data.

use futures_util::future::BoxFuture;
use joseph_market_core::Clock;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinHandle;

/// The error of a heatmap source load; its message is what the cache keeps
/// beside the last good value (Python's `errors.JosephError`).
#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct HeatmapError(pub String);

impl HeatmapError {
    /// Returns the message truncated the way the Python cache keeps it
    /// (`err.message[:300]`).
    pub fn truncated(&self) -> String {
        self.0.chars().take(300).collect()
    }
}

/// A load factory: one call starts one refresh (Python's loader callable).
pub type LoadFn<T> = Arc<dyn Fn() -> BoxFuture<'static, Result<T, HeatmapError>> + Send + Sync>;

/// The mutable state of one cache entry.
struct Inner<T> {
    value: Option<T>,
    loaded_ms: Option<u64>,
    error: Option<String>,
    retry_at_ms: Option<u64>,
}

/// One cached value with a single in-flight refresh (Python's
/// `SourceCache`).
pub struct SourceCache<T> {
    name: String,
    ttl_ms: u64,
    failure_backoff_ms: u64,
    clock: Arc<dyn Clock>,
    inner: Arc<Mutex<Inner<T>>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl<T: Clone + Send + Sync + 'static> SourceCache<T> {
    /// Creates an empty cache with no failure back-off (Python's
    /// `SourceCache.__init__` with `failure_backoff_ms=0`).
    pub fn new(name: impl Into<String>, clock: Arc<dyn Clock>, ttl_ms: u64) -> Self {
        Self::with_backoff(name, clock, ttl_ms, 0)
    }

    /// Creates an empty cache that waits `failure_backoff_ms` before
    /// retrying a failed load.
    pub fn with_backoff(
        name: impl Into<String>,
        clock: Arc<dyn Clock>,
        ttl_ms: u64,
        failure_backoff_ms: u64,
    ) -> Self {
        Self {
            name: name.into(),
            ttl_ms,
            failure_backoff_ms,
            clock,
            inner: Arc::new(Mutex::new(Inner {
                value: None,
                loaded_ms: None,
                error: None,
                retry_at_ms: None,
            })),
            task: Mutex::new(None),
        }
    }

    /// Returns the source label used in error messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns whether a load is running (Python's `pending`).
    pub fn pending(&self) -> bool {
        self.task
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Returns the last good value, if any.
    pub fn value(&self) -> Option<T> {
        self.inner.lock().unwrap().value.clone()
    }

    /// Returns whether a value is cached.
    pub fn has_value(&self) -> bool {
        self.inner.lock().unwrap().value.is_some()
    }

    /// Returns the time of the last success, if any (Python's
    /// `loaded_ms`).
    pub fn loaded_ms(&self) -> Option<u64> {
        self.inner.lock().unwrap().loaded_ms
    }

    /// Returns the message of the last failed load, if any (Python's
    /// `error`).
    pub fn error(&self) -> Option<String> {
        self.inner.lock().unwrap().error.clone()
    }

    /// Tells whether the value is younger than a lifetime (Python's
    /// `fresh`).
    pub fn fresh(&self, ttl_ms: Option<u64>) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(loaded_ms) = inner.loaded_ms else {
            return false;
        };
        let lifetime = ttl_ms.unwrap_or(self.ttl_ms);
        self.clock.now_ms().saturating_sub(loaded_ms) < lifetime
    }

    /// Returns the value, refreshing it when stale (Python's `get`): the
    /// fresh or stale value, or None while the first load runs or after it
    /// failed (`error` then says why).
    pub async fn get(&self, load: LoadFn<T>, budget: Duration, ttl_ms: Option<u64>) -> Option<T> {
        if self.fresh(ttl_ms) {
            return self.value();
        }
        {
            let inner = self.inner.lock().unwrap();
            if let Some(retry_at) = inner.retry_at_ms
                && self.clock.now_ms() < retry_at
            {
                return inner.value.clone();
            }
        }
        {
            let mut task = self.task.lock().unwrap();
            let running = task.as_ref().is_some_and(|handle| !handle.is_finished());
            if !running {
                let inner = self.inner.clone();
                let clock = self.clock.clone();
                let backoff = self.failure_backoff_ms;
                let handle = tokio::spawn(async move {
                    match load().await {
                        Ok(value) => {
                            let now = clock.now_ms();
                            let mut inner = inner.lock().unwrap();
                            inner.value = Some(value);
                            inner.loaded_ms = Some(now);
                            inner.error = None;
                            inner.retry_at_ms = None;
                        }
                        Err(err) => {
                            let message = err.truncated();
                            let now = clock.now_ms();
                            let mut inner = inner.lock().unwrap();
                            inner.error = Some(message);
                            inner.retry_at_ms = Some(now + backoff);
                        }
                    }
                });
                *task = Some(handle);
            }
        }
        let wait = !self.has_value();
        if wait && !budget.is_zero() {
            let taken = self.task.lock().unwrap().take();
            if let Some(mut handle) = taken {
                let _ = tokio::time::timeout(budget, &mut handle).await;
                *self.task.lock().unwrap() = Some(handle);
            }
        }
        self.value()
    }

    /// Waits until no load runs, for tests and shutdown (the Python tasks
    /// settle on the event loop by themselves).
    pub async fn wait_idle(&self) {
        for _ in 0..5_000 {
            if !self.pending() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// Cancels a running load (Python's `close`).
    pub async fn close(&self) {
        let taken = self.task.lock().unwrap().take();
        if let Some(handle) = taken {
            handle.abort();
            let _ = handle.await;
        }
    }
}
