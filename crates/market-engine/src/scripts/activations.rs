// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Strategy activations: a port of the Python service's
//! `scripts/activations.py`. An activation evaluates a catalog strategy, or
//! a pinned tenant strategy version when the Docker runtime is enabled, on
//! closed bars every `JOSEPH_STRATEGY_INTERVAL_S`, records the signals of
//! orders queued on the newest closed bar and queues their deliveries (the
//! tenant's UI stream and subscriptions on the activation's channels; the
//! Execution service for PAPER and SHADOW entries). Rows live in the Python service's `strategy_activations`
//! table with the same JSON bodies and compare-and-swap updates.
//!
//! A pass commits each activation once, in one transaction: its new
//! signals, their deliveries and its checkpoints, only while the row is
//! still the body read before the pass. A pause, resume, change or delete
//! meanwhile discards the pass, and a deleted or changed activation is not
//! evaluated on its remaining instruments. Passes start on a fixed cadence,
//! and one activation's failure (even a panic) never stops the others.

use super::{
    ScriptsHost, duration_ms, ids_hex,
    models::{
        ScriptResult, ScriptRun, check_inputs_size, parse_tf, valid_instrument_id, valid_script_ref,
    },
    require_write, signals,
};
use crate::api::{V1, auth::Principal, error::V1Error};
use axum::http::StatusCode;
use futures_util::FutureExt;
use joseph_market_store::{BodyRow, BodyStore, BodyTable, SignalCommit, SignalRow, SqlStore};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, Visitor},
    ser::SerializeMap,
};
use serde_json::{Map, Value};
use std::{
    fmt,
    future::Future,
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, Instant},
};

/// Channels an activation may notify.
const NOTIFY_CHANNELS: [&str; 7] = [
    "UI", "TELEGRAM", "WHATSAPP", "WEB_PUSH", "LINE", "EMAIL", "WEBHOOK",
];
/// Error of an activation whose pinned catalog code is no longer installed.
const CHANGED: &str = "the strategy's installed code changed since activation; create a new \
                       activation to adopt it";
/// Start of the `last_error` of an instrument whose newest bar was stale.
pub const STALE_PREFIX: &str = "skipped the stale bar";

/// Describes a newest bar closed at `close_ms` that the pass evaluated
/// `age_ms` after its close, later than `window_ms` (Python
/// `stale_error`).
pub fn stale_error(close_ms: i64, age_ms: i64, window_ms: i64) -> String {
    format!(
        "{STALE_PREFIX} closed at {close_ms}: evaluated {age_ms} ms after its close, later than \
         {window_ms} ms; no signal was sent"
    )
}

/// Returns when the pass after one that started at `started` begins, on
/// a fixed cadence of `interval` (Python `next_pass_at`): the next slot
/// after `now`, skipping slots a long pass overran.
pub fn next_pass_at(started: Instant, interval: Duration, now: Instant) -> Instant {
    let elapsed = now.saturating_duration_since(started);
    let interval = interval.max(Duration::from_millis(1));
    let missed = (elapsed.as_nanos() / interval.as_nanos()) as u32;
    started + interval * (missed + 1)
}

/// Evaluation progress of one activated instrument.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct InstrumentStatus {
    /// Newest bar close already turned into signals or skipped.
    pub last_processed_ms: i64,
    /// Last evaluation error, None after a clean pass.
    #[serde(default)]
    pub last_error: Option<String>,
}

/// Progress per instrument, in activation order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Instruments(pub Vec<(String, InstrumentStatus)>);

impl Instruments {
    /// Returns the status of `id`, inserting `fresh` when missing.
    fn entry(&mut self, id: &str, fresh: InstrumentStatus) -> &mut InstrumentStatus {
        let index = match self.0.iter().position(|(key, _)| key == id) {
            Some(index) => index,
            None => {
                self.0.push((id.to_owned(), fresh));
                self.0.len() - 1
            }
        };
        &mut self.0[index].1
    }
}

