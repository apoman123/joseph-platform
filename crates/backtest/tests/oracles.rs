// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The TradingView order-fill oracles in `oracles/order_fills/`, held to
//! what TradingView showed.
//!
//! From OpenTern `crates/pine/tests/oracles.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`, which runs the Pine scripts;
//! here each script's logic is a Rust closure over the broker (the scripts
//! stay as data in `oracles/order_fills/`, with their provenance in its
//! README). TradingView's results came from BYBIT:SOLUSDT.P history; the
//! bars here are synthetic bars of the same shape, as in OpenTern. Its
//! `conditional_state` oracle tests Pine `varip` state and is left to the
//! Pine engine.

use joseph_backtest::{
    Bar, BarInput, Broker, CloseArgs, Command, Ctx, Direction, EntryArgs, ExitArgs, Props, Stage,
    run,
};

/// The oracles' signal bar (`input.int(20, "Signal bar")`).
const FIRST: usize = 20;

/// Returns 26 flat daily bars, except bar 21 (open nearer its high:
/// O → H → L → C) and bar 22.
fn bars() -> Vec<BarInput> {
    (0..26)
        .map(|i| {
            let (open, high, low, close) = match i {
                21 => (100.0, 102.0, 90.0, 95.0),
                22 => (95.0, 103.0, 94.0, 101.0),
                _ => (100.0, 101.0, 99.0, 100.0),
            };
            BarInput::from(Bar::new(i * 86_400_000, open, high, low, close, 1.0))
        })
        .collect()
}

/// Returns `(id, exit, bar, price)` of every fill.
fn fills(broker: &Broker) -> Vec<(String, bool, usize, f64)> {
    broker
        .fills
        .iter()
        .map(|f| (f.id.clone(), f.exit, f.bar, f.price))
        .collect()
}

/// Returns a market entry `id` of one contract going `direction`.
fn entry(id: &str, direction: Direction) -> Command {
    Command::Entry(EntryArgs::new(id, direction).qty(1.0))
}

/// The properties `shared_tick.pine` declares.
fn shared_tick_props() -> Props {
    Props {
        calc_on_order_fills: true,
        pyramiding: 2,
        margin_long: 0.0,
        margin_short: 0.0,
        ..Props::default()
    }
}

/// `shared_tick.pine`: returns the run and the position size the script
/// saw at each execution on bar 21.
fn shared_tick(reverse: bool) -> (Broker, Vec<f64>) {
    let mut sizes = Vec::new();
    let ran = run(shared_tick_props(), &bars(), |ctx| {
        let b = ctx.broker();
        if ctx.index() == FIRST + 1 {
            sizes.push(b.position_size());
        }
        let first_is_a = b.lots.len() == 1 && b.lots[0].id == "A";
        if ctx.index() == FIRST {
            ctx.send(entry("A", Direction::Long));
            if !reverse {
                ctx.send(entry("B", Direction::Long));
            }
        }
        if first_is_a {
            if reverse {
                ctx.send(entry("R", Direction::Short));
            } else {
                ctx.send(Command::Cancel { id: "B".to_owned() });
            }
        }
    });
    (ran.broker, sizes)
}

/// Shared tick: both orders fill before the callback can cancel one.
#[test]
fn shared_tick_fills_both_orders_before_a_callback_can_cancel() {
    let (broker, _) = shared_tick(false);
    let f = fills(&broker);
    assert_eq!(f.len(), 2);
    assert!(
        f.iter()
            .all(|(_, exit, bar, price)| !exit && *bar == 21 && *price == 100.0)
    );
}

/// Shared tick, reversal mode: the script sees +1, then -1, then -1.
#[test]
fn shared_tick_reversal_shows_no_flat_position() {
    let (_, sizes) = shared_tick(true);
    // TradingView: +1 → -1 → -1.
    assert_eq!(sizes, [1.0, -1.0, -1.0]);
}

/// The settings `closing_tick.pine` runs with.
struct ClosingTick {
    /// `process_orders_on_close`.
    on_close: bool,
    /// "Immediate exit".
    immediate: bool,
    /// "Fill on four successive ticks".
    ladder: bool,
}

/// `closing_tick.pine`: returns the run and, per bar, the open-trade count
/// the script saw at each execution.
fn closing_tick(settings: &ClosingTick) -> (Broker, Vec<Vec<usize>>) {
    let props = Props {
        calc_on_order_fills: true,
        process_orders_on_close: settings.on_close,
        ..Props::default()
    };
    let inputs = bars();
    let mut open_counts = vec![Vec::new(); inputs.len()];
    let ran = run(props, &inputs, |ctx: &mut Ctx<'_>| {
        let b = ctx.broker();
        let (open, closed) = (b.lots.len(), b.trades.len());
        let i = ctx.index();
        if (FIRST..=FIRST + 4).contains(&i) {
            open_counts[i].push(open);
        }
        if settings.ladder {
            if i == FIRST || (i == FIRST + 1 && open < 4) {
                ctx.send(Command::Order(
                    EntryArgs::new(&format!("L{open}"), Direction::Long).qty(1.0),
                ));
            }
        } else {
            if i == FIRST && open == 0 && closed == 0 {
                ctx.send(Command::Entry(EntryArgs::new("A", Direction::Long)));
            }
            if open == 1 {
                ctx.send(Command::Close(CloseArgs {
                    immediately: settings.immediate,
                    ..CloseArgs::new("A")
                }));
            }
        }
    });
    (ran.broker, open_counts)
}

