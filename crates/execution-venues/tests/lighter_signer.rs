// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Checks the pure-Rust Lighter signer against vectors recorded from the
//! official `lighter-sdk` 1.1.9 native signer
//! (`tools/execution_venue_golden_cases/lighter.py`, fake keys only).
//!
//! Signatures are randomized (a random Schnorr nonce `k`), so the vectors
//! cannot be reproduced by signing again. Instead every recorded signature
//! is checked byte for byte: the test recovers `k = s + e·sk` with the
//! fake key, signs the same hash with that `k` and must obtain the
//! recorded bytes, and the signature must verify. Public keys, hashes,
//! `tx_info` JSON, auth token messages and validation errors are
//! deterministic and compared exactly.

mod support;

use joseph_execution_venues::lighter_crypto::{self, Fp5};
use joseph_execution_venues::lighter_signer::{
    self, ApiKey, CreateOrder, ModifyOrder, ORDER_EXPIRY_MS, TX_EXPIRY_MS, Tx, TxBody, TxSigner,
};
use serde_json::Value;

/// Returns the vectors fixture.
fn vectors() -> Value {
    support::fixture("lighter-signer-vectors.json")
}

/// Returns the integer argument `index` of a recorded call.
fn int(args: &Value, index: usize) -> i128 {
    let text = args[index].to_string();
    match text.as_str() {
        "true" => 1,
        "false" => 0,
        other => other.parse().expect("arguments are integers or booleans"),
    }
}

/// Returns the boolean argument `index` of a recorded call.
fn flag(args: &Value, index: usize) -> bool {
    int(args, index) != 0
}

/// Returns the transaction body of a recorded `method` call with `args`.
fn body_of(method: &str, args: &Value) -> TxBody {
    match method {
        "create" => TxBody::Create(CreateOrder::from_sdk_args(
            int(args, 0),
            int(args, 1),
            int(args, 2),
            int(args, 3),
            flag(args, 4),
            int(args, 5),
            int(args, 6),
            flag(args, 7),
            int(args, 8),
            int(args, 9),
        )),
        "cancel" => TxBody::Cancel {
            market_index: lighter_signer::c_longlong(int(args, 0)),
            index: lighter_signer::c_longlong(int(args, 1)),
        },
        "modify" => TxBody::Modify(ModifyOrder::from_sdk_args(
            int(args, 0),
            int(args, 1),
            int(args, 2),
            int(args, 3),
            int(args, 4),
        )),
        other => panic!("unknown method {other}"),
    }
}

/// Returns the 80 signature bytes of `bytes`.
fn sig80(bytes: &[u8]) -> [u8; 80] {
    bytes.try_into().expect("signatures are 80 bytes")
}

/// Asserts that `sig` over `hash` is the signer's own byte for byte:
/// re-signing with the recovered nonce gives the same bytes, and it
/// verifies.
fn assert_same_signature(key: &ApiKey, hash: &[u8; 40], sig: &[u8; 80], what: &str) {
    let message = Fp5::from_le_bytes(hash);
    assert!(
        lighter_crypto::verify(key.public_key(), message, sig),
        "{what}: the native signature does not verify"
    );
    let k = lighter_crypto::recover_nonce(sig, key.secret());
    assert_eq!(
        lighter_crypto::sign_with_nonce(message, key.secret(), &k)[..],
        sig[..],
        "{what}: re-signing with the recovered nonce differs"
    );
}

/// Derives the registered public key of every fake key.
#[test]
fn public_keys_match_the_native_signer() {
    let vectors = vectors();
    let keys = vectors["keys"].as_array().expect("keys");
    assert_eq!(keys.len(), 5);
    for entry in keys {
        let key = ApiKey::parse(entry["private_key"].as_str().unwrap_or_default())
            .expect("the fake keys parse");
        assert_eq!(
            key.public_key_hex(),
            entry["public_key"].as_str().unwrap_or_default()
        );
    }
}

