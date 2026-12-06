// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Hyperliquid L1 action signing and price precision (the signing half of
//! `hyperliquid.py`, after the official SDK's `utils/signing.py`).
//!
//! * [`msgpack`] writes the bytes of Python's `msgpack.packb` for the
//!   values an action holds (maps in insertion order, strings, integers,
//!   booleans, arrays, `nil`), always in the smallest encoding.
//! * [`action_hash`] is Keccak-256 of the msgpack action, the nonce
//!   (u64 big-endian), `0x00` or `0x01` + the 20-byte vault address, then,
//!   with an expiry, `0x00` + `expiresAfter` (u64 big-endian).
//! * [`typed_data_digest`] is the EIP-712 digest of the phantom agent
//!   `Agent(string source,bytes32 connectionId)` in the domain
//!   `Exchange`/`1`/chain 1337/zero contract, `source` `a` on mainnet and
//!   `b` on testnet.
//! * [`AgentKey::sign_l1_action`] signs that digest with secp256k1 and a
//!   deterministic RFC 6979 nonce, low-S normalized, exactly like
//!   `eth-account` (`v` is 27 or 28); `r` and `s` are hex without leading
//!   zeros, like Python's `hex(int)`.
//!
//! Keys never leave this module: [`AgentKey`] redacts itself in `Debug`.

use k256::ecdsa::SigningKey;
use rust_decimal::{Decimal, RoundingStrategy};
use sha3::{Digest, Keccak256};

use crate::pyjson::Json;

/// `keccak("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)")`
/// input.
const DOMAIN_TYPE: &str =
    "EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)";
/// The phantom agent's EIP-712 type.
const AGENT_TYPE: &str = "Agent(string source,bytes32 connectionId)";
/// Chain id of the L1 action domain.
const CHAIN_ID: u64 = 1337;

