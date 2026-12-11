// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Alerts: subscriptions, signal routing, the durable outbox dispatcher
//! with every notification channel, and Python alert jobs. A port of the
//! Python Market service's `alerts` package and of the alert half of
//! `scripts/jobs.py`, on the same tables (`alert_subscriptions`,
//! `alert_outbox`, `python_script_jobs`).
//!
//! The dispatcher claims only deliveries on channels this service has a
//! sender for: a delivery on a channel without credentials stays pending,
//! untouched, so the Python service (or a Rust service configured for it)
//! delivers it later. Deliveries either service queued are delivered by
//! the other with the same retries, backoff and dead letters.

pub mod channels;
pub mod email;
pub mod jobs;
pub mod live;
pub mod model;
pub mod settings;
pub mod triggers;
pub mod webpush;

use crate::api::{V1, auth::Principal, error::V1Error};
use axum::http::StatusCode;
use channels::{DeliveryError, Execution, Line, Telegram, Webhook, WhatsApp};
use joseph_market_store::{
    AlertOutbox, DeliveryRecord, DeliveryStatus, SqlStore, SubscriptionStore,
};
use model::{Subscription, USER_CHANNELS};
use serde_json::{Map, Value, json};
use settings::AlertSettings;
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Deliveries claimed per pass.
const BATCH: u64 = 50;
/// How long a claimed delivery stays hidden from other workers.
const LEASE_MS: u64 = 30_000;
/// Attempts after which a failing delivery is dead-lettered.
const MAX_ATTEMPTS: u32 = 6;

/// The sender of each configured channel; UI is always configured.
#[derive(Default)]
pub struct Senders {
    /// Telegram Bot API.
    pub telegram: Option<Telegram>,
    /// LINE Messaging API.
    pub line: Option<Line>,
    /// Signed HTTPS webhooks.
    pub webhook: Option<Webhook>,
    /// SMTP e-mail.
    pub email: Option<email::Smtp>,
    /// WhatsApp Cloud API.
    pub whatsapp: Option<WhatsApp>,
    /// Encrypted Web Push.
    pub web_push: Option<webpush::WebPush>,
    /// Execution service intake.
    pub execution: Option<Execution>,
}

impl Senders {
    /// Builds the senders `settings` configures, against the production
    /// endpoints (Python `bootstrap._senders`).
    ///
    /// # Errors
    ///
    /// Returns why the Web Push key pair or contact is invalid.
    pub fn from_settings(settings: &AlertSettings, store: &Arc<SqlStore>) -> Result<Self, String> {
        let web_push = match &settings.web_push {
            Some(push) => Some(webpush::WebPush::new(
                webpush::Vapid::new(&push.private_key, &push.public_key, &push.contact)?,
                store.clone(),
            )?),
            None => None,
        };
        Ok(Self {
            telegram: settings.telegram_bot_token.clone().map(|token| Telegram {
                token,
                base_url: "https://api.telegram.org".into(),
            }),
            line: settings.line_channel_token.clone().map(|token| Line {
                token,
                base_url: "https://api.line.me".into(),
            }),
            webhook: settings.webhook_secret.clone().map(|secret| Webhook {
                secret,
                allow_insecure_localhost: false,
            }),
            email: settings.smtp.as_ref().map(|smtp| email::Smtp {
                host: smtp.host.clone(),
                port: smtp.port,
                from: smtp.from.clone(),
                username: smtp.username.clone(),
                password: smtp.password.clone(),
                starttls: true,
                tls: email::default_tls(),
                local_hostname: email::local_hostname(),
            }),
            whatsapp: settings.whatsapp.as_ref().map(|wa| {
                WhatsApp::new(
                    wa.token.clone(),
                    &wa.phone_id,
                    wa.template.clone(),
                    wa.language.clone(),
                    &wa.version,
                    "https://graph.facebook.com",
                )
            }),
            web_push,
            execution: settings.service_token.clone().map(|token| Execution {
                base_url: settings.execution_url.clone(),
                token,
            }),
        })
    }

    /// Returns the channels with a sender, in the channel order.
    pub fn channels(&self) -> Vec<&'static str> {
        let configured = [
            true,
            self.telegram.is_some(),
            self.whatsapp.is_some(),
            self.web_push.is_some(),
            self.line.is_some(),
            self.email.is_some(),
            self.webhook.is_some(),
            self.execution.is_some(),
        ];
        model::CHANNELS
            .iter()
            .zip(configured)
            .filter_map(|(channel, on)| on.then_some(*channel))
            .collect()
    }
}

