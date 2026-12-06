// Copyright 2023 ZkLighter Protocol (lighter-go, Go original)
// Copyright the elliottech/poseidon_crypto authors (Go original)
// Copyright 2026 apoman123 (Rust translation)
// SPDX-License-Identifier: Apache-2.0
//! Lighter transactions and auth tokens: what the `lighter-sdk` 1.1.9
//! native signer (`SignerClient`) computes for the create, cancel and
//! modify transactions and the auth tokens the adapter uses.
//!
//! This file is a Rust port of `github.com/elliottech/lighter-go` at
//! commit `e8687faa091ae78de3da78fc338a11c48b4de87e` (Apache-2.0,
//! copyright ZkLighter Protocol), the source of the SDK's
//! `lighter-signer-*.so`: `sharedlib/main.go` (argument conversion and the
//! 28-day order expiry), `client/tx_client.go` and `client/tx_get.go` (the
//! 599 s transaction expiry), `signer/key_manager.go`,
//! `types/tx_request.go` (auth tokens) and the `Validate`, `Hash` and JSON
//! layout of `types/txtypes/{create_order,cancel_order,modify_order}.go`.
//! See `NOTICE` and `licenses/Apache-2.0-lighter.txt`. Only the transactions the
//! adapter sends are ported, always without transaction attributes
//! (`L2TxAttributes` is `null` and the hash is not aggregated), which is
//! what the SDK produces for the arguments the adapter passes.
//!
//! * The transaction hash is Poseidon2 over the chain id, the transaction
//!   type, the nonce, `ExpiredAt` and the transaction fields, as a GF(p^5)
//!   element in 40 little-endian bytes (`tx_hash` is its lowercase hex).
//! * `Sig` is the Schnorr signature of that hash (80 bytes, Base64 in
//!   `tx_info`); the nonce `k` is random, so `Sig` differs per call while
//!   everything else is deterministic.
//! * An auth token is `"{deadline}:{account}:{api_key}:{hex signature}"`,
//!   the signature over Poseidon2 of the message bytes.

use crate::lighter_crypto::{self, Fp5, Gl, Scalar};

/// Transaction type of a create order.
pub const TX_TYPE_CREATE_ORDER: u8 = 14;
/// Transaction type of a cancel order.
pub const TX_TYPE_CANCEL_ORDER: u8 = 15;
/// Transaction type of a modify order.
pub const TX_TYPE_MODIFY_ORDER: u8 = 17;
/// Lifetime of a signed transaction: 10 minutes less one second, in
/// milliseconds (Go's `DefaultExpireTime`).
pub const TX_EXPIRY_MS: i64 = 599_000;
/// Lifetime of an order whose expiry is `-1`: 28 days in milliseconds.
pub const ORDER_EXPIRY_MS: i64 = 28 * 24 * 3_600 * 1_000;

/// Smallest account index (Go's `MinAccountIndex`).
const MIN_ACCOUNT_INDEX: i64 = -1;
/// Largest account index (`2^48 - 2`).
const MAX_ACCOUNT_INDEX: i64 = (1 << 48) - 2;
/// Largest API key index.
const MAX_API_KEY_INDEX: u8 = 254;
/// Largest market index (`2^48 - 1`).
const MAX_MARKET_INDEX: i64 = (1 << 48) - 1;
/// Market index meaning "none" (refused in transactions).
const NIL_MARKET_INDEX: i64 = 255;
/// Smallest client order index.
const MIN_CLIENT_ORDER_INDEX: i64 = 1;
/// Largest client order index (`2^48 - 1`).
const MAX_CLIENT_ORDER_INDEX: i64 = (1 << 48) - 1;
/// Smallest venue order index (`2^48`).
const MIN_ORDER_INDEX: i64 = MAX_CLIENT_ORDER_INDEX + 1;
/// Largest venue order index (`2^60 - 1`).
const MAX_ORDER_INDEX: i64 = (1 << 60) - 1;
/// Largest base amount (`2^48 - 1`).
const MAX_BASE_AMOUNT: i64 = (1 << 48) - 1;
/// Largest timestamp (`2^48 - 1`).
const MAX_TIMESTAMP: i64 = (1 << 48) - 1;

