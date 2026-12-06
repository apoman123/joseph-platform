// SPDX-License-Identifier: MIT
//! The SQL unit of work: every repository port of `joseph-execution-core`
//! over one transaction, with the statements and row mappings of Python
//! `adapters/persistence/sql.py`.
//!
//! Boolean columns are always selected as `CASE WHEN col THEN 1 ELSE 0
//! END`, because the SQLx `Any` driver cannot decode SQLite `BOOLEAN`
//! columns; written booleans are SQLite 0/1 and PostgreSQL `boolean`, as
//! SQLAlchemy writes them.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use joseph_execution_core::decimals::{fmt, fmt_optional};
use joseph_execution_core::domain::accounts::{Account, LiveArming};
use joseph_execution_core::domain::audit::{AuditEvent, GENESIS_HASH};
use joseph_execution_core::domain::deployments::{
    Deployment, DeploymentLimits, LiveConsent, SizingModel,
};
use joseph_execution_core::domain::intents::{OrderIntent, OrderIntentRequest};
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::domain::orders::{Fill, Order};
use joseph_execution_core::domain::positions::{Position, position_id};
use joseph_execution_core::domain::risk::RiskDecision;
use joseph_execution_core::domain::simulation::{LedgerFill, OrderRecord, Settlement};
use joseph_execution_core::enums::OrderMode;
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    AccountRepository, AuditRepository, CredentialRepository, DeploymentRepository, FillRepository,
    IntentRepository, KillSwitchRepository, LiveArmingRepository, OrderQuery, OrderRepository,
    OutboxItem, OutboxRepository, PortResult, PositionRepository, Reservation,
    ReservationRepository, RiskLimitRepository, SimulatorRepository, StoredIntent, UnitOfWork,
};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{Any, Transaction};

use super::pyjson::dumps;
use super::schema::TABLES;
use super::{
    Cell, SqlStore, Stmt, StorageError, run_blocking, tx_execute, tx_execute_unique, tx_fetch,
};

/// Column list of `accounts` reads.
const ACCOUNT_COLUMNS: &str = "account_id, tenant_id, venue, label, status, modes, currency, \
    created_at_ms, starting_equity, CASE WHEN is_paper THEN 1 ELSE 0 END, credential_id, \
    CASE WHEN withdrawal_disabled THEN 1 ELSE 0 END";

/// Column list of `order_intents` reads.
const INTENT_COLUMNS: &str = "intent_id, tenant_id, user_id, idempotency_key, client_order_id, \
    created_at_ms, request, decision, deployment_id, body_hash";

/// Column list of `orders` reads and writes (writes bind booleans).
const ORDER_COLUMNS: &str = "order_id, intent_id, tenant_id, account_id, instrument_id, \
    client_order_id, exchange_order_id, parent_order_id, mode, role, side, order_type, \
    time_in_force, quantity_base, filled_base, avg_fill_price, limit_price, trigger_price, \
    trigger_basis, reduce_only, state, state_reason, strategy_version_id, signal_id, \
    created_at_ms, updated_at_ms, version, submit_attempts, manual_intervention, fill_ids";

/// Column list of `orders` reads with booleans as integers.
const ORDER_SELECT: &str = "order_id, intent_id, tenant_id, account_id, instrument_id, \
    client_order_id, exchange_order_id, parent_order_id, mode, role, side, order_type, \
    time_in_force, quantity_base, filled_base, avg_fill_price, limit_price, trigger_price, \
    trigger_basis, CASE WHEN reduce_only THEN 1 ELSE 0 END, state, state_reason, \
    strategy_version_id, signal_id, created_at_ms, updated_at_ms, version, submit_attempts, \
    CASE WHEN manual_intervention THEN 1 ELSE 0 END, fill_ids";

/// Column list of `fills` reads.
const FILL_COLUMNS: &str = "fill_id, order_id, account_id, instrument_id, exchange_fill_id, \
    side, price, quantity_base, fee, fee_asset, liquidity, ts_ms, mode, realized_pnl";

/// Column list of `positions` reads.
const POSITION_COLUMNS: &str = "position_id, tenant_id, account_id, instrument_id, mode, \
    signed_qty, entry_price, realized_pnl, fees_paid, leverage, updated_at_ms, \
    CASE WHEN unknown THEN 1 ELSE 0 END";

/// Column list of `outbox` reads.
const OUTBOX_COLUMNS: &str =
    "outbox_id, aggregate_id, event_key, kind, status, attempts, next_attempt_ms, last_error";

/// Column list of `audit_events` reads.
const AUDIT_COLUMNS: &str = "event_id, tenant_id, actor, action, entity_type, entity_id, \
    trace_id, ts_ms, payload, prev_hash, hash, account_id";

/// Column list of `kill_switches` reads.
const SWITCH_COLUMNS: &str = "tenant_id, scope, target_id, \
    CASE WHEN engaged THEN 1 ELSE 0 END, CASE WHEN cancel_open_orders THEN 1 ELSE 0 END, \
    CASE WHEN flatten_positions THEN 1 ELSE 0 END, reason, actor, changed_at_ms";

/// Column list of `deployments` reads.
const DEPLOYMENT_COLUMNS: &str = "deployment_id, tenant_id, strategy_version_id, account_id, \
    mode, state, limits, sizing, live_consent, created_at_ms, updated_at_ms";

/// Column list of `account_live_arming` reads and writes.
const ARMING_COLUMNS: &str = "tenant_id, account_id, granted_at_ms, expires_at_ms, granted_by, \
    acknowledgement, scope_hash, revoked_at_ms, revoked_by";

/// Reads the cells of one row in select-list order.
struct RowReader {
    /// Remaining cells.
    cells: std::vec::IntoIter<Cell>,
    /// Table name for error messages.
    table: &'static str,
}

impl RowReader {
    /// Starts reading `cells` of a `table` row.
    fn new(cells: Vec<Cell>, table: &'static str) -> Self {
        Self {
            cells: cells.into_iter(),
            table,
        }
    }

    /// Returns the corrupt-row error of `column`.
    fn corrupt(&self, column: &str, what: &str) -> StorageError {
        StorageError::Corrupt(format!("{}.{column} {what}", self.table))
    }

    /// Returns the next cell.
    fn next(&mut self, column: &str) -> Result<Cell, StorageError> {
        self.cells
            .next()
            .ok_or_else(|| self.corrupt(column, "is missing"))
    }

    /// Reads a non-null text `column`.
    fn text(&mut self, column: &str) -> Result<String, StorageError> {
        match self.next(column)? {
            Cell::Text(text) => Ok(text),
            _ => Err(self.corrupt(column, "is not text")),
        }
    }

    /// Reads a nullable text `column`.
    fn opt_text(&mut self, column: &str) -> Result<Option<String>, StorageError> {
        match self.next(column)? {
            Cell::Text(text) => Ok(Some(text)),
            Cell::Null => Ok(None),
            Cell::Int(_) => Err(self.corrupt(column, "is not text")),
        }
    }

    /// Reads a non-null integer `column`.
    fn int(&mut self, column: &str) -> Result<i64, StorageError> {
        match self.next(column)? {
            Cell::Int(value) => Ok(value),
            Cell::Text(text) => text
                .parse()
                .map_err(|_| self.corrupt(column, "is not an integer")),
            Cell::Null => Err(self.corrupt(column, "is NULL")),
        }
    }

    /// Reads a nullable integer `column`.
    fn opt_int(&mut self, column: &str) -> Result<Option<i64>, StorageError> {
        match self.next(column)? {
            Cell::Null => Ok(None),
            Cell::Int(value) => Ok(Some(value)),
            Cell::Text(text) => text
                .parse()
                .map(Some)
                .map_err(|_| self.corrupt(column, "is not an integer")),
        }
    }

    /// Reads a non-negative integer `column` as `u64`.
    fn count(&mut self, column: &str) -> Result<u64, StorageError> {
        let value = self.int(column)?;
        u64::try_from(value).map_err(|_| self.corrupt(column, "is negative"))
    }

    /// Reads a non-negative integer `column` as `u32`.
    fn small(&mut self, column: &str) -> Result<u32, StorageError> {
        let value = self.int(column)?;
        u32::try_from(value).map_err(|_| self.corrupt(column, "is out of range"))
    }

    /// Reads a boolean `column` selected as 0/1.
    fn flag(&mut self, column: &str) -> Result<bool, StorageError> {
        Ok(self.int(column)? != 0)
    }

    /// Reads a decimal text `column`.
    fn decimal(&mut self, column: &str) -> Result<Decimal, StorageError> {
        let text = self.text(column)?;
        joseph_execution_core::decimals::parse(&text)
            .map_err(|_| self.corrupt(column, "is not a decimal"))
    }

    /// Reads a nullable decimal text `column`.
    fn opt_decimal(&mut self, column: &str) -> Result<Option<Decimal>, StorageError> {
        match self.opt_text(column)? {
            None => Ok(None),
            Some(text) => joseph_execution_core::decimals::parse(&text)
                .map(Some)
                .map_err(|_| self.corrupt(column, "is not a decimal")),
        }
    }

