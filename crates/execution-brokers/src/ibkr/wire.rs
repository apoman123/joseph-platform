// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The subset of the TWS API socket protocol the IBKR adapter needs.
//!
//! The adapter speaks the text protocol exactly as `ib_async` 2.1 does: it
//! offers client versions `v157..178`, frames every message with a 4-byte
//! big-endian length and separates fields with NUL. Requests are encoded
//! field by field like `ib_async.client.Client` (same defaults, the same
//! "unset" conventions and Python's `str(float)` for prices), and incoming
//! messages are decoded like `ib_async.decoder.Decoder`, including the
//! per-server-version conditionals of `openOrder`, `completedOrder`,
//! `contractData` and `execDetails`. The golden vectors in
//! `tests/fixtures/broker-goldens.json`, recorded from `ib_async`, pin both
//! directions byte for byte.

use std::collections::BTreeMap;

use crate::pyfloat::{self, UNSET_DOUBLE};

/// Lowest client (and server) protocol version offered (`ib_async`).
pub const MIN_CLIENT_VERSION: i64 = 157;
/// Highest client protocol version offered (`ib_async`).
pub const MAX_CLIENT_VERSION: i64 = 178;
/// IBKR's "unset" integer (`2**31 - 1`).
pub const UNSET_INTEGER: i64 = 2_147_483_647;

/// A malformed incoming message (`ib_async` logs and drops it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(pub String);

impl std::fmt::Display for DecodeError {
    /// Writes the reason.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

/// Result of a decoding step.
pub type DecodeResult<T> = Result<T, DecodeError>;

/// A Python value of an `ib_async` dataclass field, typed like the field's
/// default (the decoder's `parse` and the client's `send` both dispatch on
/// that type).
#[derive(Debug, Clone, PartialEq)]
pub enum Py {
    /// `int`.
    Int(i64),
    /// `float`.
    Float(f64),
    /// `bool`.
    Bool(bool),
    /// `str`.
    Str(String),
    /// `decimal.Decimal` (prices the adapter sets).
    Dec(rust_decimal::Decimal),
    /// `None`.
    None,
    /// A list of `TagValue`s.
    Tags(Vec<(String, String)>),
    /// Order conditions as their raw fields (never re-sent).
    Conditions(Vec<Vec<String>>),
}

impl Py {
    /// Returns the field text `ib_async`'s `send` writes for the value.
    pub fn to_field(&self) -> String {
        match self {
            Self::Int(v) if *v == UNSET_INTEGER => String::new(),
            Self::Int(v) => v.to_string(),
            Self::Float(v) if *v == UNSET_DOUBLE => String::new(),
            Self::Float(v) if *v == f64::INFINITY => "Infinite".to_owned(),
            Self::Float(v) => pyfloat::repr(*v),
            Self::Bool(v) => if *v { "1" } else { "0" }.to_owned(),
            Self::Str(v) => v.clone(),
            Self::Dec(v) => v.to_string(),
            Self::None => String::new(),
            Self::Tags(tags) => tags.iter().map(|(t, v)| format!("{t}={v};")).collect(),
            Self::Conditions(conditions) => conditions.len().to_string(),
        }
    }

    /// Returns Python truthiness of the value.
    pub fn truthy(&self) -> bool {
        match self {
            Self::Int(v) => *v != 0,
            Self::Float(v) => *v != 0.0,
            Self::Bool(v) => *v,
            Self::Str(v) => !v.is_empty(),
            Self::Dec(v) => !v.is_zero(),
            Self::None => false,
            Self::Tags(v) => !v.is_empty(),
            Self::Conditions(v) => !v.is_empty(),
        }
    }

    /// Returns the value as an integer (`int(value)` for numbers).
    pub fn as_int(&self) -> i64 {
        match self {
            Self::Int(v) => *v,
            // Python's int() truncates toward zero.
            Self::Float(v) if v.is_finite() => v.trunc() as i64,
            Self::Bool(v) => i64::from(*v),
            Self::Dec(v) => v.trunc().to_string().parse().unwrap_or(0),
            Self::Str(v) => v.trim().parse().unwrap_or(0),
            _ => 0,
        }
    }

