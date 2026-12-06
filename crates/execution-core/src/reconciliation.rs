// SPDX-License-Identifier: MIT
//! Reconciliation passes against venue snapshots.
//!
//! Ports Python `reconciliation/service.py`: each pass dispatches due
//! outbox items, pulls venue fills into the OMS, and compares local and
//! venue positions, flagging mismatches as unknown (which blocks new
//! exposure through `account.state_known`) and clearing them once they
//! match again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;
use serde_json::json;

use crate::domain::positions::Position;
use crate::domain::simulation::sequence_of;
use crate::enums::OrderMode;
use crate::memory::lock;
use crate::oms::audit_log::{AuditEntry, AuditLog, payload};
use crate::oms::service::Oms;
use crate::ports::{
    AdapterResolver, Clock, IdGenerator, Metrics, OrderQuery, PortResult, SimulatorView, Store,
    TradingAdapter, VenuePosition,
};

/// Summary of one reconciliation pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    /// Due outbox items handed to the OMS.
    pub outbox_items: usize,
    /// Venue fills that were new to the OMS.
    pub fills_applied: usize,
    /// Positions newly flagged unknown, including unexpected holdings.
    pub mismatches: usize,
    /// Flagged positions that match the venue again.
    pub cleared: usize,
    /// Milliseconds since the previous pass (0 on the first).
    pub lag_ms: i64,
    /// Venue holdings skipped as not managed by Joseph.
    pub unmanaged: usize,
}

/// One decision of comparing local and venue positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PositionVerdict {
    /// The local position matches the venue (nothing to do).
    Match,
    /// The local position differs: flag it unknown.
    Mismatch {
        /// Local signed quantity.
        local: Decimal,
        /// Venue signed quantity.
        venue: Decimal,
    },
    /// A flagged position matches again: clear the flag.
    Cleared,
    /// A venue holding without a local position: record it unknown.
    Unexpected {
        /// Instrument of the holding.
        instrument_id: String,
        /// Venue signed quantity.
        venue: Decimal,
    },
}

/// Compares `local` positions with managed `venue` positions and returns
/// one verdict per local position (in order) followed by the unexpected
/// non-zero venue holdings (sorted by instrument).
pub fn compare_positions(local: &[Position], venue: &[VenuePosition]) -> Vec<PositionVerdict> {
    let venue_qty: BTreeMap<&str, Decimal> = venue
        .iter()
        .map(|p| (p.instrument_id.as_str(), p.signed_qty))
        .collect();
    let mut seen = BTreeSet::new();
    let mut verdicts = Vec::new();
    for pos in local {
        seen.insert(pos.instrument_id.as_str());
        let expected = venue_qty
            .get(pos.instrument_id.as_str())
            .copied()
            .unwrap_or(Decimal::ZERO);
        let matches = pos.signed_qty == expected;
        verdicts.push(match (matches, pos.unknown) {
            (false, false) => PositionVerdict::Mismatch {
                local: pos.signed_qty,
                venue: expected,
            },
            (true, true) => PositionVerdict::Cleared,
            _ => PositionVerdict::Match,
        });
    }
    for (instrument_id, qty) in venue_qty {
        if !seen.contains(instrument_id) && !qty.is_zero() {
            verdicts.push(PositionVerdict::Unexpected {
                instrument_id: instrument_id.to_owned(),
                venue: qty,
            });
        }
    }
    verdicts
}

/// Runs reconciliation passes for simulated and connected accounts.
pub struct Reconciler<S: Store> {
    /// Transactional storage.
    store: Arc<S>,
    /// Adapter resolver.
    resolver: Arc<dyn AdapterResolver>,
    /// OMS that applies venue truth.
    oms: Arc<Oms<S>>,
    /// Audit log for mismatch records.
    audit: AuditLog,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Metrics sink.
    metrics: Arc<dyn Metrics>,
    /// Time of the previous pass.
    last_run_ms: Mutex<Option<i64>>,
    /// Unmanaged holdings already noted, by (account, instrument).
    noted: Mutex<BTreeSet<(String, String)>>,
}

impl<S: Store> std::fmt::Debug for Reconciler<S> {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reconciler").finish_non_exhaustive()
    }
}

