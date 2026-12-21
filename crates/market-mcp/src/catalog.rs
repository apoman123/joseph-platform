// SPDX-License-Identifier: MIT
//! Derives the MCP tool catalog from the Market and Execution OpenAPI contracts.
//!
//! The rules are a line-for-line port of the Python server's
//! `joseph.mcp.catalog.operations`, so both servers expose the same tool
//! names, input schemas, output schemas and side-effect annotations for the
//! same API documents. Every `/v1/` user operation becomes one tool except
//! MCP credential issuance, which never becomes an agent capability.

use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt, sync::Arc};
use thiserror::Error;

/// The Market OpenAPI document the bundled catalog derives from.
const MARKET_OPENAPI: &str = include_str!("../contracts/market-openapi.json");
/// The Execution OpenAPI document the bundled catalog derives from.
const EXECUTION_OPENAPI: &str = include_str!("../contracts/execution-openapi.json");
/// HTTP methods that become tools; `head`, `options` and `trace` never do.
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];
/// POST path suffixes that only calculate or dry-run and change no state.
const READ_POST_SUFFIXES: [&str; 5] = [
    "/validate",
    "/preview",
    "/close-preview",
    "/run",
    "/tearsheet",
];
/// Longest tool name the MCP specification and common clients accept.
const MAX_NAME_LEN: usize = 64;

/// Explains why a catalog could not be derived from API documents.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// A bundled or supplied OpenAPI document is not valid JSON.
    #[error("OpenAPI document for {service} is not valid JSON: {source}")]
    Json {
        /// Service whose document failed to parse.
        service: Service,
        /// Underlying parse error.
        source: serde_json::Error,
    },
    /// A success status key in `responses` is not a number.
    #[error("{tool}: response status {status} is not numeric")]
    Status {
        /// Tool whose operation declared the status.
        tool: String,
        /// The offending status key.
        status: String,
    },
    /// Two operations map to the same tool name.
    #[error("{0} is derived from more than one operation")]
    DuplicateName(String),
    /// A derived input schema is not a valid JSON Schema.
    #[error("{tool}: invalid input schema: {message}")]
    Schema {
        /// Tool whose schema failed to compile.
        tool: String,
        /// Compiler explanation.
        message: String,
    },
}

/// Upstream service that owns an operation. The origin is fixed at launch,
/// never chosen by a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    /// The Market API: data, scripts, alerts, notifications and terminal control.
    Market,
    /// The Execution API: accounts, orders, positions, risk and deployments.
    Execution,
}

impl Service {
    /// Returns the lowercase prefix used in tool names and capability listings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Market => "market",
            Self::Execution => "execution",
        }
    }
}

impl fmt::Display for Service {
    /// Writes the lowercase service prefix to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One allowlisted API action exposed as an MCP tool.
pub struct Operation {
    /// Public tool name, description, schemas and side-effect hints.
    pub tool: Tool,
    /// Service whose fixed origin receives the request.
    pub service: Service,
    /// Upper-case HTTP method, fixed by the contract.
    pub method: reqwest::Method,
    /// Path template with `{name}` placeholders for path parameters.
    pub path: String,
    /// Whether the operation is a query or an explicit dry run.
    pub read_only: bool,
    /// Whether the operation can alter orders, risk or trading consent.
    pub trading: bool,
    /// Compiled Draft 2020-12 validator for the tool's input schema.
    pub validator: jsonschema::Validator,
}

impl fmt::Debug for Operation {
    /// Writes the tool name and route of the operation to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operation")
            .field("name", &self.tool.name)
            .field("service", &self.service)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("read_only", &self.read_only)
            .field("trading", &self.trading)
            .finish_non_exhaustive()
    }
}

/// Every tool the server lists, keyed by tool name.
#[derive(Debug)]
pub struct Catalog {
    /// Operations sorted by tool name.
    operations: BTreeMap<String, Operation>,
}

impl Catalog {
    /// Returns the catalog derived from the API contracts compiled into this
    /// crate, or an error if a bundled document is malformed.
    pub fn bundled() -> Result<Self, CatalogError> {
        let market = parse(Service::Market, MARKET_OPENAPI)?;
        let execution = parse(Service::Execution, EXECUTION_OPENAPI)?;
        Self::from_documents(&[(Service::Market, &market), (Service::Execution, &execution)])
    }