    /// Returns the value as a float (`float(value)`).
    pub fn as_float(&self) -> f64 {
        match self {
            Self::Int(v) => *v as f64,
            Self::Float(v) => *v,
            Self::Bool(v) => f64::from(u8::from(*v)),
            Self::Dec(v) => pyfloat::from_decimal(*v),
            Self::Str(v) => pyfloat::parse(v).unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Returns the value as text (`str(value)` for strings, the field text
    /// otherwise).
    pub fn as_text(&self) -> String {
        match self {
            Self::Str(v) => v.clone(),
            Self::None => "None".to_owned(),
            Self::Float(v) => pyfloat::repr(*v),
            other => other.to_field(),
        }
    }
}

/// Type and default of an `ib_async` dataclass field.
#[derive(Debug, Clone, Copy)]
enum Default_ {
    /// `int` default.
    I(i64),
    /// `float` default.
    F(f64),
    /// `bool` default.
    B(bool),
    /// `str` default.
    S(&'static str),
    /// `list` default (empty).
    L,
}

impl Default_ {
    /// Returns the default as a value.
    fn value(self) -> Py {
        match self {
            Self::I(v) => Py::Int(v),
            Self::F(v) => Py::Float(v),
            Self::B(v) => Py::Bool(v),
            Self::S(v) => Py::Str(v.to_owned()),
            Self::L => Py::Tags(Vec::new()),
        }
    }
}

/// Unset integer default.
const UI: Default_ = Default_::I(UNSET_INTEGER);
/// Unset float default.
const UF: Default_ = Default_::F(UNSET_DOUBLE);
/// Empty string default.
const ES: Default_ = Default_::S("");
/// False default.
const FB: Default_ = Default_::B(false);

/// Fields and defaults of `ib_async.order.Order` (2.1).
const ORDER_FIELDS: &[(&str, Default_)] = &[
    ("orderId", Default_::I(0)),
    ("clientId", Default_::I(0)),
    ("permId", Default_::I(0)),
    ("action", ES),
    ("totalQuantity", Default_::F(0.0)),
    ("orderType", ES),
    ("lmtPrice", UF),
    ("auxPrice", UF),
    ("tif", ES),
    ("activeStartTime", ES),
    ("activeStopTime", ES),
    ("ocaGroup", ES),
    ("ocaType", Default_::I(0)),
    ("orderRef", ES),
    ("transmit", Default_::B(true)),
    ("parentId", Default_::I(0)),
    ("blockOrder", FB),
    ("sweepToFill", FB),
    ("displaySize", Default_::I(0)),
    ("triggerMethod", Default_::I(0)),
    ("outsideRth", FB),
    ("hidden", FB),
    ("goodAfterTime", ES),
    ("goodTillDate", ES),
    ("rule80A", ES),
    ("allOrNone", FB),
    ("minQty", UI),
    ("percentOffset", UF),
    ("overridePercentageConstraints", FB),
    ("trailStopPrice", UF),
    ("trailingPercent", UF),
    ("faGroup", ES),
    ("faProfile", ES),
    ("faMethod", ES),
    ("faPercentage", ES),
    ("designatedLocation", ES),
    ("openClose", Default_::S("O")),
    ("origin", Default_::I(0)),
    ("shortSaleSlot", Default_::I(0)),
    ("exemptCode", Default_::I(-1)),
    ("discretionaryAmt", Default_::F(0.0)),
    ("eTradeOnly", FB),
    ("firmQuoteOnly", FB),
    ("nbboPriceCap", UF),
    ("optOutSmartRouting", FB),
    ("auctionStrategy", Default_::I(0)),
    ("startingPrice", UF),
    ("stockRefPrice", UF),
    ("delta", UF),
    ("stockRangeLower", UF),
    ("stockRangeUpper", UF),
    ("randomizePrice", FB),
    ("randomizeSize", FB),
    ("volatility", UF),
    ("volatilityType", UI),
    ("deltaNeutralOrderType", ES),
    ("deltaNeutralAuxPrice", UF),
    ("deltaNeutralConId", Default_::I(0)),
    ("deltaNeutralSettlingFirm", ES),
    ("deltaNeutralClearingAccount", ES),
    ("deltaNeutralClearingIntent", ES),
    ("deltaNeutralOpenClose", ES),
    ("deltaNeutralShortSale", FB),
    ("deltaNeutralShortSaleSlot", Default_::I(0)),
    ("deltaNeutralDesignatedLocation", ES),
    ("continuousUpdate", FB),
    ("referencePriceType", UI),
    ("basisPoints", UF),
    ("basisPointsType", UI),
    ("scaleInitLevelSize", UI),
    ("scaleSubsLevelSize", UI),
    ("scalePriceIncrement", UF),
    ("scalePriceAdjustValue", UF),
    ("scalePriceAdjustInterval", UI),
    ("scaleProfitOffset", UF),
    ("scaleAutoReset", FB),
    ("scaleInitPosition", UI),
    ("scaleInitFillQty", UI),
    ("scaleRandomPercent", FB),
    ("scaleTable", ES),
    ("hedgeType", ES),
    ("hedgeParam", ES),
    ("account", ES),
    ("settlingFirm", ES),
    ("clearingAccount", ES),
    ("clearingIntent", ES),
    ("algoStrategy", ES),
    ("algoParams", Default_::L),
    ("smartComboRoutingParams", Default_::L),
    ("algoId", ES),
    ("whatIf", FB),
    ("notHeld", FB),
    ("solicited", FB),
    ("modelCode", ES),
    ("orderComboLegs", Default_::L),
    ("orderMiscOptions", Default_::L),
    ("referenceContractId", Default_::I(0)),
    ("peggedChangeAmount", Default_::F(0.0)),
    ("isPeggedChangeAmountDecrease", FB),
    ("referenceChangeAmount", Default_::F(0.0)),
    ("referenceExchangeId", ES),
    ("adjustedOrderType", ES),
    ("triggerPrice", UF),
    ("adjustedStopPrice", UF),
    ("adjustedStopLimitPrice", UF),
    ("adjustedTrailingAmount", UF),
    ("adjustableTrailingUnit", Default_::I(0)),
    ("lmtPriceOffset", UF),
    ("conditions", Default_::L),
    ("conditionsCancelOrder", FB),
    ("conditionsIgnoreRth", FB),
    ("extOperator", ES),
    ("softDollarTier.name", ES),
    ("softDollarTier.val", ES),
    ("softDollarTier.displayName", ES),
    ("cashQty", UF),
    ("mifid2DecisionMaker", ES),
    ("mifid2DecisionAlgo", ES),
    ("mifid2ExecutionTrader", ES),
    ("mifid2ExecutionAlgo", ES),
    ("dontUseAutoPriceForHedge", FB),
    ("isOmsContainer", FB),
    ("discretionaryUpToLimitPrice", FB),
    ("autoCancelDate", ES),
    ("filledQuantity", UF),
    ("refFuturesConId", Default_::I(0)),
    ("autoCancelParent", FB),
    ("shareholder", ES),
    ("imbalanceOnly", FB),
    ("routeMarketableToBbo", FB),
    ("parentPermId", Default_::I(0)),
    ("usePriceMgmtAlgo", FB),
    ("duration", UI),
    ("postToAts", UI),
    ("advancedErrorOverride", ES),
    ("manualOrderTime", ES),
    ("minTradeQty", UI),
    ("minCompeteSize", UI),
    ("competeAgainstBestOffset", UF),
    ("midOffsetAtWhole", UF),
    ("midOffsetAtHalf", UF),
];

/// Returns the default of order field `name`.
fn order_default(name: &str) -> Option<Default_> {
    ORDER_FIELDS
        .iter()
        .find(|(field, _)| *field == name)
        .map(|(_, default)| *default)
}

/// Converts the raw text `raw` of a field with `default` the way
/// `Decoder.parse` does: empty text keeps the default, `int`/`float`/`bool`
/// fields are converted, `str` fields stay text.
fn parse_typed(default: Default_, raw: &str) -> DecodeResult<Py> {
    if raw.is_empty() {
        return Ok(default.value());
    }
    match default {
        Default_::I(_) => parse_int(raw).map(Py::Int),
        Default_::F(_) => parse_float(raw).map(Py::Float),
        Default_::B(_) => parse_int(raw).map(|v| Py::Bool(v != 0)),
        Default_::S(_) => Ok(Py::Str(raw.to_owned())),
        Default_::L => Ok(Py::Tags(Vec::new())),
    }
}

/// Parses `raw` like Python's `int(raw)`.
fn parse_int(raw: &str) -> DecodeResult<i64> {
    raw.trim()
        .replace('_', "")
        .parse()
        .map_err(|_| DecodeError(format!("invalid literal for int(): {raw:?}")))
}

/// Parses `raw` like Python's `float(raw)`.
fn parse_float(raw: &str) -> DecodeResult<f64> {
    pyfloat::parse(raw).ok_or_else(|| DecodeError(format!("could not convert to float: {raw:?}")))
}

/// Parses `raw` like `int(raw or 0)`.
fn int_or_zero(raw: &str) -> DecodeResult<i64> {
    if raw.is_empty() {
        Ok(0)
    } else {
        parse_int(raw)
    }
}

/// Parses `raw` like `float(raw or 0)`.
fn float_or_zero(raw: &str) -> DecodeResult<f64> {
    if raw.is_empty() {
        Ok(0.0)
    } else {
        parse_float(raw)
    }
}

/// An `ib_async.order.Order`: a dataclass with about 150 fields, kept as
/// the values that differ from their defaults.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Order {
    /// Values set on the order, by field name.
    values: BTreeMap<String, Py>,
}

impl Order {
    /// Returns an order with `fields` set (the adapter's `order_fields`).
    pub fn from_fields(fields: &[(&str, Py)]) -> Self {
        let mut order = Self::default();
        for (name, value) in fields {
            order.set(name, value.clone());
        }
        order
    }

    /// Returns field `name` (its default when unset).
    pub fn get(&self, name: &str) -> Py {
        self.values
            .get(name)
            .cloned()
            .or_else(|| order_default(name).map(Default_::value))
            .unwrap_or(Py::None)
    }

    /// Sets field `name` to `value`.
    pub fn set(&mut self, name: &str, value: Py) {
        self.values.insert(name.to_owned(), value);
    }

    /// Returns integer field `name`.
    pub fn int(&self, name: &str) -> i64 {
        self.get(name).as_int()
    }

    /// Returns field `name` as text (`str(order.<name>)`).
    pub fn text(&self, name: &str) -> String {
        self.get(name).as_text()
    }

    /// Assigns the raw text of field `name`, converted by its type.
    fn assign(&mut self, name: &str, raw: &str) -> DecodeResult<()> {
        let default = order_default(name)
            .ok_or_else(|| DecodeError(format!("unknown order field {name}")))?;
        let value = parse_typed(default, raw)?;
        self.values.insert(name.to_owned(), value);
        Ok(())
    }

    /// Resets every text field equal to `?` to its default (the wrapper
    /// ignores `?` values of orders it learns from TWS).
    pub fn drop_question_marks(&mut self) {
        self.values
            .retain(|_, value| !matches!(value, Py::Str(text) if text == "?"));
    }
}

/// An `ib_async.contract.Contract` (the fields the protocol carries).
#[derive(Debug, Clone, PartialEq)]
pub struct Contract {
    /// Security type (`STK`).
    pub sec_type: String,
    /// IBKR contract id.
    pub con_id: i64,
    /// Symbol.
    pub symbol: String,
    /// Last trade date or contract month.
    pub last_trade_date: String,
    /// Strike.
    pub strike: f64,
    /// Option right.
    pub right: String,
    /// Multiplier.
    pub multiplier: String,
    /// Exchange (`SMART`).
    pub exchange: String,
    /// Listing exchange.
    pub primary_exchange: String,
    /// Currency.
    pub currency: String,
    /// Local symbol.
    pub local_symbol: String,
    /// Trading class.
    pub trading_class: String,
    /// Include expired contracts.
    pub include_expired: bool,
    /// Security id type.
    pub sec_id_type: String,
    /// Security id.
    pub sec_id: String,
    /// Issuer id.
    pub issuer_id: String,
}

impl Default for Contract {
    /// Returns `Contract()`.
    fn default() -> Self {
        Self {
            sec_type: String::new(),
            con_id: 0,
            symbol: String::new(),
            last_trade_date: String::new(),
            strike: 0.0,
            right: String::new(),
            multiplier: String::new(),
            exchange: String::new(),
            primary_exchange: String::new(),
            currency: String::new(),
            local_symbol: String::new(),
            trading_class: String::new(),
            include_expired: false,
            sec_id_type: String::new(),
            sec_id: String::new(),
            issuer_id: String::new(),
        }
    }
}

impl Contract {
    /// Returns `Stock(symbol, "SMART", "USD", primaryExchange=primary)`.
    pub fn stock(symbol: &str, primary: &str) -> Self {
        Self {
            sec_type: "STK".to_owned(),
            symbol: symbol.to_owned(),
            exchange: "SMART".to_owned(),
            primary_exchange: primary.to_owned(),
            currency: "USD".to_owned(),
            ..Self::default()
        }
    }

    /// Returns the 12 fields `send` writes for a contract.
    fn fields(&self) -> [String; 12] {
        [
            self.con_id.to_string(),
            self.symbol.clone(),
            self.sec_type.clone(),
            self.last_trade_date.clone(),
            pyfloat::repr(self.strike),
            self.right.clone(),
            self.multiplier.clone(),
            self.exchange.clone(),
            self.primary_exchange.clone(),
            self.currency.clone(),
            self.local_symbol.clone(),
            self.trading_class.clone(),
        ]
    }

    /// Assigns the raw text of field `name`, converted by its type.
    fn assign(&mut self, name: &str, raw: &str) -> DecodeResult<()> {
        match name {
            "conId" => self.con_id = int_or_default(raw, 0)?,
            "strike" => self.strike = float_or_default(raw, 0.0)?,
            "symbol" => self.symbol = raw.to_owned(),
            "secType" => self.sec_type = raw.to_owned(),
            "lastTradeDateOrContractMonth" => self.last_trade_date = raw.to_owned(),
            "right" => self.right = raw.to_owned(),
            "multiplier" => self.multiplier = raw.to_owned(),
            "exchange" => self.exchange = raw.to_owned(),
            "primaryExchange" => self.primary_exchange = raw.to_owned(),
            "currency" => self.currency = raw.to_owned(),
            "localSymbol" => self.local_symbol = raw.to_owned(),
            "tradingClass" => self.trading_class = raw.to_owned(),
            _ => {}
        }
        Ok(())
    }
}

/// Parses `raw` as an int, keeping `default` for empty text.
fn int_or_default(raw: &str, default: i64) -> DecodeResult<i64> {
    if raw.is_empty() {
        Ok(default)
    } else {
        parse_int(raw)
    }
}

/// Parses `raw` as a float, keeping `default` for empty text.
fn float_or_default(raw: &str, default: f64) -> DecodeResult<f64> {
    if raw.is_empty() {
        Ok(default)
    } else {
        parse_float(raw)
    }
}

/// An `ib_async.objects.Execution`.
#[derive(Debug, Clone, PartialEq)]
pub struct Execution {
    /// Execution id.
    pub exec_id: String,
    /// Execution time as TWS sent it.
    pub time_text: String,
    /// Account number.
    pub acct_number: String,
    /// Execution venue.
    pub exchange: String,
    /// `BOT` or `SLD`.
    pub side: String,
    /// Shares.
    pub shares: f64,
    /// Price.
    pub price: f64,
    /// Permanent order id.
    pub perm_id: i64,
    /// API client id.
    pub client_id: i64,
    /// Order id.
    pub order_id: i64,
    /// Liquidation flag.
    pub liquidation: i64,
    /// Cumulative quantity.
    pub cum_qty: f64,
    /// Average price.
    pub avg_price: f64,
    /// `orderRef` of the order.
    pub order_ref: String,
    /// Economic value rule.
    pub ev_rule: String,
    /// Economic value multiplier.
    pub ev_multiplier: f64,
    /// Model code.
    pub model_code: String,
    /// 1 added liquidity, 2 removed, 3 routed out.
    pub last_liquidity: i64,
    /// Pending price revision.
    pub pending_price_revision: bool,
}

/// An `ib_async.objects.CommissionReport`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommissionReport {
    /// Execution id.
    pub exec_id: String,
    /// Commission.
    pub commission: f64,
    /// Commission currency.
    pub currency: String,
    /// Realized PnL.
    pub realized_pnl: f64,
    /// Yield.
    pub yield_: f64,
    /// Yield redemption date.
    pub yield_redemption_date: i64,
}

/// A decoded incoming message.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// `orderStatus`.
    OrderStatus {
        /// Order id.
        order_id: i64,
        /// Status text.
        status: String,
        /// Filled shares.
        filled: f64,
        /// Remaining shares.
        remaining: f64,
        /// Average fill price.
        avg_fill_price: f64,
        /// Permanent id.
        perm_id: i64,
        /// Parent id.
        parent_id: i64,
        /// Last fill price.
        last_fill_price: f64,
        /// API client id.
        client_id: i64,
        /// Why the order is held.
        why_held: String,
        /// Market cap price.
        mkt_cap_price: f64,
    },
    /// `errMsg`.
    Error {
        /// Request or order id (-1 when not request related).
        req_id: i64,
        /// Error code.
        code: i64,
        /// Error text.
        message: String,
        /// Advanced order rejection JSON.
        advanced: String,
    },
    /// `openOrder`.
    OpenOrder {
        /// Order id.
        order_id: i64,
        /// Contract.
        contract: Contract,
        /// Order.
        order: Box<Order>,
        /// `orderState.status`.
        status: String,
    },
    /// `nextValidId`.
    NextValidId(i64),
    /// `contractData`.
    ContractData {
        /// Request id.
        req_id: i64,
        /// Contract of the details.
        contract: Contract,
    },
    /// `contractDataEnd`.
    ContractDataEnd(i64),
    /// `execDetails`.
    ExecDetails {
        /// Request id (-1 for live executions).
        req_id: i64,
        /// Contract.
        contract: Contract,
        /// Execution.
        execution: Box<Execution>,
    },
    /// `execDetailsEnd`.
    ExecDetailsEnd(i64),
    /// `managedAccounts`.
    ManagedAccounts(String),
    /// `openOrderEnd`.
    OpenOrderEnd,
    /// `commissionReport`.
    CommissionReport(CommissionReport),
    /// `position`.
    Position {
        /// Account number.
        account: String,
        /// Contract.
        contract: Contract,
        /// Signed position.
        position: f64,
        /// Average cost.
        avg_cost: f64,
    },
    /// `positionEnd`.
    PositionEnd,
    /// `accountSummary`.
    AccountSummary {
        /// Request id.
        req_id: i64,
        /// Account number.
        account: String,
        /// Tag.
        tag: String,
        /// Value text.
        value: String,
        /// Currency.
        currency: String,
    },
    /// `accountSummaryEnd`.
    AccountSummaryEnd(i64),
    /// `completedOrder`.
    CompletedOrder {
        /// Contract.
        contract: Contract,
        /// Order.
        order: Box<Order>,
        /// `orderState.status`.
        status: String,
    },
    /// `completedOrdersEnd`.
    CompletedOrdersEnd,
    /// Any message the adapter does not use, by message id.
    Other(i64),
}

/// Prefixes `payload` with its 4-byte big-endian length.
pub fn frame(payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let mut out = len.to_be_bytes().to_vec();
    out.extend_from_slice(payload);
    out
}

/// Returns the connect handshake `API\0` + framed `v157..178`.
pub fn handshake() -> Vec<u8> {
    let mut out = b"API\0".to_vec();
    out.extend(frame(
        format!("v{MIN_CLIENT_VERSION}..{MAX_CLIENT_VERSION}").as_bytes(),
    ));
    out
}

/// Returns the framed message of `fields` (each followed by NUL).
pub fn message(fields: &[String]) -> Vec<u8> {
    let mut payload = Vec::new();
    for field in fields {
        payload.extend_from_slice(field.as_bytes());
        payload.push(0);
    }
    frame(&payload)
}

/// Splits a byte stream into messages of fields.
#[derive(Debug, Default)]
pub struct FrameReader {
    /// Bytes not yet consumed.
    buffer: Vec<u8>,
}

impl FrameReader {
    /// Appends received `data`.
    pub fn extend(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    /// Returns the next complete message's fields, if one is buffered
    /// (`Client._onSocketHasData`).
    pub fn next_message(&mut self) -> Option<Vec<String>> {
        if self.buffer.len() <= 4 {
            return None;
        }
        let len = u32::from_be_bytes([
            self.buffer[0],
            self.buffer[1],
            self.buffer[2],
            self.buffer[3],
        ]);
        let end = 4 + usize::try_from(len).ok()?;
        if self.buffer.len() < end {
            return None;
        }
        let payload: Vec<u8> = self.buffer.drain(..end).skip(4).collect();
        let text = String::from_utf8_lossy(&payload);
        let mut fields: Vec<String> = text.split('\0').map(str::to_owned).collect();
        fields.pop();
        Some(fields)
    }
}

/// Builds the fields of one outgoing message.
#[derive(Debug, Default)]
struct Out(Vec<String>);

impl Out {
    /// Appends `value` as `send` writes it.
    fn py(&mut self, value: &Py) -> &mut Self {
        self.0.push(value.to_field());
        self
    }

