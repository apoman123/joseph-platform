// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Alert routing, subscriptions, quiet hours and message formatting: a port
//! of the Python service's `alerts/domain/model.py` and of the subscription
//! parsing in `alerts/app/subscriptions.py` and `alerts/adapters/sql.py`.
//!
//! Signals stay contract JSON objects; subscriptions are parsed from and
//! written to the Python service's stored JSON, so either service routes
//! the other's subscriptions the same way.

use crate::api::error::{V1Error, py_repr};
use jiff::{Timestamp, civil::Time, tz::TimeZone};
use joseph_market_store::{DeliveryRecord, DeliveryStatus, pyjson};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Every delivery channel, as stored and sent on the wire.
pub const CHANNELS: [&str; 8] = [
    "UI",
    "TELEGRAM",
    "WHATSAPP",
    "WEB_PUSH",
    "LINE",
    "EMAIL",
    "WEBHOOK",
    "EXECUTION",
];
/// Channels users subscribe to; UI and EXECUTION deliveries are implicit.
pub const USER_CHANNELS: [&str; 6] = [
    "TELEGRAM", "WHATSAPP", "WEB_PUSH", "LINE", "EMAIL", "WEBHOOK",
];
/// Channels silenced during quiet hours.
const PUSH_CHANNELS: [&str; 5] = ["TELEGRAM", "WHATSAPP", "WEB_PUSH", "LINE", "EMAIL"];
/// Strategy modes whose entries are forwarded to the Execution service.
const FORWARDED_MODES: [&str; 3] = ["PAPER", "SHADOW", "AUTO_LIVE"];
/// Signal kinds of the contract, sorted.
pub const SIGNAL_KINDS: [&str; 3] = ["CUSTOM_ALERT", "ENTRY_CONFIRMED", "POSITION_EXITED"];
/// Severities from lowest to highest.
const SEVERITIES: [&str; 4] = ["INFO", "WARNING", "ENTRY", "CRITICAL"];
/// The message of every invalid browser registration.
const BAD_PUSH: &str = "invalid Web Push registration or device identifier";
/// Push services a browser registration may name.
const PUSH_HOSTS: [&str; 3] = [
    "fcm.googleapis.com",
    "updates.push.services.mozilla.com",
    "web.push.apple.com",
];
/// Host suffixes of push services a registration may name.
const PUSH_SUFFIXES: [&str; 3] = [
    ".push.services.mozilla.com",
    ".push.apple.com",
    ".notify.windows.com",
];

/// Returns the hex SHA-256 of `text`.
pub fn sha256_hex(text: &[u8]) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Formats `value` like Python's `str()` of the decoded JSON value.
pub fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

/// Returns Python's truthiness of a decoded JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Returns the rank of `severity` for minimum-severity routing; 0 for an
/// unknown severity.
fn severity_rank(severity: &str) -> usize {
    SEVERITIES
        .iter()
        .position(|known| *known == severity)
        .unwrap_or(0)
}

/// Returns a JSON array of strings as a set, or an empty set for anything
/// else (Python `_strings`).
fn strings(value: Option<&Value>) -> BTreeSet<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|item| py_str(Some(item))).collect(),
        _ => BTreeSet::new(),
    }
}

/// Migrates a stored kinds filter to the current signal kinds (Python
/// `current_kinds`): unknown kinds are dropped, and a filter left empty by
/// that becomes every current kind.
fn current_kinds(kinds: BTreeSet<String>) -> BTreeSet<String> {
    let kept: BTreeSet<String> = kinds
        .iter()
        .filter(|kind| SIGNAL_KINDS.contains(&kind.as_str()))
        .cloned()
        .collect();
    if !kinds.is_empty() && kept.is_empty() {
        return SIGNAL_KINDS.iter().map(|kind| (*kind).to_owned()).collect();
    }
    kept
}

