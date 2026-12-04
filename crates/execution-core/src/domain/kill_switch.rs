// SPDX-License-Identifier: AGPL-3.0-only
//! Kill switches: an engaged switch blocks new exposure.
//!
//! While an engaged switch covers an order, the risk check
//! `kill_switch.engaged` fails it unless it is risk-reducing. Cancelling and
//! flattening are separate, explicit options; engaging never silently
//! cancels or flattens anything.

use serde_json::{Value, json};

use crate::enums::KillSwitchScope;

/// Kill switch state for one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillSwitch {
    /// Owning tenant.
    pub tenant_id: String,
    /// GLOBAL (whole tenant), ACCOUNT or STRATEGY.
    pub scope: KillSwitchScope,
    /// Account id or strategy version/id; `None` for GLOBAL.
    pub target_id: Option<String>,
    /// Whether new exposure is blocked.
    pub engaged: bool,
    /// Engaging requested cancelling working opening orders.
    pub cancel_open_orders: bool,
    /// Engaging requested closing the positions in scope.
    pub flatten_positions: bool,
    /// Operator reason.
    pub reason: String,
    /// Who changed it.
    pub actor: String,
    /// When it changed, UTC epoch milliseconds.
    pub changed_at_ms: i64,
}

impl KillSwitch {
    /// Checks whether this switch covers an order of `account_id` with
    /// `strategy_version_id`.
    ///
    /// A released switch covers nothing. GLOBAL covers everything, ACCOUNT
    /// the orders of `target_id`, and STRATEGY the orders whose strategy
    /// version equals `target_id` or whose strategy id (the part before the
    /// last `:v`) does. The tenant is not compared.
    pub fn applies_to(&self, account_id: &str, strategy_version_id: Option<&str>) -> bool {
        if !self.engaged {
            return false;
        }
        match self.scope {
            KillSwitchScope::Global => true,
            KillSwitchScope::Account => self.target_id.as_deref() == Some(account_id),
            KillSwitchScope::Strategy => {
                let (Some(version), Some(target)) =
                    (strategy_version_id, self.target_id.as_deref())
                else {
                    return false;
                };
                let strategy = version.rsplit_once(":v").map_or(version, |(head, _)| head);
                version == target || strategy == target
            }
        }
    }

    /// Serializes to the contract `KillSwitchState`.
    pub fn to_contract(&self) -> Value {
        json!({
            "scope": self.scope.as_str(),
            "target_id": self.target_id,
            "engaged": self.engaged,
            "cancel_open_orders": self.cancel_open_orders,
            "flatten_positions": self.flatten_positions,
            "reason": self.reason,
            "actor": self.actor,
            "changed_at_ms": self.changed_at_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds an engaged switch with `scope` and `target`.
    fn switch(scope: KillSwitchScope, target: Option<&str>) -> KillSwitch {
        KillSwitch {
            tenant_id: "t1".into(),
            scope,
            target_id: target.map(str::to_owned),
            engaged: true,
            cancel_open_orders: false,
            flatten_positions: false,
            reason: "test".into(),
            actor: "user:u1".into(),
            changed_at_ms: 0,
        }
    }

    /// Matches scopes like Python `KillSwitch.applies_to`.
    #[test]
    fn scope_matching() {
        let cases = [
            (KillSwitchScope::Global, None, "a1", None, true),
            (KillSwitchScope::Account, Some("a1"), "a1", None, true),
            (KillSwitchScope::Account, Some("a2"), "a1", None, false),
            (
                KillSwitchScope::Strategy,
                Some("my-strategy"),
                "a1",
                Some("my-strategy:v3"),
                true,
            ),
            (
                KillSwitchScope::Strategy,
                Some("builtin:vwap-band"),
                "a1",
                Some("builtin:vwap-band:v1a2b3c"),
                true,
            ),
            (
                KillSwitchScope::Strategy,
                Some("s:v1"),
                "a1",
                Some("s:v1"),
                true,
            ),
            (
                KillSwitchScope::Strategy,
                Some("other"),
                "a1",
                Some("s:v1"),
                false,
            ),
            (KillSwitchScope::Strategy, Some("s"), "a1", None, false),
        ];
        for (scope, target, account, version, expected) in cases {
            assert_eq!(
                switch(scope, target).applies_to(account, version),
                expected,
                "{scope} {target:?} {version:?}"
            );
        }
        let mut released = switch(KillSwitchScope::Global, None);
        released.engaged = false;
        assert!(!released.applies_to("a1", None));
    }
}
