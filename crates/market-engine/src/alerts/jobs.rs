// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python alert jobs (`/v1/script-alerts`): a port of the alert half of the
//! Python service's `scripts/jobs.py`.
//!
//! A job pins a condition script (an alert, indicator or strategy), an
//! instrument and timeframe, inputs and the tenant's selected
//! subscriptions. Every 10 s each enabled job runs its script on the newest
//! closed bars; each alert event on a bar that closed after the job's
//! checkpoint becomes an `ALERT_ONLY` `CUSTOM_ALERT` signal, delivered to
//! the tenant's UI stream and the selected subscriptions. Jobs live in the
//! Python service's `python_script_jobs` table (`kind = 'alert'`) with
//! pydantic's JSON and compare-and-swap updates, so either service
//! evaluates and edits the other's jobs.
//!
//! Both services list a tenant's jobs newest first (`created_at_ms`
//! descending, then `job_id`), so the order no longer changes with updates.

use super::model::{self, Subscription};
use crate::{
    api::{V1, auth::Principal, error::V1Error},
    scripts::{
        ScriptsHost,
        catalog::{check_inputs, is_catalog_id},
        ids_hex,
        models::{
            ScriptResult, ScriptRun, check_inputs_size, normalize_numbers, parse_body, parse_tf,
            valid_instrument_id, valid_script_ref,
        },
        require_write,
    },
};
use joseph_market_store::{
    AlertOutbox, BodyRow, BodyStore, BodyTable, SignalRow, SignalStore, SqlStore, SubscriptionStore,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

/// Pause between alert job passes, as in Python.
const INTERVAL: Duration = Duration::from_secs(10);
/// Error of a job whose pinned catalog script changed.
const CHANGED: &str = "the installed script changed since this alert was saved; save the alert \
                       again to accept the new version";
/// Job tag of alert rows.
const KIND: &str = "alert";

/// Default context depth.
fn default_history() -> i64 {
    500
}

/// A request to save an alert job (Python `AlertJobInput`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertJobInput {
    /// Condition script reference.
    pub script_id: String,
    /// Tenant version, or 0 for a catalog script.
    pub version: i64,
    /// Canonical instrument.
    pub instrument_id: String,
    /// Timeframe token.
    pub tf: String,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Selected external subscriptions.
    #[serde(default)]
    pub subscription_ids: Vec<String>,
    /// Whether evaluation runs.
    #[serde(default)]
    pub enabled: bool,
    /// Closed bars of context, 2 to 2,000.
    #[serde(default = "default_history")]
    pub history_bars: i64,
}

impl AlertJobInput {
    /// Applies the pydantic model's field constraints.
    fn validate(&self) -> Result<(), V1Error> {
        let invalid = |field: &str, message: &str| {
            Err(V1Error::validation("The request is invalid.").with_field(field, message))
        };
        if !valid_script_ref(&self.script_id) {
            return invalid("body.script_id", "String should match pattern");
        }
        if self.version < 0 {
            return invalid("body.version", "Input should be greater than or equal to 0");
        }
        if !valid_instrument_id(&self.instrument_id) {
            return invalid("body.instrument_id", "String should match pattern");
        }
        if self.subscription_ids.len() > 50 {
            return invalid("body.subscription_ids", "List should have at most 50 items");
        }
        if !(2..=2_000).contains(&self.history_bars) {
            return invalid("body.history_bars", "Input should be between 2 and 2000");
        }
        check_inputs_size(&self.inputs)?;
        parse_tf(&self.tf, "body.tf").map(|_| ())
    }
}

/// A persisted alert job (Python `AlertJob`), in the model's field order
/// so its JSON is pydantic's `model_dump_json`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct AlertJob {
    /// Condition script reference.
    pub script_id: String,
    /// Tenant version, or 0 for a catalog script.
    pub version: i64,
    /// Canonical instrument.
    pub instrument_id: String,
    /// Timeframe token.
    pub tf: String,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Selected external subscriptions.
    #[serde(default)]
    pub subscription_ids: Vec<String>,
    /// Whether evaluation runs.
    #[serde(default)]
    pub enabled: bool,
    /// Closed bars of context.
    #[serde(default = "default_history")]
    pub history_bars: i64,
    /// Opaque id.
    pub job_id: String,
    /// Creation time.
    pub created_at_ms: i64,
    /// Newest bar close already evaluated, or the save time.
    pub last_processed_ms: i64,
    /// Visible evaluation error.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Last evaluation attempt.
    #[serde(default)]
    pub last_checked_ms: Option<i64>,
    /// Distinct conditions recorded.
    #[serde(default)]
    pub emitted: i64,
    /// Source identity pinned at save.
    #[serde(default)]
    pub source_hash: Option<String>,
    /// Display name of the script at save.
    #[serde(default)]
    pub title: String,
}

