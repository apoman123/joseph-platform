// SPDX-License-Identifier: MIT
//! Instrument-group request and response models and their rules, a port of
//! the Python Market service's `joseph/instrument_groups/models.py` with
//! the same limits, order of checks and messages.
//!
//! The models follow the watchlist conventions (`crate::watchlists`):
//! request bodies refuse unknown fields, normalization applies the limits
//! with the messages the API repeats verbatim, and saved rows carry a
//! `revision` that grows by one on every change. Preset metadata and rule
//! snapshots come from the `joseph-instrument-groups` crate, never from
//! local copies.

use crate::api::error::V1Error;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt::Write as _};

/// Longest group name, in characters.
pub const MAX_NAME: usize = 64;
/// Longest group description, in characters.
pub const MAX_DESCRIPTION: usize = 200;
/// Most instruments of one user group.
pub const MAX_INSTRUMENTS: usize = 1000;
/// Most user groups of one user.
pub const MAX_USER_GROUPS: i64 = 50;
/// How a refusal describes the instrument IDs it expects.
const INSTRUMENT_EXAMPLE: &str = "an instrument id such as binance:perp:BTCUSDT";

/// Body of `POST /v1/instrument-groups` and its `PUT` (`UserGroupInput`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UserGroupInput {
    /// Group name, 1 to 64 characters.
    pub name: String,
    /// Free text; None keeps the stored one on a `PUT`.
    #[serde(default)]
    pub description: Option<String>,
    /// Preset the group mirrors, or None for an explicit set.
    #[serde(default)]
    pub preset_id: Option<String>,
    /// Explicit member IDs; exactly one of this list or `preset_id` is
    /// required, and None keeps the stored source on a `PUT`.
    #[serde(default)]
    pub instrument_ids: Option<Vec<String>>,
    /// On `PUT`, the revision the change was made from; a newer stored
    /// revision answers 409.
    #[serde(default)]
    pub revision: Option<i64>,
}

/// A saved user group (`UserGroup`), serialized in the Python field order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct UserGroup {
    /// `ug_` and 16 hexadecimal digits.
    pub group_id: String,
    /// Group name.
    pub name: String,
    /// Free text; empty when unset.
    pub description: String,
    /// Preset the group mirrors, or None.
    pub preset_id: Option<String>,
    /// Explicit members in order; empty for a preset reference.
    pub instrument_ids: Vec<String>,
    /// Grows by one on every change.
    pub revision: i64,
    /// Creation time.
    pub created_at_ms: i64,
    /// Time of the last change.
    pub updated_at_ms: i64,
}

/// One preset group as listed by the API (`PresetSummary`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PresetSummary {
    /// Stable preset ID such as `crypto-top-n`.
    pub group_id: String,
    /// Human-readable name.
    pub name: String,
    /// One line on what the group covers.
    pub description: String,
    /// How membership resolves (`static_ids`, `top_n_by_market_cap`,
    /// `index_constituents` or `asset_class_filter`).
    pub rule_kind: String,
}

/// One resolved group (`ResolvedGroup`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ResolvedGroup {
    /// The group the members were resolved for.
    pub group_id: String,
    /// Resolved instrument IDs in the resolver's order.
    pub members: Vec<String>,
    /// When the membership was resolved, UTC epoch milliseconds; a cached
    /// answer keeps its own stamp.
    pub resolved_at_ms: i64,
    /// The rule snapshot as it resolved, straight from the resolver.
    pub rule: serde_json::Value,
}

/// Returns whether `text` is a canonical instrument ID (the contract
/// `InstrumentId` pattern of the Python models).
pub fn valid_instrument_id(text: &str) -> bool {
    crate::scripts::models::valid_instrument_id(text)
}

/// Strips `name` and checks its length; returns the stripped name.
pub fn normalize_name(name: &str) -> Result<String, V1Error> {
    let name = name.trim();
    if !(1..=MAX_NAME).contains(&name.chars().count()) {
        return Err(V1Error::validation(format!(
            "name must have 1 to {MAX_NAME} characters"
        )));
    }
    Ok(name.to_owned())
}

/// Strips `description` and checks its length; returns the stripped text.
pub fn normalize_description(description: &str) -> Result<String, V1Error> {
    let description = description.trim();
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(V1Error::validation(format!(
            "description must have at most {MAX_DESCRIPTION} characters"
        )));
    }
    Ok(description.to_owned())
}

