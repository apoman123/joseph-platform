// SPDX-License-Identifier: MIT
//! Shared helpers of the integration tests: engines on a manual clock with
//! sequential ids, a served API, the cross-language storage snapshot, the
//! contract-schema validator and the Python environment.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use joseph_execution_core::decimals::{fmt, fmt_optional};
use joseph_execution_core::demo_market::DemoMarket;
use joseph_execution_core::enums::OrderMode;
use joseph_execution_core::memory::{ManualClock, SequentialIds};
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{
    AuditRepository, CredentialRepository, CredentialVault, DeploymentRepository, FillRepository,
    IntentRepository, KillSwitchRepository, LiveArmingRepository, OrderQuery, OrderRepository,
    OutboxRepository, PositionRepository, ReservationRepository, RiskLimitRepository,
    SimulatorRepository,
};
use joseph_execution_engine::app::{Engine, Overrides};
use joseph_execution_engine::config::Settings;
use joseph_execution_engine::storage::SqlStore;
use joseph_execution_engine::vault::{AesGcmVault, DEFAULT_KEY_ID};
use jsonschema::{Draft, Registry, Validator};
use serde_json::{Value, json};

/// Start of the manual clock (Python `ManualClock` default).
pub const START_MS: i64 = 1_795_000_000_000;
/// Bearer token of tenant A.
pub const TOKEN_A: &str = "token-tenant-a";
/// Bearer token of tenant B.
pub const TOKEN_B: &str = "token-tenant-b";
/// Service token of the test settings.
pub const SERVICE_TOKEN: &str = "service-token-test";
/// Tenant A's USD paper account.
pub const PAPER_A: &str = "acct-paper-tenant-a";
/// Tenant B's USD paper account.
pub const PAPER_B: &str = "acct-paper-tenant-b";
/// The mock BTC perpetual.
pub const BTC: &str = "mock:perp:BTCUSD";

/// Counter that keeps temporary paths unique within the test process.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Temporary directory removed when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    /// Creates a fresh directory named after `label`.
    pub fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "joseph-execution-engine-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Returns the path of `name` inside the directory.
    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    /// Removes the directory and its files.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A test engine with handles to its manual clock and simulators.
pub struct TestEngine {
    /// The engine.
    pub engine: Arc<Engine>,
    /// Manual clock.
    pub clock: Arc<ManualClock>,
}

/// Builds an engine over `database_url` (in-memory when `None`) with the
/// test settings adjusted by `adjust`, a manual clock, sequential ids and
/// `paper` (a new simulator when `None`), and provisions both tenants'
/// paper accounts like the Python harness.
pub fn engine_with(
    database_url: Option<&str>,
    adjust: impl FnOnce(&mut Settings),
    paper: Option<Arc<PaperVenue>>,
    clock: Option<Arc<ManualClock>>,
) -> TestEngine {
    engine_with_ids(database_url, adjust, paper, clock, "id")
}

/// Builds an engine like [`engine_with`] whose sequential ids start with
/// `prefix` (a restarted engine needs fresh ids: the counter restarts).
pub fn engine_with_ids(
    database_url: Option<&str>,
    adjust: impl FnOnce(&mut Settings),
    paper: Option<Arc<PaperVenue>>,
    clock: Option<Arc<ManualClock>>,
    prefix: &str,
) -> TestEngine {
    let mut settings = Settings::for_tests();
    if let Some(url) = database_url {
        settings.database_url = url.to_owned();
    }
    adjust(&mut settings);
    let clock = clock.unwrap_or_else(|| Arc::new(ManualClock::new(START_MS)));
    // `JOSEPH_MARKET_GATEWAY=http` engines price from their Market service.
    let market =
        (settings.market_gateway != "http").then(|| Arc::new(DemoMarket::new(clock.clone())));
    let engine = Engine::build(
        settings,
        Overrides {
            clock: Some(clock.clone()),
            ids: Some(Arc::new(SequentialIds::new(prefix))),
            market,
            paper,
            store: None,
        },
    )
    .expect("the test engine builds");
    for tenant in ["tenant-a", "tenant-b"] {
        engine
            .accounts
            .ensure_paper_account(tenant)
            .expect("paper accounts are provisioned");
    }
    TestEngine {
        engine: Arc::new(engine),
        clock,
    }
}

