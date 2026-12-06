// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Cross-service alert handover on one database: the Python Market service
//! queues deliveries and the Rust dispatcher delivers them, and the
//! reverse; each resumes a delivery the other failed, with the attempt
//! count and backoff carried over. Channels neither side has credentials
//! for (e-mail, LINE) stay pending and untouched throughout. Subscriptions
//! and alert jobs written by either service read back identically in the
//! other, and alert job bodies stay byte-equal to pydantic's JSON so both
//! services' compare-and-swap updates succeed.
//!
//! The Python side runs `tools/market_alerts_handover.py` in the Market
//! environment (skipped without one unless `JOSEPH_REQUIRE_PYTHON_COMPAT=1`).
//! `JOSEPH_TEST_POSTGRES_URL` repeats the handover on PostgreSQL in a
//! temporary schema (the Python side then needs `uv` for psycopg).

mod alerts_support;
mod support;

use alerts_support::{Mock, services};
use joseph_market_engine::{
    alerts::{
        self, AlertsHost, Senders,
        channels::{Telegram, Webhook},
        jobs::AlertJob,
        model::sha256_hex,
    },
    api::auth::Principal,
};
use joseph_market_store::{BodyRow, BodyStore, BodyTable, SqlStore};
use ring::{agreement, hmac, rand::SystemRandom};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    process::Command,
    sync::{Arc, atomic::Ordering},
};
use support::TestClock;

/// Routing time of the first signals.
const NOW_MS: u64 = 1_795_538_833_250;
/// Fake Telegram token both sides use.
const BOT: &str = "000000:handover-fake-bot-token";
/// Fake webhook secret both sides use.
const SECRET: &str = "handover-fake-webhook-secret";

