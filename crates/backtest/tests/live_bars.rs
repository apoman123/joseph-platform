// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Live bars: orders kept across updates of a forming bar.
//!
//! From OpenTern `crates/pine/tests/pending_across_updates.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`, where each test is a Pine
//! script on a study `Instance`. Here the script is a Rust closure and the
//! host side of an `Instance` is [`Live`]: every update starts from the
//! broker of the last confirmed bar and, with `calc_on_every_tick` or
//! `calc_on_order_fills`, resumes the previous update's path with
//! [`Broker::resume_fill_bar`]. The bars of the first test are TradingView
//! Replay snapshots (BYBIT:SOLUSDT 4h, 30m Replay interval, 2026-11-29 UTC)
//! from that file; the expected fills are OpenTern's, unchanged.

use joseph_backtest::{
    Bar, Broker, CloseEntriesRule, Command, Direction, EntryArgs, ExitArgs, Props, run,
};

/// What the script knows about the calculation it runs in.
#[derive(Clone, Copy, Debug)]
struct Tick {
    /// The bar index.
    index: usize,
    /// The bar as of this update.
    bar: Bar,
    /// Whether the bar has closed (`barstate.isconfirmed`).
    confirmed: bool,
    /// Whether the bar is live (`barstate.isrealtime`).
    realtime: bool,
}

/// Runs one calculation of `bar` on `broker`, as Pine's `PineStudy::bar`
/// does: in fill groups with `calc_on_order_fills` or a resumed path,
/// otherwise at the open and close. `ordinary` runs the closing
/// calculation.
fn calculate(
    broker: &mut Broker,
    tick: Tick,
    ordinary: bool,
    script: &mut impl FnMut(&mut Broker, Tick),
) {
    if broker.props.calc_on_order_fills || broker.fill_bar_started() {
        if !broker.fill_bar_started() {
            broker.begin_fill_bar(tick.index, &tick.bar);
        }
        while broker.next_bar_fill_group() {
            if broker.props.calc_on_order_fills {
                script(broker, tick);
            }
        }
        if ordinary {
            script(broker, tick);
            broker.begin_close_fills();
            while broker.next_bar_fill_group() {}
        }
        broker.finish_fill_bar(&tick.bar);
    } else {
        broker.open_bar(tick.index, &tick.bar);
        if ordinary {
            script(broker, tick);
        }
        broker.close_bar(&tick.bar);
    }
}

/// The host side of a strategy on a live chart.
struct Live {
    /// The broker after the last confirmed bar.
    committed: Broker,
    /// The broker and bar snapshot of the last update of the forming bar.
    last: Option<(Broker, Bar)>,
}

impl Live {
    /// Returns a strategy with `props` that has seen no bar.
    fn new(props: Props) -> Self {
        Self {
            committed: Broker::new(props),
            last: None,
        }
    }

    /// Calculates bar `index` as of `bar`, confirmed or not, and returns
    /// the broker after it.
    fn update(
        &mut self,
        index: usize,
        bar: Bar,
        confirmed: bool,
        realtime: bool,
        script: &mut impl FnMut(&mut Broker, Tick),
    ) -> Broker {
        let mut broker = self.committed.clone();
        let props = &broker.props;
        let carries = props.calc_on_every_tick || props.calc_on_order_fills;
        if let Some((last, previous)) = self.last.take().filter(|_| carries)
            && previous.time_ms == bar.time_ms
        {
            broker.resume_fill_bar(&last, &previous, &bar);
        }
        let ordinary = confirmed || broker.props.calc_on_every_tick;
        let tick = Tick {
            index,
            bar,
            confirmed,
            realtime,
        };
        calculate(&mut broker, tick, ordinary, script);
        if confirmed {
            self.committed = broker.clone();
        } else {
            self.last = Some((broker.clone(), bar));
        }
        broker
    }
}

/// Returns a bar from `(time, open, high, low, close, volume)`.
fn bar((time, open, high, low, close, volume): (i64, f64, f64, f64, f64, f64)) -> Bar {
    Bar::new(time, open, high, low, close, volume)
}

/// Returns `(id, bar, price)` of every exit fill.
fn exits(broker: &Broker) -> Vec<(&str, usize, f64)> {
    broker
        .fills
        .iter()
        .filter(|f| f.exit)
        .map(|f| (f.id.as_str(), f.bar, f.price))
        .collect()
}

