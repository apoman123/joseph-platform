// SPDX-License-Identifier: MIT
//! Cross-language migration tests: databases written by the Python Market
//! service are read through the Rust ports, and the reverse.
//!
//! The committed `fixtures/python-market.sql` dump always runs. With the
//! Market Python environment (`joseph-market-engine/.venv` or `uv`), the
//! tests also regenerate a Python database and let the Python adapters
//! verify a database the Rust store wrote; set
//! `JOSEPH_REQUIRE_PYTHON_COMPAT=1` to fail instead of skipping without it.
//! `JOSEPH_TEST_POSTGRES_URL` opts in to the same checks on PostgreSQL inside
//! a temporary schema.

use joseph_contracts::BuyVolumeMethod;
use joseph_market_store::{
    AlertOutbox, Basis, CandleRepository, DeliveryRecord, DeliveryStatus, Instrument, ScriptSave,
    ScriptStore, SeriesKey, SignalFilter, SignalRow, SignalStore, Span, SparseBar,
    SparseBarArchive, SqlStore, Timeframe, WorkspaceStore,
};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

/// Shared dataset both languages write and check.
const DATASET: &str = include_str!("../fixtures/compat-dataset.json");
/// Contract signal fixtures the dataset selects by index.
const SIGNALS: &str =
    include_str!("../../../joseph-terminal/packages/contracts/fixtures/signal.fixture.json");
/// SQL dump of a database the Python adapters wrote.
const PYTHON_DUMP: &str = include_str!("../fixtures/python-market.sql");
/// Python tables whose definitions migration must leave untouched.
const PYTHON_TABLES: [&str; 7] = [
    "alert_outbox",
    "alert_subscriptions",
    "python_script_heads",
    "python_script_versions",
    "signals",
    "sparse_bar_coverage",
    "sparse_bars",
];

/// Counter that keeps temporary paths unique within the test process.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Temporary directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    /// Creates a fresh directory named after `label`.
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "joseph-market-store-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Returns the path of `name` inside the directory.
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    /// Removes the directory and its files.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns the parsed shared dataset.
fn dataset() -> Value {
    serde_json::from_str(DATASET).unwrap()
}

/// Returns the contract signal fixture with index `index`.
fn signal_fixture(index: &Value) -> Value {
    let fixtures: Value = serde_json::from_str(SIGNALS).unwrap();
    fixtures["valid"][index.as_u64().unwrap() as usize].clone()
}

