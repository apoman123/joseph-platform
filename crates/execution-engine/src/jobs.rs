// SPDX-License-Identifier: MIT
//! Background loops with graceful shutdown (port of
//! `bootstrap.background_jobs`, plus kill-switch enforcement).
//!
//! | Loop | Interval | Work |
//! | --- | --- | --- |
//! | ticker | `tick_interval_ms` | DEMO mark walk, PAPER/SHADOW simulator tick, venue events into the OMS |
//! | outbox | `outbox_interval_ms` | `Oms::dispatch_pending` (submits and reconciliations due) |
//! | reconcile | `reconcile_interval_ms` | `Reconciler::run_once` |
//! | kill switch | `kill_switch_interval_ms` | re-cancels working opening orders still covered by an engaged switch with `cancel_open_orders` |
//! | live streams | 10 s scope refresh | private streams of live crypto accounts into the OMS (only with `JOSEPH_LIVE_TRADING_ENABLED` and `JOSEPH_LIVE_STREAMS`) |
//!
//! Each iteration runs on the blocking pool. Shutdown stops scheduling new
//! iterations and waits for the running ones, so no dispatch is cut off
//! half-way (whatever was in flight stays in the outbox for the next
//! start).

use std::sync::Arc;
use std::time::Duration;

use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::enums::OrderState;
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{Metrics, OrderQuery, PortResult};
use ring::rand::{SecureRandom, SystemRandom};
use rust_decimal::Decimal;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app::Engine;
use crate::redact;

/// Outbox items processed per pass (Python default).
pub const OUTBOX_BATCH: usize = 50;
/// User id of the kill-switch enforcer's principal (actor
/// `user:kill-switch`).
pub const ENFORCER_USER: &str = "kill-switch";

/// Ticks `simulator` and applies its events through the OMS of `engine`;
/// returns the events that changed OMS state.
///
/// # Errors
///
/// A storage failure while applying events.
fn pump(engine: &Engine, simulator: &PaperVenue) -> PortResult<usize> {
    simulator.tick();
    let mut applied = 0;
    for account_id in simulator.account_ids() {
        let events = simulator.drain_events(&account_id);
        if !events.is_empty() {
            applied += engine.oms.apply_venue_events(&account_id, &events)?;
        }
    }
    Ok(applied)
}

/// Ticks the PAPER and SHADOW simulators and applies their events (Python
/// `pump_simulators`).
///
/// # Errors
///
/// A storage failure while applying events.
pub fn pump_simulators(engine: &Engine) -> PortResult<usize> {
    let paper = pump(engine, &engine.paper)?;
    let shadow = pump(engine, engine.shadow.simulator())?;
    Ok(paper + shadow)
}

/// Moves every DEMO mark by a random step of at most `max_bps` basis
/// points either way (Python `StaticMarketDataGateway.walk`); does nothing
/// with the HTTP gateway.
pub fn walk(engine: &Engine, max_bps: i64) {
    let Some(market) = engine.demo_market.as_ref() else {
        return;
    };
    if max_bps <= 0 {
        return;
    }
    let random = SystemRandom::new();
    for instrument_id in &engine.walk_instruments {
        let Some(mark) =
            joseph_execution_core::oms::valuation::quote_or_none(market.as_ref(), instrument_id)
                .and_then(|q| q.mark)
        else {
            continue;
        };
        let mut bytes = [0u8; 8];
        if random.fill(&mut bytes).is_err() {
            return;
        }
        let span = u64::try_from(2 * max_bps + 1).unwrap_or(1);
        let offset = i64::try_from(u64::from_le_bytes(bytes) % span).unwrap_or(0);
        let step = Decimal::from(offset - max_bps) / Decimal::from(10_000);
        market.set_mark(instrument_id, mark * (Decimal::ONE + step), 1, None);
    }
}