impl AlertJob {
    /// Returns the stored row of this job for `tenant_id`.
    fn row(&self, tenant_id: &str) -> BodyRow {
        BodyRow {
            tenant_id: tenant_id.to_owned(),
            id: self.job_id.clone(),
            tag: KIND.into(),
            body: serde_json::to_string(self).unwrap_or_default(),
        }
    }
}

/// Returns the job store of `host`.
fn store(host: &ScriptsHost) -> Result<&Arc<SqlStore>, V1Error> {
    crate::scripts::activations::store(host)
}

/// Reads alert job `job_id` of `tenant_id`: its body and exact stored text.
async fn read(
    store: &SqlStore,
    tenant_id: &str,
    job_id: &str,
) -> Result<(AlertJob, String), V1Error> {
    let row = store
        .body(BodyTable::ScriptJobs, tenant_id, job_id)
        .await
        .map_err(super::internal)?
        .filter(|row| row.tag == KIND)
        .ok_or_else(|| V1Error::not_found("owned script job not found"))?;
    let job = serde_json::from_str(&row.body).map_err(super::internal)?;
    Ok((job, row.body))
}

/// Lists the caller's alert jobs, newest first (Python `list_alerts`).
pub async fn list(host: &ScriptsHost, principal: &Principal) -> Result<Vec<AlertJob>, V1Error> {
    let rows = store(host)?
        .bodies(
            BodyTable::ScriptJobs,
            Some(&principal.tenant_id),
            Some(KIND),
        )
        .await
        .map_err(super::internal)?;
    let mut jobs: Vec<AlertJob> = rows
        .iter()
        .map(|row| serde_json::from_str(&row.body).map_err(super::internal))
        .collect::<Result<_, _>>()?;
    jobs.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.job_id.cmp(&b.job_id))
    });
    Ok(jobs)
}

/// Creates (`job_id` None) or replaces an alert job of the caller (Python
/// `save_alert`); every save restarts the checkpoint at now, so bars that
/// closed earlier never notify.
pub async fn save(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    body: &[u8],
    job_id: Option<&str>,
) -> Result<AlertJob, V1Error> {
    let mut request: AlertJobInput = parse_body(body)?;
    request.validate()?;
    request.inputs.values_mut().for_each(normalize_numbers);
    require_write(principal)?;
    if is_catalog_id(&request.script_id) {
        // Retired catalog ids and inputs are saved as their target.
        let (script_id, inputs) = host.catalog.canonical(&request.script_id, &request.inputs);
        request.script_id = script_id;
        request.inputs = inputs;
    }
    if is_catalog_id(&request.script_id) != (request.version == 0) {
        return Err(V1Error::validation(
            "pin version 0 for built-in and plugin scripts and a positive version for your own \
             scripts",
        ));
    }
    let pinned = (request.version > 0).then_some(request.version);
    let entry = host
        .resolve(&principal.tenant_id, &request.script_id, pinned)
        .await?;
    if !["alert", "indicator", "strategy"].contains(&entry.kind.as_str()) {
        return Err(V1Error::validation(
            "this script role cannot publish alert conditions",
        ));
    }
    // Tenant scripts check their inputs with ctx.input at run time.
    if let Some(catalog) = entry.entry() {
        check_inputs(catalog, &request.inputs)?;
    }
    if request.enabled && !host.runnable(&entry) {
        return Err(V1Error::unsupported(
            "enable the Docker script runtime before enabling alerts on your own scripts; \
             built-in alerts run without it",
        ));
    }
    let store = store(host)?;
    let owned: BTreeSet<String> = store
        .subscriptions(&principal.tenant_id)
        .await
        .map_err(super::internal)?
        .iter()
        .filter_map(|row| Subscription::from_stored(&row.body))
        .filter(|sub| sub.channel != "EXECUTION" && sub.channel != "UI")
        .map(|sub| sub.subscription_id)
        .collect();
    if !request.subscription_ids.iter().all(|id| owned.contains(id)) {
        return Err(V1Error::validation(
            "select only owned external notification subscriptions",
        ));
    }
    let now = v1.clock.now_ms() as i64;
    let previous = match job_id {
        Some(id) => Some(read(store, &principal.tenant_id, id).await?),
        None => None,
    };
    let job = AlertJob {
        script_id: request.script_id,
        version: request.version,
        instrument_id: request.instrument_id,
        tf: request.tf,
        inputs: request.inputs,
        subscription_ids: request.subscription_ids,
        enabled: request.enabled,
        history_bars: request.history_bars,
        job_id: job_id.map_or_else(|| ids_hex(32), str::to_owned),
        created_at_ms: previous.as_ref().map_or(now, |(job, _)| job.created_at_ms),
        last_processed_ms: now,
        last_error: None,
        last_checked_ms: None,
        emitted: 0,
        source_hash: Some(entry.source_hash.clone()),
        title: entry.name.clone(),
    };
    let row = job.row(&principal.tenant_id);
    let saved = match &previous {
        None => store.insert_body(BodyTable::ScriptJobs, &row).await,
        Some((_, text)) => store.replace_body(BodyTable::ScriptJobs, &row, text).await,
    }
    .map_err(super::internal)?;
    if !saved {
        return Err(V1Error::conflict(
            "alert was edited concurrently; reload before saving",
        ));
    }
    Ok(job)
}

