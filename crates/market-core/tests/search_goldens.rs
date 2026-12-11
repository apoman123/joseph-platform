// SPDX-License-Identifier: MIT
//! Replays the Python symbol-search goldens of
//! `crates/market-engine/fixtures/v1/search-cases.json`
//! (`tools/market_search_goldens.py`): every query must rank the recorded
//! catalogue into the same ids with the same highlights.

use joseph_market_core::search::{SearchOptions, SearchRow, parse_query, search};
use serde_json::{Map, Value, json};

/// The recorded goldens.
const GOLDENS: &str = include_str!("../../market-engine/fixtures/v1/search-cases.json");

/// Checks every recorded case against the Rust ranking.
#[test]
fn rust_ranking_matches_the_python_goldens() {
    let document: Value = serde_json::from_str(GOLDENS).unwrap();
    let rows: Vec<SearchRow> = serde_json::from_value(document["catalogue"].clone()).unwrap();
    let venues: Vec<String> = serde_json::from_value(document["venue_order"].clone()).unwrap();
    let cases = document["cases"].as_array().unwrap();
    assert!(cases.len() >= 50);
    for case in cases {
        let text = case["q"].as_str().unwrap();
        let prefer: Vec<String> = case
            .get("prefer")
            .map(|value| serde_json::from_value(value.clone()).unwrap())
            .unwrap_or_default();
        let options = SearchOptions {
            venue_order: &venues,
            market_type: case.get("market_type").and_then(Value::as_str),
            prefer: &prefer,
            limit: case
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(500, |limit| usize::try_from(limit).unwrap()),
        };
        let result = search(&rows, &parse_query(text), &options);
        let ids: Vec<&str> = result
            .indices
            .iter()
            .map(|index| rows[*index].instrument_id.as_str())
            .collect();
        assert_eq!(json!(ids), case["ids"], "ids of {text:?}");
        let highlights = result.highlights.map(|found| {
            found
                .into_iter()
                .map(|(id, spans)| (id, json!(spans)))
                .collect::<Map<String, Value>>()
        });
        assert_eq!(
            json!(highlights),
            case["highlights"],
            "highlights of {text:?}"
        );
    }
}
