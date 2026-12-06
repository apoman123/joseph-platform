// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Exact script results, shared runs and resumable snapshots: a port of the
//! Python service's `scripts/execution_cache.py`.
//!
//! The cache lives in process memory, as in Python. A result is keyed by
//! its owner (the tenant, or `catalog:<id>:<source_hash>` for catalog
//! scripts), every bundle field except market data (source, libraries,
//! inputs, instrument without its read time `as_of_ms`, simulation
//! settings), and a fingerprint of the bars, auxiliary series and calendar
//! periods. Any change of those runs the script again; identical requests
//! in flight share one run.
//!
//! An INCREMENTAL indicator also returns an opaque snapshot of its state
//! before the last bar. The snapshot is kept by owner and settings, with
//! the fingerprints of the bars it evaluated, the auxiliary bars closed by
//! then and the period bounds over them. A later run resumes from it only
//! when those still match: a changed provisional bar or appended bars
//! replay only the new bars, while a revised closed bar, a revised
//! auxiliary bar or a moved window runs from the first bar. The host never
//! decodes a snapshot; it returns it only to the runtime that made it.

use crate::api::error::V1Error;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    hash::Hash,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::OnceCell;

/// Bundle fields holding market data, fingerprinted rather than keyed.
const DATA_FIELDS: [&str; 3] = ["bars", "extra_series", "periods"];
/// Largest snapshot kept, in bytes of its state.
const MAX_TOKEN_BYTES: usize = 4_000_000;
/// Most results kept.
const MAX_RESULTS: usize = 512;

/// A least-recently-used map whose entries have sizes.
pub struct Lru<K, V> {
    /// Entries with their use stamp and size.
    entries: HashMap<K, (u64, V, usize)>,
    /// Keys by use stamp, oldest first.
    order: BTreeMap<u64, K>,
    /// Next use stamp.
    next: u64,
    /// Total size.
    bytes: usize,
}

impl<K, V> Default for Lru<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
            bytes: 0,
        }
    }
}

impl<K: Clone + Eq + Hash, V> Lru<K, V> {
    /// Returns the value of `key` and marks it used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let stamp = self.next;
        let entry = self.entries.get_mut(key)?;
        self.order.remove(&entry.0);
        self.order.insert(stamp, key.clone());
        entry.0 = stamp;
        self.next += 1;
        Some(&entry.1)
    }

    /// Inserts `value` of `size` as the newest entry, replacing `key`'s.
    pub fn insert(&mut self, key: K, value: V, size: usize) {
        self.remove(&key);
        self.order.insert(self.next, key.clone());
        self.entries.insert(key, (self.next, value, size));
        self.next += 1;
        self.bytes += size;
    }

    /// Removes and returns `key`'s value.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let (stamp, value, size) = self.entries.remove(key)?;
        self.order.remove(&stamp);
        self.bytes -= size;
        Some(value)
    }

    /// Removes the least recently used entry.
    pub fn pop_oldest(&mut self) -> Option<(K, V)> {
        let (_, key) = self.order.pop_first()?;
        let (_, value, size) = self.entries.remove(&key)?;
        self.bytes -= size;
        Some((key, value))
    }

    /// Returns the number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns whether the map is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the total size.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// A resumable state snapshot and the identities of the history it saw
/// (Python `_Checkpoint`).
#[derive(Clone, Debug)]
struct Checkpoint {
    /// Opaque state from the runtime.
    token: String,
    /// Leading main bars the snapshot evaluated.
    count: usize,
    /// Fingerprint of exactly those bars.
    prefix: String,
    /// End of the last of them.
    end_ms: i64,
    /// Fingerprint of the auxiliary bars closed by `end_ms`.
    extra: String,
    /// Fingerprint of the period bounds of those bars.
    periods: String,
}

/// How a runtime spells its snapshots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tokens {
    /// Text the runtime decodes itself (the Docker runner's base64 gzip),
    /// counted by its length.
    Text,
    /// Base64 of the raw state, counted by the state's size (the Python
    /// catalog worker's in-memory pickles).
    Base64,
}

impl Tokens {
    /// Returns the size `token` counts for.
    fn size(self, token: &str) -> usize {
        match self {
            Self::Text => token.len(),
            Self::Base64 => {
                let padding = token.bytes().rev().take_while(|byte| *byte == b'=').count();
                (token.len() / 4 * 3).saturating_sub(padding)
            }
        }
    }
}