/// Order type codes of the SDK.
pub mod order_type {
    /// Limit order.
    pub const LIMIT: u8 = 0;
    /// Market order (IOC with a worst price).
    pub const MARKET: u8 = 1;
    /// Stop-loss (market) order.
    pub const STOP_LOSS: u8 = 2;
    /// Stop-loss limit order.
    pub const STOP_LOSS_LIMIT: u8 = 3;
    /// Take-profit (market) order.
    pub const TAKE_PROFIT: u8 = 4;
    /// Take-profit limit order.
    pub const TAKE_PROFIT_LIMIT: u8 = 5;
    /// TWAP order.
    pub const TWAP: u8 = 6;
}

/// Time-in-force codes of the SDK.
pub mod time_in_force {
    /// Immediate or cancel.
    pub const IOC: u8 = 0;
    /// Good till time.
    pub const GTT: u8 = 1;
    /// Post only.
    pub const POST_ONLY: u8 = 2;
}

/// Fields of a create order, after the native signer's argument
/// conversion (`SignCreateOrder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateOrder {
    /// Market index.
    pub market_index: i64,
    /// Client order index (uint48).
    pub client_order_index: i64,
    /// Base amount in size units.
    pub base_amount: i64,
    /// Price in price units.
    pub price: u32,
    /// 1 for a sell (ask), 0 for a buy.
    pub is_ask: u8,
    /// Order type code ([`order_type`]).
    pub order_type: u8,
    /// Time-in-force code ([`time_in_force`]).
    pub time_in_force: u8,
    /// 1 for reduce-only.
    pub reduce_only: u8,
    /// Trigger price in price units, 0 for none.
    pub trigger_price: u32,
    /// Order expiry in epoch milliseconds, 0 for none (IOC), `-1` for the
    /// signer's 28-day default.
    pub order_expiry: i64,
}

/// Returns the `long long` the SDK's ctypes call passes for the Python
/// integer `value` (ctypes keeps the low 64 bits).
pub fn c_longlong(value: i128) -> i64 {
    value as i64
}

/// Returns the `uint32` Go reads from an `int` (or `long long`) argument
/// carrying the Python integer `value`: the low 32 bits.
pub fn c_uint32(value: i128) -> u32 {
    value as u32
}

/// Returns the `uint8` Go reads from an `int` argument carrying the Python
/// integer `value`: the low 8 bits.
pub fn c_uint8(value: i128) -> u8 {
    value as u8
}

impl CreateOrder {
    /// Converts the Python arguments of `SignerClient.sign_create_order`
    /// like ctypes and `SignCreateOrder` do (low bits kept, no range
    /// checks).
    #[allow(clippy::too_many_arguments)]
    pub fn from_sdk_args(
        market_index: i128,
        client_order_index: i128,
        base_amount: i128,
        price: i128,
        is_ask: bool,
        order_type: i128,
        time_in_force: i128,
        reduce_only: bool,
        trigger_price: i128,
        order_expiry: i128,
    ) -> Self {
        Self {
            market_index: c_longlong(market_index),
            client_order_index: c_longlong(client_order_index),
            base_amount: c_longlong(base_amount),
            price: c_uint32(price),
            is_ask: u8::from(is_ask),
            order_type: c_uint8(order_type),
            time_in_force: c_uint8(time_in_force),
            reduce_only: u8::from(reduce_only),
            trigger_price: c_uint32(trigger_price),
            order_expiry: c_longlong(order_expiry),
        }
    }
}