impl Serialize for Instruments {
    /// Writes the statuses as a JSON object in order.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, status) in &self.0 {
            map.serialize_entry(key, status)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Instruments {
    /// Reads a JSON object keeping its key order.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Ordered map visitor.
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Instruments;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object of instrument statuses")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Instruments, A::Error> {
                let mut rows = Vec::new();
                while let Some(entry) = access.next_entry::<String, InstrumentStatus>()? {
                    rows.push(entry);
                }
                Ok(Instruments(rows))
            }
        }
        deserializer.deserialize_map(Ordered)
    }
}

/// Default activation mode.
fn alert_only() -> String {
    "ALERT_ONLY".into()
}

/// Default notification channels.
fn ui_only() -> Vec<String> {
    vec!["UI".into()]
}

/// Default bars per pass.
fn default_history() -> i64 {
    500
}

/// A request to evaluate a strategy live (Python `StrategyActivationInput`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyActivationInput {
    /// Strategy reference.
    pub script_id: String,
    /// Tenant version to pin; ignored for catalog strategies.
    #[serde(default)]
    pub version: Option<i64>,
    /// One to twenty instruments.
    pub instrument_ids: Vec<String>,
    /// Signal timeframe token.
    pub tf: String,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// `ALERT_ONLY`, `PAPER`, `SHADOW` or the refused `AUTO_LIVE`.
    #[serde(default = "alert_only")]
    pub mode: String,
    /// Notification channels.
    #[serde(default = "ui_only")]
    pub channels: Vec<String>,
    /// Closed bars evaluated per pass, 50 to 2,000.
    #[serde(default = "default_history")]
    pub history_bars: i64,
}

impl StrategyActivationInput {
    /// Applies the Python model's field constraints.
    fn validate(&self) -> Result<(), V1Error> {
        let invalid = |field: &str, message: &str| {
            Err(V1Error::validation("The request is invalid.").with_field(field, message))
        };
        if !valid_script_ref(&self.script_id) {
            return invalid("body.script_id", "String should match pattern");
        }
        if self.version.is_some_and(|version| version < 1) {
            return invalid("body.version", "Input should be greater than or equal to 1");
        }
        if !(1..=20).contains(&self.instrument_ids.len()) {
            return invalid("body.instrument_ids", "List should have 1 to 20 items");
        }
        if !self.instrument_ids.iter().all(|id| valid_instrument_id(id)) {
            return invalid("body.instrument_ids", "String should match pattern");
        }
        if !["ALERT_ONLY", "PAPER", "SHADOW", "AUTO_LIVE"].contains(&self.mode.as_str()) {
            return invalid(
                "body.mode",
                "Input should be 'ALERT_ONLY', 'PAPER', 'SHADOW' or 'AUTO_LIVE'",
            );
        }
        if self.channels.len() > 8 {
            return invalid("body.channels", "List should have at most 8 items");
        }
        // Inclusive: 50 bars is the smallest warmup, as in Python.
        if !(50..=2_000).contains(&self.history_bars) {
            return invalid("body.history_bars", "Input should be between 50 and 2000");
        }
        check_inputs_size(&self.inputs)?;
        parse_tf(&self.tf, "body.tf").map(|_| ())
    }
}

/// A persisted activation (Python `StrategyActivation`), in the model's
/// field order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyActivation {
    /// Strategy reference.
    pub script_id: String,
    /// Pinned tenant version, or 0 for catalog strategies.
    #[serde(default)]
    pub version: i64,
    /// Activated instruments.
    pub instrument_ids: Vec<String>,
    /// Signal timeframe token.
    pub tf: String,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Mode.
    #[serde(default = "alert_only")]
    pub mode: String,
    /// Notification channels.
    #[serde(default = "ui_only")]
    pub channels: Vec<String>,
    /// Closed bars per pass.
    #[serde(default = "default_history")]
    pub history_bars: i64,
    /// Opaque id.
    pub activation_id: String,
    /// Strategy title.
    pub name: String,
    /// Pinned source identity.
    pub source_hash: String,
    /// Identity execution deployments bind.
    pub strategy_version_id: String,
    /// `ACTIVE` or `PAUSED`.
    pub state: String,
    /// Creation time.
    pub created_at_ms: i64,
    /// Last configuration or state change.
    pub updated_at_ms: i64,
    /// Last evaluation pass.
    #[serde(default)]
    pub last_checked_ms: Option<i64>,
    /// Activation-wide error.
    #[serde(default)]
    pub last_error: Option<String>,
    /// New signals recorded.
    #[serde(default)]
    pub emitted: i64,
    /// Progress per instrument.
    #[serde(default)]
    pub instruments: Instruments,
}