/// Closing tick, ladder: four fills on one bar.
#[test]
fn closing_tick_ladder_fills_four_times_on_one_bar() {
    let (broker, _) = closing_tick(&ClosingTick {
        on_close: false,
        immediate: false,
        ladder: true,
    });
    let bars: Vec<usize> = broker.fills.iter().map(|f| f.bar).collect();
    assert_eq!(bars, [21, 21, 21, 21]);
}

/// Returns the fills TradingView showed with "On bar close" off: A and its
/// close at bar 21's open.
fn both_at_the_open() -> Vec<(String, bool, usize, f64)> {
    vec![
        ("A".to_owned(), false, 21, 100.0),
        ("Close entry(s) order A".to_owned(), true, 21, 100.0),
    ]
}

/// TradingView (BYBIT:SOLUSDT.P 4h, 2022-01-04 12:00 UTC, O 171.795): with
/// order execution delayed a tick, A fills at the next bar's open and the
/// market close sent from its fill callback fills at that same open price.
#[test]
fn closing_tick_callback_close_fills_on_the_open_tick() {
    let (broker, open_counts) = closing_tick(&ClosingTick {
        on_close: false,
        immediate: false,
        ladder: false,
    });
    assert_eq!(fills(&broker), both_at_the_open());
    // Three passes: after A, after its close, at the bar's close.
    assert_eq!(open_counts[21], [1, 0, 0]);
}

/// The same with `immediately = true`.
#[test]
fn closing_tick_immediate_close_fills_on_the_open_tick() {
    let (broker, _) = closing_tick(&ClosingTick {
        on_close: false,
        immediate: true,
        ladder: false,
    });
    assert_eq!(fills(&broker), both_at_the_open());
}

/// TradingView, same bars with orders filled at the close: A fills at the
/// signal bar's close with no extra pass; the script first sees it on the
/// next bar, whose close fills the exit. One pass per bar.
#[test]
fn closing_tick_on_bar_close_runs_once_per_bar() {
    let (broker, open_counts) = closing_tick(&ClosingTick {
        on_close: true,
        immediate: false,
        ladder: false,
    });
    assert_eq!(
        fills(&broker),
        [
            ("A".to_owned(), false, 20, 100.0),
            ("Close entry(s) order A".to_owned(), true, 21, 95.0)
        ]
    );
    assert_eq!(open_counts[20], [0]);
    assert_eq!(open_counts[21], [1]);
    assert_eq!(open_counts[22], [0]);
}

/// Path: a limit at a price the path already passed fills only on the
/// next bar.
#[test]
fn path_successor_misses_the_consumed_high_until_the_next_bar() {
    let props = Props {
        calc_on_order_fills: true,
        pyramiding: 2,
        ..Props::default()
    };
    let ran = run(props, &bars(), |ctx| {
        let bar = ctx.input().bar;
        let b = ctx.broker();
        let (open, closed) = (b.lots.len(), b.trades.len());
        let i = ctx.index();
        if i == FIRST {
            ctx.send(Command::Entry(EntryArgs::new("A", Direction::Short)));
        }
        if i == FIRST + 1 && open == 1 && closed == 0 {
            let limit = (bar.open + bar.high) / 2.0;
            ctx.send(Command::Entry(
                EntryArgs::new("B", Direction::Short).limit(limit),
            ));
        }
        if open == 2 {
            let limit = (bar.open + bar.low) / 2.0;
            ctx.send(Command::Exit(ExitArgs::new("TP", "B").limit(limit)));
        }
        if closed == 1 {
            ctx.send(Command::Entry(
                EntryArgs::new("C", Direction::Short).limit(bar.high),
            ));
        }
        assert!(matches!(ctx.stage(), Stage::Close | Stage::Fill(_)));
    });
    let f = fills(&ran.broker);
    let on = |id: &str| {
        f.iter()
            .find(|x| x.0 == id)
            .map(|x| (x.2, x.3))
            .expect("the order filled")
    };
    assert_eq!(on("A").0, 21);
    assert_eq!(on("B").0, 21);
    assert_eq!(on("TP").0, 21);
    // C's limit is bar 21's high, already passed: it fills on bar 22.
    assert_eq!(on("C"), (22, 102.0));
}
