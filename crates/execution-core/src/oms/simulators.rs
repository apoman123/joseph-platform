// SPDX-License-Identifier: MIT
//! Rebuilds the PAPER and SHADOW simulators from the database at start
//! (port of Python `oms/simulators.py`).
//!
//! The simulators keep their state in memory; everything they need to
//! resume is in the database, written in the transaction of each change:
//! orders, fills and positions by the OMS, and the simulator facts the OMS
//! records beside them ([`SimulatorRepository`]). Restoring reads one
//! consistent snapshot per mode, so after a restart, cutover or rollback
//! (Python or Rust, either way) the simulator agrees with the stored
//! positions, ACKNOWLEDGED orders keep working, pending cancels complete
//! and cash carries over.
//!
//! [`SimulatorRepository`]: crate::ports::SimulatorRepository

use crate::domain::simulation::{RESTORED_STATES, sequence_of};
use crate::enums::{OrderMode, OrderState};
use crate::paper::PaperVenue;
use crate::ports::{
    OrderQuery, PortResult, RestoredOrder, SimulatorSnapshot, Store, UnitOfWork, VenueOrderRequest,
    VenuePosition,
};

/// Row limit that reads every working order.
const ALL_ROWS: usize = 1_000_000_000;

/// Reads from `uow` what the simulator named `name` of `mode` restores:
/// working orders (oldest first, as last amended), non-flat positions,
/// every fill with its settlement, and the highest stored order and fill
/// numbers.
pub fn load_snapshot(uow: &mut dyn UnitOfWork, mode: OrderMode, name: &str) -> SimulatorSnapshot {
    let records = uow.simulator().orders(mode);
    let query = OrderQuery {
        states: RESTORED_STATES.to_vec(),
        limit: ALL_ROWS,
        ..OrderQuery::default()
    };
    let mut working: Vec<_> = uow
        .orders()
        .list(&query)
        .into_iter()
        .filter(|o| o.mode == mode)
        .collect();
    working.sort_by(|a, b| (a.created_at_ms, &a.order_id).cmp(&(b.created_at_ms, &b.order_id)));
    let mut orders = Vec::with_capacity(working.len());
    for order in working {
        let intent = uow.intents().get(&order.intent_id);
        let mut request = VenueOrderRequest {
            account_id: order.account_id.clone(),
            instrument_id: order.instrument_id.clone(),
            client_order_id: order.client_order_id.clone(),
            side: order.side,
            order_type: order.order_type,
            quantity_base: order.quantity_base,
            time_in_force: order.time_in_force,
            reduce_only: order.reduce_only,
            limit_price: order.limit_price,
            trigger_price: order.trigger_price,
            trigger_basis: order.trigger_basis,
            leverage: rust_decimal::Decimal::ONE,
            margin_mode: crate::enums::MarginMode::Isolated,
            outside_rth: false,
        };
        if let Some(stored) = intent {
            let intent = stored.intent.request();
            request.leverage = intent.leverage;
            request.margin_mode = intent.margin_mode;
            request.outside_rth = intent.outside_rth;
        }
        orders.push(RestoredOrder {
            request,
            exchange_order_id: order.exchange_order_id.clone(),
            filled_base: order.filled_base,
            cancel_pending: order.state == OrderState::CancelPending,
            record: records
                .get(&(order.account_id.clone(), order.client_order_id.clone()))
                .copied(),
            created_at_ms: order.created_at_ms,
            updated_at_ms: order.updated_at_ms,
        });
    }
    let mut stored_positions: Vec<_> = uow
        .positions()
        .list(None, None, false)
        .into_iter()
        .filter(|p| p.mode == mode && !p.signed_qty.is_zero())
        .collect();
    stored_positions
        .sort_by(|a, b| (&a.account_id, &a.instrument_id).cmp(&(&b.account_id, &b.instrument_id)));
    let positions = stored_positions
        .into_iter()
        .map(|p| {
            (
                p.account_id,
                VenuePosition {
                    instrument_id: p.instrument_id,
                    signed_qty: p.signed_qty,
                    entry_price: p.entry_price,
                    unmanaged_note: None,
                },
            )
        })
        .collect();
    let fills = uow.simulator().ledger(mode);
    let fill_prefix = format!("{name}-fill-");
    let order_prefix = format!("{name}-");
    let last_order_seq = uow
        .simulator()
        .exchange_order_ids(mode)
        .iter()
        .map(|id| sequence_of(Some(id), &order_prefix))
        .max()
        .unwrap_or(0);
    let last_fill_seq = fills
        .iter()
        .map(|f| sequence_of(Some(&f.exchange_fill_id), &fill_prefix))
        .max()
        .unwrap_or(0);
    SimulatorSnapshot {
        orders,
        positions,
        fills,
        last_order_seq,
        last_fill_seq,
    }
}

/// Rebuilds each of `simulators` (by mode) from one consistent read of
/// `store`.
///
/// # Errors
///
/// A storage failure while reading.
pub fn restore<S: Store>(store: &S, simulators: &[(OrderMode, &PaperVenue)]) -> PortResult<()> {
    let snapshots = store.read(|uow| {
        simulators
            .iter()
            .map(|(mode, simulator)| load_snapshot(uow, *mode, simulator.simulator_name()))
            .collect::<Vec<_>>()
    })?;
    for ((_, simulator), snapshot) in simulators.iter().zip(snapshots) {
        simulator.restore(snapshot);
    }
    Ok(())
}