/// Fields of a modify order (`SignModifyOrder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModifyOrder {
    /// Market index.
    pub market_index: i64,
    /// Client order index or order index.
    pub index: i64,
    /// New base amount.
    pub base_amount: i64,
    /// New price.
    pub price: u32,
    /// New trigger price, 0 for none.
    pub trigger_price: u32,
}

impl ModifyOrder {
    /// Converts the Python arguments of `SignerClient.sign_modify_order`
    /// like ctypes and `SignModifyOrder` do.
    pub fn from_sdk_args(
        market_index: i128,
        index: i128,
        base_amount: i128,
        price: i128,
        trigger_price: i128,
    ) -> Self {
        Self {
            market_index: c_longlong(market_index),
            index: c_longlong(index),
            base_amount: c_longlong(base_amount),
            price: c_uint32(price),
            trigger_price: c_uint32(trigger_price),
        }
    }
}

/// The transaction-specific part of a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxBody {
    /// A create order.
    Create(CreateOrder),
    /// A cancel by client order index or order index.
    Cancel {
        /// Market index.
        market_index: i64,
        /// Client order index or order index.
        index: i64,
    },
    /// A modify order.
    Modify(ModifyOrder),
}

/// A transaction before signing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tx {
    /// Account index.
    pub account_index: i64,
    /// API key index.
    pub api_key_index: u8,
    /// Transaction fields.
    pub body: TxBody,
    /// Expiry of the transaction in epoch milliseconds.
    pub expired_at: i64,
    /// Nonce of the API key.
    pub nonce: i64,
}

/// A signed transaction, as `SignerClient.sign_*` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedTx {
    /// Transaction type.
    pub tx_type: u8,
    /// `tx_info` JSON for `sendTx`.
    pub tx_info: String,
    /// Lowercase hex of the signed hash.
    pub tx_hash: String,
}

/// Returns Go's `ErrAccountIndexTooLow`/`TooHigh` check of `account`.
fn check_account(account: i64, api_key: u8) -> Result<(), String> {
    if account < MIN_ACCOUNT_INDEX {
        return Err(format!(
            "AccountIndex should not be less than {MIN_ACCOUNT_INDEX}"
        ));
    }
    if account > MAX_ACCOUNT_INDEX {
        return Err(format!(
            "AccountIndex should not be larger than {MAX_ACCOUNT_INDEX}"
        ));
    }
    if api_key > MAX_API_KEY_INDEX {
        return Err(format!(
            "ApiKeyIndex should not be larger than {MAX_API_KEY_INDEX}"
        ));
    }
    Ok(())
}

/// Returns the nonce and expiry checks shared by every transaction.
fn check_nonce_and_expiry(nonce: i64, expired_at: i64) -> Result<(), String> {
    if nonce < 0 {
        return Err("AccountNonce should not be less than 0".to_owned());
    }
    if !(0..=MAX_TIMESTAMP).contains(&expired_at) {
        return Err("ExpiredAt is invalid".to_owned());
    }
    Ok(())
}

/// Whether `market` is a valid market index of a transaction.
fn valid_market(market: i64) -> bool {
    (0..=MAX_MARKET_INDEX).contains(&market) && market != NIL_MARKET_INDEX
}

/// Returns the error of a base amount below one.
fn base_too_low() -> String {
    "BaseAmount should not be less than 1".to_owned()
}