impl StrategyActivation {
    /// Returns the stored row of this activation for `tenant_id`.
    fn row(&self, tenant_id: &str) -> BodyRow {
        BodyRow {
            tenant_id: tenant_id.to_owned(),
            id: self.activation_id.clone(),
            tag: self.state.clone(),
            body: serde_json::to_string(self).unwrap_or_default(),
        }
    }

    /// Returns the request fields, to revalidate on resume.
    fn input(&self) -> StrategyActivationInput {
        StrategyActivationInput {
            script_id: self.script_id.clone(),
            version: (self.version != 0).then_some(self.version),
            instrument_ids: self.instrument_ids.clone(),
            tf: self.tf.clone(),
            inputs: self.inputs.clone(),
            mode: self.mode.clone(),
            channels: self.channels.clone(),
            history_bars: self.history_bars,
        }
    }
}

/// Truncates `text` to `limit` characters.
fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns the store of `host`, or 422 `UNSUPPORTED` without a database.
pub fn store(host: &ScriptsHost) -> Result<&Arc<SqlStore>, V1Error> {
    host.store.as_ref().ok_or_else(|| {
        V1Error::unsupported("strategy activations need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Maps a store failure to a 500 `INTERNAL` error.
pub fn internal(err: impl fmt::Display) -> V1Error {
    eprintln!("activation store failed: {err}");
    V1Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An internal error occurred.",
        true,
    )
}

/// Whether PAPER/SHADOW entries are forwarded to the Execution service.
pub fn forwarding(host: &ScriptsHost) -> bool {
    host.settings.forward_signals && host.settings.service_token.is_some()
}

/// Validates an activation `request` of `principal` and resolves its
/// strategy (Python `_check`).
async fn check<'a>(
    host: &'a ScriptsHost,
    principal: &Principal,
    request: &StrategyActivationInput,
) -> Result<super::Resolved<'a>, V1Error> {
    require_write(principal)?;
    if request.mode == "AUTO_LIVE" {
        return Err(V1Error::new(
            StatusCode::CONFLICT,
            "TRADE_MODE_DISABLED",
            "AUTO_LIVE cannot be activated from the market engine. Create an execution-engine \
             deployment for one account with limits, then give explicit scoped consent; live \
             trading is disabled by default.",
            false,
        ));
    }
    let mut unknown: Vec<&str> = request
        .channels
        .iter()
        .map(String::as_str)
        .filter(|channel| !NOTIFY_CHANNELS.contains(channel))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        unknown.dedup();
        let listed: Vec<String> = unknown.iter().map(|name| format!("'{name}'")).collect();
        return Err(V1Error::validation(format!(
            "unknown notification channels: [{}]",
            listed.join(", ")
        )));
    }
    let mut distinct = request.instrument_ids.clone();
    distinct.sort();
    distinct.dedup();
    if distinct.len() != request.instrument_ids.len() {
        return Err(V1Error::validation("instruments must be distinct"));
    }
    for instrument_id in &request.instrument_ids {
        if instrument_id.split(':').nth(1) == Some("rate") {
            return Err(V1Error::validation(format!(
                "{instrument_id} is a published rate series, not a tradable instrument; trade \
                 a bond ETF instead"
            )));
        }
    }
    let entry = host
        .resolve(&principal.tenant_id, &request.script_id, request.version)
        .await?;
    if entry.kind != "strategy" {
        return Err(V1Error::validation(
            "only Strategy scripts can be activated",
        ));
    }
    if !host.runnable(&entry) {
        return Err(V1Error::unsupported(
            "tenant strategies need JOSEPH_SCRIPT_RUNTIME=docker and the runner image; see README",
        ));
    }
    Ok(entry)
}

/// Reads activation `id` of `tenant_id`: its body and exact stored text.
async fn read(
    host: &ScriptsHost,
    tenant_id: &str,
    id: &str,
) -> Result<(StrategyActivation, String), V1Error> {
    let row = store(host)?
        .body(BodyTable::Activations, tenant_id, id)
        .await
        .map_err(internal)?
        .ok_or_else(|| V1Error::not_found(format!("strategy activation {id} not found")))?;
    let activation = serde_json::from_str(&row.body).map_err(internal)?;
    Ok((activation, row.body))
}

