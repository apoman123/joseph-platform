// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Preset instrument-group definitions as data, plus the parsing of the JSON
//! group spec used by the request layer.

use serde_json::Value;

use crate::instrument::require_str;

/// How a group resolves against the live instrument list.
///
/// Static lists and filters need no runtime data; [`GroupRule::TopNByMarketCap`]
/// and [`GroupRule::IndexConstituents`] consume the optional maps the caller
/// supplies to [`crate::resolver::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupRule {
    /// A fixed list of canonical instrument ids, returned verbatim.
    StaticIds(Vec<String>),
    /// The top-N instruments by market cap; N is a runtime parameter taken
    /// from the request, capped by the preset's declared default when the
    /// request omits it.
    TopNByMarketCap { default_n: usize },
    /// The intersection of a caller-supplied index-constituent set with the
    /// live instrument list.
    IndexConstituents,
    /// Keep instruments whose asset class, market type and venue all match.
    AssetClassFilter {
        /// Accepted asset-class strings (``CRYPTO``, ``EQUITY``, ...); empty
        /// accepts any asset class.
        asset_classes: Vec<String>,
        /// Accepted market-type strings (``perp``, ``rate``, ...); empty
        /// accepts any market type.
        market_types: Vec<String>,
        /// Accepted venues (``binance``, ``twse``, ...); empty accepts any
        /// venue.
        venues: Vec<String>,
    },
}

/// One preset instrument group: identity plus the rule that resolves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupDef {
    /// Stable preset id (``crypto-majors``, ``sp500``, ...).
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// One-line description of what the group covers.
    pub description: String,
    /// How membership resolves against the live instrument list.
    pub rule: GroupRule,
}

impl GroupDef {
    /// Parses one group-spec JSON object; ``Err`` names the offending field.
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let id = require_str(v, "id", "group")?;
        let name = require_str(v, "name", "group")?;
        let description = v
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let rule = GroupRule::from_value(v.get("rule").ok_or("group field 'rule' is required")?)?;
        Ok(Self {
            id,
            name,
            description,
            rule,
        })
    }

    /// Serializes the definition back to its JSON contract object.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "rule": self.rule.to_json(),
        })
    }
}

impl GroupRule {
    /// Parses one rule JSON object; ``Err`` names the offending field.
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let kind = require_str(v, "kind", "rule")?;
        match kind.as_str() {
            "static_ids" => {
                let ids = v
                    .get("ids")
                    .and_then(Value::as_array)
                    .ok_or("static_ids rule requires an 'ids' array")?;
                let mut parsed = Vec::with_capacity(ids.len());
                for (i, item) in ids.iter().enumerate() {
                    let s = item
                        .as_str()
                        .ok_or_else(|| format!("static_ids rule 'ids'[{i}] must be a string"))?;
                    parsed.push(s.to_string());
                }
                Ok(Self::StaticIds(parsed))
            }
            "top_n_by_market_cap" => {
                let default_n = v
                    .get("default_n")
                    .and_then(Value::as_u64)
                    .ok_or("top_n_by_market_cap rule requires a 'default_n' integer")?;
                Ok(Self::TopNByMarketCap {
                    default_n: default_n as usize,
                })
            }
            "index_constituents" => Ok(Self::IndexConstituents),
            "asset_class_filter" => {
                let string_list = |field: &str| -> Result<Vec<String>, String> {
                    match v.get(field) {
                        None | Some(Value::Null) => Ok(Vec::new()),
                        Some(arr) => {
                            let arr = arr.as_array().ok_or_else(|| {
                                format!("asset_class_filter rule '{field}' must be an array")
                            })?;
                            let mut out = Vec::with_capacity(arr.len());
                            for (i, item) in arr.iter().enumerate() {
                                let s = item.as_str().ok_or_else(|| {
                                    format!(
                                        "asset_class_filter rule '{field}'[{i}] must be a string"
                                    )
                                })?;
                                out.push(s.to_string());
                            }
                            Ok(out)
                        }
                    }
                };
                Ok(Self::AssetClassFilter {
                    asset_classes: string_list("asset_classes")?,
                    market_types: string_list("market_types")?,
                    venues: string_list("venues")?,
                })
            }
            other => Err(format!("unknown rule kind {other:?}")),
        }
    }

    /// Serializes the rule back to its JSON contract object.
    pub fn to_json(&self) -> Value {
        match self {
            Self::StaticIds(ids) => serde_json::json!({ "kind": "static_ids", "ids": ids }),
            Self::TopNByMarketCap { default_n } => serde_json::json!({
                "kind": "top_n_by_market_cap",
                "default_n": default_n,
            }),
            Self::IndexConstituents => serde_json::json!({ "kind": "index_constituents" }),
            Self::AssetClassFilter {
                asset_classes,
                market_types,
                venues,
            } => serde_json::json!({
                "kind": "asset_class_filter",
                "asset_classes": asset_classes,
                "market_types": market_types,
                "venues": venues,
            }),
        }
    }
}

