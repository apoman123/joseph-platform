// SPDX-License-Identifier: AGPL-3.0-only
//! Cross-language vault vectors: envelopes sealed by the Python
//! `AesGcmVault` (`fixtures/vault-vectors.json`, written by
//! `tools/execution_store_compat.py vault-vectors`) open in Rust; with the
//! Python inputs fixed, Rust seals byte-identical envelopes; and, with a
//! Python environment, the Python vault opens Rust envelopes.

mod support;

use std::collections::BTreeMap;

use joseph_execution_core::ports::CredentialVault;
use joseph_execution_engine::redact;
use joseph_execution_engine::vault::{AesGcmVault, DEFAULT_KEY_ID, SealInputs};
use serde_json::{Value, json};
use support::{TempDir, python, run_python, test_vault};

/// Python-sealed envelopes.
const VECTORS: &str = include_str!("fixtures/vault-vectors.json");

/// Returns the string map of a JSON object `value`.
fn strings(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

/// Decodes the hex `text`.
fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// Opens every Python envelope, including one sealed under another key id.
#[test]
fn rust_opens_python_envelopes() {
    let data: Value = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(
        hex(data["master_key_hex"].as_str().unwrap()),
        vec![b'k'; 32]
    );
    let vault = test_vault();
    let vectors = data["vectors"].as_array().unwrap();
    assert!(vectors.len() >= 6);
    for vector in vectors {
        let opened = vault.open(&strings(&vector["envelope"])).unwrap();
        assert_eq!(opened, strings(&vector["fields"]));
    }
}

/// Seals with the Python data keys and nonces and compares the envelopes
/// byte for byte.
#[test]
fn rust_seals_byte_identical_envelopes() {
    let data: Value = serde_json::from_str(VECTORS).unwrap();
    let vault = test_vault();
    let mut fixed = 0;
    for vector in data["vectors"].as_array().unwrap() {
        let Some(key) = vector.get("data_key").and_then(Value::as_str) else {
            continue;
        };
        let inputs = SealInputs {
            data_key: hex(key).try_into().unwrap(),
            nonce: hex(vector["nonce"].as_str().unwrap()).try_into().unwrap(),
            wrap_nonce: hex(vector["wrap_nonce"].as_str().unwrap())
                .try_into()
                .unwrap(),
        };
        let sealed = vault
            .seal_with(&strings(&vector["fields"]), &inputs)
            .unwrap();
        assert_eq!(sealed, strings(&vector["envelope"]));
        fixed += 1;
    }
    assert_eq!(fixed, 2);
}

/// Checks that a wrong master key fails like tampering and that opened
/// secrets are registered for redaction.
#[test]
fn failures_are_opaque_and_secrets_redacted() {
    let data: Value = serde_json::from_str(VECTORS).unwrap();
    let envelope = strings(&data["vectors"][0]["envelope"]);
    let wrong = AesGcmVault::new(&[b'w'; 32], DEFAULT_KEY_ID).unwrap();
    let err = wrong.open(&envelope).unwrap_err();
    assert_eq!(err.code.as_str(), "FORBIDDEN");
    assert_eq!(err.message, "credential envelope failed authentication");
    let opened = test_vault().open(&envelope).unwrap();
    let secret = opened["api_secret"].clone();
    assert_eq!(redact::redact(&format!("leak {secret}")), "leak [REDACTED]");
}

/// Lets the Python vault open envelopes Rust sealed with fresh randomness.
#[test]
fn python_opens_rust_envelopes() {
    let vault = test_vault();
    let secrets = [
        json!({"api_key": "ak-rust-0001", "api_secret": "sk-rust-0002"}),
        json!({"account": "9A95-0000000"}),
        json!({"agent_private_key": "0xdef", "note": "ünïcode \"q\" \\ 🙂"}),
    ];
    let vectors: Vec<Value> = secrets
        .iter()
        .map(|fields| {
            let sealed = vault.seal(&strings(fields)).unwrap();
            assert_eq!(vault.open(&sealed).unwrap(), strings(fields));
            json!({"fields": fields, "envelope": sealed})
        })
        .collect();
    let Some(python) = python() else {
        return;
    };
    let dir = TempDir::new("vault");
    let path = dir.file("rust-vectors.json");
    std::fs::write(&path, json!({"vectors": vectors}).to_string()).unwrap();
    run_python(
        python,
        "tools/execution_store_compat.py",
        &["vault-open", path.to_str().unwrap()],
    );
}
