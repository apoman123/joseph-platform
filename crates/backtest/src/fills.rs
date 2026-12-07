// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The resumable intrabar path for strategies that recalculate on fills
//! (`calc_on_order_fills`), and for live bars that keep their orders
//! between updates.
//!
//! The host drives one bar as:
//!
//! 1. [`Broker::begin_fill_bar`] (or [`Broker::resume_fill_bar`] on a later
//!    update of a live bar);
//! 2. `while broker.next_bar_fill_group() { run the script }`: each call
//!    walks the path to the next tick where orders fill and fills them as
//!    one group (a reversal's two legs are one group);
//! 3. the ordinary closing calculation, then [`Broker::begin_close_fills`]
//!    and `while broker.next_bar_fill_group() {}` without running the
//!    script (fills at the close show on the next bar, as on TradingView);
//! 4. [`Broker::finish_fill_bar`], which records equity.
//!
//! [`crate::run`] implements that loop for scripts that run in process.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`BarExecution`,
//! `OpenTick`, `PathOrder` and the `*_fill_*` methods) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port: the
//! path can be magnified (gap segments jump straight to their end); calls
//! out of order return instead of panicking.

use crate::bar::Bar;
use crate::broker::{Broker, EPS, ExitLeg};
use crate::order::{Order, OrderKind};
use crate::path::{self, Path, PriceHit};

/// Whether orders carried into a bar have filled at its open yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenTick {
    /// Nothing has filled at the open yet.
    Waiting,
    /// Orders filled at the open; the next group gets the open tick.
    Due,
    /// The open tick has been used.
    Used,
}

/// What an order does at the point where the path reaches it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PathOrder {
    /// Fills at market.
    Market,
    /// Fills at `fill`.
    Price {
        /// The fill price.
        fill: f64,
    },
    /// A stop-limit's stop traded: it becomes a limit.
    ArmLimit,
    /// An exit leg fills.
    Exit {
        /// The fill price.
        fill: f64,
        /// Contracts closed.
        qty: f64,
        /// Whether the exit buys.
        buy: bool,
        /// The leg that fills.
        leg: ExitLeg,
    },
}

/// The cursor of a bar walked in fill groups.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BarExecution {
    /// The bar's path.
    path: Path,
    /// The path point the cursor is at or just past.
    vertex: usize,
    /// The last point of the path.
    last_vertex: usize,
    /// Whether the cursor sits on `vertex` rather than between points.
    at_vertex: bool,
    /// The cursor's price.
    price: f64,
    /// A resumed path starts at the last update's already processed close.
    previous_tick: bool,
    /// A margin check is due at the current point.
    margin_due: bool,
    /// The closing calculation's fills are being made.
    on_close: bool,
    /// Orders created or changed at this point cannot execute here.
    pub(crate) deferred: Vec<(String, OrderKind)>,
    /// A reversal's opening leg, its price and the fill index of its
    /// already executed closing leg.
    reversal: Option<(Order, f64, usize)>,
    /// Orders carried into a bar fill at its open before the open tick, so
    /// orders their callbacks send can still fill on that tick
    /// (TradingView, the closing_tick oracle).
    open_tick: OpenTick,
}

impl Broker {
    /// Starts walking bar `index`, `bar`, in fill groups along its standard
    /// path.
    pub fn begin_fill_bar(&mut self, index: usize, bar: &Bar) {
        self.begin_fill_path(index, bar, Path::of(bar));
    }

    /// Starts walking bar `index`, `bar`, in fill groups along its
    /// lower-timeframe bars `intrabar` (the bar magnifier).
    pub fn begin_fill_bar_magnified(&mut self, index: usize, bar: &Bar, intrabar: &[Bar]) {
        self.begin_fill_path(index, bar, Path::magnified(bar, intrabar));
    }

    /// Starts walking bar `index`, `bar`, in fill groups along `path`.
    fn begin_fill_path(&mut self, index: usize, bar: &Bar, path: Path) {
        self.bar = index;
        self.time_ms = bar.time_ms;
        self.mark = bar.open;
        for lot in &mut self.lots {
            lot.hi = lot.hi.max(bar.open);
            lot.lo = lot.lo.min(bar.open);
        }
        let last_vertex = path.points.len().saturating_sub(1);
        self.execution = Some(BarExecution {
            path,
            vertex: 0,
            last_vertex,
            at_vertex: true,
            price: bar.open,
            previous_tick: false,
            margin_due: true,
            on_close: false,
            deferred: Vec::new(),
            reversal: None,
            open_tick: OpenTick::Waiting,
        });
    }

    /// Returns whether a bar is being walked in fill groups.
    pub fn fill_bar_started(&self) -> bool {
        self.execution.is_some()
    }