/// Returns activation `id` of `principal` (404 when absent).
pub async fn get(
    host: &ScriptsHost,
    principal: &Principal,
    id: &str,
) -> Result<StrategyActivation, V1Error> {
    Ok(read(host, &principal.tenant_id, id).await?.0)
}

/// Lists the activations of `principal`, newest first.
pub async fn list(
    host: &ScriptsHost,
    principal: &Principal,
) -> Result<Vec<StrategyActivation>, V1Error> {
    let rows = store(host)?
        .bodies(BodyTable::Activations, Some(&principal.tenant_id), None)
        .await
        .map_err(internal)?;
    let mut found: Vec<StrategyActivation> = rows
        .iter()
        .map(|row| serde_json::from_str(&row.body).map_err(internal))
        .collect::<Result<_, _>>()?;
    found.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.activation_id.cmp(&b.activation_id))
    });
    Ok(found)
}

/// Creates an ACTIVE activation from the next closed bar on (Python
/// `create`).
pub async fn create(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    body: &[u8],
) -> Result<StrategyActivation, V1Error> {
    let mut request: StrategyActivationInput = super::models::parse_body(body)?;
    request.validate()?;
    request
        .inputs
        .values_mut()
        .for_each(super::models::normalize_numbers);
    let entry = check(host, principal, &request).await?;
    let store = store(host)?;
    let now = v1.clock.now_ms() as i64;
    let activation = StrategyActivation {
        script_id: request.script_id.clone(),
        version: entry.version,
        instrument_ids: request.instrument_ids.clone(),
        tf: request.tf.clone(),
        inputs: request.inputs.clone(),
        mode: request.mode.clone(),
        channels: request.channels.clone(),
        history_bars: request.history_bars,
        activation_id: format!("act-{}", ids_hex(20)),
        name: entry.name.clone(),
        source_hash: entry.source_hash.clone(),
        strategy_version_id: entry.strategy_version_id(),
        state: "ACTIVE".into(),
        created_at_ms: now,
        updated_at_ms: now,
        last_checked_ms: None,
        last_error: None,
        emitted: 0,
        instruments: Instruments(
            request
                .instrument_ids
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        InstrumentStatus {
                            last_processed_ms: now,
                            last_error: None,
                        },
                    )
                })
                .collect(),
        ),
    };
    store
        .insert_body(
            BodyTable::Activations,
            &activation.row(&principal.tenant_id),
        )
        .await
        .map_err(internal)?;
    Ok(activation)
}

/// Pauses or resumes activation `id` (Python `set_state`): resuming moves
/// every checkpoint to now, so bars closed while paused never signal.
pub async fn set_state(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    id: &str,
    state: &str,
) -> Result<StrategyActivation, V1Error> {
    require_write(principal)?;
    let (previous, text) = read(host, &principal.tenant_id, id).await?;
    if previous.state == state {
        return Ok(previous);
    }
    let now = v1.clock.now_ms() as i64;
    let mut activation = previous.clone();
    activation.state = state.to_owned();
    activation.updated_at_ms = now;
    if state == "ACTIVE" {
        let input = previous.input();
        input.validate()?;
        let entry = check(host, principal, &input).await?;
        if entry.source_hash != previous.source_hash {
            return Err(V1Error::conflict(CHANGED));
        }
        activation.last_error = None;
        activation.instruments = Instruments(
            activation
                .instrument_ids
                .iter()
                .map(|key| {
                    (
                        key.clone(),
                        InstrumentStatus {
                            last_processed_ms: now,
                            last_error: None,
                        },
                    )
                })
                .collect(),
        );
    }
    let replaced = store(host)?
        .replace_body(
            BodyTable::Activations,
            &activation.row(&principal.tenant_id),
            &text,
        )
        .await
        .map_err(internal)?;
    if !replaced {
        return Err(V1Error::conflict(
            "activation changed concurrently; reload and retry",
        ));
    }
    Ok(activation)
}

