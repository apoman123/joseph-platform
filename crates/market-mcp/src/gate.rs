// SPDX-License-Identifier: MIT
//! Validates a tool call and checks its permissions before any request is sent.
//!
//! The checks run in the Python gateway's order: input size, input schema,
//! write scope, trade scope, terminal command classification, path
//! parameters, headers and query encoding. A call that fails any check
//! never reaches an upstream service.

use crate::{
    catalog::Operation,
    client::{ApiRequest, header_name},
    error::{ErrorKind, ToolError},
};
use reqwest::header::{HeaderMap, HeaderValue};
use rmcp::model::JsonObject;
use serde_json::Value;

/// Largest serialized tool input accepted, matching the Python gateway.
pub const MAX_INPUT_BYTES: usize = 2_000_000;
/// Terminal command families that never need trading permission.
const UI_COMMANDS: [&str; 11] = [
    "layout",
    "sync",
    "workspace",
    "theme",
    "palette",
    "drawing",
    "chart",
    "indicator",
    "python",
    "shell",
    "alerts",
];
/// Terminal command families that always need trading permission.
const TRADING_COMMANDS: [&str; 7] = [
    "trading",
    "ticket",
    "order",
    "position",
    "risk",
    "deployment",
    "account",
];
/// Headers a tool argument may never set.
const RESERVED_HEADERS: [&str; 4] = ["authorization", "cookie", "host", "x-service-token"];

/// Permissions the operator granted at launch. Read access is always granted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    /// Allows operations that change user state.
    pub write: bool,
    /// Allows operations that can alter orders, risk or trading consent.
    pub trade: bool,
}

impl Grants {
    /// Returns the granted scope names in Python's order.
    pub fn scopes(self) -> Vec<&'static str> {
        let mut scopes = vec!["read"];
        if self.write {
            scopes.push("write");
        }
        if self.trade {
            scopes.push("trade");
        }
        scopes
    }
}

/// Checks `arguments` for `operation` against the schema and `grants`, then
/// returns the upstream request they describe. Returns an invalid-params or
/// permission-denied error without contacting any service.
pub fn prepare<'a>(
    operation: &Operation,
    arguments: &'a JsonObject,
    grants: Grants,
) -> Result<ApiRequest<'a>, ToolError> {
    let instance = Value::Object(arguments.clone());
    if serde_json::to_vec(&instance).map_or(true, |bytes| bytes.len() > MAX_INPUT_BYTES) {
        return Err(invalid("Tool input exceeds two MB."));
    }
    if let Some(error) = operation.validator.iter_errors(&instance).next() {
        let pointer = error.instance_path().as_str().to_owned();
        let location = if pointer.is_empty() {
            "root".to_owned()
        } else {
            pointer.trim_start_matches('/').replace('/', ".")
        };
        return Err(invalid(format!(
            "Invalid arguments at {location}; use the published input schema."
        )));
    }
    if !operation.read_only && !grants.write {
        return Err(denied(
            "This connection is read-only. Enable write permission in the terminal's MCP settings.",
        ));
    }
    if operation.trading && !grants.trade {
        return Err(denied(
            "Trading permission is required; existing previews and live consent remain mandatory.",
        ));
    }
    let body = arguments.get("body");
    if operation.path.contains("/terminal/")
        && let Some(Value::Object(fields)) = body
    {
        check_terminal_command(fields, grants)?;
    }
    let mut path = operation.path.clone();
    if let Some(Value::Object(values)) = arguments.get("path") {
        for (key, value) in values {
            let text = python_str(value);
            if text == "." || text == ".." || text.contains(['/', '\\', '%', '\r', '\n']) {
                return Err(invalid(
                    "Path parameters must be single canonical identifiers.",
                ));
            }
            path = path.replace(&format!("{{{key}}}"), &percent_encode(&text));
        }
    }
    if path.contains(['{', '}']) {
        return Err(invalid("Required path arguments are missing."));
    }
    let mut headers = HeaderMap::new();
    if let Some(Value::Object(values)) = arguments.get("header") {
        for (key, value) in values {
            if RESERVED_HEADERS.contains(&key.to_ascii_lowercase().as_str()) {
                return Err(invalid(
                    "Authentication and routing headers cannot be overridden.",
                ));
            }
            let name = header_name(key).ok_or_else(|| invalid("Header names must be tokens."))?;
            let value = HeaderValue::from_str(&python_str(value))
                .map_err(|_| invalid("Header values must be visible ASCII."))?;
            headers.insert(name, value);
        }
    }
    let mut query = Vec::new();
    if let Some(Value::Object(values)) = arguments.get("query") {
        for (key, value) in values {
            let items = match value {
                Value::Array(items) => items.iter().collect(),
                single => vec![single],
            };
            for item in items {
                match item {
                    Value::Null => {}
                    Value::Bool(flag) => query.push((key.clone(), flag.to_string())),
                    other => query.push((key.clone(), python_str(other))),
                }
            }
        }
    }
    Ok(ApiRequest {
        service: operation.service,
        method: operation.method.clone(),
        path,
        query,
        headers,
        body: body.filter(|value| !value.is_null()),
    })
}

