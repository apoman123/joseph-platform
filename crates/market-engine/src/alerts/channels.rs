// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! HTTP notification senders: ports of the Python service's Telegram, LINE,
//! webhook and Execution senders (`alerts/adapters/channels.py`) and its
//! WhatsApp Cloud API sender (`alerts/adapters/mobile.py`), with the same
//! request bodies, headers, success statuses and retry decisions.
//!
//! Every failure carries a redacted message: bot tokens, access tokens,
//! webhook secrets and service tokens never appear in errors or logs.

use super::model::{clip, format_text, py_str, redact, truthy};
use joseph_market_store::{DeliveryRecord, pyjson};
use reqwest::{Client, Response};
use ring::hmac;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Timeout of one HTTP delivery attempt.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// A failed delivery attempt (Python `DeliveryError`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryError {
    /// Redacted explanation.
    pub message: String,
    /// Whether retrying may succeed.
    pub retryable: bool,
    /// Delay the channel asked for (`Retry-After`), in milliseconds.
    pub retry_after_ms: Option<u64>,
}

impl DeliveryError {
    /// Returns a failure with `message` that is retried when `retryable`.
    pub fn new(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            retryable,
            retry_after_ms: None,
        }
    }
}

/// Returns whether an HTTP `status` may succeed on retry: 5xx, 408, 425
/// and 429.
pub fn retryable_status(status: u16) -> bool {
    status >= 500 || matches!(status, 408 | 425 | 429)
}

/// Returns the delta-seconds `Retry-After` of `response` in milliseconds;
/// an HTTP-date falls back to the backoff.
fn retry_after(response: &Response) -> Option<u64> {
    let header = response.headers().get("retry-after")?.to_str().ok()?;
    if header.is_empty() || !header.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    header.parse::<u64>().ok().map(|seconds| seconds * 1_000)
}

/// Maps a non-success `response` of `channel` to a failure carrying at most
/// 200 characters of the redacted body (Python `_status_error`).
async fn status_error(channel: &str, response: Response, secrets: &[&str]) -> DeliveryError {
    let status = response.status().as_u16();
    let retry_after_ms = retry_after(&response);
    let body = response.text().await.unwrap_or_default();
    DeliveryError {
        message: format!(
            "{channel} returned HTTP {status}: {}",
            redact(&clip(&body, 200), secrets)
        ),
        retryable: retryable_status(status),
        retry_after_ms,
    }
}

/// Names a transport failure like the matching `httpx` exception class.
fn transport_class(err: &reqwest::Error) -> &'static str {
    match (err.is_connect(), err.is_timeout()) {
        (true, true) => "ConnectTimeout",
        (true, false) => "ConnectError",
        (false, true) => "ReadTimeout",
        _ if err.is_redirect() => "TooManyRedirects",
        _ if err.is_body() || err.is_decode() => "ReadError",
        _ => "TransportError",
    }
}

/// Maps a transport failure of `channel` to a retryable failure (Python
/// `_transport_error`). The URL, which may hold a token, is left out.
fn transport_error(channel: &str, err: reqwest::Error, secrets: &[&str]) -> DeliveryError {
    let class = transport_class(&err);
    let text = err.without_url().to_string();
    DeliveryError::new(
        format!(
            "{channel} transport error: {}",
            redact(&format!("{class}: {text}"), secrets)
        ),
        true,
    )
}

/// A Telegram Bot API `sendMessage` sender.
#[derive(Clone)]
pub struct Telegram {
    /// Bot token; part of the request path.
    pub token: String,
    /// API base URL.
    pub base_url: String,
}

impl Telegram {
    /// Sends the formatted signal to the chat in `record.target`.
    pub async fn send(&self, http: &Client, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let secrets = [self.token.as_str()];
        let url = format!(
            "{}/bot{}/sendMessage",
            self.base_url.trim_end_matches('/'),
            self.token
        );
        let body = json!({
            "chat_id": record.target,
            "text": format_text(&record.payload),
            "disable_web_page_preview": true,
        });
        let response = http
            .post(url)
            .json(&body)
            .timeout(SEND_TIMEOUT)
            .send()
            .await
            .map_err(|err| transport_error("telegram", err, &secrets))?;
        if response.status().as_u16() != 200 {
            return Err(status_error("telegram", response, &secrets).await);
        }
        let data: Option<Value> = response.json().await.ok();
        let ok = data
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|object| object.get("ok"))
            .is_some_and(truthy);
        if !ok {
            return Err(DeliveryError::new("telegram rejected the message", false));
        }
        Ok(())
    }
}