/// Counters for local diagnostics (Python `ExecutionCache.stats`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stats {
    /// Results served from the cache.
    pub hits: u64,
    /// Runs started.
    pub misses: u64,
    /// Requests that joined a run in flight.
    pub shared: u64,
    /// Bars the runs evaluated.
    pub evaluated_bars: u64,
}

/// The outcome of a run, shared by its waiters.
type Shared = Arc<OnceCell<Result<Value, V1Error>>>;

/// Results and snapshots of finished runs.
#[derive(Default)]
struct Stores {
    /// Results by exact key.
    results: Lru<String, Value>,
    /// Snapshots by owner and settings.
    states: Lru<String, Checkpoint>,
}

/// Exact results, shared runs and verified snapshots of one owner class
/// (Python `ExecutionCache`), bounded in memory.
pub struct ExecutionCache {
    /// Result byte budget.
    max_bytes: usize,
    /// Snapshot byte budget.
    checkpoint_bytes: usize,
    /// Most snapshots.
    max_checkpoints: usize,
    /// How snapshots are spelled.
    tokens: Tokens,
    /// Results and snapshots.
    stores: Mutex<Stores>,
    /// Runs in flight by exact key.
    pending: Mutex<HashMap<String, Shared>>,
    /// Counters.
    hits: AtomicU64,
    /// Counters.
    misses: AtomicU64,
    /// Counters.
    shared: AtomicU64,
    /// Counters.
    evaluated_bars: AtomicU64,
}

impl ExecutionCache {
    /// Returns the cache of tenant source (Python's defaults): 64 MB of
    /// results and 32 snapshots in 32 MB.
    pub fn tenant() -> Self {
        Self::new(64_000_000, 32_000_000, 32, Tokens::Text)
    }

    /// Returns the cache of catalog scripts (Python `catalog_cache`): 128 MB
    /// of results and 256 snapshots in 192 MB.
    pub fn catalog() -> Self {
        Self::new(128_000_000, 192_000_000, 256, Tokens::Base64)
    }

    /// Returns an empty cache with these budgets.
    ///
    /// # Panics
    ///
    /// Unless the budgets and the count are positive.
    pub fn new(
        max_bytes: usize,
        checkpoint_bytes: usize,
        max_checkpoints: usize,
        tokens: Tokens,
    ) -> Self {
        assert!(
            max_bytes > 0 && checkpoint_bytes > 0 && max_checkpoints > 0,
            "execution cache budgets must be positive"
        );
        Self {
            max_bytes,
            checkpoint_bytes,
            max_checkpoints,
            tokens,
            stores: Mutex::default(),
            pending: Mutex::default(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            shared: AtomicU64::new(0),
            evaluated_bars: AtomicU64::new(0),
        }
    }

    /// Returns the counters.
    pub fn stats(&self) -> Stats {
        Stats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            shared: self.shared.load(Ordering::Relaxed),
            evaluated_bars: self.evaluated_bars.load(Ordering::Relaxed),
        }
    }