/// Computes Keccak-256 (Ethereum's hash, not NIST SHA3-256) of `data`.
pub fn keccak(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

/// Returns Python's `msgpack.packb(value)` of `value`.
pub fn msgpack(value: &Json) -> Vec<u8> {
    let mut out = Vec::new();
    pack(value, &mut out);
    out
}

/// Appends the length header of a container or string: the `fix` byte
/// `fix | len` below `fix_limit`, else the 8-bit (when `len8` is given),
/// 16-bit or 32-bit marker followed by the big-endian length.
fn pack_len(out: &mut Vec<u8>, len: usize, fix: u8, fix_limit: usize, markers: [Option<u8>; 3]) {
    let [len8, len16, len32] = markers;
    if len < fix_limit {
        // Below the fix limit (at most 32), so the length fits the byte.
        out.push(fix | u8::try_from(len).unwrap_or(0));
    } else if let (Some(marker), Ok(short)) = (len8, u8::try_from(len)) {
        out.push(marker);
        out.push(short);
    } else if let (Some(marker), Ok(short)) = (len16, u16::try_from(len)) {
        out.push(marker);
        out.extend_from_slice(&short.to_be_bytes());
    } else if let Some(marker) = len32 {
        out.push(marker);
        out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
    }
}

/// Appends the msgpack encoding of `value` to `out`.
fn pack(value: &Json, out: &mut Vec<u8>) {
    match value {
        Json::Null => out.push(0xc0),
        Json::Bool(false) => out.push(0xc2),
        Json::Bool(true) => out.push(0xc3),
        Json::Int(n) => pack_int(*n, out),
        Json::Str(text) => {
            pack_len(
                out,
                text.len(),
                0xa0,
                32,
                [Some(0xd9), Some(0xda), Some(0xdb)],
            );
            out.extend_from_slice(text.as_bytes());
        }
        Json::Arr(items) => {
            pack_len(out, items.len(), 0x90, 16, [None, Some(0xdc), Some(0xdd)]);
            for item in items {
                pack(item, out);
            }
        }
        Json::Obj(pairs) => {
            pack_len(out, pairs.len(), 0x80, 16, [None, Some(0xde), Some(0xdf)]);
            for (key, item) in pairs {
                pack(&Json::Str(key.clone()), out);
                pack(item, out);
            }
        }
    }
}

/// Appends the smallest msgpack integer encoding of `n`.
fn pack_int(n: i64, out: &mut Vec<u8>) {
    if n >= 0 {
        let u = n.unsigned_abs();
        if u < 0x80 {
            out.push(u8::try_from(u).unwrap_or(0));
        } else if let Ok(b) = u8::try_from(u) {
            out.extend_from_slice(&[0xcc, b]);
        } else if let Ok(w) = u16::try_from(u) {
            out.push(0xcd);
            out.extend_from_slice(&w.to_be_bytes());
        } else if let Ok(d) = u32::try_from(u) {
            out.push(0xce);
            out.extend_from_slice(&d.to_be_bytes());
        } else {
            out.push(0xcf);
            out.extend_from_slice(&u.to_be_bytes());
        }
    } else if n >= -32 {
        out.extend_from_slice(&n.to_be_bytes()[7..]);
    } else if let Ok(b) = i8::try_from(n) {
        out.push(0xd0);
        out.extend_from_slice(&b.to_be_bytes());
    } else if let Ok(w) = i16::try_from(n) {
        out.push(0xd1);
        out.extend_from_slice(&w.to_be_bytes());
    } else if let Ok(d) = i32::try_from(n) {
        out.push(0xd2);
        out.extend_from_slice(&d.to_be_bytes());
    } else {
        out.push(0xd3);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

/// Decodes `0x`-prefixed (or bare) hex like `HexBytes`: case-insensitive,
/// an odd digit count gets a leading zero; `None` for other characters.
fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    let padded = if digits.len() % 2 == 1 {
        format!("0{digits}")
    } else {
        digits.to_owned()
    };
    data_encoding::HEXLOWER_PERMISSIVE
        .decode(padded.as_bytes())
        .ok()
}

/// Returns the bytes hashed by [`action_hash`].
///
/// `vault_address` is `0x` + 40 hex digits; an unreadable one is hashed
/// without its bytes (Python raises; Joseph never sends a vault).
pub fn action_bytes(
    action: &Json,
    vault_address: Option<&str>,
    nonce: u64,
    expires_after: Option<u64>,
) -> Vec<u8> {
    let mut data = msgpack(action);
    data.extend_from_slice(&nonce.to_be_bytes());
    match vault_address {
        None => data.push(0x00),
        Some(vault) => {
            data.push(0x01);
            data.extend(hex_bytes(vault).unwrap_or_default());
        }
    }
    if let Some(expiry) = expires_after {
        data.push(0x00);
        data.extend_from_slice(&expiry.to_be_bytes());
    }
    data
}

/// Hashes an L1 action exactly like the SDK's `action_hash`.
///
/// Hyperliquid recomputes this hash from the request, so any difference
/// in field order or encoding makes the signature invalid.
pub fn action_hash(
    action: &Json,
    vault_address: Option<&str>,
    nonce: u64,
    expires_after: Option<u64>,
) -> [u8; 32] {
    keccak(&action_bytes(action, vault_address, nonce, expires_after))
}

/// Returns the EIP-712 digest (`keccak(0x19 0x01 || domainSeparator ||
/// hashStruct(Agent))`) of the phantom agent with `connection_id` on
/// mainnet (`source` `a`) or testnet (`b`).
pub fn typed_data_digest(connection_id: &[u8; 32], is_mainnet: bool) -> [u8; 32] {
    let mut domain = Vec::with_capacity(5 * 32);
    domain.extend_from_slice(&keccak(DOMAIN_TYPE.as_bytes()));
    domain.extend_from_slice(&keccak(b"Exchange"));
    domain.extend_from_slice(&keccak(b"1"));
    let mut chain = [0u8; 32];
    chain[24..].copy_from_slice(&CHAIN_ID.to_be_bytes());
    domain.extend_from_slice(&chain);
    // verifyingContract: the zero address, left-padded to 32 bytes.
    domain.extend_from_slice(&[0u8; 32]);
    let separator = keccak(&domain);
    let mut agent = Vec::with_capacity(3 * 32);
    agent.extend_from_slice(&keccak(AGENT_TYPE.as_bytes()));
    agent.extend_from_slice(&keccak(if is_mainnet { b"a" } else { b"b" }));
    agent.extend_from_slice(connection_id);
    let message = keccak(&agent);
    let mut signable = Vec::with_capacity(66);
    signable.extend_from_slice(&[0x19, 0x01]);
    signable.extend_from_slice(&separator);
    signable.extend_from_slice(&message);
    keccak(&signable)
}

/// An API (agent) wallet's secp256k1 key.
#[derive(Clone)]
pub struct AgentKey {
    /// Signing key (never logged).
    key: SigningKey,
}

impl std::fmt::Debug for AgentKey {
    /// Writes the address only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AgentKey(address={})", self.address())
    }
}

/// An L1 action signature as Hyperliquid's API takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1Signature {
    /// `r` as `0x` + hex without leading zeros.
    pub r: String,
    /// `s` as `0x` + hex without leading zeros.
    pub s: String,
    /// Recovery value, 27 or 28.
    pub v: u8,
}