    /// Derives a catalog from trusted `documents`, one OpenAPI document per
    /// service. Returns an error for duplicate names, non-numeric success
    /// statuses or schemas that cannot be compiled.
    pub fn from_documents(documents: &[(Service, &Value)]) -> Result<Self, CatalogError> {
        let mut operations = BTreeMap::new();
        for (service, document) in documents {
            for operation in operations_for(*service, document)? {
                let name = operation.tool.name.to_string();
                if operations.insert(name.clone(), operation).is_some() {
                    return Err(CatalogError::DuplicateName(name));
                }
            }
        }
        Ok(Self { operations })
    }

    /// Returns the operation published as tool `name`, if any.
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations.get(name)
    }

    /// Returns every operation in tool-name order.
    pub fn operations(&self) -> impl Iterator<Item = &Operation> {
        self.operations.values()
    }

    /// Returns the tool definitions in tool-name order.
    pub fn tools(&self) -> Vec<Tool> {
        self.operations
            .values()
            .map(|row| row.tool.clone())
            .collect()
    }

    /// Returns the number of tools.
    pub fn len(&self) -> usize {
        self.operations.len()
    }

    /// Returns true when no operation became a tool.
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }
}

/// Parses the bundled OpenAPI `text` for `service`.
fn parse(service: Service, text: &str) -> Result<Value, CatalogError> {
    serde_json::from_str(text).map_err(|source| CatalogError::Json { service, source })
}

/// Derives the operations of one `service` from its OpenAPI `document`,
/// skipping non-`/v1/` routes and MCP credential issuance.
fn operations_for(service: Service, document: &Value) -> Result<Vec<Operation>, CatalogError> {
    let empty = Map::new();
    let components = document
        .pointer("/components/schemas")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let paths = document
        .get("paths")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut result = Vec::new();
    for (path, methods) in paths {
        if !path.starts_with("/v1/") || path.starts_with("/v1/mcp/connections") {
            continue;
        }
        let Some(methods) = methods.as_object() else {
            continue;
        };
        for (method, definition) in methods {
            if !METHODS.contains(&method.as_str()) {
                continue;
            }
            result.push(operation(service, path, method, definition, components)?);
        }
    }
    Ok(result)
}

/// Builds the tool for `method` on `path` from its OpenAPI `definition`,
/// resolving `$ref`s against `components`.
fn operation(
    service: Service,
    path: &str,
    method: &str,
    definition: &Value,
    components: &Map<String, Value>,
) -> Result<Operation, CatalogError> {
    let name = tool_name(service, method, path);
    let input = input_schema(definition, components);
    let read_only = (method == "get"
        || (method == "post" && READ_POST_SUFFIXES.iter().any(|end| path.ends_with(end))))
        && !(path.contains("/terminal/") && path.ends_with("/actions"));
    let trading = service == Service::Execution && !read_only;
    let mut description = definition
        .get("description")
        .or_else(|| definition.get("summary"))
        .and_then(Value::as_str)
        .unwrap_or("Joseph user operation")
        .split("\n\n")
        .next()
        .unwrap_or_default()
        .to_owned();
    if !read_only {
        description
            .push_str(" Changes user state; requires an explicitly write-enabled MCP connection.");
    }
    if trading {
        description.push_str(
            " Requires trading permission and all existing preview, account, consent and live-mode gates.",
        );
    }
    let output = output_schema(&name, definition, components)?;
    let validator = jsonschema::draft202012::options()
        .should_validate_formats(false)
        .build(&Value::Object(input.clone()))
        .map_err(|error| CatalogError::Schema {
            tool: name.clone(),
            message: error.to_string(),
        })?;
    let annotations = ToolAnnotations::new()
        .read_only(read_only)
        .destructive(!read_only)
        .idempotent(matches!(method, "get" | "put" | "delete"))
        .open_world(true);
    let tool = Tool::new(name, description, Arc::new(input))
        .with_raw_output_schema(Arc::new(output))
        .with_annotations(annotations);
    Ok(Operation {
        tool,
        service,
        method: reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
            .unwrap_or(reqwest::Method::GET),
        path: path.to_owned(),
        read_only,
        trading,
        validator,
    })
}