    /// Returns the cached result of `bundle` for `owner`, joins its run in
    /// flight, or runs `execute` (Python `ExecutionCache.run`). `execute`
    /// gets the bundle with `_checkpoint_enabled` and, when a snapshot
    /// fits, `_checkpoint`; the result comes back without the private
    /// `_checkpoint` and `_evaluated_bars`. Failures are not cached: their
    /// waiters share them and the next request runs again. When the waiter
    /// running a shared run goes away, a remaining waiter runs it again
    /// (Python lets the first run finish in the background).
    ///
    /// # Errors
    ///
    /// Returns the run's failure, or `VALIDATION_FAILED` for a result that
    /// is not an object.
    pub async fn run<F, Fut>(
        &self,
        owner: &str,
        bundle: &Value,
        execute: F,
    ) -> Result<Value, V1Error>
    where
        F: FnOnce(Value) -> Fut,
        Fut: Future<Output = Result<Value, V1Error>>,
    {
        let state_key = digest(&json!({"tenant": owner, "bundle": settings(bundle)}));
        let data: Vec<Option<&Value>> = DATA_FIELDS.iter().map(|name| bundle.get(*name)).collect();
        let key = format!("{state_key}{}", fingerprint(&data));
        if let Some(result) = self.lock().results.get(&key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(result.clone());
        }
        let cell = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            match pending.get(&key) {
                Some(cell) => {
                    self.shared.fetch_add(1, Ordering::Relaxed);
                    cell.clone()
                }
                None => {
                    self.misses.fetch_add(1, Ordering::Relaxed);
                    let cell = Shared::default();
                    pending.insert(key.clone(), cell.clone());
                    cell
                }
            }
        };
        let done = Done {
            pending: &self.pending,
            key: &key,
            cell: &cell,
        };
        let outcome = cell
            .get_or_init(|| self.compute(&key, &state_key, bundle, execute))
            .await
            .clone();
        drop(done);
        outcome
    }

    /// Locks the stores.
    fn lock(&self) -> std::sync::MutexGuard<'_, Stores> {
        self.stores.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `bundle`, resuming from a verified snapshot, and keeps the
    /// result and the new snapshot within the budgets (Python `_compute`).
    async fn compute<F, Fut>(
        &self,
        key: &str,
        state_key: &str,
        bundle: &Value,
        execute: F,
    ) -> Result<Value, V1Error>
    where
        F: FnOnce(Value) -> Fut,
        Fut: Future<Output = Result<Value, V1Error>>,
    {
        let empty = Vec::new();
        let bars = bundle["bars"].as_array().unwrap_or(&empty);
        let mut prepared = bundle.clone();
        prepared["_checkpoint_enabled"] = json!(true);
        let state = self.lock().states.get(&state_key.to_owned()).cloned();
        let resumed = state.as_ref().filter(|state| {
            state.count < bars.len()
                && fingerprint(&bars[..state.count]) == state.prefix
                && history_identity(bundle, state.count, state.end_ms)
                    == (state.extra.clone(), state.periods.clone())
        });
        if let Some(state) = resumed {
            prepared["_checkpoint"] = json!(state.token);
        }
        let mut raw = execute(prepared).await?;
        let Some(fields) = raw.as_object_mut() else {
            return Err(V1Error::validation("script returned an invalid result"));
        };
        let token = fields.remove("_checkpoint");
        let evaluated = fields
            .remove("_evaluated_bars")
            .and_then(|count| count.as_u64())
            .unwrap_or(bars.len() as u64);
        self.evaluated_bars.fetch_add(evaluated, Ordering::Relaxed);
        if let Some(Value::String(token)) = token
            && self.tokens.size(&token) <= MAX_TOKEN_BYTES
            && bars.len() > 1
        {
            let count = bars.len() - 1;
            let last = &bars[count - 1];
            let end_ms = last
                .get("end_ms")
                .unwrap_or(&last["time_ms"])
                .as_i64()
                .unwrap_or(0);
            let (prefix, extra, periods) = match resumed {
                // Only the provisional last bar changed: the snapshot and
                // its verified identities stay valid as they are.
                Some(state) if state.count == count && state.token == token => (
                    state.prefix.clone(),
                    state.extra.clone(),
                    state.periods.clone(),
                ),
                _ => {
                    let (extra, periods) = history_identity(bundle, count, end_ms);
                    (fingerprint(&bars[..count]), extra, periods)
                }
            };
            let size = self.tokens.size(&token);
            let checkpoint = Checkpoint {
                token,
                count,
                prefix,
                end_ms,
                extra,
                periods,
            };
            let mut stores = self.lock();
            stores.states.insert(state_key.to_owned(), checkpoint, size);
            while stores.states.bytes() > self.checkpoint_bytes
                || stores.states.len() > self.max_checkpoints
            {
                stores.states.pop_oldest();
            }
        }
        let size = serde_json::to_vec(&raw).map_or(usize::MAX, |encoded| encoded.len());
        if size <= self.max_bytes {
            let mut stores = self.lock();
            stores.results.insert(key.to_owned(), raw.clone(), size);
            while stores.results.bytes() > self.max_bytes || stores.results.len() > MAX_RESULTS {
                stores.results.pop_oldest();
            }
        }
        Ok(raw)
    }
}

/// Removes a finished or abandoned run from the runs in flight.
struct Done<'a> {
    /// Runs in flight.
    pending: &'a Mutex<HashMap<String, Shared>>,
    /// Its key.
    key: &'a str,
    /// Its outcome.
    cell: &'a Shared,
}