/// Returns the RFC 4122 version 5 UUID of `name` in the URL namespace, as
/// Python's `uuid.uuid5(uuid.NAMESPACE_URL, name)`.
pub fn uuid5_url(name: &str) -> String {
    /// `uuid.NAMESPACE_URL`.
    const NAMESPACE_URL: [u8; 16] = [
        0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30,
        0xc8,
    ];
    let mut context = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    context.update(&NAMESPACE_URL);
    context.update(name.as_bytes());
    let digest = context.finish();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_ref()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A LINE Messaging API push sender. The retry key is derived from the
/// idempotency key, so LINE drops a retried duplicate (409 counts as
/// delivered).
#[derive(Clone)]
pub struct Line {
    /// Channel access token.
    pub token: String,
    /// API base URL.
    pub base_url: String,
}

impl Line {
    /// Pushes the formatted signal to the LINE user, group or room.
    pub async fn send(&self, http: &Client, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let secrets = [self.token.as_str()];
        let retry_key = uuid5_url(&format!("joseph:{}", record.idempotency_key));
        let response = http
            .post(format!(
                "{}/v2/bot/message/push",
                self.base_url.trim_end_matches('/')
            ))
            .json(&json!({
                "to": record.target,
                "messages": [{"type": "text", "text": clip(&format_text(&record.payload), 5_000)}],
            }))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("X-Line-Retry-Key", retry_key)
            .timeout(SEND_TIMEOUT)
            .send()
            .await
            .map_err(|err| transport_error("line", err, &secrets))?;
        if matches!(response.status().as_u16(), 200 | 409) {
            return Ok(());
        }
        Err(status_error("line", response, &secrets).await)
    }
}

/// Returns the current UTC time in epoch milliseconds.
fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// A generic HTTPS webhook sender with an HMAC-SHA256 signature.
///
/// Headers: `X-Joseph-Timestamp` (UTC ms), `X-Joseph-Signature` (`sha256=`
/// and the hex HMAC of `"{timestamp}.{body}"`), `X-Joseph-Delivery` and
/// `Idempotency-Key`. Only `https` targets are sent to, unless
/// `allow_insecure_localhost` admits `http://localhost` and
/// `http://127.0.0.1` for development.
#[derive(Clone)]
pub struct Webhook {
    /// HMAC key.
    pub secret: String,
    /// Whether plain-text localhost targets are allowed.
    pub allow_insecure_localhost: bool,
}

impl Webhook {
    /// Returns the signature header of `body` sent at `timestamp_ms`.
    pub fn sign(&self, timestamp_ms: u64, body: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.secret.as_bytes());
        let mut context = hmac::Context::with_key(&key);
        context.update(format!("{timestamp_ms}.").as_bytes());
        context.update(body);
        let digest: String = context
            .sign()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("sha256={digest}")
    }

    /// Refuses a target that is not an https URL (Python `_check_target`).
    fn check_target(&self, target: &str) -> Result<(), DeliveryError> {
        let refused = || DeliveryError::new("webhook target must be an https URL", false);
        let url = reqwest::Url::parse(target).map_err(|_| refused())?;
        let host = url.host_str().unwrap_or_default();
        if url.scheme() == "https" && !host.is_empty() {
            return Ok(());
        }
        if self.allow_insecure_localhost
            && url.scheme() == "http"
            && matches!(host, "localhost" | "127.0.0.1")
        {
            return Ok(());
        }
        Err(refused())
    }

    /// Posts `{"delivery_id", "signal"}` as compact JSON with sorted keys to
    /// the URL in `record.target`; any 2xx counts as delivered.
    pub async fn send(&self, http: &Client, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        self.check_target(&record.target)?;
        let secrets = [self.secret.as_str()];
        let body = pyjson::dumps_compact(
            &json!({"delivery_id": record.delivery_id, "signal": record.payload}),
        )
        .into_bytes();
        let timestamp = system_now_ms();
        let signature = self.sign(timestamp, &body);
        let response = http
            .post(&record.target)
            .header("Content-Type", "application/json")
            .header("X-Joseph-Timestamp", timestamp.to_string())
            .header("X-Joseph-Signature", signature)
            .header("X-Joseph-Delivery", &record.delivery_id)
            .header("Idempotency-Key", &record.idempotency_key)
            .body(body)
            .timeout(SEND_TIMEOUT)
            .send()
            .await
            .map_err(|err| transport_error("webhook", err, &secrets))?;
        if response.status().is_success() {
            return Ok(());
        }
        Err(status_error("webhook", response, &secrets).await)
    }
}