    /// Reads a contract enum `column`.
    fn parse<T: FromStr>(&mut self, column: &str) -> Result<T, StorageError> {
        let text = self.text(column)?;
        text.parse()
            .map_err(|_| self.corrupt(column, &format!("has unknown value {text:?}")))
    }

    /// Reads a JSON text `column`.
    fn json(&mut self, column: &str) -> Result<Value, StorageError> {
        let text = self.text(column)?;
        serde_json::from_str(&text).map_err(|_| self.corrupt(column, "is not JSON"))
    }
}

/// Maps a domain decoding error of `table.column` to a corrupt-row error.
fn domain_corrupt(table: &str, column: &str, err: &ExecutionError) -> StorageError {
    StorageError::Corrupt(format!("{table}.{column}: {}", err.message))
}

/// Maps an `accounts` row.
fn account_from_row(cells: Vec<Cell>) -> Result<Account, StorageError> {
    let mut r = RowReader::new(cells, "accounts");
    let account_id = r.text("account_id")?;
    let tenant_id = r.text("tenant_id")?;
    let venue = r.text("venue")?;
    let label = r.text("label")?;
    let status = r.parse("status")?;
    let modes = match r.json("modes")? {
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .and_then(|s| OrderMode::from_str(s).ok())
                    .ok_or_else(|| {
                        StorageError::Corrupt("accounts.modes has an unknown mode".into())
                    })
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(StorageError::Corrupt("accounts.modes is not a list".into())),
    };
    Ok(Account {
        account_id,
        tenant_id,
        venue,
        label,
        status,
        modes,
        currency: r.text("currency")?,
        created_at_ms: r.int("created_at_ms")?,
        starting_equity: r.opt_decimal("starting_equity")?,
        is_paper: r.flag("is_paper")?,
        credential_id: r.opt_text("credential_id")?,
        withdrawal_disabled: r.flag("withdrawal_disabled")?,
    })
}

/// Returns the JSON text of the modes of `account`.
fn modes_json(account: &Account) -> String {
    dumps(&Value::Array(
        account
            .modes
            .iter()
            .map(|m| Value::String(m.as_str().to_owned()))
            .collect(),
    ))
}

/// Binds the column values of `account` in `ACCOUNT` insert order to `stmt`.
fn bind_account(stmt: Stmt, account: &Account) -> Stmt {
    stmt.text(&account.account_id)
        .text(&account.tenant_id)
        .text(&account.venue)
        .text(&account.label)
        .text(account.status.as_str())
        .text(modes_json(account))
        .text(&account.currency)
        .int(account.created_at_ms)
        .opt_text(fmt_optional(account.starting_equity))
        .flag(account.is_paper)
        .opt_text(account.credential_id.clone())
        .flag(account.withdrawal_disabled)
}

/// Maps an `order_intents` row.
fn intent_from_row(cells: Vec<Cell>) -> Result<StoredIntent, StorageError> {
    let mut r = RowReader::new(cells, "order_intents");
    let intent_id = r.text("intent_id")?;
    let tenant_id = r.text("tenant_id")?;
    let user_id = r.text("user_id")?;
    let key = r.text("idempotency_key")?;
    let client_order_id = r.text("client_order_id")?;
    let created_at_ms = r.int("created_at_ms")?;
    let request = OrderIntentRequest::from_contract(&r.json("request")?)
        .map_err(|e| domain_corrupt("order_intents", "request", &e))?;
    let decision = RiskDecision::from_contract(&r.json("decision")?)
        .map_err(|e| domain_corrupt("order_intents", "decision", &e))?;
    let deployment_id = r.opt_text("deployment_id")?;
    let body_hash = r.text("body_hash")?;
    let intent = OrderIntent::new(
        &intent_id,
        &tenant_id,
        &user_id,
        &key,
        created_at_ms,
        request,
        deployment_id,
    )
    .map_err(|e| domain_corrupt("order_intents", "request", &e))?;
    if intent.client_order_id() != client_order_id {
        return Err(StorageError::Corrupt(
            "order_intents.client_order_id does not derive from intent_id".into(),
        ));
    }
    Ok(StoredIntent {
        intent,
        decision,
        body_hash,
    })
}

/// Maps an `orders` row.
fn order_from_row(cells: Vec<Cell>) -> Result<Order, StorageError> {
    let mut r = RowReader::new(cells, "orders");
    let order_id = r.text("order_id")?;
    let intent_id = r.text("intent_id")?;
    let tenant_id = r.text("tenant_id")?;
    let account_id = r.text("account_id")?;
    let instrument_id = r.text("instrument_id")?;
    let client_order_id = r.text("client_order_id")?;
    let exchange_order_id = r.opt_text("exchange_order_id")?;
    let parent_order_id = r.opt_text("parent_order_id")?;
    let mode = r.parse("mode")?;
    let role = r.parse("role")?;
    let side = r.parse("side")?;
    let order_type = r.parse("order_type")?;
    let time_in_force = r.parse("time_in_force")?;
    let quantity_base = r.decimal("quantity_base")?;
    let filled_base = r.decimal("filled_base")?;
    let avg_fill_price = r.opt_decimal("avg_fill_price")?;
    let limit_price = r.opt_decimal("limit_price")?;
    let trigger_price = r.opt_decimal("trigger_price")?;
    let trigger_basis = r
        .opt_text("trigger_basis")?
        .map(|basis| {
            basis
                .parse()
                .map_err(|_| StorageError::Corrupt("orders.trigger_basis is unknown".into()))
        })
        .transpose()?;
    let reduce_only = r.flag("reduce_only")?;
    let state = r.parse("state")?;
    let state_reason = r.opt_text("state_reason")?;
    let strategy_version_id = r.opt_text("strategy_version_id")?;
    let signal_id = r.opt_text("signal_id")?;
    let created_at_ms = r.int("created_at_ms")?;
    let updated_at_ms = r.int("updated_at_ms")?;
    let version = r.count("version")?;
    let submit_attempts = r.small("submit_attempts")?;
    let manual_intervention = r.flag("manual_intervention")?;
    let fill_ids = match r.json("fill_ids")? {
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::String(id) => Ok(id),
                _ => Err(StorageError::Corrupt(
                    "orders.fill_ids holds a non-string".into(),
                )),
            })
            .collect::<Result<BTreeSet<_>, _>>()?,
        _ => {
            return Err(StorageError::Corrupt(
                "orders.fill_ids is not a list".into(),
            ));
        }
    };
    Ok(Order {
        order_id,
        intent_id,
        tenant_id,
        account_id,
        instrument_id,
        client_order_id,
        mode,
        role,
        side,
        order_type,
        time_in_force,
        quantity_base,
        reduce_only,
        state,
        created_at_ms,
        updated_at_ms,
        version,
        filled_base,
        avg_fill_price,
        limit_price,
        trigger_price,
        trigger_basis,
        exchange_order_id,
        parent_order_id,
        state_reason,
        strategy_version_id,
        signal_id,
        submit_attempts,
        manual_intervention,
        fill_ids,
    })
}

/// Binds the column values of `order` in [`ORDER_COLUMNS`] order to `stmt`.
fn bind_order(stmt: Stmt, order: &Order) -> PortResult<Stmt> {
    let version = i64::try_from(order.version)
        .map_err(|_| StorageError::Invalid("order version exceeds the 64-bit range".into()))?;
    let fill_ids = dumps(&Value::Array(
        order
            .fill_ids
            .iter()
            .map(|id| Value::String(id.clone()))
            .collect(),
    ));
    Ok(stmt
        .text(&order.order_id)
        .text(&order.intent_id)
        .text(&order.tenant_id)
        .text(&order.account_id)
        .text(&order.instrument_id)
        .text(&order.client_order_id)
        .opt_text(order.exchange_order_id.clone())
        .opt_text(order.parent_order_id.clone())
        .text(order.mode.as_str())
        .text(order.role.as_str())
        .text(order.side.as_str())
        .text(order.order_type.as_str())
        .text(order.time_in_force.as_str())
        .text(fmt(order.quantity_base))
        .text(fmt(order.filled_base))
        .opt_text(fmt_optional(order.avg_fill_price))
        .opt_text(fmt_optional(order.limit_price))
        .opt_text(fmt_optional(order.trigger_price))
        .opt_text(order.trigger_basis.map(|b| b.as_str()))
        .flag(order.reduce_only)
        .text(order.state.as_str())
        .opt_text(order.state_reason.clone())
        .opt_text(order.strategy_version_id.clone())
        .opt_text(order.signal_id.clone())
        .int(order.created_at_ms)
        .int(order.updated_at_ms)
        .int(version)
        .int(i64::from(order.submit_attempts))
        .flag(order.manual_intervention)
        .text(fill_ids))
}

