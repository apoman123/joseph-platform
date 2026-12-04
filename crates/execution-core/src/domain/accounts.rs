// SPDX-License-Identifier: AGPL-3.0-only
//! Accounts, negotiated trading capabilities and LIVE arming.
//!
//! All times are UTC epoch milliseconds.

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::enums::{AccountStatus, MarginMode, OrderMode, OrderType, TimeInForce, TradingStatus};
use crate::ids;

/// Default lifetime (8 hours) of an account LIVE arming, in milliseconds.
pub const LIVE_ARM_DEFAULT_MS: i64 = 8 * 3_600_000;

/// Hard ceiling (24 hours) of an arming lifetime.
pub const LIVE_ARM_CEILING_MS: i64 = 24 * 3_600_000;

/// Acknowledgement text recorded with every arming.
pub const LIVE_ARM_ACKNOWLEDGEMENT: &str =
    "Manual LIVE orders on this account use real money until the arming expires or is revoked.";

/// What a venue adapter can do for an account, negotiated at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradingCapabilities {
    /// Venue code.
    pub venue: String,
    /// Trading availability; LIVE orders need `AVAILABLE`.
    pub status: TradingStatus,
    /// Supported order types.
    pub order_types: Vec<OrderType>,
    /// Supported time-in-force values.
    pub time_in_force: Vec<TimeInForce>,
    /// Venue-native reduce-only orders.
    pub native_reduce_only: bool,
    /// Venue-held stop-loss triggers.
    pub native_stop_loss: bool,
    /// Venue-held take-profit orders.
    pub native_take_profit: bool,
    /// Venue-native one-cancels-other.
    pub native_oco: bool,
    /// Order amendment supported.
    pub amend: bool,
    /// Batch submission supported.
    pub batch: bool,
    /// `ONE_WAY` and/or `HEDGE`.
    pub position_modes: Vec<String>,
    /// Supported margin modes.
    pub margin_modes: Vec<MarginMode>,
    /// Client order ids supported.
    pub client_order_id: bool,
    /// Orders can be queried by client id.
    pub query_by_client_id: bool,
    /// Caveats shown to users.
    pub notes: Vec<String>,
    /// Exchange venues a broker (or paper account) routes securities to.
    pub tradable_venues: Vec<String>,
    /// Securities trade from cash (no leverage or margin).
    pub cash_account: bool,
    /// Securities may be sold short.
    pub short_selling: bool,
    /// Orders may carry an outside-regular-hours flag.
    pub outside_rth: bool,
    /// Intraday odd-lot orders.
    pub odd_lot: bool,
    /// DAY market orders placed while closed queue for the next open.
    pub queue_market_when_closed: bool,
    /// The account is a broker paper/simulation environment.
    pub simulation: bool,
    /// Settlement currencies of the account.
    pub currencies: Vec<String>,
}

impl TradingCapabilities {
    /// Returns capabilities of `venue` with `status` supporting every order
    /// type and time in force with native protection, amend and client-id
    /// queries, and the Python defaults for the securities flags.
    pub fn full(venue: &str, status: TradingStatus) -> Self {
        Self {
            venue: venue.to_owned(),
            status,
            order_types: OrderType::ALL.to_vec(),
            time_in_force: TimeInForce::ALL.to_vec(),
            native_reduce_only: true,
            native_stop_loss: true,
            native_take_profit: true,
            native_oco: false,
            amend: true,
            batch: false,
            position_modes: vec!["ONE_WAY".to_owned()],
            margin_modes: vec![MarginMode::Isolated, MarginMode::Cross],
            client_order_id: true,
            query_by_client_id: true,
            notes: Vec::new(),
            tradable_venues: Vec::new(),
            cash_account: false,
            short_selling: false,
            outside_rth: false,
            odd_lot: false,
            queue_market_when_closed: false,
            simulation: false,
            currencies: Vec::new(),
        }
    }

    /// Serializes to the contract `TradingCapabilities`.
    pub fn to_contract(&self) -> Value {
        json!({
            "venue": self.venue,
            "status": self.status.as_str(),
            "order_types": self.order_types.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
            "time_in_force": self.time_in_force.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
            "native_reduce_only": self.native_reduce_only,
            "native_stop_loss": self.native_stop_loss,
            "native_take_profit": self.native_take_profit,
            "native_oco": self.native_oco,
            "amend": self.amend,
            "batch": self.batch,
            "position_modes": self.position_modes,
            "margin_modes": self.margin_modes.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "client_order_id": self.client_order_id,
            "query_by_client_id": self.query_by_client_id,
            "notes": self.notes,
            "tradable_venues": self.tradable_venues,
            "cash_account": self.cash_account,
            "short_selling": self.short_selling,
            "outside_rth": self.outside_rth,
            "odd_lot": self.odd_lot,
            "queue_market_when_closed": self.queue_market_when_closed,
            "simulation": self.simulation,
            "currencies": self.currencies,
        })
    }
}

/// An account the tenant trades (paper, venue or broker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Identifier.
    pub account_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Venue or broker code (`mock` for paper accounts).
    pub venue: String,
    /// Display label.
    pub label: String,
    /// Connection status.
    pub status: AccountStatus,
    /// Order modes permitted; LIVE orders need `LIVE` here.
    pub modes: Vec<OrderMode>,
    /// Settlement currency.
    pub currency: String,
    /// Creation time.
    pub created_at_ms: i64,
    /// Paper starting equity (`None` for venue accounts).
    pub starting_equity: Option<Decimal>,
    /// True for the simulated paper accounts.
    pub is_paper: bool,
    /// Reference to the encrypted credential, if any.
    pub credential_id: Option<String>,
    /// The user attested the key cannot withdraw.
    pub withdrawal_disabled: bool,
}