/// Re-requests cancellation of every ACKNOWLEDGED or PARTIALLY_FILLED
/// opening order still covered by an engaged switch with
/// `cancel_open_orders`; returns the cancellations requested.
///
/// # Errors
///
/// A storage failure while listing switches or orders.
pub fn enforce_kill_switches(engine: &Engine) -> PortResult<usize> {
    let switches: Vec<KillSwitch> = engine
        .store
        .transact_sql(|uow| Ok(uow.engaged_switches()))?;
    let mut requested = 0;
    for switch in switches
        .iter()
        .filter(|s| s.engaged && s.cancel_open_orders)
    {
        let query = OrderQuery {
            tenant_id: Some(switch.tenant_id.clone()),
            states: vec![OrderState::Acknowledged, OrderState::PartiallyFilled],
            limit: 2_000,
            ..OrderQuery::default()
        };
        let orders = engine.store.transact_sql(|uow| {
            Ok(joseph_execution_core::ports::OrderRepository::list(
                uow, &query,
            ))
        })?;
        let principal = Principal::new(&switch.tenant_id, ENFORCER_USER);
        for order in orders.iter().filter(|o| {
            !o.reduce_only && switch.applies_to(&o.account_id, o.strategy_version_id.as_deref())
        }) {
            match engine.oms.cancel_order(&principal, &order.order_id) {
                Ok(_) => {
                    requested += 1;
                    engine.metrics.increment(
                        "kill_switch_enforced_total",
                        &[("scope", switch.scope.as_str())],
                    );
                }
                Err(err) => redact::log(
                    "WARNING",
                    &format!(
                        "kill-switch enforcement could not cancel {}: {}",
                        order.order_id,
                        err.code.as_str()
                    ),
                ),
            }
        }
    }
    Ok(requested)
}

/// Handles of the running loops.
#[derive(Debug)]
pub struct Jobs {
    /// Shutdown signal.
    stop: watch::Sender<bool>,
    /// Loop tasks.
    handles: Vec<JoinHandle<()>>,
}

/// Spawns a loop named `name` running `work` on the blocking pool every
/// `interval` until `stop` flips; `delay_first` waits one interval before
/// the first run.
fn spawn_loop(
    name: &'static str,
    interval: Duration,
    delay_first: bool,
    mut stop: watch::Receiver<bool>,
    engine: Arc<Engine>,
    work: fn(&Engine) -> PortResult<usize>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut first = true;
        loop {
            if !first || delay_first {
                tokio::select! {
                    _ = stop.changed() => break,
                    () = tokio::time::sleep(interval) => {}
                }
            }
            first = false;
            if *stop.borrow() {
                break;
            }
            let engine = Arc::clone(&engine);
            match tokio::task::spawn_blocking(move || work(&engine)).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => redact::log(
                    "WARNING",
                    &format!("{name} pass failed: {} {}", err.code.as_str(), err.message),
                ),
                Err(_) => redact::log("ERROR", &format!("{name} pass panicked")),
            }
        }
    })
}

/// Runs one ticker pass: walk, then pump.
fn tick(engine: &Engine) -> PortResult<usize> {
    walk(engine, engine.settings.demo_walk_bps);
    pump_simulators(engine)
}

/// Runs one outbox pass.
fn deliver(engine: &Engine) -> PortResult<usize> {
    engine.oms.dispatch_pending(OUTBOX_BATCH)
}

/// Runs one broker pass: periodic resync, account binding and broker
/// events into the OMS (Python `broker_events`).
fn brokers(engine: &Engine) -> PortResult<usize> {
    engine.brokers.run_once(&engine.store, &engine.oms)
}

/// Runs one reconciliation pass.
fn reconcile(engine: &Engine) -> PortResult<usize> {
    engine.reconciler.run_once().map(|_| 0)
}

impl Jobs {
    /// Starts every loop of `engine` on the current runtime.
    pub fn start(engine: &Arc<Engine>) -> Self {
        let (stop, receiver) = watch::channel(false);
        let s = &engine.settings;
        let ms = Duration::from_millis;
        let mut handles = vec![
            spawn_loop(
                "ticker",
                ms(s.tick_interval_ms),
                false,
                receiver.clone(),
                Arc::clone(engine),
                tick,
            ),
            spawn_loop(
                "outbox",
                ms(s.outbox_interval_ms),
                false,
                receiver.clone(),
                Arc::clone(engine),
                deliver,
            ),
            spawn_loop(
                "reconcile",
                ms(s.reconcile_interval_ms),
                true,
                receiver.clone(),
                Arc::clone(engine),
                reconcile,
            ),
            spawn_loop(
                "brokers",
                ms(s.tick_interval_ms),
                false,
                receiver.clone(),
                Arc::clone(engine),
                brokers,
            ),
            spawn_loop(
                "kill-switch",
                ms(s.kill_switch_interval_ms),
                true,
                receiver.clone(),
                Arc::clone(engine),
                enforce_kill_switches,
            ),
        ];
        // Python runs the supervisor only with LIVE trading and venue
        // streams both enabled.
        if s.live_trading_enabled && s.venues.streams {
            handles.push(tokio::spawn(Arc::clone(&engine.live_streams).run(receiver)));
        }
        Self { stop, handles }
    }

    /// Stops scheduling and waits for the running passes to finish.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for handle in self.handles {
            let _ = handle.await;
        }
    }
}