/// Maps a `fills` row.
fn fill_from_row(cells: Vec<Cell>) -> Result<Fill, StorageError> {
    let mut r = RowReader::new(cells, "fills");
    Ok(Fill {
        fill_id: r.text("fill_id")?,
        order_id: r.text("order_id")?,
        account_id: r.text("account_id")?,
        instrument_id: r.text("instrument_id")?,
        exchange_fill_id: r.text("exchange_fill_id")?,
        side: r.parse("side")?,
        price: r.decimal("price")?,
        quantity_base: r.decimal("quantity_base")?,
        fee: r.decimal("fee")?,
        fee_asset: r.text("fee_asset")?,
        liquidity: r.text("liquidity")?,
        ts_ms: r.int("ts_ms")?,
        mode: r.parse("mode")?,
        realized_pnl: r.decimal("realized_pnl")?,
    })
}

/// Maps a `positions` row.
fn position_from_row(cells: Vec<Cell>) -> Result<Position, StorageError> {
    let mut r = RowReader::new(cells, "positions");
    Ok(Position {
        position_id: r.text("position_id")?,
        tenant_id: r.text("tenant_id")?,
        account_id: r.text("account_id")?,
        instrument_id: r.text("instrument_id")?,
        mode: r.parse("mode")?,
        signed_qty: r.decimal("signed_qty")?,
        entry_price: r.opt_decimal("entry_price")?,
        realized_pnl: r.decimal("realized_pnl")?,
        fees_paid: r.decimal("fees_paid")?,
        leverage: r.decimal("leverage")?,
        updated_at_ms: r.int("updated_at_ms")?,
        unknown: r.flag("unknown")?,
    })
}

/// Maps an `outbox` row.
fn outbox_from_row(cells: Vec<Cell>) -> Result<OutboxItem, StorageError> {
    let mut r = RowReader::new(cells, "outbox");
    Ok(OutboxItem {
        outbox_id: r.count("outbox_id")?,
        aggregate_id: r.text("aggregate_id")?,
        event_key: r.text("event_key")?,
        kind: r.text("kind")?,
        status: r.text("status")?,
        attempts: r.small("attempts")?,
        next_attempt_ms: r.int("next_attempt_ms")?,
        last_error: r.opt_text("last_error")?,
    })
}

/// Maps an `audit_events` row.
fn audit_from_row(cells: Vec<Cell>) -> Result<AuditEvent, StorageError> {
    let mut r = RowReader::new(cells, "audit_events");
    Ok(AuditEvent {
        event_id: r.text("event_id")?,
        tenant_id: r.text("tenant_id")?,
        actor: r.text("actor")?,
        action: r.text("action")?,
        entity_type: r.text("entity_type")?,
        entity_id: r.text("entity_id")?,
        trace_id: r.text("trace_id")?,
        ts_ms: r.int("ts_ms")?,
        payload: r.json("payload")?,
        prev_hash: r.text("prev_hash")?,
        hash: r.text("hash")?,
        account_id: r.opt_text("account_id")?,
    })
}

/// Maps a `kill_switches` row.
fn switch_from_row(cells: Vec<Cell>) -> Result<KillSwitch, StorageError> {
    let mut r = RowReader::new(cells, "kill_switches");
    Ok(KillSwitch {
        tenant_id: r.text("tenant_id")?,
        scope: r.parse("scope")?,
        target_id: r.opt_text("target_id")?,
        engaged: r.flag("engaged")?,
        cancel_open_orders: r.flag("cancel_open_orders")?,
        flatten_positions: r.flag("flatten_positions")?,
        reason: r.text("reason")?,
        actor: r.text("actor")?,
        changed_at_ms: r.int("changed_at_ms")?,
    })
}

/// Maps a `deployments` row.
fn deployment_from_row(cells: Vec<Cell>) -> Result<Deployment, StorageError> {
    let mut r = RowReader::new(cells, "deployments");
    let deployment_id = r.text("deployment_id")?;
    let tenant_id = r.text("tenant_id")?;
    let strategy_version_id = r.text("strategy_version_id")?;
    let account_id = r.text("account_id")?;
    let mode = r.parse("mode")?;
    let state = r.parse("state")?;
    let limits = DeploymentLimits::from_contract(&r.json("limits")?)
        .map_err(|e| domain_corrupt("deployments", "limits", &e))?;
    let sizing = SizingModel::from_contract(&r.json("sizing")?)
        .map_err(|e| domain_corrupt("deployments", "sizing", &e))?;
    // Python treats an empty string like NULL (`if consent_raw:`).
    let live_consent = match r.opt_text("live_consent")? {
        Some(raw) if !raw.is_empty() => Some(consent_from_json(&raw)?),
        _ => None,
    };
    Ok(Deployment {
        deployment_id,
        tenant_id,
        strategy_version_id,
        account_id,
        mode,
        state,
        limits,
        sizing,
        created_at_ms: r.int("created_at_ms")?,
        updated_at_ms: r.int("updated_at_ms")?,
        live_consent,
    })
}

/// Parses the stored `live_consent` JSON `raw` (integers may be strings, as
/// Python's `int(...)` accepts).
fn consent_from_json(raw: &str) -> Result<LiveConsent, StorageError> {
    let corrupt = || StorageError::Corrupt("deployments.live_consent is invalid".into());
    let body: Value = serde_json::from_str(raw).map_err(|_| corrupt())?;
    let int = |key: &str| -> Result<i64, StorageError> {
        match body.get(key) {
            Some(Value::Number(n)) => n.as_i64().ok_or_else(corrupt),
            Some(Value::String(s)) => s.trim().parse().map_err(|_| corrupt()),
            _ => Err(corrupt()),
        }
    };
    let text = |key: &str| -> Result<String, StorageError> {
        match body.get(key) {
            Some(Value::String(s)) => Ok(s.clone()),
            Some(Value::Null) | None => Err(corrupt()),
            Some(other) => Ok(other.to_string()),
        }
    };
    Ok(LiveConsent {
        consented_at_ms: int("consented_at_ms")?,
        expires_at_ms: int("expires_at_ms")?,
        scope_hash: text("scope_hash")?,
        actor: text("actor")?,
    })
}

/// Binds the column values of `deployment` in [`DEPLOYMENT_COLUMNS`] order.
fn bind_deployment(stmt: Stmt, deployment: &Deployment) -> Stmt {
    stmt.text(&deployment.deployment_id)
        .text(&deployment.tenant_id)
        .text(&deployment.strategy_version_id)
        .text(&deployment.account_id)
        .text(deployment.mode.as_str())
        .text(deployment.state.as_str())
        .text(dumps(&deployment.limits.to_contract()))
        .text(dumps(&deployment.sizing.to_contract()))
        .opt_text(
            deployment
                .live_consent
                .as_ref()
                .map(|c| dumps(&c.to_contract())),
        )
        .int(deployment.created_at_ms)
        .int(deployment.updated_at_ms)
}

/// Maps an `account_live_arming` row.
fn arming_from_row(cells: Vec<Cell>) -> Result<LiveArming, StorageError> {
    let mut r = RowReader::new(cells, "account_live_arming");
    Ok(LiveArming {
        tenant_id: r.text("tenant_id")?,
        account_id: r.text("account_id")?,
        granted_at_ms: r.int("granted_at_ms")?,
        expires_at_ms: r.int("expires_at_ms")?,
        granted_by: r.text("granted_by")?,
        acknowledgement: r.text("acknowledgement")?,
        scope_hash: r.text("scope_hash")?,
        revoked_at_ms: r.opt_int("revoked_at_ms")?,
        revoked_by: r.opt_text("revoked_by")?,
    })
}

