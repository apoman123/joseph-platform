// SPDX-License-Identifier: MIT
//! SHADOW mode: the paper simulator plus a recorder of hypothetical fills
//! (port of `adapters/shadow.py`).
//!
//! A SHADOW order is never sent to a venue. It fills like a PAPER order
//! and the adapter records the decision mark, the hypothetical fill price
//! and their deviation in basis points, so strategy decisions can be
//! compared with live market prices without risk.

use std::sync::{Arc, Mutex, PoisonError};

use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::domain::simulation::{OrderRecord, Settlement};
use joseph_execution_core::enums::HealthState;
use joseph_execution_core::oms::valuation::quote_or_none;
use joseph_execution_core::paper::{PaperVenue, QuoteCache};
use joseph_execution_core::ports::{
    Clock, MarketData, PortResult, SimulatorView, TradingAdapter, VenueAccountSnapshot, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// Note shown in SHADOW capabilities (Python wording).
pub const SHADOW_NOTE: &str =
    "Shadow mode: orders are recorded as hypothetical and never sent to a venue.";

/// One hypothetical execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowRecord {
    /// Client order id.
    pub client_order_id: String,
    /// Instrument.
    pub instrument_id: String,
    /// `buy` or `sell`.
    pub side: String,
    /// Requested quantity.
    pub quantity_base: Decimal,
    /// Reference price when the order was decided.
    pub decision_mark: Option<Decimal>,
    /// Simulated fill price (first fill), if it filled at once.
    pub hypothetical_price: Option<Decimal>,
    /// `(price - mark) / mark` in basis points.
    pub deviation_bps: Option<Decimal>,
    /// Record time.
    pub ts_ms: i64,
}

impl ShadowRecord {
    /// Serializes the record for reports.
    pub fn to_json(&self) -> Value {
        use joseph_execution_core::decimals::{fmt, fmt_optional};
        json!({
            "client_order_id": self.client_order_id,
            "instrument_id": self.instrument_id,
            "side": self.side,
            "quantity_base": fmt(self.quantity_base),
            "decision_mark": fmt_optional(self.decision_mark),
            "hypothetical_price": fmt_optional(self.hypothetical_price),
            "deviation_bps": fmt_optional(self.deviation_bps),
            "ts_ms": self.ts_ms,
        })
    }
}

/// The SHADOW adapter: a paper simulator named `shadow` with a recorder.
pub struct ShadowVenue {
    /// The simulator that fills shadow orders.
    paper: Arc<PaperVenue>,
    /// Market data for decision marks.
    market: Arc<dyn MarketData>,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Hypothetical executions in submission order.
    records: Mutex<Vec<ShadowRecord>>,
}

impl std::fmt::Debug for ShadowVenue {
    /// Writes the number of records.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShadowVenue")
            .field("records", &self.records().len())
            .finish_non_exhaustive()
    }
}

impl ShadowVenue {
    /// Returns a shadow venue pricing from `market` at `clock`.
    pub fn new(market: Arc<dyn MarketData>, clock: Arc<dyn Clock>) -> Self {
        Self {
            paper: Arc::new(PaperVenue::new(
                Arc::clone(&market),
                Arc::clone(&clock),
                "shadow",
            )),
            market,
            clock,
            records: Mutex::new(Vec::new()),
        }
    }

    /// Returns a shadow venue whose simulator reads quotes through `quotes`
    /// (shared with the paper simulator).
    pub fn with_quotes(
        market: Arc<dyn MarketData>,
        clock: Arc<dyn Clock>,
        quotes: Arc<QuoteCache>,
    ) -> Self {
        Self {
            paper: Arc::new(
                PaperVenue::new(Arc::clone(&market), Arc::clone(&clock), "shadow")
                    .with_quotes(quotes),
            ),
            market,
            clock,
            records: Mutex::new(Vec::new()),
        }
    }

    /// Returns the underlying simulator (ticked by the simulator pump).
    pub fn simulator(&self) -> &Arc<PaperVenue> {
        &self.paper
    }

    /// Returns a copy of the hypothetical executions so far.
    pub fn records(&self) -> Vec<ShadowRecord> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl TradingAdapter for ShadowVenue {
    /// Returns `shadow`.
    fn name(&self) -> String {
        self.paper.name()
    }

    /// Returns the simulator's capabilities with the shadow note only.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        let mut caps = self.paper.capabilities(account_id)?;
        caps.notes = vec![SHADOW_NOTE.to_owned()];
        Ok(caps)
    }

    /// Returns the simulator's health.
    fn health(&self) -> PortResult<HealthState> {
        self.paper.health()
    }

    /// Returns the simulated balances.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        self.paper.account_snapshot(account_id)
    }

    /// Lists simulated open orders.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        self.paper.list_open_orders(account_id)
    }

    /// Lists simulated positions.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        self.paper.list_positions(account_id)
    }

    /// Lists simulated fills.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        self.paper.list_recent_fills(account_id, since_ms)
    }

    /// Simulates `request` and records the hypothetical execution.
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        let mark = quote_or_none(self.market.as_ref(), &request.instrument_id)
            .and_then(|q| q.reference_price());
        let result = self.paper.submit_order(request)?;
        let price = result.fills.first().map(|f| f.price);
        let deviation = match (price, mark) {
            (Some(p), Some(m)) if m > Decimal::ZERO => Some((p - m) / m * Decimal::from(10_000)),
            _ => None,
        };
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(ShadowRecord {
                client_order_id: request.client_order_id.clone(),
                instrument_id: request.instrument_id.clone(),
                side: request.side.as_str().to_owned(),
                quantity_base: request.quantity_base,
                decision_mark: mark,
                hypothetical_price: price,
                deviation_bps: deviation,
                ts_ms: self.clock.now_ms(),
            });
        Ok(result)
    }

    /// Cancels a simulated order.
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        self.paper.cancel_order(account_id, client_order_id)
    }

    /// Amends a simulated order.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        self.paper.amend_order(
            account_id,
            client_order_id,
            limit_price,
            trigger_price,
            quantity_base,
        )
    }

    /// Queries a simulated order.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        self.paper
            .get_order_by_client_id(account_id, client_order_id)
    }

    /// Returns the simulator facts of a shadow order.
    fn simulated_order(&self, account_id: &str, client_order_id: &str) -> Option<OrderRecord> {
        self.paper.simulated_order(account_id, client_order_id)
    }

    /// Reads the shadow simulator's reconciliation view.
    fn reconcile_view(&self, account_id: &str) -> Option<SimulatorView> {
        self.paper.reconcile_view(account_id)
    }

    /// Returns the settlement of a shadow securities fill.
    fn simulated_settlement(&self, account_id: &str, exchange_fill_id: &str) -> Option<Settlement> {
        self.paper
            .simulated_settlement(account_id, exchange_fill_id)
    }
}