/// Returns the deterministic paper account id of `tenant_id` in
/// `currency`: `acct-paper-<tenant>` for USD, else
/// `acct-<currency>-paper-<tenant>` (lower-cased currency).
pub fn paper_account_id(tenant_id: &str, currency: &str) -> String {
    if currency == "USD" {
        format!("acct-paper-{tenant_id}")
    } else {
        format!("acct-{}-paper-{tenant_id}", currency.to_lowercase())
    }
}

/// Returns the currency encoded in the paper account id `account_id`, or
/// `None` when it is not a paper account id.
pub fn paper_currency(account_id: &str) -> Option<String> {
    let (head, tenant) = account_id.split_once("-paper-")?;
    if tenant.is_empty() {
        return None;
    }
    if head == "acct" {
        return Some("USD".to_owned());
    }
    let code = head.strip_prefix("acct-")?;
    if !code.is_empty() && code.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(code.to_uppercase());
    }
    None
}

/// Hashes the scope a LIVE arming covers: tenant, account, venue,
/// credential, granting actor `granted_by` and `expires_at_ms` of
/// `account`, as `sha256:<hex>`.
pub fn live_arming_scope_hash(account: &Account, granted_by: &str, expires_at_ms: i64) -> String {
    let scope = json!({
        "tenant_id": account.tenant_id,
        "account_id": account.account_id,
        "venue": account.venue,
        "credential_id": account.credential_id,
        "granted_by": granted_by,
        "expires_at_ms": expires_at_ms,
    });
    format!("sha256:{}", ids::sha256_hex(&ids::canonical_json(&scope)))
}

/// Server-side, time-limited arming of manual LIVE orders on an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveArming {
    /// Owning tenant.
    pub tenant_id: String,
    /// Armed account.
    pub account_id: String,
    /// When it was granted.
    pub granted_at_ms: i64,
    /// When it lapses (expired from this instant on).
    pub expires_at_ms: i64,
    /// Granting actor.
    pub granted_by: String,
    /// Risk acknowledgement the actor accepted.
    pub acknowledgement: String,
    /// [`live_arming_scope_hash`] binding the record.
    pub scope_hash: String,
    /// When it was revoked, if it was.
    pub revoked_at_ms: Option<i64>,
    /// Revoking actor, if revoked.
    pub revoked_by: Option<String>,
}

impl LiveArming {
    /// Arms `account` for `granted_by` from `now_ms` for `duration_ms`.
    pub fn grant(account: &Account, granted_by: &str, now_ms: i64, duration_ms: i64) -> Self {
        let expires = now_ms + duration_ms;
        Self {
            tenant_id: account.tenant_id.clone(),
            account_id: account.account_id.clone(),
            granted_at_ms: now_ms,
            expires_at_ms: expires,
            granted_by: granted_by.to_owned(),
            acknowledgement: LIVE_ARM_ACKNOWLEDGEMENT.to_owned(),
            scope_hash: live_arming_scope_hash(account, granted_by, expires),
            revoked_at_ms: None,
            revoked_by: None,
        }
    }

    /// Describes the arming for `account` at `now_ms`: `REVOKED`, then
    /// `EXPIRED`, then `OUT_OF_SCOPE`, else `ARMED`.
    pub fn state(&self, account: &Account, now_ms: i64) -> &'static str {
        if self.revoked_at_ms.is_some() {
            return "REVOKED";
        }
        if now_ms >= self.expires_at_ms {
            return "EXPIRED";
        }
        let expected = live_arming_scope_hash(account, &self.granted_by, self.expires_at_ms);
        if account.tenant_id != self.tenant_id
            || account.account_id != self.account_id
            || expected != self.scope_hash
        {
            return "OUT_OF_SCOPE";
        }
        "ARMED"
    }

    /// Checks that the arming is `ARMED` for `account` at `now_ms`.
    pub fn valid_for(&self, account: &Account, now_ms: i64) -> bool {
        self.state(account, now_ms) == "ARMED"
    }

    /// Returns a copy revoked by `actor` at `now_ms`; an already revoked
    /// arming keeps its first revocation.
    #[must_use]
    pub fn revoke(&self, actor: &str, now_ms: i64) -> Self {
        if self.revoked_at_ms.is_some() {
            return self.clone();
        }
        Self {
            revoked_at_ms: Some(now_ms),
            revoked_by: Some(actor.to_owned()),
            ..self.clone()
        }
    }

    /// Serializes for audit payloads and storage.
    pub fn to_contract(&self) -> Value {
        json!({
            "tenant_id": self.tenant_id,
            "account_id": self.account_id,
            "granted_at_ms": self.granted_at_ms,
            "expires_at_ms": self.expires_at_ms,
            "granted_by": self.granted_by,
            "acknowledgement": self.acknowledgement,
            "scope_hash": self.scope_hash,
            "revoked_at_ms": self.revoked_at_ms,
            "revoked_by": self.revoked_by,
        })
    }
}