impl<S: Store> Reconciler<S> {
    /// Returns a reconciler over `store` using `resolver` and `oms`,
    /// auditing with `clock` and `ids` and reporting to `metrics`.
    pub fn new(
        store: Arc<S>,
        resolver: Arc<dyn AdapterResolver>,
        oms: Arc<Oms<S>>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        metrics: Arc<dyn Metrics>,
    ) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&clock), ids),
            store,
            resolver,
            oms,
            clock,
            metrics,
            last_run_ms: Mutex::new(None),
            noted: Mutex::new(BTreeSet::new()),
        }
    }

    /// Runs one pass: every account with a position (flat included) or a
    /// non-terminal order among the newest 2,000 is reconciled once per
    /// order mode; an account whose adapter fails is skipped this pass.
    ///
    /// A difference is flagged only when a second read confirms it: the
    /// venue (a simulator ticking on another thread, a fill applied by a
    /// request) can move between pulling its fills and listing its
    /// positions, so a position that differs is read again, with the
    /// fills pulled and applied once more, before it counts. A simulator is
    /// compared exactly instead: its positions and fill ids are read under
    /// one lock, and the comparison runs only when the database holds
    /// exactly those fills of this process (otherwise a fill is in flight
    /// and the account waits for the next pass).
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub fn run_once(&self) -> PortResult<ReconcileReport> {
        let now = self.clock.now_ms();
        let lag = {
            let mut last = lock(&self.last_run_ms);
            let lag = last.map_or(0, |previous| now - previous);
            *last = Some(now);
            lag
        };
        let processed = self.oms.dispatch_pending(50)?;
        let mut report = ReconcileReport {
            outbox_items: processed,
            lag_ms: lag,
            ..ReconcileReport::default()
        };
        let (scopes, accounts) = self.store.read(|uow| {
            let mut scopes: BTreeSet<(String, OrderMode)> = BTreeSet::new();
            for pos in uow.positions().list(None, None, true) {
                scopes.insert((pos.account_id, pos.mode));
            }
            let recent = uow.orders().list(&OrderQuery {
                limit: 2_000,
                ..OrderQuery::default()
            });
            for order in recent {
                if !order.state.is_terminal() {
                    scopes.insert((order.account_id, order.mode));
                }
            }
            let accounts: BTreeMap<String, _> = scopes
                .iter()
                .map(|(id, _)| (id.clone(), uow.accounts().get(id)))
                .collect();
            (scopes, accounts)
        })?;
        for (account_id, mode) in scopes {
            let Some(Some(account)) = accounts.get(&account_id) else {
                continue;
            };
            let adapter = self.resolver.resolve(account, mode);
            let Some((applied, mut venue_positions)) =
                self.read_venue(adapter.as_ref(), &account_id)?
            else {
                continue;
            };
            report.fills_applied += applied;
            let simulated = adapter
                .reconcile_view(&account_id)
                .map(|view| (adapter.name(), view));
            if let Some((_, view)) = &simulated {
                venue_positions = view.positions.clone();
            } else if self.differs(&account_id, mode, &venue_positions)? {
                let Some((applied, confirmed)) = self.read_venue(adapter.as_ref(), &account_id)?
                else {
                    continue;
                };
                report.fills_applied += applied;
                venue_positions = confirmed;
            }
            report.unmanaged += self.note_unmanaged(&account_id, &venue_positions);
            let managed: Vec<VenuePosition> = venue_positions
                .into_iter()
                .filter(VenuePosition::managed)
                .collect();
            let (found, fixed) = self.compare(&account_id, mode, &managed, simulated.as_ref())?;
            report.mismatches += found;
            report.cleared += fixed;
        }
        #[allow(clippy::cast_precision_loss)]
        self.metrics.gauge("reconcile_lag_ms", lag as f64);
        if report.mismatches > 0 {
            self.metrics.increment("reconcile_mismatch_total", &[]);
        }
        Ok(report)
    }

    /// Pulls every fill `adapter` lists for `account_id`, applies the new
    /// ones and then lists its positions; `None` when the venue cannot be
    /// read (the account is skipped this pass).
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn read_venue(
        &self,
        adapter: &dyn TradingAdapter,
        account_id: &str,
    ) -> PortResult<Option<(usize, Vec<VenuePosition>)>> {
        // since_ms 0 asks for every fill the venue still lists; the OMS
        // ignores fills it already recorded.
        let Ok(fills) = adapter.list_recent_fills(account_id, 0) else {
            return Ok(None);
        };
        let applied = self.oms.apply_venue_fills(account_id, &fills)?;
        Ok(adapter
            .list_positions(account_id)
            .ok()
            .map(|positions| (applied, positions)))
    }

    /// Whether the managed `venue` positions disagree with the stored
    /// positions of `account_id` in `mode` (a mismatch or an unexpected
    /// holding; clearing a flag is not a disagreement).
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn differs(
        &self,
        account_id: &str,
        mode: OrderMode,
        venue: &[VenuePosition],
    ) -> PortResult<bool> {
        let managed: Vec<VenuePosition> = venue.iter().filter(|p| p.managed()).cloned().collect();
        let local: Vec<Position> = self.store.read(|uow| {
            uow.positions()
                .list(None, Some(account_id), true)
                .into_iter()
                .filter(|p| p.mode == mode)
                .collect()
        })?;
        Ok(compare_positions(&local, &managed).iter().any(|verdict| {
            matches!(
                verdict,
                PositionVerdict::Mismatch { .. } | PositionVerdict::Unexpected { .. }
            )
        }))
    }

    /// Counts the unmanaged holdings of `account_id` in `venue_positions`,
    /// noting each once per process.
    fn note_unmanaged(&self, account_id: &str, venue_positions: &[VenuePosition]) -> usize {
        let mut noted = lock(&self.noted);
        venue_positions
            .iter()
            .filter(|p| !p.managed())
            .inspect(|p| {
                noted.insert((account_id.to_owned(), p.instrument_id.clone()));
            })
            .count()
    }

    /// Compares local positions of `account_id` in `mode` with `venue`
    /// positions and applies the verdicts; returns `(mismatches, cleared)`.
    /// For a simulator (`simulated`: its name and the view the positions
    /// come from) nothing is compared unless the database holds exactly the
    /// view's fills of this process.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn compare(
        &self,
        account_id: &str,
        mode: OrderMode,
        venue: &[VenuePosition],
        simulated: Option<&(String, SimulatorView)>,
    ) -> PortResult<(usize, usize)> {
        let now = self.clock.now_ms();
        self.store.transact(|uow| {
            if let Some((name, view)) = simulated {
                let prefix = format!("{name}-fill-");
                let recorded: BTreeSet<String> = uow
                    .simulator()
                    .fill_ids(account_id, mode)
                    .into_iter()
                    .filter(|id| sequence_of(Some(id), &prefix) > view.restored_fill_seq)
                    .collect();
                if recorded != view.fill_ids {
                    return Ok((0, 0));
                }
            }
            let local: Vec<Position> = uow
                .positions()
                .list(None, Some(account_id), true)
                .into_iter()
                .filter(|p| p.mode == mode)
                .collect();
            let verdicts = compare_positions(&local, venue);
            let (mut mismatches, mut cleared) = (0, 0);
            for (index, verdict) in verdicts.into_iter().enumerate() {
                match verdict {
                    PositionVerdict::Match => {}
                    PositionVerdict::Mismatch {
                        local: qty,
                        venue: expected,
                    } => {
                        let mut pos = local[index].clone();
                        pos.unknown = true;
                        pos.updated_at_ms = now;
                        uow.positions().save(pos.clone());
                        mismatches += 1;
                        self.audit.record(
                            uow,
                            AuditEntry {
                                tenant_id: &pos.tenant_id,
                                actor: "system:reconciler",
                                action: "position.mismatch",
                                entity_type: "position",
                                entity_id: &pos.position_id,
                                account_id: Some(account_id),
                            },
                            payload([
                                ("local", json!(qty.to_string())),
                                ("venue", json!(expected.to_string())),
                            ]),
                        );
                    }
                    PositionVerdict::Cleared => {
                        let mut pos = local[index].clone();
                        pos.unknown = false;
                        pos.updated_at_ms = now;
                        uow.positions().save(pos);
                        cleared += 1;
                    }
                    PositionVerdict::Unexpected {
                        instrument_id,
                        venue: qty,
                    } => {
                        let Some(account) = uow.accounts().get(account_id) else {
                            continue;
                        };
                        let mut ghost =
                            Position::flat(&account.tenant_id, account_id, &instrument_id, mode);
                        ghost.updated_at_ms = now;
                        ghost.unknown = true;
                        uow.positions().save(ghost.clone());
                        mismatches += 1;
                        self.audit.record(
                            uow,
                            AuditEntry {
                                tenant_id: &account.tenant_id,
                                actor: "system:reconciler",
                                action: "position.unexpected",
                                entity_type: "position",
                                entity_id: &ghost.position_id,
                                account_id: Some(account_id),
                            },
                            payload([("venue", json!(qty.to_string()))]),
                        );
                    }
                }
            }
            Ok((mismatches, cleared))
        })
    }
}
