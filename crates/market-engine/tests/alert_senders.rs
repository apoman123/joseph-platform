// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Every notification sender against a local mock (Telegram, LINE,
//! webhook, Execution, WhatsApp, Web Push, SMTP), and the outbox
//! dispatcher's retries, backoff, dead letters and pending channels.
//! Nothing real is contacted.

mod alerts_support;
mod support;

use alerts_support::{Mock, SmtpMock, SmtpScript, TestCert, memory_store, services};
use joseph_market_engine::alerts::{
    self, Senders,
    channels::{Execution, Line, Telegram, Webhook, WhatsApp, uuid5_url},
    email::{self, Smtp},
    model::{Subscription, WebPushRegistration, b64url_decode, new_delivery},
    webpush::{Vapid, WebPush, b64url},
};
use joseph_market_store::{AlertOutbox, DeliveryRecord, DeliveryStatus, SubscriptionStore, pyjson};
use ring::{
    aead, agreement, hmac,
    rand::{SecureRandom, SystemRandom},
    signature::{self, EcdsaKeyPair},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, sync::atomic::Ordering};
use support::TestClock;

/// Service time of the tests.
const NOW_MS: u64 = 1_795_538_833_250;
/// Fake Telegram bot token.
const BOT: &str = "123456:fake-bot-token";

/// A contract entry signal of tenant `t1`.
fn signal() -> Value {
    json!({
        "signal_id": "sig-0123456789abcdef0123456789abcdef", "dedupe_key": "k", "tenant_id": "t1",
        "strategy_id": "builtin:ema-trend-long", "strategy_version_id": "builtin:ema-trend-long:vabc",
        "source_hash": "abc", "instrument_id": "mock:perp:BTCUSD", "direction": "LONG",
        "timeframe": "5m", "kind": "ENTRY_CONFIRMED", "severity": "ENTRY", "mode": "PAPER",
        "bar_start_ms": 1_795_538_400_000_i64, "bar_close_ms": 1_795_538_700_000_i64,
        "evaluated_at_ms": NOW_MS, "data_source": "LIVE", "entry_price": "94790.5",
        "stop_price": "94000", "target_price": "96000", "rr": "1.53",
        "message": "Trend entry é", "condition": null,
    })
}

/// A pending delivery of [`signal`] to `channel` and `target`.
fn record(channel: &str, target: &str) -> DeliveryRecord {
    new_delivery(&signal(), channel, target, NOW_MS)
}

/// Returns a closed loopback port.
async fn closed_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