/// Parses an ISO time like Python's `datetime.time.fromisoformat` for the
/// forms without an offset: `HH`, `HH:MM`, `HH:MM:SS`, `HH:MM:SS.fff[fff]`
/// and their compact forms.
pub fn parse_time(text: &str) -> Option<Time> {
    let digits = |part: &str| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_digit());
    let (main, fraction) = match text.split_once(['.', ',']) {
        Some((main, fraction)) => (main, Some(fraction)),
        None => (text, None),
    };
    let parts: Vec<&str> = if main.contains(':') {
        main.split(':').collect()
    } else if main.len() % 2 == 0 && main.len() <= 6 {
        (0..main.len() / 2)
            .map(|i| &main[2 * i..2 * i + 2])
            .collect()
    } else {
        return None;
    };
    if parts.is_empty() || parts.len() > 3 || !parts.iter().all(|part| digits(part)) {
        return None;
    }
    if fraction.is_some() && parts.len() != 3 {
        return None;
    }
    let number = |index: usize| parts.get(index).map_or(Some(0), |part| part.parse().ok());
    let nanos = match fraction {
        None => 0,
        Some(fraction)
            if [3, 6].contains(&fraction.len())
                && fraction.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            let micros: i32 = format!("{fraction:0<6}").parse().ok()?;
            micros * 1_000
        }
        Some(_) => return None,
    };
    Time::new(number(0)?, number(1)?, number(2)?, nanos).ok()
}

/// Formats `time` like Python's `time.isoformat()`.
fn iso_time(time: Time) -> String {
    let micros = time.subsec_nanosecond() / 1_000;
    if micros == 0 {
        format!(
            "{:02}:{:02}:{:02}",
            time.hour(),
            time.minute(),
            time.second()
        )
    } else {
        format!(
            "{:02}:{:02}:{:02}.{micros:06}",
            time.hour(),
            time.minute(),
            time.second()
        )
    }
}

/// A daily window in which push notifications are held back.
#[derive(Clone, Debug, PartialEq)]
pub struct QuietHours {
    /// Local start, inclusive.
    pub start: Time,
    /// Local end, exclusive; earlier than `start` spans midnight.
    pub end: Time,
    /// IANA time zone.
    pub tz: String,
    /// Severities delivered even when quiet.
    pub bypass_severities: BTreeSet<String>,
}

impl QuietHours {
    /// Returns whether `ts_ms` falls inside the window.
    pub fn is_quiet(&self, ts_ms: u64) -> bool {
        let Ok(zone) = TimeZone::get(&self.tz) else {
            return false;
        };
        let Ok(instant) = Timestamp::from_millisecond(ts_ms as i64) else {
            return false;
        };
        let local = instant.to_zoned(zone).time();
        if self.start <= self.end {
            self.start <= local && local < self.end
        } else {
            local >= self.start || local < self.end
        }
    }

    /// Returns the stored JSON object (ISO times).
    fn stored(&self) -> Value {
        json!({
            "start": iso_time(self.start),
            "end": iso_time(self.end),
            "tz": self.tz,
            "bypass_severities": self.bypass_severities,
        })
    }

    /// Returns the contract object (`HH:MM` times).
    fn contract(&self) -> Value {
        json!({
            "start": format!("{:02}:{:02}", self.start.hour(), self.start.minute()),
            "end": format!("{:02}:{:02}", self.end.hour(), self.end.minute()),
            "tz": self.tz,
            "bypass_severities": self.bypass_severities,
        })
    }
}

/// A private browser registration for encrypted Web Push delivery. It is
/// stored with the subscription and never returned by the API.
#[derive(Clone, PartialEq)]
pub struct WebPushRegistration {
    /// HTTPS capability URL of the browser push service.
    pub endpoint: String,
    /// Base64url uncompressed P-256 public key.
    pub p256dh: String,
    /// Base64url authentication secret.
    pub auth: String,
}

impl std::fmt::Debug for WebPushRegistration {
    /// Writes the registration without its capability URL or keys.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("WebPushRegistration(***)")
    }
}

impl WebPushRegistration {
    /// Returns the stored `{endpoint, keys}` object.
    fn stored(&self) -> Value {
        json!({"endpoint": self.endpoint, "keys": {"p256dh": self.p256dh, "auth": self.auth}})
    }
}

/// A tenant's request to receive signals on a channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Subscription {
    /// Public identifier.
    pub subscription_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Channel token.
    pub channel: String,
    /// Chat id, phone number, device id, LINE id, address or URL.
    pub target: String,
    /// Signal kinds to receive; empty means all.
    pub kinds: BTreeSet<String>,
    /// Lowest severity delivered.
    pub min_severity: String,
    /// Strategies to receive; empty means all.
    pub strategy_ids: BTreeSet<String>,
    /// Whether active.
    pub enabled: bool,
    /// Optional quiet hours (push channels only).
    pub quiet_hours: Option<QuietHours>,
    /// Browser registration of a WEB_PUSH subscription.
    pub web_push: Option<WebPushRegistration>,
}

