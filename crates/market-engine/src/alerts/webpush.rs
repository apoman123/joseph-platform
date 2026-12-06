// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Encrypted Web Push delivery: a port of the Python service's
//! `WebPushSender` (`alerts/adapters/mobile.py`, which uses `pywebpush`).
//!
//! Notifications are encrypted with RFC 8291 `aes128gcm` (RFC 8188 records
//! of 4,096 bytes) to the browser's registration and signed with a VAPID
//! ES256 JWT (RFC 8292) whose claims are `aud` (the push service origin),
//! `exp` (12 hours) and `sub` (the operator contact). Push services that
//! answer 404 or 410 have expired the registration: the device's
//! subscriptions are disabled.

use super::{
    channels::{DeliveryError, retryable_status},
    model::{Subscription, b64url_decode, format_text},
};
use joseph_market_store::{DeliveryRecord, SqlStore, SubscriptionStore, pyjson};
use ring::{
    aead, agreement, hmac,
    rand::{SecureRandom, SystemRandom},
    signature::{self, EcdsaKeyPair, KeyPair},
};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// RFC 8188 record size `pywebpush` uses.
const RECORD_SIZE: usize = 4_096;
/// Per-record overhead: the delimiter byte and the GCM tag.
const OVERHEAD: usize = 17;
/// Seconds a push service keeps an undelivered notification.
const TTL_S: u64 = 300;
/// Timeout of one push request.
const PUSH_TIMEOUT: Duration = Duration::from_secs(8);
/// Lifetime of a VAPID token.
const VAPID_LIFETIME_S: u64 = 12 * 60 * 60;
/// UTF-8 bytes of the notification body.
const BODY_BYTES: usize = 2_400;

/// Encodes `bytes` as unpadded base64url.
pub fn b64url(bytes: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(bytes)
}

/// Returns HMAC-SHA256 of `message` under `key`.
fn hmac_sha256(key: &[u8], message: &[&[u8]]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut context = hmac::Context::with_key(&key);
    for part in message {
        context.update(part);
    }
    context.sign().as_ref().to_vec()
}

/// Encrypts `plaintext` as one `aes128gcm` body (RFC 8291) for the browser
/// key `ua_public` and `auth` secret, from the server key `as_public` with
/// the ECDH `secret` and `salt`.
pub fn encrypt_with(
    plaintext: &[u8],
    secret: &[u8],
    salt: &[u8; 16],
    ua_public: &[u8],
    as_public: &[u8],
    auth: &[u8],
) -> Result<Vec<u8>, ring::error::Unspecified> {
    let prk_key = hmac_sha256(auth, &[secret]);
    let ikm = hmac_sha256(&prk_key, &[b"WebPush: info\0", ua_public, as_public, &[1]]);
    let prk = hmac_sha256(salt, &[&ikm]);
    let cek = hmac_sha256(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = hmac_sha256(&prk, &[b"Content-Encoding: nonce\0", &[1]]);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek[..16])?);
    let mut body = Vec::with_capacity(plaintext.len() + 86 + OVERHEAD);
    body.extend_from_slice(salt);
    body.extend_from_slice(&(RECORD_SIZE as u32).to_be_bytes());
    body.push(u8::try_from(as_public.len()).map_err(|_| ring::error::Unspecified)?);
    body.extend_from_slice(as_public);
    let chunk = RECORD_SIZE - OVERHEAD;
    let mut start = 0;
    let mut counter: u64 = 0;
    while start < plaintext.len() {
        let end = (start + chunk).min(plaintext.len());
        let last = start + chunk >= plaintext.len();
        let mut record = plaintext[start..end].to_vec();
        record.push(if last { 2 } else { 1 });
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&nonce[..12]);
        let mask = u64::from_be_bytes(iv[4..].try_into().map_err(|_| ring::error::Unspecified)?);
        iv[4..].copy_from_slice(&(mask ^ counter).to_be_bytes());
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(iv),
            aead::Aad::empty(),
            &mut record,
        )?;
        body.extend_from_slice(&record);
        start += chunk;
        counter += 1;
    }
    Ok(body)
}