/// Telegram: body, success, rejection, retryable statuses and redaction.
#[tokio::test]
async fn telegram_sends_and_classifies_failures() {
    let mock = Mock::start().await;
    let http = reqwest::Client::new();
    let telegram = Telegram {
        token: BOT.into(),
        base_url: mock.base.clone(),
    };
    let delivery = record("TELEGRAM", "-1001234");
    telegram.send(&http, &delivery).await.unwrap();
    let sent = mock.take();
    assert_eq!(sent[0].path, format!("/bot{BOT}/sendMessage"));
    let body = sent[0].json();
    assert_eq!(body["chat_id"], "-1001234");
    assert_eq!(body["disable_web_page_preview"], true);
    assert_eq!(
        body["text"],
        "Entry confirmed: LONG mock:perp:BTCUSD 5m\nStrategy builtin:ema-trend-long:vabc (PAPER)\n\
         Entry 94790.5  Stop 94000  Target 96000  R:R 1.53\nTrend entry é\n\
         Bar close 2026-11-24 16:45 UTC  Data LIVE"
    );
    mock.reply(200, r#"{"ok":false}"#);
    let err = telegram.send(&http, &delivery).await.unwrap_err();
    assert_eq!(
        (err.message.as_str(), err.retryable),
        ("telegram rejected the message", false)
    );
    mock.reply(200, "<html>proxy</html>");
    assert!(!telegram.send(&http, &delivery).await.unwrap_err().retryable);
    mock.reply_with(
        429,
        vec![("retry-after", "7".into())],
        &format!("slow down {BOT}"),
    );
    let err = telegram.send(&http, &delivery).await.unwrap_err();
    assert!(err.retryable);
    assert_eq!(err.retry_after_ms, Some(7_000));
    assert_eq!(err.message, "telegram returned HTTP 429: slow down ***");
    mock.reply(400, "bad chat");
    assert!(!telegram.send(&http, &delivery).await.unwrap_err().retryable);
    let down = Telegram {
        token: BOT.into(),
        base_url: format!("http://127.0.0.1:{}", closed_port().await),
    };
    let err = down.send(&http, &delivery).await.unwrap_err();
    assert!(err.retryable);
    assert!(
        err.message
            .starts_with("telegram transport error: ConnectError"),
        "{}",
        err.message
    );
    assert!(!err.message.contains(BOT));
}

/// LINE: bearer token, retry key from the idempotency key, 409 delivered.
#[tokio::test]
async fn line_pushes_with_a_stable_retry_key() {
    let mock = Mock::start().await;
    let http = reqwest::Client::new();
    let line = Line {
        token: "line-token".into(),
        base_url: mock.base.clone(),
    };
    let target = format!("U{}", "0".repeat(32));
    let delivery = record("LINE", &target);
    line.send(&http, &delivery).await.unwrap();
    mock.reply(409, "duplicate");
    line.send(&http, &delivery).await.unwrap();
    let sent = mock.take();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].path, "/v2/bot/message/push");
    assert_eq!(sent[0].header("authorization"), "Bearer line-token");
    let key = uuid5_url(&format!("joseph:{}", delivery.idempotency_key));
    assert!(sent.iter().all(|req| req.header("x-line-retry-key") == key));
    assert_eq!(sent[0].json()["to"], target);
    assert_eq!(sent[0].json()["messages"][0]["type"], "text");
    mock.reply(401, "line-token is invalid");
    let err = line.send(&http, &delivery).await.unwrap_err();
    assert!(!err.retryable);
    assert_eq!(err.message, "line returned HTTP 401: *** is invalid");
    mock.reply(503, "");
    assert!(line.send(&http, &delivery).await.unwrap_err().retryable);
}

/// Webhook: compact sorted JSON, HMAC over timestamp and body, headers,
/// and the https-only target rule.
#[tokio::test]
async fn webhook_signs_python_json() {
    let mock = Mock::start().await;
    let http = reqwest::Client::new();
    let hook = Webhook {
        secret: "hook-secret".into(),
        allow_insecure_localhost: true,
    };
    let delivery = record("WEBHOOK", &format!("{}/hook", mock.base));
    hook.send(&http, &delivery).await.unwrap();
    let sent = mock.take().remove(0);
    let expected =
        pyjson::dumps_compact(&json!({"delivery_id": delivery.delivery_id, "signal": signal()}));
    assert_eq!(String::from_utf8(sent.body.clone()).unwrap(), expected);
    assert!(expected.contains("\\u00e9"));
    let timestamp = sent.header("x-joseph-timestamp");
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"hook-secret");
    let mut message = format!("{timestamp}.").into_bytes();
    message.extend_from_slice(&sent.body);
    let digest: String = hmac::sign(&key, &message)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        sent.header("x-joseph-signature"),
        format!("sha256={digest}")
    );
    assert_eq!(sent.header("x-joseph-delivery"), delivery.delivery_id);
    assert_eq!(sent.header("idempotency-key"), delivery.idempotency_key);
    assert_eq!(sent.header("content-type"), "application/json");
    mock.reply(204, "");
    hook.send(&http, &delivery).await.unwrap();
    mock.reply(410, "gone");
    assert!(!hook.send(&http, &delivery).await.unwrap_err().retryable);
    let strict = Webhook {
        secret: "hook-secret".into(),
        allow_insecure_localhost: false,
    };
    let err = strict.send(&http, &delivery).await.unwrap_err();
    assert_eq!(
        (err.message.as_str(), err.retryable),
        ("webhook target must be an https URL", false)
    );
}

