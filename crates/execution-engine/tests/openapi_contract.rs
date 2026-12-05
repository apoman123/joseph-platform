// SPDX-License-Identifier: AGPL-3.0-only
//! Contract tests against the Execution OpenAPI document
//! (`joseph-terminal/packages/contracts/openapi/execution-engine.openapi.json`,
//! exported from the Python service): every operation is routed by the
//! Rust API, and every request body model of the Rust validator has the
//! fields, required set, defaults and constraints of the Python model.

mod support;

use std::collections::BTreeMap;

use joseph_execution_engine::api::validate::{Model, Pattern, Ty, models};
use serde_json::{Value, json};
use support::{TOKEN_A, engine, repository_root, serve};

/// Loads the OpenAPI document.
fn openapi() -> Value {
    let path = repository_root()
        .join("joseph-terminal/packages/contracts/openapi/execution-engine.openapi.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Returns the pattern text of `pattern`.
fn pattern_text(pattern: Pattern) -> &'static str {
    match pattern {
        Pattern::Decimal => joseph_execution_engine::api::validate::DECIMAL_PATTERN,
        Pattern::Positive => joseph_execution_engine::api::validate::POSITIVE_PATTERN,
        Pattern::Instrument => joseph_execution_engine::api::validate::INSTRUMENT_PATTERN,
    }
}

/// Describes the Rust type `ty` as a normalized constraint object.
fn describe(ty: &Ty) -> Value {
    match ty {
        Ty::Optional(inner) => json!({"nullable": describe(inner)}),
        Ty::Str { min, max, pattern } => json!({
            "type": "string", "min": min, "max": max,
            "pattern": pattern.map(pattern_text),
        }),
        Ty::Literal(options) => json!({"enum": options}),
        Ty::Bool => json!({"type": "boolean"}),
        Ty::Int { ge, gt } => json!({"type": "integer", "ge": ge, "gt": gt}),
        Ty::Model(model) => json!({"model": model.0.iter().map(|f| f.name).collect::<Vec<_>>()}),
        Ty::List(inner, max) => json!({"list": describe(inner), "max": max}),
        Ty::StrDict => json!({"dict": "string"}),
    }
}

/// Resolves a `$ref` of `doc`.
fn deref<'a>(doc: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let name = reference.rsplit('/').next().unwrap();
            &doc["components"]["schemas"][name]
        }
        None => schema,
    }
}

/// Returns the integer value of a JSON number that may be written `0.0`.
fn int_of(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_f64)
        .map_or(Value::Null, |v| json!(v.round() as i64))
}

/// Describes the OpenAPI property `schema` like [`describe`].
fn expected(doc: &Value, schema: &Value) -> Value {
    if let Some(any) = schema.get("anyOf").and_then(Value::as_array) {
        let non_null: Vec<&Value> = any.iter().filter(|s| s["type"] != "null").collect();
        assert_eq!(non_null.len(), 1, "{schema}");
        return json!({"nullable": expected(doc, non_null[0])});
    }
    let schema = deref(doc, schema);
    if let Some(options) = schema.get("enum") {
        return json!({"enum": options});
    }
    if let Some(constant) = schema.get("const") {
        return json!({"enum": [constant]});
    }
    match schema["type"].as_str() {
        Some("string") => json!({
            "type": "string",
            "min": schema.get("minLength").cloned().unwrap_or(Value::Null),
            "max": schema.get("maxLength").cloned().unwrap_or(Value::Null),
            "pattern": schema.get("pattern").cloned().unwrap_or(Value::Null),
        }),
        Some("boolean") => json!({"type": "boolean"}),
        Some("integer") => json!({
            "type": "integer",
            "ge": int_of(schema.get("minimum")),
            "gt": int_of(schema.get("exclusiveMinimum")),
        }),
        Some("array") => json!({
            "list": expected(doc, &schema["items"]),
            "max": schema.get("maxItems").cloned().unwrap_or(Value::Null),
        }),
        Some("object") if schema.get("properties").is_some() => json!({
            "model": schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(),
        }),
        Some("object") => {
            assert_eq!(schema["additionalProperties"]["type"], "string", "{schema}");
            json!({"dict": "string"})
        }
        other => panic!("unexpected schema type {other:?}: {schema}"),
    }
}