/// Deletes alert job `job_id` of the caller; its signals stay.
pub async fn delete(
    host: &ScriptsHost,
    principal: &Principal,
    job_id: &str,
) -> Result<(), V1Error> {
    require_write(principal)?;
    let store = store(host)?;
    read(store, &principal.tenant_id, job_id).await?;
    store
        .delete_body(BodyTable::ScriptJobs, &principal.tenant_id, job_id)
        .await
        .map_err(super::internal)?;
    Ok(())
}

/// Builds the `ALERT_ONLY` `CUSTOM_ALERT` signal of one event (Python
/// `_signal`).
fn signal(
    tenant_id: &str,
    job: &AlertJob,
    event: &crate::scripts::models::ScriptAlertEvent,
    close_ms: i64,
    result: &ScriptResult,
    key: &str,
) -> Value {
    let version_id = if is_catalog_id(&job.script_id) {
        format!(
            "{}:v{}",
            job.script_id,
            &result.source_hash[..result.source_hash.len().min(12)]
        )
    } else {
        format!("{}:v{}", job.script_id, job.version)
    };
    json!({
        "signal_id": crate::scripts::signals::signal_id_for(key),
        "dedupe_key": key,
        "tenant_id": tenant_id,
        "strategy_id": job.script_id,
        "strategy_version_id": version_id,
        "source_hash": result.source_hash,
        "instrument_id": job.instrument_id,
        "direction": "NONE",
        "timeframe": job.tf,
        "kind": "CUSTOM_ALERT",
        "severity": event.severity,
        "mode": "ALERT_ONLY",
        "bar_start_ms": event.time_ms,
        "bar_close_ms": close_ms,
        "evaluated_at_ms": job.last_checked_ms.unwrap_or(close_ms),
        "data_source": result.feed_state,
        "entry_price": null,
        "stop_price": null,
        "target_price": null,
        "rr": null,
        "message": event.message,
        "condition": event.name,
    })
}

/// Evaluates enabled job `job` of `tenant_id`, read as `text`, on its new
/// closed bars and queues the deliveries of its new conditions (Python
/// `evaluate_alert`). Returns the number of new signals.
pub async fn evaluate(
    v1: &V1,
    host: &ScriptsHost,
    store: &SqlStore,
    tenant_id: &str,
    mut job: AlertJob,
    text: &str,
) -> usize {
    let now = v1.clock.now_ms() as i64;
    job.last_checked_ms = Some(now);
    let mut created = 0;
    match run(v1, host, store, tenant_id, &mut job, text).await {
        Ok(Some(count)) => {
            created = count;
            job.last_error = None;
        }
        // Edited or deleted meanwhile: the edit wins.
        Ok(None) => return 0,
        Err(err) => job.last_error = Some(model::clip(err.message(), 400)),
    }
    if let Err(err) = store
        .replace_body(BodyTable::ScriptJobs, &job.row(tenant_id), text)
        .await
    {
        eprintln!("alert job store failed: {err}");
    }
    created
}