/// Encrypts `plaintext` for the browser key `ua_public` and `auth` secret
/// with a fresh server key and salt.
pub fn encrypt(
    plaintext: &[u8],
    ua_public: &[u8],
    auth: &[u8],
) -> Result<Vec<u8>, ring::error::Unspecified> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)?;
    let server = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)?;
    let as_public = server.compute_public_key()?.as_ref().to_vec();
    let secret = agreement::agree_ephemeral(
        server,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, ua_public),
        <[u8]>::to_vec,
    )?;
    encrypt_with(plaintext, &secret, &salt, ua_public, &as_public, auth)
}

/// A validated VAPID signing key.
pub struct Vapid {
    /// ES256 key pair.
    key: EcdsaKeyPair,
    /// Operator contact (`mailto:` or `https://`).
    contact: String,
}

impl Vapid {
    /// Validates the base64url raw P-256 `private_key` (or a PKCS#8 DER
    /// key), its matching uncompressed `public_key` and the `contact` URI
    /// (Python `WebPushSender.__init__`).
    ///
    /// # Errors
    ///
    /// Returns the Python service's message for an invalid or mismatched
    /// key pair or contact; the message never contains key material.
    pub fn new(private_key: &str, public_key: &str, contact: &str) -> Result<Self, String> {
        let invalid = || "invalid Web Push VAPID key pair or contact".to_owned();
        let rng = SystemRandom::new();
        let alg = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
        let private: String = private_key.chars().filter(|ch| *ch != '\n').collect();
        let private = b64url_decode(&private).ok_or_else(invalid)?;
        let public = b64url_decode(public_key.trim_end_matches('=')).ok_or_else(invalid)?;
        let key = if private.len() == 32 {
            EcdsaKeyPair::from_private_key_and_public_key(alg, &private, &public, &rng)
                .map_err(|_| invalid())?
        } else {
            EcdsaKeyPair::from_pkcs8(alg, &private, &rng).map_err(|_| invalid())?
        };
        if key.public_key().as_ref() != public.as_slice()
            || !(contact.starts_with("mailto:") || contact.starts_with("https://"))
        {
            return Err(invalid());
        }
        Ok(Self {
            key,
            contact: contact.to_owned(),
        })
    }

    /// Returns the `Authorization` header for a push to `endpoint`, valid
    /// until `now_s` plus 12 hours.
    pub fn authorization(&self, endpoint: &reqwest::Url, now_s: u64) -> Result<String, String> {
        let mut aud = format!(
            "{}://{}",
            endpoint.scheme(),
            endpoint.host_str().unwrap_or_default()
        );
        if let Some(port) = endpoint.port() {
            aud.push_str(&format!(":{port}"));
        }
        let header = b64url(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = b64url(
            pyjson::dumps_compact(
                &json!({"aud": aud, "exp": now_s + VAPID_LIFETIME_S, "sub": self.contact}),
            )
            .as_bytes(),
        );
        let token = format!("{header}.{claims}");
        let signature = self
            .key
            .sign(&SystemRandom::new(), token.as_bytes())
            .map_err(|_| "Web Push signing failed".to_owned())?;
        Ok(format!(
            "vapid t={token}.{},k={}",
            b64url(signature.as_ref()),
            b64url(self.key.public_key().as_ref())
        ))
    }
}

/// Returns the notification JSON `pywebpush` receives: `json.dumps` of
/// `{title, body, tag, url}` without ASCII escapes.
pub fn notification(record: &DeliveryRecord) -> String {
    let text = format_text(&record.payload);
    let mut cut = text.len().min(BODY_BYTES);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
    format!(
        "{{\"title\": \"Joseph alert\", \"body\": {}, \"tag\": {}, \"url\": \"/\"}}",
        quote(&text[..cut]),
        quote(&record.delivery_id)
    )
}

/// The Web Push sender.
pub struct WebPush {
    /// VAPID signing key.
    pub vapid: Vapid,
    /// Subscription store holding the private browser registrations.
    pub store: Arc<SqlStore>,
    /// HTTP client that follows no redirects and ignores proxy variables.
    http: reqwest::Client,
}

impl WebPush {
    /// Returns the sender of `vapid` reading registrations from `store`.
    ///
    /// # Errors
    ///
    /// Returns why the HTTP client could not be built.
    pub fn new(vapid: Vapid, store: Arc<SqlStore>) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(PUSH_TIMEOUT)
            .build()
            .map_err(|err| format!("Web Push client: {err}"))?;
        Ok(Self { vapid, store, http })
    }