/// Validates the fields of `order` like Go's `L2CreateOrderTxInfo.Validate`
/// (before the nonce and expiry checks).
fn validate_create(order: &CreateOrder) -> Result<(), String> {
    if !valid_market(order.market_index) {
        return Err("MarketIndex is not valid".to_owned());
    }
    if order.client_order_index != 0 {
        if order.client_order_index < MIN_CLIENT_ORDER_INDEX {
            return Err(format!(
                "ClientOrderIndex should not be less than {MIN_CLIENT_ORDER_INDEX}"
            ));
        }
        if order.client_order_index > MAX_CLIENT_ORDER_INDEX {
            return Err(format!(
                "ClientOrderIndex should not be larger than {MAX_CLIENT_ORDER_INDEX}"
            ));
        }
    }
    if (order.reduce_only != 1 && order.base_amount == 0)
        || (order.base_amount != 0 && order.base_amount < 1)
    {
        return Err(base_too_low());
    }
    if order.base_amount > MAX_BASE_AMOUNT {
        return Err(format!(
            "BaseAmount should not be larger than {MAX_BASE_AMOUNT}"
        ));
    }
    if order.price < 1 {
        return Err("OrderPrice should not be less than 1".to_owned());
    }
    if order.is_ask > 1 {
        return Err("IsAsk should be 0 or 1".to_owned());
    }
    if order.time_in_force > time_in_force::POST_ONLY {
        return Err("OrderTimeInForce is not valid".to_owned());
    }
    if order.reduce_only > 1 {
        return Err("ReduceOnly is invalid".to_owned());
    }
    if order.order_expiry < 0 {
        return Err("OrderExpiry is invalid".to_owned());
    }
    validate_order_type(order)
}

/// Validates the order type rules of `order` (Go's `switch txInfo.Type`).
fn validate_order_type(order: &CreateOrder) -> Result<(), String> {
    let tif_invalid = || Err("OrderTimeInForce is not valid".to_owned());
    let expiry_invalid = || Err("OrderExpiry is invalid".to_owned());
    let trigger_invalid = || Err("TriggerPrice is invalid".to_owned());
    let ioc = order.time_in_force == time_in_force::IOC;
    let no_expiry = order.order_expiry == 0;
    let no_trigger = order.trigger_price == 0;
    match order.order_type {
        order_type::MARKET => {
            if !ioc {
                tif_invalid()
            } else if !no_expiry {
                expiry_invalid()
            } else if !no_trigger {
                trigger_invalid()
            } else {
                Ok(())
            }
        }
        order_type::LIMIT => {
            if !no_trigger {
                trigger_invalid()
            } else if ioc == no_expiry {
                Ok(())
            } else {
                expiry_invalid()
            }
        }
        order_type::STOP_LOSS | order_type::TAKE_PROFIT => {
            if !ioc {
                tif_invalid()
            } else if no_trigger {
                trigger_invalid()
            } else if no_expiry {
                expiry_invalid()
            } else {
                Ok(())
            }
        }
        order_type::STOP_LOSS_LIMIT | order_type::TAKE_PROFIT_LIMIT => {
            if no_trigger {
                trigger_invalid()
            } else if no_expiry {
                expiry_invalid()
            } else {
                Ok(())
            }
        }
        order_type::TWAP => {
            if order.time_in_force != time_in_force::GTT {
                tif_invalid()
            } else if !no_trigger {
                trigger_invalid()
            } else if no_expiry {
                expiry_invalid()
            } else {
                Ok(())
            }
        }
        _ => Err("OrderType is not valid".to_owned()),
    }
}

/// Validates a cancel of `index` in `market` (Go's
/// `L2CancelOrderTxInfo.Validate`).
fn validate_cancel(market: i64, index: i64) -> Result<(), String> {
    if !valid_market(market) {
        return Err("MarketIndex is not valid".to_owned());
    }
    if index < MIN_CLIENT_ORDER_INDEX {
        return Err(format!(
            "OrderIndex should not be less than {MIN_ORDER_INDEX}"
        ));
    }
    if index > MAX_ORDER_INDEX {
        return Err(format!(
            "OrderIndex should not be larger than {MAX_ORDER_INDEX}"
        ));
    }
    Ok(())
}

