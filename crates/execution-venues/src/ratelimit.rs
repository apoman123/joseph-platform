// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Weighted sliding-window rate limiting for venue requests (port of
//! `ratelimit.py`).
//!
//! Each venue documents its limits as "weight W per window T" budgets. A
//! [`WindowLimiter`] holds several named budgets; a request names its cost
//! in each budget and waits until every budget has room. Waiting is
//! bounded: when the wait would exceed `max_wait_s` the request is refused
//! *before sending* with `RATE_LIMITED`. A venue 429/418 answer pauses
//! every budget through [`WindowLimiter::penalize`].

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::PortResult;

use crate::errors;
use crate::timer::Timer;

/// One documented limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    /// Budget name used by request costs (e.g. `weight`).
    pub name: String,
    /// Units allowed per window.
    pub capacity: u64,
    /// Window length in seconds.
    pub window_s: f64,
}

impl Budget {
    /// Returns a budget `name` of `capacity` units per `window_s` seconds.
    pub fn new(name: &str, capacity: u64, window_s: f64) -> Self {
        Self {
            name: name.to_owned(),
            capacity,
            window_s,
        }
    }
}

/// Consumption records and the penalty pause.
#[derive(Debug, Default)]
struct State {
    /// `(time, units)` records per budget, oldest first.
    events: BTreeMap<String, VecDeque<(f64, u64)>>,
    /// Monotonic time before which nothing may be sent.
    blocked_until: f64,
}

/// Sliding-window limiter over several named budgets.
pub struct WindowLimiter {
    /// Venue code, for messages.
    venue: String,
    /// Budgets by name.
    budgets: BTreeMap<String, Budget>,
    /// Records and penalty.
    state: Mutex<State>,
    /// Serializes `acquire` so waiting requests go out in arrival order.
    queue: tokio::sync::Mutex<()>,
    /// Longest wait before refusing, in seconds.
    max_wait_s: f64,
    /// Monotonic clock and sleep.
    timer: Arc<dyn Timer>,
    /// Number of times a request had to wait.
    waits: AtomicU64,
}