/// Returns `$1, $2, ..., $n`.
fn placeholders(n: usize) -> String {
    (1..=n)
        .map(|i| format!("${i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns `limit` as a SQL `LIMIT` value.
fn limit_value(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// One transaction over every Execution table.
///
/// The read methods of the ports take `&self`, so the transaction and the
/// failure live in cells; a unit of work never leaves its thread.
pub struct SqlUnitOfWork<'s> {
    /// Owning store.
    store: &'s SqlStore,
    /// The open transaction (taken while a statement runs).
    tx: RefCell<Option<Transaction<'static, Any>>>,
    /// First storage failure; later statements are skipped.
    failure: RefCell<Option<ExecutionError>>,
}

impl std::fmt::Debug for SqlUnitOfWork<'_> {
    /// Writes whether the unit of work failed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlUnitOfWork")
            .field("failed", &self.failure.borrow().is_some())
            .finish_non_exhaustive()
    }
}

impl<'s> SqlUnitOfWork<'s> {
    /// Wraps the open transaction `tx` of `store`.
    pub(crate) fn new(store: &'s SqlStore, tx: Transaction<'static, Any>) -> Self {
        Self {
            store,
            tx: RefCell::new(Some(tx)),
            failure: RefCell::new(None),
        }
    }

    /// Ends the unit of work; returns the transaction (if it survived) and
    /// the first failure.
    pub(crate) fn finish(self) -> (Option<Transaction<'static, Any>>, Option<ExecutionError>) {
        (self.tx.into_inner(), self.failure.into_inner())
    }

    /// Records `err` as the failure of the unit of work (the first wins).
    fn fail(&self, err: StorageError) {
        let mut failure = self.failure.borrow_mut();
        if failure.is_none() {
            *failure = Some(err.into());
        }
    }

    /// Takes the transaction for one statement, `None` once failed.
    fn take_tx(&self) -> Option<Transaction<'static, Any>> {
        if self.failure.borrow().is_some() {
            return None;
        }
        let tx = self.tx.borrow_mut().take();
        if tx.is_none() {
            self.fail(StorageError::Stopped);
        }
        tx
    }

    /// Puts the transaction `tx` back after a statement.
    fn put_tx(&self, tx: Transaction<'static, Any>) {
        *self.tx.borrow_mut() = Some(tx);
    }

    /// Executes `stmt`; returns the rows affected (0 after a failure).
    fn execute(&self, stmt: Stmt) -> u64 {
        let Some(tx) = self.take_tx() else {
            return 0;
        };
        match run_blocking(self.store, tx_execute(tx, stmt)) {
            Ok((tx, result)) => {
                self.put_tx(tx);
                result.unwrap_or_else(|err| {
                    self.fail(err.into());
                    0
                })
            }
            Err(err) => {
                self.fail(err);
                0
            }
        }
    }

    /// Executes the insert `stmt` in a savepoint; `Some(false)` reports a
    /// unique violation, `None` a failure.
    fn insert_unique(&self, stmt: Stmt) -> Option<bool> {
        let tx = self.take_tx()?;
        match run_blocking(self.store, tx_execute_unique(tx, stmt)) {
            Ok((tx, result)) => {
                self.put_tx(tx);
                match result {
                    Ok(inserted) => Some(inserted),
                    Err(err) => {
                        self.fail(err.into());
                        None
                    }
                }
            }
            Err(err) => {
                self.fail(err);
                None
            }
        }
    }

    /// Fetches the rows of `stmt` (none after a failure).
    fn rows(&self, stmt: Stmt) -> Vec<Vec<Cell>> {
        let Some(tx) = self.take_tx() else {
            return Vec::new();
        };
        match run_blocking(self.store, tx_fetch(tx, stmt)) {
            Ok((tx, result)) => {
                self.put_tx(tx);
                result.unwrap_or_else(|err| {
                    self.fail(err.into());
                    Vec::new()
                })
            }
            Err(err) => {
                self.fail(err);
                Vec::new()
            }
        }
    }

    /// Fetches the rows of `stmt` and maps each with `map`.
    fn mapped<T>(&self, stmt: Stmt, map: impl Fn(Vec<Cell>) -> Result<T, StorageError>) -> Vec<T> {
        let mut out = Vec::new();
        for row in self.rows(stmt) {
            match map(row) {
                Ok(item) => out.push(item),
                Err(err) => {
                    self.fail(err);
                    return Vec::new();
                }
            }
        }
        out
    }

    /// Fetches the first row of `stmt` and maps it with `map`.
    fn first<T>(
        &self,
        stmt: Stmt,
        map: impl Fn(Vec<Cell>) -> Result<T, StorageError>,
    ) -> Option<T> {
        self.mapped(stmt, map).into_iter().next()
    }

    /// Fetches the first column of the first row of `stmt` as an integer.
    fn scalar(&self, stmt: Stmt) -> i64 {
        self.first(stmt, |cells| RowReader::new(cells, "scalar").int("value"))
            .unwrap_or(0)
    }

    /// Returns the current time of the store's clock.
    fn now_ms(&self) -> i64 {
        self.store.clock().now_ms()
    }

    /// Lists up to `limit` audit records of `tenant_id`, of `account_id`
    /// when given, newest first.
    pub fn audit_list(
        &self,
        tenant_id: &str,
        account_id: Option<&str>,
        limit: usize,
    ) -> Vec<AuditEvent> {
        let stmt = match account_id {
            Some(account) => Stmt::new(format!(
                "SELECT {AUDIT_COLUMNS} FROM audit_events WHERE tenant_id = $1 \
                 AND account_id = $2 ORDER BY seq DESC LIMIT $3"
            ))
            .text(tenant_id)
            .text(account),
            None => Stmt::new(format!(
                "SELECT {AUDIT_COLUMNS} FROM audit_events WHERE tenant_id = $1 \
                 ORDER BY seq DESC LIMIT $2"
            ))
            .text(tenant_id),
        }
        .int(limit_value(limit));
        self.mapped(stmt, audit_from_row)
    }

    /// Lists the deployments of `tenant_id` for `strategy_version_id`,
    /// oldest first.
    pub fn deployments_for_strategy(
        &self,
        tenant_id: &str,
        strategy_version_id: &str,
    ) -> Vec<Deployment> {
        let stmt = Stmt::new(format!(
            "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE tenant_id = $1 \
             AND strategy_version_id = $2 ORDER BY created_at_ms"
        ))
        .text(tenant_id)
        .text(strategy_version_id);
        self.mapped(stmt, deployment_from_row)
    }

    /// Counts the rows of every Execution table.
    pub fn table_counts(&self) -> Vec<(String, i64)> {
        TABLES
            .iter()
            .map(|table| {
                let count = self.scalar(Stmt::new(format!("SELECT COUNT(*) FROM {table}")));
                ((*table).to_owned(), count)
            })
            .collect()
    }

    /// Lists every pending outbox item (due or not), oldest first.
    pub fn pending_outbox(&self) -> Vec<OutboxItem> {
        let stmt = Stmt::new(format!(
            "SELECT {OUTBOX_COLUMNS} FROM outbox WHERE status = $1 ORDER BY outbox_id"
        ))
        .text("PENDING");
        self.mapped(stmt, outbox_from_row)
    }

    /// Lists every tenant that has audit records.
    pub fn audit_tenants(&self) -> Vec<String> {
        self.mapped(
            Stmt::new("SELECT DISTINCT tenant_id FROM audit_events ORDER BY tenant_id"),
            |cells| RowReader::new(cells, "audit_events").text("tenant_id"),
        )
    }

    /// Lists every intent id, in id order.
    pub fn intent_ids(&self) -> Vec<String> {
        self.mapped(
            Stmt::new("SELECT intent_id FROM order_intents ORDER BY intent_id"),
            |cells| RowReader::new(cells, "order_intents").text("intent_id"),
        )
    }

    /// Lists the engaged kill switches of every tenant.
    pub fn engaged_switches(&self) -> Vec<KillSwitch> {
        let stmt = Stmt::new(format!(
            "SELECT {SWITCH_COLUMNS} FROM kill_switches WHERE engaged = $1 \
             ORDER BY tenant_id, scope, target_key"
        ))
        .flag(true);
        self.mapped(stmt, switch_from_row)
    }

    /// Lists every account, oldest first.
    pub fn all_accounts(&self) -> Vec<Account> {
        self.mapped(
            Stmt::new(format!(
                "SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY created_at_ms, account_id"
            )),
            account_from_row,
        )
    }
}

impl AccountRepository for SqlUnitOfWork<'_> {
    /// Loads an account.
    fn get(&self, account_id: &str) -> Option<Account> {
        let stmt = Stmt::new(format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE account_id = $1"
        ))
        .text(account_id);
        self.first(stmt, account_from_row)
    }

    /// Lists accounts of a tenant, oldest first.
    fn list_for_tenant(&self, tenant_id: &str) -> Vec<Account> {
        let stmt = Stmt::new(format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE tenant_id = $1 ORDER BY created_at_ms"
        ))
        .text(tenant_id);
        self.mapped(stmt, account_from_row)
    }

    /// Inserts an account; `CONFLICT` when the id exists.
    fn add(&mut self, account: Account) -> PortResult<()> {
        let stmt = bind_account(
            Stmt::new(format!(
                "INSERT INTO accounts (account_id, tenant_id, venue, label, status, modes, \
                 currency, created_at_ms, starting_equity, is_paper, credential_id, \
                 withdrawal_disabled) VALUES ({})",
                placeholders(12)
            )),
            &account,
        );
        match self.insert_unique(stmt) {
            Some(false) => Err(ExecutionError::new(
                ErrorCode::Conflict,
                "account already exists",
            )),
            _ => Ok(()),
        }
    }

    /// Updates an account.
    fn save(&mut self, account: Account) {
        let stmt = Stmt::new(
            "UPDATE accounts SET tenant_id = $1, venue = $2, label = $3, status = $4, \
             modes = $5, currency = $6, created_at_ms = $7, starting_equity = $8, \
             is_paper = $9, credential_id = $10, withdrawal_disabled = $11 \
             WHERE account_id = $12",
        )
        .text(&account.tenant_id)
        .text(&account.venue)
        .text(&account.label)
        .text(account.status.as_str())
        .text(modes_json(&account))
        .text(&account.currency)
        .int(account.created_at_ms)
        .opt_text(fmt_optional(account.starting_equity))
        .flag(account.is_paper)
        .opt_text(account.credential_id.clone())
        .flag(account.withdrawal_disabled)
        .text(&account.account_id);
        self.execute(stmt);
    }
}