    /// Carries the effects of an earlier update `last` of the same live bar
    /// into this broker (the state after the last confirmed bar), so that
    /// the walk resumes from `previous`, that update's snapshot, to `bar`.
    /// Close samples stay at the confirmed prefix until this step records
    /// its own close.
    pub fn resume_fill_bar(&mut self, last: &Self, previous: &Bar, bar: &Bar) {
        self.props.clone_from(&last.props);
        self.risk.clone_from(&last.risk);
        self.pending.clone_from(&last.pending);
        self.lots.clone_from(&last.lots);
        self.fx = last.fx;
        if let Some(new) = last.fills.get(self.fills.len()..) {
            self.fills.extend_from_slice(new);
        }
        if let Some(new) = last.trades.get(self.trades.len()..) {
            self.trades.extend_from_slice(new);
        }
        if let Some(new) = last.margin_calls.get(self.margin_calls.len()..) {
            self.margin_calls.extend_from_slice(new);
        }
        self.net_profit = last.net_profit;
        self.commission_paid = last.commission_paid;
        self.bar = last.bar;
        self.time_ms = last.time_ms;
        self.mark = previous.close;

        // A snapshot exposes only newly extended extremes and its new close.
        let mut points = [previous.close; 4];
        let mut last_vertex = 0;
        if previous != bar {
            let high = if bar.high > previous.high {
                bar.high
            } else {
                previous.close
            };
            let low = if bar.low < previous.low {
                bar.low
            } else {
                previous.close
            };
            let step = Bar {
                open: previous.close,
                high,
                low,
                ..*bar
            };
            let walked = Path::of(&step).points;
            let close = walked[3];
            for price in [walked[1], walked[2]] {
                if price != previous.close {
                    last_vertex += 1;
                    points[last_vertex] = price;
                }
            }
            if last_vertex == 0 || points[last_vertex] != close {
                last_vertex += 1;
                points[last_vertex] = close;
            }
        }
        self.execution = Some(BarExecution {
            path: Path {
                points: points.to_vec(),
                gaps: vec![false; 3],
            },
            vertex: 0,
            last_vertex,
            at_vertex: last_vertex == 0,
            price: previous.close,
            previous_tick: true,
            margin_due: false,
            on_close: false,
            deferred: Vec::new(),
            reversal: None,
            open_tick: OpenTick::Used,
        });
    }

    /// Advances to the next tick that fills orders and fills them; returns
    /// whether anything filled (the script then runs again). Returns false
    /// when no bar is being walked.
    pub fn next_bar_fill_group(&mut self) -> bool {
        let Some(mut cursor) = self.execution.take() else {
            return false;
        };
        let mut filled = self.advance_to_fill_group(&mut cursor);
        if filled || cursor.on_close {
            let before = self.fills.len();
            self.check_risk(cursor.price);
            filled |= self.fills.len() != before;
        }
        self.execution = Some(cursor);
        filled
    }

    /// Allows the same-close order pass after the closing calculation.
    pub fn begin_close_fills(&mut self) {
        let Some(cursor) = self.execution.as_mut() else {
            return;
        };
        cursor.on_close = true;
        if cursor.previous_tick {
            // With no new tick, allow this calculation's submissions at the
            // close. Orders already waiting keep waiting for a new tick.
            let submitted = std::mem::take(&mut cursor.deferred);
            cursor
                .deferred
                .extend(self.pending.iter().filter_map(|order| {
                    let was_submitted = submitted
                        .iter()
                        .any(|(id, kind)| *kind == order.kind && *id == order.id);
                    (!was_submitted).then(|| (order.id.clone(), order.kind))
                }));
            cursor.previous_tick = false;
        } else {
            cursor.deferred.clear();
        }
    }

    /// Ends the walk of `bar` and records its equity.
    pub fn finish_fill_bar(&mut self, bar: &Bar) {
        self.execution = None;
        self.record_close(bar);
    }

    /// Returns where a limit at `limit` triggers on the way from the cursor
    /// to `end`, and its fill price. A limit verified past its level fills
    /// at the limit price within the bar.
    pub(crate) fn path_limit_hit(
        &self,
        limit: f64,
        buy: bool,
        cursor: &BarExecution,
        end: f64,
    ) -> Option<PriceHit> {
        let mut hit = self.limit_hit(limit, buy, cursor.price, end)?;
        // The verification level is a trigger within the bar, including
        // for other orders evaluated after reaching that same tick.
        let at_open = cursor.vertex == 0 && cursor.at_vertex && !cursor.on_close;
        if !at_open && cursor.price == self.limit_level(limit, buy) {
            hit.fill = limit;
        }
        Some(hit)
    }

