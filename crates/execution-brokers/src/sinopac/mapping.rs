// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pure mappings of the SinoPac adapter (the "Pure mappings" section of
//! `adapters/brokers/sinopac.py`): order fields, client-id tags, statuses,
//! listings and identifier masking.
//!
//! SDK values reach Rust as the JSON the sidecar writes; the helpers here
//! read them with the same Python conversions the Python adapter applies
//! to the SDK objects (`int(str(x or 0))`, `float(x or 0.0)`, `str(x)`).

use std::sync::LazyLock;

use joseph_execution_core::domain::equities::{self, LotKind};
use joseph_execution_core::enums::{OrderSide, OrderState, OrderType, TimeInForce};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{PortResult, VenueOrderRequest, VenueOrderState};
use regex::Regex;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::base;
use crate::pyfloat;

/// Board-lot orders (quantities in lots of `contract.unit` shares).
pub const COMMON: &str = "Common";
/// Intraday odd-lot orders (quantities in shares).
pub const ODD: &str = "IntradayOdd";
/// The emerging board, never routed.
pub const EMERGING: &str = "OES";
/// Trade statuses of orders still working at the exchange.
const WORKING: &[&str] = &["PendingSubmit", "PreSubmitted", "Submitted"];
/// Alphabet of the `custom_field` tag.
const TAG_ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// SDK exception names that mean the order was refused before it left,
/// so the outcome is known; the sidecar's own refusals (unknown contract,
/// account or client, missing SDK) count as well.
pub const REFUSED: &[&str] = &[
    "ValidationError",
    "ShioajiValueError",
    "ShioajiTypeError",
    "AccountNotSignError",
    "AccountNotProvideError",
    "ShioajiPermissionError",
    "CaError",
    "CaExpiredError",
    "CaPasswordError",
    "UnknownContract",
    "UnknownAccount",
    "NoClient",
    "ImportError",
];

/// Stock accounts with or without the branch (`9A95-0000001`,
/// `0000001`).
static ACCOUNT_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:[0-9A-Z]{4}-)?\d{7}\b").expect("the account pattern is valid")
});
/// Taiwan national or resident ids (`A123456789`, old-style
/// `AB12345678`).
static PERSON_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[A-Z][A-Z1-9]\d{8}\b").expect("the person-id pattern is valid")
});

/// Returns the Shioaji contract group (`TSE`, `OTC`) of Joseph `venue`.
pub fn sj_group(venue: &str) -> Option<&'static str> {
    match venue {
        "twse" => Some("TSE"),
        "tpex" => Some("OTC"),
        _ => None,
    }
}

/// Derives the 6-character `custom_field` of `client_order_id`: the first
/// 8 bytes of its SHA-256 in base 36, least significant digit first.
pub fn tag(client_order_id: &str) -> String {
    let digest = Sha256::digest(client_order_id.as_bytes());
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let mut number = u64::from_be_bytes(bytes);
    let mut chars = String::with_capacity(6);
    for _ in 0..6 {
        let digit = usize::try_from(number % 36).unwrap_or(0);
        number /= 36;
        chars.push(char::from(TAG_ALPHABET[digit]));
    }
    chars
}

/// Returns Python's `int(str(value or 0))` of an SDK value; `None` where
/// Python raises.
pub fn py_int(value: &Value) -> Option<i64> {
    match value {
        Value::Null | Value::Bool(false) => Some(0),
        Value::Bool(true) => None,
        Value::Number(number) => {
            let text = number.to_string();
            if text.chars().all(|c| c.is_ascii_digit() || c == '-') {
                text.parse().ok()
            } else if pyfloat::parse(&text) == Some(0.0) {
                // A falsy 0.0 becomes the int 0 before str().
                Some(0)
            } else {
                None
            }
        }
        Value::String(text) if text.is_empty() => Some(0),
        Value::String(text) => text.trim().replace('_', "").parse().ok(),
        _ => None,
    }
}