/// Validates `modify` (Go's `L2ModifyOrderTxInfo.Validate`).
fn validate_modify(modify: &ModifyOrder) -> Result<(), String> {
    if !valid_market(modify.market_index) {
        return Err("MarketIndex is not valid".to_owned());
    }
    if modify.index < MIN_CLIENT_ORDER_INDEX {
        return Err(format!(
            "ClientOrderIndex should not be less than {MIN_CLIENT_ORDER_INDEX}"
        ));
    }
    if modify.index > MAX_ORDER_INDEX {
        return Err(format!(
            "ClientOrderIndex should not be larger than {MAX_CLIENT_ORDER_INDEX}"
        ));
    }
    if modify.base_amount != 0 && modify.base_amount < 1 {
        return Err(base_too_low());
    }
    if modify.base_amount > MAX_BASE_AMOUNT {
        return Err(format!(
            "BaseAmount should not be larger than {MAX_BASE_AMOUNT}"
        ));
    }
    if modify.price < 1 {
        return Err("OrderPrice should not be less than 1".to_owned());
    }
    Ok(())
}

/// Returns the field element of the integer `value` (Go's
/// `GoldilocksField(int64)` conversion).
fn element(value: i64) -> Gl {
    Gl::new(u64::from_ne_bytes(value.to_ne_bytes()))
}

impl Tx {
    /// Returns the transaction type.
    pub const fn tx_type(&self) -> u8 {
        match self.body {
            TxBody::Create(_) => TX_TYPE_CREATE_ORDER,
            TxBody::Cancel { .. } => TX_TYPE_CANCEL_ORDER,
            TxBody::Modify(_) => TX_TYPE_MODIFY_ORDER,
        }
    }

    /// Validates the transaction like the native signer; returns its error
    /// text.
    ///
    /// # Errors
    ///
    /// The Go `Validate` message of the first failed check.
    pub fn validate(&self) -> Result<(), String> {
        check_account(self.account_index, self.api_key_index)?;
        match &self.body {
            TxBody::Create(order) => validate_create(order)?,
            TxBody::Cancel {
                market_index,
                index,
            } => validate_cancel(*market_index, *index)?,
            TxBody::Modify(modify) => validate_modify(modify)?,
        }
        check_nonce_and_expiry(self.nonce, self.expired_at)
    }

    /// Returns the hash the signature covers on chain `chain_id`: 40
    /// little-endian bytes of a GF(p^5) element.
    pub fn hash(&self, chain_id: u32) -> [u8; 40] {
        let mut elements = vec![
            Gl::new(u64::from(chain_id)),
            Gl::new(u64::from(self.tx_type())),
            element(self.nonce),
            element(self.expired_at),
            element(self.account_index),
            Gl::new(u64::from(self.api_key_index)),
        ];
        match &self.body {
            TxBody::Create(o) => elements.extend([
                element(o.market_index),
                element(o.client_order_index),
                element(o.base_amount),
                Gl::new(u64::from(o.price)),
                Gl::new(u64::from(o.is_ask)),
                Gl::new(u64::from(o.order_type)),
                Gl::new(u64::from(o.time_in_force)),
                Gl::new(u64::from(o.reduce_only)),
                Gl::new(u64::from(o.trigger_price)),
                element(o.order_expiry),
            ]),
            TxBody::Cancel {
                market_index,
                index,
            } => elements.extend([element(*market_index), element(*index)]),
            TxBody::Modify(m) => elements.extend([
                element(m.market_index),
                element(m.index),
                element(m.base_amount),
                Gl::new(u64::from(m.price)),
                Gl::new(u64::from(m.trigger_price)),
            ]),
        }
        lighter_crypto::hash_to_quintic(&elements).to_le_bytes()
    }