/// Execution: service token, signal id as idempotency key; a 409 is a real
/// conflict, retried and never counted as delivered.
#[tokio::test]
async fn execution_forwards_entries() {
    let mock = Mock::start().await;
    let http = reqwest::Client::new();
    let execution = Execution {
        base_url: mock.base.clone(),
        token: "svc-token".into(),
    };
    let delivery = record("EXECUTION", "execution-engine");
    mock.reply(409, "{}");
    let conflict = execution.send(&http, &delivery).await.unwrap_err();
    assert!(conflict.retryable, "{}", conflict.message);
    mock.reply(202, "{}");
    execution.send(&http, &delivery).await.unwrap();
    let sent = mock.take().remove(0);
    assert_eq!(sent.path, "/internal/v1/signals");
    assert_eq!(sent.header("x-joseph-service-token"), "svc-token");
    assert_eq!(sent.header("idempotency-key"), signal()["signal_id"]);
    assert_eq!(sent.json(), signal());
    mock.reply(401, r#"{"code":"svc-token rejected"}"#);
    let err = execution.send(&http, &delivery).await.unwrap_err();
    assert!(!err.retryable);
    assert!(!err.message.contains("svc-token"));
}

/// WhatsApp: template body, acceptance check and redacted failures.
#[tokio::test]
async fn whatsapp_sends_templates() {
    let mock = Mock::start().await;
    let http = reqwest::Client::new();
    let whatsapp = WhatsApp::new(
        "wa-token".into(),
        "1234567",
        "joseph_alert".into(),
        "en_US".into(),
        "v27.0",
        &mock.base,
    );
    let delivery = record("WHATSAPP", "+14155552671");
    whatsapp.send(&http, &delivery).await.unwrap();
    let sent = mock.take().remove(0);
    assert_eq!(sent.path, "/v27.0/1234567/messages");
    assert_eq!(sent.header("authorization"), "Bearer wa-token");
    let body = sent.json();
    assert_eq!(body["to"], "14155552671");
    assert_eq!(body["template"]["name"], "joseph_alert");
    assert_eq!(body["template"]["language"]["code"], "en_US");
    let text = body["template"]["components"][0]["parameters"][0]["text"]
        .as_str()
        .unwrap();
    assert!(!text.contains('\n') && text.starts_with("Entry confirmed: LONG"));
    mock.reply(200, r#"{"messages":[]}"#);
    let err = whatsapp.send(&http, &delivery).await.unwrap_err();
    assert_eq!(
        (err.message.as_str(), err.retryable),
        ("WhatsApp did not accept the message", false)
    );
    mock.reply_with(503, vec![("retry-after", "3".into())], "wa-token down");
    let err = whatsapp.send(&http, &delivery).await.unwrap_err();
    assert!(err.retryable);
    assert_eq!(err.retry_after_ms, Some(3_000));
    assert_eq!(
        err.message,
        "WhatsApp returned HTTP 503; check server credentials, template and recipient"
    );
}

/// Returns a fresh VAPID key pair as base64url raw private and public keys.
fn vapid_keys() -> (String, String) {
    let rng = SystemRandom::new();
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let der = pkcs8.as_ref();
    let at = der
        .windows(5)
        .position(|window| window == [0x02, 0x01, 0x01, 0x04, 0x20])
        .unwrap()
        + 5;
    let private = &der[at..at + 32];
    let public = &der[der.len() - 65..];
    (b64url(private), b64url(public))
}

/// Derives the content key and nonce of an `aes128gcm` body (RFC 8291).
fn content_keys(
    secret: &[u8],
    salt: &[u8],
    ua: &[u8],
    server: &[u8],
    auth: &[u8],
) -> (Vec<u8>, Vec<u8>) {
    let mac = |key: &[u8], parts: &[&[u8]]| {
        let key = hmac::Key::new(hmac::HMAC_SHA256, key);
        let mut context = hmac::Context::with_key(&key);
        parts.iter().for_each(|part| context.update(part));
        context.sign().as_ref().to_vec()
    };
    let prk_key = mac(auth, &[secret]);
    let ikm = mac(&prk_key, &[b"WebPush: info\0", ua, server, &[1]]);
    let prk = mac(salt, &[&ikm]);
    (
        mac(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]])[..16].to_vec(),
        mac(&prk, &[b"Content-Encoding: nonce\0", &[1]])[..12].to_vec(),
    )
}