/// Reproduces every auth token's message and signature.
#[test]
fn auth_tokens_match_the_native_signer() {
    let vectors = vectors();
    let tokens = vectors["auth_tokens"].as_array().expect("tokens");
    assert_eq!(tokens.len(), 15);
    for entry in tokens {
        let token = entry["token"].as_str().expect("the signer made a token");
        let (message, sig_hex) = token.rsplit_once(':').expect("the token is signed");
        let deadline: i64 = message
            .split(':')
            .next()
            .and_then(|d| d.parse().ok())
            .expect("the token starts with its deadline");
        let account = entry["account_index"].as_i64().expect("account");
        let index = u8::try_from(entry["api_key_index"].as_u64().unwrap_or(0)).expect("index");
        let private = entry["private_key"].as_str().unwrap_or_default();
        let signer = TxSigner::new(private, 304, account, index).expect("the fake keys load");
        let ours = signer.auth_token(deadline).expect("tokens sign");
        assert_eq!(ours.rsplit_once(':').map(|(m, _)| m), Some(message));
        let hash = lighter_signer::auth_message_hash(message).expect("ASCII hashes");
        let sig = data_encoding::HEXLOWER
            .decode(sig_hex.as_bytes())
            .expect("the signature is hex");
        assert_same_signature(signer.key(), &hash, &sig80(&sig), token);
    }
}

/// Reproduces every transaction's hash, `tx_info` and signature, and
/// every validation error.
#[test]
fn transactions_match_the_native_signer() {
    let vectors = vectors();
    let transactions = vectors["transactions"].as_array().expect("transactions");
    let mut signed = 0;
    let mut refused = 0;
    for entry in transactions {
        let method = entry["method"].as_str().unwrap_or_default();
        let args = &entry["args"];
        let what = format!("{method} {args}");
        let account = entry["account"].as_i64().expect("account");
        let chain = u32::try_from(entry["chain_id"].as_u64().unwrap_or(0)).expect("chain");
        let private = entry["key_index"].as_u64().map(|_| {
            vectors["keys"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|k| k["account_index"].as_i64() == Some(account))
                .and_then(|k| k["private_key"].as_str())
                .unwrap_or_default()
                .to_owned()
        });
        let signer = TxSigner::new(&private.unwrap_or_default(), chain, account, 5)
            .expect("the fake keys load");
        let nonce = entry["nonce"].as_i64().expect("nonce");
        let body = body_of(method, args);
        if let Some(error) = entry["error"].as_str() {
            let tx = signer.transaction(body, nonce, 1_795_000_000_000);
            assert_eq!(tx.validate(), Err(error.to_owned()), "{what}");
            refused += 1;
            continue;
        }
        let info = entry["tx_info"].as_str().expect("tx_info");
        let fields: Value = serde_json::from_str(info).expect("tx_info is JSON");
        let expired_at = fields["ExpiredAt"].as_i64().expect("ExpiredAt");
        let body = match body {
            TxBody::Create(mut order) if order.order_expiry == -1 => {
                let expiry = fields["OrderExpiry"].as_i64().expect("OrderExpiry");
                let gap = expiry - expired_at - (ORDER_EXPIRY_MS - TX_EXPIRY_MS);
                assert!(
                    (0..=50).contains(&gap),
                    "{what}: 28-day expiry off by {gap}"
                );
                order.order_expiry = expiry;
                TxBody::Create(order)
            }
            other => other,
        };
        let tx = Tx {
            account_index: account,
            api_key_index: 5,
            body,
            expired_at,
            nonce,
        };
        assert_eq!(tx.validate(), Ok(()), "{what}");
        assert_eq!(Some(i64::from(tx.tx_type())), entry["tx_type"].as_i64());
        let hash = tx.hash(chain);
        assert_eq!(
            data_encoding::HEXLOWER.encode(&hash),
            entry["tx_hash"].as_str().unwrap_or_default(),
            "{what}: hash"
        );
        let sig = data_encoding::BASE64
            .decode(fields["Sig"].as_str().unwrap_or_default().as_bytes())
            .expect("Sig is Base64");
        let sig = sig80(&sig);
        assert_eq!(tx.to_json(&sig), info, "{what}: tx_info");
        assert_same_signature(signer.key(), &hash, &sig, &what);
        signed += 1;
    }
    assert_eq!((signed, refused), (13, 21));
}

/// Fails to load the same keys and account indexes as the SDK.
#[test]
fn signer_creation_matches_the_sdk() {
    let vectors = vectors();
    let creation = vectors["signer_creation"].as_array().expect("creation");
    assert_eq!(creation.len(), 5);
    for entry in creation {
        let private = entry["private_key"].as_str().unwrap_or_default();
        let account = entry["account_index"].as_i64().expect("account");
        let ours = TxSigner::new(private, 304, account, 5);
        assert_eq!(
            ours.is_err(),
            !entry["error"].is_null(),
            "{private} at account {account}"
        );
    }
}
