// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The input contract: one [`MultiRequest`] per multi-instrument aggregation.
//!
//! The Python orchestration runs each instrument through the existing
//! single-instrument path and hands this crate the per-instrument equity
//! curves and trades; every aggregate statistic is computed here from those
//! raw series, so the summary stays consistent with the per-symbol reports.

use serde_json::Value;

/// Position direction of a trade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// A long position (bought the base asset).
    Long,
    /// A short position (sold the base asset).
    Short,
}

impl Direction {
    /// Parses `"long"`/`"short"` (case-insensitive); `Err` carries the
    /// offending text otherwise.
    pub fn parse(text: &str) -> Result<Direction, String> {
        match text.to_ascii_lowercase().as_str() {
            "long" => Ok(Direction::Long),
            "short" => Ok(Direction::Short),
            other => Err(format!("unknown direction `{other}`")),
        }
    }

    /// `+1.0` for a long, `-1.0` for a short — the signed exposure sign.
    pub fn sign(self) -> f64 {
        match self {
            Direction::Long => 1.0,
            Direction::Short => -1.0,
        }
    }
}

/// One instrument's completed strategy run, as the aggregation consumes it.
#[derive(Clone, Debug)]
pub struct InstrumentRun {
    /// Venue-qualified instrument id, e.g. `binance:spot:BTCUSDT`.
    pub instrument_id: String,
    /// Venue name (`binance`, `nasdaq`, …) for venue breakdowns.
    pub venue: String,
    /// Asset class: `CRYPTO`, `RWA`, `EQUITY`, `BOND` or `UNKNOWN`.
    pub asset_class: String,
    /// Market type: `perp`, `spot`, `stock`, `etf` or `rate`.
    pub market_type: String,
    /// Equity the run started with, in account currency.
    pub initial_equity: f64,
    /// Equity at each closed bar as `(time_ms, equity)`, oldest first.
    pub equity_curve: Vec<(i64, f64)>,
    /// The run's trades, closed and open.
    pub trades: Vec<TradeRecord>,
}

impl InstrumentRun {
    /// Parses one instrument run from its JSON object.
    ///
    /// # Errors
    ///
    /// Returns a descriptive message when a field is missing or mis-typed.
    pub fn from_value(v: &Value) -> Result<InstrumentRun, String> {
        let obj = v.as_object().ok_or("instrument must be an object")?;
        let field = |key: &str| {
            obj.get(key)
                .ok_or_else(|| format!("instrument missing `{key}`"))
        };
        let equity = field("equity_curve")?
            .as_array()
            .ok_or("equity_curve must be an array")?;
        let mut equity_curve = Vec::with_capacity(equity.len());
        for (i, point) in equity.iter().enumerate() {
            let pair = point
                .as_array()
                .filter(|p| p.len() == 2)
                .ok_or_else(|| format!("equity_curve[{i}] must be [time_ms, equity]"))?;
            equity_curve.push((
                pair[0]
                    .as_i64()
                    .ok_or("equity_curve time_ms must be an integer")?,
                pair[1]
                    .as_f64()
                    .ok_or("equity_curve equity must be a number")?,
            ));
        }
        let trades_value = field("trades")?
            .as_array()
            .ok_or("trades must be an array")?;
        let mut trades = Vec::with_capacity(trades_value.len());
        for (i, trade) in trades_value.iter().enumerate() {
            trades.push(TradeRecord::from_value(trade).map_err(|e| format!("trade {i}: {e}"))?);
        }
        Ok(InstrumentRun {
            instrument_id: field("instrument_id")?
                .as_str()
                .ok_or("instrument_id must be a string")?
                .to_string(),
            venue: field("venue")?
                .as_str()
                .ok_or("venue must be a string")?
                .to_string(),
            asset_class: field("asset_class")?
                .as_str()
                .ok_or("asset_class must be a string")?
                .to_string(),
            market_type: field("market_type")?
                .as_str()
                .ok_or("market_type must be a string")?
                .to_string(),
            initial_equity: field("initial_equity")?
                .as_f64()
                .ok_or("initial_equity must be a number")?,
            equity_curve,
            trades,
        })
    }
}