/// Sorts every `model` field list inside `value` (field order is not part
/// of the contract).
fn sort_models(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if key == "model"
                    && let Value::Array(list) = item
                {
                    list.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                } else {
                    sort_models(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(sort_models),
        _ => {}
    }
}

/// Compares the Rust `model` with the OpenAPI component `name`, nested
/// models included.
fn compare(doc: &Value, name: &str, model: &Model, problems: &mut Vec<String>) {
    let schema = &doc["components"]["schemas"][name];
    assert!(schema.is_object(), "no component {name}");
    if schema["additionalProperties"] != json!(false) {
        problems.push(format!("{name}: extra fields are not forbidden in Python"));
    }
    let properties = schema["properties"].as_object().unwrap();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|r| r.iter().map(|v| v.as_str().unwrap()).collect())
        .unwrap_or_default();
    let mut rust_names: Vec<&str> = model.0.iter().map(|f| f.name).collect();
    let mut python_names: Vec<&str> = properties.keys().map(String::as_str).collect();
    rust_names.sort_unstable();
    python_names.sort_unstable();
    if rust_names != python_names {
        problems.push(format!("{name}: fields {rust_names:?} != {python_names:?}"));
        return;
    }
    for field in &model.0 {
        let property = &properties[field.name];
        let is_required = required.contains(&field.name);
        if is_required != field.default.is_none() {
            problems.push(format!("{name}.{}: required {is_required}", field.name));
        }
        if let (Some(default), Some(python)) = (&field.default, property.get("default"))
            && default != python
        {
            problems.push(format!(
                "{name}.{}: default {default} != {python}",
                field.name
            ));
        }
        let mut rust = describe(&field.ty);
        let mut python = expected(doc, property);
        sort_models(&mut rust);
        sort_models(&mut python);
        if rust != python {
            problems.push(format!("{name}.{}: {rust} != {python}", field.name));
        }
        let nested = match &field.ty {
            Ty::Model(m) => Some(m),
            Ty::Optional(inner) => match inner.as_ref() {
                Ty::Model(m) => Some(m),
                _ => None,
            },
            Ty::List(inner, _) => match inner.as_ref() {
                Ty::Model(m) => Some(m),
                _ => None,
            },
            _ => None,
        };
        if let Some(nested) = nested {
            let reference = match property.get("anyOf") {
                Some(any) => any
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["type"] != "null")
                    .unwrap()
                    .clone(),
                None if property["type"] == "array" => property["items"].clone(),
                None => property.clone(),
            };
            let target = reference["$ref"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap();
            compare(doc, target, nested, problems);
        }
    }
}

/// Checks every request body model against its OpenAPI component.
#[test]
fn request_models_match_the_python_schemas() {
    let doc = openapi();
    let pairs: [(&str, Model); 9] = [
        ("IntentBody", models::intent()),
        ("AmendBody", models::amend()),
        ("CloseBody", models::close()),
        ("KillSwitchBody", models::kill_switch()),
        ("LimitsBody", models::limits()),
        ("DeploymentBody", models::deployment()),
        ("LiveConsentBody", models::live_consent()),
        ("AccountLiveConsentBody", models::account_live_consent()),
        ("ConnectBody", models::connect()),
    ];
    let mut problems = Vec::new();
    for (name, model) in &pairs {
        compare(&doc, name, model, &mut problems);
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Checks that every OpenAPI operation is routed (never the router's
/// 404 or 405) and protected as in Python.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_operation_is_routed() {
    let doc = openapi();
    let test = tokio::task::spawn_blocking(engine).await.unwrap();
    let served = serve(&test.engine).await;
    let client = reqwest::Client::new();
    let mut seen: BTreeMap<String, u16> = BTreeMap::new();
    for (path, operations) in doc["paths"].as_object().unwrap() {
        for method in operations.as_object().unwrap().keys() {
            let concrete = path
                .replace("{account_id}", "acct-none")
                .replace("{order_id}", "order-none")
                .replace("{position_id}", "pos-none")
                .replace("{deployment_id}", "dep-none");
            let url = format!("{}{concrete}", served.base);
            let method = reqwest::Method::from_bytes(method.to_uppercase().as_bytes()).unwrap();
            let anonymous = client.request(method.clone(), &url).send().await.unwrap();
            let status = anonymous.status().as_u16();
            let body: Value = anonymous.json().await.unwrap_or(Value::Null);
            let public = path == "/health";
            if !public {
                assert_eq!(status, 401, "{method} {path} must authenticate: {body}");
            }
            let authorized = client
                .request(method.clone(), &url)
                .bearer_auth(TOKEN_A)
                .header("X-Joseph-Service-Token", support::SERVICE_TOKEN)
                .json(&json!({}))
                .send()
                .await
                .unwrap();
            let status = authorized.status().as_u16();
            let body: Value = authorized.json().await.unwrap_or(Value::Null);
            assert_ne!(status, 405, "{method} {path} is not routed");
            assert!(
                !(status == 404 && body["message"] == "Not Found"),
                "{method} {path} is not routed"
            );
            seen.insert(format!("{method} {path}"), status);
        }
    }
    assert_eq!(seen.len(), 29, "{seen:#?}");
    served.stop().await;
}