    /// Returns the `tx_info` JSON with the signature `sig`, byte for byte
    /// as Go's `encoding/json` writes the transaction.
    pub fn to_json(&self, sig: &[u8; 80]) -> String {
        let head = format!(
            "{{\"AccountIndex\":{},\"ApiKeyIndex\":{}",
            self.account_index, self.api_key_index
        );
        let body = match &self.body {
            TxBody::Create(o) => format!(
                ",\"MarketIndex\":{},\"ClientOrderIndex\":{},\"BaseAmount\":{},\"Price\":{},\
                 \"IsAsk\":{},\"Type\":{},\"TimeInForce\":{},\"ReduceOnly\":{},\
                 \"TriggerPrice\":{},\"OrderExpiry\":{}",
                o.market_index,
                o.client_order_index,
                o.base_amount,
                o.price,
                o.is_ask,
                o.order_type,
                o.time_in_force,
                o.reduce_only,
                o.trigger_price,
                o.order_expiry
            ),
            TxBody::Cancel {
                market_index,
                index,
            } => format!(",\"MarketIndex\":{market_index},\"Index\":{index}"),
            TxBody::Modify(m) => format!(
                ",\"MarketIndex\":{},\"Index\":{},\"BaseAmount\":{},\"Price\":{},\
                 \"TriggerPrice\":{}",
                m.market_index, m.index, m.base_amount, m.price, m.trigger_price
            ),
        };
        format!(
            "{head}{body},\"ExpiredAt\":{},\"Nonce\":{},\"Sig\":\"{}\",\"L2TxAttributes\":null}}",
            self.expired_at,
            self.nonce,
            data_encoding::BASE64.encode(sig)
        )
    }
}

/// An API private key (a scalar of the ECgFp5 group) and its public key.
#[derive(Clone)]
pub struct ApiKey {
    /// The secret scalar.
    secret: Scalar,
    /// The encoded public key.
    public: Fp5,
}

impl std::fmt::Debug for ApiKey {
    /// Writes the public key only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ApiKey(public={})", self.public_key_hex())
    }
}

impl ApiKey {
    /// Parses the hex `private_key` like the SDK: `0x` stripped by the
    /// Python client and again by Go's `NewTxClient`, then exactly 40
    /// bytes.
    ///
    /// # Errors
    ///
    /// The Go error text (never containing the key).
    pub fn parse(private_key: &str) -> Result<Self, String> {
        let mut text = private_key.strip_prefix("0x").unwrap_or(private_key);
        if text.len() < 2 {
            return Err("empty private key".to_owned());
        }
        text = text.strip_prefix("0x").unwrap_or(text);
        let bytes = data_encoding::HEXLOWER_PERMISSIVE
            .decode(text.as_bytes())
            .map_err(|_| "encoding/hex: invalid private key".to_owned())?;
        let Ok(bytes) = <[u8; 40]>::try_from(bytes.as_slice()) else {
            return Err(format!(
                "invalid private key length. expected: 40 got: {}",
                bytes.len()
            ));
        };
        Ok(Self::from_bytes(&bytes))
    }

    /// Returns the key of the 40 little-endian `bytes` (reduced modulo the
    /// group order).
    pub fn from_bytes(bytes: &[u8; 40]) -> Self {
        let secret = Scalar::from_le_bytes(bytes);
        Self {
            secret,
            public: lighter_crypto::public_key(&secret),
        }
    }

    /// Returns the secret scalar.
    pub const fn secret(&self) -> &Scalar {
        &self.secret
    }

    /// Returns the encoded public key.
    pub const fn public_key(&self) -> Fp5 {
        self.public
    }

    /// Returns the public key as Lighter registers it: 80 lowercase hex
    /// digits without `0x`.
    pub fn public_key_hex(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.public.to_le_bytes())
    }

    /// Signs the 40-byte `hash` with a random nonce.
    ///
    /// # Errors
    ///
    /// Go's panic text when the system has no randomness.
    pub fn sign_hash(&self, hash: &[u8; 40]) -> Result<[u8; 80], String> {
        lighter_crypto::sign(Fp5::from_le_bytes(hash), &self.secret)
            .map_err(|_| "panic: failed to read random bytes into buffer".to_owned())
    }
}