impl L1Signature {
    /// Returns the `{"r", "s", "v"}` object of the request body.
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("r", Json::str(self.r.clone())),
            ("s", Json::str(self.s.clone())),
            ("v", Json::Int(i64::from(self.v))),
        ])
    }
}

/// Formats big-endian `bytes` like Python's `hex(int)`.
fn hex_int(bytes: &[u8]) -> String {
    let text = data_encoding::HEXLOWER.encode(bytes);
    let trimmed = text.trim_start_matches('0');
    format!("0x{}", if trimmed.is_empty() { "0" } else { trimmed })
}

impl AgentKey {
    /// Parses a hex private key like `eth-account`'s `Account.from_key`
    /// (optional `0x`, any case, odd lengths left-padded).
    ///
    /// # Errors
    ///
    /// When the text is not hex, not 32 bytes, zero or not below the
    /// curve order (Python raises `ValueError`).
    pub fn parse(private_key: &str) -> Result<Self, &'static str> {
        let bytes = hex_bytes(private_key).ok_or("not hex")?;
        if bytes.len() != 32 {
            return Err("not 32 bytes");
        }
        let key = SigningKey::from_slice(&bytes).map_err(|_| "not a secp256k1 key")?;
        Ok(Self { key })
    }

    /// Returns the lower-case `0x` address of the key.
    pub fn address(&self) -> String {
        let point = self.key.verifying_key().to_encoded_point(false);
        let digest = keccak(&point.as_bytes()[1..]);
        format!("0x{}", data_encoding::HEXLOWER.encode(&digest[12..]))
    }

    /// Signs the 32-byte `digest` (RFC 6979, low-S, `v` = 27 + parity).
    pub fn sign_digest(&self, digest: &[u8; 32]) -> L1Signature {
        // Signing a 32-byte prehash with a valid key cannot fail; the
        // fallback keeps the API total.
        match self.key.sign_prehash_recoverable(digest) {
            Ok((signature, recovery)) => {
                let (r, s) = signature.split_bytes();
                L1Signature {
                    r: hex_int(&r),
                    s: hex_int(&s),
                    v: 27 + recovery.to_byte(),
                }
            }
            Err(_) => L1Signature {
                r: "0x0".to_owned(),
                s: "0x0".to_owned(),
                v: 27,
            },
        }
    }

    /// Signs `action` (SDK `sign_l1_action`): the EIP-712 phantom agent
    /// whose `connectionId` is [`action_hash`] of the action.
    pub fn sign_l1_action(
        &self,
        action: &Json,
        vault_address: Option<&str>,
        nonce: u64,
        expires_after: Option<u64>,
        is_mainnet: bool,
    ) -> L1Signature {
        let hash = action_hash(action, vault_address, nonce, expires_after);
        self.sign_digest(&typed_data_digest(&hash, is_mainnet))
    }
}

