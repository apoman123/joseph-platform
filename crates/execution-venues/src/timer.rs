// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Monotonic time, sleeping and jitter, injectable like the Python
//! adapters' `monotonic`, `sleep` and `jitter` arguments.
//!
//! [`SystemTimer`] uses the process clock and Tokio's timer;
//! [`ManualTimer`] only moves when told or when slept (tests, Python's
//! `venue_fakes.ManualMonotonic`).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

/// A monotonic clock in seconds with a matching sleep.
pub trait Timer: Send + Sync {
    /// Returns the current reading in seconds.
    fn now_s(&self) -> f64;
    /// Waits `seconds` (negative waits nothing).
    fn sleep(&self, seconds: f64) -> BoxFuture<'static, ()>;
}

/// The process monotonic clock and Tokio sleeps.
#[derive(Debug)]
pub struct SystemTimer {
    /// Origin of the readings.
    origin: Instant,
}

impl Default for SystemTimer {
    /// Returns a timer reading 0 now.
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Timer for SystemTimer {
    /// Returns seconds since the timer was created.
    fn now_s(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    /// Sleeps on the current Tokio runtime.
    fn sleep(&self, seconds: f64) -> BoxFuture<'static, ()> {
        let wait = if seconds.is_finite() && seconds > 0.0 {
            Duration::from_secs_f64(seconds.min(86_400.0))
        } else {
            Duration::ZERO
        };
        Box::pin(tokio::time::sleep(wait))
    }
}

/// A clock that only moves when told or when slept.
#[derive(Debug)]
pub struct ManualTimer {
    /// Reading and recorded sleeps.
    state: Mutex<(f64, Vec<f64>)>,
}

impl ManualTimer {
    /// Returns a timer reading `start` seconds.
    pub fn new(start: f64) -> Self {
        Self {
            state: Mutex::new((start, Vec::new())),
        }
    }

    /// Moves the reading forward by `seconds`.
    pub fn advance(&self, seconds: f64) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0 += seconds;
    }

    /// Returns the durations passed to `sleep`, in call order.
    pub fn sleeps(&self) -> Vec<f64> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .clone()
    }
}

impl Default for ManualTimer {
    /// Returns a timer reading 1000 s (Python's `ManualMonotonic`).
    fn default() -> Self {
        Self::new(1_000.0)
    }
}

impl Timer for ManualTimer {
    /// Returns the reading.
    fn now_s(&self) -> f64 {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// Records `seconds` and advances the clock instead of sleeping.
    fn sleep(&self, seconds: f64) -> BoxFuture<'static, ()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.1.push(seconds);
        state.0 += seconds.max(0.0);
        Box::pin(std::future::ready(()))
    }
}

/// A uniform `[0, 1)` source for full-jitter backoff.
pub type Jitter = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Returns a jitter source seeded from the process's random hash keys.
pub fn random_jitter() -> Jitter {
    let state = RandomState::new();
    let counter = AtomicU64::new(0);
    Arc::new(move || {
        let mut hasher = state.build_hasher();
        hasher.write_u64(counter.fetch_add(1, Ordering::Relaxed));
        // 53 random bits make a uniform double in [0, 1).
        (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves the manual clock on sleep and stays put otherwise.
    #[tokio::test]
    async fn manual_timer_advances_on_sleep() {
        let timer = ManualTimer::default();
        timer.sleep(2.5).await;
        timer.sleep(-1.0).await;
        assert!((timer.now_s() - 1_002.5).abs() < 1e-9);
        assert_eq!(timer.sleeps(), vec![2.5, -1.0]);
    }

    /// Draws jitter in `[0, 1)`.
    #[test]
    fn jitter_is_a_unit_fraction() {
        let jitter = random_jitter();
        for _ in 0..1_000 {
            let value = jitter();
            assert!((0.0..1.0).contains(&value));
        }
    }
}