/// Runs `job` and records its new conditions; None when the job changed
/// meanwhile.
async fn run(
    v1: &V1,
    host: &ScriptsHost,
    store: &SqlStore,
    tenant_id: &str,
    job: &mut AlertJob,
    text: &str,
) -> Result<Option<usize>, V1Error> {
    let pinned = (job.version > 0).then_some(job.version);
    let entry = host.resolve(tenant_id, &job.script_id, pinned).await?;
    if job
        .source_hash
        .as_ref()
        .is_some_and(|hash| *hash != entry.source_hash)
    {
        return Err(V1Error::validation(CHANGED));
    }
    let tf = parse_tf(&job.tf, "tf")?;
    let request = ScriptRun {
        version: u64::try_from(job.version)
            .ok()
            .filter(|version| *version > 0),
        instrument_id: job.instrument_id.clone(),
        tf: job.tf.clone(),
        limit: u64::try_from(job.history_bars).unwrap_or(500),
        from_ms: None,
        to_ms: None,
        window_from_ms: None,
        include_open: false,
        inputs: job.inputs.clone(),
        initial_equity: 10_000.0,
        commission_bps: 0.0,
        slippage_bps: 0.0,
        strategy_properties: None,
    };
    let result = host
        .run(v1, tenant_id, &job.script_id, &request, tf, None)
        .await?;
    let current = store
        .body(BodyTable::ScriptJobs, tenant_id, &job.job_id)
        .await
        .map_err(super::internal)?;
    if current.as_ref().map(|row| row.body.as_str()) != Some(text) {
        return Ok(None);
    }
    let closes: Vec<(i64, i64)> = result
        .bar_closes
        .iter()
        .filter_map(|(start, end)| start.parse().ok().map(|start| (start, *end)))
        .collect();
    let selected: Vec<Subscription> = store
        .subscriptions(tenant_id)
        .await
        .map_err(super::internal)?
        .iter()
        .filter_map(|row| Subscription::from_stored(&row.body))
        .filter(|sub| job.subscription_ids.contains(&sub.subscription_id))
        .collect();
    let pin = if is_catalog_id(&job.script_id) {
        format!("0:{}", result.source_hash)
    } else {
        job.version.to_string()
    };
    let channels: BTreeSet<String> = model::CHANNELS
        .iter()
        .filter(|channel| **channel != "EXECUTION")
        .map(|channel| (*channel).to_owned())
        .collect();
    let checked = job.last_checked_ms.unwrap_or_default() as u64;
    let mut created = 0;
    for event in &result.alerts {
        let Some(&(_, close_ms)) = closes.iter().find(|(start, _)| *start == event.time_ms) else {
            continue;
        };
        if close_ms <= job.last_processed_ms {
            continue;
        }
        let key = format!(
            "python|{tenant_id}|{}|{pin}|{}|{}",
            job.job_id, event.name, event.time_ms
        );
        let signal = signal(tenant_id, job, event, close_ms, &result, &key);
        let recorded = match SignalRow::from_contract(signal.clone()) {
            Ok(row) => store.insert(&row).await.unwrap_or_else(|err| {
                eprintln!("signal store failed: {err}");
                false
            }),
            Err(_) => false,
        };
        if recorded {
            job.emitted += 1;
            created += 1;
        }
        let routed = model::route(
            &signal,
            &selected,
            &channels,
            checked,
            Some(&format!("tenant:{tenant_id}")),
            false,
        );
        for record in &routed.deliveries {
            if let Err(err) = store.enqueue(record).await {
                eprintln!("outbox enqueue failed: {err}");
            }
        }
    }
    job.last_processed_ms = closes
        .iter()
        .map(|(_, close)| *close)
        .fold(job.last_processed_ms, i64::max);
    Ok(Some(created))
}

/// Evaluates every enabled alert job once, ordered by tenant and id
/// (Python `run_once`). Returns the number of new signals.
pub async fn run_once(v1: &V1) -> usize {
    let Some(host) = v1.scripts.as_ref() else {
        return 0;
    };
    let Some(store) = host.store.as_ref() else {
        return 0;
    };
    let rows = match store.bodies(BodyTable::ScriptJobs, None, Some(KIND)).await {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("alert job pass failed: {err}");
            return 0;
        }
    };
    let mut count = 0;
    for row in rows {
        let Ok(job) = serde_json::from_str::<AlertJob>(&row.body) else {
            eprintln!("alert job {} has an unreadable body", row.id);
            continue;
        };
        if job.enabled {
            count += evaluate(v1, host, store, &row.tenant_id, job, &row.body).await;
        }
    }
    count
}

/// Runs the alert job loop every 10 s when the scripts API has a store.
pub fn spawn_loop(v1: Arc<V1>) {
    if v1.scripts.as_ref().is_none_or(|host| host.store.is_none()) {
        return;
    }
    tokio::spawn(async move {
        loop {
            run_once(&v1).await;
            tokio::time::sleep(INTERVAL).await;
        }
    });
}
