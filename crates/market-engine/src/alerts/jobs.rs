// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Alert jobs (`/v1/script-alerts`): a port of the alert half of the
//! Python service's `scripts/jobs.py`.
//!
//! A job evaluates a condition script (an alert, indicator or strategy) or
//! a quick price condition on one instrument and timeframe, with a
//! frequency (only once, once per bar, once per bar close or every time),
//! an optional expiry and an optional message with placeholders
//! ([`super::triggers`]). Once-per-bar-close jobs are evaluated here every
//! 10 s on newly closed bars; jobs of the other frequencies are evaluated
//! on live prices by [`super::live`]. Each fire becomes an `ALERT_ONLY`
//! `CUSTOM_ALERT` signal, delivered to the tenant's UI stream and the
//! selected subscriptions. Jobs live in the Python service's
//! `python_script_jobs` table (`kind = 'alert'`) with pydantic's JSON and
//! compare-and-swap updates, so either service evaluates and edits the
//! other's jobs.
//!
//! Both services list a tenant's jobs newest first (`created_at_ms`
//! descending, then `job_id`), so the order no longer changes with updates.

use super::{
    live::{Fire, LiveRun},
    model::{self, Subscription},
    triggers::{self, Bar},
};
use crate::{
    api::{V1, auth::Principal, error::V1Error},
    scripts::{
        ScriptsHost,
        catalog::{check_inputs, is_catalog_id},
        ids_hex,
        models::{
            ScriptRun, check_inputs_size, normalize_numbers, parse_body, parse_tf,
            valid_instrument_id, valid_script_ref,
        },
        require_write,
    },
};
use joseph_contracts::{Candle, CandleBatch};
use joseph_market_store::{
    AlertOutbox, BodyRow, BodyStore, BodyTable, SignalRow, SignalStore, SqlStore, SubscriptionStore,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, str::FromStr, sync::Arc, time::Duration};

/// Pause between alert job passes, as in Python.
const INTERVAL: Duration = Duration::from_secs(10);
/// Error of a job whose pinned catalog script changed.
pub(crate) const CHANGED: &str = "the installed script changed since this alert was saved; save \
                                  the alert again to accept the new version";
/// Job tag of alert rows.
const KIND: &str = "alert";
/// Closed bars a bar-close price alert reads to know its side.
const PRICE_HISTORY: u64 = 50;
/// Signal `strategy_id` of quick price alerts.
pub const PRICE_STRATEGY_ID: &str = "price-alert";
/// Longest message, in characters.
const MAX_MESSAGE: usize = 1_000;

/// Default context depth.
fn default_history() -> i64 {
    500
}

/// Default condition type.
fn default_condition() -> String {
    "script".into()
}

/// Default frequency: closed bars, the behaviour before frequencies.
fn default_frequency() -> String {
    "once_per_bar_close".into()
}

/// Default price source: the last price.
fn default_source() -> String {
    "close".into()
}

/// Default job state.
fn default_state() -> String {
    "active".into()
}

/// A quick price alert's condition (Python `PriceCondition`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PriceCondition {
    /// crossing, crossing_up, crossing_down, greater_than or less_than.
    pub operator: String,
    /// The level, a decimal string.
    pub value: String,
    /// Bar value watched: close (the last price), open, high, low, hl2,
    /// hlc3 or ohlc4.
    #[serde(default = "default_source")]
    pub source: String,
}

impl PriceCondition {
    /// Returns the level as a decimal (validated at save).
    pub fn level(&self) -> Decimal {
        Decimal::from_str(&self.value).unwrap_or_default()
    }
}

