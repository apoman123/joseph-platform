// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The deterministic membership resolver: group definition plus live
//! instrument list plus optional runtime data in, member ids plus the
//! caller-supplied resolution timestamp out. No I/O, no clock reads.

use std::collections::{BTreeMap, HashSet};

use serde_json::json;

use crate::groups::GroupRule;
use crate::instrument::InstrumentInfo;
use crate::request::GroupRequest;

/// Everything one resolution needs beyond the group definition itself.
///
/// All runtime data is supplied by the caller (the Python service reads the
/// registry, market-cap ranking and index constituents); the resolver stays
/// pure so results are reproducible.
#[derive(Clone, Debug)]
pub struct ResolveInput {
    /// The group being resolved.
    pub group: crate::groups::GroupDef,
    /// The live instrument list.
    pub instruments: Vec<InstrumentInfo>,
    /// Market caps keyed by instrument id or symbol, for top-N groups.
    pub market_caps: Option<BTreeMap<String, f64>>,
    /// Index-constituent ids or symbols, for the S&P 500 group.
    pub constituents: Option<Vec<String>>,
    /// Runtime top-N parameter; falls back to the preset default when absent.
    pub top_n: Option<usize>,
    /// Unix-millisecond timestamp stamped onto the resolution unchanged.
    pub resolved_at_ms: i64,
}

/// One resolved group: member ids plus the resolution metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// The preset id the group resolved from.
    pub group_id: String,
    /// The resolved member instrument ids.
    pub members: Vec<String>,
    /// The caller-supplied resolution timestamp, passed through unchanged.
    pub resolved_at_ms: i64,
    /// A snapshot of the rule as it resolved, including the effective N for
    /// top-N groups, so a stored resolution is self-describing.
    pub rule_snapshot: serde_json::Value,
}

impl Resolution {
    /// Serializes the resolution to its JSON contract object.
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "group_id": self.group_id,
            "members": self.members,
            "resolved_at_ms": self.resolved_at_ms,
            "rule": self.rule_snapshot,
        })
    }
}

/// Resolves one group against the live instrument list.
///
/// Missing runtime data (top-N without a market-cap map, S&P 500 without a
/// constituent set, a market cap that cannot be located) is an
/// ``Err(String)`` rather than a silent empty group. Member ordering is
/// deterministic: ranked output for top-N (cap descending, id ascending as
/// tie-break), sorted-ascending ids for every other rule.
pub fn resolve(input: &ResolveInput) -> Result<Resolution, String> {
    let members = match &input.group.rule {
        GroupRule::StaticIds(ids) => ids.clone(),
        GroupRule::TopNByMarketCap { default_n } => {
            let caps = input.market_caps.as_ref().ok_or_else(|| {
                format!(
                    "group '{}' (top-N by market cap) requires a market-cap map; \
                     none was supplied",
                    input.group.id
                )
            })?;
            let n = input.top_n.unwrap_or(*default_n);
            if n == 0 {
                return Err(format!(
                    "group '{}': top-N requested with N = 0",
                    input.group.id
                ));
            }
            resolve_top_n(&input.group.id, &input.instruments, caps, n)?
        }
        GroupRule::IndexConstituents => {
            let constituents = input.constituents.as_ref().ok_or_else(|| {
                format!(
                    "group '{}' (index constituents) requires a constituent set; \
                     none was supplied",
                    input.group.id
                )
            })?;
            resolve_constituents(&input.instruments, constituents)
        }
        GroupRule::AssetClassFilter {
            asset_classes,
            market_types,
            venues,
        } => resolve_filter(&input.instruments, asset_classes, market_types, venues),
    };
    Ok(Resolution {
        group_id: input.group.id.clone(),
        members,
        resolved_at_ms: input.resolved_at_ms,
        rule_snapshot: snapshot_rule(&input.group.rule, input.top_n),
    })
}

/// Convenience entry point: parses a [`GroupRequest`], resolves it and keeps
/// the typed result. Mirrors the resolver contract one level up.
pub fn resolve_request(request: &GroupRequest) -> Result<Resolution, String> {
    resolve(&request.to_resolve_input())
}

