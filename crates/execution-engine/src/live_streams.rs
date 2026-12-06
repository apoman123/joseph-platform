// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Private venue streams for live accounts, applied through the OMS (port
//! of `reconciliation/live_streams.py`).
//!
//! The supervisor keeps one stream task per live crypto account that has
//! working orders or an open position and applies order and fill events
//! with `Oms::apply_venue_events`, which is idempotent: duplicates are
//! ignored by fill id, and the REST snapshot each adapter replays after a
//! reconnect fills any gap. Position and balance events are only counted;
//! the reconciler compares positions against venue truth on its own
//! schedule. A stream that ends or fails is restarted after a delay; an
//! account that leaves scope has its stream cancelled.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use joseph_execution_core::domain::accounts::Account;
use joseph_execution_core::enums::{AccountStatus, OrderMode};
use joseph_execution_core::oms::service::Oms;
use joseph_execution_core::ports::{
    Metrics, OrderQuery, OrderRepository, PortResult, PositionRepository, Store, VenueEvent,
};
use joseph_execution_venues::live::StreamingAdapter;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::redact;
use crate::storage::SqlStore;

/// Seconds between scope refreshes (Python default).
pub const POLL: Duration = Duration::from_secs(10);
/// Seconds before restarting a stream that ended or failed.
pub const RESTART: Duration = Duration::from_secs(15);

/// Runs and restarts the private streams of live accounts.
pub struct LiveStreamSupervisor {
    /// Storage (scope).
    store: Arc<SqlStore>,
    /// OMS applying the events.
    oms: Arc<Oms<SqlStore>>,
    /// Metrics sink.
    metrics: Arc<dyn Metrics>,
    /// Streaming adapters by venue (brokers have their own pump).
    adapters: BTreeMap<String, Arc<dyn StreamingAdapter>>,
    /// Scope refresh interval.
    poll: Duration,
    /// Restart delay.
    restart: Duration,
    /// Stream tasks by account.
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    /// Order and fill events that changed OMS state.
    applied: Arc<AtomicU64>,
}

impl std::fmt::Debug for LiveStreamSupervisor {
    /// Writes the venues and running accounts.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveStreamSupervisor")
            .field("venues", &self.adapters.keys().collect::<Vec<_>>())
            .field("running", &self.running())
            .finish_non_exhaustive()
    }
}