    /// Pushes to the enabled device in `record.target` and disables its
    /// subscriptions when the push service expired the registration.
    pub async fn send(&self, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let rows = self
            .store
            .subscriptions(&record.tenant_id)
            .await
            .map_err(|_| DeliveryError::new("Web Push transport failure", true))?;
        let devices: Vec<Subscription> = rows
            .iter()
            .filter_map(|row| Subscription::from_stored(&row.body))
            .filter(|sub| {
                sub.channel == "WEB_PUSH"
                    && sub.target == record.target
                    && sub.enabled
                    && sub.web_push.is_some()
            })
            .collect();
        let Some(registration) = devices.first().and_then(|sub| sub.web_push.clone()) else {
            return Err(DeliveryError::new(
                "Web Push device is disabled or removed",
                false,
            ));
        };
        let invalid =
            || DeliveryError::new("Web Push registration or signing key is invalid", false);
        let endpoint = reqwest::Url::parse(&registration.endpoint).map_err(|_| invalid())?;
        let ua_public = b64url_decode(&registration.p256dh).ok_or_else(invalid)?;
        let auth = b64url_decode(&registration.auth).ok_or_else(invalid)?;
        let body =
            encrypt(notification(record).as_bytes(), &ua_public, &auth).map_err(|_| invalid())?;
        let now_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let authorization = self
            .vapid
            .authorization(&endpoint, now_s)
            .map_err(|_| invalid())?;
        let response = self
            .http
            .post(endpoint)
            .header("ttl", TTL_S.to_string())
            .header("content-encoding", "aes128gcm")
            .header("Authorization", authorization)
            .body(body)
            .send()
            .await
            .map_err(|_| DeliveryError::new("Web Push transport failure", true))?;
        let status = response.status().as_u16();
        if response.status().is_redirection() && response.headers().contains_key("location") {
            return Err(DeliveryError::new(
                "Web Push redirects are not permitted",
                false,
            ));
        }
        if matches!(status, 404 | 410) {
            for mut device in devices {
                device.enabled = false;
                if let Err(err) = self
                    .store
                    .upsert_subscription(
                        &device.tenant_id,
                        &device.subscription_id,
                        &device.stored(),
                    )
                    .await
                {
                    eprintln!("could not disable an expired Web Push device: {err}");
                }
            }
        }
        if !(200..300).contains(&status) {
            return Err(DeliveryError::new(
                format!("Web Push returned HTTP {status}; renew the device if expired"),
                retryable_status(status),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Matches a body `http_ece.encrypt` produced from fixed keys and salt.
    #[test]
    fn encrypts_like_http_ece() {
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/alerts/webpush-vector.json"))
                .unwrap();
        let field = |name: &str| b64url_decode(vector[name].as_str().unwrap()).unwrap();
        let salt: [u8; 16] = field("salt").try_into().unwrap();
        let body = encrypt_with(
            &field("plaintext"),
            &field("ecdh_secret"),
            &salt,
            &field("ua_public"),
            &field("as_public"),
            &field("auth"),
        )
        .unwrap();
        assert_eq!(b64url(&body), vector["body"].as_str().unwrap());
    }
}