/// Refuses terminal browser operations that could trade unless `grants`
/// include trading, in the Python gateway's order: replay trades first,
/// then unclassified commands, then the trading command families.
fn check_terminal_command(body: &JsonObject, grants: Grants) -> Result<(), ToolError> {
    if grants.trade {
        return Ok(());
    }
    let operation = body
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let command = body.get("command_id").map(python_str).unwrap_or_default();
    if operation == "replay_trade" {
        return Err(denied(
            "Trading permission is required for replay trades; \
             they remain paper-only and pass every preview and risk gate.",
        ));
    }
    let is_command = operation == "command";
    if is_command && !in_family(&command, &UI_COMMANDS) {
        return Err(denied(
            "Trading permission is required for unclassified terminal commands.",
        ));
    }
    if in_family(&command, &TRADING_COMMANDS) {
        return Err(denied(
            "Trading permission is required for this terminal command.",
        ));
    }
    Ok(())
}

/// Returns true if `command` starts with one of `families` followed by
/// `.`, `:` or `-`.
fn in_family(command: &str, families: &[&str]) -> bool {
    families.iter().any(|family| {
        command
            .strip_prefix(family)
            .is_some_and(|rest| rest.starts_with(['.', ':', '-']))
    })
}

/// Returns `value` formatted the way Python's `str()` formats a JSON value,
/// which is how the Python gateway encodes path and header arguments.
fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// Percent-encodes every byte of `text` except RFC 3986 unreserved
/// characters, like Python's `urllib.parse.quote(text, safe="")`.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Returns an invalid-params error carrying `message`.
fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorKind::InvalidParams, message)
}