/// The crypto-majors preset id.
pub const CRYPTO_MAJORS: &str = "crypto-majors";
/// The crypto-top-N preset id.
pub const CRYPTO_TOP_N: &str = "crypto-top-n";
/// The S&P 500 preset id.
pub const SP_500: &str = "sp500";
/// The US-equities preset id.
pub const US_EQUITIES: &str = "us-equities";
/// The TW-equities preset id.
pub const TW_EQUITIES: &str = "tw-equities";
/// The perp-focused preset id.
pub const PERPS: &str = "perps";
/// The treasury/rates preset id.
pub const TREASURY_RATES: &str = "treasury-rates";

/// Returns every preset group definition, in declaration order.
pub fn presets() -> Vec<GroupDef> {
    vec![
        GroupDef {
            id: CRYPTO_MAJORS.to_string(),
            name: "Crypto majors".to_string(),
            description: "BTC, ETH and SOL spot on Binance — the platform's fixed majors set."
                .to_string(),
            rule: GroupRule::StaticIds(vec![
                "binance:spot:BTCUSDT".to_string(),
                "binance:spot:ETHUSDT".to_string(),
                "binance:spot:SOLUSDT".to_string(),
            ]),
        },
        GroupDef {
            id: CRYPTO_TOP_N.to_string(),
            name: "Crypto top N".to_string(),
            description: "The N largest crypto instruments by market cap; N defaults to 50 and \
                          can be overridden per request."
                .to_string(),
            rule: GroupRule::TopNByMarketCap { default_n: 50 },
        },
        GroupDef {
            id: SP_500.to_string(),
            name: "S&P 500".to_string(),
            description: "The supplied S&P 500 constituent set, intersected with the live \
                          instrument list."
                .to_string(),
            rule: GroupRule::IndexConstituents,
        },
        GroupDef {
            id: US_EQUITIES.to_string(),
            name: "US equities".to_string(),
            description: "Equities listed on the US exchanges (nasdaq, nyse, cboe).".to_string(),
            rule: GroupRule::AssetClassFilter {
                asset_classes: vec!["EQUITY".to_string()],
                market_types: vec!["stock".to_string(), "etf".to_string()],
                venues: vec!["nasdaq".to_string(), "nyse".to_string(), "cboe".to_string()],
            },
        },
        GroupDef {
            id: TW_EQUITIES.to_string(),
            name: "TW equities".to_string(),
            description: "Equities listed on the TW exchanges (twse, tpex).".to_string(),
            rule: GroupRule::AssetClassFilter {
                asset_classes: vec!["EQUITY".to_string()],
                market_types: vec!["stock".to_string(), "etf".to_string()],
                venues: vec!["twse".to_string(), "tpex".to_string()],
            },
        },
        GroupDef {
            id: PERPS.to_string(),
            name: "Perpetuals".to_string(),
            description: "Every perpetual-future instrument across all crypto venues.".to_string(),
            rule: GroupRule::AssetClassFilter {
                asset_classes: Vec::new(),
                market_types: vec!["perp".to_string()],
                venues: Vec::new(),
            },
        },
        GroupDef {
            id: TREASURY_RATES.to_string(),
            name: "Treasury rates".to_string(),
            description: "Published treasury rate series (non-tradable rate instruments)."
                .to_string(),
            rule: GroupRule::AssetClassFilter {
                asset_classes: Vec::new(),
                market_types: vec!["rate".to_string()],
                venues: vec!["treasury".to_string()],
            },
        },
    ]
}

/// Looks one preset up by id; ``None`` for an unknown id.
pub fn preset(id: &str) -> Option<GroupDef> {
    presets().into_iter().find(|g| g.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_have_unique_ids_and_round_trip_through_json() {
        let all = presets();
        let mut ids: Vec<&str> = all.iter().map(|g| g.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before, "preset ids must be unique");
        for g in &all {
            let back = GroupDef::from_value(&g.to_json()).unwrap();
            assert_eq!(&back, g);
        }
    }

    #[test]
    fn preset_lookup_finds_known_and_rejects_unknown() {
        assert_eq!(preset(SP_500).unwrap().id, SP_500);
        assert!(preset("no-such-group").is_none());
    }

    #[test]
    fn rule_parsing_rejects_unknown_kind_and_missing_fields() {
        let err = GroupRule::from_value(&json!({"kind": "vibes"})).unwrap_err();
        assert!(err.contains("unknown rule kind"), "{err}");
        let err = GroupRule::from_value(&json!({"kind": "static_ids"})).unwrap_err();
        assert!(err.contains("ids"), "{err}");
    }
}
