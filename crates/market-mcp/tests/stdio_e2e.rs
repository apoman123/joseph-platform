// SPDX-License-Identifier: MIT
//! End-to-end test: drives the `joseph-market-mcp stdio` binary with raw
//! JSON-RPC against a mock Market HTTP API.

mod support;

use serde_json::json;
use std::process::Stdio;
use support::{TOKEN, WRITE_TOOL, Wire, mock};
use tokio::{io::AsyncReadExt, process::Command};

/// Path of the compiled server binary.
const BINARY: &str = env!("CARGO_BIN_EXE_joseph-market-mcp");

/// Checks negotiation, discovery, a read, a confirmed write, and a clean
/// exit when the client closes stdin.
#[tokio::test]
async fn stdio_server_serves_a_full_session() {
    let api = mock().await;
    let mut child = Command::new(BINARY)
        .args([
            "--market-url",
            &api.origin,
            "--execution-url",
            &api.origin,
            "--allow-write",
            "stdio",
        ])
        .env("JOSEPH_MCP_USER_TOKEN", TOKEN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn server");
    let stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut wire = Wire::new(stdout, stdin);

    let init = wire.initialize(json!({"elicitation": {}})).await;
    assert_eq!(init["protocolVersion"], "2025-11-25");
    assert_eq!(init["serverInfo"]["name"], "joseph-platform");
    assert!(init["capabilities"]["tools"].is_object());
    assert!(init["capabilities"]["resources"].is_object());
    assert!(init["capabilities"]["prompts"].is_object());

    let tools = wire.call("tools/list", json!({})).await;
    // The tool surface follows the regenerated Python fixture — the same
    // source of truth tool_parity checks against — so regenerating the
    // catalog never requires editing a count literal here.
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/python-tools.json")).expect("fixture JSON");
    assert_eq!(
        tools["result"]["tools"].as_array().expect("tools").len(),
        fixture["tools"].as_array().expect("tool list").len()
    );

    let venues = wire.tool("market_get_venues", json!({})).await;
    assert_eq!(
        venues["result"]["structuredContent"],
        json!({"status": 200, "data": {"venues": [{"venue": "mock"}]}})
    );
    let text = venues["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text).expect("JSON"),
        venues["result"]["structuredContent"]
    );

    let id = wire
        .request(
            "tools/call",
            json!({"name": WRITE_TOOL, "arguments": {"path": {"script_id": "e2e"}}}),
        )
        .await;
    let ask = wire.next().await;
    assert_eq!(ask["method"], "elicitation/create");
    wire.send(&json!({"jsonrpc": "2.0", "id": ask["id"],
                      "result": {"action": "accept", "content": {"confirm": true}}}))
        .await;
    let deleted = wire.response(id).await;
    assert_eq!(deleted["result"]["structuredContent"]["status"], 204);

    let hits = api.state.hits.lock().expect("hits").clone();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .all(|hit| hit.authorization.as_deref() == Some("Bearer tenant-a-token"))
    );

    drop(wire);
    let status = tokio::time::timeout(std::time::Duration::from_secs(20), child.wait())
        .await
        .expect("server exits after stdin closes")
        .expect("exit status");
    assert!(status.success());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("read stderr");
    assert!(!stderr.contains(TOKEN), "token leaked to stderr");
}

/// Checks that stdio refuses to start without a token or with trading but
/// no write permission.
#[tokio::test]
async fn stdio_startup_is_validated() {
    let missing = Command::new(BINARY)
        .arg("stdio")
        .env_remove("JOSEPH_MCP_USER_TOKEN")
        .output()
        .await
        .expect("run server");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("JOSEPH_MCP_USER_TOKEN"));
    let trading = Command::new(BINARY)
        .args(["--allow-trading", "stdio"])
        .env("JOSEPH_MCP_USER_TOKEN", TOKEN)
        .output()
        .await
        .expect("run server");
    assert!(!trading.status.success());
    assert!(String::from_utf8_lossy(&trading.stderr).contains("--allow-write"));
    let remote = Command::new(BINARY)
        .args(["http", "--bind", "0.0.0.0:0"])
        .output()
        .await
        .expect("run server");
    assert!(!remote.status.success());
    assert!(String::from_utf8_lossy(&remote.stderr).contains("--allow-remote"));
}