/// Returns the stable tool name `{service}_{method}_{path}` with every
/// non-alphanumeric run replaced by `_`, shortened with a SHA-256 suffix
/// when it exceeds 64 characters.
pub fn tool_name(service: Service, method: &str, path: &str) -> String {
    let mut suffix = String::new();
    let mut separator = false;
    for character in path.strip_prefix("/v1/").unwrap_or(path).chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !suffix.is_empty() {
                suffix.push('_');
            }
            separator = false;
            suffix.push(character);
        } else {
            separator = true;
        }
    }
    let raw = format!("{service}_{method}_{suffix}");
    if raw.len() <= MAX_NAME_LEN {
        return raw;
    }
    let digest = Sha256::digest(raw.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}_{}", &raw[..51], &hex[..12])
}

/// Builds the `{path, query, header, body}` input schema of an operation
/// `definition`, with the reachable `components` copied into `$defs`.
fn input_schema(definition: &Value, components: &Map<String, Value>) -> JsonObject {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let parameters = definition
        .get("parameters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for location in ["path", "query", "header"] {
        let here: Vec<&Value> = parameters
            .iter()
            .filter(|row| row.get("in").and_then(Value::as_str) == Some(location))
            .collect();
        if here.is_empty() {
            continue;
        }
        let mut fields = Map::new();
        let mut needed = Vec::new();
        for parameter in &here {
            let name = parameter
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let schema = parameter
                .get("schema")
                .cloned()
                .unwrap_or_else(|| json!({}));
            fields.insert(name.to_owned(), rewrite_refs(&schema));
            if parameter
                .get("required")
                .is_some_and(|value| value.as_bool() == Some(true))
            {
                needed.push(Value::from(name));
            }
        }
        let mut nested = Map::new();
        nested.insert("type".into(), "object".into());
        nested.insert("additionalProperties".into(), false.into());
        nested.insert("properties".into(), Value::Object(fields));
        if !needed.is_empty() {
            nested.insert("required".into(), Value::Array(needed));
            required.push(Value::from(location));
        }
        properties.insert(location.into(), Value::Object(nested));
    }
    let request = definition.get("requestBody");
    if let Some(body) = request.and_then(|row| row.pointer("/content/application~1json/schema")) {
        properties.insert("body".into(), rewrite_refs(body));
        if request
            .and_then(|row| row.get("required"))
            .is_some_and(|value| value.as_bool() == Some(true))
        {
            required.push("body".into());
        }
    }
    let mut schema = Map::new();
    schema.insert("type".into(), "object".into());
    schema.insert("additionalProperties".into(), false.into());
    schema.insert("properties".into(), Value::Object(properties));
    schema.insert("required".into(), Value::Array(required));
    with_definitions(schema, components)
}

/// Builds the `{status, data}` output schema for the 2xx responses of an
/// operation `definition` of tool `name`, resolving `components`.
fn output_schema(
    name: &str,
    definition: &Value,
    components: &Map<String, Value>,
) -> Result<JsonObject, CatalogError> {
    let mut statuses = Vec::new();
    let mut outputs = Vec::new();
    if let Some(responses) = definition.get("responses").and_then(Value::as_object) {
        for (status, response) in responses {
            if !status.starts_with('2') {
                continue;
            }
            let code: u16 = status.parse().map_err(|_| CatalogError::Status {
                tool: name.to_owned(),
                status: status.clone(),
            })?;
            statuses.push(Value::from(code));
            outputs.push(
                response
                    .pointer("/content/application~1json/schema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "null"})),
            );
        }
    }
    let output = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["status", "data"],
        "properties": {
            "status": {"type": "integer", "enum": statuses},
            "data": {"anyOf": outputs},
        },
    });
    let Value::Object(output) = rewrite_refs(&output) else {
        unreachable!("rewrite_refs preserves the object root");
    };
    Ok(with_definitions(output, components))
}