impl LiveStreamSupervisor {
    /// Returns a supervisor streaming the accounts of `adapters`' venues
    /// from `store` into `oms`, counting into `metrics`, refreshing every
    /// `poll` and restarting after `restart`.
    pub fn new(
        store: Arc<SqlStore>,
        oms: Arc<Oms<SqlStore>>,
        metrics: Arc<dyn Metrics>,
        adapters: BTreeMap<String, Arc<dyn StreamingAdapter>>,
        poll: Duration,
        restart: Duration,
    ) -> Self {
        Self {
            store,
            oms,
            metrics,
            adapters,
            poll,
            restart,
            tasks: Mutex::new(HashMap::new()),
            applied: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Returns the order and fill events applied so far.
    pub fn applied(&self) -> u64 {
        self.applied.load(Ordering::Relaxed)
    }

    /// Lists live accounts with working orders or open positions (sorted;
    /// paper, disconnected and other venues' accounts left out).
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn scope(&self) -> PortResult<Vec<Account>> {
        self.store.read(|uow| {
            let mut ids: BTreeSet<String> =
                PositionRepository::list(uow.positions(), None, None, false)
                    .into_iter()
                    .filter(|p| p.mode == OrderMode::Live && !p.signed_qty.is_zero())
                    .map(|p| p.account_id)
                    .collect();
            let query = OrderQuery {
                limit: 2_000,
                ..OrderQuery::default()
            };
            ids.extend(
                OrderRepository::list(uow.orders(), &query)
                    .into_iter()
                    .filter(|o| o.mode == OrderMode::Live && !o.state.is_terminal())
                    .map(|o| o.account_id),
            );
            ids.iter()
                .filter_map(|id| uow.accounts().get(id))
                .filter(|a| {
                    !a.is_paper
                        && a.status != AccountStatus::Disconnected
                        && self.adapters.contains_key(&a.venue)
                })
                .collect()
        })
    }

    /// Lists accounts whose stream task is still running.
    pub fn running(&self) -> Vec<String> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ids: Vec<String> = tasks
            .iter()
            .filter(|(_, t)| !t.is_finished())
            .map(|(a, _)| a.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Starts streams for accounts in scope and stops the others; a
    /// finished task is replaced.
    ///
    /// # Errors
    ///
    /// A storage failure while listing the scope.
    pub async fn sync(self: &Arc<Self>) -> PortResult<()> {
        let me = Arc::clone(self);
        let wanted: BTreeMap<String, Account> = tokio::task::spawn_blocking(move || me.scope())
            .await
            .map_err(|_| joseph_execution_venues::errors::unavailable("scope task failed"))??
            .into_iter()
            .map(|a| (a.account_id.clone(), a))
            .collect();
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|account_id, task| {
            let keep = wanted.contains_key(account_id) && !task.is_finished();
            if !keep {
                task.abort();
            }
            keep
        });
        for (account_id, account) in wanted {
            if tasks.contains_key(&account_id) {
                continue;
            }
            let Some(adapter) = self.adapters.get(&account.venue).cloned() else {
                continue;
            };
            let me = Arc::clone(self);
            tasks.insert(
                account_id,
                tokio::spawn(async move { me.pump(account, adapter).await }),
            );
        }
        Ok(())
    }

    /// Refreshes the scope every poll until `stop` flips, then cancels
    /// every stream.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        loop {
            if let Err(err) = self.sync().await {
                redact::log(
                    "WARNING",
                    &format!("live stream supervision failed: {}", err.code.as_str()),
                );
            }
            tokio::select! {
                _ = stop.changed() => break,
                () = tokio::time::sleep(self.poll) => {}
            }
            if *stop.borrow() {
                break;
            }
        }
        self.stop();
    }

    /// Cancels every stream task.
    pub fn stop(&self) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, task) in tasks.drain() {
            task.abort();
        }
    }

    /// Consumes `account`'s stream from `adapter` until cancelled,
    /// restarting it after the restart delay whenever it ends or fails.
    async fn pump(self: Arc<Self>, account: Account, adapter: Arc<dyn StreamingAdapter>) {
        let venue = account.venue.clone();
        loop {
            let mut stream = adapter.stream_account_events(&account.account_id);
            while let Some(item) = stream.next().await {
                let failure = match item {
                    Ok(event) => self.apply(&account.account_id, event, &venue).await.err(),
                    Err(err) => Some(err),
                };
                if let Some(err) = failure {
                    redact::log(
                        "WARNING",
                        &format!(
                            "live stream of {} stopped: {}",
                            account.account_id,
                            err.code.as_str()
                        ),
                    );
                    self.metrics
                        .increment("live_stream_failures_total", &[("venue", &venue)]);
                    break;
                }
            }
            drop(stream);
            tokio::time::sleep(self.restart).await;
        }
    }

    /// Counts `event` and applies it through the OMS when it carries an
    /// order or a fill.
    ///
    /// # Errors
    ///
    /// A storage failure while applying (the stream then restarts).
    async fn apply(&self, account_id: &str, event: VenueEvent, venue: &str) -> PortResult<()> {
        self.metrics
            .increment("live_stream_events_total", &[("venue", venue)]);
        if event.order.is_none() && event.fill.is_none() {
            return Ok(());
        }
        let oms = Arc::clone(&self.oms);
        let account = account_id.to_owned();
        let applied = Arc::clone(&self.applied);
        let outcome = tokio::task::spawn_blocking(move || {
            oms.apply_venue_events(&account, std::slice::from_ref(&event))
        })
        .await;
        let changed = outcome.map_err(|_| {
            joseph_execution_venues::errors::unavailable("live stream event application panicked")
        })??;
        applied.fetch_add(u64::try_from(changed).unwrap_or(0), Ordering::Relaxed);
        Ok(())
    }
}
