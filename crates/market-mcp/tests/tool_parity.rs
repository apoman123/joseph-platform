// SPDX-License-Identifier: AGPL-3.0-only
//! Contract test: the Rust server lists exactly the Python server's tools.
//!
//! `fixtures/python-tools.json` is written by `tools/mcp_tool_catalog.py`,
//! which lists the tools of the real Python server in-process. The Rust
//! server derives its own catalog from the OpenAPI contracts; this test reads
//! its tool list over MCP and compares names, input schemas, output schemas,
//! annotations, descriptions and upstream routes.

mod support;

use joseph_market_mcp::{confirm::ConfirmationPolicy, gate::Grants};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use support::{connect, mock, shared};

/// Returns the Python fixture's tools keyed by name.
fn python_tools() -> BTreeMap<String, Value> {
    let text = include_str!("../fixtures/python-tools.json");
    let document: Value = serde_json::from_str(text).expect("fixture JSON");
    document["tools"]
        .as_array()
        .expect("tool list")
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().expect("name").to_owned(),
                tool.clone(),
            )
        })
        .collect()
}

/// Checks tool names, input and output schemas, annotations and
/// descriptions against the Python server's list.
#[tokio::test]
async fn tools_match_the_python_server() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_secs(5),
    ));
    wire.initialize(json!({})).await;
    let listed = wire.call("tools/list", json!({})).await;
    let rust: BTreeMap<String, Value> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().expect("name").to_owned(),
                tool.clone(),
            )
        })
        .collect();
    let python = python_tools();
    assert_eq!(
        rust.keys().collect::<Vec<_>>(),
        python.keys().collect::<Vec<_>>(),
        "tool names differ"
    );
    for (name, expected) in &python {
        let actual = &rust[name];
        assert!(
            name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "{name} is not a snake_case tool name"
        );
        assert_eq!(
            actual["inputSchema"], expected["inputSchema"],
            "{name} input schema"
        );
        assert_eq!(
            actual["outputSchema"], expected["outputSchema"],
            "{name} output schema"
        );
        assert_eq!(
            actual["annotations"], expected["annotations"],
            "{name} annotations"
        );
        assert_eq!(
            actual["description"], expected["description"],
            "{name} description"
        );
    }
}

/// Checks that the capability resource reports the Python routes and
/// permission classes for every tool.
#[tokio::test]
async fn routes_match_the_python_server() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_secs(5),
    ));
    wire.initialize(json!({})).await;
    let read = wire
        .call("resources/read", json!({"uri": "joseph://capabilities"}))
        .await;
    let text = read["result"]["contents"][0]["text"]
        .as_str()
        .expect("text");
    let capabilities: Value = serde_json::from_str(text).expect("JSON");
    let routes: BTreeMap<String, Value> = capabilities["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .map(|row| (row["name"].as_str().expect("name").to_owned(), row.clone()))
        .collect();
    for (name, expected) in python_tools() {
        let actual = &routes[&name];
        for field in ["service", "method", "path", "read_only", "trading"] {
            assert_eq!(actual[field], expected[field], "{name} {field}");
        }
    }
}