impl Subscription {
    /// Returns whether this subscription admits `signal` (Python `wants`).
    pub fn wants(&self, signal: &Value) -> bool {
        if !self.enabled || signal["tenant_id"].as_str() != Some(self.tenant_id.as_str()) {
            return false;
        }
        let kind = signal["kind"].as_str().unwrap_or_default();
        if !self.kinds.is_empty() && !self.kinds.contains(kind) {
            return false;
        }
        let strategy = signal["strategy_id"].as_str().unwrap_or_default();
        if !self.strategy_ids.is_empty() && !self.strategy_ids.contains(strategy) {
            return false;
        }
        severity_rank(signal["severity"].as_str().unwrap_or_default())
            >= severity_rank(&self.min_severity)
    }

    /// Returns the contract `AlertSubscription` (Python `to_contract`).
    pub fn contract(&self) -> Value {
        json!({
            "subscription_id": self.subscription_id,
            "channel": self.channel,
            "target": self.target,
            "kinds": self.kinds,
            "min_severity": self.min_severity,
            "strategy_ids": self.strategy_ids,
            "enabled": self.enabled,
            "quiet_hours": self.quiet_hours.as_ref().map(QuietHours::contract),
        })
    }

    /// Returns the stored JSON text (Python `_subscription_json`).
    pub fn stored(&self) -> String {
        pyjson::dumps(&json!({
            "subscription_id": self.subscription_id,
            "tenant_id": self.tenant_id,
            "channel": self.channel,
            "target": self.target,
            "kinds": self.kinds,
            "min_severity": self.min_severity,
            "strategy_ids": self.strategy_ids,
            "enabled": self.enabled,
            "quiet_hours": self.quiet_hours.as_ref().map(QuietHours::stored),
            "web_push": self.web_push.as_ref().map(WebPushRegistration::stored),
        }))
    }

    /// Parses stored JSON text (Python `_subscription_from_json`); None for
    /// a row this service cannot read.
    pub fn from_stored(text: &str) -> Option<Self> {
        let data: Value = serde_json::from_str(text).ok()?;
        let channel = data["channel"].as_str()?;
        if !CHANNELS.contains(&channel) {
            return None;
        }
        let quiet_hours = match &data["quiet_hours"] {
            Value::Object(quiet) => Some(QuietHours {
                start: parse_time(quiet.get("start")?.as_str()?)?,
                end: parse_time(quiet.get("end")?.as_str()?)?,
                tz: quiet
                    .get("tz")
                    .and_then(Value::as_str)
                    .unwrap_or("UTC")
                    .to_owned(),
                bypass_severities: strings(quiet.get("bypass_severities")),
            }),
            _ => None,
        };
        let web_push = match &data["web_push"] {
            push if truthy(push) => Some(WebPushRegistration {
                endpoint: push["endpoint"].as_str()?.to_owned(),
                p256dh: push["keys"]["p256dh"].as_str()?.to_owned(),
                auth: push["keys"]["auth"].as_str()?.to_owned(),
            }),
            _ => None,
        };
        Some(Self {
            subscription_id: data["subscription_id"].as_str()?.to_owned(),
            tenant_id: data["tenant_id"].as_str()?.to_owned(),
            channel: channel.to_owned(),
            target: data["target"].as_str()?.to_owned(),
            kinds: current_kinds(strings(data.get("kinds"))),
            min_severity: data
                .get("min_severity")
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_owned(),
            strategy_ids: strings(data.get("strategy_ids")),
            enabled: data.get("enabled").is_none_or(truthy),
            quiet_hours,
            web_push,
        })
    }
}