/// Recovers the lower-case `0x` address that produced `signature` over
/// the 32-byte `digest` (`eth-account`'s `recover_message`); `None` for
/// an unreadable or invalid signature. Mock venues use it to check the
/// signer.
pub fn recover_address(digest: &[u8; 32], signature: &L1Signature) -> Option<String> {
    let scalar = |text: &str| {
        let bytes = hex_bytes(text)?;
        let mut out = [0u8; 32];
        let start = 32usize.checked_sub(bytes.len())?;
        out[start..].copy_from_slice(&bytes);
        Some(out)
    };
    let (r, s) = (scalar(&signature.r)?, scalar(&signature.s)?);
    let parsed = k256::ecdsa::Signature::from_scalars(r, s).ok()?;
    let recovery = k256::ecdsa::RecoveryId::from_byte(signature.v.checked_sub(27)?)?;
    let key = k256::ecdsa::VerifyingKey::recover_from_prehash(digest, &parsed, recovery).ok()?;
    let point = key.to_encoded_point(false);
    let hash = keccak(&point.as_bytes()[1..]);
    Some(format!("0x{}", data_encoding::HEXLOWER.encode(&hash[12..])))
}

/// Returns the position of `value`'s most significant digit (Python
/// `Decimal.adjusted()`; `0` for zero).
fn adjusted(value: Decimal) -> i64 {
    let mantissa = value.mantissa().unsigned_abs();
    if mantissa == 0 {
        return -i64::from(value.scale());
    }
    let digits = i64::try_from(mantissa.to_string().len()).unwrap_or(0);
    digits - 1 - i64::from(value.scale())
}

/// Quantizes `value` to `10^exponent` with `strategy` (Python
/// `quantize(Decimal(1).scaleb(exponent))`).
fn quantize(value: Decimal, exponent: i64, strategy: RoundingStrategy) -> Decimal {
    if exponent <= 0 {
        let places = u32::try_from(-exponent).unwrap_or(u32::MAX);
        return value.round_dp_with_strategy(places, strategy);
    }
    let mut step = Decimal::ONE;
    for _ in 0..exponent.min(28) {
        step *= Decimal::TEN;
    }
    (value / step).round_dp_with_strategy(0, strategy) * step
}

/// Rounds a positive `price` to Hyperliquid's precision rule with
/// `strategy`: at most 5 significant figures and `6 - sz_decimals`
/// decimals; prices above 100000 round to integers (always valid).
pub fn price_wire(price: Decimal, sz_decimals: i64, strategy: RoundingStrategy) -> Decimal {
    let max_decimals = 6 - sz_decimals;
    let mut exponent = (adjusted(price) - 4).max(-max_decimals);
    if price > Decimal::from(100_000) {
        exponent = 0;
    }
    quantize(price, exponent, strategy)
}