/// Returns a copy of `value` whose OpenAPI component references
/// (`#/components/schemas/X`) point at local `$defs` instead.
fn rewrite_refs(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| {
                    let item = match (key.as_str(), item) {
                        ("$ref", Value::String(reference)) => {
                            Value::String(reference.replace("#/components/schemas/", "#/$defs/"))
                        }
                        _ => rewrite_refs(item),
                    };
                    (key.clone(), item)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(rewrite_refs).collect()),
        other => other.clone(),
    }
}

/// Appends to `found` every local `$defs` name referenced inside `value`.
fn references(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref")
                && let Some(name) = reference.strip_prefix("#/$defs/")
            {
                found.push(name.to_owned());
            }
            for child in map.values() {
                references(child, found);
            }
        }
        Value::Array(items) => {
            for child in items {
                references(child, found);
            }
        }
        _ => {}
    }
}

/// Adds to `schema` a `$defs` object holding exactly the `components`
/// reachable from it, so each tool schema stands alone.
fn with_definitions(mut schema: JsonObject, components: &Map<String, Value>) -> JsonObject {
    let mut pending = Vec::new();
    for value in schema.values() {
        references(value, &mut pending);
    }
    let mut definitions = Map::new();
    while let Some(name) = pending.pop() {
        if definitions.contains_key(&name) {
            continue;
        }
        if let Some(component) = components.get(&name) {
            let rewritten = rewrite_refs(component);
            references(&rewritten, &mut pending);
            definitions.insert(name, rewritten);
        }
    }
    if !definitions.is_empty() {
        schema.insert("$defs".into(), Value::Object(definitions));
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that names collapse separator runs and drop edge separators.
    #[test]
    fn names_follow_python_rules() {
        assert_eq!(
            tool_name(Service::Market, "get", "/v1/scripts/{script_id}/versions"),
            "market_get_scripts_script_id_versions"
        );
        assert_eq!(
            tool_name(Service::Execution, "post", "/v1/orders/"),
            "execution_post_orders"
        );
    }

    /// Checks that long names are cut to 64 characters with a digest suffix.
    #[test]
    fn long_names_are_hashed() {
        let name = tool_name(
            Service::Market,
            "post",
            "/v1/a/very/long/path/that/keeps/going/and/going/beyond/the/limit/of/tools",
        );
        assert_eq!(name.len(), 64);
        assert!(name.starts_with("market_post_a_very_long_path_that_keeps_going_and_g"));
    }

    /// Checks coverage, credential exclusion and the scan side-effect class.
    #[test]
    fn catalog_covers_user_operations_and_excludes_credentials() {
        let document = json!({
            "paths": {
                "/v1/items": {"get": {"responses": {"200": {"content": {"application/json": {"schema": {"type": "object"}}}}}}},
                "/v1/scripts/{script_id}/scan": {"post": {"responses": {"202": {"content": {"application/json": {"schema": {"type": "object"}}}}}}},
                "/v1/mcp/connections": {"post": {}},
                "/internal/signals": {"post": {}},
            }
        });
        let catalog = Catalog::from_documents(&[(Service::Market, &document)]).expect("valid");
        assert_eq!(catalog.len(), 2);
        let scan = catalog
            .operation("market_post_scripts_script_id_scan")
            .expect("scan tool");
        assert!(!scan.read_only);
        assert!(scan.tool.output_schema.is_some());
    }

    /// Checks that `$ref`s become `$defs` with only reachable components.
    #[test]
    fn definitions_are_reachable_only() {
        let document = json!({
            "paths": {"/v1/items": {"post": {
                "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/A"}}}},
                "responses": {"204": {}}
            }}},
            "components": {"schemas": {
                "A": {"properties": {"b": {"$ref": "#/components/schemas/B"}}},
                "B": {"type": "string"},
                "C": {"type": "integer"}
            }}
        });
        let catalog = Catalog::from_documents(&[(Service::Market, &document)]).expect("valid");
        let tool = &catalog.operation("market_post_items").expect("tool").tool;
        let definitions = tool.input_schema["$defs"].as_object().expect("defs");
        assert_eq!(definitions.len(), 2);
        assert_eq!(tool.input_schema["required"], json!(["body"]));
        assert_eq!(
            tool.output_schema.as_ref().expect("output")["properties"]["data"],
            json!({"anyOf": [{"type": "null"}]})
        );
    }
}