/// Which outputs of a script alert's study fire it (Python
/// `StudyCondition`); every field but `kind` is left out when None.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StudyCondition {
    /// `plot`, `alertcondition` or `alert`.
    pub kind: String,
    /// The plot watched, for plot conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plot: Option<String>,
    /// A price operator, for plot conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    /// The level a plot is compared with, a decimal string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The plot a plot is compared with instead of a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_plot: Option<String>,
    /// The alert condition's title, for alertcondition conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl StudyCondition {
    /// Checks that the condition has exactly its kind's fields (Python
    /// `study_alerts.validate`).
    fn check(&self) -> Result<(), V1Error> {
        let plot_fields = self.plot.is_some()
            || self.operator.is_some()
            || self.value.is_some()
            || self.other_plot.is_some();
        let (refused, message) = match self.kind.as_str() {
            "plot" => (
                self.plot.is_none()
                    || self.operator.is_none()
                    || self.value.is_none() == self.other_plot.is_none()
                    || self.name.is_some(),
                "a plot condition needs a plot, an operator and either a value or another plot",
            ),
            "alertcondition" => (
                self.name.is_none() || plot_fields,
                "an alertcondition condition needs only the condition's name",
            ),
            _ => (
                self.name.is_some() || plot_fields,
                "an alert() condition takes no plot, operator, value or name",
            ),
        };
        if refused {
            return Err(V1Error::validation(message));
        }
        Ok(())
    }

    /// Applies the pydantic model's field constraints.
    fn validate(&self) -> Result<(), V1Error> {
        let invalid = |field: &str, message: &str| {
            Err(V1Error::validation("The request is invalid.").with_field(field, message))
        };
        if !["plot", "alertcondition", "alert"].contains(&self.kind.as_str()) {
            return invalid(
                "body.study.kind",
                "Input should be 'plot', 'alertcondition' or 'alert'",
            );
        }
        for (field, value) in [
            ("body.study.plot", &self.plot),
            ("body.study.other_plot", &self.other_plot),
            ("body.study.name", &self.name),
        ] {
            if value
                .as_deref()
                .is_some_and(|text| !(1..=64).contains(&text.chars().count()))
            {
                return invalid(field, "String should have 1 to 64 characters");
            }
        }
        if self
            .operator
            .as_deref()
            .is_some_and(|operator| !triggers::OPERATORS.contains(&operator))
        {
            return invalid("body.study.operator", "Input should be an operator");
        }
        if self
            .value
            .as_deref()
            .is_some_and(|value| !valid_decimal(value))
        {
            return invalid("body.study.value", "String should match pattern");
        }
        Ok(())
    }

    /// Describes the condition, for example `RSI crossing up 70` (Python
    /// `study_alerts.summary`).
    pub fn summary(&self) -> String {
        match self.kind.as_str() {
            "alertcondition" => self.name.clone().unwrap_or_default(),
            "alert" => "Any alert() call".into(),
            _ => {
                let target = match &self.value {
                    Some(value) => triggers::plain(Decimal::from_str(value).unwrap_or_default()),
                    None => self.other_plot.clone().unwrap_or_default(),
                };
                format!(
                    "{} {} {target}",
                    self.plot.as_deref().unwrap_or_default(),
                    triggers::operator_words(self.operator.as_deref().unwrap_or_default())
                )
            }
        }
    }
}

/// The Terminal's sound for one alert (Python `AlertSound`); the server
/// only stores it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AlertSound {
    /// chime, marimba, harp, ping, beep or alarm; None for the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    /// Plays, 0 until the user stops it; None for the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<i64>,
}

/// Tones an [`AlertSound`] may name.
const TONES: [&str; 6] = ["chime", "marimba", "harp", "ping", "beep", "alarm"];

/// Returns whether `text` matches the contract `DecimalString`.
fn valid_decimal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    text.len() <= 64
        && !whole.is_empty()
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && (whole == "0" || !whole.starts_with('0'))
        && fraction.is_none_or(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        && Decimal::from_str(text).is_ok()
}

/// A request to save an alert job (Python `AlertJobInput`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertJobInput {
    /// Condition script reference; absent for price alerts.
    #[serde(default)]
    pub script_id: Option<String>,
    /// Tenant version, or 0 for a catalog script and price alerts.
    #[serde(default)]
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
    /// `script` or `price`.
    #[serde(default = "default_condition")]
    pub condition: String,
    /// The price condition of a price alert.
    #[serde(default)]
    pub price: Option<PriceCondition>,
    /// How often the job fires.
    #[serde(default = "default_frequency")]
    pub frequency: String,
    /// Expiry, UTC epoch milliseconds.
    #[serde(default)]
    pub expires_ms: Option<i64>,
    /// Message template with placeholders.
    #[serde(default)]
    pub message: String,
    /// Which outputs of a script alert's study fire it.
    #[serde(default)]
    pub study: Option<StudyCondition>,
    /// The Terminal's sound for this alert.
    #[serde(default)]
    pub sound: Option<AlertSound>,
}