/// Returns whether `id` matches Python's `^[a-z0-9][a-z0-9-]{0,62}$` with
/// `re.match` (which lets `$` match before one trailing newline).
fn valid_subscription_id(id: &str) -> bool {
    let id = id.strip_suffix('\n').unwrap_or(id);
    let mut bytes = id.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.len() <= 63
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Checks that `target` is plausible for `channel` (Python
/// `_validate_target`).
fn validate_target(channel: &str, target: &str) -> Result<(), V1Error> {
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let valid = match channel {
        "TELEGRAM" => {
            let number = target.strip_prefix('-').unwrap_or(target);
            let name = target.strip_prefix('@');
            ((1..=20).contains(&number.len()) && digits(number))
                || name.is_some_and(|name| {
                    (5..=32).contains(&name.len())
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                })
        }
        "WHATSAPP" => target.strip_prefix('+').is_some_and(|number| {
            (7..=15).contains(&number.len()) && digits(number) && !number.starts_with('0')
        }),
        "WEB_PUSH" => target.strip_prefix("device-").is_some_and(|hex| {
            hex.len() == 32
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }),
        "LINE" => {
            let mut chars = target.chars();
            matches!(chars.next(), Some('U' | 'C' | 'R'))
                && target.len() == 33
                && chars.all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
        }
        "EMAIL" => target.split_once('@').is_some_and(|(local, domain)| {
            let plain = |text: &str| !text.is_empty() && !text.contains(char::is_whitespace);
            plain(local)
                && plain(domain)
                && !domain.contains('@')
                && domain
                    .char_indices()
                    .any(|(index, ch)| ch == '.' && index > 0 && index + 1 < domain.len())
        }),
        _ => target.starts_with("https://"),
    };
    if valid {
        return Ok(());
    }
    let hint = match channel {
        "TELEGRAM" => "a numeric chat id or @channel name",
        "WHATSAPP" => "an international number such as +14155552671",
        "WEB_PUSH" => "a registered device identifier",
        "LINE" => "a LINE user/group id (U, C or R followed by 32 hex)",
        "EMAIL" => "an e-mail address",
        _ => "an https:// URL",
    };
    Err(V1Error::validation(format!(
        "{channel} target must be {hint}"
    )))
}

/// Decodes base64url text like Python's `b64decode(text + padding,
/// altchars=b"-_", validate=True)`.
pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut spec = data_encoding::Specification::new();
    spec.symbols
        .push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/");
    spec.padding = Some('=');
    spec.check_trailing_bits = false;
    let encoding = spec.encoding().ok()?;
    let mut normal: String = text
        .chars()
        .map(|ch| match ch {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    let pad = (4 - normal.len() % 4) % 4;
    normal.extend(std::iter::repeat_n('=', pad));
    encoding.decode(normal.as_bytes()).ok()
}

/// Returns whether `point` is an uncompressed point on P-256.
fn on_curve(point: &[u8]) -> bool {
    use ring::{agreement, rand::SystemRandom};
    let Ok(key) =
        agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
    else {
        return false;
    };
    agreement::agree_ephemeral(
        key,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, point),
        |_| (),
    )
    .is_ok()
}

/// Validates a private browser registration (Python `_push_registration`).
fn push_registration(
    value: Option<&Value>,
    target: &str,
) -> Result<Option<WebPushRegistration>, V1Error> {
    let bad = || V1Error::validation(BAD_PUSH);
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Value::Object(value) = value else {
        return Err(bad());
    };
    let endpoint = py_str(Some(value.get("endpoint").ok_or_else(bad)?));
    let url = reqwest::Url::parse(&endpoint).map_err(|_| bad())?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = PUSH_HOSTS.contains(&host.as_str())
        || PUSH_SUFFIXES.iter().any(|suffix| host.ends_with(suffix));
    if !allowed
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some_and(|port| port != 443)
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
        || endpoint.len() > 2048
    {
        return Err(bad());
    }
    let Some(Value::Object(keys)) = value.get("keys") else {
        return Err(bad());
    };
    let public = py_str(Some(keys.get("p256dh").ok_or_else(bad)?));
    let auth = py_str(Some(keys.get("auth").ok_or_else(bad)?));
    let public_bytes = b64url_decode(&public).ok_or_else(bad)?;
    let auth_bytes = b64url_decode(&auth).ok_or_else(bad)?;
    if public_bytes.len() != 65 || public_bytes[0] != 4 || auth_bytes.len() != 16 {
        return Err(bad());
    }
    if target != format!("device-{}", &sha256_hex(endpoint.as_bytes())[..32]) {
        return Err(bad());
    }
    if !on_curve(&public_bytes) {
        return Err(bad());
    }
    Ok(Some(WebPushRegistration {
        endpoint,
        p256dh: public,
        auth,
    }))
}

/// Builds a subscription of `tenant_id` from a contract body (Python
/// `from_contract`), with the Python service's checks and messages.
pub fn from_contract(
    tenant_id: &str,
    subscription_id: &str,
    body: &Map<String, Value>,
) -> Result<Subscription, V1Error> {
    if !valid_subscription_id(subscription_id) {
        return Err(V1Error::validation("invalid subscription_id"));
    }
    if body
        .get("subscription_id")
        .is_some_and(|id| id.as_str() != Some(subscription_id))
    {
        return Err(V1Error::validation(
            "subscription_id in the body does not match the path",
        ));
    }
    let channel = body
        .get("channel")
        .map_or_else(String::new, |value| py_str(Some(value)));
    if !USER_CHANNELS.contains(&channel.as_str()) {
        return Err(V1Error::validation(format!(
            "channel must be one of {}",
            USER_CHANNELS.join(", ")
        )));
    }
    let target = body
        .get("target")
        .map_or_else(String::new, |value| py_str(Some(value)))
        .trim()
        .to_owned();
    validate_target(&channel, &target)?;
    let severity = body
        .get("min_severity")
        .map_or_else(|| "INFO".to_owned(), |value| py_str(Some(value)));
    if !SEVERITIES.contains(&severity.as_str()) {
        return Err(V1Error::validation("invalid min_severity"));
    }
    let quiet_hours = match body.get("quiet_hours") {
        Some(Value::Object(quiet)) => {
            let tz = quiet
                .get("tz")
                .map_or_else(|| "UTC".to_owned(), |value| py_str(Some(value)));
            if TimeZone::get(&tz).is_err() {
                return Err(V1Error::validation(format!(
                    "unknown time zone {}",
                    py_repr(&tz)
                )));
            }
            let bypass = match quiet.get("bypass_severities") {
                None => BTreeSet::from(["CRITICAL".to_owned()]),
                value => strings(value),
            };
            let time = |name: &str| {
                let text = quiet
                    .get(name)
                    .map_or_else(String::new, |value| py_str(Some(value)));
                parse_time(&text)
                    .ok_or_else(|| V1Error::validation(format!("invalid time {}", py_repr(&text))))
            };
            Some(QuietHours {
                start: time("start")?,
                end: time("end")?,
                tz,
                bypass_severities: bypass,
            })
        }
        _ => None,
    };
    let kinds = match body.get("kinds") {
        None => BTreeSet::new(),
        value => strings(value),
    };
    let unknown: Vec<&str> = kinds
        .iter()
        .map(String::as_str)
        .filter(|kind| !SIGNAL_KINDS.contains(kind))
        .collect();
    if !unknown.is_empty() {
        return Err(V1Error::validation(format!(
            "unknown signal kinds {}; use {}",
            unknown.join(", "),
            SIGNAL_KINDS.join(", ")
        )));
    }
    let web_push = if channel == "WEB_PUSH" {
        push_registration(body.get("web_push"), &target)?
    } else {
        None
    };
    Ok(Subscription {
        subscription_id: subscription_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        channel,
        target,
        kinds,
        min_severity: severity,
        strategy_ids: match body.get("strategy_ids") {
            None => BTreeSet::new(),
            value => strings(value),
        },
        enabled: body.get("enabled").is_none_or(truthy),
        quiet_hours,
        web_push,
    })
}

/// Returns the delivery id derived from an idempotency key (Python
/// `ids.stable_id("dlv", key)`).
pub fn delivery_id(key: &str) -> String {
    format!("dlv-{}", &sha256_hex(key.as_bytes())[..12])
}

/// Builds the pending delivery of `signal` to `channel` and `target`
/// (Python `new_delivery`).
pub fn new_delivery(signal: &Value, channel: &str, target: &str, now_ms: u64) -> DeliveryRecord {
    let signal_id = signal["signal_id"].as_str().unwrap_or_default();
    let key = format!("{signal_id}:{channel}:{target}");
    DeliveryRecord {
        delivery_id: delivery_id(&key),
        idempotency_key: key,
        tenant_id: signal["tenant_id"].as_str().unwrap_or_default().to_owned(),
        channel: channel.to_owned(),
        target: target.to_owned(),
        payload: signal.clone(),
        status: DeliveryStatus::Pending,
        attempts: 0,
        next_attempt_ms: now_ms,
        last_error: None,
        created_at_ms: now_ms,
        delivered_at_ms: None,
    }
}

/// The routing decision for one signal.
#[derive(Debug, Default)]
pub struct Routed {
    /// Deliveries to enqueue.
    pub deliveries: Vec<DeliveryRecord>,
    /// `(subscription_id, reason)` pairs held back.
    pub suppressed: Vec<(String, String)>,
}

/// Decides the deliveries of a newly recorded `signal` (Python `route`):
/// the implicit UI delivery when `strategy_channels` allows UI, one per
/// matching subscription in id order (suppressed when the strategy does not
/// allow its channel, or during its quiet hours on a push channel unless
/// the severity bypasses them), and the Execution service for forwarded
/// entries.
pub fn route(
    signal: &Value,
    subscriptions: &[Subscription],
    strategy_channels: &BTreeSet<String>,
    now_ms: u64,
    ui_target: Option<&str>,
    forward_execution: bool,
) -> Routed {
    let mut routed = Routed::default();
    if let Some(target) = ui_target
        && strategy_channels.contains("UI")
    {
        routed
            .deliveries
            .push(new_delivery(signal, "UI", target, now_ms));
    }
    let mut ordered: Vec<&Subscription> = subscriptions.iter().collect();
    ordered.sort_by(|a, b| a.subscription_id.cmp(&b.subscription_id));
    let severity = signal["severity"].as_str().unwrap_or_default();
    for sub in ordered {
        if sub.channel == "UI" || sub.channel == "EXECUTION" || !sub.wants(signal) {
            continue;
        }
        if !strategy_channels.contains(&sub.channel) {
            routed.suppressed.push((
                sub.subscription_id.clone(),
                "channel not enabled for this strategy".into(),
            ));
            continue;
        }
        if let Some(quiet) = &sub.quiet_hours
            && PUSH_CHANNELS.contains(&sub.channel.as_str())
            && quiet.is_quiet(now_ms)
            && !quiet.bypass_severities.contains(severity)
        {
            routed
                .suppressed
                .push((sub.subscription_id.clone(), "quiet hours".into()));
            continue;
        }
        routed
            .deliveries
            .push(new_delivery(signal, &sub.channel, &sub.target, now_ms));
    }
    if forward_execution
        && signal["kind"] == "ENTRY_CONFIRMED"
        && FORWARDED_MODES.contains(&signal["mode"].as_str().unwrap_or_default())
    {
        routed.deliveries.push(new_delivery(
            signal,
            "EXECUTION",
            "execution-engine",
            now_ms,
        ));
    }
    routed
}

/// Returns the retry delay after `attempts` failures (Python `backoff_ms`).
pub fn backoff_ms(attempts: u32) -> u64 {
    let exponent = attempts.saturating_sub(1).min(20);
    (2_000_u64 << exponent).min(300_000)
}

/// Replaces every non-empty secret of `secrets` in `text` by `***`.
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut text = text.to_owned();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "***");
    }
    text
}