/// Returns the repository root.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns the command running the Market Python (with psycopg when
/// `postgres`), or None when unavailable (failing under
/// `JOSEPH_REQUIRE_PYTHON_COMPAT=1`).
fn python(postgres: bool) -> Option<Vec<String>> {
    let project = root().join("joseph-market-engine");
    let uv = Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if uv {
        let mut command: Vec<String> = ["uv", "run", "--frozen", "--project"]
            .map(String::from)
            .into();
        command.push(project.display().to_string());
        if postgres {
            command.extend(["--with".into(), "psycopg[binary]>=3.2,<4".into()]);
        }
        command.push("python".into());
        return Some(command);
    }
    let venv = project.join(".venv/bin/python");
    if venv.is_file() && !postgres {
        return Some(vec![venv.display().to_string()]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the handover tests"
    );
    eprintln!("skipping the alert handover: no Market Python environment");
    None
}

/// The Python side of one handover.
struct Py {
    /// Interpreter command.
    command: Vec<String>,
    /// SQLAlchemy URL of the shared database.
    url: String,
}

impl Py {
    /// Runs `tools/market_alerts_handover.py` `args` and returns its JSON.
    async fn run(&self, args: &[&str]) -> Value {
        let output = tokio::process::Command::new(&self.command[0])
            .args(&self.command[1..])
            .arg("tools/market_alerts_handover.py")
            .arg(args[0])
            .arg(&self.url)
            .args(&args[1..])
            .current_dir(root())
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "python {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let line = stdout
            .lines()
            .rfind(|line| !line.trim().is_empty())
            .unwrap();
        serde_json::from_str(line).unwrap()
    }

    /// Returns the outbox row of `delivery_id`.
    async fn row(&self, delivery_id: &str) -> Value {
        self.run(&["rows"]).await["outbox"][delivery_id].clone()
    }
}

/// Returns the delivery ids by channel of a Python `queue` result.
fn by_channel(queued: &Value) -> Vec<(String, String)> {
    queued["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["channel"].as_str().unwrap().to_owned(),
                row["delivery_id"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// Returns the id of the delivery on `channel` in `deliveries`.
fn id_of(deliveries: &[(String, String)], channel: &str) -> String {
    deliveries
        .iter()
        .find(|(name, _)| name == channel)
        .unwrap()
        .1
        .clone()
}

/// Asserts that a webhook request carries a valid signature.
fn assert_signed(request: &alerts_support::Captured) {
    let key = hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes());
    let mut message = format!("{}.", request.header("x-joseph-timestamp")).into_bytes();
    message.extend_from_slice(&request.body);
    let digest: String = hmac::sign(&key, &message)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        request.header("x-joseph-signature"),
        format!("sha256={digest}")
    );
}

/// A Rust entry signal of tenant `t1`, number `number`.
fn rust_signal(number: u32) -> Value {
    let key = format!("handover|t1|rust-{number}");
    json!({
        "signal_id": joseph_market_engine::scripts::signals::signal_id_for(&key),
        "dedupe_key": key, "tenant_id": "t1", "strategy_id": "builtin:ema-trend-long",
        "strategy_version_id": "builtin:ema-trend-long:vabc", "source_hash": "abc",
        "instrument_id": "mock:perp:BTCUSD", "direction": "LONG", "timeframe": "5m",
        "kind": "ENTRY_CONFIRMED", "severity": "ENTRY", "mode": "PAPER",
        "bar_start_ms": 1_795_538_400_000_i64, "bar_close_ms": 1_795_538_700_000_i64,
        "evaluated_at_ms": NOW_MS, "data_source": "LIVE", "entry_price": "94790.5",
        "stop_price": "94000", "target_price": "96000", "rr": "1.53",
        "message": format!("rust {number}"), "condition": null,
    })
}

/// Hands the database at `url` back and forth between the services.
async fn handover(url: &str, py: Py) {
    let telegram = Mock::start().await;
    let hook = Mock::start().await;
    let hook_url = format!("{}/hook", hook.base);
    let channels: BTreeSet<String> = ["UI", "TELEGRAM", "WEBHOOK", "EMAIL", "LINE"]
        .map(String::from)
        .into();

    // Python queues; Rust delivers the configured channels only.
    let first = by_channel(
        &py.run(&["queue", "--signal", "1", "--hook", &hook_url])
            .await,
    );
    assert_eq!(first.len(), 5, "{first:?}");
    let store = Arc::new(SqlStore::connect(url).await.unwrap());
    store.migrate().await.unwrap();
    let clock = TestClock::at(NOW_MS);
    let senders = Senders {
        telegram: Some(Telegram {
            token: BOT.into(),
            base_url: telegram.base.clone(),
        }),
        webhook: Some(Webhook {
            secret: SECRET.into(),
            allow_insecure_localhost: true,
        }),
        ..Senders::default()
    };
    let v1 = services(store.clone(), senders, clock.clone());
    let stats = alerts::deliver_once(&v1).await;
    assert_eq!((stats.delivered, stats.retried, stats.dead), (3, 0, 0));
    let rows = py.run(&["rows"]).await;
    for (channel, id) in &first {
        let row = &rows["outbox"][id];
        if channel == "EMAIL" || channel == "LINE" {
            assert_eq!(
                (
                    row["status"].as_str(),
                    row["attempts"].as_u64(),
                    row["next_attempt_ms"].as_u64()
                ),
                (Some("PENDING"), Some(0), Some(NOW_MS)),
                "{channel}"
            );
        } else {
            assert_eq!(
                (row["status"].as_str(), row["attempts"].as_u64()),
                (Some("DELIVERED"), Some(1)),
                "{channel}"
            );
        }
    }
    let sent = telegram.take();
    assert_eq!(sent[0].path, format!("/bot{BOT}/sendMessage"));
    assert_eq!(sent[0].json()["chat_id"], "12345");
    let posted = hook.take();
    assert_signed(&posted[0]);
    assert_eq!(posted[0].json()["delivery_id"], id_of(&first, "WEBHOOK"));

    // Python fails a Telegram delivery; Rust resumes it after the backoff.
    let second = by_channel(
        &py.run(&["queue", "--signal", "2", "--hook", &hook_url])
            .await,
    );
    telegram.reply(503, "busy");
    let stats = py
        .run(&[
            "deliver",
            "--now-ms",
            &NOW_MS.to_string(),
            "--telegram",
            &telegram.base,
        ])
        .await;
    assert_eq!(stats, json!({"delivered": 2, "retried": 1, "dead": 0}));
    let failed = py.row(&id_of(&second, "TELEGRAM")).await;
    assert_eq!(
        (
            failed["attempts"].as_u64(),
            failed["next_attempt_ms"].as_u64()
        ),
        (Some(1), Some(NOW_MS + 2_000))
    );
    clock.0.store(NOW_MS + 2_000, Ordering::SeqCst);
    assert_eq!(alerts::deliver_once(&v1).await.delivered, 1);
    let resumed = py.row(&id_of(&second, "TELEGRAM")).await;
    assert_eq!(
        (
            resumed["status"].as_str(),
            resumed["attempts"].as_u64(),
            resumed["last_error"].as_str()
        ),
        (Some("DELIVERED"), Some(2), None)
    );

    // Rust stores subscriptions and queues; Python delivers.
    let host: &Arc<AlertsHost> = v1.alerts.as_ref().unwrap();
    let principal = Principal {
        tenant_id: "t1".into(),
        user_id: "u".into(),
        scopes: BTreeSet::new(),
    };
    for (id, body) in [
        (
            "rs-telegram",
            json!({"channel": "TELEGRAM", "target": "@rust_alerts"}),
        ),
        (
            "rs-mail",
            json!({"channel": "EMAIL", "target": "rust@example.test",
            "quiet_hours": {"start": "23:00", "end": "06:00", "tz": "Europe/Berlin",
                            "bypass_severities": ["ENTRY", "CRITICAL"]}}),
        ),
    ] {
        alerts::upsert(host, &principal, id, body.as_object().unwrap())
            .await
            .unwrap();
    }
    let browser =
        agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
            .unwrap();
    let endpoint = "https://fcm.googleapis.com/fcm/send/handover";
    let push = json!({
        "channel": "WEB_PUSH",
        "target": format!("device-{}", &sha256_hex(endpoint.as_bytes())[..32]),
        "web_push": {"endpoint": endpoint, "keys": {
            "p256dh": joseph_market_engine::alerts::webpush::b64url(
                browser.compute_public_key().unwrap().as_ref()),
            "auth": "AAAAAAAAAAAAAAAAAAAAAA"}},
    });
    alerts::upsert(host, &principal, "rs-push", push.as_object().unwrap())
        .await
        .unwrap();
    let third = rust_signal(3);
    alerts::enqueue_signal(&store, &third, &channels, NOW_MS + 2_000, false).await;
    let stats = py
        .run(&[
            "deliver",
            "--now-ms",
            &(NOW_MS + 2_000).to_string(),
            "--telegram",
            &telegram.base,
        ])
        .await;
    assert_eq!(stats, json!({"delivered": 4, "retried": 0, "dead": 0}));
    let chats: BTreeSet<String> = telegram
        .take()
        .iter()
        .map(|request| request.json()["chat_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        chats,
        BTreeSet::from(["12345".into(), "@rust_alerts".into()])
    );
    assert_signed(&hook.take()[0]);

    // Rust fails a Telegram delivery; Python resumes it.
    alerts::delete(host, &principal, "rs-telegram")
        .await
        .unwrap();
    clock.0.store(NOW_MS + 3_000, Ordering::SeqCst);
    let fourth = rust_signal(4);
    alerts::enqueue_signal(&store, &fourth, &channels, NOW_MS + 3_000, false).await;
    telegram.reply(503, "busy");
    let stats = alerts::deliver_once(&v1).await;
    assert_eq!((stats.delivered, stats.retried), (2, 1));
    let key = format!("{}:TELEGRAM:12345", fourth["signal_id"].as_str().unwrap());
    let delivery = alerts::model::delivery_id(&key);
    assert_eq!(
        py.row(&delivery).await["next_attempt_ms"].as_u64(),
        Some(NOW_MS + 5_000)
    );
    let stats = py
        .run(&[
            "deliver",
            "--now-ms",
            &(NOW_MS + 5_000).to_string(),
            "--telegram",
            &telegram.base,
        ])
        .await;
    assert_eq!(stats, json!({"delivered": 1, "retried": 0, "dead": 0}));
    let resumed = py.row(&delivery).await;
    assert_eq!(
        (resumed["status"].as_str(), resumed["attempts"].as_u64()),
        (Some("DELIVERED"), Some(2))
    );

    // Unsendable channels stayed pending and untouched in both services.
    let rows = py.run(&["rows"]).await;
    for row in rows["outbox"].as_object().unwrap().values() {
        if row["channel"] == "EMAIL" || row["channel"] == "LINE" {
            assert_eq!(
                (row["status"].as_str(), row["attempts"].as_u64()),
                (Some("PENDING"), Some(0))
            );
        }
    }
    // Both services list the same subscriptions; the device stays private.
    let listed = alerts::list(host, &principal).await.unwrap();
    assert_eq!(listed["subscriptions"], rows["subscriptions"]);
    assert_eq!(rows["web_push_registered"], json!(["rs-push"]));

    // Alert job bodies keep pydantic's exact JSON in both directions.
    py.run(&["job"]).await;
    let stored = store
        .body(BodyTable::ScriptJobs, "t1", "py-job-1")
        .await
        .unwrap()
        .unwrap();
    let mut job: AlertJob = serde_json::from_str(&stored.body).unwrap();
    // Rust keeps the JSON values (its maps sort keys); its own updates swap
    // on the exact stored text, and Python's on the text it re-serializes.
    assert_eq!(
        serde_json::from_str::<Value>(&serde_json::to_string(&job).unwrap()).unwrap(),
        serde_json::from_str::<Value>(&stored.body).unwrap()
    );
    job.last_error = Some("checked by Rust é".into());
    job.last_checked_ms = Some(NOW_MS as i64);
    let row = BodyRow {
        tenant_id: "t1".into(),
        id: job.job_id.clone(),
        tag: "alert".into(),
        body: serde_json::to_string(&job).unwrap(),
    };
    assert!(
        store
            .replace_body(BodyTable::ScriptJobs, &row, &stored.body)
            .await
            .unwrap()
    );
    assert_eq!(
        py.run(&["rows"]).await["alert_jobs_exact"],
        json!({"py-job-1": true})
    );
    store.close().await;
}

/// Hands a SQLite database back and forth.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_and_rust_hand_over_alerts_on_sqlite() {
    let Some(command) = python(false) else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("joseph-alert-handover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite:///{}", dir.join("market.db").display());
    handover(
        &url,
        Py {
            command,
            url: url.clone(),
        },
    )
    .await;
    std::fs::remove_dir_all(dir).unwrap();
}

/// Hands a PostgreSQL schema back and forth when configured.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_and_rust_hand_over_alerts_on_postgres() {
    let Ok(base) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping the PostgreSQL handover: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let Some(command) = python(true) else {
        return;
    };
    let schema = format!("joseph_alert_handover_{}", std::process::id());
    let mut admin = sqlx::PgConnection::connect(&base).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .await
        .unwrap();
    let rest = base.split_once("://").unwrap().1;
    let separator = if rest.contains('?') { '&' } else { '?' };
    let url = format!("postgresql+psycopg://{rest}{separator}options=-csearch_path%3D{schema}");
    let outcome = tokio::spawn({
        let url = url.clone();
        async move {
            handover(
                &url,
                Py {
                    command,
                    url: url.clone(),
                },
            )
            .await
        }
    })
    .await;
    admin
        .execute(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .await
        .unwrap();
    admin.close().await.unwrap();
    if let Err(err) = outcome {
        std::panic::resume_unwind(err.into_panic());
    }
}