    /// Appends the integer `value`.
    fn int(&mut self, value: i64) -> &mut Self {
        self.py(&Py::Int(value))
    }

    /// Appends the text `value`.
    fn text(&mut self, value: &str) -> &mut Self {
        self.0.push(value.to_owned());
        self
    }

    /// Appends the boolean `value`.
    fn bool(&mut self, value: bool) -> &mut Self {
        self.py(&Py::Bool(value))
    }

    /// Appends order fields `names` of `order`.
    fn order(&mut self, order: &Order, names: &[&str]) -> &mut Self {
        for name in names {
            self.0.push(order.get(name).to_field());
        }
        self
    }

    /// Appends the 12 contract fields.
    fn contract(&mut self, contract: &Contract) -> &mut Self {
        self.0.extend(contract.fields());
        self
    }

    /// Returns the framed message.
    fn finish(&self) -> Vec<u8> {
        message(&self.0)
    }
}

/// An order the encoder cannot send the way `ib_async` would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeError(pub String);

impl std::fmt::Display for EncodeError {
    /// Writes the reason.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EncodeError {}

/// Returns `startApi` for `client_id` (no optional capabilities).
pub fn start_api(client_id: i64) -> Vec<u8> {
    Out::default()
        .int(71)
        .int(2)
        .int(client_id)
        .text("")
        .finish()
}

/// Returns `reqAutoOpenOrders(auto_bind)`.
pub fn req_auto_open_orders(auto_bind: bool) -> Vec<u8> {
    Out::default().int(15).int(1).bool(auto_bind).finish()
}

/// Returns `placeOrder(order_id, contract, order)` for `server_version`,
/// clearing the order's `volatility` first unless it is a VOL order (as
/// `ib_async` does, on the order itself).
///
/// # Errors
///
/// Combination (BAG) contracts and orders with conditions, which the
/// adapter never places.
pub fn place_order(
    server_version: i64,
    order_id: i64,
    contract: &Contract,
    order: &mut Order,
) -> Result<Vec<u8>, EncodeError> {
    if !order.text("orderType").starts_with("VOL") {
        order.set("volatility", Py::None);
    }
    if contract.sec_type == "BAG" {
        return Err(EncodeError("combination orders are not supported".into()));
    }
    if order.get("conditions").truthy() {
        return Err(EncodeError(
            "orders with conditions are not supported".into(),
        ));
    }
    let mut out = Out::default();
    out.int(3)
        .int(order_id)
        .contract(contract)
        .text(&contract.sec_id_type)
        .text(&contract.sec_id);
    out.order(
        order,
        &[
            "action",
            "totalQuantity",
            "orderType",
            "lmtPrice",
            "auxPrice",
            "tif",
            "ocaGroup",
            "account",
            "openClose",
            "origin",
            "orderRef",
            "transmit",
            "parentId",
            "blockOrder",
            "sweepToFill",
            "displaySize",
            "triggerMethod",
            "outsideRth",
            "hidden",
        ],
    );
    out.text("");
    out.order(
        order,
        &[
            "discretionaryAmt",
            "goodAfterTime",
            "goodTillDate",
            "faGroup",
            "faMethod",
            "faPercentage",
        ],
    );
    if server_version < 177 {
        out.order(order, &["faProfile"]);
    }
    out.order(
        order,
        &[
            "modelCode",
            "shortSaleSlot",
            "designatedLocation",
            "exemptCode",
            "ocaType",
            "rule80A",
            "settlingFirm",
            "allOrNone",
            "minQty",
            "percentOffset",
            "eTradeOnly",
            "firmQuoteOnly",
            "nbboPriceCap",
            "auctionStrategy",
            "startingPrice",
            "stockRefPrice",
            "delta",
            "stockRangeLower",
            "stockRangeUpper",
            "overridePercentageConstraints",
            "volatility",
            "volatilityType",
            "deltaNeutralOrderType",
            "deltaNeutralAuxPrice",
        ],
    );
    if order.get("deltaNeutralOrderType").truthy() {
        out.order(
            order,
            &[
                "deltaNeutralConId",
                "deltaNeutralSettlingFirm",
                "deltaNeutralClearingAccount",
                "deltaNeutralClearingIntent",
                "deltaNeutralOpenClose",
                "deltaNeutralShortSale",
                "deltaNeutralShortSaleSlot",
                "deltaNeutralDesignatedLocation",
            ],
        );
    }
    out.order(
        order,
        &[
            "continuousUpdate",
            "referencePriceType",
            "trailStopPrice",
            "trailingPercent",
            "scaleInitLevelSize",
            "scaleSubsLevelSize",
            "scalePriceIncrement",
        ],
    );
    let increment = order.get("scalePriceIncrement").as_float();
    if 0.0 < increment && increment < UNSET_DOUBLE {
        out.order(
            order,
            &[
                "scalePriceAdjustValue",
                "scalePriceAdjustInterval",
                "scaleProfitOffset",
                "scaleAutoReset",
                "scaleInitPosition",
                "scaleInitFillQty",
                "scaleRandomPercent",
            ],
        );
    }
    out.order(
        order,
        &[
            "scaleTable",
            "activeStartTime",
            "activeStopTime",
            "hedgeType",
        ],
    );
    if order.get("hedgeType").truthy() {
        out.order(order, &["hedgeParam"]);
    }
    out.order(
        order,
        &[
            "optOutSmartRouting",
            "clearingAccount",
            "clearingIntent",
            "notHeld",
        ],
    );
    // No delta-neutral contract.
    out.bool(false);
    out.order(order, &["algoStrategy"]);
    if order.get("algoStrategy").truthy() {
        let params = match order.get("algoParams") {
            Py::Tags(tags) => tags,
            _ => Vec::new(),
        };
        out.int(i64::try_from(params.len()).unwrap_or(0));
        for (tag, value) in params {
            out.text(&tag).text(&value);
        }
    }
    out.order(
        order,
        &[
            "algoId",
            "whatIf",
            "orderMiscOptions",
            "solicited",
            "randomizeSize",
            "randomizePrice",
        ],
    );
    let order_type = order.text("orderType");
    if order_type == "PEG BENCH" || order_type == "PEGBENCH" {
        out.order(
            order,
            &[
                "referenceContractId",
                "isPeggedChangeAmountDecrease",
                "peggedChangeAmount",
                "referenceChangeAmount",
                "referenceExchangeId",
            ],
        );
    }
    // No conditions (refused above).
    out.int(0);
    out.order(
        order,
        &[
            "adjustedOrderType",
            "triggerPrice",
            "lmtPriceOffset",
            "adjustedStopPrice",
            "adjustedStopLimitPrice",
            "adjustedTrailingAmount",
            "adjustableTrailingUnit",
            "extOperator",
            "softDollarTier.name",
            "softDollarTier.val",
            "cashQty",
            "mifid2DecisionMaker",
            "mifid2DecisionAlgo",
            "mifid2ExecutionTrader",
            "mifid2ExecutionAlgo",
            "dontUseAutoPriceForHedge",
            "isOmsContainer",
            "discretionaryUpToLimitPrice",
            "usePriceMgmtAlgo",
        ],
    );
    for (version, name) in [
        (158, "duration"),
        (160, "postToAts"),
        (162, "autoCancelParent"),
        (166, "advancedErrorOverride"),
        (169, "manualOrderTime"),
    ] {
        if server_version >= version {
            out.order(order, &[name]);
        }
    }
    if server_version >= 170 {
        if contract.exchange == "IBKRATS" {
            out.order(order, &["minTradeQty"]);
        }
        if order_type == "PEG BEST" || order_type == "PEGBEST" {
            out.order(order, &["minCompeteSize", "competeAgainstBestOffset"]);
            if order.get("competeAgainstBestOffset").as_float() == f64::INFINITY {
                out.order(order, &["midOffsetAtWhole", "midOffsetAtHalf"]);
            }
        } else if order_type == "PEG MID" || order_type == "PEGMID" {
            out.order(order, &["midOffsetAtWhole", "midOffsetAtHalf"]);
        }
    }
    Ok(out.finish())
}

/// Returns `cancelOrder(order_id)` for `server_version` (empty manual
/// cancel time).
pub fn cancel_order(server_version: i64, order_id: i64) -> Vec<u8> {
    let mut out = Out::default();
    out.int(4).int(1).int(order_id);
    if server_version >= 169 {
        out.text("");
    }
    out.finish()
}

/// Returns `reqOpenOrders`.
pub fn req_open_orders() -> Vec<u8> {
    Out::default().int(5).int(1).finish()
}

/// Returns `reqAllOpenOrders`.
pub fn req_all_open_orders() -> Vec<u8> {
    Out::default().int(16).int(1).finish()
}

/// Returns `reqCompletedOrders(api_only)`.
pub fn req_completed_orders(api_only: bool) -> Vec<u8> {
    Out::default().int(99).bool(api_only).finish()
}

/// Returns `reqExecutions(req_id, ExecutionFilter())` (all of today's
/// executions).
pub fn req_executions(req_id: i64) -> Vec<u8> {
    Out::default()
        .int(7)
        .int(3)
        .int(req_id)
        .int(0)
        .text("")
        .text("")
        .text("")
        .text("")
        .text("")
        .text("")
        .finish()
}

/// Returns `reqPositions`.
pub fn req_positions() -> Vec<u8> {
    Out::default().int(61).int(1).finish()
}

/// Tags `ib_async.IB.reqAccountSummaryAsync` subscribes to.
pub const ACCOUNT_SUMMARY_TAGS: &str = "AccountType,NetLiquidation,TotalCashValue,SettledCash,\
AccruedCash,BuyingPower,EquityWithLoanValue,PreviousDayEquityWithLoanValue,GrossPositionValue,\
RegTEquity,RegTMargin,SMA,InitMarginReq,MaintMarginReq,AvailableFunds,ExcessLiquidity,Cushion,\
FullInitMarginReq,FullMaintMarginReq,FullAvailableFunds,FullExcessLiquidity,LookAheadNextChange,\
LookAheadInitMarginReq,LookAheadMaintMarginReq,LookAheadAvailableFunds,LookAheadExcessLiquidity,\
HighestSeverity,DayTradesRemaining,DayTradesRemainingT+1,DayTradesRemainingT+2,\
DayTradesRemainingT+3,DayTradesRemainingT+4,Leverage,$LEDGER:ALL";

/// Returns `reqAccountSummary(req_id, "All", ACCOUNT_SUMMARY_TAGS)`.
pub fn req_account_summary(req_id: i64) -> Vec<u8> {
    Out::default()
        .int(62)
        .int(1)
        .int(req_id)
        .text("All")
        .text(ACCOUNT_SUMMARY_TAGS)
        .finish()
}

/// Returns `reqContractDetails(req_id, contract)` for `server_version`.
pub fn req_contract_details(server_version: i64, req_id: i64, contract: &Contract) -> Vec<u8> {
    let mut out = Out::default();
    out.int(9)
        .int(8)
        .int(req_id)
        .contract(contract)
        .bool(contract.include_expired)
        .text(&contract.sec_id_type)
        .text(&contract.sec_id);
    if server_version >= 176 {
        out.text(&contract.issuer_id);
    }
    out.finish()
}

/// Sequential reader over the fields of one message.
struct Cursor<'a> {
    /// Fields.
    fields: &'a [String],
    /// Next index.
    at: usize,
}

impl<'a> Cursor<'a> {
    /// Returns a cursor at field `start` of `fields`.
    fn new(fields: &'a [String], start: usize) -> Self {
        Self { fields, at: start }
    }