/// Returns Python's `float(value or 0.0)` of an SDK value; `None` where
/// Python raises.
pub fn py_float(value: &Value) -> Option<f64> {
    match value {
        Value::Null | Value::Bool(false) => Some(0.0),
        Value::Bool(true) => Some(1.0),
        Value::Number(number) => pyfloat::parse(&number.to_string()),
        Value::String(text) if text.is_empty() => Some(0.0),
        Value::String(text) => pyfloat::parse(text),
        _ => None,
    }
}

/// Returns `exact_decimal(float(value or 0.0))` of an SDK value (zero
/// where Python would fail).
pub fn exact_decimal(value: &Value) -> Decimal {
    py_float(value)
        .and_then(pyfloat::to_decimal)
        .unwrap_or(Decimal::ZERO)
}

/// Returns Python's `str(value)` of a JSON value (`None`, `True`, numbers
/// as written, strings as they are).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Returns Python truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => pyfloat::parse(&n.to_string()).is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// The `sj.StockOrder` fields of one order (the account is added by the
/// sidecar).
#[derive(Debug, Clone, PartialEq)]
pub struct StockOrder {
    /// `Buy` or `Sell`.
    pub action: &'static str,
    /// Price (0.0 for market orders).
    pub price: f64,
    /// Lots (Common) or shares (IntradayOdd).
    pub quantity: i64,
    /// `LMT` or `MKT`.
    pub price_type: &'static str,
    /// `ROD`, `IOC` or `FOK`.
    pub time_in_force: &'static str,
    /// `Common` or `IntradayOdd`.
    pub order_lot: &'static str,
    /// `Cash`.
    pub order_cond: &'static str,
    /// Client-id tag.
    pub custom_field: String,
}

impl StockOrder {
    /// Returns the fields as the JSON the sidecar passes to
    /// `sj.StockOrder` (the price as a float literal).
    pub fn to_json(&self) -> Value {
        let price: Value = serde_json::from_str(&pyfloat::repr(self.price)).unwrap_or(Value::Null);
        json!({
            "action": self.action,
            "price": price,
            "quantity": self.quantity,
            "price_type": self.price_type,
            "time_in_force": self.time_in_force,
            "order_lot": self.order_lot,
            "order_cond": self.order_cond,
            "custom_field": self.custom_field,
        })
    }
}

/// Maps `request` to `sj.StockOrder` fields for a board lot of `unit`
/// shares.
///
/// # Errors
///
/// Refusals before sending: GTC and other unavailable time in force
/// values, stop orders, mixed or fractional quantities, and odd lots that
/// are not limit ROD orders.
pub fn order_fields(request: &VenueOrderRequest, unit: i64) -> PortResult<StockOrder> {
    let tif = match request.time_in_force {
        TimeInForce::Day => "ROD",
        TimeInForce::Ioc => "IOC",
        TimeInForce::Fok => "FOK",
        other => {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                format!(
                    "time in force {} is not available for Taiwan stock orders (ROD/IOC/FOK)",
                    other.as_str()
                ),
            ));
        }
    };
    let (price_type, price) = match request.order_type {
        OrderType::Market => ("MKT", 0.0),
        OrderType::Limit => {
            let limit = request.limit_price.ok_or_else(|| {
                ExecutionError::new(ErrorCode::Internal, "LIMIT orders carry a limit price")
            })?;
            ("LMT", base::exact_float(limit)?)
        }
        _ => {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "Shioaji stock orders are limit or market orders only",
            ));
        }
    };
    let quantity = request.quantity_base;
    let kind = equities::lot_kind(quantity, Some(Decimal::from(unit)));
    let whole = joseph_execution_core::decimals::is_multiple(quantity, Decimal::ONE);
    if kind == LotKind::Mixed || !whole {
        return Err(ExecutionError::adapter_unavailable(
            ErrorCode::InvalidLotSize,
            "Taiwan orders are whole board lots or one odd lot",
        ));
    }
    let shares: i64 = quantity.trunc().to_string().parse().unwrap_or(0);
    let (lot, count) = if kind == LotKind::Odd {
        if price_type != "LMT" || tif != "ROD" {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "intraday odd-lot orders are limit ROD only",
            ));
        }
        (ODD, shares)
    } else {
        (COMMON, shares.div_euclid(unit.max(1)))
    };
    Ok(StockOrder {
        action: if request.side == OrderSide::Buy {
            "Buy"
        } else {
            "Sell"
        },
        price,
        quantity: count,
        price_type,
        time_in_force: tif,
        order_lot: lot,
        order_cond: "Cash",
        custom_field: tag(&request.client_order_id),
    })
}

