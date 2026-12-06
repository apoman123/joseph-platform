// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Strategy activations: a port of the Python service's
//! `scripts/activations.py`. An activation evaluates a catalog strategy on
//! closed bars every `JOSEPH_STRATEGY_INTERVAL_S`, records the signals of
//! orders queued on the newest closed bar and queues their deliveries (the
//! tenant's UI stream; the Execution service for PAPER and SHADOW
//! entries). Rows live in the Python service's `strategy_activations`
//! table with the same JSON bodies and compare-and-swap updates.

use super::{
    ScriptsHost, duration_ms, ids_hex,
    models::{ScriptRun, check_inputs_size, parse_tf, valid_instrument_id, valid_script_ref},
    require_write, signals,
};
use crate::api::{V1, auth::Principal, error::V1Error};
use axum::http::StatusCode;
use joseph_market_store::{
    AlertOutbox, BodyRow, BodyStore, BodyTable, SignalRow, SignalStore, SqlStore,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, Visitor},
    ser::SerializeMap,
};
use serde_json::{Map, Value};
use std::{fmt, sync::Arc};

/// Channels an activation may notify.
const NOTIFY_CHANNELS: [&str; 7] = [
    "UI", "TELEGRAM", "WHATSAPP", "WEB_PUSH", "LINE", "EMAIL", "WEBHOOK",
];
/// Error of an activation whose pinned catalog code is no longer installed.
const CHANGED: &str = "the strategy's installed code changed since activation; create a new \
                       activation to adopt it";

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
fn check<'a>(
    host: &'a ScriptsHost,
    principal: &Principal,
    request: &StrategyActivationInput,
) -> Result<&'a super::catalog::CatalogEntry, V1Error> {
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
    let entry = host.resolve(&request.script_id)?;
    if entry.kind != "strategy" {
        return Err(V1Error::validation(
            "only Strategy scripts can be activated",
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
    let entry = check(host, principal, &request)?;
    let store = store(host)?;
    let now = v1.clock.now_ms() as i64;
    let activation = StrategyActivation {
        script_id: request.script_id.clone(),
        version: 0,
        instrument_ids: request.instrument_ids.clone(),
        tf: request.tf.clone(),
        inputs: request.inputs.clone(),
        mode: request.mode.clone(),
        channels: request.channels.clone(),
        history_bars: request.history_bars,
        activation_id: format!("act-{}", ids_hex(20)),
        name: entry.title.clone(),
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
        let entry = check(host, principal, &input)?;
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
    current.last_error = match host.resolve(&current.script_id) {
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
    let mut created = Vec::new();
    let tf = parse_tf(&current.tf, "tf").ok();
    for instrument_id in current.instrument_ids.clone() {
        let request = ScriptRun {
            version: None,
            instrument_id: instrument_id.clone(),
            tf: current.tf.clone(),
            limit: u64::try_from(current.history_bars).unwrap_or(500),
            from_ms: None,
            to_ms: None,
            window_from_ms: None,
            include_open: false,
            inputs: current.inputs.clone(),
            initial_equity: 10_000.0,
            commission_bps: 0.0,
            slippage_bps: 0.0,
        };
        let outcome = match tf {
            Some(tf) => host.run(v1, &current.script_id, &request, tf, None).await,
            None => Err(V1Error::validation("unsupported timeframe")),
        };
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
        status.last_error = None;
        let newest = result
            .bar_closes
            .values()
            .copied()
            .max()
            .unwrap_or(status.last_processed_ms);
        if newest <= status.last_processed_ms {
            continue;
        }
        let window = tf.map_or(0, |tf| 2 * duration_ms(tf) as i64).max(120_000);
        let fresh = now - newest <= window;
        status.last_processed_ms = newest;
        if !fresh {
            continue;
        }
        for signal in
            signals::build_signals(&current, tenant_id, &instrument_id, &result, now as u64)
        {
            let recorded = match SignalRow::from_contract(signal.clone()) {
                Ok(row) => store.insert(&row).await.unwrap_or_else(|err| {
                    eprintln!("signal store failed: {err}");
                    false
                }),
                Err(_) => false,
            };
            if recorded {
                created.push(signal);
            }
        }
    }
    current.emitted += created.len() as i64;
    match store
        .replace_body(BodyTable::Activations, &current.row(tenant_id), text)
        .await
    {
        Ok(true) => {}
        // Recorded signals are delivered even when the activation was paused
        // meanwhile: they describe bars evaluated while active.
        Ok(false) => eprintln!(
            "activation {} changed during evaluation",
            current.activation_id
        ),
        Err(err) => eprintln!("activation store failed: {err}"),
    }
    let forward = forwarding(host);
    for signal in &created {
        for record in signals::route(signal, &current.channels, forward, now as u64) {
            if let Err(err) = store.enqueue(&record).await {
                eprintln!("outbox enqueue failed: {err}");
            }
        }
    }
    created.len()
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
    let mut count = 0;
    for row in rows {
        let Ok(activation) = serde_json::from_str::<StrategyActivation>(&row.body) else {
            eprintln!("activation {} has an unreadable body", row.id);
            continue;
        };
        count += evaluate(v1, host, store, &row.tenant_id, activation, &row.body).await;
    }
    count
}

/// Runs the activation loop of `v1` every strategy interval when enabled.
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
            run_once(&v1).await;
            tokio::time::sleep(settings.strategy_interval).await;
        }
    });
}