/// A limit exit placed on the first update of a live bar survives the
/// later updates and fills once, with or without recalculating on fills.
#[test]
fn realtime_pending_limit_survives_to_the_confirmed_bar() {
    for coof in [true, false] {
        let seed = 1_795_896_000_000;
        let target = 1_795_939_200_000;
        let tp = 69.14;
        let mut submitted = false;
        let mut script = |b: &mut Broker, t: Tick| {
            if t.bar.time_ms == seed && t.confirmed {
                b.entry(&EntryArgs::new("S", Direction::Short).qty(1.0));
            }
            if t.bar.time_ms == target
                && t.realtime
                && !t.confirmed
                && b.lots.len() == 1
                && !submitted
                && t.bar.low > tp
            {
                b.exit(&ExitArgs::new("TP", "S").limit(tp));
                submitted = true;
            }
        };
        let mut live = Live::new(Props {
            calc_on_every_tick: true,
            calc_on_order_fills: coof,
            ..Props::default()
        });
        // Closed spot bars from the frozen 4h prefix, ending at 04:00 UTC.
        let history = [
            (1_795_896_000_000, 70.57, 70.74, 70.07, 70.53, 106874.2983),
            (1_795_910_400_000, 70.53, 70.74, 70.11, 70.35, 60598.5971),
            (1_795_924_800_000, 70.35, 71.21, 70.25, 70.74, 32042.7581),
        ];
        for (i, closed) in history.into_iter().enumerate() {
            live.update(i, bar(closed), true, false, &mut script);
        }
        // Native TradingView Replay snapshots, before any recomputation.
        let snapshots = [
            (target, 70.74, 70.74, 70.74, 70.74, 13184.27245),
            (target, 70.74, 70.9, 69.32, 69.99, 52737.0898),
            (target, 70.74, 70.9, 69.32, 69.81, 69312.6286),
            (target, 70.74, 70.9, 69.32, 69.61, 75283.1619),
            (target, 70.74, 70.9, 69.12, 69.39, 91677.5288),
            (target, 70.74, 70.9, 69.12, 69.44, 95340.1926),
            (target, 70.74, 70.9, 69.12, 69.95, 106359.5683),
            (target, 70.74, 70.9, 69.12, 69.95, 109333.511275),
        ];
        let first = live.update(3, bar(snapshots[0]), false, true, &mut script);
        assert_eq!(first.lots.len(), 1, "coof={coof}");
        assert!(
            first
                .pending
                .iter()
                .any(|order| order.id == "TP" && order.limit == Some(tp)),
            "coof={coof}"
        );
        for snapshot in &snapshots[1..] {
            live.update(3, bar(*snapshot), false, true, &mut script);
        }
        // TradingView's Pine Logs report this closing update immediately
        // before the first 12:00 update.
        let closing = (target, 70.74, 70.9, 69.12, 70.5, 118255.3402);
        live.update(3, bar(closing), true, true, &mut script);
        let next = (1_795_953_600_000, 70.5, 70.5, 70.5, 70.5, 841.4858);
        let successor = live.update(4, bar(next), false, true, &mut script);
        let committed = &live.committed;
        assert_eq!(exits(committed), [("TP", 3, tp)], "coof={coof}");
        assert_eq!(committed.trades.len(), 1);
        assert!(committed.lots.is_empty());
        assert_eq!(successor.trades.len(), 1);
        assert!(successor.lots.is_empty());
    }
}