/// Forwards entry signals to the Execution service's intake endpoint; the
/// signal id is the idempotency key.
#[derive(Clone)]
pub struct Execution {
    /// Execution service base URL.
    pub base_url: String,
    /// Service-to-service token.
    pub token: String,
}

impl Execution {
    /// Posts the contract signal to `/internal/v1/signals`; 200, 201 and
    /// 202 count as delivered. Execution answers a redelivered signal with
    /// 202, so a 409 is a real conflict (such as a concurrent write) and is
    /// retried with backoff, never counted as delivered.
    pub async fn send(&self, http: &Client, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let secrets = [self.token.as_str()];
        let signal_id = py_str(record.payload.get("signal_id").or(Some(&json!(""))));
        let response = http
            .post(format!(
                "{}/internal/v1/signals",
                self.base_url.trim_end_matches('/')
            ))
            .header("X-Joseph-Service-Token", &self.token)
            .header("Idempotency-Key", signal_id)
            .json(&record.payload)
            .timeout(SEND_TIMEOUT)
            .send()
            .await
            .map_err(|err| transport_error("execution", err, &secrets))?;
        let status = response.status().as_u16();
        if matches!(status, 200..=202) {
            return Ok(());
        }
        let mut error = status_error("execution", response, &secrets).await;
        error.retryable |= status == 409;
        Err(error)
    }
}

/// Delivers approved one-parameter WhatsApp templates through Meta's
/// Cloud API. Acceptance does not mean the recipient read the message.
#[derive(Clone)]
pub struct WhatsApp {
    /// Business access token.
    pub token: String,
    /// Messages endpoint of the sending phone number.
    pub url: String,
    /// Approved template name.
    pub template: String,
    /// Approved template locale.
    pub language: String,
}

impl WhatsApp {
    /// Returns the sender of `phone_id` on Graph API `version`, posting to
    /// `base_url` (`https://graph.facebook.com` in production).
    pub fn new(
        token: String,
        phone_id: &str,
        template: String,
        language: String,
        version: &str,
        base_url: &str,
    ) -> Self {
        Self {
            token,
            url: format!(
                "{}/{version}/{phone_id}/messages",
                base_url.trim_end_matches('/')
            ),
            template,
            language,
        }
    }

    /// Sends the template with the formatted signal as its one parameter.
    pub async fn send(&self, http: &Client, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let text: String = clip(
            &format_text(&record.payload)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            900,
        );
        let body = json!({
            "messaging_product": "whatsapp",
            "to": record.target.trim_start_matches('+'),
            "type": "template",
            "template": {
                "name": self.template,
                "language": {"code": self.language},
                "components": [{"type": "body", "parameters": [{"type": "text", "text": text}]}],
            },
        });
        let response = http
            .post(&self.url)
            .header("Authorization", format!("Bearer {}", self.token))
            .json(&body)
            .timeout(SEND_TIMEOUT)
            .send()
            .await
            .map_err(|_| DeliveryError::new("WhatsApp transport failure", true))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(DeliveryError {
                message: format!(
                    "WhatsApp returned HTTP {status}; check server credentials, template and recipient"
                ),
                retryable: retryable_status(status),
                retry_after_ms: retry_after(&response),
            });
        }
        let data: Option<Value> = response.json().await.ok();
        let accepted = data
            .as_ref()
            .and_then(|data| data.get("messages"))
            .and_then(Value::as_array)
            .and_then(|messages| messages.first())
            .and_then(Value::as_object)
            .and_then(|message| message.get("id"))
            .is_some_and(truthy);
        if !accepted {
            return Err(DeliveryError::new(
                "WhatsApp did not accept the message",
                false,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Derives LINE retry keys and webhook signatures like Python.
    #[test]
    fn derives_keys_like_python() {
        // uuid.uuid5(uuid.NAMESPACE_URL, "joseph:sig-1:LINE:U1")
        assert_eq!(
            uuid5_url("joseph:sig-1:LINE:U1"),
            "75ce4e91-be08-5889-9a51-5d39fa60055c"
        );
        let hook = Webhook {
            secret: "hook-secret".into(),
            allow_insecure_localhost: false,
        };
        // hmac.new(b"hook-secret", b"1000.{}", sha256).hexdigest()
        assert_eq!(
            hook.sign(1_000, b"{}"),
            "sha256=c40e6e3181b7745a552d7812f78705400377128e13ad5e60dc165ba4805c4446"
        );
        assert!(hook.check_target("http://127.0.0.1:9/x").is_err());
        assert!(hook.check_target("https://hooks.test/x").is_ok());
        assert!(retryable_status(429) && retryable_status(503) && !retryable_status(404));
    }
}