/// Ranked top-N selection: cap descending, instrument id ascending on ties.
///
/// An instrument with no located market cap is skipped; if fewer than N
/// instruments carry a cap the result is simply shorter (the caller asked for
/// a ranking, not a quota). Instruments whose cap cannot be located in either
/// the id or the symbol map are reported as an error when *no* instrument can
/// be ranked at all, so a mis-keyed cap map fails loudly instead of
/// resolving to nothing.
fn resolve_top_n(
    group_id: &str,
    instruments: &[InstrumentInfo],
    caps: &BTreeMap<String, f64>,
    n: usize,
) -> Result<Vec<String>, String> {
    let mut ranked: Vec<(f64, String)> = Vec::new();
    for inst in instruments {
        if let Some(cap) = locate_cap(caps, inst) {
            ranked.push((cap, inst.id.clone()));
        }
    }
    if ranked.is_empty() && !instruments.is_empty() {
        return Err(format!(
            "group '{group_id}': market-cap map matched none of the {} instruments; \
             check that keys use instrument ids or symbols",
            instruments.len()
        ));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.truncate(n);
    Ok(ranked.into_iter().map(|(_, id)| id).collect())
}

/// Finds an instrument's market cap by instrument id first, then by symbol.
fn locate_cap(caps: &BTreeMap<String, f64>, inst: &InstrumentInfo) -> Option<f64> {
    caps.get(&inst.id)
        .copied()
        .or_else(|| caps.get(&inst.symbol).copied())
}

/// Keeps the live instruments whose id or symbol appears in the constituent
/// set, sorted ascending; non-constituents are ignored.
fn resolve_constituents(instruments: &[InstrumentInfo], constituents: &[String]) -> Vec<String> {
    let set: HashSet<&str> = constituents.iter().map(|c| c.as_str()).collect();
    let mut members: Vec<String> = instruments
        .iter()
        .filter(|inst| set.contains(inst.id.as_str()) || set.contains(inst.symbol.as_str()))
        .map(|inst| inst.id.clone())
        .collect();
    members.sort();
    members
}

/// Keeps instruments matching every non-empty filter dimension, sorted
/// ascending. String comparison is case-insensitive on both sides.
fn resolve_filter(
    instruments: &[InstrumentInfo],
    asset_classes: &[String],
    market_types: &[String],
    venues: &[String],
) -> Vec<String> {
    let lower =
        |xs: &[String]| -> Vec<String> { xs.iter().map(|s| s.to_ascii_lowercase()).collect() };
    let (acs, mts, vns) = (lower(asset_classes), lower(market_types), lower(venues));
    let mut members: Vec<String> = instruments
        .iter()
        .filter(|inst| {
            (acs.is_empty() || acs.contains(&inst.asset_class.as_str().to_ascii_lowercase()))
                && (mts.is_empty() || mts.contains(&inst.market_type.as_str().to_ascii_lowercase()))
                && (vns.is_empty() || vns.contains(&inst.venue.to_ascii_lowercase()))
        })
        .map(|inst| inst.id.clone())
        .collect();
    members.sort();
    members
}

/// Serializes the rule with the effective top-N substituted in.
fn snapshot_rule(rule: &GroupRule, top_n: Option<usize>) -> serde_json::Value {
    match rule {
        GroupRule::TopNByMarketCap { default_n } => json!({
            "kind": "top_n_by_market_cap",
            "effective_n": top_n.unwrap_or(*default_n),
        }),
        other => other.to_json(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::{
        CRYPTO_MAJORS, CRYPTO_TOP_N, PERPS, SP_500, TREASURY_RATES, TW_EQUITIES, US_EQUITIES,
    };
    use crate::instrument::{AssetClass, MarketType};

    fn inst(id: &str, venue: &str, symbol: &str, ac: AssetClass, mt: MarketType) -> InstrumentInfo {
        InstrumentInfo {
            id: id.to_string(),
            venue: venue.to_string(),
            symbol: symbol.to_string(),
            asset_class: ac,
            market_type: mt,
        }
    }

    fn sample_instruments() -> Vec<InstrumentInfo> {
        vec![
            inst(
                "binance:spot:BTCUSDT",
                "binance",
                "BTCUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "binance:perp:BTCUSDT",
                "binance",
                "BTCUSDT",
                AssetClass::Crypto,
                MarketType::Perp,
            ),
            inst(
                "hyperliquid:perp:SOL",
                "hyperliquid",
                "SOL",
                AssetClass::Crypto,
                MarketType::Perp,
            ),
            inst(
                "nasdaq:stock:AAPL",
                "nasdaq",
                "AAPL",
                AssetClass::Equity,
                MarketType::Stock,
            ),
            inst(
                "nyse:etf:SPY",
                "nyse",
                "SPY",
                AssetClass::Equity,
                MarketType::Etf,
            ),
            inst(
                "twse:stock:2330",
                "twse",
                "2330",
                AssetClass::Equity,
                MarketType::Stock,
            ),
            inst(
                "treasury:rate:US10Y",
                "treasury",
                "US10Y",
                AssetClass::Bond,
                MarketType::Rate,
            ),
        ]
    }

    fn resolve_group(
        group_id: &str,
        instruments: Vec<InstrumentInfo>,
        caps: Option<BTreeMap<String, f64>>,
        constituents: Option<Vec<String>>,
        top_n: Option<usize>,
        resolved_at_ms: i64,
    ) -> Result<Resolution, String> {
        let group = crate::groups::preset(group_id).expect("preset must exist");
        resolve(&ResolveInput {
            group,
            instruments,
            market_caps: caps,
            constituents,
            top_n,
            resolved_at_ms,
        })
    }

    fn caps(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn static_group_returns_its_fixed_list_verbatim() {
        let res = resolve_group(CRYPTO_MAJORS, sample_instruments(), None, None, None, 7).unwrap();
        assert_eq!(
            res.members,
            vec![
                "binance:spot:BTCUSDT",
                "binance:spot:ETHUSDT",
                "binance:spot:SOLUSDT"
            ]
        );
        assert_eq!(res.resolved_at_ms, 7);
    }

    #[test]
    fn crypto_top_n_resolves_to_exactly_n_instruments() {
        // Six crypto instruments; ask for the top 3 by a hand-built cap map.
        let instruments = vec![
            inst(
                "binance:spot:BTCUSDT",
                "binance",
                "BTCUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "binance:perp:ETHUSDT",
                "binance",
                "ETHUSDT",
                AssetClass::Crypto,
                MarketType::Perp,
            ),
            inst(
                "okx:spot:SOLUSDT",
                "okx",
                "SOLUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "hyperliquid:perp:DOGE",
                "hyperliquid",
                "DOGE",
                AssetClass::Crypto,
                MarketType::Perp,
            ),
            inst(
                "bybit:spot:XRPUSDT",
                "bybit",
                "XRPUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "coinbase:spot:ADAUSDT",
                "coinbase",
                "ADAUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
        ];
        let map = caps(&[
            ("binance:spot:BTCUSDT", 100.0),
            ("okx:spot:SOLUSDT", 30.0),
            ("hyperliquid:perp:DOGE", 50.0),
            ("bybit:spot:XRPUSDT", 40.0),
            ("coinbase:spot:ADAUSDT", 10.0),
            // binance:perp:ETHUSDT deliberately missing: unrankable.
        ]);
        let res = resolve_group(CRYPTO_TOP_N, instruments, Some(map), None, Some(3), 99).unwrap();
        assert_eq!(res.members.len(), 3);
        assert_eq!(
            res.members,
            vec![
                "binance:spot:BTCUSDT",
                "hyperliquid:perp:DOGE",
                "bybit:spot:XRPUSDT"
            ]
        );
        // The rule snapshot reports the effective N, not the preset default.
        assert_eq!(res.rule_snapshot["effective_n"], serde_json::json!(3));
    }

    #[test]
    fn crypto_top_n_defaults_to_preset_n_and_breaks_ties_by_id() {
        let instruments = vec![
            inst(
                "binance:spot:BTCUSDT",
                "binance",
                "BTCUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "bybit:spot:BTCUSDT",
                "bybit",
                "BTCUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
            inst(
                "okx:spot:ETHUSDT",
                "okx",
                "ETHUSDT",
                AssetClass::Crypto,
                MarketType::Spot,
            ),
        ];
        // All three share one cap; the top-50 default keeps them all,
        // ordered by id ascending.
        let map = caps(&[
            ("binance:spot:BTCUSDT", 1.0),
            ("bybit:spot:BTCUSDT", 1.0),
            ("okx:spot:ETHUSDT", 1.0),
        ]);
        let res = resolve_group(CRYPTO_TOP_N, instruments, Some(map), None, None, 1).unwrap();
        assert_eq!(
            res.members,
            vec![
                "binance:spot:BTCUSDT",
                "bybit:spot:BTCUSDT",
                "okx:spot:ETHUSDT"
            ]
        );
        assert_eq!(res.rule_snapshot["effective_n"], serde_json::json!(50));
    }

    #[test]
    fn top_n_without_market_cap_map_is_an_error() {
        let err =
            resolve_group(CRYPTO_TOP_N, sample_instruments(), None, None, Some(5), 1).unwrap_err();
        assert!(err.contains("market-cap map"), "{err}");
    }

    #[test]
    fn top_n_with_an_unmatched_cap_map_is_an_error() {
        let map = caps(&[("not-an-instrument", 5.0)]);
        let err = resolve_group(
            CRYPTO_TOP_N,
            sample_instruments(),
            Some(map),
            None,
            Some(5),
            1,
        )
        .unwrap_err();
        assert!(err.contains("matched none"), "{err}");
    }

    #[test]
    fn sp500_resolves_against_supplied_constituents_and_ignores_the_rest() {
        let instruments = vec![
            inst(
                "nasdaq:stock:AAPL",
                "nasdaq",
                "AAPL",
                AssetClass::Equity,
                MarketType::Stock,
            ),
            inst(
                "nyse:stock:MSFT",
                "nyse",
                "MSFT",
                AssetClass::Equity,
                MarketType::Stock,
            ),
            inst(
                "nasdaq:stock:NOT_IN_INDEX",
                "nasdaq",
                "NOTININDEX",
                AssetClass::Equity,
                MarketType::Stock,
            ),
        ];
        let constituents = vec![
            "nyse:stock:MSFT".to_string(),
            "nasdaq:stock:AAPL".to_string(),
        ];
        let res = resolve_group(SP_500, instruments, None, Some(constituents), None, 5).unwrap();
        // Sorted ascending, non-constituents ignored.
        assert_eq!(res.members, vec!["nasdaq:stock:AAPL", "nyse:stock:MSFT"]);
    }

    #[test]
    fn sp500_without_constituents_is_an_error() {
        let err = resolve_group(SP_500, sample_instruments(), None, None, None, 1).unwrap_err();
        assert!(err.contains("constituent set"), "{err}");
    }

    #[test]
    fn asset_class_filter_selects_perps_across_venues() {
        let res = resolve_group(PERPS, sample_instruments(), None, None, None, 1).unwrap();
        assert_eq!(
            res.members,
            vec!["binance:perp:BTCUSDT", "hyperliquid:perp:SOL"]
        );
    }

    #[test]
    fn asset_class_filter_selects_treasury_rates() {
        let res = resolve_group(TREASURY_RATES, sample_instruments(), None, None, None, 1).unwrap();
        assert_eq!(res.members, vec!["treasury:rate:US10Y"]);
    }

    #[test]
    fn us_and_tw_equity_filters_split_by_venue() {
        let instruments = sample_instruments();
        let us = resolve_group(US_EQUITIES, instruments.clone(), None, None, None, 1).unwrap();
        assert_eq!(us.members, vec!["nasdaq:stock:AAPL", "nyse:etf:SPY"]);
        let tw = resolve_group(TW_EQUITIES, instruments, None, None, None, 1).unwrap();
        assert_eq!(tw.members, vec!["twse:stock:2330"]);
    }

    #[test]
    fn resolved_at_ms_is_stamped_through_unchanged() {
        let ts = 1_893_456_000_123_i64;
        let res = resolve_group(CRYPTO_MAJORS, sample_instruments(), None, None, None, ts).unwrap();
        assert_eq!(res.resolved_at_ms, ts);
        assert_eq!(res.to_json()["resolved_at_ms"], serde_json::json!(ts));
    }

    #[test]
    fn zero_n_top_request_is_an_error() {
        let map = caps(&[("binance:spot:BTCUSDT", 1.0)]);
        let err = resolve_group(
            CRYPTO_TOP_N,
            sample_instruments(),
            Some(map),
            None,
            Some(0),
            1,
        )
        .unwrap_err();
        assert!(err.contains("N = 0"), "{err}");
    }
}