/// One trade of an instrument run.
#[derive(Clone, Debug)]
pub struct TradeRecord {
    /// Bar start of the entry, epoch milliseconds.
    pub entry_time_ms: i64,
    /// Bar start of the exit, epoch milliseconds; `None` while open.
    pub exit_time_ms: Option<i64>,
    /// Long or short.
    pub direction: Direction,
    /// Positive base-asset quantity.
    pub quantity: f64,
    /// Entry price, in quote-currency units.
    pub entry_price: f64,
    /// Exit price; `None` while open.
    pub exit_price: Option<f64>,
    /// Realised profit or loss, in account currency.
    pub pnl: f64,
    /// Exit-reason tag: `signal`, `margin_call`, `end_of_data`, …
    pub exit_reason: String,
    /// True when the position is still open at the window end.
    pub open: bool,
}

impl TradeRecord {
    /// Parses one trade from its JSON object.
    ///
    /// # Errors
    ///
    /// Returns a descriptive message when a field is missing or mis-typed.
    pub fn from_value(v: &Value) -> Result<TradeRecord, String> {
        let obj = v.as_object().ok_or("trade must be an object")?;
        let field = |key: &str| obj.get(key).ok_or_else(|| format!("trade missing `{key}`"));
        Ok(TradeRecord {
            entry_time_ms: field("entry_time_ms")?
                .as_i64()
                .ok_or("entry_time_ms must be an integer")?,
            exit_time_ms: obj.get("exit_time_ms").and_then(Value::as_i64),
            direction: Direction::parse(
                field("direction")?
                    .as_str()
                    .ok_or("direction must be a string")?,
            )?,
            quantity: field("quantity")?
                .as_f64()
                .ok_or("quantity must be a number")?,
            entry_price: field("entry_price")?
                .as_f64()
                .ok_or("entry_price must be a number")?,
            exit_price: obj.get("exit_price").and_then(Value::as_f64),
            pnl: field("pnl")?.as_f64().ok_or("pnl must be a number")?,
            exit_reason: field("exit_reason")?
                .as_str()
                .ok_or("exit_reason must be a string")?
                .to_string(),
            open: obj.get("open").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// Everything the cross-instrument aggregation consumes for one multi-run.
#[derive(Clone, Debug)]
pub struct MultiRequest {
    /// Window start, epoch milliseconds.
    pub from_ms: i64,
    /// Window end, epoch milliseconds.
    pub to_ms: i64,
    /// Annualisation factor for the bar frequency (252 daily, …).
    pub periods_per_year: f64,
    /// Annualised risk-free rate; `0.0` disables excess-return adjustment.
    pub rf: f64,
    /// Account (reporting) currency every equity curve is pooled in.
    pub account_currency: String,
    /// One entry per instrument in the multi-run; never empty.
    pub instruments: Vec<InstrumentRun>,
}

impl MultiRequest {
    /// Parses the JSON contract; `Err` carries the reason.
    pub fn from_json(json: &str) -> Result<MultiRequest, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
        Self::from_value(&value)
    }

    /// Builds a request from a parsed JSON value, validating its shape.
    ///
    /// # Errors
    ///
    /// Returns a descriptive message when a field is missing, mis-typed or
    /// the instrument list is empty.
    pub fn from_value(v: &Value) -> Result<MultiRequest, String> {
        let obj = v.as_object().ok_or("request must be an object")?;
        let field = |key: &str| {
            obj.get(key)
                .ok_or_else(|| format!("request missing `{key}`"))
        };
        let instruments_value = field("instruments")?
            .as_array()
            .ok_or("instruments must be an array")?;
        if instruments_value.is_empty() {
            return Err("instruments must not be empty".into());
        }
        let mut instruments = Vec::with_capacity(instruments_value.len());
        for (i, instrument) in instruments_value.iter().enumerate() {
            instruments.push(
                InstrumentRun::from_value(instrument)
                    .map_err(|e| format!("instrument {i}: {e}"))?,
            );
        }
        Ok(MultiRequest {
            from_ms: field("from_ms")?
                .as_i64()
                .ok_or("from_ms must be an integer")?,
            to_ms: field("to_ms")?.as_i64().ok_or("to_ms must be an integer")?,
            periods_per_year: field("periods_per_year")?
                .as_f64()
                .ok_or("periods_per_year must be a number")?,
            rf: obj.get("rf").and_then(Value::as_f64).unwrap_or(0.0),
            account_currency: field("account_currency")?
                .as_str()
                .ok_or("account_currency must be a string")?
                .to_string(),
            instruments,
        })
    }

    /// Number of instruments in the run.
    pub fn len(&self) -> usize {
        self.instruments.len()
    }

    /// Whether the run carries no instruments.
    pub fn is_empty(&self) -> bool {
        self.instruments.is_empty()
    }
}
