// SPDX-License-Identifier: AGPL-3.0-only
//! Storage adapter tests: transactions, compare-and-set, the database's
//! unique constraints, the append-only audit table and concurrent units of
//! work, on SQLite files (and on PostgreSQL with `JOSEPH_TEST_POSTGRES_URL`
//! through `python_compat.rs`).

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use joseph_execution_core::domain::accounts::{Account, paper_account_id};
use joseph_execution_core::domain::audit::verify_chain;
use joseph_execution_core::domain::intents::{OrderIntent, OrderIntentRequest};
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::domain::orders::{Fill, NewOrder, Order};
use joseph_execution_core::domain::positions::Position;
use joseph_execution_core::domain::risk::RiskDecision;
use joseph_execution_core::enums::{
    AccountStatus, Decision, IntentSource, KillSwitchScope, OrderMode, OrderRole, OrderSide,
    OrderType, TimeInForce,
};
use joseph_execution_core::memory::{ManualClock, SequentialIds};
use joseph_execution_core::oms::audit_log::{AuditEntry, AuditLog, payload};
use joseph_execution_core::ports::{Reservation, Store, StoredIntent, outbox_kind, outbox_status};
use joseph_execution_engine::storage::SqlStore;
use rust_decimal::Decimal;
use serde_json::json;
use support::{START_MS, TempDir, sqlite_url};

/// Opens a migrated store on a new SQLite file in `dir`.
fn store(dir: &TempDir) -> SqlStore {
    let clock = Arc::new(ManualClock::new(START_MS));
    let store = SqlStore::connect(&sqlite_url(&dir.file("exec.db")), clock).unwrap();
    store.migrate().unwrap();
    store
}

/// Returns a paper account of `tenant`.
fn account(tenant: &str) -> Account {
    Account {
        account_id: paper_account_id(tenant, "USD"),
        tenant_id: tenant.into(),
        venue: "mock".into(),
        label: "Paper trading".into(),
        status: AccountStatus::Connected,
        modes: vec![OrderMode::Paper, OrderMode::Shadow],
        currency: "USD".into(),
        created_at_ms: START_MS,
        starting_equity: Some(Decimal::from(100_000)),
        is_paper: true,
        credential_id: None,
        withdrawal_disabled: false,
    }
}