/// Builds an in-memory engine with the test settings.
pub fn engine() -> TestEngine {
    engine_with(None, |_| {}, None, None)
}

/// A served API on a free loopback port.
pub struct Served {
    /// Base URL, e.g. `http://127.0.0.1:1234`.
    pub base: String,
    /// Shutdown trigger of the server.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Server task.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Served {
    /// Stops the server and waits for it.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

/// Serves the API of `engine` on a free loopback port.
pub async fn serve(engine: &Arc<Engine>) -> Served {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let router = joseph_execution_engine::api::router(Arc::clone(engine));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = stopped.await;
            })
            .await;
    });
    Served {
        base,
        stop: Some(stop),
        task: Some(task),
    }
}

/// Returns the vault with the Python test key (`b"k" * 32`).
pub fn test_vault() -> AesGcmVault {
    AesGcmVault::new(&[b'k'; 32], DEFAULT_KEY_ID).unwrap()
}

/// Returns a SQLite URL of `path`.
pub fn sqlite_url(path: &Path) -> String {
    format!("sqlite:///{}", path.display())
}

/// Returns `fmt_optional` as JSON.
fn opt(value: Option<rust_decimal::Decimal>) -> Value {
    fmt_optional(value).map_or(Value::Null, Value::String)
}

/// Builds the cross-language snapshot of `store` (the format of
/// `tools/execution_store_compat.py snapshot`), opening credentials with
/// `vault`.
pub fn snapshot(store: &SqlStore, vault: &AesGcmVault) -> Value {
    store
        .transact_sql(|uow| {
            let mut tenants: Vec<String> = uow
                .all_accounts()
                .into_iter()
                .map(|a| a.tenant_id)
                .collect();
            tenants.sort();
            tenants.dedup();
            let mut accounts = uow.all_accounts();
            accounts.sort_by(|a, b| a.account_id.cmp(&b.account_id));
            let mut credentials = serde_json::Map::new();
            let mut reservations = serde_json::Map::new();
            let mut realized = serde_json::Map::new();
            let mut risk_limits = serde_json::Map::new();
            let mut live_arming = serde_json::Map::new();
            for a in &accounts {
                if let Some(id) = &a.credential_id {
                    let opened = CredentialRepository::get(uow, id)
                        .map(|envelope| json!(vault.open(&envelope).expect("envelope opens")));
                    credentials.insert(id.clone(), opened.unwrap_or(Value::Null));
                }
                let mut per_mode = serde_json::Map::new();
                for (label, mode) in [
                    ("ALL", None),
                    ("PAPER", Some(OrderMode::Paper)),
                    ("SHADOW", Some(OrderMode::Shadow)),
                    ("LIVE", Some(OrderMode::Live)),
                ] {
                    per_mode.insert(
                        label.to_owned(),
                        json!(fmt(ReservationRepository::active_total(uow, &a.account_id, mode))),
                    );
                }
                reservations.insert(a.account_id.clone(), Value::Object(per_mode));
                realized.insert(
                    a.account_id.clone(),
                    json!(fmt(FillRepository::realized_since(uow, &a.account_id, 0))),
                );
                let key = format!("{}|{}", a.tenant_id, a.account_id);
                risk_limits.insert(
                    key.clone(),
                    RiskLimitRepository::get(uow, &a.tenant_id, &a.account_id)
                        .map_or(Value::Null, |m| json!(m)),
                );
                live_arming.insert(
                    key,
                    LiveArmingRepository::get(uow, &a.tenant_id, &a.account_id)
                        .map_or(Value::Null, |arming| arming.to_contract()),
                );
            }
            let intents: Vec<Value> = uow
                .intent_ids()
                .iter()
                .map(|id| {
                    let stored = IntentRepository::get(uow, id).expect("listed intents load");
                    json!({
                        "intent": stored.intent.to_contract(),
                        "decision": stored.decision.to_contract(),
                        "body_hash": stored.body_hash,
                        "deployment_id": stored.intent.deployment_id(),
                    })
                })
                .collect();
            let mut orders = OrderRepository::list(
                uow,
                &OrderQuery {
                    limit: 1_000_000,
                    ..OrderQuery::default()
                },
            );
            orders.sort_by(|a, b| a.order_id.cmp(&b.order_id));
            let orders: Vec<Value> = orders
                .iter()
                .map(|o| {
                    json!({
                        "order_id": o.order_id,
                        "intent_id": o.intent_id,
                        "tenant_id": o.tenant_id,
                        "account_id": o.account_id,
                        "instrument_id": o.instrument_id,
                        "client_order_id": o.client_order_id,
                        "exchange_order_id": o.exchange_order_id,
                        "parent_order_id": o.parent_order_id,
                        "mode": o.mode.as_str(),
                        "role": o.role.as_str(),
                        "side": o.side.as_str(),
                        "order_type": o.order_type.as_str(),
                        "time_in_force": o.time_in_force.as_str(),
                        "quantity_base": fmt(o.quantity_base),
                        "filled_base": fmt(o.filled_base),
                        "avg_fill_price": opt(o.avg_fill_price),
                        "limit_price": opt(o.limit_price),
                        "trigger_price": opt(o.trigger_price),
                        "trigger_basis": o.trigger_basis.map(|b| b.as_str()),
                        "reduce_only": o.reduce_only,
                        "state": o.state.as_str(),
                        "state_reason": o.state_reason,
                        "strategy_version_id": o.strategy_version_id,
                        "signal_id": o.signal_id,
                        "created_at_ms": o.created_at_ms,
                        "updated_at_ms": o.updated_at_ms,
                        "version": o.version,
                        "submit_attempts": o.submit_attempts,
                        "manual_intervention": o.manual_intervention,
                        "fill_ids": o.fill_ids.iter().collect::<Vec<_>>(),
                        "reservation": opt(ReservationRepository::active_for_order(uow, &o.order_id)),
                        "outbox": OutboxRepository::for_aggregate(uow, &o.order_id)
                            .iter()
                            .map(|i| json!({
                                "outbox_id": i.outbox_id,
                                "event_key": i.event_key,
                                "kind": i.kind,
                                "status": i.status,
                                "attempts": i.attempts,
                                "next_attempt_ms": i.next_attempt_ms,
                                "last_error": i.last_error,
                            }))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            let mut fills: Vec<_> = tenants
                .iter()
                .flat_map(|t| FillRepository::list(uow, t, None, None, 1_000_000))
                .collect();
            fills.sort_by(|a, b| a.fill_id.cmp(&b.fill_id));
            let fills: Vec<Value> = fills
                .iter()
                .map(|f| {
                    json!({
                        "fill_id": f.fill_id,
                        "order_id": f.order_id,
                        "account_id": f.account_id,
                        "instrument_id": f.instrument_id,
                        "exchange_fill_id": f.exchange_fill_id,
                        "side": f.side.as_str(),
                        "price": fmt(f.price),
                        "quantity_base": fmt(f.quantity_base),
                        "fee": fmt(f.fee),
                        "fee_asset": f.fee_asset,
                        "liquidity": f.liquidity,
                        "ts_ms": f.ts_ms,
                        "mode": f.mode.as_str(),
                        "realized_pnl": fmt(f.realized_pnl),
                    })
                })
                .collect();
            let mut positions = PositionRepository::list(uow, None, None, true);
            positions.sort_by(|a, b| a.position_id.cmp(&b.position_id));
            let positions: Vec<Value> = positions
                .iter()
                .map(|p| {
                    json!({
                        "position_id": p.position_id,
                        "tenant_id": p.tenant_id,
                        "account_id": p.account_id,
                        "instrument_id": p.instrument_id,
                        "mode": p.mode.as_str(),
                        "signed_qty": fmt(p.signed_qty),
                        "entry_price": opt(p.entry_price),
                        "realized_pnl": fmt(p.realized_pnl),
                        "fees_paid": fmt(p.fees_paid),
                        "leverage": fmt(p.leverage),
                        "updated_at_ms": p.updated_at_ms,
                        "unknown": p.unknown,
                    })
                })
                .collect();
            let mut simulator = serde_json::Map::new();
            for mode in [OrderMode::Paper, OrderMode::Shadow] {
                let orders: serde_json::Map<String, Value> = SimulatorRepository::orders(uow, mode)
                    .into_iter()
                    .map(|((account, client), record)| {
                        (
                            format!("{account}|{client}"),
                            json!({
                                "accepted_ms": record.accepted_ms,
                                "triggered": record.triggered,
                            }),
                        )
                    })
                    .collect();
                let ledger: Vec<Value> = SimulatorRepository::ledger(uow, mode)
                    .into_iter()
                    .map(|f| {
                        json!({
                            "account_id": f.account_id,
                            "exchange_fill_id": f.exchange_fill_id,
                            "realized_pnl": fmt(f.realized_pnl),
                            "settlement": f.settlement.map(|s| json!({
                                "amount": fmt(s.amount),
                                "settles_at_ms": s.settles_at_ms,
                            })),
                        })
                    })
                    .collect();
                let mut ids = SimulatorRepository::exchange_order_ids(uow, mode);
                ids.sort();
                simulator.insert(
                    mode.as_str().to_owned(),
                    json!({"orders": orders, "ledger": ledger, "exchange_order_ids": ids}),
                );
            }
            let mut audit = serde_json::Map::new();
            let mut switches = serde_json::Map::new();
            let mut deployments = serde_json::Map::new();
            for tenant in &tenants {
                let chain = AuditRepository::chain(uow, tenant);
                audit.insert(
                    tenant.clone(),
                    json!({
                        "chain": chain.iter().map(|e| e.to_contract()).collect::<Vec<_>>(),
                        "valid": joseph_execution_core::domain::audit::verify_chain(&chain),
                    }),
                );
                let mut list: Vec<Value> = KillSwitchRepository::list(uow, tenant)
                    .iter()
                    .map(|s| s.to_contract())
                    .collect();
                list.sort_by_key(|s| {
                    (
                        s["scope"].as_str().unwrap_or_default().to_owned(),
                        s["target_id"].as_str().unwrap_or_default().to_owned(),
                    )
                });
                switches.insert(tenant.clone(), Value::Array(list));
                deployments.insert(
                    tenant.clone(),
                    Value::Array(
                        DeploymentRepository::list(uow, tenant)
                            .iter()
                            .map(|d| d.to_contract())
                            .collect(),
                    ),
                );
            }
            Ok(json!({
                "accounts": accounts.iter().map(|a| json!({
                    "account_id": a.account_id,
                    "tenant_id": a.tenant_id,
                    "venue": a.venue,
                    "label": a.label,
                    "status": a.status.as_str(),
                    "modes": a.modes.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
                    "currency": a.currency,
                    "created_at_ms": a.created_at_ms,
                    "starting_equity": opt(a.starting_equity),
                    "is_paper": a.is_paper,
                    "credential_id": a.credential_id,
                    "withdrawal_disabled": a.withdrawal_disabled,
                })).collect::<Vec<_>>(),
                "credentials": credentials,
                "intents": intents,
                "orders": orders,
                "fills": fills,
                "positions": positions,
                "reservations": reservations,
                "realized": realized,
                "audit": audit,
                "kill_switches": switches,
                "risk_limits": risk_limits,
                "deployments": deployments,
                "live_arming": live_arming,
                "simulator": simulator,
            }))
        })
        .expect("the snapshot reads")
}

/// Lists the paths where `left` and `right` differ (decimal strings that
/// differ only in trailing zeros are equal).
pub fn diff(left: &Value, right: &Value, path: &str, out: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for key in keys {
                diff(
                    a.get(key).unwrap_or(&Value::Null),
                    b.get(key).unwrap_or(&Value::Null),
                    &format!("{path}.{key}"),
                    out,
                );
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                diff(x, y, &format!("{path}[{index}]"), out);
            }
        }
        (Value::String(a), Value::String(b)) if same_decimal(a, b) => {}
        (Value::Number(a), Value::Number(b)) if a.to_string() == b.to_string() => {}
        _ if left == right => {}
        _ => out.push(format!("{path}: {left} != {right}")),
    }
}

/// Checks whether `a` and `b` are the same decimal number.
fn same_decimal(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (
        a.parse::<rust_decimal::Decimal>(),
        b.parse::<rust_decimal::Decimal>(),
    ) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Returns the repository root.
pub fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns a command running Python in the Execution project: the
/// interpreter in `JOSEPH_EXECUTION_PYTHON` (with this checkout's sources on
/// `PYTHONPATH`), the project's synced `.venv`, or `uv run`. `None` (or a
/// failure when `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) when none is available.
pub fn python() -> Option<Command> {
    let root = repository_root();
    let sources = root.join("joseph-execution-engine/src");
    if let Ok(interpreter) = std::env::var("JOSEPH_EXECUTION_PYTHON") {
        let mut command = Command::new(interpreter);
        command.env("PYTHONPATH", &sources);
        return Some(command);
    }
    let venv = root.join("joseph-execution-engine/.venv/bin/python");
    if venv.is_file() {
        return Some(Command::new(venv));
    }
    let uv = Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if uv && std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() == Ok("1") {
        let mut command = Command::new("uv");
        command.args(["run", "--project", "joseph-execution-engine", "python"]);
        return Some(command);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "JOSEPH_EXECUTION_PYTHON, a synced joseph-execution-engine/.venv or uv is required"
    );
    eprintln!("skipping live Python checks: no Execution Python environment");
    None
}

/// Runs the Python tool `script` with `args` via `python`, asserting
/// success; returns its standard output.
pub fn run_python(mut python: Command, script: &str, args: &[&str]) -> String {
    let output = python
        .current_dir(repository_root())
        .arg(script)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "python {script} {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Base URI the contract schema files are registered under.
const SCHEMA_BASE: &str = "https://schemas.joseph.local/v1/";

/// Validators of the contract definitions, built on first use.
pub struct Contracts {
    /// Registry of every schema file.
    registry: Registry<'static>,
    /// Built validators by `<file>#<definition>`.
    cache: Mutex<BTreeMap<String, Arc<Validator>>>,
}

impl Contracts {
    /// Loads every `*.schema.json` of the contracts package.
    pub fn load() -> Self {
        let dir = repository_root().join("joseph-terminal/packages/contracts/schemas");
        let mut resources = Vec::new();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".schema.json"))
            .collect();
        files.sort();
        for path in files {
            let contents: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            resources.push((format!("{SCHEMA_BASE}{name}"), contents));
        }
        let registry = Registry::new()
            .draft(Draft::Draft202012)
            .extend(resources)
            .and_then(|builder| builder.prepare())
            .unwrap();
        Self {
            registry,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// Validates `instance` against `<file>#/$defs/<definition>`; returns
    /// the error messages.
    pub fn errors(&self, file: &str, definition: &str, instance: &Value) -> Vec<String> {
        let key = format!("{file}#{definition}");
        let validator = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(cache.entry(key).or_insert_with(|| {
                let schema = json!({"$ref": format!("{SCHEMA_BASE}{file}#/$defs/{definition}")});
                Arc::new(
                    jsonschema::options()
                        .with_draft(Draft::Draft202012)
                        .with_registry(&self.registry)
                        .build(&schema)
                        .unwrap(),
                )
            }))
        };
        validator
            .iter_errors(instance)
            .map(|e| format!("{}: {e}", e.instance_path()))
            .collect()
    }

    /// Asserts that `instance` conforms to `definition` of `file`.
    pub fn assert(&self, file: &str, definition: &str, instance: &Value) {
        let errors = self.errors(file, definition, instance);
        assert!(
            errors.is_empty(),
            "{file}#{definition}: {errors:?}\n{instance:#}"
        );
    }
}