/// The alerts application: settings, store, HTTP client and senders.
pub struct AlertsHost {
    /// Settings.
    pub settings: AlertSettings,
    /// Subscription, outbox, signal and job storage.
    pub store: Arc<SqlStore>,
    /// Senders of the configured channels.
    pub senders: Senders,
    /// HTTP client of the HTTP senders; it follows no redirects.
    http: reqwest::Client,
    /// Wakes the live alert engine after a local save or delete of a job.
    pub live_wake: tokio::sync::Notify,
}

impl AlertsHost {
    /// Returns the host of `settings` on `store` with the production
    /// senders.
    ///
    /// # Errors
    ///
    /// Returns why a channel's configuration is invalid.
    pub fn new(settings: AlertSettings, store: Arc<SqlStore>) -> Result<Arc<Self>, String> {
        let senders = Senders::from_settings(&settings, &store)?;
        Self::with_senders(settings, store, senders)
    }

    /// Returns the host of `settings` on `store` with `senders`.
    ///
    /// # Errors
    ///
    /// Returns why the HTTP client could not be built.
    pub fn with_senders(
        settings: AlertSettings,
        store: Arc<SqlStore>,
        senders: Senders,
    ) -> Result<Arc<Self>, String> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| format!("alert HTTP client: {err}"))?;
        Ok(Arc::new(Self {
            settings,
            store,
            senders,
            http,
            live_wake: tokio::sync::Notify::new(),
        }))
    }

    /// Returns the subscriptions of `tenant_id` this service can read.
    pub async fn subscriptions(&self, tenant_id: &str) -> Result<Vec<Subscription>, V1Error> {
        let rows = self
            .store
            .subscriptions(tenant_id)
            .await
            .map_err(internal)?;
        Ok(rows
            .iter()
            .filter_map(|row| Subscription::from_stored(&row.body))
            .collect())
    }
}

/// Maps a store failure to a 500 `INTERNAL` error.
pub fn internal(err: impl std::fmt::Display) -> V1Error {
    eprintln!("alert store failed: {err}");
    V1Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An internal error occurred.",
        true,
    )
}

/// Returns the alerts host of `v1`, or 422 `UNSUPPORTED` without a database.
pub fn host(v1: &V1) -> Result<&Arc<AlertsHost>, V1Error> {
    v1.alerts
        .as_ref()
        .ok_or_else(|| V1Error::unsupported("alerts need a database; set JOSEPH_RUST_DATABASE_URL"))
}

/// Returns the current UTC time in epoch milliseconds.
fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Lists the caller's subscriptions on user channels with the configured
/// channels (contract `AlertSubscriptionList`).
pub async fn list(host: &AlertsHost, principal: &Principal) -> Result<Value, V1Error> {
    let subscriptions: Vec<Value> = host
        .subscriptions(&principal.tenant_id)
        .await?
        .iter()
        .filter(|sub| USER_CHANNELS.contains(&sub.channel.as_str()))
        .map(Subscription::contract)
        .collect();
    let mut configured = host.senders.channels();
    configured.sort_unstable();
    Ok(json!({
        "subscriptions": subscriptions,
        "configured_channels": configured,
        "web_push_public_key": host
            .senders
            .web_push
            .as_ref()
            .and(host.settings.web_push.as_ref())
            .map(|push| push.public_key.clone()),
    }))
}

/// Creates or replaces one of the caller's subscriptions; a WEB_PUSH update
/// without a registration keeps the stored one (Python `upsert`).
pub async fn upsert(
    host: &AlertsHost,
    principal: &Principal,
    subscription_id: &str,
    body: &Map<String, Value>,
) -> Result<Value, V1Error> {
    let mut subscription = model::from_contract(&principal.tenant_id, subscription_id, body)?;
    if subscription.channel == "WEB_PUSH" && subscription.web_push.is_none() {
        let old = host
            .subscriptions(&principal.tenant_id)
            .await?
            .into_iter()
            .find(|row| {
                row.subscription_id == subscription_id
                    && row.channel == "WEB_PUSH"
                    && row.target == subscription.target
            });
        subscription.web_push = old.and_then(|old| old.web_push);
        if subscription.web_push.is_none() {
            return Err(V1Error::validation(
                "register this device before saving push notifications",
            ));
        }
    }
    host.store
        .upsert_subscription(
            &principal.tenant_id,
            &subscription.subscription_id,
            &subscription.stored(),
        )
        .await
        .map_err(internal)?;
    Ok(subscription.contract())
}