impl CredentialRepository for SqlUnitOfWork<'_> {
    /// Stores `envelope` as `credential_id` of `account_id`; the tenant is
    /// the account's and the creation time the store clock's (the Python
    /// port passes both).
    fn add(&mut self, credential_id: &str, account_id: &str, envelope: BTreeMap<String, String>) {
        let tenant = self.first(
            Stmt::new("SELECT tenant_id FROM accounts WHERE account_id = $1").text(account_id),
            |cells| RowReader::new(cells, "accounts").text("tenant_id"),
        );
        let Some(tenant_id) = tenant else {
            self.fail(StorageError::Invalid(
                "credentials need an existing account".into(),
            ));
            return;
        };
        let body = Value::Object(
            envelope
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect(),
        );
        let stmt = Stmt::new(format!(
            "INSERT INTO credentials (credential_id, tenant_id, account_id, envelope, \
             created_at_ms) VALUES ({})",
            placeholders(5)
        ))
        .text(credential_id)
        .text(tenant_id)
        .text(account_id)
        .text(dumps(&body))
        .int(self.now_ms());
        self.execute(stmt);
    }

    /// Loads the envelope `credential_id`.
    fn get(&self, credential_id: &str) -> Option<BTreeMap<String, String>> {
        let raw = self.first(
            Stmt::new("SELECT envelope FROM credentials WHERE credential_id = $1")
                .text(credential_id),
            |cells| RowReader::new(cells, "credentials").json("envelope"),
        )?;
        match raw {
            Value::Object(map) => Some(
                map.into_iter()
                    .map(|(k, v)| {
                        let text = match v {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        (k, text)
                    })
                    .collect(),
            ),
            _ => {
                self.fail(StorageError::Corrupt(
                    "credentials.envelope is not an object".into(),
                ));
                None
            }
        }
    }

    /// Deletes the envelopes of `account_id`; returns how many.
    fn delete_for_account(&mut self, account_id: &str) -> usize {
        let deleted = self
            .execute(Stmt::new("DELETE FROM credentials WHERE account_id = $1").text(account_id));
        usize::try_from(deleted).unwrap_or(usize::MAX)
    }
}

impl IntentRepository for SqlUnitOfWork<'_> {
    /// Inserts `stored`; `IDEMPOTENCY_CONFLICT` on a duplicate key.
    fn add(&mut self, stored: StoredIntent) -> PortResult<()> {
        let intent = &stored.intent;
        let request = intent.request();
        let stmt = Stmt::new(format!(
            "INSERT INTO order_intents (intent_id, tenant_id, user_id, account_id, \
             idempotency_key, client_order_id, body_hash, request, decision, signal_id, \
             deployment_id, created_at_ms) VALUES ({})",
            placeholders(12)
        ))
        .text(intent.intent_id())
        .text(intent.tenant_id())
        .text(intent.user_id())
        .text(&request.account_id)
        .text(intent.idempotency_key())
        .text(intent.client_order_id())
        .text(&stored.body_hash)
        .text(dumps(&request.to_contract()))
        .text(dumps(&stored.decision.to_contract()))
        .opt_text(request.signal_id.clone())
        .opt_text(intent.deployment_id())
        .int(intent.created_at_ms());
        match self.insert_unique(stmt) {
            Some(false) => Err(ExecutionError::new(
                ErrorCode::IdempotencyConflict,
                "intent already exists",
            )),
            _ => Ok(()),
        }
    }

    /// Loads `intent_id`.
    fn get(&self, intent_id: &str) -> Option<StoredIntent> {
        let stmt = Stmt::new(format!(
            "SELECT {INTENT_COLUMNS} FROM order_intents WHERE intent_id = $1"
        ))
        .text(intent_id);
        self.first(stmt, intent_from_row)
    }

    /// Finds the intent of `tenant_id` with idempotency `key`.
    fn find_by_idempotency(&self, tenant_id: &str, key: &str) -> Option<StoredIntent> {
        let stmt = Stmt::new(format!(
            "SELECT {INTENT_COLUMNS} FROM order_intents WHERE tenant_id = $1 \
             AND idempotency_key = $2"
        ))
        .text(tenant_id)
        .text(key);
        self.first(stmt, intent_from_row)
    }

    /// Counts intents of `tenant_id` for `signal_id` and `deployment_id`.
    fn count_for_signal(
        &self,
        tenant_id: &str,
        signal_id: &str,
        deployment_id: Option<&str>,
    ) -> i64 {
        let stmt = match deployment_id {
            None => Stmt::new(
                "SELECT COUNT(*) FROM order_intents WHERE tenant_id = $1 AND signal_id = $2 \
                 AND deployment_id IS NULL",
            )
            .text(tenant_id)
            .text(signal_id),
            Some(deployment) => Stmt::new(
                "SELECT COUNT(*) FROM order_intents WHERE tenant_id = $1 AND signal_id = $2 \
                 AND deployment_id = $3",
            )
            .text(tenant_id)
            .text(signal_id)
            .text(deployment),
        };
        self.scalar(stmt)
    }
}

impl OrderRepository for SqlUnitOfWork<'_> {
    /// Inserts `order`; `DUPLICATE_INTENT` when the client id is taken.
    fn add(&mut self, order: Order) -> PortResult<()> {
        let stmt = bind_order(
            Stmt::new(format!(
                "INSERT INTO orders ({ORDER_COLUMNS}) VALUES ({})",
                placeholders(30)
            )),
            &order,
        )?;
        match self.insert_unique(stmt) {
            Some(false) => Err(ExecutionError::new(
                ErrorCode::DuplicateIntent,
                "client order id already used",
            )),
            _ => Ok(()),
        }
    }

    /// Updates `order` where the stored version is `expected_version`
    /// (compare-and-set in SQL); `CONFLICT` when it changed.
    fn save(&mut self, order: &Order, expected_version: u64) -> PortResult<()> {
        let expected = i64::try_from(expected_version)
            .map_err(|_| StorageError::Invalid("expected version out of range".into()))?;
        let assignments = ORDER_COLUMNS
            .split(',')
            .map(str::trim)
            .enumerate()
            .map(|(i, column)| format!("{column} = ${}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let stmt = bind_order(
            Stmt::new(format!(
                "UPDATE orders SET {assignments} WHERE order_id = $31 AND version = $32"
            )),
            order,
        )?
        .text(&order.order_id)
        .int(expected);
        if self.execute(stmt) == 0 && self.failure.borrow().is_none() {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                format!("order {} changed concurrently", order.order_id),
            ));
        }
        Ok(())
    }

    /// Loads `order_id`.
    fn get(&self, order_id: &str) -> Option<Order> {
        let stmt = Stmt::new(format!(
            "SELECT {ORDER_SELECT} FROM orders WHERE order_id = $1"
        ))
        .text(order_id);
        self.first(stmt, order_from_row)
    }

    /// Loads the order of `account_id` with `client_order_id`.
    fn get_by_client_id(&self, account_id: &str, client_order_id: &str) -> Option<Order> {
        let stmt = Stmt::new(format!(
            "SELECT {ORDER_SELECT} FROM orders WHERE account_id = $1 AND client_order_id = $2"
        ))
        .text(account_id)
        .text(client_order_id);
        self.first(stmt, order_from_row)
    }

    /// Lists orders matching `query`, newest first.
    fn list(&self, query: &OrderQuery) -> Vec<Order> {
        let mut clauses = Vec::new();
        let mut stmt = Stmt::new(String::new());
        let mut next = 1;
        let mut filter = |stmt: Stmt, column: &str, value: &str| {
            clauses.push(format!("{column} = ${next}"));
            next += 1;
            stmt.text(value)
        };
        if let Some(tenant) = &query.tenant_id {
            stmt = filter(stmt, "tenant_id", tenant);
        }
        if let Some(account) = &query.account_id {
            stmt = filter(stmt, "account_id", account);
        }
        if let Some(intent) = &query.intent_id {
            stmt = filter(stmt, "intent_id", intent);
        }
        if let Some(parent) = &query.parent_order_id {
            stmt = filter(stmt, "parent_order_id", parent);
        }
        if let Some(mode) = query.mode {
            stmt = filter(stmt, "mode", mode.as_str());
        }
        if !query.states.is_empty() {
            let marks = query
                .states
                .iter()
                .enumerate()
                .map(|(i, _)| format!("${}", next + i))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!("state IN ({marks})"));
            next += query.states.len();
            for state in &query.states {
                stmt = stmt.text(state.as_str());
            }
        }
        let filter = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        stmt.sql = format!(
            "SELECT {ORDER_SELECT} FROM orders{filter} \
             ORDER BY created_at_ms DESC, order_id DESC LIMIT ${next}"
        );
        let stmt = stmt.int(limit_value(query.limit));
        self.mapped(stmt, order_from_row)
    }
}