/// Web Push: VAPID JWT, aes128gcm body a browser decrypts, and expired
/// devices disabled on 410.
#[tokio::test]
async fn web_push_encrypts_signs_and_expires_devices() {
    let mock = Mock::start().await;
    let store = memory_store().await;
    let rng = SystemRandom::new();
    let browser = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
    let ua_public = browser.compute_public_key().unwrap().as_ref().to_vec();
    let mut auth = [0u8; 16];
    rng.fill(&mut auth).unwrap();
    let device = Subscription {
        subscription_id: "phone".into(),
        tenant_id: "t1".into(),
        channel: "WEB_PUSH".into(),
        target: format!("device-{}", "a".repeat(32)),
        kinds: BTreeSet::new(),
        min_severity: "INFO".into(),
        strategy_ids: BTreeSet::new(),
        enabled: true,
        quiet_hours: None,
        web_push: Some(WebPushRegistration {
            endpoint: format!("{}/push/abc", mock.base),
            p256dh: b64url(&ua_public),
            auth: b64url(&auth),
        }),
    };
    store
        .upsert_subscription("t1", "phone", &device.stored())
        .await
        .unwrap();
    let (private, public) = vapid_keys();
    assert!(Vapid::new(&private, &public, "ftp://nope").is_err());
    assert!(Vapid::new(&private, &vapid_keys().1, "mailto:ops@example.test").is_err());
    let push = WebPush::new(
        Vapid::new(&private, &public, "mailto:ops@example.test").unwrap(),
        store.clone(),
    )
    .unwrap();
    let delivery = record("WEB_PUSH", &device.target);
    mock.reply(201, "");
    push.send(&delivery).await.unwrap();
    let sent = mock.take().remove(0);
    assert_eq!(sent.path, "/push/abc");
    assert_eq!(sent.header("ttl"), "300");
    assert_eq!(sent.header("content-encoding"), "aes128gcm");
    let authorization = sent.header("authorization");
    let (token, key) = authorization
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(",k=")
        .unwrap();
    assert_eq!(key, public);
    let (signed, sig) = token.rsplit_once('.').unwrap();
    signature::UnparsedPublicKey::new(
        &signature::ECDSA_P256_SHA256_FIXED,
        b64url_decode(&public).unwrap(),
    )
    .verify(signed.as_bytes(), &b64url_decode(sig).unwrap())
    .unwrap();
    let claims: Value =
        serde_json::from_slice(&b64url_decode(signed.split_once('.').unwrap().1).unwrap()).unwrap();
    assert_eq!(claims["aud"], mock.base);
    assert_eq!(claims["sub"], "mailto:ops@example.test");
    let body = &sent.body;
    let (salt, rest) = body.split_at(16);
    assert_eq!(u32::from_be_bytes(rest[..4].try_into().unwrap()), 4_096);
    let id_len = usize::from(rest[4]);
    let server = &rest[5..5 + id_len];
    let mut ciphertext = rest[5 + id_len..].to_vec();
    let secret = agreement::agree_ephemeral(
        browser,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, server),
        <[u8]>::to_vec,
    )
    .unwrap();
    let (cek, nonce) = content_keys(&secret, salt, &ua_public, server, &auth);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap());
    let plain = key
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(),
            aead::Aad::empty(),
            &mut ciphertext,
        )
        .unwrap();
    assert_eq!(plain.last(), Some(&2));
    let text = std::str::from_utf8(&plain[..plain.len() - 1]).unwrap();
    assert!(text.starts_with("{\"title\": \"Joseph alert\", \"body\": \"Entry confirmed"));
    let notification: Value = serde_json::from_str(text).unwrap();
    assert_eq!(notification["tag"], delivery.delivery_id);
    assert_eq!(notification["url"], "/");
    mock.reply(429, "");
    assert!(push.send(&delivery).await.unwrap_err().retryable);
    mock.reply(410, "");
    let err = push.send(&delivery).await.unwrap_err();
    assert!(!err.retryable);
    let rows = store.subscriptions("t1").await.unwrap();
    let stored = Subscription::from_stored(&rows[0].body).unwrap();
    assert!(!stored.enabled && stored.web_push.is_some());
    let err = push.send(&delivery).await.unwrap_err();
    assert_eq!(err.message, "Web Push device is disabled or removed");
    mock.reply_with(
        302,
        vec![("location", "https://elsewhere.test/".into())],
        "",
    );
    let mut enabled = stored;
    enabled.enabled = true;
    store
        .upsert_subscription("t1", "phone", &enabled.stored())
        .await
        .unwrap();
    let err = push.send(&delivery).await.unwrap_err();
    assert_eq!(err.message, "Web Push redirects are not permitted");
}