/// Deletes activation `id`; its signals stay in the history.
pub async fn delete(host: &ScriptsHost, principal: &Principal, id: &str) -> Result<(), V1Error> {
    require_write(principal)?;
    read(host, &principal.tenant_id, id).await?;
    store(host)?
        .delete_body(BodyTable::Activations, &principal.tenant_id, id)
        .await
        .map_err(internal)?;
    Ok(())
}

/// Evaluates one ACTIVE `activation` of `tenant_id` read as `text`, records
/// its new signals and queues their deliveries (Python `evaluate`).
/// Returns the number of new signals.
async fn evaluate(
    v1: &V1,
    host: &ScriptsHost,
    store: &SqlStore,
    tenant_id: &str,
    activation: StrategyActivation,
    text: &str,
) -> usize {
    let mut current = activation;
    let now = v1.clock.now_ms() as i64;
    current.last_checked_ms = Some(now);
    let pinned = (current.version != 0).then_some(current.version);
    current.last_error = match host.resolve(tenant_id, &current.script_id, pinned).await {
        Ok(entry) if entry.source_hash != current.source_hash => Some(CHANGED.to_owned()),
        Ok(_) => None,
        Err(err) => Some(clip(err.message(), 400)),
    };
    if current.last_error.is_some() {
        let _ = store
            .replace_body(BodyTable::Activations, &current.row(tenant_id), text)
            .await;
        return 0;
    }
    let tf = parse_tf(&current.tf, "tf").ok();
    let (script_id, token, inputs) = (
        current.script_id.clone(),
        current.tf.clone(),
        current.inputs.clone(),
    );
    let limit = u64::try_from(current.history_bars).unwrap_or(500);
    let run = |instrument_id: String| {
        let request = ScriptRun {
            version: pinned.and_then(|version| u64::try_from(version).ok()),
            instrument_id,
            tf: token.clone(),
            limit,
            from_ms: None,
            to_ms: None,
            window_from_ms: None,
            include_open: false,
            inputs: inputs.clone(),
            initial_equity: 10_000.0,
            commission_bps: 0.0,
            slippage_bps: 0.0,
            currency_rates: None,
            benchmark_instrument: None,
            strategy_properties: None,
            persist: false,
        };
        let script_id = &script_id;
        async move {
            match tf {
                Some(tf) => host.run(v1, tenant_id, script_id, &request, tf, None).await,
                None => Err(V1Error::validation("unsupported timeframe")),
            }
        }
    };
    let pass = Pass {
        store,
        tenant_id,
        text,
        now,
        tf,
        forward: forwarding(host),
    };
    pass.run(current, run).await
}

/// One evaluation pass of an activation, apart from running the strategy.
pub struct Pass<'a> {
    /// Activation store.
    pub store: &'a SqlStore,
    /// Owner.
    pub tenant_id: &'a str,
    /// Stored body read before the pass.
    pub text: &'a str,
    /// Evaluation time.
    pub now: i64,
    /// Signal timeframe.
    pub tf: Option<joseph_contracts::Timeframe>,
    /// Whether PAPER/SHADOW entries are forwarded to Execution.
    pub forward: bool,
}