impl Drop for Done<'_> {
    fn drop(&mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let finished = self.cell.initialized() || Arc::strong_count(self.cell) <= 2;
        if finished
            && pending
                .get(self.key)
                .is_some_and(|cell| Arc::ptr_eq(cell, self.cell))
        {
            pending.remove(self.key);
        }
    }
}

/// Returns the fields of `bundle` that identify a run besides market data
/// (Python `_settings`): everything but bars, auxiliary series and
/// periods, with the instrument's metadata read time `as_of_ms` left out,
/// since it changes on every request.
fn settings(bundle: &Value) -> Map<String, Value> {
    let mut settings: Map<String, Value> = bundle
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !DATA_FIELDS.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if let Some(Value::Object(instrument)) = settings.get_mut("instrument") {
        instrument.remove("as_of_ms");
    }
    settings
}

/// Returns the SHA-256 hex digest of `value`'s canonical JSON: object keys
/// are sorted (Python `_digest`).
fn digest(value: &Value) -> String {
    fingerprint(value)
}

/// Returns the SHA-256 hex digest of `value`'s JSON (Python `_fingerprint`).
fn fingerprint<T: serde::Serialize + ?Sized>(value: &T) -> String {
    let mut hasher = Sha256::new();
    // Writing JSON into a hasher cannot fail for JSON values.
    let _ = serde_json::to_writer(HashWriter(&mut hasher), value);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Feeds written bytes to a hasher.
struct HashWriter<'a>(&'a mut Sha256);

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Returns the fingerprints of the auxiliary bars closed by `end_ms` and of
/// the period bounds of the first `count` bars (Python
/// `_history_identity`).
fn history_identity(bundle: &Value, count: usize, end_ms: i64) -> (String, String) {
    let extra: BTreeMap<&String, Vec<&Value>> = bundle["extra_series"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(alias, bars)| {
            let closed = bars
                .as_array()
                .into_iter()
                .flatten()
                .filter(|bar| bar.get("end_ms").and_then(Value::as_i64).unwrap_or(0) <= end_ms)
                .collect();
            (alias, closed)
        })
        .collect();
    let periods: BTreeMap<&String, &[Value]> = bundle["periods"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, rows)| {
            let rows = rows
                .as_array()
                .map_or(&[][..], |rows| &rows[..count.min(rows.len())]);
            (name, rows)
        })
        .collect();
    (fingerprint(&extra), fingerprint(&periods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A two-bar indicator with auxiliary history (Python `_bundle`).
    fn bundle() -> Value {
        json!({
            "script_id": "test",
            "source_hash": "hash",
            "version": 1,
            "source": "trusted test fixture",
            "inputs": {"length": 2},
            "kind": "indicator",
            "instrument": {"instrument_id": "mock:perp:BTCUSD", "as_of_ms": 1},
            "commission_bps": 0.0,
            "bars": [
                {"time_ms": 0, "end_ms": 60, "close": 1},
                {"time_ms": 60, "end_ms": 120, "close": 2},
            ],
            "extra_series": {"daily": [{"time_ms": 0, "end_ms": 60, "close": 1}]},
            "periods": {"1d": [[0, 1440], [0, 1440]]},
        })
    }

    /// Records the bundles a fake runtime gets.
    #[derive(Default)]
    struct Calls(Mutex<Vec<Value>>);

    impl Calls {
        /// Records `bundle` and returns `result`.
        fn record(&self, bundle: Value, result: Value) -> Result<Value, V1Error> {
            self.0.lock().unwrap().push(bundle);
            Ok(result)
        }

        /// Returns the bundles.
        fn all(&self) -> Vec<Value> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Changed source, dependencies, identity, settings or data run again;
    /// the instrument's read time does not (Python
    /// `test_exact_keys_isolate_tenants_versions_parameters_and_dependencies`
    /// and `test_instrument_read_time_does_not_change_the_key`).
    #[tokio::test]
    async fn exact_keys_isolate_owners_sources_settings_and_data() {
        for changed in [
            "tenant",
            "source",
            "source_hash",
            "version",
            "inputs",
            "bars",
            "libraries",
            "commission_bps",
            "instrument",
            "as_of_ms",
        ] {
            let cache = ExecutionCache::tenant();
            let calls = Calls::default();
            let run = |owner: &'static str, body: Value| {
                let calls = &calls;
                let cache = &cache;
                async move {
                    cache
                        .run(owner, &body, |prepared| async move {
                            calls.record(prepared, json!({"plots": []}))
                        })
                        .await
                }
            };
            let body = bundle();
            assert_eq!(run("a", body.clone()).await.unwrap(), json!({"plots": []}));
            let mut updated = body.clone();
            match changed {
                "bars" => updated["bars"][0]["close"] = json!(9),
                "version" => updated["version"] = json!(2),
                "inputs" => updated["inputs"] = json!({"length": 3}),
                "libraries" => updated["libraries"] = json!({"math": {"version": 2}}),
                "commission_bps" => updated["commission_bps"] = json!(5.0),
                "instrument" => updated["instrument"]["instrument_id"] = json!("mock:perp:ETHUSD"),
                "as_of_ms" => updated["instrument"]["as_of_ms"] = json!(2),
                "tenant" => {}
                field => updated[field] = json!("different"),
            }
            let owner = if changed == "tenant" { "b" } else { "a" };
            run(owner, updated).await.unwrap();
            let expected = if changed == "as_of_ms" { 1 } else { 2 };
            assert_eq!(calls.all().len(), expected, "{changed}");
        }
    }

    /// Last-bar changes and appended bars resume; revised closed bars,
    /// revised auxiliary bars or periods and a moved window run from the
    /// first bar (Python `test_only_unchanged_historical_prefixes_resume`).
    #[tokio::test]
    async fn only_unchanged_historical_prefixes_resume() {
        for revision in [
            "last",
            "append",
            "old",
            "extra",
            "later_extra",
            "period",
            "window",
        ] {
            let cache = ExecutionCache::tenant();
            let calls = Calls::default();
            let output = json!({
                "plots": [],
                "_checkpoint": "opaque-not-a-valid-pickle",
                "_evaluated_bars": 2,
            });
            let body = bundle();
            let first = cache
                .run("a", &body, |prepared| async {
                    calls.record(prepared, output.clone())
                })
                .await
                .unwrap();
            assert_eq!(first, json!({"plots": []}));
            let mut updated = body.clone();
            match revision {
                "append" => {
                    updated["bars"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"time_ms": 120, "end_ms": 180, "close": 3}));
                    updated["periods"]["1d"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!([0, 1440]));
                }
                "last" => updated["bars"][1]["close"] = json!(9),
                "old" => updated["bars"][0]["close"] = json!(9),
                "extra" => updated["extra_series"]["daily"][0]["close"] = json!(9),
                "later_extra" => updated["extra_series"]["daily"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"time_ms": 60, "end_ms": 120, "close": 2})),
                "period" => updated["periods"]["1d"][0] = json!([-1, 1440]),
                _ => {
                    updated["bars"].as_array_mut().unwrap().remove(0);
                }
            }
            cache
                .run("a", &updated, |prepared| async {
                    calls.record(prepared, output.clone())
                })
                .await
                .unwrap();
            let calls = calls.all();
            assert_eq!(calls.len(), 2, "{revision}");
            assert_eq!(calls[0]["_checkpoint_enabled"], true);
            assert!(calls[0].get("_checkpoint").is_none());
            let resumed = calls[1].get("_checkpoint").is_some();
            assert_eq!(
                resumed,
                ["last", "append", "later_extra"].contains(&revision),
                "{revision}"
            );
            if resumed {
                assert_eq!(calls[1]["_checkpoint"], "opaque-not-a-valid-pickle");
            }
        }
    }

    /// Identical requests share one run even when a waiter goes away
    /// (Python `test_identical_waiters_share_work_despite_cancellation`).
    #[tokio::test]
    async fn identical_waiters_share_work_despite_cancellation() {
        let cache = Arc::new(ExecutionCache::tenant());
        let runs = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let spawn = || {
            let (cache, runs, release, started) = (
                cache.clone(),
                runs.clone(),
                release.clone(),
                started.clone(),
            );
            tokio::spawn(async move {
                cache
                    .run("a", &bundle(), |_| async move {
                        runs.fetch_add(1, Ordering::SeqCst);
                        started.notify_one();
                        release.notified().await;
                        Ok(json!({"plots": []}))
                    })
                    .await
            })
        };
        let first = spawn();
        started.notified().await;
        let second = spawn();
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        // The second waiter takes the run over.
        started.notified().await;
        release.notify_one();
        assert_eq!(second.await.unwrap().unwrap(), json!({"plots": []}));
        let third = cache
            .run("a", &bundle(), |_| async { Ok(json!({"other": 1})) })
            .await
            .unwrap();
        assert_eq!(third, json!({"plots": []}));
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().shared, 1);
        assert!(cache.pending.lock().unwrap().is_empty());
    }

    /// Waiters of one run share its result.
    #[tokio::test]
    async fn concurrent_waiters_run_once() {
        let cache = ExecutionCache::tenant();
        let runs = AtomicUsize::new(0);
        let body = bundle();
        let run = || {
            cache.run("a", &body, |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                Ok(json!({"plots": [1]}))
            })
        };
        let (a, b) = tokio::join!(run(), run());
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(cache.stats().shared, 1);
        assert!(cache.pending.lock().unwrap().is_empty());
    }

    /// Failures are not cached, and tiny budgets keep nothing (Python
    /// `test_failures_are_retryable_and_byte_budgets_evict`).
    #[tokio::test]
    async fn failures_are_retryable_and_byte_budgets_evict() {
        let cache = ExecutionCache::new(1, 1, 1, Tokens::Text);
        let attempts = AtomicUsize::new(0);
        let failed = cache
            .run("a", &bundle(), |_| async {
                attempts.fetch_add(1, Ordering::SeqCst);
                Err(V1Error::validation("boom"))
            })
            .await;
        assert_eq!(failed.unwrap_err().message(), "boom");
        for _ in 0..2 {
            cache
                .run("a", &bundle(), |_| async {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"plots": [], "_checkpoint": "token"}))
                })
                .await
                .unwrap();
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        let stores = cache.lock();
        assert!(stores.results.is_empty());
        assert!(stores.states.is_empty());
    }

    /// Count bounds evict the oldest results and snapshots (Python
    /// `test_entry_bounds_evict_old_results_and_snapshots`).
    #[tokio::test]
    async fn entry_bounds_evict_old_results_and_snapshots() {
        let cache = ExecutionCache::new(1_000_000, 1_000_000, 1, Tokens::Text);
        for length in 0..(MAX_RESULTS + 1) {
            let mut body = bundle();
            body["inputs"] = json!({"length": length});
            cache
                .run("a", &body, |_| async {
                    Ok(json!({"plots": [], "_checkpoint": "t"}))
                })
                .await
                .unwrap();
        }
        let stores = cache.lock();
        assert_eq!(stores.results.len(), MAX_RESULTS);
        assert_eq!(stores.states.len(), 1);
    }

    /// An unchanged provisional-bar snapshot keeps its identities, and
    /// base64 snapshots count by their state's size (Python
    /// `test_raw_snapshots_resume_and_unchanged_tokens_keep_identities`).
    #[tokio::test]
    async fn base64_snapshots_resume_and_count_their_state() {
        assert_eq!(Tokens::Base64.size("AAAA"), 3);
        assert_eq!(Tokens::Base64.size("AA=="), 1);
        assert_eq!(Tokens::Text.size("AA=="), 4);
        let cache = ExecutionCache::new(1_000_000, 4, 4, Tokens::Base64);
        let calls = Calls::default();
        let output = json!({"plots": [], "_checkpoint": "AAAA", "_evaluated_bars": 1});
        let mut body = bundle();
        for close in [2, 3, 4] {
            body["bars"][1]["close"] = json!(close);
            cache
                .run("a", &body, |prepared| async {
                    calls.record(prepared, output.clone())
                })
                .await
                .unwrap();
        }
        let calls = calls.all();
        assert!(calls[0].get("_checkpoint").is_none());
        assert_eq!(calls[1]["_checkpoint"], "AAAA");
        assert_eq!(calls[2]["_checkpoint"], "AAAA");
        assert_eq!(cache.stats().evaluated_bars, 3);
        assert_eq!(cache.lock().states.bytes(), 3);
    }

    /// The map evicts by use, not by insertion.
    #[test]
    fn lru_evicts_the_least_recently_used() {
        let mut lru = Lru::default();
        lru.insert("a", 1, 1);
        lru.insert("b", 2, 1);
        assert_eq!(lru.get(&"a"), Some(&1));
        assert_eq!(lru.pop_oldest(), Some(("b", 2)));
        lru.insert("a", 3, 5);
        assert_eq!(lru.bytes(), 5);
        assert_eq!(lru.remove(&"a"), Some(3));
        assert!(lru.is_empty());
    }
}