impl FillRepository for SqlUnitOfWork<'_> {
    /// Inserts `fill` of `tenant_id`; false when the venue fill id exists.
    fn add(&mut self, fill: Fill, tenant_id: &str) -> bool {
        let exists = self.first(
            Stmt::new("SELECT fill_id FROM fills WHERE account_id = $1 AND exchange_fill_id = $2")
                .text(&fill.account_id)
                .text(&fill.exchange_fill_id),
            |cells| RowReader::new(cells, "fills").text("fill_id"),
        );
        if exists.is_some() {
            return false;
        }
        let stmt = Stmt::new(format!(
            "INSERT INTO fills (fill_id, order_id, tenant_id, account_id, instrument_id, \
             exchange_fill_id, side, price, quantity_base, fee, fee_asset, liquidity, ts_ms, \
             mode, realized_pnl) VALUES ({})",
            placeholders(15)
        ))
        .text(&fill.fill_id)
        .text(&fill.order_id)
        .text(tenant_id)
        .text(&fill.account_id)
        .text(&fill.instrument_id)
        .text(&fill.exchange_fill_id)
        .text(fill.side.as_str())
        .text(fmt(fill.price))
        .text(fmt(fill.quantity_base))
        .text(fmt(fill.fee))
        .text(&fill.fee_asset)
        .text(&fill.liquidity)
        .int(fill.ts_ms)
        .text(fill.mode.as_str())
        .text(fmt(fill.realized_pnl));
        self.insert_unique(stmt).unwrap_or(false)
    }

    /// Lists fills of `tenant_id`, newest first.
    fn list(
        &self,
        tenant_id: &str,
        account_id: Option<&str>,
        order_id: Option<&str>,
        limit: usize,
    ) -> Vec<Fill> {
        let mut sql = format!("SELECT {FILL_COLUMNS} FROM fills WHERE tenant_id = $1");
        let mut stmt = Stmt::new(String::new()).text(tenant_id);
        let mut next = 2;
        if let Some(account) = account_id {
            sql.push_str(&format!(" AND account_id = ${next}"));
            next += 1;
            stmt = stmt.text(account);
        }
        if let Some(order) = order_id {
            sql.push_str(&format!(" AND order_id = ${next}"));
            next += 1;
            stmt = stmt.text(order);
        }
        sql.push_str(&format!(" ORDER BY ts_ms DESC, fill_id DESC LIMIT ${next}"));
        stmt.sql = sql;
        self.mapped(stmt.int(limit_value(limit)), fill_from_row)
    }

    /// Sums the realized PnL of `account_id` fills at or after `since_ms`.
    fn realized_since(&self, account_id: &str, since_ms: i64) -> Decimal {
        let values = self.mapped(
            Stmt::new("SELECT realized_pnl FROM fills WHERE account_id = $1 AND ts_ms >= $2")
                .text(account_id)
                .int(since_ms),
            |cells| RowReader::new(cells, "fills").decimal("realized_pnl"),
        );
        values.into_iter().sum()
    }
}

impl PositionRepository for SqlUnitOfWork<'_> {
    /// Loads the position of `account_id` in `instrument_id` for `mode`.
    fn get(&self, account_id: &str, instrument_id: &str, mode: OrderMode) -> Option<Position> {
        self.get_by_id(&position_id(account_id, instrument_id, mode))
    }

    /// Loads `position_id`.
    fn get_by_id(&self, position_id: &str) -> Option<Position> {
        let stmt = Stmt::new(format!(
            "SELECT {POSITION_COLUMNS} FROM positions WHERE position_id = $1"
        ))
        .text(position_id);
        self.first(stmt, position_from_row)
    }

    /// Inserts or updates `position`.
    fn save(&mut self, position: Position) {
        let exists = self
            .first(
                Stmt::new("SELECT position_id FROM positions WHERE position_id = $1")
                    .text(&position.position_id),
                |cells| RowReader::new(cells, "positions").text("position_id"),
            )
            .is_some();
        let sql = if exists {
            "UPDATE positions SET tenant_id = $1, account_id = $2, instrument_id = $3, \
             mode = $4, signed_qty = $5, entry_price = $6, realized_pnl = $7, fees_paid = $8, \
             leverage = $9, updated_at_ms = $10, unknown = $11 WHERE position_id = $12"
                .to_owned()
        } else {
            format!(
                "INSERT INTO positions (tenant_id, account_id, instrument_id, mode, signed_qty, \
                 entry_price, realized_pnl, fees_paid, leverage, updated_at_ms, unknown, \
                 position_id) VALUES ({})",
                placeholders(12)
            )
        };
        let stmt = Stmt::new(sql)
            .text(&position.tenant_id)
            .text(&position.account_id)
            .text(&position.instrument_id)
            .text(position.mode.as_str())
            .text(fmt(position.signed_qty))
            .opt_text(fmt_optional(position.entry_price))
            .text(fmt(position.realized_pnl))
            .text(fmt(position.fees_paid))
            .text(fmt(position.leverage))
            .int(position.updated_at_ms)
            .flag(position.unknown)
            .text(&position.position_id);
        self.execute(stmt);
    }

    /// Lists positions, flat ones only with `include_flat`.
    fn list(
        &self,
        tenant_id: Option<&str>,
        account_id: Option<&str>,
        include_flat: bool,
    ) -> Vec<Position> {
        let mut clauses = Vec::new();
        let mut stmt = Stmt::new(String::new());
        if let Some(tenant) = tenant_id {
            clauses.push(format!("tenant_id = ${}", clauses.len() + 1));
            stmt = stmt.text(tenant);
        }
        if let Some(account) = account_id {
            clauses.push(format!("account_id = ${}", clauses.len() + 1));
            stmt = stmt.text(account);
        }
        let filter = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        stmt.sql = format!("SELECT {POSITION_COLUMNS} FROM positions{filter}");
        let all = self.mapped(stmt, position_from_row);
        if include_flat {
            return all;
        }
        all.into_iter()
            .filter(|p| !p.signed_qty.is_zero())
            .collect()
    }
}

impl ReservationRepository for SqlUnitOfWork<'_> {
    /// Creates an active reservation; `VALIDATION_FAILED` when negative.
    fn add(&mut self, reservation: Reservation) -> PortResult<()> {
        if reservation.amount < Decimal::ZERO {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "reservation amount must be non-negative",
            ));
        }
        let stmt = Stmt::new(format!(
            "INSERT INTO reservations (reservation_id, tenant_id, account_id, intent_id, \
             order_id, amount, mode, status, created_at_ms, released_at_ms) VALUES ({})",
            placeholders(10)
        ))
        .text(&reservation.reservation_id)
        .text(&reservation.tenant_id)
        .text(&reservation.account_id)
        .text(&reservation.intent_id)
        .text(&reservation.order_id)
        .text(fmt(reservation.amount))
        .text(reservation.mode.as_str())
        .text("ACTIVE")
        .int(reservation.created_at_ms)
        .opt_int(None);
        self.execute(stmt);
        Ok(())
    }

    /// Releases the active reservation of `order_id` at `now_ms`.
    fn release_for_order(&mut self, order_id: &str, now_ms: i64) -> usize {
        let stmt = Stmt::new(
            "UPDATE reservations SET status = $1, released_at_ms = $2 \
             WHERE order_id = $3 AND status = $4",
        )
        .text("RELEASED")
        .int(now_ms)
        .text(order_id)
        .text("ACTIVE");
        usize::try_from(self.execute(stmt)).unwrap_or(usize::MAX)
    }

    /// Sums the active reservations of `account_id` in `mode`.
    fn active_total(&self, account_id: &str, mode: Option<OrderMode>) -> Decimal {
        let stmt = match mode {
            Some(mode) => Stmt::new(
                "SELECT amount FROM reservations WHERE account_id = $1 AND status = $2 \
                 AND mode = $3",
            )
            .text(account_id)
            .text("ACTIVE")
            .text(mode.as_str()),
            None => {
                Stmt::new("SELECT amount FROM reservations WHERE account_id = $1 AND status = $2")
                    .text(account_id)
                    .text("ACTIVE")
            }
        };
        self.mapped(stmt, |cells| {
            RowReader::new(cells, "reservations").decimal("amount")
        })
        .into_iter()
        .sum()
    }

    /// Returns the active reservation of `order_id`.
    fn active_for_order(&self, order_id: &str) -> Option<Decimal> {
        self.first(
            Stmt::new("SELECT amount FROM reservations WHERE order_id = $1 AND status = $2")
                .text(order_id)
                .text("ACTIVE"),
            |cells| RowReader::new(cells, "reservations").decimal("amount"),
        )
    }
}