impl AlertJobInput {
    /// Applies the pydantic model's field constraints.
    fn validate(&self) -> Result<(), V1Error> {
        let invalid = |field: &str, message: &str| {
            Err(V1Error::validation("The request is invalid.").with_field(field, message))
        };
        if self
            .script_id
            .as_deref()
            .is_some_and(|id| !valid_script_ref(id))
        {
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
        if !["script", "price"].contains(&self.condition.as_str()) {
            return invalid("body.condition", "Input should be 'script' or 'price'");
        }
        if !triggers::FREQUENCIES.contains(&self.frequency.as_str()) {
            return invalid("body.frequency", "Input should be a frequency");
        }
        if self.expires_ms.is_some_and(|expires| expires < 0) {
            return invalid(
                "body.expires_ms",
                "Input should be greater than or equal to 0",
            );
        }
        if self.message.chars().count() > MAX_MESSAGE {
            return invalid("body.message", "String should have at most 1000 characters");
        }
        if let Some(price) = &self.price {
            if !triggers::OPERATORS.contains(&price.operator.as_str()) {
                return invalid("body.price.operator", "Input should be an operator");
            }
            if !valid_decimal(&price.value) {
                return invalid("body.price.value", "String should match pattern");
            }
            if !triggers::SOURCES.contains(&price.source.as_str()) {
                return invalid("body.price.source", "Input should be a source");
            }
        }
        if let Some(study) = &self.study {
            study.validate()?;
        }
        if let Some(sound) = &self.sound {
            if sound
                .tone
                .as_deref()
                .is_some_and(|tone| !TONES.contains(&tone))
            {
                return invalid("body.sound.tone", "Input should be a tone");
            }
            if sound
                .repeat
                .is_some_and(|repeat| !(0..=100).contains(&repeat))
            {
                return invalid("body.sound.repeat", "Input should be between 0 and 100");
            }
        }
        check_inputs_size(&self.inputs)?;
        parse_tf(&self.tf, "body.tf").map(|_| ())
    }
}

/// A persisted alert job (Python `AlertJob`), in the model's field order
/// so its JSON is pydantic's `model_dump_json`. The fields after `title`
/// came later; they are last so migration 0002 could append them.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct AlertJob {
    /// Condition script reference; None for price alerts.
    #[serde(default)]
    pub script_id: Option<String>,
    /// Tenant version, or 0 for a catalog script and price alerts.
    #[serde(default)]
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
    /// Newest bar close already evaluated (bar-close jobs), or the save
    /// time (live jobs).
    pub last_processed_ms: i64,
    /// Visible evaluation error.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Last evaluation attempt.
    #[serde(default)]
    pub last_checked_ms: Option<i64>,
    /// Number of times the job fired.
    #[serde(default)]
    pub emitted: i64,
    /// Source identity pinned at save; price alerts hash their condition.
    #[serde(default)]
    pub source_hash: Option<String>,
    /// Display name of the script, or the price condition's summary.
    #[serde(default)]
    pub title: String,
    /// `script` or `price`.
    #[serde(default = "default_condition")]
    pub condition: String,
    /// The price condition of a price alert.
    #[serde(default)]
    pub price: Option<PriceCondition>,
    /// How often the job fires.
    #[serde(default = "default_frequency")]
    pub frequency: String,
    /// Expiry, UTC epoch milliseconds.
    #[serde(default)]
    pub expires_ms: Option<i64>,
    /// Message template.
    #[serde(default)]
    pub message: String,
    /// `active`, `triggered` or `expired`.
    #[serde(default = "default_state")]
    pub state: String,
    /// When the job last fired.
    #[serde(default)]
    pub last_fired_ms: Option<i64>,
    /// Start of the bar of the last fire.
    #[serde(default)]
    pub fired_bar_ms: Option<i64>,
    /// Which outputs of a script alert's study fire it; left out when
    /// None, so jobs saved without it keep their stored JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub study: Option<StudyCondition>,
    /// The Terminal's sound for this alert; left out when None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<AlertSound>,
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

    /// Returns text that changes whenever the job is saved: its
    /// configuration, id and save time.
    pub fn fingerprint(&self) -> String {
        serde_json::to_string(&(
            (
                &self.script_id,
                self.version,
                &self.instrument_id,
                &self.tf,
                &self.inputs,
                &self.subscription_ids,
                self.enabled,
                self.history_bars,
            ),
            (
                &self.condition,
                &self.price,
                &self.frequency,
                self.expires_ms,
                &self.message,
                &self.job_id,
                self.last_processed_ms,
            ),
        ))
        .unwrap_or_default()
    }

    /// Returns whether the job is evaluated on live prices.
    pub fn is_live(&self) -> bool {
        triggers::LIVE_FREQUENCIES.contains(&self.frequency.as_str())
    }
}