/// Returns at most the first `limit` characters of `text`.
pub fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Formats a signal for chat and e-mail channels (Python `format_text`),
/// cut to 4,000 characters.
pub fn format_text(payload: &Value) -> String {
    let get = |name: &str| py_str(payload.get(name));
    let kind = payload
        .get("kind")
        .map_or_else(String::new, |value| py_str(Some(value)));
    if kind == "NOTIFICATION_TEST" {
        return "Joseph test alert\nYour notification connection is working. No trade was placed."
            .into();
    }
    if kind == "CUSTOM_ALERT" {
        let message = payload
            .get("message")
            .map_or_else(String::new, |value| py_str(Some(value)));
        return clip(
            &format!(
                "Python alert: {} {}\n{message}\nScript {} | Data {} | Bar close {}",
                get("instrument_id"),
                get("timeframe"),
                get("strategy_version_id"),
                get("data_source"),
                get("bar_close_ms"),
            ),
            4_000,
        );
    }
    let when = payload
        .get("bar_close_ms")
        .filter(|value| value.is_i64() || value.is_u64())
        .and_then(Value::as_i64)
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .map(|instant| instant.strftime("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();
    let title = match kind.as_str() {
        "ENTRY_CONFIRMED" => "Entry confirmed",
        "POSITION_EXITED" => "Position exited",
        other => other,
    };
    let mut lines = vec![
        format!(
            "{title}: {} {} {}",
            get("direction"),
            get("instrument_id"),
            get("timeframe")
        ),
        format!("Strategy {} ({})", get("strategy_version_id"), get("mode")),
    ];
    if kind == "ENTRY_CONFIRMED" {
        lines.push(format!(
            "Entry {}  Stop {}  Target {}  R:R {}",
            get("entry_price"),
            get("stop_price"),
            get("target_price"),
            get("rr")
        ));
    }
    if let Some(message) = payload.get("message").filter(|value| truthy(value)) {
        lines.push(py_str(Some(message)));
    }
    lines.push(format!("Bar close {when}  Data {}", get("data_source")));
    clip(&lines.join("\n"), 4_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A contract signal of tenant `t`.
    fn signal(kind: &str, severity: &str) -> Value {
        json!({"signal_id": "sig-1", "tenant_id": "t", "kind": kind, "severity": severity,
               "strategy_id": "builtin:x", "mode": "PAPER", "instrument_id": "mock:perp:BTCUSD",
               "direction": "LONG", "timeframe": "5m", "strategy_version_id": "builtin:x:vabc",
               "entry_price": "1", "stop_price": "0.5", "target_price": "2", "rr": "2",
               "message": "go", "bar_close_ms": 1_795_538_700_000_i64, "data_source": "LIVE"})
    }

    /// A subscription parsed from a contract body.
    fn subscription(id: &str, body: Value) -> Subscription {
        from_contract("t", id, body.as_object().unwrap()).unwrap()
    }

    /// Routes by filters, channels, quiet hours and forwarding like Python.
    #[test]
    fn routes_like_python() {
        let subs = vec![
            subscription(
                "b-hook",
                json!({"channel": "WEBHOOK", "target": "https://h.test/x"}),
            ),
            subscription(
                "a-tg",
                json!({"channel": "TELEGRAM", "target": "12345",
                "quiet_hours": {"start": "00:00", "end": "23:59", "tz": "UTC"}}),
            ),
            subscription(
                "c-mail",
                json!({"channel": "EMAIL", "target": "a@b.co",
                "min_severity": "CRITICAL"}),
            ),
            subscription(
                "d-line",
                json!({"channel": "LINE",
                "target": format!("U{}", "a".repeat(32)), "kinds": ["POSITION_EXITED"]}),
            ),
        ];
        let channels: BTreeSet<String> =
            ["UI", "TELEGRAM", "EMAIL", "LINE"].map(String::from).into();
        let at = 1_795_538_833_250;
        let routed = route(
            &signal("ENTRY_CONFIRMED", "ENTRY"),
            &subs,
            &channels,
            at,
            Some("tenant:t"),
            true,
        );
        let targets: Vec<&str> = routed
            .deliveries
            .iter()
            .map(|d| d.channel.as_str())
            .collect();
        assert_eq!(targets, ["UI", "EXECUTION"]);
        assert_eq!(
            routed.suppressed,
            [
                ("a-tg".to_owned(), "quiet hours".to_owned()),
                (
                    "b-hook".to_owned(),
                    "channel not enabled for this strategy".to_owned()
                )
            ]
        );
        assert_eq!(
            routed.deliveries[0].delivery_id,
            delivery_id("sig-1:UI:tenant:t")
        );
        let routed = route(
            &signal("ENTRY_CONFIRMED", "CRITICAL"),
            &subs,
            &channels,
            at,
            None,
            false,
        );
        let targets: Vec<&str> = routed
            .deliveries
            .iter()
            .map(|d| d.channel.as_str())
            .collect();
        assert_eq!(targets, ["TELEGRAM", "EMAIL"]);
    }

    /// Validates bodies with the Python messages and stores Python's JSON.
    #[test]
    fn parses_and_stores_subscriptions_like_python() {
        let refuse = |id: &str, body: Value| {
            from_contract("t", id, body.as_object().unwrap())
                .unwrap_err()
                .message()
                .to_owned()
        };
        assert_eq!(refuse("Bad", json!({})), "invalid subscription_id");
        assert_eq!(
            refuse("a", json!({"channel": "SMS"})),
            "channel must be one of TELEGRAM, WHATSAPP, WEB_PUSH, LINE, EMAIL, WEBHOOK"
        );
        assert_eq!(
            refuse("a", json!({"channel": "WHATSAPP", "target": "+0123"})),
            "WHATSAPP target must be an international number such as +14155552671"
        );
        assert_eq!(
            refuse(
                "a",
                json!({"channel": "EMAIL", "target": "a@b.co",
                "quiet_hours": {"start": "7pm", "end": "08:00", "tz": "Asia/Taipei"}})
            ),
            "invalid time '7pm'"
        );
        assert_eq!(
            refuse(
                "a",
                json!({"channel": "EMAIL", "target": "a@b.co", "quiet_hours": {"tz": "Mars/Base"}})
            ),
            "unknown time zone 'Mars/Base'"
        );
        assert_eq!(
            refuse(
                "a",
                json!({"channel": "EMAIL", "target": "a@b.co", "kinds": ["X", "WATCHING"]})
            ),
            "unknown signal kinds WATCHING, X; use CUSTOM_ALERT, ENTRY_CONFIRMED, POSITION_EXITED"
        );
        let sub = subscription(
            "s1",
            json!({"channel": "TELEGRAM", "target": " @joseph_bot ", "kinds": ["CUSTOM_ALERT"],
                   "quiet_hours": {"start": "22:00", "end": "07:30", "tz": "Asia/Taipei"}}),
        );
        assert_eq!(
            sub.stored(),
            "{\"channel\": \"TELEGRAM\", \"enabled\": true, \"kinds\": [\"CUSTOM_ALERT\"], \
             \"min_severity\": \"INFO\", \"quiet_hours\": {\"bypass_severities\": [\"CRITICAL\"], \
             \"end\": \"07:30:00\", \"start\": \"22:00:00\", \"tz\": \"Asia/Taipei\"}, \
             \"strategy_ids\": [], \"subscription_id\": \"s1\", \"target\": \"@joseph_bot\", \
             \"tenant_id\": \"t\", \"web_push\": null}"
        );
        assert_eq!(Subscription::from_stored(&sub.stored()), Some(sub.clone()));
        assert_eq!(sub.contract()["quiet_hours"]["end"], "07:30");
        // 23:00 in Taipei is 15:00 UTC.
        let quiet = sub.quiet_hours.unwrap();
        assert!(quiet.is_quiet(1_795_532_400_000));
        assert!(!quiet.is_quiet(1_795_532_400_000 + 9 * 3_600_000));
        assert_eq!(
            parse_time("2215").map(iso_time).as_deref(),
            Some("22:15:00")
        );
        assert_eq!(parse_time("22:15:01.5"), None);
        assert_eq!(
            parse_time("22:15:01.500").map(iso_time).as_deref(),
            Some("22:15:01.500000")
        );
    }

    /// Formats messages like Python's `format_text`.
    #[test]
    fn formats_messages_like_python() {
        assert_eq!(
            format_text(&signal("ENTRY_CONFIRMED", "ENTRY")),
            "Entry confirmed: LONG mock:perp:BTCUSD 5m\nStrategy builtin:x:vabc (PAPER)\n\
             Entry 1  Stop 0.5  Target 2  R:R 2\ngo\nBar close 2026-11-24 16:45 UTC  Data LIVE"
        );
        let mut alert = signal("CUSTOM_ALERT", "INFO");
        alert["rr"] = Value::Null;
        assert_eq!(
            format_text(&alert),
            "Python alert: mock:perp:BTCUSD 5m\ngo\nScript builtin:x:vabc | Data LIVE | Bar close 1795538700000"
        );
        assert!(
            format_text(&json!({"kind": "NOTIFICATION_TEST"})).starts_with("Joseph test alert")
        );
        assert_eq!(
            format_text(&json!({"kind": "X"})),
            "X: None None None\nStrategy None (None)\nBar close   Data None"
        );
        assert_eq!(backoff_ms(1), 2_000);
        assert_eq!(backoff_ms(12), 300_000);
        assert_eq!(redact("a tok b", &["tok", ""]), "a *** b");
    }
}