/// An order sent from a fill callback on a live bar survives the next
/// update without `calc_on_every_tick`.
#[test]
fn realtime_fill_callback_order_survives_without_calculating_on_every_tick() {
    let hour = 3_600_000;
    let mut submitted = false;
    let mut script = |b: &mut Broker, t: Tick| {
        if t.index == 0 && t.confirmed {
            b.entry(&EntryArgs::new("E", Direction::Long).qty(1.0));
        }
        if t.index == 1 && t.realtime && !t.confirmed && b.lots.len() == 1 && !submitted {
            b.entry(&EntryArgs::new("CB", Direction::Long).qty(1.0).limit(99.0));
            submitted = true;
        }
    };
    let mut live = Live::new(Props {
        calc_on_order_fills: true,
        pyramiding: 2,
        ..Props::default()
    });
    live.update(
        0,
        bar((0, 100.0, 100.0, 100.0, 100.0, 1.0)),
        true,
        false,
        &mut script,
    );
    // E fills on the opening update; CB's limit is below every price so far.
    let opening = live.update(
        1,
        bar((hour, 100.0, 100.0, 100.0, 100.0, 1.0)),
        false,
        true,
        &mut script,
    );
    assert_eq!(opening.fills.len(), 1);
    assert_eq!(opening.fills[0].id, "E");
    assert_eq!(opening.pending.len(), 1);
    assert_eq!(opening.pending[0].id, "CB");
    assert_eq!(opening.pending[0].limit, Some(99.0));
    let assert_filled = |broker: &Broker, phase: &str| {
        let fills: Vec<_> = broker
            .fills
            .iter()
            .map(|f| (f.id.as_str(), f.bar, f.price, f.qty))
            .collect();
        assert_eq!(
            fills,
            [("E", 1, 100.0, 1.0), ("CB", 1, 99.0, 1.0)],
            "{phase}"
        );
        let lots: Vec<_> = broker.lots.iter().map(|l| (l.id.as_str(), l.qty)).collect();
        assert_eq!(lots, [("E", 1.0), ("CB", 1.0)], "{phase}");
        assert!(broker.pending.is_empty(), "{phase}");
    };
    // The next update of the same bar crosses the limit.
    let second = live.update(
        1,
        bar((hour, 100.0, 100.0, 98.0, 98.0, 2.0)),
        false,
        true,
        &mut script,
    );
    assert_filled(&second, "second update of the same bar");
    live.update(
        1,
        bar((hour, 100.0, 101.0, 98.0, 100.0, 3.0)),
        true,
        true,
        &mut script,
    );
    live.update(
        2,
        bar((2 * hour, 100.0, 100.0, 100.0, 100.0, 1.0)),
        false,
        true,
        &mut script,
    );
    assert_filled(&live.committed, "confirmed bar");
}

/// An order waiting from a closed bar fills once on the live bar, at the
/// same price and bar as when that bar is later run as history.
#[test]
fn a_live_bar_fills_like_history() {
    for coof in [false, true] {
        let h = 3_600_000;
        let props = Props {
            calc_on_order_fills: coof,
            close_entries_rule: CloseEntriesRule::Fifo,
            ..Props::default()
        };
        let mut script = |b: &mut Broker, t: Tick| {
            if t.index == 2 {
                b.entry(&EntryArgs::new("L", Direction::Long).qty(1.0).limit(96.0));
            }
            if b.position_size() > 0.0 {
                b.exit(&ExitArgs::new("X", "L").limit(104.0).stop(90.0));
            }
        };
        let mut bars: Vec<Bar> = (0..3)
            .map(|i| bar((i * h, 100.0, 100.5, 99.5, 100.0, 1.0)))
            .collect();
        let mut live = Live::new(props.clone());
        for (i, closed) in bars.iter().enumerate() {
            live.update(i, *closed, true, false, &mut script);
        }
        // The live bar: up to 101, down through the limit to 95, close 97.
        let updates = [
            (100.0, 100.0, 100.0, 100.0),
            (100.0, 101.0, 100.0, 100.5),
            (100.0, 101.0, 98.0, 98.5),
            (100.0, 101.0, 95.0, 96.0),
            (100.0, 101.0, 95.0, 97.0),
        ];
        for (o, hi, lo, c) in updates {
            live.update(3, bar((3 * h, o, hi, lo, c, 1.0)), false, true, &mut script);
        }
        let closed = bar((3 * h, 100.0, 101.0, 95.0, 97.0, 1.0));
        live.update(3, closed, true, true, &mut script);
        live.update(
            4,
            bar((4 * h, 97.0, 97.0, 97.0, 97.0, 1.0)),
            false,
            true,
            &mut script,
        );
        bars.push(closed);

        let history = run(
            props,
            &bars.into_iter().map(Into::into).collect::<Vec<_>>(),
            |ctx| {
                if ctx.index() == 2 {
                    ctx.send(Command::Entry(
                        EntryArgs::new("L", Direction::Long).qty(1.0).limit(96.0),
                    ));
                }
                if ctx.broker().position_size() > 0.0 {
                    ctx.send(Command::Exit(
                        ExitArgs::new("X", "L").limit(104.0).stop(90.0),
                    ));
                }
            },
        );
        let fills = |b: &Broker| -> Vec<(String, usize, f64)> {
            b.fills
                .iter()
                .map(|f| (f.id.clone(), f.bar, f.price))
                .collect()
        };
        assert_eq!(
            fills(&live.committed),
            [("L".to_owned(), 3, 96.0)],
            "calc_on_order_fills={coof}"
        );
        assert_eq!(
            fills(&live.committed),
            fills(&history.broker),
            "calc_on_order_fills={coof}"
        );
    }
}