/// Whether the venue accepts `price` for an asset with `sz_decimals`
/// (integers always; otherwise unchanged by half-even rounding).
pub fn valid_price(price: Decimal, sz_decimals: i64) -> bool {
    if price == price.trunc() {
        return true;
    }
    price_wire(price, sz_decimals, RoundingStrategy::MidpointNearestEven) == price
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The official SDK's signing test key (a published fake key).
    fn sdk_key() -> AgentKey {
        AgentKey::parse(&format!("0x{}0123", "0123456789".repeat(6))).unwrap()
    }

    /// Returns the SDK test order wire (`a b p s r t` and an optional
    /// cloid).
    fn order_wire(kind: Json, cloid: Option<&str>) -> Json {
        let mut order = Json::obj([
            ("a", Json::Int(1)),
            ("b", Json::Bool(true)),
            ("p", Json::str("100")),
            ("s", Json::str("100")),
            ("r", Json::Bool(false)),
            ("t", kind),
        ]);
        if let Some(c) = cloid {
            order.set("c", Json::str(c));
        }
        Json::obj([
            ("type", Json::str("order")),
            ("orders", Json::Arr(vec![order])),
            ("grouping", Json::str("na")),
        ])
    }

    /// The SDK's phantom-agent hash, expiry hash and signature reproduce.
    #[test]
    fn reproduces_the_sdk_vectors() {
        let action = Json::obj([
            ("type", Json::str("order")),
            (
                "orders",
                Json::Arr(vec![Json::obj([
                    ("a", Json::Int(4)),
                    ("b", Json::Bool(true)),
                    ("p", Json::str("1670.1")),
                    ("s", Json::str("0.0147")),
                    ("r", Json::Bool(false)),
                    (
                        "t",
                        Json::obj([("limit", Json::obj([("tif", Json::str("Ioc"))]))]),
                    ),
                ])]),
            ),
            ("grouping", Json::str("na")),
        ]);
        assert_eq!(
            data_encoding::HEXLOWER.encode(&action_hash(&action, None, 1_677_777_606_040, None)),
            "0fcbeda5ae3c4950a548021552a4fea2226858c4453571bf3f24ba017eac2908"
        );
        let gtc = Json::obj([("limit", Json::obj([("tif", Json::str("Gtc"))]))]);
        let order = order_wire(gtc.clone(), None);
        assert_eq!(
            data_encoding::HEXLOWER.encode(&action_hash(&order, None, 0, None)),
            "884f2c32bb6dbdd65f6033e32fb28c0cb6f5b345db0f6471fd3366d85c9252c1"
        );
        assert_eq!(
            data_encoding::HEXLOWER.encode(&action_hash(&order, None, 0, Some(1_700_000_000_000))),
            "bfbb24419b62b190625a57b932968f8edc25d4e27ead21954202b8d6a7f6d5a3"
        );
        let key = sdk_key();
        assert_eq!(key.address(), "0x14791697260e4c9a71f18484c9f997b308e59325");
        assert_eq!(
            key.sign_l1_action(&order, None, 0, Some(1_700_000_000_000), true),
            L1Signature {
                r: "0xb508e3f051d08cbe967711165e57de575bc9ae1b0de24f0d60608120a56958af".to_owned(),
                s: "0x533289adbea6d4e7bd98c94181c4ded1811be7f42a31418fd331466556bd2b4e".to_owned(),
                v: 28,
            }
        );
        let dummy = Json::obj([
            ("type", Json::str("dummy")),
            ("num", Json::Int(100_000_000_000)),
        ]);
        let cases = [
            (
                &dummy,
                None,
                true,
                "0x53749d5b30552aeb2fca34b530185976545bb22d0b3ce6f62e31be961a59298",
                "0x755c40ba9bf05223521753995abb2f73ab3229be8ec921f350cb447e384d8ed8",
                27,
            ),
            (
                &dummy,
                None,
                false,
                "0x542af61ef1f429707e3c76c5293c80d01f74ef853e34b76efffcb57e574f9510",
                "0x17b8b32f086e8cdede991f1e2c529f5dd5297cbe8128500e00cbaf766204a613",
                28,
            ),
            (
                &dummy,
                Some("0x1719884eb866cb12b2287399b15f7db5e7d775ea"),
                true,
                "0x3c548db75e479f8012acf3000ca3a6b05606bc2ec0c29c50c515066a326239",
                "0x4d402be7396ce74fbba3795769cda45aec00dc3125a984f2a9f23177b190da2c",
                28,
            ),
            (
                &order,
                None,
                false,
                "0x82b2ba28e76b3d761093aaded1b1cdad4960b3af30212b343fb2e6cdfa4e3d54",
                "0x6b53878fc99d26047f4d7e8c90eb98955a109f44209163f52d8dc4278cbbd9f5",
                27,
            ),
        ];
        for (action, vault, mainnet, r, s, v) in cases {
            assert_eq!(
                key.sign_l1_action(action, vault, 0, None, mainnet),
                L1Signature {
                    r: r.to_owned(),
                    s: s.to_owned(),
                    v,
                }
            );
        }
        let with_cloid = order_wire(gtc, Some("0x00000000000000000000000000000001"));
        assert_eq!(
            key.sign_l1_action(&with_cloid, None, 0, None, true).r,
            "0x41ae18e8239a56cacbc5dad94d45d0b747e5da11ad564077fcac71277a946e3"
        );
    }

    /// Recovers the signer of a signature and nothing for a forged one.
    #[test]
    fn recovers_the_signer() {
        let key = sdk_key();
        let digest = typed_data_digest(&keccak(b"action"), false);
        let mut signature = key.sign_digest(&digest);
        assert_eq!(recover_address(&digest, &signature), Some(key.address()));
        signature.v = 31;
        assert_eq!(recover_address(&digest, &signature), None);
        signature.v = 28;
        signature.s = "0xzz".to_owned();
        assert_eq!(recover_address(&digest, &signature), None);
    }

    /// Encodes every msgpack width like Python's `msgpack.packb`.
    #[test]
    fn packs_like_msgpack() {
        let hex = |value: &Json| data_encoding::HEXLOWER.encode(&msgpack(value));
        assert_eq!(hex(&Json::Int(127)), "7f");
        assert_eq!(hex(&Json::Int(128)), "cc80");
        assert_eq!(hex(&Json::Int(65_535)), "cdffff");
        assert_eq!(hex(&Json::Int(65_536)), "ce00010000");
        assert_eq!(hex(&Json::Int(1 << 32)), "cf0000000100000000");
        assert_eq!(hex(&Json::Int(-1)), "ff");
        assert_eq!(hex(&Json::Int(-32)), "e0");
        assert_eq!(hex(&Json::Int(-33)), "d0df");
        assert_eq!(hex(&Json::Int(-129)), "d1ff7f");
        assert_eq!(hex(&Json::Int(i64::MIN)), "d38000000000000000");
        assert_eq!(hex(&Json::str("a".repeat(31)))[..2], *"bf");
        assert_eq!(hex(&Json::str("a".repeat(32)))[..4], *"d920");
        assert_eq!(hex(&Json::str("a".repeat(256)))[..6], *"da0100");
        assert_eq!(hex(&Json::Arr(vec![Json::Null; 16]))[..6], *"dc0010");
        assert_eq!(hex(&Json::Null), "c0");
    }

    /// Parses keys like `eth-account` and refuses invalid ones.
    #[test]
    fn parses_keys_like_eth_account() {
        let fake = "11".repeat(32);
        let address = "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a";
        assert_eq!(
            AgentKey::parse(&format!("0x{fake}")).unwrap().address(),
            address
        );
        assert_eq!(AgentKey::parse(&fake).unwrap().address(), address);
        assert_eq!(
            AgentKey::parse(&format!("0X{fake}")).unwrap().address(),
            address
        );
        assert!(AgentKey::parse(&format!("0x{}", "1".repeat(63))).is_ok());
        for bad in [
            "zz",
            "",
            "0x",
            &"11".repeat(31),
            &"11".repeat(33),
            &"00".repeat(32),
        ] {
            assert!(AgentKey::parse(bad).is_err(), "{bad}");
        }
        let order = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141";
        assert!(AgentKey::parse(order).is_err());
        assert!(!format!("{:?}", AgentKey::parse(&fake).unwrap()).contains(&fake));
    }

    /// Applies the documented price examples.
    #[test]
    fn applies_the_price_rule() {
        let d = |t: &str| t.parse::<Decimal>().unwrap();
        assert!(valid_price(d("1670.1"), 4));
        assert!(!valid_price(d("1670.12"), 4));
        assert!(valid_price(d("123456"), 5));
        assert!(valid_price(d("0.012345"), 0));
        assert!(!valid_price(d("0.0123456"), 0));
        assert_eq!(
            price_wire(d("123456.7"), 5, RoundingStrategy::AwayFromZero),
            d("123457")
        );
        assert_eq!(
            price_wire(d("95475.000"), 5, RoundingStrategy::AwayFromZero),
            d("95475")
        );
        assert_eq!(
            price_wire(d("94524.9"), 5, RoundingStrategy::ToZero),
            d("94524")
        );
        assert_eq!(
            price_wire(d("100000"), 5, RoundingStrategy::AwayFromZero),
            d("100000")
        );
    }
}