/// Returns an SMTP sender for the mock on `port` trusting `cert`.
fn smtp(port: u16, cert: &TestCert, login: bool) -> Smtp {
    Smtp {
        host: "localhost".into(),
        port,
        from: "alerts@joseph.test".into(),
        username: login.then(|| "mailer".into()),
        password: login.then(|| "smtp-password".into()),
        starttls: true,
        tls: email::tls_with_roots(cert.roots.clone()),
        local_hostname: "joseph-host".into(),
    }
}

/// E-mail: STARTTLS, AUTH, Python's message, refused recipients and
/// servers without STARTTLS or with an untrusted certificate.
#[tokio::test]
async fn email_sends_over_starttls() {
    let cert = TestCert::localhost();
    let server = SmtpMock::start(SmtpScript::default(), &cert).await;
    let delivery = record("EMAIL", "trader@example.test");
    smtp(server.port, &cert, true)
        .send(&delivery)
        .await
        .unwrap();
    {
        let log = server.log.lock().unwrap();
        let commands: Vec<&str> = log.commands.iter().map(String::as_str).collect();
        let size = log.messages[0].len();
        assert_eq!(
            commands,
            [
                "ehlo joseph-host",
                "STARTTLS",
                "ehlo joseph-host",
                &format!(
                    "AUTH PLAIN {}",
                    data_encoding::BASE64.encode(b"\0mailer\0smtp-password")
                ),
                &format!("mail FROM:<alerts@joseph.test> size={size}"),
                "rcpt TO:<trader@example.test>",
                "data",
                "QUIT",
            ]
        );
        assert_eq!(
            log.messages[0],
            format!(
                "Subject: Joseph ENTRY_CONFIRMED LONG mock:perp:BTCUSD\r\nFrom: alerts@joseph.test\r\n\
                 To: trader@example.test\r\nMessage-ID: <{}@joseph.local>\r\n\
                 Content-Type: text/plain; charset=\"utf-8\"\r\nContent-Transfer-Encoding: 8bit\r\n\
                 MIME-Version: 1.0\r\n\r\nEntry confirmed: LONG mock:perp:BTCUSD 5m\r\n\
                 Strategy builtin:ema-trend-long:vabc (PAPER)\r\n\
                 Entry 94790.5  Stop 94000  Target 96000  R:R 1.53\r\nTrend entry é\r\n\
                 Bar close 2026-11-24 16:45 UTC  Data LIVE\r\n",
                delivery.delivery_id
            )
        );
    }
    let login = SmtpMock::start(
        SmtpScript {
            auth: "LOGIN",
            ..SmtpScript::default()
        },
        &cert,
    )
    .await;
    smtp(login.port, &cert, true).send(&delivery).await.unwrap();
    assert!(
        login
            .log
            .lock()
            .unwrap()
            .commands
            .contains(&data_encoding::BASE64.encode(b"smtp-password"))
    );
    let refusing = SmtpMock::start(
        SmtpScript {
            rcpt: "550 5.1.1 no such user",
            ..SmtpScript::default()
        },
        &cert,
    )
    .await;
    let err = smtp(refusing.port, &cert, false)
        .send(&delivery)
        .await
        .unwrap_err();
    assert!(!err.retryable);
    assert_eq!(
        err.message,
        "recipient refused: {'trader@example.test': (550, b'5.1.1 no such user')}"
    );
    let plain = SmtpMock::start(
        SmtpScript {
            starttls: false,
            ..SmtpScript::default()
        },
        &cert,
    )
    .await;
    let err = smtp(plain.port, &cert, true)
        .send(&delivery)
        .await
        .unwrap_err();
    assert!(err.retryable);
    assert_eq!(
        err.message,
        "email transport error: SMTPNotSupportedError: STARTTLS extension not supported by server."
    );
    let mut untrusted = smtp(server.port, &cert, true);
    untrusted.tls = email::tls_with_roots(tokio_rustls::rustls::RootCertStore::empty());
    let err = untrusted.send(&delivery).await.unwrap_err();
    assert!(err.retryable && err.message.starts_with("email transport error: OSError"));
    assert!(!err.message.contains("smtp-password"));
    let port = closed_port().await;
    assert!(
        smtp(port, &cert, true)
            .send(&delivery)
            .await
            .unwrap_err()
            .retryable
    );
}