impl Pass<'_> {
    /// Evaluates `current` on each instrument with `run` (the strategy on
    /// that instrument's closed bars), then commits the new signals, their
    /// deliveries and the checkpoints at once (Python `evaluate` and
    /// `_commit`). Stops before an instrument once the stored body is no
    /// longer the one read. Returns the number of new signals.
    pub async fn run<F, Fut>(&self, mut current: StrategyActivation, run: F) -> usize
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<ScriptResult, V1Error>>,
    {
        let (store, tenant_id, text, now, tf) =
            (self.store, self.tenant_id, self.text, self.now, self.tf);
        let mut found = Vec::new();
        for instrument_id in current.instrument_ids.clone() {
            match store
                .body(BodyTable::Activations, tenant_id, &current.activation_id)
                .await
            {
                Ok(Some(row)) if row.body == text => {}
                Ok(_) => {
                    eprintln!(
                        "activation {} changed during evaluation; pass stopped",
                        current.activation_id
                    );
                    return 0;
                }
                Err(err) => {
                    eprintln!("activation store failed: {err}");
                    return 0;
                }
            }
            let outcome = run(instrument_id.clone()).await;
            let status = current.instruments.entry(
                &instrument_id,
                InstrumentStatus {
                    last_processed_ms: now,
                    last_error: None,
                },
            );
            let result = match outcome {
                Ok(result) => result,
                Err(err) => {
                    status.last_error = Some(clip(err.message(), 400));
                    continue;
                }
            };
            let newest = result
                .bar_closes
                .values()
                .copied()
                .max()
                .unwrap_or(status.last_processed_ms);
            if newest <= status.last_processed_ms {
                // A stale-bar notice stays until the next bar is evaluated.
                if !status
                    .last_error
                    .as_deref()
                    .is_some_and(|error| error.starts_with(STALE_PREFIX))
                {
                    status.last_error = None;
                }
                continue;
            }
            status.last_error = None;
            let window = tf.map_or(0, |tf| 2 * duration_ms(tf) as i64).max(120_000);
            status.last_processed_ms = newest;
            if now - newest > window {
                status.last_error = Some(stale_error(newest, now - newest, window));
                continue;
            }
            found.extend(signals::build_signals(
                &current,
                tenant_id,
                &instrument_id,
                &result,
                now as u64,
            ));
        }
        let channels = current.channels.iter().cloned().collect();
        let mut commits = Vec::with_capacity(found.len());
        for signal in &found {
            let Ok(row) = SignalRow::from_contract(signal.clone()) else {
                continue;
            };
            let deliveries =
                crate::alerts::route_signal(store, signal, &channels, now as u64, self.forward)
                    .await;
            commits.push(SignalCommit {
                signal: row,
                deliveries,
            });
        }
        let emitted = current.emitted;
        let after = |created: usize| {
            let mut next = current.clone();
            next.emitted = emitted + created as i64;
            next.row(tenant_id)
        };
        match store
            .commit_evaluation(BodyTable::Activations, text, &commits, &after)
            .await
        {
            Ok(Some(created)) => created.len(),
            Ok(None) => {
                eprintln!(
                    "activation {} changed during evaluation; pass discarded",
                    current.activation_id
                );
                0
            }
            Err(err) => {
                eprintln!("activation store failed: {err}");
                0
            }
        }
    }
}

/// Runs `pass` on every item and sums its results, isolating each item:
/// one whose pass panics is logged and skipped, and the others still run.
pub async fn isolated<T, F, Fut>(items: Vec<T>, pass: F) -> usize
where
    T: fmt::Display + Clone,
    F: Fn(T) -> Fut,
    Fut: Future<Output = usize>,
{
    let mut count = 0;
    for item in items {
        match AssertUnwindSafe(pass(item.clone())).catch_unwind().await {
            Ok(found) => count += found,
            Err(_) => eprintln!("strategy activation {item} failed; the pass goes on"),
        }
    }
    count
}

/// Evaluates every ACTIVE activation once, tenant by tenant (Python
/// `run_once`). Returns the number of new signals.
pub async fn run_once(v1: &V1) -> usize {
    let Some(host) = v1.scripts.as_ref() else {
        return 0;
    };
    let Some(store) = host.store.as_ref() else {
        return 0;
    };
    let rows = match store
        .bodies(BodyTable::Activations, None, Some("ACTIVE"))
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("strategy activation pass failed: {err}");
            return 0;
        }
    };
    let rows: Vec<Row> = rows.into_iter().map(Row).collect();
    isolated(rows, |Row(row)| async move {
        let Ok(activation) = serde_json::from_str::<StrategyActivation>(&row.body) else {
            eprintln!("activation {} has an unreadable body", row.id);
            return 0;
        };
        evaluate(v1, host, store, &row.tenant_id, activation, &row.body).await
    })
    .await
}

/// An activation row, named by its owner and id in logs.
#[derive(Clone)]
struct Row(BodyRow);

impl fmt::Display for Row {
    /// Writes `tenant/activation`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.0.tenant_id, self.0.id)
    }
}

