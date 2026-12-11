// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The screener: a port of the Python Market service's `joseph/screening`
//! package with the same rules, order of checks, messages, stored rows
//! and numbers.
//!
//! A screen selects instruments (a watchlist, a venue's preset list or a
//! venue), measures the fixed columns from each instrument's daily bars
//! ([`joseph_market_core::screener`]), runs every value column's script on
//! bars of the column's timeframe and keeps the instruments that pass
//! every filter. It runs as a background job stored with the scans in
//! `python_script_jobs` (tag `screen`) ([`jobs`]). Saved setups live in
//! the `screener_setups` table (Market migration 6, [`setups`]).

pub mod jobs;
pub mod models;
pub mod setups;

use crate::api::error::V1Error;
use joseph_market_core::Clock;
use joseph_market_store::SqlStore;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::task::AbortHandle;

/// Screens one process runs at once.
pub const MAX_RUNNING: usize = 4;

/// Generator of job or setup IDs (tests pin them).
pub type IdSource = Arc<dyn Fn() -> String + Send + Sync>;

/// Running screen tasks by job id: a slot is reserved before the job is
/// stored and holds the task's abort handle once it runs.
#[derive(Default)]
pub struct ScreenTasks(Mutex<HashMap<String, Option<AbortHandle>>>);

impl ScreenTasks {
    /// Locks the task map.
    pub fn lock(&self) -> MutexGuard<'_, HashMap<String, Option<AbortHandle>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves the slot of `job_id`, or refuses a fifth running screen.
    pub fn reserve(&self, job_id: &str) -> Result<(), V1Error> {
        let mut tasks = self.lock();
        if tasks.len() >= MAX_RUNNING {
            return Err(V1Error::conflict(
                "four screens are already running; wait or cancel one",
            ));
        }
        tasks.insert(job_id.to_owned(), None);
        Ok(())
    }

    /// Returns whether another screen may start.
    pub fn full(&self) -> bool {
        self.lock().len() >= MAX_RUNNING
    }
}

/// The screener application: its store, clock, ID sources and tasks.
pub struct Screener {
    /// Job and setup storage.
    pub store: Arc<SqlStore>,
    /// Service clock.
    pub clock: Arc<dyn Clock>,
    /// Screen job ID generator.
    pub new_job_id: IdSource,
    /// Setup ID generator.
    pub new_setup_id: IdSource,
    /// Screens in progress.
    pub tasks: ScreenTasks,
}

impl Screener {
    /// Creates the application over `store`, timed by `clock`, with random
    /// IDs.
    pub fn new(store: Arc<SqlStore>, clock: Arc<dyn Clock>) -> Self {
        Self::with_ids(
            store,
            clock,
            Arc::new(|| crate::scripts::ids_hex(32)),
            Arc::new(setups::new_setup_id),
        )
    }

    /// Creates the application with the job and setup ID generators.
    pub fn with_ids(
        store: Arc<SqlStore>,
        clock: Arc<dyn Clock>,
        new_job_id: IdSource,
        new_setup_id: IdSource,
    ) -> Self {
        Self {
            store,
            clock,
            new_job_id,
            new_setup_id,
            tasks: ScreenTasks::default(),
        }
    }

    /// Returns the clock time in milliseconds.
    pub fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }
}

/// Tests the task cap.
#[cfg(test)]
mod tests {
    use super::*;

    /// Refuses a fifth running screen; a new process starts from zero.
    #[test]
    fn the_screen_cap_counts_this_process_only() {
        let tasks = ScreenTasks::default();
        for index in 0..MAX_RUNNING {
            tasks.reserve(&format!("job-{index}")).unwrap();
        }
        assert!(tasks.full());
        let refused = tasks.reserve("job-5").unwrap_err();
        assert_eq!(refused.status(), axum::http::StatusCode::CONFLICT);
        assert!(refused.message().contains("four screens"));
        assert!(ScreenTasks::default().reserve("job-5").is_ok());
    }
}