/// Returns a stored PAPER intent `id` of tenant `t` under `key`.
fn stored_intent(id: &str, key: &str) -> StoredIntent {
    let mut request = OrderIntentRequest::draft(
        "acct-paper-t",
        "mock:perp:BTCUSD",
        OrderSide::Buy,
        OrderType::Market,
        "0.01".parse().unwrap(),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    request.time_in_force = TimeInForce::Ioc;
    let body_hash = request.body_hash();
    StoredIntent {
        intent: OrderIntent::new(id, "t", "u", key, START_MS, request, None).unwrap(),
        decision: RiskDecision {
            decision: Decision::Allow,
            checks: Vec::new(),
            policy_version: "p".into(),
            evaluated_at_ms: START_MS,
            reservation_id: None,
        },
        body_hash,
    }
}

/// Returns a new order `id` with client id `client`.
fn order(id: &str, client: &str) -> Order {
    Order::draft(
        NewOrder {
            order_id: id.into(),
            intent_id: "i1".into(),
            tenant_id: "t".into(),
            account_id: "acct-paper-t".into(),
            instrument_id: "mock:perp:BTCUSD".into(),
            client_order_id: client.into(),
            mode: OrderMode::Paper,
            role: OrderRole::Primary,
            side: OrderSide::Buy,
            order_type: OrderType::Market,
            time_in_force: TimeInForce::Ioc,
            quantity_base: "0.01".parse().unwrap(),
            reduce_only: false,
            limit_price: None,
            trigger_price: None,
            trigger_basis: None,
            parent_order_id: None,
            strategy_version_id: None,
            signal_id: None,
        },
        START_MS,
    )
}

/// Returns a fill `id` with venue id `exchange`.
fn fill(id: &str, exchange: &str) -> Fill {
    Fill {
        fill_id: id.into(),
        order_id: "o1".into(),
        account_id: "acct-paper-t".into(),
        instrument_id: "mock:perp:BTCUSD".into(),
        exchange_fill_id: exchange.into(),
        side: OrderSide::Buy,
        price: Decimal::from(95_000),
        quantity_base: "0.01".parse().unwrap(),
        fee: "0.475".parse().unwrap(),
        fee_asset: "USD".into(),
        liquidity: "taker".into(),
        ts_ms: START_MS,
        mode: OrderMode::Paper,
        realized_pnl: "-0.475".parse().unwrap(),
    }
}

/// Checks the unique constraints that protect against duplicates.
#[test]
fn unique_constraints_are_enforced_by_the_database() {
    let dir = TempDir::new("unique");
    let store = store(&dir);
    store
        .transact(|uow| {
            uow.accounts().add(account("t"))?;
            uow.intents().add(stored_intent("i1", "k1"))?;
            uow.orders().add(order("o1", "c1"))?;
            assert!(uow.fills().add(fill("f1", "x1"), "t"));
            assert!(
                uow.outbox()
                    .add("o1", "submit", outbox_kind::SUBMIT, START_MS)
            );
            Ok(())
        })
        .unwrap();
    let account_dup = store.transact(|uow| uow.accounts().add(account("t")));
    assert_eq!(account_dup.unwrap_err().code.as_str(), "CONFLICT");
    let intent_dup = store.transact(|uow| uow.intents().add(stored_intent("i2", "k1")));
    assert_eq!(
        intent_dup.unwrap_err().code.as_str(),
        "IDEMPOTENCY_CONFLICT"
    );
    let order_dup = store.transact(|uow| uow.orders().add(order("o2", "c1")));
    assert_eq!(order_dup.unwrap_err().code.as_str(), "DUPLICATE_INTENT");
    store
        .transact(|uow| {
            assert!(
                !uow.fills().add(fill("f2", "x1"), "t"),
                "venue fill ids are unique"
            );
            assert!(
                !uow.outbox()
                    .add("o1", "submit", outbox_kind::RECONCILE, START_MS)
            );
            // A unique violation leaves the transaction usable.
            assert!(uow.fills().add(fill("f3", "x3"), "t"));
            Ok(())
        })
        .unwrap();
    let counts: BTreeMap<String, i64> = store.table_counts().unwrap().into_iter().collect();
    assert_eq!(counts["fills"], 2);
    assert_eq!(counts["outbox"], 1);
    assert_eq!(counts["order_intents"], 1);
}

/// Checks compare-and-set on the order version.
#[test]
fn order_saves_are_compare_and_set() {
    let dir = TempDir::new("cas");
    let store = store(&dir);
    let original = order("o1", "c1");
    store
        .transact(|uow| uow.orders().add(original.clone()))
        .unwrap();
    let mut first = original.clone();
    first.touch(START_MS + 1);
    store
        .transact(|uow| uow.orders().save(&first, original.version))
        .unwrap();
    let mut stale = original.clone();
    stale.version += 1;
    let conflict = store.transact(|uow| uow.orders().save(&stale, original.version));
    assert_eq!(conflict.unwrap_err().code.as_str(), "CONFLICT");
    let loaded = store.read(|uow| uow.orders().get("o1")).unwrap().unwrap();
    assert_eq!(loaded, first);
}

/// Checks that an `Err` rolls back every write of the unit of work.
#[test]
fn failed_units_of_work_roll_back() {
    let dir = TempDir::new("rollback");
    let store = store(&dir);
    let result: Result<(), _> = store.transact(|uow| {
        uow.accounts().add(account("t"))?;
        uow.orders().add(order("o1", "c1"))?;
        uow.reservations().add(Reservation {
            reservation_id: "r1".into(),
            tenant_id: "t".into(),
            account_id: "acct-paper-t".into(),
            intent_id: "i1".into(),
            order_id: "o1".into(),
            amount: Decimal::from(10),
            created_at_ms: START_MS,
            mode: OrderMode::Paper,
        })?;
        Err(joseph_execution_core::ExecutionError::new(
            joseph_execution_core::ErrorCode::RiskLimit,
            "abort",
        ))
    });
    assert!(result.is_err());
    let (account, order, reserved) = store
        .read(|uow| {
            (
                uow.accounts().get("acct-paper-t"),
                uow.orders().get("o1"),
                uow.reservations().active_total("acct-paper-t", None),
            )
        })
        .unwrap();
    assert!(account.is_none() && order.is_none());
    assert_eq!(reserved, Decimal::ZERO);
    let negative = store.transact(|uow| {
        uow.reservations().add(Reservation {
            reservation_id: "r2".into(),
            tenant_id: "t".into(),
            account_id: "a".into(),
            intent_id: "i".into(),
            order_id: "o".into(),
            amount: Decimal::from(-1),
            created_at_ms: START_MS,
            mode: OrderMode::Paper,
        })
    });
    assert_eq!(negative.unwrap_err().code.as_str(), "VALIDATION_FAILED");
}

/// Checks round trips of every row type that the OMS flows do not cover.
#[test]
fn rows_round_trip() {
    let dir = TempDir::new("rows");
    let store = store(&dir);
    let switch = KillSwitch {
        tenant_id: "t".into(),
        scope: KillSwitchScope::Account,
        target_id: Some("acct-paper-t".into()),
        engaged: true,
        cancel_open_orders: true,
        flatten_positions: false,
        reason: "drill".into(),
        actor: "user:u".into(),
        changed_at_ms: START_MS,
    };
    let mut position = Position::flat("t", "acct-paper-t", "mock:perp:BTCUSD", OrderMode::Paper);
    position.signed_qty = "-0.25".parse().unwrap();
    position.entry_price = Some("95000.5".parse().unwrap());
    position.unknown = true;
    store
        .transact(|uow| {
            uow.accounts().add(account("t"))?;
            uow.credentials().add(
                "cred-1",
                "acct-paper-t",
                BTreeMap::from([("v".to_owned(), "1".to_owned())]),
            );
            uow.kill_switches().upsert(switch.clone());
            uow.kill_switches().upsert(KillSwitch {
                engaged: false,
                ..switch.clone()
            });
            uow.risk_limits().put(
                "t",
                "acct-paper-t",
                BTreeMap::from([("max_open_positions".to_owned(), "3".to_owned())]),
            );
            uow.positions().save(position.clone());
            uow.positions().save(position.clone());
            Ok(())
        })
        .unwrap();
    store
        .read(|uow| {
            assert_eq!(uow.kill_switches().list("t").len(), 1);
            assert!(!uow.kill_switches().list("t")[0].engaged);
            assert_eq!(
                uow.credentials().get("cred-1").unwrap()["v"],
                "1".to_owned()
            );
            assert_eq!(
                uow.risk_limits().get("t", "acct-paper-t").unwrap()["max_open_positions"],
                "3"
            );
            assert_eq!(
                uow.positions().get_by_id(&position.position_id).unwrap(),
                position
            );
            assert_eq!(uow.positions().list(Some("t"), None, false).len(), 1);
            assert_eq!(uow.credentials().delete_for_account("acct-paper-t"), 1);
        })
        .unwrap();
}

/// Checks that SQLite refuses to change or delete audit rows.
#[test]
fn audit_rows_are_append_only() {
    let dir = TempDir::new("audit");
    let store = store(&dir);
    let clock = Arc::new(ManualClock::new(START_MS));
    let log = AuditLog::new(clock, Arc::new(SequentialIds::new("ev")));
    store
        .transact(|uow| {
            for n in 0..3 {
                log.record(
                    uow,
                    AuditEntry {
                        tenant_id: "t",
                        actor: "user:u",
                        action: "test.event",
                        entity_type: "test",
                        entity_id: "e",
                        account_id: None,
                    },
                    payload([("n", json!(n)), ("text", json!("é"))]),
                );
            }
            Ok(())
        })
        .unwrap();
    let chain = store.read(|uow| uow.audit().chain("t")).unwrap();
    assert_eq!(chain.len(), 3);
    assert!(verify_chain(&chain));
    let url = sqlite_url(&dir.file("exec.db"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        use sqlx::Connection;
        let mut conn = sqlx::SqliteConnection::connect(&url).await.unwrap();
        let update = sqlx::query("UPDATE audit_events SET actor = 'x'")
            .execute(&mut conn)
            .await;
        assert!(update.unwrap_err().to_string().contains("append-only"));
        let delete = sqlx::query("DELETE FROM audit_events")
            .execute(&mut conn)
            .await;
        assert!(delete.is_err());
    });
}

/// Checks that concurrent read-modify-write units of work never lose an
/// update (the process-wide lock serializes them, as in Python).
#[test]
fn concurrent_units_of_work_are_serialized() {
    let dir = TempDir::new("concurrent");
    let store = Arc::new(store(&dir));
    store
        .transact(|uow| uow.orders().add(order("o1", "c1")))
        .unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for _ in 0..10 {
                    store
                        .transact(|uow| {
                            let mut current = uow.orders().get("o1").unwrap();
                            let expected = current.version;
                            current.version += 1;
                            current.submit_attempts += 1;
                            uow.orders().save(&current, expected)
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let loaded = store.read(|uow| uow.orders().get("o1")).unwrap().unwrap();
    assert_eq!(loaded.submit_attempts, 80);
    assert_eq!(loaded.version, order("o1", "c1").version + 80);
    let outbox = store.read(|uow| uow.outbox().due(START_MS, 10)).unwrap();
    assert!(outbox.iter().all(|i| i.status == outbox_status::PENDING));
}