/// Returns the dataset's sparse instrument.
fn sparse_instrument() -> Instrument {
    dataset()["sparse"]["instrument_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// Parses the optional decimal string `value`.
fn optional_decimal(value: &Value) -> Option<Decimal> {
    value.as_str().map(|text| text.parse().unwrap())
}

/// Builds the dataset's sparse bars; `as_read` drops the method of bars
/// without taker volume, as both adapters do on read.
fn sparse_bars(as_read: bool) -> Vec<SparseBar> {
    dataset()["sparse"]["bars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bar| {
            let taker = optional_decimal(&bar["taker_buy_base_volume"]);
            let method = match bar["taker_buy_method"].as_str() {
                Some("taker") => Some(BuyVolumeMethod::Taker),
                Some("classified") => Some(BuyVolumeMethod::Classified),
                _ => None,
            };
            SparseBar {
                start_ms: bar["start_ms"].as_u64().unwrap(),
                open: bar["open"].as_str().unwrap().parse().unwrap(),
                high: bar["high"].as_str().unwrap().parse().unwrap(),
                low: bar["low"].as_str().unwrap().parse().unwrap(),
                close: bar["close"].as_str().unwrap().parse().unwrap(),
                base_volume: bar["base_volume"].as_str().unwrap().parse().unwrap(),
                quote_turnover: optional_decimal(&bar["quote_turnover"]),
                taker_buy_method: if as_read && taker.is_none() {
                    None
                } else {
                    method
                },
                taker_buy_base_volume: taker,
                trade_count: bar["trade_count"].as_u64(),
                event_ts_ms: bar["event_ts_ms"].as_u64(),
                source: bar["source"].as_str().unwrap().to_owned(),
                received_at_ms: bar["received_at_ms"].as_u64().unwrap(),
            }
        })
        .collect()
}

/// Returns the dataset's sparse coverage spans.
fn sparse_coverage() -> Vec<Span> {
    dataset()["sparse"]["coverage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|span| Span::new(span[0].as_u64().unwrap(), span[1].as_u64().unwrap()))
        .collect()
}

/// Builds the dataset's outbox records.
fn deliveries() -> Vec<DeliveryRecord> {
    dataset()["outbox"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| DeliveryRecord {
            delivery_id: row["delivery_id"].as_str().unwrap().into(),
            idempotency_key: row["idempotency_key"].as_str().unwrap().into(),
            tenant_id: row["tenant_id"].as_str().unwrap().into(),
            channel: row["channel"].as_str().unwrap().into(),
            target: row["target"].as_str().unwrap().into(),
            payload: signal_fixture(&row["signal_index"]),
            status: match row["status"].as_str().unwrap() {
                "PENDING" => DeliveryStatus::Pending,
                "DELIVERED" => DeliveryStatus::Delivered,
                _ => DeliveryStatus::Dead,
            },
            attempts: row["attempts"].as_u64().unwrap() as u32,
            next_attempt_ms: row["next_attempt_ms"].as_u64().unwrap(),
            last_error: row["last_error"].as_str().map(str::to_owned),
            created_at_ms: row["created_at_ms"].as_u64().unwrap(),
            delivered_at_ms: row["delivered_at_ms"].as_u64(),
        })
        .collect()
}

/// Builds the dataset's signals from the contract fixtures.
fn signals() -> Vec<SignalRow> {
    dataset()["signal_indexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|index| SignalRow::from_contract(signal_fixture(index)).unwrap())
        .collect()
}

/// Compares JSON values, treating decimal strings with equal values as equal
/// (Python stores `"3.00"` as `"3"`).
fn same_json(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(a), Value::String(b)) => {
            a == b
                || matches!(
                    (a.parse::<Decimal>(), b.parse::<Decimal>()),
                    (Ok(x), Ok(y)) if x == y
                )
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same_json(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_json(x, y))
        }
        _ => left == right,
    }
}

/// Writes the whole dataset through the Rust ports into `store`.
async fn write_dataset(store: &SqlStore) {
    let instrument = sparse_instrument();
    SparseBarArchive::put(
        store,
        &instrument,
        "lighter",
        &sparse_bars(false),
        &sparse_coverage(),
    )
    .await
    .unwrap();
    for record in deliveries() {
        assert!(store.enqueue(&record).await.unwrap());
    }
    for signal in signals() {
        assert!(store.insert(&signal).await.unwrap());
    }
    let rows = scripts();
    for (tenant, body, _) in &rows {
        let version = body["version"].as_i64().unwrap();
        let expected = (version > 1).then_some(version - 1);
        let saved = store
            .save_script(
                tenant,
                body["script_id"].as_str().unwrap(),
                version,
                &body.to_string(),
                expected,
            )
            .await
            .unwrap();
        assert_eq!(saved, ScriptSave::Saved);
    }
    for (tenant, body, _) in &rows {
        let script_id = body["script_id"].as_str().unwrap();
        let visible = rows
            .iter()
            .any(|(other, row, head)| other == tenant && row["script_id"] == script_id && *head);
        if !visible {
            store.archive_script(tenant, script_id).await.unwrap();
        }
    }
}

/// Saves the dataset's Terminal workspace sets through the Rust port, each
/// once per entry of its `saves`.
async fn write_workspaces(store: &SqlStore) {
    for row in dataset()["workspace_sets"].as_array().unwrap() {
        let (tenant, user) = (
            row["tenant_id"].as_str().unwrap(),
            row["user_id"].as_str().unwrap(),
        );
        for body in row["saves"].as_array().unwrap() {
            store
                .save_workspace_set(
                    tenant,
                    user,
                    &body.to_string(),
                    row["updated_at_ms"].as_i64().unwrap(),
                )
                .await
                .unwrap();
        }
    }
}

/// Checks the Terminal workspace sets of `store`, however written: the
/// last save of each user, counted, and no set for another user.
async fn assert_workspaces(store: &SqlStore) {
    for row in dataset()["workspace_sets"].as_array().unwrap() {
        let saves = row["saves"].as_array().unwrap();
        let stored = store
            .workspace_set(
                row["tenant_id"].as_str().unwrap(),
                row["user_id"].as_str().unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.revision, saves.len() as i64);
        assert_eq!(stored.updated_at_ms, row["updated_at_ms"].as_i64().unwrap());
        let body: Value = serde_json::from_str(&stored.body).unwrap();
        assert!(same_json(&body, saves.last().unwrap()), "{}", stored.body);
    }
    assert!(
        store
            .workspace_set("tenant-01", "user-02")
            .await
            .unwrap()
            .is_none()
    );
}

/// Returns the dataset's tenant script versions: tenant, body and whether
/// it is the visible head.
fn scripts() -> Vec<(String, Value, bool)> {
    dataset()["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["tenant_id"].as_str().unwrap().to_owned(),
                row["body"].clone(),
                row["head"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// Checks the tenant script versions of `store`.
async fn assert_scripts(store: &SqlStore) {
    for (tenant, body, head) in scripts() {
        let script_id = body["script_id"].as_str().unwrap();
        let version = body["version"].as_i64().unwrap();
        let stored = store
            .script_version(&tenant, script_id, Some(version))
            .await
            .unwrap()
            .unwrap();
        let stored: Value = serde_json::from_str(&stored).unwrap();
        assert!(same_json(&stored, &body), "{tenant}/{script_id} v{version}");
        if head {
            let latest = store
                .script_version(&tenant, script_id, None)
                .await
                .unwrap()
                .unwrap();
            let latest: Value = serde_json::from_str(&latest).unwrap();
            assert!(same_json(&latest, &body), "{tenant}/{script_id} head");
        }
    }
    assert!(
        store
            .script_version("tenant-01", "old-lib", None)
            .await
            .unwrap()
            .is_none()
    );
    let visible = store
        .script_versions("tenant-01", None, 10, 0)
        .await
        .unwrap();
    assert_eq!(visible.len(), 1);
    let history: Vec<i64> = store
        .script_versions("tenant-01", Some("close-plot"), 10, 0)
        .await
        .unwrap()
        .iter()
        .map(|text| {
            serde_json::from_str::<Value>(text).unwrap()["version"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert_eq!(history, [2, 1]);
}

/// Checks that `store` holds exactly the shared dataset, however written.
async fn assert_dataset(store: &SqlStore) {
    let instrument = sparse_instrument();
    let expected = sparse_bars(true);
    let first = expected[0].start_ms;
    let end = expected.last().unwrap().start_ms + 60_000;
    assert_eq!(
        store
            .minutes(&instrument, "lighter", first, end)
            .await
            .unwrap(),
        expected
    );
    assert_eq!(
        SparseBarArchive::coverage(store, &instrument, "lighter", 0, i64::MAX as u64)
            .await
            .unwrap(),
        sparse_coverage()
    );
    for record in deliveries() {
        assert_eq!(store.get(&record.delivery_id).await.unwrap(), Some(record));
    }
    assert_eq!(
        store.dead_letters(10).await.unwrap()[0].delivery_id,
        "dlv-0003"
    );
    let mut expected = signals();
    expected.sort_by(|a, b| {
        b.bar_close_ms
            .cmp(&a.bar_close_ms)
            .then(a.signal_id.cmp(&b.signal_id))
    });
    let filter = SignalFilter {
        limit: 10,
        ..SignalFilter::default()
    };
    let stored = store.query("tenant-01", &filter).await.unwrap();
    assert_eq!(stored.len(), expected.len());
    for (got, want) in stored.iter().zip(&expected) {
        assert_eq!(
            (&got.signal_id, &got.dedupe_key, &got.kind, got.bar_close_ms),
            (
                &want.signal_id,
                &want.dedupe_key,
                &want.kind,
                want.bar_close_ms
            )
        );
        assert!(
            same_json(&got.body, &want.body),
            "{} body differs",
            got.signal_id
        );
    }
    assert_scripts(store).await;
}

/// Writes rows of each kind through Rust into the database at `store` and
/// checks dedupe against the existing dataset rows.
async fn assert_rust_writes(store: &SqlStore) {
    assert!(!store.enqueue(&deliveries()[0]).await.unwrap());
    assert!(!store.insert(&signals()[0]).await.unwrap());
    let mut extra = signals()[0].clone();
    extra.signal_id = "sig-rust-0001".into();
    extra.dedupe_key = "rust|dedupe".into();
    assert!(store.insert(&extra).await.unwrap());
    let instrument = sparse_instrument();
    let mut bar = sparse_bars(false)[0].clone();
    bar.start_ms = 1_795_000_200_000;
    SparseBarArchive::put(
        store,
        &instrument,
        "lighter",
        &[bar.clone()],
        &[Span::new(1_795_000_200_000, 1_795_000_260_000)],
    )
    .await
    .unwrap();
    assert_eq!(
        SparseBarArchive::coverage(store, &instrument, "lighter", 0, i64::MAX as u64)
            .await
            .unwrap()[0],
        Span::new(1_795_000_020_000, 1_795_000_260_000)
    );
    let key = SeriesKey {
        instrument: "binance:perp:BTCUSDT".parse().unwrap(),
        timeframe: Timeframe::Minute,
        provider: "binance".into(),
        basis: Basis::default(),
    };
    let candle = bar.to_candle(&instrument);
    assert!(candle.is_ok());
    assert!(store.range(&key, 0, 1).await.unwrap().is_empty());
}

/// Returns the SQLAlchemy-style URL of the SQLite file `path`.
fn sqlite_url(path: &Path) -> String {
    format!("sqlite:///{}", path.display())
}

/// Returns the stored definitions of the Python tables in the SQLite file `path`.
async fn python_table_sql(path: &Path) -> Vec<(String, String)> {
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    let mut rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    rows.retain(|(name, _)| {
        PYTHON_TABLES
            .iter()
            .any(|table| name == table || name.contains(table))
    });
    conn.close().await.unwrap();
    rows
}

/// Returns the repository root.
fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns a command that runs Python in the Market project: its synced
/// virtual environment when present, else `uv run`. Returns `None` (or
/// fails when `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) when neither is available.
fn python() -> Option<Command> {
    let venv = repository_root().join("joseph-market-engine/.venv/bin/python");
    if venv.is_file() {
        return Some(Command::new(venv));
    }
    let uv = Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if uv {
        let mut command = Command::new("uv");
        command.args(["run", "--project", "joseph-market-engine", "python"]);
        return Some(command);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the Python checks"
    );
    eprintln!("skipping live Python compatibility checks: no Market Python environment");
    None
}

/// Runs `tools/market_store_compat.py` `command` on `path` with `python`,
/// asserting success.
fn run_python(mut python: Command, command: &str, path: &Path) {
    let output = python
        .current_dir(repository_root())
        .args(["tools/market_store_compat.py", command])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "python {command} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Reads the committed Python dump through the Rust ports, checks that
/// migration leaves the Python schema alone and writes into it.
#[tokio::test]
async fn reads_and_extends_the_committed_python_database() {
    let dir = TempDir::new("dump");
    let path = dir.file("python.db");
    {
        let mut conn =
            sqlx::SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", path.display()))
                .await
                .unwrap();
        conn.execute(sqlx::raw_sql(PYTHON_DUMP)).await.unwrap();
        conn.close().await.unwrap();
    }
    let before = python_table_sql(&path).await;
    assert_eq!(
        before
            .iter()
            .filter(|(name, _)| PYTHON_TABLES.contains(&name.as_str()))
            .count(),
        PYTHON_TABLES.len()
    );
    let store = SqlStore::connect(&sqlite_url(&path)).await.unwrap();
    store.migrate().await.unwrap();
    // Migration 2 adds the version language; the rest stays as Python made it.
    let expected: Vec<(String, String)> = before
        .into_iter()
        .map(|(name, sql)| {
            let sql = if name == "python_script_versions" {
                sql.replace(
                    "body_json TEXT NOT NULL, \n",
                    "body_json TEXT NOT NULL, language VARCHAR(16) NOT NULL DEFAULT 'python', \n",
                )
            } else {
                sql
            };
            (name, sql)
        })
        .collect();
    assert_eq!(python_table_sql(&path).await, expected);
    assert_dataset(&store).await;
    assert_rust_writes(&store).await;
    store.close().await;
}

/// Regenerates a database with the Python adapters and reads it from Rust.
#[tokio::test]
async fn reads_a_fresh_python_database() {
    let Some(python) = python() else {
        return;
    };
    let dir = TempDir::new("python");
    let path = dir.file("python.db");
    run_python(python, "write", &path);
    let store = SqlStore::connect(&sqlite_url(&path)).await.unwrap();
    store.migrate().await.unwrap();
    assert_dataset(&store).await;
    assert_workspaces(&store).await;
    store.close().await;
}

/// Writes the dataset from Rust into a new database and lets the Python
/// adapters verify it.
#[tokio::test]
async fn python_reads_a_rust_database() {
    let dir = TempDir::new("rust");
    let path = dir.file("nested/rust.db");
    let store = SqlStore::connect(&sqlite_url(&path)).await.unwrap();
    store.migrate().await.unwrap();
    write_dataset(&store).await;
    write_workspaces(&store).await;
    assert_dataset(&store).await;
    assert_workspaces(&store).await;
    store.close().await;
    if let Some(python) = python() {
        run_python(python, "verify", &path);
    }
}

/// Runs the dataset round trip on PostgreSQL in a temporary schema when
/// `JOSEPH_TEST_POSTGRES_URL` is set.
#[tokio::test]
async fn round_trips_on_postgres_when_configured() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL checks: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let schema = format!(
        "joseph_store_test_{}_{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .await
        .unwrap();
    let separator = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{separator}options=-csearch_path%3D{schema}");
    let result = tokio::spawn(async move {
        let store = SqlStore::connect(&scoped).await.unwrap();
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        write_dataset(&store).await;
        write_workspaces(&store).await;
        assert_dataset(&store).await;
        assert_workspaces(&store).await;
        assert_rust_writes(&store).await;
        store.close().await;
    })
    .await;
    admin
        .execute(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .await
        .unwrap();
    admin.close().await.unwrap();
    if let Err(err) = result {
        std::panic::resume_unwind(err.into_panic());
    }
}