/// Returns the 40-byte Poseidon2 hash of an auth token `message`.
///
/// # Errors
///
/// When the message bytes are not field elements (never for the ASCII
/// messages tokens use).
pub fn auth_message_hash(message: &str) -> Result<[u8; 40], String> {
    let elements = lighter_crypto::elements_of_bytes(message.as_bytes())?;
    Ok(lighter_crypto::hash_to_quintic(&elements).to_le_bytes())
}

/// The native signer of one `(account index, API key index)`: Go's
/// `TxClient`.
#[derive(Debug, Clone)]
pub struct TxSigner {
    /// API key.
    key: ApiKey,
    /// Lighter chain id (304 mainnet, 300 testnet).
    chain_id: u32,
    /// Account index.
    account_index: i64,
    /// API key index.
    api_key_index: u8,
}

impl TxSigner {
    /// Creates the signer like `SignerClient(...)` and Go's
    /// `CreateClient`.
    ///
    /// # Errors
    ///
    /// The Go error text: an account index below 1 or an unreadable key.
    pub fn new(
        private_key: &str,
        chain_id: u32,
        account_index: i64,
        api_key_index: u8,
    ) -> Result<Self, String> {
        if account_index <= 0 {
            return Err("invalid account index".to_owned());
        }
        let key = ApiKey::parse(private_key)
            .map_err(|err| format!("error occurred when creating TxClient. err: {err}"))?;
        Ok(Self {
            key,
            chain_id,
            account_index,
            api_key_index,
        })
    }

    /// Returns the API key.
    pub const fn key(&self) -> &ApiKey {
        &self.key
    }

    /// Returns the chain id.
    pub const fn chain_id(&self) -> u32 {
        self.chain_id
    }

    /// Returns the auth token valid until `deadline_s` (epoch seconds).
    ///
    /// # Errors
    ///
    /// The Go error text.
    pub fn auth_token(&self, deadline_s: i64) -> Result<String, String> {
        let message = format!("{deadline_s}:{}:{}", self.account_index, self.api_key_index);
        let signature = self.key.sign_hash(&auth_message_hash(&message)?)?;
        Ok(format!(
            "{message}:{}",
            data_encoding::HEXLOWER.encode(&signature)
        ))
    }

    /// Returns the transaction `body` with `nonce`, signed at `now_ms`:
    /// `ExpiredAt` is `now_ms + 599 s` and an order expiry of `-1` becomes
    /// `now_ms + 28 days`.
    pub fn transaction(&self, body: TxBody, nonce: i64, now_ms: i64) -> Tx {
        let body = match body {
            TxBody::Create(mut order) => {
                if order.order_expiry == -1 {
                    order.order_expiry = now_ms + ORDER_EXPIRY_MS;
                }
                TxBody::Create(order)
            }
            other => other,
        };
        Tx {
            account_index: self.account_index,
            api_key_index: self.api_key_index,
            body,
            expired_at: now_ms + TX_EXPIRY_MS,
            nonce,
        }
    }