    /// Returns where `order` acts on the way from the cursor to `end`.
    fn path_order(
        &self,
        order: &Order,
        cursor: &BarExecution,
        end: f64,
    ) -> Option<(f64, PathOrder)> {
        let a = cursor.price;
        let market = order.is_market();
        if cursor.on_close && !(self.props.process_orders_on_close || (market && order.immediately))
        {
            return None;
        }
        if market {
            return (cursor.at_vertex || order.immediately).then_some((a, PathOrder::Market));
        }
        if order.kind == OrderKind::Exit {
            let levels = self.exit_levels(order)?;
            let (hit, leg) = self.exit_hit_on_path(order, levels, end, cursor)?;
            return (levels.qty > EPS).then_some((
                hit.tick,
                PathOrder::Exit {
                    fill: hit.fill,
                    qty: levels.qty,
                    buy: !levels.long,
                    leg,
                },
            ));
        }
        match (order.limit, order.stop) {
            (Some(_), Some(stop)) if !order.armed => {
                path::trigger(None, Some(stop), order.long, a, end)
                    .map(|tick| (tick, PathOrder::ArmLimit))
            }
            (Some(limit), _) => self
                .path_limit_hit(limit, order.long, cursor, end)
                .map(|hit| (hit.tick, PathOrder::Price { fill: hit.fill })),
            (None, stop) => path::trigger(None, stop, order.long, a, end)
                .map(|tick| (tick, PathOrder::Price { fill: tick })),
        }
    }

    /// Returns the exit leg that triggers first from the cursor to `end`.
    fn exit_hit_on_path(
        &self,
        order: &Order,
        levels: crate::broker::ExitLevels,
        end: f64,
        cursor: &BarExecution,
    ) -> Option<(PriceHit, ExitLeg)> {
        self.exit_hit(order, levels, cursor.price, end, Some(cursor))
    }

    /// Walks to the next fill group, handing the open tick to orders sent
    /// from fills made at the open; returns whether anything filled.
    fn advance_to_fill_group(&mut self, cursor: &mut BarExecution) -> bool {
        if cursor.open_tick == OpenTick::Due {
            cursor.open_tick = OpenTick::Used;
            cursor.deferred.clear();
        }
        let filled = self.advance_within_bar(cursor);
        if filled && cursor.open_tick == OpenTick::Waiting {
            cursor.open_tick = if cursor.vertex == 0 && cursor.at_vertex && !cursor.previous_tick {
                OpenTick::Due
            } else {
                OpenTick::Used
            };
        }
        filled
    }

    /// Walks the path until a group of fills at one tick has been made, or
    /// to the end of the path; returns whether anything filled.
    fn advance_within_bar(&mut self, cursor: &mut BarExecution) -> bool {
        let mut filled_here = false;
        loop {
            if let Some((order, price, close_index)) = cursor.reversal.take()
                && !self.halted()
            {
                let filled = self.execute_at_price(&order, price, Some(close_index));
                Self::oca(&order, filled, &mut self.pending);
                if filled > 0.0 {
                    return true;
                }
            }
            let end = if cursor.at_vertex {
                cursor.price
            } else {
                cursor.path.points[cursor.vertex + 1]
            };
            let next = self
                .pending
                .iter()
                .enumerate()
                .filter_map(|(i, order)| {
                    let (price, action) = self.path_order(order, cursor, end)?;
                    let deferred = cursor
                        .deferred
                        .iter()
                        .any(|(id, kind)| *kind == order.kind && *id == order.id);
                    if !price.is_finite()
                        || (price == cursor.price
                            && (cursor.previous_tick || (!order.immediately && deferred)))
                    {
                        return None;
                    }
                    Some((i, price, action))
                })
                .min_by(|x, y| {
                    let priority = |action| !matches!(action, PathOrder::Market);
                    (x.1 - cursor.price)
                        .abs()
                        .total_cmp(&(y.1 - cursor.price).abs())
                        .then_with(|| priority(x.2).cmp(&priority(y.2)))
                });
            if let Some((i, price, action)) = next
                && (cursor.at_vertex || price != end)
            {
                if filled_here && price != cursor.price {
                    return true;
                }
                self.move_fill_price(cursor, price);
                if matches!(action, PathOrder::ArmLimit) {
                    self.pending[i].armed = true;
                    continue;
                }
                let order = self.pending.remove(i);
                let filled = match action {
                    PathOrder::Exit {
                        fill,
                        qty,
                        buy,
                        leg,
                    } => self.fill_exit(&order, fill, qty, buy, leg),
                    PathOrder::Price { fill } => self.execute_at_fill(&order, fill, cursor),
                    PathOrder::Market | PathOrder::ArmLimit => {
                        self.execute_at_fill(&order, price, cursor)
                    }
                };
                Self::oca(&order, filled, &mut self.pending);
                if filled > 0.0 {
                    // A reversal's opening leg fills in the same group: the
                    // script never sees the flat position between the legs
                    // (TradingView, shared_tick oracle). Risk rules still
                    // apply after the closing leg.
                    if let Some((order, price, close_index)) = cursor.reversal.take() {
                        self.check_risk(cursor.price);
                        if !self.halted() {
                            let opened = self.execute_at_price(&order, price, Some(close_index));
                            Self::oca(&order, opened, &mut self.pending);
                        }
                    }
                    filled_here = true;
                }
                continue;
            }
            // Return before moving the cursor or handling a margin event.
            // In particular, consecutive path points can have equal prices.
            if filled_here {
                return true;
            }
            if !cursor.at_vertex {
                self.step_to_vertex(cursor, end);
                continue;
            }
            if cursor.margin_due {
                cursor.margin_due = false;
                let before = self.fills.len();
                self.margin_call(cursor.price);
                self.check_risk(cursor.price);
                if self.fills.len() != before {
                    return true;
                }
            }
            if cursor.vertex >= cursor.last_vertex {
                return false;
            }
            self.update_fill_trails(cursor.price, cursor.price);
            cursor.at_vertex = false;
            if cursor
                .path
                .gaps
                .get(cursor.vertex)
                .copied()
                .unwrap_or(false)
            {
                // Price jumps a gap: nothing trades on the way.
                let end = cursor.path.points[cursor.vertex + 1];
                self.step_to_vertex(cursor, end);
            }
        }
    }