/// Checks the membership source of a user group in the Python order:
/// exactly one source is required — a preset reference or an explicit ID
/// list. IDs are checked against the contract `InstrumentId` pattern and
/// must not repeat. Returns the trimmed preset ID (or None) and the
/// validated IDs in order.
pub fn normalize_source(
    preset_id: Option<&str>,
    instrument_ids: &[String],
) -> Result<(Option<String>, Vec<String>), V1Error> {
    let preset = preset_id
        .map(str::trim)
        .filter(|preset| !preset.is_empty())
        .map(str::to_owned);
    if preset.is_some() && !instrument_ids.is_empty() {
        return Err(V1Error::validation(
            "a group takes a preset_id or instrument_ids, not both",
        ));
    }
    if instrument_ids.len() > MAX_INSTRUMENTS {
        return Err(V1Error::validation(format!(
            "a group holds at most {MAX_INSTRUMENTS} instruments"
        )));
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for (index, item) in instrument_ids.iter().enumerate() {
        if !valid_instrument_id(item) {
            return Err(V1Error::validation(format!(
                "instrument_ids[{index}] is not {INSTRUMENT_EXAMPLE}"
            )));
        }
        if !seen.insert(item) {
            return Err(V1Error::validation(format!("{item} is listed twice")));
        }
    }
    if preset.is_none() && instrument_ids.is_empty() {
        return Err(V1Error::validation(
            "a group needs a preset_id or instrument_ids",
        ));
    }
    Ok((preset, instrument_ids.to_vec()))
}

/// Draws a new user-group ID: `ug_` and 16 random lowercase hex digits.
pub fn new_user_group_id() -> String {
    let mut bytes = [0u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes.iter().fold(String::from("ug_"), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the message of the refusal of `result`.
    fn refusal(result: Result<impl std::fmt::Debug, V1Error>) -> String {
        result.unwrap_err().message().to_owned()
    }

    /// Checks names with the Python messages.
    #[test]
    fn checks_names_like_python() {
        assert_eq!(normalize_name("  My group  ").unwrap(), "My group");
        assert_eq!(
            refusal(normalize_name("   ")),
            "name must have 1 to 64 characters"
        );
        assert_eq!(
            refusal(normalize_name(&"x".repeat(65))),
            "name must have 1 to 64 characters"
        );
        assert_eq!(normalize_name(&"x".repeat(64)).unwrap().len(), 64);
    }

    /// Checks descriptions with the Python messages.
    #[test]
    fn checks_descriptions_like_python() {
        assert_eq!(normalize_description("  d  ").unwrap(), "d");
        assert_eq!(
            refusal(normalize_description(&"d".repeat(201))),
            "description must have at most 200 characters"
        );
        assert_eq!(normalize_description(&"d".repeat(200)).unwrap().len(), 200);
    }

    /// Applies the source rules in the Python order with their messages.
    #[test]
    fn checks_sources_like_python() {
        let btc = "mock:perp:BTCUSD".to_owned();
        assert_eq!(
            refusal(normalize_source(None, &[])),
            "a group needs a preset_id or instrument_ids"
        );
        assert_eq!(
            refusal(normalize_source(Some("perps"), std::slice::from_ref(&btc))),
            "a group takes a preset_id or instrument_ids, not both"
        );
        assert_eq!(
            refusal(normalize_source(None, &["BTCUSDT".to_owned()])),
            "instrument_ids[0] is not an instrument id such as binance:perp:BTCUSDT"
        );
        assert_eq!(
            refusal(normalize_source(None, &[btc.clone(), btc.clone()])),
            "mock:perp:BTCUSD is listed twice"
        );
        let many: Vec<String> = (0..1001)
            .map(|i| format!("binance:perp:C{i}USDT"))
            .collect();
        assert_eq!(
            refusal(normalize_source(None, &many)),
            "a group holds at most 1000 instruments"
        );
        // An empty preset text is no source at all.
        assert_eq!(
            refusal(normalize_source(Some("  "), &[])),
            "a group needs a preset_id or instrument_ids"
        );
        // A preset with an empty id list is a preset reference.
        let (preset, ids) = normalize_source(Some("  perps  "), &[]).unwrap();
        assert_eq!(preset.as_deref(), Some("perps"));
        assert!(ids.is_empty());
        // Explicit ids keep their order.
        let (preset, ids) =
            normalize_source(None, &[btc.clone(), "mock:perp:ETHUSD".to_owned()]).unwrap();
        assert_eq!(preset, None);
        assert_eq!(ids, [btc, "mock:perp:ETHUSD".to_owned()]);
    }

    /// Draws IDs of the contract form.
    #[test]
    fn draws_contract_ids() {
        let id = new_user_group_id();
        assert_eq!(id.len(), 19);
        assert!(id.starts_with("ug_"));
        assert!(id[3..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(id, new_user_group_id());
    }

    /// Refuses unknown body fields like the Python strict model.
    #[test]
    fn refuses_unknown_fields() {
        let parsed: Result<UserGroupInput, _> = serde_json::from_str(r#"{"name": "L", "x": 1}"#);
        assert!(parsed.is_err());
        let parsed: UserGroupInput =
            serde_json::from_str(r#"{"name": "L", "preset_id": null}"#).unwrap();
        assert_eq!(parsed.preset_id, None);
        assert_eq!(parsed.revision, None);
    }
}