impl OutboxRepository for SqlUnitOfWork<'_> {
    /// Adds a pending item; false when the key already exists.
    fn add(&mut self, aggregate_id: &str, event_key: &str, kind: &str, now_ms: i64) -> bool {
        let exists = self.first(
            Stmt::new("SELECT outbox_id FROM outbox WHERE aggregate_id = $1 AND event_key = $2")
                .text(aggregate_id)
                .text(event_key),
            |cells| RowReader::new(cells, "outbox").int("outbox_id"),
        );
        if exists.is_some() {
            return false;
        }
        let stmt = Stmt::new(format!(
            "INSERT INTO outbox (aggregate_id, event_key, kind, status, attempts, \
             next_attempt_ms, last_error, created_at_ms) VALUES ({})",
            placeholders(8)
        ))
        .text(aggregate_id)
        .text(event_key)
        .text(kind)
        .text("PENDING")
        .int(0)
        .int(now_ms)
        .opt_text(None::<String>)
        .int(now_ms);
        self.insert_unique(stmt).unwrap_or(false)
    }

    /// Lists up to `limit` pending items due at `now_ms`, oldest first.
    fn due(&self, now_ms: i64, limit: usize) -> Vec<OutboxItem> {
        let stmt = Stmt::new(format!(
            "SELECT {OUTBOX_COLUMNS} FROM outbox WHERE status = $1 AND next_attempt_ms <= $2 \
             ORDER BY outbox_id LIMIT $3"
        ))
        .text("PENDING")
        .int(now_ms)
        .int(limit_value(limit));
        self.mapped(stmt, outbox_from_row)
    }

    /// Updates item `outbox_id`.
    fn update(
        &mut self,
        outbox_id: u64,
        status: &str,
        attempts: u32,
        next_attempt_ms: i64,
        last_error: Option<&str>,
        kind: Option<&str>,
    ) {
        let Ok(id) = i64::try_from(outbox_id) else {
            self.fail(StorageError::Invalid("outbox id out of range".into()));
            return;
        };
        let stmt = match kind {
            Some(kind) => Stmt::new(
                "UPDATE outbox SET status = $1, attempts = $2, next_attempt_ms = $3, \
                 last_error = $4, kind = $5 WHERE outbox_id = $6",
            )
            .text(status)
            .int(i64::from(attempts))
            .int(next_attempt_ms)
            .opt_text(last_error)
            .text(kind)
            .int(id),
            None => Stmt::new(
                "UPDATE outbox SET status = $1, attempts = $2, next_attempt_ms = $3, \
                 last_error = $4 WHERE outbox_id = $5",
            )
            .text(status)
            .int(i64::from(attempts))
            .int(next_attempt_ms)
            .opt_text(last_error)
            .int(id),
        };
        self.execute(stmt);
    }

    /// Lists the items of `aggregate_id`, oldest first.
    fn for_aggregate(&self, aggregate_id: &str) -> Vec<OutboxItem> {
        let stmt = Stmt::new(format!(
            "SELECT {OUTBOX_COLUMNS} FROM outbox WHERE aggregate_id = $1 ORDER BY outbox_id"
        ))
        .text(aggregate_id);
        self.mapped(stmt, outbox_from_row)
    }
}

impl AuditRepository for SqlUnitOfWork<'_> {
    /// Returns the hash of the last record of `tenant_id`, or genesis.
    fn last_hash(&self, tenant_id: &str) -> String {
        self.first(
            Stmt::new(
                "SELECT hash FROM audit_events WHERE tenant_id = $1 ORDER BY seq DESC LIMIT 1",
            )
            .text(tenant_id),
            |cells| RowReader::new(cells, "audit_events").text("hash"),
        )
        .unwrap_or_else(|| GENESIS_HASH.to_owned())
    }

    /// Appends `event` (payload with sorted keys, as Python stores it).
    fn append(&mut self, event: AuditEvent) {
        let stmt = Stmt::new(format!(
            "INSERT INTO audit_events (event_id, tenant_id, account_id, actor, action, \
             entity_type, entity_id, trace_id, ts_ms, payload, prev_hash, hash) VALUES ({})",
            placeholders(12)
        ))
        .text(&event.event_id)
        .text(&event.tenant_id)
        .opt_text(event.account_id.clone())
        .text(&event.actor)
        .text(&event.action)
        .text(&event.entity_type)
        .text(&event.entity_id)
        .text(&event.trace_id)
        .int(event.ts_ms)
        .text(dumps(&event.payload))
        .text(&event.prev_hash)
        .text(&event.hash);
        self.execute(stmt);
    }

    /// Returns the whole chain of `tenant_id` in append order.
    fn chain(&self, tenant_id: &str) -> Vec<AuditEvent> {
        let stmt = Stmt::new(format!(
            "SELECT {AUDIT_COLUMNS} FROM audit_events WHERE tenant_id = $1 ORDER BY seq"
        ))
        .text(tenant_id);
        self.mapped(stmt, audit_from_row)
    }

    /// Lists up to `limit` records of `tenant_id`, newest first.
    fn list(&self, tenant_id: &str, limit: usize) -> Vec<AuditEvent> {
        self.audit_list(tenant_id, None, limit)
    }
}

impl KillSwitchRepository for SqlUnitOfWork<'_> {
    /// Replaces the switch of the same tenant, scope and target.
    fn upsert(&mut self, switch: KillSwitch) {
        let key = switch.target_id.clone().unwrap_or_default();
        self.execute(
            Stmt::new(
                "DELETE FROM kill_switches WHERE tenant_id = $1 AND scope = $2 AND target_key = $3",
            )
            .text(&switch.tenant_id)
            .text(switch.scope.as_str())
            .text(&key),
        );
        let stmt = Stmt::new(format!(
            "INSERT INTO kill_switches (tenant_id, scope, target_key, target_id, engaged, \
             cancel_open_orders, flatten_positions, reason, actor, changed_at_ms) VALUES ({})",
            placeholders(10)
        ))
        .text(&switch.tenant_id)
        .text(switch.scope.as_str())
        .text(key)
        .opt_text(switch.target_id.clone())
        .flag(switch.engaged)
        .flag(switch.cancel_open_orders)
        .flag(switch.flatten_positions)
        .text(&switch.reason)
        .text(&switch.actor)
        .int(switch.changed_at_ms);
        self.execute(stmt);
    }

    /// Lists the switches of `tenant_id` in key order.
    fn list(&self, tenant_id: &str) -> Vec<KillSwitch> {
        let stmt = Stmt::new(format!(
            "SELECT {SWITCH_COLUMNS} FROM kill_switches WHERE tenant_id = $1 \
             ORDER BY scope, target_key"
        ))
        .text(tenant_id);
        self.mapped(stmt, switch_from_row)
    }
}

impl RiskLimitRepository for SqlUnitOfWork<'_> {
    /// Returns the stored limits of `account_id` in `tenant_id`.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<BTreeMap<String, String>> {
        let raw = self.first(
            Stmt::new("SELECT limits FROM risk_limits WHERE tenant_id = $1 AND account_id = $2")
                .text(tenant_id)
                .text(account_id),
            |cells| RowReader::new(cells, "risk_limits").json("limits"),
        )?;
        match raw {
            Value::Object(map) => Some(
                map.into_iter()
                    .map(|(k, v)| {
                        let text = match v {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        (k, text)
                    })
                    .collect(),
            ),
            _ => {
                self.fail(StorageError::Corrupt(
                    "risk_limits.limits is not an object".into(),
                ));
                None
            }
        }
    }

    /// Stores `values`, stamped with the store clock.
    fn put(&mut self, tenant_id: &str, account_id: &str, values: BTreeMap<String, String>) {
        self.execute(
            Stmt::new("DELETE FROM risk_limits WHERE tenant_id = $1 AND account_id = $2")
                .text(tenant_id)
                .text(account_id),
        );
        let body = Value::Object(
            values
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect(),
        );
        let stmt = Stmt::new(
            "INSERT INTO risk_limits (tenant_id, account_id, limits, updated_at_ms) \
             VALUES ($1, $2, $3, $4)",
        )
        .text(tenant_id)
        .text(account_id)
        .text(dumps(&body))
        .int(self.now_ms());
        self.execute(stmt);
    }
}

impl DeploymentRepository for SqlUnitOfWork<'_> {
    /// Inserts `deployment`.
    fn add(&mut self, deployment: Deployment) {
        let stmt = bind_deployment(
            Stmt::new(format!(
                "INSERT INTO deployments ({DEPLOYMENT_COLUMNS}) VALUES ({})",
                placeholders(11)
            )),
            &deployment,
        );
        self.execute(stmt);
    }

    /// Updates `deployment`.
    fn save(&mut self, deployment: Deployment) {
        let stmt = Stmt::new(
            "UPDATE deployments SET tenant_id = $1, strategy_version_id = $2, account_id = $3, \
             mode = $4, state = $5, limits = $6, sizing = $7, live_consent = $8, \
             created_at_ms = $9, updated_at_ms = $10 WHERE deployment_id = $11",
        )
        .text(&deployment.tenant_id)
        .text(&deployment.strategy_version_id)
        .text(&deployment.account_id)
        .text(deployment.mode.as_str())
        .text(deployment.state.as_str())
        .text(dumps(&deployment.limits.to_contract()))
        .text(dumps(&deployment.sizing.to_contract()))
        .opt_text(
            deployment
                .live_consent
                .as_ref()
                .map(|c| dumps(&c.to_contract())),
        )
        .int(deployment.created_at_ms)
        .int(deployment.updated_at_ms)
        .text(&deployment.deployment_id);
        self.execute(stmt);
    }

    /// Loads `deployment_id`.
    fn get(&self, deployment_id: &str) -> Option<Deployment> {
        let stmt = Stmt::new(format!(
            "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE deployment_id = $1"
        ))
        .text(deployment_id);
        self.first(stmt, deployment_from_row)
    }

    /// Lists the deployments of `tenant_id`, oldest first.
    fn list(&self, tenant_id: &str) -> Vec<Deployment> {
        let stmt = Stmt::new(format!(
            "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE tenant_id = $1 \
             ORDER BY created_at_ms"
        ))
        .text(tenant_id);
        self.mapped(stmt, deployment_from_row)
    }
}