    /// Validates, hashes and signs `tx`.
    ///
    /// # Errors
    ///
    /// The Go validation error text.
    pub fn sign(&self, tx: &Tx) -> Result<SignedTx, String> {
        tx.validate()?;
        let hash = tx.hash(self.chain_id);
        let sig = self.key.sign_hash(&hash)?;
        Ok(SignedTx {
            tx_type: tx.tx_type(),
            tx_info: tx.to_json(&sig),
            tx_hash: data_encoding::HEXLOWER.encode(&hash),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns an obviously fake key (`11` repeated).
    fn signer() -> TxSigner {
        TxSigner::new(&"11".repeat(40), 304, 7, 5).expect("the fake key parses")
    }

    /// Refuses account indexes below one and malformed keys like Go.
    #[test]
    fn creation_errors() {
        assert_eq!(
            TxSigner::new(&"11".repeat(40), 304, 0, 5).unwrap_err(),
            "invalid account index"
        );
        assert!(TxSigner::new("0x0x", 304, 7, 5).is_err());
        assert!(TxSigner::new(&"11".repeat(39), 304, 7, 5).is_err());
        assert!(TxSigner::new(&format!("0x0x{}", "11".repeat(40)), 304, 7, 5).is_ok());
        assert!(TxSigner::new(&"AB".repeat(40), 304, 7, 5).is_ok());
    }

    /// Fills the expiries from the signing time.
    #[test]
    fn expiries_follow_the_clock() {
        let order = CreateOrder {
            market_index: 1,
            client_order_index: 9,
            base_amount: 100,
            price: 2_000,
            is_ask: 0,
            order_type: order_type::LIMIT,
            time_in_force: time_in_force::GTT,
            reduce_only: 0,
            trigger_price: 0,
            order_expiry: -1,
        };
        let tx = signer().transaction(TxBody::Create(order), 3, 1_000);
        assert_eq!(tx.expired_at, 1_000 + TX_EXPIRY_MS);
        let TxBody::Create(filled) = tx.body else {
            panic!("a create stays a create");
        };
        assert_eq!(filled.order_expiry, 1_000 + ORDER_EXPIRY_MS);
        let signed = signer().sign(&tx).expect("the order is valid");
        assert_eq!(signed.tx_type, 14);
        assert_eq!(signed.tx_hash.len(), 80);
        assert!(signed.tx_info.ends_with("\"L2TxAttributes\":null}"));
    }

    /// Validates order types, indexes and amounts with Go's messages.
    #[test]
    fn validation_messages() {
        let s = signer();
        let base = CreateOrder {
            market_index: 1,
            client_order_index: 9,
            base_amount: 100,
            price: 2_000,
            is_ask: 1,
            order_type: order_type::MARKET,
            time_in_force: time_in_force::IOC,
            reduce_only: 0,
            trigger_price: 0,
            order_expiry: 0,
        };
        let check = |order: CreateOrder| {
            s.sign(&s.transaction(TxBody::Create(order), 1, 1_000))
                .map(|_| ())
        };
        assert_eq!(check(base), Ok(()));
        assert_eq!(
            check(CreateOrder {
                base_amount: 0,
                ..base
            }),
            Err(base_too_low())
        );
        assert_eq!(
            check(CreateOrder { price: 0, ..base }),
            Err("OrderPrice should not be less than 1".to_owned())
        );
        assert_eq!(
            check(CreateOrder {
                market_index: 255,
                ..base
            }),
            Err("MarketIndex is not valid".to_owned())
        );
        assert_eq!(
            check(CreateOrder {
                order_expiry: -1,
                ..base
            }),
            Err("OrderExpiry is invalid".to_owned())
        );
        let cancel = TxBody::Cancel {
            market_index: 1,
            index: 0,
        };
        assert_eq!(
            s.sign(&s.transaction(cancel, 1, 1_000)).map(|_| ()),
            Err("OrderIndex should not be less than 281474976710656".to_owned())
        );
        let valid = TxBody::Cancel {
            market_index: 1,
            index: 5,
        };
        assert_eq!(
            s.sign(&s.transaction(valid, -1, 1_000)).map(|_| ()),
            Err("AccountNonce should not be less than 0".to_owned())
        );
    }

    /// Signs auth tokens that verify under the public key.
    #[test]
    fn auth_tokens_verify() {
        let s = signer();
        let token = s.auth_token(1_795_025_200).expect("tokens sign");
        let (message, sig_hex) = token.rsplit_once(':').expect("the token has a signature");
        assert_eq!(message, "1795025200:7:5");
        let sig: [u8; 80] = data_encoding::HEXLOWER
            .decode(sig_hex.as_bytes())
            .expect("the signature is hex")
            .try_into()
            .expect("signatures are 80 bytes");
        let hash = auth_message_hash(message).expect("ASCII hashes");
        assert!(lighter_crypto::verify(
            s.key().public_key(),
            Fp5::from_le_bytes(&hash),
            &sig
        ));
    }
}
