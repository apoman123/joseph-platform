// SPDX-License-Identifier: AGPL-3.0-only
//! Account lifecycle: paper provisioning, venue connections with vault
//! envelopes, verification, revocation, summaries and LIVE arming (port of
//! `accounts/service.py`; arming itself is the core's `LiveGate`).

use std::collections::BTreeMap;
use std::sync::Arc;

use joseph_execution_core::domain::accounts::{Account, TradingCapabilities, paper_account_id};
use joseph_execution_core::domain::equities::{self, BROKER_CURRENCY};
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::enums::{
    AccountStatus, HealthState, OrderMode, OrderState, TradingStatus,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::oms::audit_log::{AuditEntry, AuditLog, payload};
use joseph_execution_core::oms::live::LiveGate;
use joseph_execution_core::oms::valuation::value_account;
use joseph_execution_core::ports::{
    AdapterResolver, Clock, CredentialVault, IdGenerator, MarketData, OrderQuery, PortResult,
    Store, TradingAdapter, VenueAccountSnapshot,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::storage::SqlStore;

/// Crypto venues that accept a connection (brokers are separate).
pub const CRYPTO_VENUES: &[&str] = &["binance", "hyperliquid", "lighter", "bitget", "mexc"];
/// Venues that must be connected with a delegated agent/API key.
pub const DEX_VENUES: &[&str] = &["hyperliquid", "lighter"];
/// Credential field names that are never accepted.
const FORBIDDEN_FIELDS: &[&str] = &[
    "seed",
    "mnemonic",
    "main_private_key",
    "master_key",
    "wallet_private_key",
];
/// The only credential field of a broker connection (account number).
pub const BROKER_ACCOUNT_FIELD: &str = "account";
/// States in which an order still holds a reservation.
const OPEN: &[OrderState] = &[
    OrderState::Reserved,
    OrderState::Submitting,
    OrderState::Acknowledged,
    OrderState::PartiallyFilled,
    OrderState::CancelPending,
    OrderState::UnknownReconciling,
];

/// Shorthand of a `VALIDATION_FAILED` error with `message`.
fn invalid(message: impl Into<String>) -> ExecutionError {
    ExecutionError::new(ErrorCode::ValidationFailed, message)
}

/// Checks a broker account number: `^[A-Za-z0-9][A-Za-z0-9-]{2,31}$`.
fn valid_broker_account(number: &str) -> bool {
    let mut chars = number.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let rest: Vec<char> = chars.collect();
    first.is_ascii_alphanumeric()
        && (2..=31).contains(&rest.len())
        && rest.iter().all(|c| c.is_ascii_alphanumeric() || *c == '-')
}

/// Validates the credentials of a broker connection to `venue`.
///
/// # Errors
///
/// `VALIDATION_FAILED` for extra fields or a malformed account number.
fn validate_broker_credentials(
    venue: &str,
    credentials: &BTreeMap<String, String>,
) -> PortResult<()> {
    let extra: Vec<&String> = credentials
        .keys()
        .filter(|k| k.as_str() != BROKER_ACCOUNT_FIELD)
        .collect();
    if !extra.is_empty() {
        return Err(invalid(format!(
            "{venue} connections take only the broker account number ('{BROKER_ACCOUNT_FIELD}'); \
             broker logins, API keys and certificates are deployment secrets (env or secret files)"
        ))
        .with_detail("fields", json!(extra)));
    }
    let number = credentials
        .get(BROKER_ACCOUNT_FIELD)
        .map(|n| n.trim())
        .unwrap_or_default();
    if !valid_broker_account(number) {
        return Err(invalid(format!(
            "{venue} needs the broker account number, e.g. DU1234567 (IBKR paper) or \
             9A95-0000000 (SinoPac)"
        )));
    }
    Ok(())
}

/// Returns the order mode an account trades in by default.
fn default_mode(account: &Account) -> OrderMode {
    if account.is_paper {
        OrderMode::Paper
    } else {
        OrderMode::Live
    }
}

/// Returns the optional decimal `value` as Python's `str(Decimal)`.
fn decimal_text(value: Option<Decimal>) -> Value {
    value.map_or(Value::Null, |v| Value::String(v.to_string()))
}

/// Collaborators of the account service.
pub struct AccountDeps {
    /// Storage.
    pub store: Arc<SqlStore>,
    /// Adapter resolver.
    pub resolver: Arc<dyn AdapterResolver>,
    /// Market data.
    pub market: Arc<dyn MarketData>,
    /// Credential vault.
    pub vault: Arc<dyn CredentialVault>,
    /// LIVE arming gate.
    pub live: Arc<LiveGate<SqlStore>>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Id generator.
    pub ids: Arc<dyn IdGenerator>,
    /// Starting equity of USD paper accounts.
    pub paper_equity: Decimal,
    /// Starting cash of TWD paper accounts (`None`: not provisioned).
    pub paper_twd: Option<Decimal>,
}

/// Account application service.
pub struct AccountService {
    /// Collaborators.
    deps: AccountDeps,
    /// Audit writer.
    audit: AuditLog,
}

impl std::fmt::Debug for AccountService {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountService").finish_non_exhaustive()
    }
}

impl AccountService {
    /// Builds the service from `deps`.
    pub fn new(deps: AccountDeps) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&deps.clock), Arc::clone(&deps.ids)),
            deps,
        }
    }

    /// Provisions the paper accounts of `tenant_id` (TWD when configured,
    /// then USD) if missing; returns the USD one.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn ensure_paper_account(&self, tenant_id: &str) -> PortResult<Account> {
        if let Some(twd) = self.deps.paper_twd {
            self.ensure_paper(tenant_id, "TWD", twd)?;
        }
        self.ensure_paper(tenant_id, "USD", self.deps.paper_equity)
    }

    /// Provisions the `currency` paper account of `tenant_id` with
    /// `starting` equity if missing.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn ensure_paper(
        &self,
        tenant_id: &str,
        currency: &str,
        starting: Decimal,
    ) -> PortResult<Account> {
        let account_id = paper_account_id(tenant_id, currency);
        self.deps.store.transact(|uow| {
            if let Some(existing) = uow.accounts().get(&account_id) {
                return Ok(existing);
            }
            let account = Account {
                account_id: account_id.clone(),
                tenant_id: tenant_id.to_owned(),
                venue: "mock".to_owned(),
                label: if currency == "USD" {
                    "Paper trading".to_owned()
                } else {
                    format!("Paper trading ({currency}, TWSE/TPEx)")
                },
                status: AccountStatus::Connected,
                modes: vec![OrderMode::Paper, OrderMode::Shadow],
                currency: currency.to_owned(),
                created_at_ms: self.deps.clock.now_ms(),
                starting_equity: Some(starting),
                is_paper: true,
                credential_id: None,
                withdrawal_disabled: false,
            };
            uow.accounts().add(account.clone())?;
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id,
                    actor: "system",
                    action: "account.paper_provisioned",
                    entity_type: "account",
                    entity_id: &account_id,
                    account_id: Some(&account_id),
                },
                payload([("starting_equity", json!(starting.to_string()))]),
            );
            Ok(account)
        })
    }

    /// Loads `account_id` owned by the tenant of `principal`.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for missing or foreign accounts.
    pub fn get(&self, principal: &Principal, account_id: &str) -> PortResult<Account> {
        self.deps
            .store
            .read(|uow| uow.accounts().get(account_id))?
            .filter(|a| a.tenant_id == principal.tenant_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "account not found"))
    }

    /// Lists the summaries of the accounts of `principal`'s tenant.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list(&self, principal: &Principal) -> PortResult<Vec<Value>> {
        self.ensure_paper_account(&principal.tenant_id)?;
        let items = self
            .deps
            .store
            .read(|uow| uow.accounts().list_for_tenant(&principal.tenant_id))?;
        items.iter().map(|a| self.summary_of(a)).collect()
    }

    /// Returns the summary of `account_id` of `principal`.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` or a storage failure.
    pub fn summary(&self, principal: &Principal, account_id: &str) -> PortResult<Value> {
        let account = self.get(principal, account_id)?;
        self.summary_of(&account)
    }

    /// Returns the adapter of `account` in its default mode.
    fn adapter(&self, account: &Account) -> Arc<dyn TradingAdapter> {
        self.deps.resolver.resolve(account, default_mode(account))
    }

    /// Negotiates the capabilities of `account`.
    ///
    /// # Errors
    ///
    /// When the adapter cannot determine them.
    pub fn capabilities(&self, account: &Account) -> PortResult<TradingCapabilities> {
        self.adapter(account).capabilities(&account.account_id)
    }

    /// Returns the cash snapshot of paper and broker accounts, `None` for
    /// crypto venues or when the adapter cannot tell.
    fn cash_snapshot(
        &self,
        account: &Account,
        adapter: &dyn TradingAdapter,
    ) -> Option<VenueAccountSnapshot> {
        if !account.is_paper && !equities::is_broker(&account.venue) {
            return None;
        }
        adapter.account_snapshot(&account.account_id).ok()
    }

    /// Builds the contract `AccountSummary` of `account`.
    ///
    /// # Errors
    ///
    /// A storage failure or a capability failure.
    pub fn summary_of(&self, account: &Account) -> PortResult<Value> {
        let now = self.deps.clock.now_ms();
        let caps = self.capabilities(account)?;
        let mode = default_mode(account);
        let adapter = self.adapter(account);
        let health = adapter.health().unwrap_or(HealthState::Unavailable);
        let valuation = value_account(
            self.deps.store.as_ref(),
            self.deps.market.as_ref(),
            account,
            mode,
            now,
            15_000,
            None,
        )?;
        let snapshot = self.cash_snapshot(account, adapter.as_ref());
        let (mut equity, mut available) = (valuation.equity, valuation.available_margin);
        if let Some(snap) = snapshot.as_ref().filter(|_| !account.is_paper) {
            equity = Some(snap.equity);
            available = Some(snap.available_margin);
        }
        let query = OrderQuery {
            tenant_id: Some(account.tenant_id.clone()),
            account_id: Some(account.account_id.clone()),
            states: OPEN.to_vec(),
            ..OrderQuery::default()
        };
        let (open_orders, positions, arming) = self.deps.store.read(|uow| {
            (
                uow.orders().list(&query),
                uow.positions().list(None, Some(&account.account_id), false),
                uow.live_arming()
                    .get(&account.tenant_id, &account.account_id),
            )
        })?;
        let armed_until = arming
            .filter(|a| a.valid_for(account, now))
            .map(|a| a.expires_at_ms);
        let rows: Vec<Value> = positions
            .iter()
            .map(|p| {
                let mark = valuation.marks.get(&p.instrument_id).copied().flatten();
                p.to_contract(mark, now, mark.is_none())
            })
            .collect();
        Ok(json!({
            "account_id": account.account_id,
            "tenant_id": account.tenant_id,
            "venue": account.venue,
            "label": account.label,
            "status": account.status.as_str(),
            "modes": account.modes.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "equity": decimal_text(equity),
            "available_margin": decimal_text(available),
            "settled_cash": decimal_text(snapshot.as_ref().and_then(|s| s.settled_cash)),
            "unsettled_cash": decimal_text(snapshot.as_ref().and_then(|s| s.unsettled_cash)),
            "currency": account.currency,
            "positions": rows,
            "open_orders": open_orders.iter().map(|o| o.to_contract()).collect::<Vec<_>>(),
            "capabilities": caps.to_contract(),
            "health": health.as_str(),
            "stale": valuation.stale || !account.is_paper,
            "last_sync_ms": if account.is_paper { Some(now) } else { None },
            "live_armed_until_ms": armed_until,
        }))
    }

    /// Stores a new `venue` connection of `principal` labelled `label` with
    /// the vault-sealed `credentials`; the account starts
    /// PENDING_VERIFICATION without modes. Plaintext secrets are never
    /// stored, logged or echoed (the audit lists field names only).
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for an unsupported venue, a key that can
    /// withdraw, missing or forbidden fields, or broker/DEX key rules.
    pub fn connect_start(
        &self,
        principal: &Principal,
        venue: &str,
        label: &str,
        credentials: &BTreeMap<String, String>,
        withdrawal_disabled: bool,
    ) -> PortResult<Value> {
        let broker = equities::is_broker(venue);
        if !CRYPTO_VENUES.contains(&venue) && !broker {
            return Err(invalid(format!("unsupported venue '{venue}'")));
        }
        if !withdrawal_disabled {
            return Err(invalid(
                "use a key without withdrawal permission and confirm it",
            ));
        }
        if credentials.is_empty() {
            return Err(invalid("credentials are required"));
        }
        for name in credentials.keys() {
            let lower = name.to_lowercase();
            if FORBIDDEN_FIELDS.iter().any(|marker| lower.contains(marker)) {
                return Err(invalid(
                    "never provide seed phrases or main wallet keys; use a delegated agent/API key",
                ));
            }
        }
        if broker {
            validate_broker_credentials(venue, credentials)?;
        }
        if DEX_VENUES.contains(&venue)
            && !["agent_private_key", "api_private_key"]
                .iter()
                .any(|n| credentials.contains_key(*n))
        {
            return Err(invalid(format!(
                "{venue} needs a delegated agent/API key (agent_private_key or api_private_key)"
            )));
        }
        let now = self.deps.clock.now_ms();
        let suffix: String = {
            let id = self.deps.ids.new_id();
            let chars: Vec<char> = id.chars().collect();
            chars[chars.len().saturating_sub(12)..].iter().collect()
        };
        let account_id = format!("acct-{venue}-{suffix}");
        let credential_id = self.deps.ids.new_id();
        let envelope = self.deps.vault.seal(credentials)?;
        let label_text: String = label.chars().take(120).collect();
        let currency = BROKER_CURRENCY
            .iter()
            .find(|(v, _)| *v == venue)
            .map_or("USD", |(_, c)| *c);
        let account = Account {
            account_id: account_id.clone(),
            tenant_id: principal.tenant_id.clone(),
            venue: venue.to_owned(),
            label: if label_text.is_empty() {
                venue.to_owned()
            } else {
                label_text
            },
            status: AccountStatus::PendingVerification,
            modes: Vec::new(),
            currency: currency.to_owned(),
            created_at_ms: now,
            starting_equity: None,
            is_paper: false,
            credential_id: Some(credential_id.clone()),
            withdrawal_disabled: true,
        };
        let actor = principal.actor();
        self.deps.store.transact(|uow| {
            uow.accounts().add(account.clone())?;
            uow.credentials()
                .add(&credential_id, &account_id, envelope.clone());
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "credential.stored",
                    entity_type: "account",
                    entity_id: &account_id,
                    account_id: Some(&account_id),
                },
                payload([
                    ("venue", json!(venue)),
                    ("fields", json!(credentials.keys().collect::<Vec<_>>())),
                    ("withdrawal_disabled", json!(true)),
                ]),
            );
            Ok(())
        })?;
        self.summary_of(&account)
    }

    /// Verifies the connection of `account_id`: CONNECTED with LIVE when
    /// the adapter reports AVAILABLE, else TRADING_UNAVAILABLE (disarmed).
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` or a storage failure.
    pub fn verify(&self, principal: &Principal, account_id: &str) -> PortResult<Value> {
        let account = self.get(principal, account_id)?;
        if account.is_paper {
            return self.summary_of(&account);
        }
        let caps = self.capabilities(&account)?;
        let connected = caps.status == TradingStatus::Available;
        let mut updated = account.clone();
        updated.status = if connected {
            AccountStatus::Connected
        } else {
            AccountStatus::TradingUnavailable
        };
        updated.modes = if connected {
            vec![OrderMode::Live]
        } else {
            Vec::new()
        };
        let actor = principal.actor();
        self.deps.store.transact(|uow| {
            uow.accounts().save(updated.clone());
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "account.verified",
                    entity_type: "account",
                    entity_id: account_id,
                    account_id: Some(account_id),
                },
                payload([
                    ("status", json!(updated.status.as_str())),
                    ("trading", json!(caps.status.as_str())),
                ]),
            );
            if !updated.modes.contains(&OrderMode::Live) {
                self.deps
                    .live
                    .disarm(uow, &updated, "system", "verification", false)?;
            }
            Ok(())
        })?;
        self.summary_of(&updated)
    }

    /// Revokes the connection of `account_id`: deletes its envelopes,
    /// marks it DISCONNECTED and disarms it.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND`, `CONFLICT` for paper accounts, or a storage failure.
    pub fn revoke(&self, principal: &Principal, account_id: &str) -> PortResult<Value> {
        let account = self.get(principal, account_id)?;
        if account.is_paper {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                "paper account cannot be revoked",
            ));
        }
        let mut updated = account.clone();
        updated.status = AccountStatus::Disconnected;
        updated.modes = Vec::new();
        let actor = principal.actor();
        self.deps.store.transact(|uow| {
            let removed = uow.credentials().delete_for_account(account_id);
            uow.accounts().save(updated.clone());
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "credential.revoked",
                    entity_type: "account",
                    entity_id: account_id,
                    account_id: Some(account_id),
                },
                payload([("envelopes_deleted", json!(removed))]),
            );
            self.deps
                .live
                .disarm(uow, &updated, &actor, "credentials_revoked", false)
        })?;
        self.summary_of(&updated)
    }

    /// Arms manual LIVE orders on `account_id` (step-up `code`,
    /// `acknowledge_risk`, optional `duration_ms`); returns the summary.
    ///
    /// # Errors
    ///
    /// The refusals of `LiveGate::arm` (audited).
    pub fn grant_live_consent(
        &self,
        principal: &Principal,
        account_id: &str,
        code: &str,
        acknowledge_risk: bool,
        duration_ms: Option<i64>,
    ) -> PortResult<Value> {
        self.get(principal, account_id)?;
        self.deps
            .live
            .arm(principal, account_id, code, acknowledge_risk, duration_ms)?;
        self.summary(principal, account_id)
    }

    /// Disarms `account_id` (always allowed); returns the summary.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` or a storage failure.
    pub fn revoke_live_consent(
        &self,
        principal: &Principal,
        account_id: &str,
    ) -> PortResult<Value> {
        self.deps.live.revoke_arming(principal, account_id)?;
        self.summary(principal, account_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the broker account-number pattern.
    #[test]
    fn broker_account_numbers() {
        assert!(valid_broker_account("DU1234567"));
        assert!(valid_broker_account("9A95-0000000"));
        assert!(!valid_broker_account("-A12"));
        assert!(!valid_broker_account("AB"));
        assert!(!valid_broker_account(&"A".repeat(33)));
    }
}