/// Converts `candle` to the bar an alert evaluates.
pub fn bar_of(candle: &Candle) -> Bar {
    Bar {
        start_ms: candle.start_ms as i64,
        end_ms: candle.end_ms as i64,
        open: candle.open,
        high: candle.high,
        low: candle.low,
        close: candle.close,
        volume: candle.base_volume,
        is_final: candle.is_final,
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

/// Returns a price condition's source hash (SHA-256 of
/// `price|operator|source|value`, value normalized) and summary title.
fn price_identity(price: &PriceCondition) -> (String, String) {
    let value = triggers::plain(price.level());
    let text = format!("price|{}|{}|{value}", price.operator, price.source);
    let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(text.as_bytes()));
    (
        hash,
        triggers::price_summary(&price.operator, price.level(), &price.source),
    )
}

/// Resolves and checks the script of script alert `request` (Python
/// `_script_identity`): returns its source hash and display name, saving a
/// retired catalog id as its target.
async fn script_identity(
    host: &ScriptsHost,
    principal: &Principal,
    request: &mut AlertJobInput,
) -> Result<(String, String), V1Error> {
    let script_id = request.script_id.clone().unwrap_or_default();
    if is_catalog_id(&script_id) {
        // Retired catalog ids and inputs are saved as their target.
        let (script_id, inputs) = host.catalog.canonical(&script_id, &request.inputs);
        request.script_id = Some(script_id);
        request.inputs = inputs;
    }
    let script_id = request.script_id.clone().unwrap_or_default();
    if is_catalog_id(&script_id) != (request.version == 0) {
        return Err(V1Error::validation(
            "pin version 0 for built-in and plugin scripts and a positive version for your own \
             scripts",
        ));
    }
    let pinned = (request.version > 0).then_some(request.version);
    let entry = host
        .resolve(&principal.tenant_id, &script_id, pinned)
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
    Ok((entry.source_hash.clone(), entry.name.clone()))
}

/// Creates (`job_id` None) or replaces an alert job of the caller (Python
/// `save_alert`); every save restarts the checkpoint at now and makes the
/// job active with no firing state, so bars that closed earlier never
/// notify.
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
    let now = v1.clock.now_ms() as i64;
    if request.condition == "price" {
        if request.price.is_none() {
            return Err(V1Error::validation("a price alert needs a price condition"));
        }
        if request.script_id.is_some() || request.version != 0 || !request.inputs.is_empty() {
            return Err(V1Error::validation(
                "a price alert takes no script, version or inputs",
            ));
        }
    } else if request.script_id.is_none() || request.price.is_some() {
        return Err(V1Error::validation(
            "a script alert needs a script_id and no price condition",
        ));
    }
    if let Some(study) = &request.study {
        if request.condition == "price" {
            return Err(V1Error::validation(
                "a price alert takes no study condition",
            ));
        }
        study.check()?;
    }
    if request.enabled && triggers::expired(request.expires_ms, now) {
        return Err(V1Error::validation("expires_ms must be in the future"));
    }
    let (source_hash, mut title) = match &request.price {
        Some(price) => price_identity(price),
        None => script_identity(host, principal, &mut request).await?,
    };
    if let Some(study) = &request.study {
        title = format!("{title}: {}", study.summary());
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
        source_hash: Some(source_hash),
        title,
        condition: request.condition,
        price: request.price,
        frequency: request.frequency,
        expires_ms: request.expires_ms,
        message: request.message,
        state: default_state(),
        last_fired_ms: None,
        fired_bar_ms: None,
        study: request.study,
        sound: request.sound,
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
    wake(v1);
    Ok(job)
}

/// Wakes the live engine of `v1` after a local save or delete.
fn wake(v1: &V1) {
    if let Some(alerts) = v1.alerts.as_ref() {
        alerts.live_wake.notify_one();
    }
}

/// Deletes alert job `job_id` of the caller; its signals stay.
pub async fn delete(
    v1: &V1,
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
    wake(v1);
    Ok(())
}

/// Builds the `ALERT_ONLY` `CUSTOM_ALERT` signal of `fire` for `job` of
/// `tenant_id` evaluated at `evaluated_at_ms` (Python `_alert_signal`): the
/// job's own message, when it has one, replaces the script's (or the price
/// condition's summary), with its placeholders filled.
fn alert_signal(tenant_id: &str, job: &AlertJob, fire: &Fire, evaluated_at_ms: i64) -> Value {
    let (strategy_id, version_id) = if job.condition == "price" {
        (
            PRICE_STRATEGY_ID.to_owned(),
            format!("{PRICE_STRATEGY_ID}:v1"),
        )
    } else {
        let script_id = job.script_id.clone().unwrap_or_default();
        let version = if is_catalog_id(&script_id) {
            format!(
                "{script_id}:v{}",
                &fire.source_hash[..fire.source_hash.len().min(12)]
            )
        } else {
            format!("{script_id}:v{}", job.version)
        };
        (script_id, version)
    };
    let values = triggers::placeholders(
        &job.instrument_id,
        &job.tf,
        Some(&fire.bar),
        evaluated_at_ms,
    );
    let message = if !job.message.is_empty() {
        triggers::render_message(&job.message, &values)
    } else if fire.message.is_empty() {
        format!("{}: {}", values["ticker"], job.title)
    } else {
        fire.message.clone()
    };
    json!({
        "signal_id": crate::scripts::signals::signal_id_for(&fire.key),
        "dedupe_key": fire.key,
        "tenant_id": tenant_id,
        "strategy_id": strategy_id,
        "strategy_version_id": version_id,
        "source_hash": fire.source_hash,
        "instrument_id": job.instrument_id,
        "direction": "NONE",
        "timeframe": job.tf,
        "kind": "CUSTOM_ALERT",
        "severity": fire.severity,
        "mode": "ALERT_ONLY",
        "bar_start_ms": fire.bar.start_ms,
        "bar_close_ms": fire.bar.end_ms,
        "evaluated_at_ms": evaluated_at_ms,
        "data_source": fire.data_source,
        "entry_price": null,
        "stop_price": null,
        "target_price": null,
        "rr": null,
        "message": message,
        "condition": fire.name,
    })
}

/// Records `signal` of `job` of `tenant_id` and queues its deliveries,
/// never to execution (Python `_deliver`). Returns whether it is new.
async fn deliver(store: &SqlStore, tenant_id: &str, job: &AlertJob, signal: &Value) -> bool {
    let recorded = match SignalRow::from_contract(signal.clone()) {
        Ok(row) => store.insert(&row).await.unwrap_or_else(|err| {
            eprintln!("signal store failed: {err}");
            false
        }),
        Err(_) => false,
    };
    let selected: Vec<Subscription> = match store.subscriptions(tenant_id).await {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| Subscription::from_stored(&row.body))
            .filter(|sub| job.subscription_ids.contains(&sub.subscription_id))
            .collect(),
        Err(err) => {
            eprintln!("subscription store failed: {err}");
            Vec::new()
        }
    };
    let channels: BTreeSet<String> = model::CHANNELS
        .iter()
        .filter(|channel| **channel != "EXECUTION")
        .map(|channel| (*channel).to_owned())
        .collect();
    let evaluated = signal["evaluated_at_ms"].as_u64().unwrap_or_default();
    let routed = model::route(
        signal,
        &selected,
        &channels,
        evaluated,
        Some(&format!("tenant:{tenant_id}")),
        false,
    );
    for record in &routed.deliveries {
        if let Err(err) = store.enqueue(record).await {
            eprintln!("outbox enqueue failed: {err}");
        }
    }
    recorded
}