    /// Moves the cursor onto the next path point, at `end`.
    fn step_to_vertex(&mut self, cursor: &mut BarExecution, end: f64) {
        self.move_fill_price(cursor, end);
        cursor.vertex += 1;
        cursor.at_vertex = true;
        cursor.margin_due = true;
        cursor.deferred.clear();
    }

    /// Moves the cursor to `price`, updating trailing stops and the open
    /// entries' extremes on the way.
    fn move_fill_price(&mut self, cursor: &mut BarExecution, price: f64) {
        let from = cursor.price;
        if cursor.previous_tick {
            self.update_fill_trails(price, price);
            cursor.previous_tick = false;
        } else if from != price {
            self.update_fill_trails(from, price);
        }
        if from == price {
            return;
        }
        for lot in &mut self.lots {
            lot.hi = lot.hi.max(price);
            lot.lo = lot.lo.min(price);
        }
        cursor.deferred.clear();
        cursor.price = price;
        self.mark = price;
    }

    /// Moves every waiting trailing stop over the segment from `a` to
    /// `price`.
    fn update_fill_trails(&mut self, a: f64, price: f64) {
        for i in 0..self.pending.len() {
            if self.pending[i].has_trail() {
                let levels = self.exit_levels(&self.pending[i]);
                Self::update_trail(self.props.mintick, levels, &mut self.pending[i], a, price);
            }
        }
    }

    /// Executes `order` at `price` on the path. An entry or order against
    /// the position fills its closing leg now and leaves its opening leg
    /// for the same group; returns the quantity filled.
    fn execute_at_fill(&mut self, order: &Order, price: f64, cursor: &mut BarExecution) -> f64 {
        let pos = self.position_size();
        let opposite = (pos > 0.0 && !order.long) || (pos < 0.0 && order.long);
        let execution_price = self.fill_price(order, price);
        if opposite && matches!(order.kind, OrderKind::Entry | OrderKind::Order) {
            let qty = match order.kind {
                OrderKind::Order => order
                    .qty
                    .unwrap_or_else(|| self.default_qty(execution_price)),
                _ => pos.abs(),
            };
            let close_index = self.fills.len();
            let closed = self.close_lots(
                "",
                qty.min(pos.abs()),
                execution_price,
                &order.id,
                &order.comment,
            );
            self.tag_fills(close_index, order.kind, None);
            if closed > 0.0 {
                if order.kind == OrderKind::Entry {
                    if self
                        .risk
                        .rules
                        .allow_entry_in
                        .is_none_or(|direction| direction.is_long() == order.long)
                    {
                        cursor.reversal = Some((order.clone(), execution_price, close_index));
                    }
                } else if qty - closed > EPS {
                    let mut rest = order.clone();
                    rest.qty = Some(qty - closed);
                    cursor.reversal = Some((rest, execution_price, close_index));
                }
                return closed;
            }
        }
        self.execute_at_price(order, execution_price, None)
    }
}