/// Deletes one of the caller's subscriptions (404 when absent).
pub async fn delete(
    host: &AlertsHost,
    principal: &Principal,
    subscription_id: &str,
) -> Result<(), V1Error> {
    let removed = host
        .store
        .delete_subscription(&principal.tenant_id, subscription_id)
        .await
        .map_err(internal)?;
    if !removed {
        return Err(V1Error::not_found("notification subscription not found"));
    }
    Ok(())
}

/// Returns the public status of delivery `delivery_id` of the caller
/// (contract `AlertDelivery`).
pub async fn delivery(
    host: &AlertsHost,
    principal: &Principal,
    delivery_id: &str,
) -> Result<Value, V1Error> {
    let row = host.store.get(delivery_id).await.map_err(internal)?;
    let Some(row) = row.filter(|row| row.tenant_id == principal.tenant_id) else {
        return Err(V1Error::not_found("notification delivery not found"));
    };
    Ok(json!({
        "delivery_id": row.delivery_id,
        "channel": row.channel,
        "status": row.status.as_str(),
        "attempts": row.attempts,
        "last_error": row.last_error,
    }))
}

/// Queues a notification-only test to an enabled, configured subscription
/// of the caller (Python `test`).
pub async fn test(
    host: &AlertsHost,
    principal: &Principal,
    subscription_id: &str,
) -> Result<Value, V1Error> {
    let subscription = host
        .subscriptions(&principal.tenant_id)
        .await?
        .into_iter()
        .find(|row| row.subscription_id == subscription_id)
        .ok_or_else(|| V1Error::not_found("notification subscription not found"))?;
    if !subscription.enabled
        || !USER_CHANNELS.contains(&subscription.channel.as_str())
        || !host
            .senders
            .channels()
            .contains(&subscription.channel.as_str())
    {
        return Err(V1Error::unsupported(
            "enable this destination and configure server credentials before sending a test",
        ));
    }
    let now = system_now_ms();
    let delivery_id = format!("test-{}", crate::scripts::ids_hex(32));
    let record = DeliveryRecord {
        delivery_id: delivery_id.clone(),
        idempotency_key: delivery_id.clone(),
        tenant_id: principal.tenant_id.clone(),
        channel: subscription.channel,
        target: subscription.target,
        payload: json!({"kind": "NOTIFICATION_TEST"}),
        status: DeliveryStatus::Pending,
        attempts: 0,
        next_attempt_ms: now,
        last_error: None,
        created_at_ms: now,
        delivered_at_ms: None,
    };
    host.store.enqueue(&record).await.map_err(internal)?;
    delivery(host, principal, &delivery_id).await
}

/// Routes a newly recorded `signal` to the UI, the tenant's subscriptions
/// on `channels` and, when `forward` holds, the Execution service, and
/// queues the deliveries (Python `AlertDispatcher.route`).
pub async fn enqueue_signal(
    store: &SqlStore,
    signal: &Value,
    channels: &BTreeSet<String>,
    now_ms: u64,
    forward: bool,
) {
    for record in &route_signal(store, signal, channels, now_ms, forward).await {
        if let Err(err) = store.enqueue(record).await {
            eprintln!("outbox enqueue failed: {err}");
        }
    }
}

/// Returns the deliveries of a new `signal` to the UI, the tenant's
/// subscriptions on `channels` and, when `forward` holds, the Execution
/// service, without queueing them, for callers that queue them in their own
/// transaction (Python `deliveries.route`).
pub async fn route_signal(
    store: &SqlStore,
    signal: &Value,
    channels: &BTreeSet<String>,
    now_ms: u64,
    forward: bool,
) -> Vec<joseph_market_store::DeliveryRecord> {
    let tenant = signal["tenant_id"].as_str().unwrap_or_default();
    let subscriptions: Vec<Subscription> = match store.subscriptions(tenant).await {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| Subscription::from_stored(&row.body))
            .collect(),
        Err(err) => {
            eprintln!("subscription read failed: {err}");
            Vec::new()
        }
    };
    let routed = model::route(
        signal,
        &subscriptions,
        channels,
        now_ms,
        Some(&format!("tenant:{tenant}")),
        forward,
    );
    for (subscription_id, reason) in &routed.suppressed {
        eprintln!(
            "signal {} suppressed for {subscription_id}: {reason}",
            signal["signal_id"].as_str().unwrap_or_default()
        );
    }
    routed.deliveries
}