/// Converts the SDK `quantity` to shares: lots of `unit` for Common
/// orders, shares for odd lots; `None` where Python raises.
pub fn shares(quantity: &Value, lot: &str, unit: i64) -> Option<Decimal> {
    let count = Decimal::from(py_int(quantity)?);
    Some(if lot == COMMON {
        count * Decimal::from(unit)
    } else {
        count
    })
}

/// A `sj.Trade` as the sidecar serializes it.
#[derive(Debug, Clone, PartialEq)]
pub struct SjTrade {
    /// Trade (order) id.
    pub id: String,
    /// `Buy` or `Sell`.
    pub action: String,
    /// Order quantity (lots or shares).
    pub quantity: Value,
    /// `Common` or `IntradayOdd` (empty when unknown).
    pub order_lot: String,
    /// Client-id tag.
    pub custom_field: String,
    /// Status text.
    pub status: String,
    /// Dealt quantity.
    pub deal_quantity: Value,
    /// Status message.
    pub msg: Option<String>,
    /// Contract code.
    pub code: String,
    /// Contract exchange (`TSE`, `OTC`, ...).
    pub exchange: String,
}

impl SjTrade {
    /// Reads a trade view; `None` for anything else.
    pub fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |key: &str| -> String {
            object
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let contract = object.get("contract").and_then(Value::as_object);
        let contract_text = |key: &str| -> String {
            contract
                .and_then(|c| c.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Some(Self {
            id: text("id"),
            action: text("action"),
            quantity: object.get("quantity").cloned().unwrap_or(Value::Null),
            order_lot: text("order_lot"),
            custom_field: text("custom_field"),
            status: text("status"),
            deal_quantity: object.get("deal_quantity").cloned().unwrap_or(Value::Null),
            msg: object.get("msg").and_then(Value::as_str).map(str::to_owned),
            code: contract_text("code"),
            exchange: contract_text("exchange"),
        })
    }
}

/// Maps the status of `trade` to a venue state; `None` for statuses with
/// unclear meaning (Inactive).
pub fn map_status(trade: &SjTrade) -> Option<OrderState> {
    let deal = py_int(&trade.deal_quantity)?;
    let status = trade.status.as_str();
    if WORKING.contains(&status) {
        return Some(if deal > 0 {
            OrderState::PartiallyFilled
        } else {
            OrderState::Acknowledged
        });
    }
    match status {
        "PartFilled" => Some(OrderState::PartiallyFilled),
        "Filled" => Some(OrderState::Filled),
        "Cancelled" => Some(OrderState::Canceled),
        "Failed" => Some(OrderState::Rejected),
        _ => None,
    }
}

/// Masks account numbers and person ids in SDK `text`: `known_ids` and
/// Taiwan-id-shaped words become `***`; `known_accounts` (and their part
/// after the branch), longest first in one pass, and account-shaped words
/// become their [`base::mask`] form.
pub fn mask_identifiers(text: &str, known_accounts: &[String], known_ids: &[String]) -> String {
    let mut ids: Vec<&String> = known_ids.iter().filter(|i| !i.is_empty()).collect();
    ids.sort();
    ids.dedup();
    ids.sort_by_key(|i| std::cmp::Reverse(i.len()));
    let mut text = text.to_owned();
    for id in ids {
        text = text.replace(id.as_str(), "***");
    }
    text = PERSON_ID.replace_all(&text, "***").into_owned();
    let mut numbers: Vec<String> = Vec::new();
    for number in known_accounts.iter().filter(|n| !n.is_empty()) {
        numbers.push(number.clone());
        let tail = number.rsplit_once('-').map_or(number.as_str(), |(_, t)| t);
        numbers.push(tail.to_owned());
    }
    numbers.retain(|n| !n.is_empty());
    numbers.sort();
    numbers.dedup();
    numbers.sort_by_key(|n| std::cmp::Reverse(n.len()));
    if !numbers.is_empty() {
        let pattern = numbers
            .iter()
            .map(|n| regex::escape(n))
            .collect::<Vec<_>>()
            .join("|");
        if let Ok(known) = Regex::new(&pattern) {
            text = known
                .replace_all(&text, |caps: &regex::Captures<'_>| base::mask(&caps[0]))
                .into_owned();
        }
    }
    ACCOUNT_NUMBER
        .replace_all(&text, |caps: &regex::Captures<'_>| base::mask(&caps[0]))
        .into_owned()
}

/// Builds the venue state of `trade` for `client_order_id` with `unit`
/// shares per lot at `now_ms`; `mask` cleans the SDK message that becomes
/// the reason of rejected and canceled orders. `None` when the status is
/// unclear.
pub fn venue_state(
    client_order_id: &str,
    trade: &SjTrade,
    unit: i64,
    now_ms: i64,
    mask: &dyn Fn(&str) -> String,
) -> Option<VenueOrderState> {
    let status = map_status(trade)?;
    let lot = if trade.order_lot.is_empty() {
        COMMON
    } else {
        trade.order_lot.as_str()
    };
    let final_state = matches!(status, OrderState::Rejected | OrderState::Canceled);
    let reason = match &trade.msg {
        Some(message) if !message.is_empty() && final_state => Some(mask(message)),
        _ => None,
    };
    Some(VenueOrderState {
        client_order_id: client_order_id.to_owned(),
        exchange_order_id: (!trade.id.is_empty()).then(|| trade.id.clone()),
        status,
        filled_base: shares(&trade.deal_quantity, lot, unit)?,
        reason,
        ts_ms: now_ms,
    })
}

/// Builds the Joseph fill id of deal `seq` of trade `trade_id`.
pub fn fill_key(trade_id: &str, seq: &str) -> String {
    format!("sinopac-{trade_id}-{seq}")
}

/// Guesses the market type of a Taiwan `code` (ETF codes start with 00).
pub fn market_type(code: &str) -> &'static str {
    if code.starts_with("00") {
        "etf"
    } else {
        "stock"
    }
}

/// Maps a Shioaji `exchange` to a Joseph venue; `None` for exchanges
/// Joseph does not route (e.g. the emerging board `OES`).
pub fn venue_of(exchange: &str) -> Option<&'static str> {
    match exchange {
        "TSE" | "TWSE" => Some("twse"),
        "OTC" => Some("tpex"),
        _ => None,
    }
}

/// Builds the Joseph instrument id of `code` listed on `exchange`; `None`
/// for any exchange but TSE and OTC.
pub fn instrument_id(code: &str, exchange: &str) -> Option<String> {
    let venue = venue_of(exchange)?;
    Some(format!("{venue}:{}:{code}", market_type(code)))
}

/// Describes a holding of `code` outside TWSE and TPEx: an id namespaced
/// by the Shioaji `exchange` (or `unknown`), never by a Joseph venue, and
/// a note explaining why Joseph does not manage it.
pub fn unmanaged_holding(code: &str, exchange: &str) -> (String, String) {
    let lower = exchange.to_lowercase();
    let place = if lower.is_empty() { "unknown" } else { &lower };
    let held = format!("{place}:{}:{code}", market_type(code));
    let note = if exchange == EMERGING {
        format!(
            "{code} is an emerging-board (興櫃) holding; Joseph routes TWSE and TPEx listings \
             only and does not manage it."
        )
    } else if !exchange.is_empty() {
        format!(
            "{code} is listed on Shioaji exchange {exchange}, not TWSE or TPEx; Joseph does not \
             manage it."
        )
    } else {
        format!(
            "{code} is not in Shioaji's contract list, so its exchange is unknown; Joseph does \
             not manage it."
        )
    };
    (held, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks tags and helpers (Python `test_tags_and_helpers`).
    #[test]
    fn tags_and_helpers() {
        let tag_value = tag("j0193f0a0b1c2777777777777777777");
        assert_eq!(tag_value.len(), 6);
        assert!(
            tag_value
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        );
        assert_ne!(tag("a"), tag("b"));
        assert_eq!(shares(&json!(2), COMMON, 1000), Some(Decimal::from(2000)));
        assert_eq!(shares(&json!(7), ODD, 1000), Some(Decimal::from(7)));
        assert_eq!(market_type("0050"), "etf");
        assert_eq!(market_type("2330"), "stock");
        let inactive = SjTrade {
            id: "t".into(),
            action: "Buy".into(),
            quantity: json!(1),
            order_lot: COMMON.into(),
            custom_field: String::new(),
            status: "Inactive".into(),
            deal_quantity: json!(0),
            msg: None,
            code: "2330".into(),
            exchange: "TSE".into(),
        };
        assert_eq!(map_status(&inactive), None);
        assert_eq!(py_int(&json!("2")), Some(2));
        assert_eq!(py_int(&json!(2.5)), None);
        assert_eq!(py_str(&Value::Null), "None");
    }

    /// Checks the exchange helpers (Python `test_exchange_mapping_helpers`).
    #[test]
    fn exchange_mapping_helpers() {
        assert_eq!(venue_of("TSE"), Some("twse"));
        assert_eq!(venue_of("OTC"), Some("tpex"));
        assert_eq!(venue_of("OES"), None);
        assert_eq!(instrument_id("00679B", "OTC").unwrap(), "tpex:etf:00679B");
        assert_eq!(instrument_id("2330", "TSE").unwrap(), "twse:stock:2330");
        assert_eq!(instrument_id("2330", ""), None);
        let (emerging, note) = unmanaged_holding("7777", "OES");
        assert_eq!(emerging, "oes:stock:7777");
        assert!(note.contains("興櫃"));
        let (unknown, note) = unmanaged_holding("9999", "");
        assert_eq!(unknown, "unknown:stock:9999");
        assert!(note.contains("not in Shioaji's contract list"));
        let (other, note) = unmanaged_holding("01234T", "XYZ");
        assert_eq!(other, "xyz:stock:01234T");
        assert!(note.contains("exchange XYZ"));
    }

    /// Checks identifier masking (Python session-event masking test).
    #[test]
    fn masks_identifiers() {
        let accounts = vec!["9A95-0000001".to_owned()];
        let ids = vec!["A123456789".to_owned()];
        let masked = mask_identifiers(
            "Login as A123456789 (spouse B287654321) for accounts 9A95-0000001, 0000002 and \
             odd-7 at host 203.66.91.161:80",
            &accounts,
            &ids,
        );
        assert!(masked.contains("***0001") && masked.contains("***0002"));
        assert!(masked.contains("host 203.66.91.161:80"));
        for secret in [
            "9A95-0000001",
            "0000001",
            "0000002",
            "A123456789",
            "B287654321",
        ] {
            assert!(!masked.contains(secret), "{masked}");
        }
        assert_eq!(
            mask_identifiers("XY-12AB34 and 12AB34", &["XY-12AB34".to_owned()], &[]),
            "***AB34 and ***AB34"
        );
    }
}