impl LiveArmingRepository for SqlUnitOfWork<'_> {
    /// Loads the arming of `account_id` in `tenant_id`.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<LiveArming> {
        let stmt = Stmt::new(format!(
            "SELECT {ARMING_COLUMNS} FROM account_live_arming WHERE tenant_id = $1 \
             AND account_id = $2"
        ))
        .text(tenant_id)
        .text(account_id);
        self.first(stmt, arming_from_row)
    }

    /// Stores `arming`, replacing the account's previous one.
    fn put(&mut self, arming: LiveArming) {
        self.execute(
            Stmt::new("DELETE FROM account_live_arming WHERE tenant_id = $1 AND account_id = $2")
                .text(&arming.tenant_id)
                .text(&arming.account_id),
        );
        let stmt = Stmt::new(format!(
            "INSERT INTO account_live_arming ({ARMING_COLUMNS}) VALUES ({})",
            placeholders(9)
        ))
        .text(&arming.tenant_id)
        .text(&arming.account_id)
        .int(arming.granted_at_ms)
        .int(arming.expires_at_ms)
        .text(&arming.granted_by)
        .text(&arming.acknowledgement)
        .text(&arming.scope_hash)
        .opt_int(arming.revoked_at_ms)
        .opt_text(arming.revoked_by.clone());
        self.execute(stmt);
    }
}

impl SimulatorRepository for SqlUnitOfWork<'_> {
    /// Stores the facts of a working order, replacing any.
    fn save_order(
        &mut self,
        account_id: &str,
        client_order_id: &str,
        mode: OrderMode,
        record: OrderRecord,
    ) {
        self.delete_order(account_id, client_order_id);
        let stmt = Stmt::new(format!(
            "INSERT INTO simulator_orders (account_id, client_order_id, mode, accepted_ms, \
             triggered) VALUES ({})",
            placeholders(5)
        ))
        .text(account_id)
        .text(client_order_id)
        .text(mode.as_str())
        .int(record.accepted_ms)
        .flag(record.triggered);
        self.execute(stmt);
    }

    /// Forgets an order that ended.
    fn delete_order(&mut self, account_id: &str, client_order_id: &str) {
        self.execute(
            Stmt::new(
                "DELETE FROM simulator_orders WHERE account_id = $1 AND client_order_id = $2",
            )
            .text(account_id)
            .text(client_order_id),
        );
    }

    /// Loads the facts of the working orders of `mode`.
    fn orders(&self, mode: OrderMode) -> BTreeMap<(String, String), OrderRecord> {
        let stmt = Stmt::new(
            "SELECT account_id, client_order_id, accepted_ms, \
             CASE WHEN triggered THEN 1 ELSE 0 END FROM simulator_orders WHERE mode = $1",
        )
        .text(mode.as_str());
        self.mapped(stmt, |cells| {
            let mut r = RowReader::new(cells, "simulator_orders");
            Ok((
                (r.text("account_id")?, r.text("client_order_id")?),
                OrderRecord {
                    accepted_ms: r.int("accepted_ms")?,
                    triggered: r.flag("triggered")?,
                },
            ))
        })
        .into_iter()
        .collect()
    }

    /// Stores the settlement of a securities fill (idempotent).
    fn add_settlement(
        &mut self,
        account_id: &str,
        exchange_fill_id: &str,
        mode: OrderMode,
        settlement: Settlement,
    ) {
        self.execute(
            Stmt::new(
                "DELETE FROM simulator_settlements WHERE account_id = $1 \
                 AND exchange_fill_id = $2",
            )
            .text(account_id)
            .text(exchange_fill_id),
        );
        let stmt = Stmt::new(format!(
            "INSERT INTO simulator_settlements (account_id, exchange_fill_id, mode, amount, \
             settles_at_ms) VALUES ({})",
            placeholders(5)
        ))
        .text(account_id)
        .text(exchange_fill_id)
        .text(mode.as_str())
        .text(fmt(settlement.amount))
        .int(settlement.settles_at_ms);
        self.execute(stmt);
    }

    /// Loads every fill of `mode` with its settlement, by time then id.
    fn ledger(&self, mode: OrderMode) -> Vec<LedgerFill> {
        let settlements: BTreeMap<(String, String), Settlement> = self
            .mapped(
                Stmt::new(
                    "SELECT account_id, exchange_fill_id, amount, settles_at_ms \
                     FROM simulator_settlements WHERE mode = $1",
                )
                .text(mode.as_str()),
                |cells| {
                    let mut r = RowReader::new(cells, "simulator_settlements");
                    Ok((
                        (r.text("account_id")?, r.text("exchange_fill_id")?),
                        Settlement {
                            amount: r.decimal("amount")?,
                            settles_at_ms: r.int("settles_at_ms")?,
                        },
                    ))
                },
            )
            .into_iter()
            .collect();
        self.mapped(
            Stmt::new(
                "SELECT account_id, exchange_fill_id, realized_pnl FROM fills WHERE mode = $1 \
                 ORDER BY ts_ms, fill_id",
            )
            .text(mode.as_str()),
            |cells| {
                let mut r = RowReader::new(cells, "fills");
                let account_id = r.text("account_id")?;
                let exchange_fill_id = r.text("exchange_fill_id")?;
                let realized_pnl = r.decimal("realized_pnl")?;
                Ok((account_id, exchange_fill_id, realized_pnl))
            },
        )
        .into_iter()
        .map(|(account_id, exchange_fill_id, realized_pnl)| LedgerFill {
            settlement: settlements
                .get(&(account_id.clone(), exchange_fill_id.clone()))
                .copied(),
            account_id,
            exchange_fill_id,
            realized_pnl,
        })
        .collect()
    }

    /// Lists the venue fill ids of the fills of `account_id` in `mode`.
    fn fill_ids(&self, account_id: &str, mode: OrderMode) -> Vec<String> {
        self.mapped(
            Stmt::new("SELECT exchange_fill_id FROM fills WHERE account_id = $1 AND mode = $2")
                .text(account_id)
                .text(mode.as_str()),
            |cells| RowReader::new(cells, "fills").text("exchange_fill_id"),
        )
    }

    /// Lists the venue order ids of every order of `mode`.
    fn exchange_order_ids(&self, mode: OrderMode) -> Vec<String> {
        self.mapped(
            Stmt::new(
                "SELECT exchange_order_id FROM orders WHERE mode = $1 \
                 AND exchange_order_id IS NOT NULL",
            )
            .text(mode.as_str()),
            |cells| RowReader::new(cells, "orders").text("exchange_order_id"),
        )
    }
}

impl UnitOfWork for SqlUnitOfWork<'_> {
    /// Returns the account store.
    fn accounts(&mut self) -> &mut dyn AccountRepository {
        self
    }
    /// Returns the credential store.
    fn credentials(&mut self) -> &mut dyn CredentialRepository {
        self
    }
    /// Returns the intent store.
    fn intents(&mut self) -> &mut dyn IntentRepository {
        self
    }
    /// Returns the order store.
    fn orders(&mut self) -> &mut dyn OrderRepository {
        self
    }
    /// Returns the fill store.
    fn fills(&mut self) -> &mut dyn FillRepository {
        self
    }
    /// Returns the position store.
    fn positions(&mut self) -> &mut dyn PositionRepository {
        self
    }
    /// Returns the reservation store.
    fn reservations(&mut self) -> &mut dyn ReservationRepository {
        self
    }
    /// Returns the outbox.
    fn outbox(&mut self) -> &mut dyn OutboxRepository {
        self
    }
    /// Returns the audit sink.
    fn audit(&mut self) -> &mut dyn AuditRepository {
        self
    }
    /// Returns the kill switch store.
    fn kill_switches(&mut self) -> &mut dyn KillSwitchRepository {
        self
    }
    /// Returns the risk limit store.
    fn risk_limits(&mut self) -> &mut dyn RiskLimitRepository {
        self
    }
    /// Returns the deployment store.
    fn deployments(&mut self) -> &mut dyn DeploymentRepository {
        self
    }
    /// Returns the LIVE arming store.
    fn live_arming(&mut self) -> &mut dyn LiveArmingRepository {
        self
    }
    /// Returns the simulator state store.
    fn simulator(&mut self) -> &mut dyn SimulatorRepository {
        self
    }
}