/// Evaluates enabled bar-close job `job` of `tenant_id`, read as `text`,
/// on its new closed bars and queues the deliveries of its new conditions
/// (Python `evaluate_alert` and `evaluate_price`). Returns the number of
/// new signals.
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
    let outcome = if job.condition == "price" {
        run_price(v1, host, store, tenant_id, &mut job, text).await
    } else {
        run(v1, host, store, tenant_id, &mut job, text).await
    };
    let mut created = 0;
    match outcome {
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

/// Returns whether job `job_id` of `tenant_id` is still stored as `text`.
async fn unchanged(
    store: &SqlStore,
    tenant_id: &str,
    job_id: &str,
    text: &str,
) -> Result<bool, V1Error> {
    let current = store
        .body(BodyTable::ScriptJobs, tenant_id, job_id)
        .await
        .map_err(super::internal)?;
    Ok(current.as_ref().map(|row| row.body.as_str()) == Some(text))
}

/// Runs script job `job` and records its new conditions; None when the job
/// changed meanwhile.
async fn run(
    v1: &V1,
    host: &ScriptsHost,
    store: &SqlStore,
    tenant_id: &str,
    job: &mut AlertJob,
    text: &str,
) -> Result<Option<usize>, V1Error> {
    let script_id = job.script_id.clone().unwrap_or_default();
    let pinned = (job.version > 0).then_some(job.version);
    let entry = host.resolve(tenant_id, &script_id, pinned).await?;
    if job
        .source_hash
        .as_ref()
        .is_some_and(|hash| *hash != entry.source_hash)
    {
        return Err(V1Error::validation(CHANGED));
    }
    let tf = parse_tf(&job.tf, "tf")?;
    let request = script_request(job, false);
    let batch = host.fetch(v1, &request, tf).await?;
    let result = host
        .run(v1, tenant_id, &script_id, &request, tf, Some(&batch))
        .await?;
    if !unchanged(store, tenant_id, &job.job_id, text).await? {
        return Ok(None);
    }
    let closes: Vec<(i64, i64)> = result
        .bar_closes
        .iter()
        .filter_map(|(start, end)| start.parse().ok().map(|start| (start, *end)))
        .collect();
    let pin = if is_catalog_id(&script_id) {
        format!("0:{}", result.source_hash)
    } else {
        job.version.to_string()
    };
    let now = job.last_checked_ms.unwrap_or_default();
    let mut created = 0;
    for event in &triggers::study_events(job.study.as_ref(), &result)? {
        let Some(&(_, close_ms)) = closes.iter().find(|(start, _)| *start == event.time_ms) else {
            continue;
        };
        let Some(candle) = batch
            .candles
            .iter()
            .find(|candle| candle.start_ms as i64 == event.time_ms)
        else {
            continue;
        };
        if close_ms <= job.last_processed_ms {
            continue;
        }
        let fire = Fire {
            bar: Bar {
                end_ms: close_ms,
                ..bar_of(candle)
            },
            name: event.name.clone(),
            message: event.message.clone(),
            severity: event.severity.clone(),
            key: format!(
                "python|{tenant_id}|{}|{pin}|{}|{}",
                job.job_id, event.name, event.time_ms
            ),
            source_hash: result.source_hash.clone(),
            data_source: result.feed_state.clone(),
        };
        let signal = alert_signal(tenant_id, job, &fire, now);
        if deliver(store, tenant_id, job, &signal).await {
            job.emitted += 1;
            job.last_fired_ms = Some(now);
            job.fired_bar_ms = Some(event.time_ms);
            created += 1;
        }
    }
    job.last_processed_ms = closes
        .iter()
        .map(|(_, close)| *close)
        .fold(job.last_processed_ms, i64::max);
    Ok(Some(created))
}

/// Returns the run request of script job `job`, with the provisional bar
/// when `include_open`.
fn script_request(job: &AlertJob, include_open: bool) -> ScriptRun {
    ScriptRun {
        version: u64::try_from(job.version)
            .ok()
            .filter(|version| *version > 0),
        instrument_id: job.instrument_id.clone(),
        tf: job.tf.clone(),
        limit: u64::try_from(job.history_bars).unwrap_or(500),
        from_ms: None,
        to_ms: None,
        window_from_ms: None,
        include_open,
        inputs: job.inputs.clone(),
        initial_equity: 10_000.0,
        commission_bps: 0.0,
        slippage_bps: 0.0,
        strategy_properties: None,
        currency_rates: None,
        benchmark_instrument: None,
        persist: false,
    }
}

/// Judges bar-close price job `job` on its newly closed bars (Python
/// `evaluate_price`); None when the job changed meanwhile.
async fn run_price(
    v1: &V1,
    host: &ScriptsHost,
    store: &SqlStore,
    tenant_id: &str,
    job: &mut AlertJob,
    text: &str,
) -> Result<Option<usize>, V1Error> {
    let Some(price) = job.price.clone() else {
        return Ok(Some(0));
    };
    let tf = parse_tf(&job.tf, "tf")?;
    let request = ScriptRun {
        limit: PRICE_HISTORY,
        ..script_request(job, false)
    };
    let batch = host.fetch(v1, &request, tf).await?;
    if !unchanged(store, tenant_id, &job.job_id, text).await? {
        return Ok(None);
    }
    let now = job.last_checked_ms.unwrap_or_default();
    let value = price.level();
    let mut watch = triggers::PriceWatch::default();
    let closed: Vec<&Candle> = batch
        .candles
        .iter()
        .filter(|candle| candle.is_final)
        .collect();
    let mut created = 0;
    for candle in &closed {
        let bar = bar_of(candle);
        let (total, divisor) = triggers::source_value(&price.source, &bar);
        let hit = watch.observe(&price.operator, total, value * Decimal::from(divisor));
        if !hit
            || bar.end_ms <= job.last_processed_ms
            || triggers::expired(job.expires_ms, bar.end_ms)
        {
            continue;
        }
        let fire = Fire {
            key: format!("price|{tenant_id}|{}|close|{}", job.job_id, bar.start_ms),
            bar,
            name: price.operator.clone(),
            message: String::new(),
            severity: "INFO".into(),
            source_hash: job.source_hash.clone().unwrap_or_default(),
            data_source: batch_feed_state(&batch),
        };
        let signal = alert_signal(tenant_id, job, &fire, now);
        if deliver(store, tenant_id, job, &signal).await {
            job.emitted += 1;
            job.last_fired_ms = Some(now);
            job.fired_bar_ms = Some(fire.bar.start_ms);
            created += 1;
        }
    }
    job.last_processed_ms = closed
        .iter()
        .map(|candle| candle.end_ms as i64)
        .fold(job.last_processed_ms, i64::max);
    Ok(Some(created))
}

/// Returns the feed state of `batch` as the contract spells it.
fn batch_feed_state(batch: &CandleBatch) -> String {
    serde_json::to_value(batch.feed_state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Applies `change` to stored job `job` of `tenant_id` unless it was saved
/// meanwhile (Python `_update`), retrying a few times when a background
/// pass raced it. Returns the stored job, or None when it was deleted or
/// saved again.
pub(crate) async fn update(
    store: &SqlStore,
    tenant_id: &str,
    job: &AlertJob,
    change: impl Fn(&mut AlertJob),
) -> Option<AlertJob> {
    let wanted = job.fingerprint();
    for _ in 0..3 {
        let (mut stored, text) = read(store, tenant_id, &job.job_id).await.ok()?;
        if stored.fingerprint() != wanted {
            return None;
        }
        change(&mut stored);
        match store
            .replace_body(BodyTable::ScriptJobs, &stored.row(tenant_id), &text)
            .await
        {
            Ok(true) => return Some(stored),
            Ok(false) => {}
            Err(err) => {
                eprintln!("alert job store failed: {err}");
                return None;
            }
        }
    }
    None
}

/// Lists the enabled, active jobs with a live frequency, ordered by tenant
/// and id (Python `live_jobs`).
pub(crate) async fn live_jobs(store: &SqlStore) -> Vec<(String, AlertJob)> {
    let rows = match store.bodies(BodyTable::ScriptJobs, None, Some(KIND)).await {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("live alert reload failed: {err}");
            return Vec::new();
        }
    };
    rows.into_iter()
        .filter_map(|row| {
            let job: AlertJob = serde_json::from_str(&row.body).ok()?;
            (job.enabled && job.state == "active" && job.is_live()).then_some((row.tenant_id, job))
        })
        .collect()
}

/// Records and routes live `fires` of `job` of `tenant_id` and stores the
/// firing state (Python `fire`). Returns the stored job, or None when it
/// was edited, paused or deleted meanwhile (nothing is recorded then).
pub(crate) async fn fire(
    store: &SqlStore,
    now: i64,
    tenant_id: &str,
    job: &AlertJob,
    fires: &[Fire],
) -> Option<AlertJob> {
    let (stored, _) = read(store, tenant_id, &job.job_id).await.ok()?;
    if stored.fingerprint() != job.fingerprint() || !stored.enabled || stored.state != "active" {
        return None;
    }
    let mut recorded = 0;
    for fire in fires {
        let signal = alert_signal(tenant_id, &stored, fire, now);
        recorded += i64::from(deliver(store, tenant_id, &stored, &signal).await);
    }
    let bar = fires.last().map(|fire| fire.bar.start_ms);
    update(store, tenant_id, &stored, |job| {
        job.emitted += recorded;
        job.last_fired_ms = Some(now);
        job.fired_bar_ms = bar;
        job.last_checked_ms = Some(now);
        job.last_error = None;
        if job.frequency == "only_once" {
            job.state = "triggered".into();
        }
    })
    .await
}

/// Marks job `job` of `tenant_id` Expired at `now`.
pub(crate) async fn expire(store: &SqlStore, now: i64, tenant_id: &str, job: &AlertJob) {
    update(store, tenant_id, job, |job| {
        job.state = "expired".into();
        job.last_checked_ms = Some(now);
    })
    .await;
}

/// Stores `error` (None clears it) on job `job` of `tenant_id` at `now`.
pub(crate) async fn report(
    store: &SqlStore,
    now: i64,
    tenant_id: &str,
    job: &AlertJob,
    error: Option<String>,
) {
    update(store, tenant_id, job, |job| {
        job.last_error.clone_from(&error);
        job.last_checked_ms = Some(now);
    })
    .await;
}

/// Runs script job `job` of `tenant_id` on its newest bars, the forming
/// one included, with `candle` spliced in so the run sees the latest
/// update (Python `live_run`). Alert and indicator scripts see the forming
/// bar and may raise alerts on it; strategies see closed bars only.
pub async fn live_run(
    v1: &V1,
    host: &ScriptsHost,
    tenant_id: &str,
    job: &AlertJob,
    candle: &Candle,
) -> Result<LiveRun, V1Error> {
    let script_id = job.script_id.clone().unwrap_or_default();
    let pinned = (job.version > 0).then_some(job.version);
    let entry = host.resolve(tenant_id, &script_id, pinned).await?;
    if job
        .source_hash
        .as_ref()
        .is_some_and(|hash| *hash != entry.source_hash)
    {
        return Err(V1Error::validation(CHANGED));
    }
    let provisional = ["alert", "indicator"].contains(&entry.kind.as_str());
    let tf = parse_tf(&job.tf, "tf")?;
    let request = script_request(job, provisional);
    let mut batch = host.fetch(v1, &request, tf).await?;
    splice(&mut batch, candle);
    let result = host
        .run_with(
            v1,
            tenant_id,
            &script_id,
            &request,
            tf,
            Some(&batch),
            provisional,
        )
        .await?;
    let bars = batch
        .candles
        .iter()
        .filter(|candle| candle.is_final || provisional)
        .map(|candle| (candle.start_ms as i64, bar_of(candle)))
        .collect();
    Ok(LiveRun {
        result,
        bars,
        data_source: batch_feed_state(&batch),
    })
}

/// Puts the newest live `candle` into fetched `batch`: it replaces the last
/// candle with the same start or follows a older one.
fn splice(batch: &mut CandleBatch, candle: &Candle) {
    match batch.candles.last_mut() {
        Some(last) if last.start_ms == candle.start_ms => *last = candle.clone(),
        Some(last) if last.start_ms > candle.start_ms => {}
        _ => batch.candles.push(candle.clone()),
    }
}

/// Runs one closed-bar pass over the enabled, active alert jobs, ordered
/// by tenant and id (Python `run_once`): expires jobs past `expires_ms` and
/// evaluates once-per-bar-close jobs; live jobs are the live engine's.
/// Returns the number of new signals.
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
        if !job.enabled || job.state != "active" {
            continue;
        }
        let now = v1.clock.now_ms() as i64;
        if triggers::expired(job.expires_ms, now) {
            expire(store, now, &row.tenant_id, &job).await;
        } else if !job.is_live() {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the decimal string rule of price values.
    #[test]
    fn price_values_are_decimal_strings() {
        for good in ["0", "100", "-1.25", "0.0001", "64210.50"] {
            assert!(valid_decimal(good), "{good}");
        }
        for bad in ["", "-", "01", "1.", ".5", "1e3", "1,5", "+1", " 1"] {
            assert!(!valid_decimal(bad), "{bad}");
        }
    }

    /// Checks that an old stored job reads with the new fields' defaults
    /// and that a job serializes in pydantic's field order.
    #[test]
    fn old_jobs_read_with_defaults() {
        let old = r#"{"script_id":"builtin:channel","version":0,"instrument_id":"mock:perp:BTCUSD","tf":"1m","inputs":{},"subscription_ids":[],"enabled":true,"history_bars":20,"job_id":"j1","created_at_ms":1,"last_processed_ms":2,"last_error":null,"last_checked_ms":null,"emitted":3,"source_hash":"abc","title":"Channel"}"#;
        let job: AlertJob = serde_json::from_str(old).unwrap();
        assert_eq!(
            (
                job.condition.as_str(),
                job.frequency.as_str(),
                job.state.as_str()
            ),
            ("script", "once_per_bar_close", "active")
        );
        let migrated = format!(
            "{},\"condition\":\"script\",\"price\":null,\"frequency\":\"once_per_bar_close\",\
             \"expires_ms\":null,\"message\":\"\",\"state\":\"active\",\"last_fired_ms\":null,\
             \"fired_bar_ms\":null}}",
            &old[..old.len() - 1]
        );
        assert_eq!(serde_json::to_string(&job).unwrap(), migrated);
    }

    /// Checks that the study and sound come last and leave out unset
    /// fields, as pydantic's sparse fields do, and that each kind takes
    /// exactly its own fields.
    #[test]
    fn study_and_sound_are_sparse_and_checked() {
        let text = r#"{"instrument_id":"mock:perp:BTCUSD","tf":"1m","job_id":"j1","created_at_ms":1,"last_processed_ms":2,"sound":{"repeat":0},"study":{"value":"70","kind":"plot","plot":"RSI","operator":"crossing_up"}}"#;
        let job: AlertJob = serde_json::from_str(text).unwrap();
        let json = serde_json::to_string(&job).unwrap();
        assert!(
            json.ends_with(
                r#""fired_bar_ms":null,"study":{"kind":"plot","plot":"RSI","operator":"crossing_up","value":"70"},"sound":{"repeat":0}}"#
            ),
            "{json}"
        );
        let study = job.study.unwrap();
        assert_eq!(study.summary(), "RSI crossing up 70");
        assert!(study.check().is_ok());
        let refused = [
            r#"{"kind":"plot","plot":"RSI","operator":"crossing"}"#,
            r#"{"kind":"plot","plot":"RSI","operator":"crossing","value":"1","other_plot":"MA"}"#,
            r#"{"kind":"plot","operator":"crossing","value":"1"}"#,
            r#"{"kind":"plot","plot":"RSI","operator":"crossing","value":"1","name":"x"}"#,
            r#"{"kind":"alertcondition"}"#,
            r#"{"kind":"alertcondition","name":"Long","plot":"RSI"}"#,
            r#"{"kind":"alert","name":"Long"}"#,
            r#"{"kind":"alert","operator":"crossing"}"#,
        ];
        for body in refused {
            let study: StudyCondition = serde_json::from_str(body).unwrap();
            assert!(study.check().is_err(), "{body}");
        }
        let named: StudyCondition =
            serde_json::from_str(r#"{"kind":"alertcondition","name":"Long entry"}"#).unwrap();
        assert_eq!(named.summary(), "Long entry");
        let any: StudyCondition = serde_json::from_str(r#"{"kind":"alert"}"#).unwrap();
        assert_eq!(any.summary(), "Any alert() call");
        assert_eq!(serde_json::to_string(&any).unwrap(), r#"{"kind":"alert"}"#);
    }

    /// Checks the price identity against the Python service's.
    #[test]
    fn price_identity_hashes_the_normalized_condition() {
        let price = PriceCondition {
            operator: "crossing_up".into(),
            value: "100.50".into(),
            source: "close".into(),
        };
        let (hash, title) = price_identity(&price);
        let expected =
            data_encoding::HEXLOWER.encode(&Sha256::digest(b"price|crossing_up|close|100.5"));
        assert_eq!(hash, expected);
        assert_eq!(title, "Price crossing up 100.5");
    }
}