/// Counts of one outbox pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeliveryStats {
    /// Successful deliveries.
    pub delivered: usize,
    /// Failures scheduled for retry.
    pub retried: usize,
    /// Deliveries dead-lettered.
    pub dead: usize,
}

/// Sends `record` on its channel; None when the channel has no sender.
async fn send(
    v1: &V1,
    host: &AlertsHost,
    record: &DeliveryRecord,
) -> Option<Result<(), DeliveryError>> {
    let senders = &host.senders;
    let http = &host.http;
    Some(match record.channel.as_str() {
        "UI" => {
            v1.hub.publish(
                "signals",
                "signal.created",
                record.payload.clone(),
                Some(record.tenant_id.clone()),
            );
            Ok(())
        }
        "TELEGRAM" => senders.telegram.as_ref()?.send(http, record).await,
        "LINE" => senders.line.as_ref()?.send(http, record).await,
        "WEBHOOK" => senders.webhook.as_ref()?.send(http, record).await,
        "EMAIL" => senders.email.as_ref()?.send(record).await,
        "WHATSAPP" => senders.whatsapp.as_ref()?.send(http, record).await,
        "WEB_PUSH" => senders.web_push.as_ref()?.send(record).await,
        "EXECUTION" => senders.execution.as_ref()?.send(http, record).await,
        _ => return None,
    })
}

/// Delivers the due outbox records on configured channels once (Python
/// `OutboxWorker.run_once`): a failure is retried after the channel's
/// `Retry-After` or the exponential backoff, and dead-lettered when it is
/// not retryable or the attempts are used up.
pub async fn deliver_once(v1: &V1) -> DeliveryStats {
    let mut stats = DeliveryStats::default();
    let Some(host) = v1.alerts.as_ref() else {
        return stats;
    };
    let now = v1.clock.now_ms();
    let channels = host.senders.channels();
    let records = match host.store.due_on(now, BATCH, LEASE_MS, &channels).await {
        Ok(records) => records,
        Err(err) => {
            eprintln!("outbox pass failed: {err}");
            return stats;
        }
    };
    for record in records {
        let attempts = record.attempts + 1;
        // Claimed channels all have senders; a record of another channel
        // (impossible here) is left to its lease.
        let Some(outcome) = send(v1, host, &record).await else {
            continue;
        };
        let marked = match outcome {
            Ok(()) => {
                stats.delivered += 1;
                host.store
                    .mark_delivered(&record.delivery_id, now, attempts)
                    .await
            }
            Err(err) => {
                let dead = !err.retryable || attempts >= MAX_ATTEMPTS;
                let delay = err
                    .retry_after_ms
                    .filter(|ms| *ms > 0)
                    .unwrap_or_else(|| model::backoff_ms(attempts));
                if dead {
                    stats.dead += 1;
                } else {
                    stats.retried += 1;
                }
                eprintln!(
                    "delivery {} on {} failed (attempt {attempts}): {}",
                    record.delivery_id, record.channel, err.message
                );
                host.store
                    .mark_failed(
                        &record.delivery_id,
                        attempts,
                        &err.message,
                        now + delay,
                        dead,
                    )
                    .await
            }
        };
        if let Err(err) = marked {
            eprintln!("outbox update failed: {err}");
        }
    }
    stats
}

/// Starts the outbox delivery loop and, with the scripts API, the alert
/// job loop and the live alert engine of `v1`.
pub fn spawn_background(v1: &Arc<V1>) {
    let Some(interval) = v1.alerts.as_ref().map(|host| host.settings.interval) else {
        return;
    };
    let delivery = v1.clone();
    tokio::spawn(async move {
        loop {
            deliver_once(&delivery).await;
            tokio::time::sleep(interval).await;
        }
    });
    jobs::spawn_loop(v1.clone());
    live::LiveAlerts::spawn(v1);
}