/// Returns a permission-denied error carrying `message`.
fn denied(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorKind::PermissionDenied, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, Service};
    use serde_json::json;

    /// Returns a one-operation catalog for a terminal action and an item read.
    fn catalog() -> Catalog {
        let document = json!({"paths": {
            "/v1/terminal/sessions/{session_id}/actions": {"post": {
                "parameters": [{"in": "path", "name": "session_id", "required": true, "schema": {"type": "string"}}],
                "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object"}}}},
                "responses": {"200": {}}
            }},
            "/v1/items/{id}": {"get": {
                "parameters": [
                    {"in": "path", "name": "id", "required": true, "schema": {"type": "string"}},
                    {"in": "query", "name": "tags", "schema": {"type": "array"}},
                    {"in": "header", "name": "Authorization", "schema": {"type": "string"}}
                ],
                "responses": {"200": {}}
            }}
        }});
        Catalog::from_documents(&[(Service::Market, &document)]).expect("valid")
    }

    /// Returns `value` as a JSON object.
    fn object(value: Value) -> JsonObject {
        value.as_object().cloned().expect("object")
    }

    /// Checks that browser commands cannot bypass the write and trade gates.
    #[test]
    fn browser_control_cannot_bypass_trade_and_write_gates() {
        let catalog = catalog();
        let action = catalog
            .operation("market_post_terminal_sessions_session_id_actions")
            .expect("tool");
        let write = Grants {
            write: true,
            trade: false,
        };
        for (body, grants) in [
            (
                json!({"operation": "command", "command_id": "trading.submit"}),
                write,
            ),
            (
                json!({"operation": "command", "command_id": "custom.alias"}),
                write,
            ),
            (json!({"operation": "workspace"}), Grants::default()),
        ] {
            let arguments = object(json!({"path": {"session_id": "owned"}, "body": body}));
            let error = prepare(action, &arguments, grants).expect_err("denied");
            assert_eq!(error.kind, ErrorKind::PermissionDenied);
        }
        let arguments = object(
            json!({"path": {"session_id": "owned"}, "body": {"operation": "command", "command_id": "layout.1"}}),
        );
        assert!(prepare(action, &arguments, write).is_ok());
    }

    /// Checks that replay trades need the trade grant while other
    /// operations do not, the Python gateway's replay-trade rule.
    #[test]
    fn replay_trades_need_the_trade_grant() {
        let catalog = catalog();
        let action = catalog
            .operation("market_post_terminal_sessions_session_id_actions")
            .expect("tool");
        let write = Grants {
            write: true,
            trade: false,
        };
        let replay = object(json!({
            "path": {"session_id": "owned"},
            "body": {"operation": "replay_trade", "arguments": {}},
        }));
        let error = prepare(action, &replay, write).expect_err("denied");
        assert_eq!(error.kind, ErrorKind::PermissionDenied);
        assert!(error.message.contains("replay trades"), "{}", error.message);
        // The same body passes with the trade grant.
        let trade = Grants {
            write: true,
            trade: true,
        };
        assert!(prepare(action, &replay, trade).is_ok());
        // A viewport move is not a trading operation: write scope suffices.
        let viewport = object(json!({
            "path": {"session_id": "owned"},
            "body": {"operation": "viewport", "arguments": {}},
        }));
        assert!(prepare(action, &viewport, write).is_ok());
    }

    /// Checks that dot segments, escapes and CRLF never reach a path.
    #[test]
    fn path_injection_is_rejected() {
        let catalog = catalog();
        let read = catalog.operation("market_get_items_id").expect("tool");
        for value in ["..", "foo/bar", "foo%2fbar", "foo\\bar", "bad\rheader"] {
            let arguments = object(json!({"path": {"id": value}}));
            let error = prepare(read, &arguments, Grants::default()).expect_err("rejected");
            assert_eq!(error.kind, ErrorKind::InvalidParams);
            assert!(error.message.starts_with("Path parameters"));
        }
    }

    /// Checks path encoding, list queries and reserved header refusal.
    #[test]
    fn arguments_are_encoded_like_python() {
        let catalog = catalog();
        let read = catalog.operation("market_get_items_id").expect("tool");
        let arguments =
            object(json!({"path": {"id": "a b"}, "query": {"tags": ["x", true, null, 2]}}));
        let request = prepare(read, &arguments, Grants::default()).expect("valid");
        assert_eq!(request.path, "/v1/items/a%20b");
        assert_eq!(
            request.query,
            vec![
                ("tags".to_owned(), "x".to_owned()),
                ("tags".to_owned(), "true".to_owned()),
                ("tags".to_owned(), "2".to_owned())
            ]
        );
        let arguments = object(json!({"path": {"id": "a"}, "header": {"Authorization": "x"}}));
        let error = prepare(read, &arguments, Grants::default()).expect_err("reserved");
        assert_eq!(error.kind, ErrorKind::InvalidParams);
    }

    /// Checks that schema violations name the failing location.
    #[test]
    fn schema_errors_name_the_location() {
        let catalog = catalog();
        let read = catalog.operation("market_get_items_id").expect("tool");
        let error = prepare(read, &object(json!({"path": {"id": 5}})), Grants::default())
            .expect_err("invalid");
        assert_eq!(
            error.message,
            "Invalid arguments at path.id; use the published input schema."
        );
        let error = prepare(read, &object(json!({})), Grants::default()).expect_err("missing");
        assert!(error.message.contains("at root"));
    }
}