/// The dispatcher delivers configured channels, backs off, honors
/// Retry-After, dead-letters, and leaves unconfigured channels pending.
#[tokio::test]
async fn dispatcher_retries_and_keeps_unconfigured_channels_pending() {
    let mock = Mock::start().await;
    let store = memory_store().await;
    let clock = TestClock::at(NOW_MS);
    let senders = Senders {
        telegram: Some(Telegram {
            token: BOT.into(),
            base_url: mock.base.clone(),
        }),
        ..Senders::default()
    };
    let v1 = services(store.clone(), senders, clock.clone());
    let telegram = record("TELEGRAM", "12345");
    let email = record("EMAIL", "a@b.co");
    let ui = record("UI", "tenant:t1");
    for delivery in [&telegram, &email, &ui] {
        assert!(store.enqueue(delivery).await.unwrap());
    }
    assert!(!store.enqueue(&telegram).await.unwrap());
    mock.reply(503, "busy");
    let stats = alerts::deliver_once(&v1).await;
    assert_eq!((stats.delivered, stats.retried, stats.dead), (1, 1, 0));
    let failed = store.get(&telegram.delivery_id).await.unwrap().unwrap();
    assert_eq!(
        (failed.status, failed.attempts, failed.next_attempt_ms),
        (DeliveryStatus::Pending, 1, NOW_MS + 2_000)
    );
    assert_eq!(
        failed.last_error.as_deref(),
        Some("telegram returned HTTP 503: busy")
    );
    assert_eq!(
        store.get(&ui.delivery_id).await.unwrap().unwrap().status,
        DeliveryStatus::Delivered
    );
    assert_eq!(store.get(&email.delivery_id).await.unwrap().unwrap(), email);
    clock.0.store(NOW_MS + 2_000, Ordering::SeqCst);
    mock.reply_with(429, vec![("retry-after", "9".into())], "");
    alerts::deliver_once(&v1).await;
    let limited = store.get(&telegram.delivery_id).await.unwrap().unwrap();
    assert_eq!(
        (limited.attempts, limited.next_attempt_ms),
        (2, NOW_MS + 11_000)
    );
    clock.0.store(NOW_MS + 11_000, Ordering::SeqCst);
    let stats = alerts::deliver_once(&v1).await;
    assert_eq!(stats.delivered, 1);
    let done = store.get(&telegram.delivery_id).await.unwrap().unwrap();
    assert_eq!(
        (
            done.status,
            done.attempts,
            done.delivered_at_ms,
            done.last_error
        ),
        (DeliveryStatus::Delivered, 3, Some(NOW_MS + 11_000), None)
    );
    // A permanent failure dead-letters at once; retries stop at six.
    let rejected = record("TELEGRAM", "999");
    store.enqueue(&rejected).await.unwrap();
    mock.reply(400, "chat not found");
    assert_eq!(alerts::deliver_once(&v1).await.dead, 1);
    let mut tired = record("TELEGRAM", "777");
    tired.attempts = 5;
    store.enqueue(&tired).await.unwrap();
    mock.reply(500, "");
    assert_eq!(alerts::deliver_once(&v1).await.dead, 1);
    let dead: Vec<String> = store
        .dead_letters(10)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.delivery_id)
        .collect();
    assert_eq!(dead.len(), 2);
    assert!(dead.contains(&rejected.delivery_id) && dead.contains(&tired.delivery_id));
    assert_eq!(store.get(&email.delivery_id).await.unwrap().unwrap(), email);
    let _: Arc<_> = v1;
}