    /// Returns the next field (a too-short message is malformed, as a
    /// failed tuple unpacking is in Python).
    fn next(&mut self) -> DecodeResult<&'a str> {
        let field = self
            .fields
            .get(self.at)
            .ok_or_else(|| DecodeError("not enough values to unpack".into()))?;
        self.at += 1;
        Ok(field.as_str())
    }

    /// Skips `count` fields.
    fn skip(&mut self, count: usize) -> DecodeResult<()> {
        for _ in 0..count {
            self.next()?;
        }
        Ok(())
    }

    /// Reads the next field as `int(field)` (an empty field is malformed).
    fn int(&mut self) -> DecodeResult<i64> {
        parse_int(self.next()?)
    }
}

/// Target of one field assignment while decoding an order message.
#[derive(Clone, Copy)]
enum Into_ {
    /// An order field.
    O(&'static str),
    /// A contract field.
    C(&'static str),
    /// A field that is read and discarded.
    Skip,
}

/// Assigns the next fields to `targets` of `order` and `contract`.
fn assign_all(
    cursor: &mut Cursor<'_>,
    order: &mut Order,
    contract: &mut Contract,
    targets: &[Into_],
) -> DecodeResult<()> {
    for target in targets {
        let raw = cursor.next()?;
        match target {
            Into_::O(name) => order.assign(name, raw)?,
            Into_::C(name) => contract.assign(name, raw)?,
            Into_::Skip => {}
        }
    }
    Ok(())
}

/// Assigns the next fields to order fields `names`.
fn assign_order(cursor: &mut Cursor<'_>, order: &mut Order, names: &[&str]) -> DecodeResult<()> {
    for name in names {
        let raw = cursor.next()?;
        order.assign(name, raw)?;
    }
    Ok(())
}

/// Reads a `TagValue` list of `count` pairs.
fn tag_values(cursor: &mut Cursor<'_>, count: i64) -> DecodeResult<Vec<(String, String)>> {
    let mut tags = Vec::new();
    for _ in 0..count.max(0) {
        let tag = cursor.next()?.to_owned();
        let value = cursor.next()?.to_owned();
        tags.push((tag, value));
    }
    Ok(tags)
}

/// Reads the combo legs, order combo legs and smart routing parameters
/// shared by `openOrder` and `completedOrder`.
fn combo_parts(cursor: &mut Cursor<'_>, order: &mut Order) -> DecodeResult<()> {
    let legs = cursor.int()?;
    cursor.skip(usize::try_from(legs.max(0)).unwrap_or(0) * 8)?;
    let order_legs = cursor.int()?;
    cursor.skip(usize::try_from(order_legs.max(0)).unwrap_or(0))?;
    let params = cursor.int()?;
    if params > 0 {
        let tags = tag_values(cursor, params)?;
        order.set("smartComboRoutingParams", Py::Tags(tags));
    }
    Ok(())
}

/// Reads the scale fields (`scaleInitLevelSize` to the optional scale
/// block) shared by `openOrder` and `completedOrder`.
fn scale_parts(cursor: &mut Cursor<'_>, order: &mut Order) -> DecodeResult<()> {
    assign_order(cursor, order, &["scaleInitLevelSize", "scaleSubsLevelSize"])?;
    let raw = cursor.next()?;
    // float(increment or UNSET_DOUBLE), then parse() keeps the default for
    // a falsy (zero) value.
    let increment = if raw.is_empty() {
        UNSET_DOUBLE
    } else {
        parse_float(raw)?
    };
    let increment = if increment == 0.0 {
        UNSET_DOUBLE
    } else {
        increment
    };
    order.set("scalePriceIncrement", Py::Float(increment));
    if 0.0 < increment && increment < UNSET_DOUBLE {
        assign_order(
            cursor,
            order,
            &[
                "scalePriceAdjustValue",
                "scalePriceAdjustInterval",
                "scaleProfitOffset",
                "scaleAutoReset",
                "scaleInitPosition",
                "scaleInitFillQty",
                "scaleRandomPercent",
            ],
        )?;
    }
    let hedge = cursor.next()?;
    order.assign("hedgeType", hedge)?;
    if !hedge.is_empty() {
        let param = cursor.next()?;
        order.assign("hedgeParam", param)?;
    }
    Ok(())
}

/// Reads the delta-neutral contract flag (and contract) and the algo
/// strategy with its parameters.
fn algo_parts(cursor: &mut Cursor<'_>, order: &mut Order) -> DecodeResult<()> {
    if parse_int(cursor.next()?)? != 0 {
        cursor.skip(3)?;
    }
    let strategy = cursor.next()?;
    order.assign("algoStrategy", strategy)?;
    if !strategy.is_empty() {
        let count = cursor.int()?;
        if count > 0 {
            let tags = tag_values(cursor, count)?;
            order.set("algoParams", Py::Tags(tags));
        }
    }
    Ok(())
}

/// Number of fields of each order condition type after its type code.
fn condition_size(kind: i64) -> DecodeResult<usize> {
    match kind {
        1 => Ok(6),
        3 | 4 => Ok(3),
        5 => Ok(4),
        6 | 7 => Ok(5),
        other => Err(DecodeError(format!("unknown order condition {other}"))),
    }
}

/// Reads the PEG BENCH fields (when the order is one) and the conditions.
fn peg_and_conditions(cursor: &mut Cursor<'_>, order: &mut Order) -> DecodeResult<()> {
    let order_type = order.text("orderType");
    if order_type == "PEG BENCH" || order_type == "PEGBENCH" {
        assign_order(
            cursor,
            order,
            &[
                "referenceContractId",
                "isPeggedChangeAmountDecrease",
                "peggedChangeAmount",
                "referenceChangeAmount",
                "referenceExchangeId",
            ],
        )?;
    }
    let count = cursor.int()?;
    if count > 0 {
        let mut conditions = Vec::new();
        for _ in 0..count {
            let kind = cursor.int()?;
            let mut raw = vec![kind.to_string()];
            for _ in 0..condition_size(kind)? {
                raw.push(cursor.next()?.to_owned());
            }
            conditions.push(raw);
        }
        order.set("conditions", Py::Conditions(conditions));
        assign_order(
            cursor,
            order,
            &["conditionsIgnoreRth", "conditionsCancelOrder"],
        )?;
    }
    Ok(())
}

/// Decodes `openOrder` (`Decoder.openOrder`).
fn open_order(fields: &[String], server_version: i64) -> DecodeResult<Incoming> {
    use Into_::{C, O, Skip};
    let mut cursor = Cursor::new(fields, 1);
    let mut order = Order::default();
    let mut contract = Contract::default();
    assign_all(
        &mut cursor,
        &mut order,
        &mut contract,
        &[
            O("orderId"),
            C("conId"),
            C("symbol"),
            C("secType"),
            C("lastTradeDateOrContractMonth"),
            C("strike"),
            C("right"),
            C("multiplier"),
            C("exchange"),
            C("currency"),
            C("localSymbol"),
            C("tradingClass"),
            O("action"),
            O("totalQuantity"),
            O("orderType"),
            O("lmtPrice"),
            O("auxPrice"),
            O("tif"),
            O("ocaGroup"),
            O("account"),
            O("openClose"),
            O("origin"),
            O("orderRef"),
            O("clientId"),
            O("permId"),
            O("outsideRth"),
            O("hidden"),
            O("discretionaryAmt"),
            O("goodAfterTime"),
            Skip,
            O("faGroup"),
            O("faMethod"),
            O("faPercentage"),
        ],
    )?;
    if server_version < 177 {
        assign_order(&mut cursor, &mut order, &["faProfile"])?;
    }
    assign_order(
        &mut cursor,
        &mut order,
        &[
            "modelCode",
            "goodTillDate",
            "rule80A",
            "percentOffset",
            "settlingFirm",
            "shortSaleSlot",
            "designatedLocation",
            "exemptCode",
            "auctionStrategy",
            "startingPrice",
            "stockRefPrice",
            "delta",
            "stockRangeLower",
            "stockRangeUpper",
            "displaySize",
            "blockOrder",
            "sweepToFill",
            "allOrNone",
            "minQty",
            "ocaType",
            "eTradeOnly",
            "firmQuoteOnly",
            "nbboPriceCap",
            "parentId",
            "triggerMethod",
            "volatility",
            "volatilityType",
            "deltaNeutralOrderType",
            "deltaNeutralAuxPrice",
        ],
    )?;
    if order.get("deltaNeutralOrderType").truthy() {
        assign_order(
            &mut cursor,
            &mut order,
            &[
                "deltaNeutralConId",
                "deltaNeutralSettlingFirm",
                "deltaNeutralClearingAccount",
                "deltaNeutralClearingIntent",
                "deltaNeutralOpenClose",
                "deltaNeutralShortSale",
                "deltaNeutralShortSaleSlot",
                "deltaNeutralDesignatedLocation",
            ],
        )?;
    }
    assign_all(
        &mut cursor,
        &mut order,
        &mut contract,
        &[
            O("continuousUpdate"),
            O("referencePriceType"),
            O("trailStopPrice"),
            O("trailingPercent"),
            O("basisPoints"),
            O("basisPointsType"),
            Skip,
        ],
    )?;
    combo_parts(&mut cursor, &mut order)?;
    scale_parts(&mut cursor, &mut order)?;
    assign_order(
        &mut cursor,
        &mut order,
        &[
            "optOutSmartRouting",
            "clearingAccount",
            "clearingIntent",
            "notHeld",
        ],
    )?;
    algo_parts(&mut cursor, &mut order)?;
    assign_order(&mut cursor, &mut order, &["solicited", "whatIf"])?;
    let status = cursor.next()?.to_owned();
    // initMarginBefore .. warningText of the order state.
    cursor.skip(14)?;
    assign_order(
        &mut cursor,
        &mut order,
        &["randomizeSize", "randomizePrice"],
    )?;
    peg_and_conditions(&mut cursor, &mut order)?;
    assign_order(
        &mut cursor,
        &mut order,
        &[
            "adjustedOrderType",
            "triggerPrice",
            "trailStopPrice",
            "lmtPriceOffset",
            "adjustedStopPrice",
            "adjustedStopLimitPrice",
            "adjustedTrailingAmount",
            "adjustableTrailingUnit",
            "softDollarTier.name",
            "softDollarTier.val",
            "softDollarTier.displayName",
            "cashQty",
            "dontUseAutoPriceForHedge",
            "isOmsContainer",
            "discretionaryUpToLimitPrice",
            "usePriceMgmtAlgo",
        ],
    )?;
    if server_version >= 159 {
        assign_order(&mut cursor, &mut order, &["duration"])?;
    }
    if server_version >= 160 {
        assign_order(&mut cursor, &mut order, &["postToAts"])?;
    }
    if server_version >= 162 {
        assign_order(&mut cursor, &mut order, &["autoCancelParent"])?;
    }
    if server_version >= 170 {
        assign_order(
            &mut cursor,
            &mut order,
            &[
                "minTradeQty",
                "minCompeteSize",
                "competeAgainstBestOffset",
                "midOffsetAtWhole",
                "midOffsetAtHalf",
            ],
        )?;
    }
    Ok(Incoming::OpenOrder {
        order_id: order.int("orderId"),
        contract,
        order: Box::new(order),
        status,
    })
}

/// Decodes `completedOrder` (`Decoder.completedOrder`).
fn completed_order(fields: &[String], server_version: i64) -> DecodeResult<Incoming> {
    use Into_::{C, O, Skip};
    let mut cursor = Cursor::new(fields, 1);
    let mut order = Order::default();
    let mut contract = Contract::default();
    assign_all(
        &mut cursor,
        &mut order,
        &mut contract,
        &[
            C("conId"),
            C("symbol"),
            C("secType"),
            C("lastTradeDateOrContractMonth"),
            C("strike"),
            C("right"),
            C("multiplier"),
            C("exchange"),
            C("currency"),
            C("localSymbol"),
            C("tradingClass"),
            O("action"),
            O("totalQuantity"),
            O("orderType"),
            O("lmtPrice"),
            O("auxPrice"),
            O("tif"),
            O("ocaGroup"),
            O("account"),
            O("openClose"),
            O("origin"),
            O("orderRef"),
            O("permId"),
            O("outsideRth"),
            O("hidden"),
            O("discretionaryAmt"),
            O("goodAfterTime"),
            O("faGroup"),
            O("faMethod"),
            O("faPercentage"),
        ],
    )?;
    if server_version < 177 {
        assign_order(&mut cursor, &mut order, &["faProfile"])?;
    }
    assign_order(
        &mut cursor,
        &mut order,
        &[
            "modelCode",
            "goodTillDate",
            "rule80A",
            "percentOffset",
            "settlingFirm",
            "shortSaleSlot",
            "designatedLocation",
            "exemptCode",
            "startingPrice",
            "stockRefPrice",
            "delta",
            "stockRangeLower",
            "stockRangeUpper",
            "displaySize",
            "sweepToFill",
            "allOrNone",
            "minQty",
            "ocaType",
            "triggerMethod",
            "volatility",
            "volatilityType",
            "deltaNeutralOrderType",
            "deltaNeutralAuxPrice",
        ],
    )?;
    if order.get("deltaNeutralOrderType").truthy() {
        assign_order(
            &mut cursor,
            &mut order,
            &[
                "deltaNeutralConId",
                "deltaNeutralShortSale",
                "deltaNeutralShortSaleSlot",
                "deltaNeutralDesignatedLocation",
            ],
        )?;
    }
    assign_all(
        &mut cursor,
        &mut order,
        &mut contract,
        &[
            O("continuousUpdate"),
            O("referencePriceType"),
            O("trailStopPrice"),
            O("trailingPercent"),
            Skip,
        ],
    )?;
    combo_parts(&mut cursor, &mut order)?;
    scale_parts(&mut cursor, &mut order)?;
    assign_order(
        &mut cursor,
        &mut order,
        &["clearingAccount", "clearingIntent", "notHeld"],
    )?;
    algo_parts(&mut cursor, &mut order)?;
    assign_order(&mut cursor, &mut order, &["solicited"])?;
    let status = cursor.next()?.to_owned();
    assign_order(
        &mut cursor,
        &mut order,
        &["randomizeSize", "randomizePrice"],
    )?;
    peg_and_conditions(&mut cursor, &mut order)?;
    assign_order(
        &mut cursor,
        &mut order,
        &[
            "trailStopPrice",
            "lmtPriceOffset",
            "cashQty",
            "dontUseAutoPriceForHedge",
            "isOmsContainer",
            "autoCancelDate",
            "filledQuantity",
            "refFuturesConId",
            "autoCancelParent",
            "shareholder",
            "imbalanceOnly",
            "routeMarketableToBbo",
            "parentPermId",
        ],
    )?;
    // completedTime and completedStatus of the order state.
    cursor.skip(2)?;
    if server_version >= 170 {
        assign_order(
            &mut cursor,
            &mut order,
            &[
                "minTradeQty",
                "minCompeteSize",
                "competeAgainstBestOffset",
                "midOffsetAtWhole",
                "midOffsetAtHalf",
            ],
        )?;
    }
    Ok(Incoming::CompletedOrder {
        contract,
        order: Box::new(order),
        status,
    })
}

/// Decodes `contractData` (`Decoder.contractDetails`).
fn contract_data(fields: &[String], server_version: i64) -> DecodeResult<Incoming> {
    // Before server version 164 a version field follows the message id.
    let start = if server_version < 164 { 2 } else { 1 };
    let mut cursor = Cursor::new(fields, start);
    let req_id = parse_int(cursor.next()?)?;
    let mut contract = Contract::default();
    let mut last_times = String::new();
    for name in [
        "symbol",
        "secType",
        "lastTimes",
        "strike",
        "right",
        "exchange",
        "currency",
        "localSymbol",
        "marketName",
        "tradingClass",
        "conId",
        "minTick",
    ] {
        let raw = cursor.next()?;
        if name == "lastTimes" {
            raw.clone_into(&mut last_times);
        } else {
            contract.assign(name, raw)?;
        }
    }
    if server_version < 164 {
        cursor.skip(1)?;
    }
    for name in [
        "multiplier",
        "orderTypes",
        "validExchanges",
        "priceMagnifier",
        "underConId",
        "longName",
        "primaryExchange",
    ] {
        let raw = cursor.next()?;
        contract.assign(name, raw)?;
    }
    // contractMonth .. evMultiplier.
    cursor.skip(9)?;
    let sec_ids = cursor.int()?;
    tag_values(&mut cursor, sec_ids)?;
    // aggGroup .. stockType.
    cursor.skip(6)?;
    if server_version == 163 {
        cursor.skip(1)?;
    }
    if server_version >= 164 {
        cursor.skip(3)?;
    }
    let times: Vec<&str> = if last_times.contains('-') {
        last_times.split('-').collect()
    } else {
        last_times.split_whitespace().collect()
    };
    if let Some(first) = times.first() {
        (*first).clone_into(&mut contract.last_trade_date);
    }
    Ok(Incoming::ContractData { req_id, contract })
}

/// Decodes `execDetails` (`Decoder.execDetails`).
fn exec_details(fields: &[String], server_version: i64) -> DecodeResult<Incoming> {
    let mut cursor = Cursor::new(fields, 1);
    let req_id = parse_int(cursor.next()?)?;
    let order_id = cursor.next()?;
    let mut contract = Contract::default();
    for name in [
        "conId",
        "symbol",
        "secType",
        "lastTradeDateOrContractMonth",
        "strike",
        "right",
        "multiplier",
        "exchange",
        "currency",
        "localSymbol",
        "tradingClass",
    ] {
        let raw = cursor.next()?;
        contract.assign(name, raw)?;
    }
    let exec_id = cursor.next()?.to_owned();
    let time_text = cursor.next()?.to_owned();
    let acct_number = cursor.next()?.to_owned();
    let exchange = cursor.next()?.to_owned();
    let side = cursor.next()?.to_owned();
    let shares = float_or_default(cursor.next()?, 0.0)?;
    let price = float_or_default(cursor.next()?, 0.0)?;
    let perm_id = int_or_default(cursor.next()?, 0)?;
    let client_id = int_or_default(cursor.next()?, 0)?;
    let liquidation = int_or_default(cursor.next()?, 0)?;
    let cum_qty = float_or_default(cursor.next()?, 0.0)?;
    let avg_price = float_or_default(cursor.next()?, 0.0)?;
    let order_ref = cursor.next()?.to_owned();
    let ev_rule = cursor.next()?.to_owned();
    let ev_multiplier = float_or_default(cursor.next()?, 0.0)?;
    let model_code = cursor.next()?.to_owned();
    let last_liquidity = int_or_default(cursor.next()?, 0)?;
    let pending_price_revision = if server_version >= 178 {
        int_or_default(cursor.next()?, 0)? != 0
    } else {
        false
    };
    let execution = Execution {
        exec_id,
        time_text,
        acct_number,
        exchange,
        side,
        shares,
        price,
        perm_id,
        client_id,
        order_id: int_or_default(order_id, 0)?,
        liquidation,
        cum_qty,
        avg_price,
        order_ref,
        ev_rule,
        ev_multiplier,
        model_code,
        last_liquidity,
        pending_price_revision,
    };
    Ok(Incoming::ExecDetails {
        req_id,
        contract,
        execution: Box::new(execution),
    })
}

/// Decodes `position` (`Decoder.position`).
fn position(fields: &[String]) -> DecodeResult<Incoming> {
    if fields.len() != 16 {
        return Err(DecodeError("position has 16 fields".into()));
    }
    let mut cursor = Cursor::new(fields, 2);
    let account = cursor.next()?.to_owned();
    let mut contract = Contract::default();
    for name in [
        "conId",
        "symbol",
        "secType",
        "lastTradeDateOrContractMonth",
        "strike",
        "right",
        "multiplier",
        "exchange",
        "currency",
        "localSymbol",
        "tradingClass",
    ] {
        let raw = cursor.next()?;
        contract.assign(name, raw)?;
    }
    let position = float_or_zero(cursor.next()?)?;
    let avg_cost = float_or_zero(cursor.next()?)?;
    Ok(Incoming::Position {
        account,
        contract,
        position,
        avg_cost,
    })
}

/// Returns field `index` of `fields` or an empty string (the `wrap`
/// handlers zip the fields with their types and ignore missing ones).
fn field(fields: &[String], index: usize) -> &str {
    fields.get(index).map_or("", String::as_str)
}

/// Decodes the incoming message `fields` for `server_version`.
///
/// # Errors
///
/// A malformed message of a type the adapter uses (`ib_async` logs and
/// drops it).
pub fn decode(fields: &[String], server_version: i64) -> DecodeResult<Incoming> {
    let id = parse_int(fields.first().map_or("", String::as_str))?;
    let message = match id {
        3 => Incoming::OrderStatus {
            order_id: int_or_zero(field(fields, 1))?,
            status: field(fields, 2).to_owned(),
            filled: float_or_zero(field(fields, 3))?,
            remaining: float_or_zero(field(fields, 4))?,
            avg_fill_price: float_or_zero(field(fields, 5))?,
            perm_id: int_or_zero(field(fields, 6))?,
            parent_id: int_or_zero(field(fields, 7))?,
            last_fill_price: float_or_zero(field(fields, 8))?,
            client_id: int_or_zero(field(fields, 9))?,
            why_held: field(fields, 10).to_owned(),
            mkt_cap_price: float_or_zero(field(fields, 11))?,
        },
        4 => {
            let mut cursor = Cursor::new(fields, 2);
            let req_id = parse_int(cursor.next()?)?;
            let code = parse_int(cursor.next()?)?;
            let message = cursor.next()?.to_owned();
            let advanced = if server_version >= 166 {
                cursor.next()?.to_owned()
            } else {
                String::new()
            };
            Incoming::Error {
                req_id,
                code,
                message,
                advanced,
            }
        }
        5 => open_order(fields, server_version)?,
        9 => Incoming::NextValidId(int_or_zero(field(fields, 2))?),
        10 => contract_data(fields, server_version)?,
        11 => exec_details(fields, server_version)?,
        15 => Incoming::ManagedAccounts(field(fields, 2).to_owned()),
        52 => Incoming::ContractDataEnd(int_or_zero(field(fields, 2))?),
        53 => Incoming::OpenOrderEnd,
        55 => Incoming::ExecDetailsEnd(int_or_zero(field(fields, 2))?),
        59 => {
            let mut cursor = Cursor::new(fields, 2);
            Incoming::CommissionReport(CommissionReport {
                exec_id: cursor.next()?.to_owned(),
                commission: float_or_zero(cursor.next()?)?,
                currency: cursor.next()?.to_owned(),
                realized_pnl: float_or_zero(cursor.next()?)?,
                yield_: float_or_zero(cursor.next()?)?,
                yield_redemption_date: int_or_zero(cursor.next()?)?,
            })
        }
        61 => position(fields)?,
        62 => Incoming::PositionEnd,
        63 => Incoming::AccountSummary {
            req_id: int_or_zero(field(fields, 2))?,
            account: field(fields, 3).to_owned(),
            tag: field(fields, 4).to_owned(),
            value: field(fields, 5).to_owned(),
            currency: field(fields, 6).to_owned(),
        },
        64 => Incoming::AccountSummaryEnd(int_or_zero(field(fields, 2))?),
        101 => completed_order(fields, server_version)?,
        102 => Incoming::CompletedOrdersEnd,
        other => Incoming::Other(other),
    };
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks framing and splitting.
    #[test]
    fn frames_round_trip() {
        let bytes = message(&["9".to_owned(), "1".to_owned(), "42".to_owned()]);
        assert_eq!(&bytes[..4], &[0, 0, 0, 7]);
        let mut reader = FrameReader::default();
        reader.extend(&bytes[..5]);
        assert!(reader.next_message().is_none());
        reader.extend(&bytes[5..]);
        assert_eq!(reader.next_message().unwrap(), ["9", "1", "42"]);
        assert!(reader.next_message().is_none());
        assert_eq!(&handshake()[..4], b"API\0");
    }

    /// Checks the field conversions of `send`.
    #[test]
    fn python_field_text() {
        assert_eq!(Py::Int(UNSET_INTEGER).to_field(), "");
        assert_eq!(Py::Float(UNSET_DOUBLE).to_field(), "");
        assert_eq!(Py::Float(10.0).to_field(), "10.0");
        assert_eq!(Py::Float(f64::INFINITY).to_field(), "Infinite");
        assert_eq!(Py::Bool(true).to_field(), "1");
        assert_eq!(Py::Tags(vec![("a".into(), "1".into())]).to_field(), "a=1;");
        let order = Order::default();
        assert_eq!(order.get("openClose"), Py::Str("O".into()));
        assert_eq!(order.get("exemptCode"), Py::Int(-1));
    }
}