/// Runs the activation loop of `v1` when enabled: passes start every
/// strategy interval, however long a pass takes.
pub fn spawn_loop(v1: Arc<V1>) {
    let Some(settings) = v1.scripts.as_ref().map(|host| host.settings.clone()) else {
        return;
    };
    if !settings.activations_enabled || v1.scripts.as_ref().is_none_or(|host| host.store.is_none())
    {
        return;
    }
    tokio::spawn(async move {
        loop {
            let started = Instant::now();
            run_once(&v1).await;
            let next = next_pass_at(started, settings.strategy_interval, Instant::now());
            tokio::time::sleep_until(next.into()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_market_store::{AlertOutbox, SignalFilter, SignalStore};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Close of the newest bar the stub strategy evaluates.
    const CLOSE_MS: i64 = 120_000;

    /// Stores an ACTIVE PAPER activation on `instruments`; returns it and
    /// its stored text.
    async fn stored(store: &SqlStore, instruments: &[&str]) -> (StrategyActivation, String) {
        let statuses: Map<String, Value> = instruments
            .iter()
            .map(|id| ((*id).to_owned(), json!({"last_processed_ms": 0})))
            .collect();
        let activation: StrategyActivation = serde_json::from_value(json!({
            "script_id": "builtin:x", "instrument_ids": instruments, "tf": "1m",
            "mode": "PAPER", "activation_id": "act-1", "name": "X", "source_hash": "h",
            "strategy_version_id": "builtin:x:vh", "state": "ACTIVE",
            "created_at_ms": 0, "updated_at_ms": 0, "instruments": statuses,
        }))
        .unwrap();
        let row = activation.row("t1");
        store
            .insert_body(BodyTable::Activations, &row)
            .await
            .unwrap();
        (activation, row.body)
    }

    /// Returns a result whose newest closed bar queued a long entry.
    fn entry() -> ScriptResult {
        serde_json::from_value(json!({
            "script_id": "builtin:x", "version": 0, "kind": "strategy",
            "source_hash": "h", "instrument_id": "mock:perp:BTCUSD", "tf": "1m",
            "bars_count": 1, "feed_state": "DEMO", "data_source": "mock",
            "complete": true, "overlay": true, "plots": [], "fills": [],
            "equity_curve": [], "metrics": {},
            "orders": [{"time_ms": 60_000, "action": "long", "quantity": 1.0,
                "reference": 100.0, "status": "pending"}],
            "bar_closes": {"60000": CLOSE_MS},
        }))
        .unwrap()
    }

    /// Returns an in-memory store.
    async fn memory() -> SqlStore {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        store
    }

    /// Returns the pass of `text` at `now`.
    fn pass<'a>(store: &'a SqlStore, text: &'a str, now: i64) -> Pass<'a> {
        Pass {
            store,
            tenant_id: "t1",
            text,
            now,
            tf: Some(joseph_contracts::Timeframe::Minute),
            forward: true,
        }
    }

    /// Counts the stored signals and the due deliveries.
    async fn stored_counts(store: &SqlStore) -> (usize, usize) {
        let all = SignalFilter {
            limit: 10,
            ..SignalFilter::default()
        };
        let signals = store.query("t1", &all).await.unwrap().len();
        let deliveries = store.due(i64::MAX as u64 / 2, 10, 0).await.unwrap().len();
        (signals, deliveries)
    }

    /// Records a fresh entry with its UI and Execution deliveries.
    #[tokio::test]
    async fn a_pass_commits_signals_with_their_deliveries() {
        let store = memory().await;
        let (activation, text) = stored(&store, &["mock:perp:BTCUSD"]).await;
        let created = pass(&store, &text, CLOSE_MS)
            .run(activation, |_| async { Ok(entry()) })
            .await;
        assert_eq!(created, 1);
        assert_eq!(stored_counts(&store).await, (1, 2));
        let row = store
            .body(BodyTable::Activations, "t1", "act-1")
            .await
            .unwrap()
            .unwrap();
        let after: StrategyActivation = serde_json::from_str(&row.body).unwrap();
        assert_eq!(after.emitted, 1);
    }

    /// Discards the pass of an activation paused while it ran.
    #[tokio::test]
    async fn a_pause_during_the_pass_discards_its_signals() {
        let store = memory().await;
        let (activation, text) = stored(&store, &["mock:perp:BTCUSD"]).await;
        let mut paused = activation.clone();
        paused.state = "PAUSED".into();
        let created = pass(&store, &text, CLOSE_MS)
            .run(activation, |_| async {
                store
                    .replace_body(BodyTable::Activations, &paused.row("t1"), &text)
                    .await
                    .unwrap();
                Ok(entry())
            })
            .await;
        assert_eq!(created, 0);
        assert_eq!(stored_counts(&store).await, (0, 0));
    }

    /// Stops a pass whose activation was deleted before its next instrument.
    #[tokio::test]
    async fn deleting_an_activation_stops_its_running_pass() {
        let store = memory().await;
        let (activation, text) = stored(&store, &["mock:perp:BTCUSD", "mock:perp:ETHUSD"]).await;
        let runs = AtomicUsize::new(0);
        let created = pass(&store, &text, CLOSE_MS)
            .run(activation, |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                store
                    .delete_body(BodyTable::Activations, "t1", "act-1")
                    .await
                    .unwrap();
                Ok(entry())
            })
            .await;
        assert_eq!((created, runs.load(Ordering::SeqCst)), (0, 1));
        assert_eq!(stored_counts(&store).await, (0, 0));
    }

    /// Moves the checkpoint past a stale bar and says so in last_error.
    #[tokio::test]
    async fn a_skipped_stale_bar_is_reported() {
        let store = memory().await;
        let (activation, text) = stored(&store, &["mock:perp:BTCUSD"]).await;
        let late = CLOSE_MS + 3_600_000;
        let created = pass(&store, &text, late)
            .run(activation, |_| async { Ok(entry()) })
            .await;
        assert_eq!(created, 0);
        let row = store
            .body(BodyTable::Activations, "t1", "act-1")
            .await
            .unwrap()
            .unwrap();
        let after: StrategyActivation = serde_json::from_str(&row.body).unwrap();
        let status = &after.instruments.0[0].1;
        assert_eq!(status.last_processed_ms, CLOSE_MS);
        assert!(
            status
                .last_error
                .as_deref()
                .is_some_and(|error| error.starts_with(STALE_PREFIX))
        );
        let created = pass(&store, &row.body, late + 1)
            .run(after, |_| async { Ok(entry()) })
            .await;
        assert_eq!(created, 0);
        let kept = store
            .body(BodyTable::Activations, "t1", "act-1")
            .await
            .unwrap()
            .unwrap();
        assert!(kept.body.contains(STALE_PREFIX));
    }

    /// Returns a request for history `bars`.
    fn request(bars: i64) -> StrategyActivationInput {
        StrategyActivationInput {
            script_id: "builtin:x".into(),
            version: None,
            instrument_ids: vec!["mock:perp:BTCUSD".into()],
            tf: "1m".into(),
            inputs: Map::new(),
            mode: "PAPER".into(),
            channels: vec!["UI".into()],
            history_bars: bars,
        }
    }

    /// Accepts the 50-bar warmup minimum and refuses 49.
    #[test]
    fn history_bars_accepts_the_warmup_minimum() {
        assert!(request(50).validate().is_ok());
        let refused = request(49).validate().unwrap_err();
        assert_eq!(refused.code(), "VALIDATION_FAILED");
    }

    /// Starts passes on a fixed cadence, skipping overrun slots.
    #[test]
    fn passes_start_on_a_fixed_cadence() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let at = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(next_pass_at(start, 10 * second, at(3_000)), at(10_000));
        assert_eq!(next_pass_at(start, 10 * second, at(10_000)), at(20_000));
        assert_eq!(next_pass_at(start, 10 * second, at(25_000)), at(30_000));
    }

    /// Isolates a panicking activation; the others still count.
    #[tokio::test]
    async fn one_failing_activation_does_not_stop_the_pass() {
        let count = isolated(vec![1_usize, 2, 3], |item| async move {
            assert_ne!(item, 2, "activation 2 fails");
            item
        })
        .await;
        assert_eq!(count, 4);
    }

    /// Names a skipped stale bar.
    #[test]
    fn describes_a_stale_bar() {
        let text = stale_error(120_000, 3_600_000, 120_000);
        assert!(text.starts_with(STALE_PREFIX));
        assert!(text.contains("120000") && text.contains("3600000"));
    }
}