impl std::fmt::Debug for WindowLimiter {
    /// Writes the venue and budgets.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowLimiter")
            .field("venue", &self.venue)
            .field("budgets", &self.budgets.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl WindowLimiter {
    /// Returns a limiter of `venue` over `budgets` that refuses waits
    /// beyond `max_wait_s`, timed by `timer`.
    pub fn new(venue: &str, budgets: Vec<Budget>, max_wait_s: f64, timer: Arc<dyn Timer>) -> Self {
        let events = budgets
            .iter()
            .map(|b| (b.name.clone(), VecDeque::new()))
            .collect();
        Self {
            venue: venue.to_owned(),
            budgets: budgets.into_iter().map(|b| (b.name.clone(), b)).collect(),
            state: Mutex::new(State {
                events,
                blocked_until: 0.0,
            }),
            queue: tokio::sync::Mutex::new(()),
            max_wait_s,
            timer,
            waits: AtomicU64::new(0),
        }
    }

    /// Returns how many times a request had to wait.
    pub fn waits(&self) -> u64 {
        self.waits.load(Ordering::Relaxed)
    }

    /// Locks the records.
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the units of budget `name` consumed in the current window.
    pub fn used(&self, name: &str) -> u64 {
        let now = self.timer.now_s();
        let mut state = self.lock();
        self.expire(&mut state, now);
        state
            .events
            .get(name)
            .map_or(0, |events| events.iter().map(|(_, w)| w).sum())
    }

    /// Drops records older than their window at `now`.
    fn expire(&self, state: &mut State, now: f64) {
        for (name, events) in &mut state.events {
            let Some(budget) = self.budgets.get(name) else {
                continue;
            };
            let horizon = now - budget.window_s;
            while events.front().is_some_and(|(ts, _)| *ts <= horizon) {
                events.pop_front();
            }
        }
    }

    /// Computes how long until every budget has room for `costs` at `now`.
    ///
    /// # Errors
    ///
    /// `INTERNAL` for unknown budgets or a cost above capacity (Python
    /// raises `ValueError`, a programming error).
    fn wait_needed(&self, state: &State, costs: &[(&str, u64)], now: f64) -> PortResult<f64> {
        let mut wait = (state.blocked_until - now).max(0.0);
        for (name, cost) in costs {
            let Some(budget) = self.budgets.get(*name) else {
                return Err(ExecutionError::new(
                    ErrorCode::Internal,
                    format!("unknown rate budget '{name}'"),
                ));
            };
            if *cost > budget.capacity {
                return Err(ExecutionError::new(
                    ErrorCode::Internal,
                    format!("cost {cost} exceeds {name} capacity"),
                ));
            }
            let empty = VecDeque::new();
            let events = state.events.get(*name).unwrap_or(&empty);
            let used: u64 = events.iter().map(|(_, w)| w).sum();
            let total = used + cost;
            if total <= budget.capacity {
                continue;
            }
            let excess = total - budget.capacity;
            let mut freed = 0;
            for (ts, weight) in events {
                freed += weight;
                if freed >= excess {
                    wait = wait.max(ts + budget.window_s - now);
                    break;
                }
            }
        }
        Ok(wait)
    }

    /// Waits for room in every budget, then records `costs` (units per
    /// budget, e.g. `[("weight", 1), ("orders", 1)]`).
    ///
    /// # Errors
    ///
    /// `RATE_LIMITED` (nothing sent) when the wait would exceed
    /// `max_wait_s`.
    pub async fn acquire(&self, costs: &[(&str, u64)]) -> PortResult<()> {
        // Held while sleeping, so a later caller cannot take the room first.
        let _turn = self.queue.lock().await;
        loop {
            let now = self.timer.now_s();
            let wait = {
                let mut state = self.lock();
                self.expire(&mut state, now);
                let wait = self.wait_needed(&state, costs, now)?;
                if wait <= 0.0 {
                    for (name, cost) in costs {
                        if *cost > 0 {
                            state
                                .events
                                .entry((*name).to_owned())
                                .or_default()
                                .push_back((now, *cost));
                        }
                    }
                    return Ok(());
                }
                wait
            };
            if wait > self.max_wait_s {
                return Err(errors::rate_limited(
                    format!(
                        "{} rate budget exhausted; retry in {wait:.1}s (request not sent)",
                        self.venue
                    ),
                    Some(wait),
                ));
            }
            self.waits.fetch_add(1, Ordering::Relaxed);
            self.timer.sleep(wait).await;
        }
    }

    /// Pauses every budget for `seconds` (negative counts as zero); a
    /// longer pause already in force is kept.
    pub fn penalize(&self, seconds: f64) {
        let until = self.timer.now_s() + seconds.max(0.0);
        let mut state = self.lock();
        state.blocked_until = state.blocked_until.max(until);
    }

    /// Raises local usage of budget `name` to the venue-reported `used`
    /// units (never lowers it).
    pub fn observe(&self, name: &str, used: u64) {
        let local = self.used(name);
        if used > local {
            // Recorded as consumed now, so the extra units expire a full
            // window later: conservative when the venue's window is older.
            let now = self.timer.now_s();
            self.lock()
                .events
                .entry(name.to_owned())
                .or_default()
                .push_back((now, used - local));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::ManualTimer;

    /// Returns a limiter of 2 units per 10 s waiting at most 5 s.
    fn limiter(timer: &Arc<ManualTimer>) -> WindowLimiter {
        WindowLimiter::new(
            "test",
            vec![Budget::new("weight", 2, 10.0)],
            5.0,
            Arc::clone(timer) as Arc<dyn Timer>,
        )
    }

    /// Waits for the window, then refuses waits beyond the cap.
    #[tokio::test]
    async fn waits_then_refuses_beyond_cap() {
        let timer = Arc::new(ManualTimer::default());
        let limit = limiter(&timer);
        limit.acquire(&[("weight", 1)]).await.unwrap();
        timer.advance(6.0);
        limit.acquire(&[("weight", 1)]).await.unwrap();
        // Full: the first unit frees at 1010, 4 s away.
        limit.acquire(&[("weight", 1)]).await.unwrap();
        assert_eq!(limit.waits(), 1);
        assert_eq!(timer.sleeps(), vec![4.0]);
        assert_eq!(limit.used("weight"), 2);
        let err = limit.acquire(&[("weight", 2)]).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::RateLimited);
        assert!(err.is_unavailable());
        assert!(limit.acquire(&[("nope", 1)]).await.is_err());
        assert!(limit.acquire(&[("weight", 3)]).await.is_err());
    }

    /// Penalties pause every budget; observed usage only raises.
    #[tokio::test]
    async fn penalty_and_observed_usage() {
        let timer = Arc::new(ManualTimer::default());
        let limit = limiter(&timer);
        limit.penalize(3.0);
        limit.penalize(1.0);
        limit.acquire(&[("weight", 1)]).await.unwrap();
        assert_eq!(timer.sleeps(), vec![3.0]);
        limit.observe("weight", 2);
        assert_eq!(limit.used("weight"), 2);
        limit.observe("weight", 1);
        assert_eq!(limit.used("weight"), 2);
        limit.penalize(60.0);
        let err = limit.acquire(&[("weight", 0)]).await.unwrap_err();
        assert!(err.message.contains("retry in 60.0s"));
    }
}
