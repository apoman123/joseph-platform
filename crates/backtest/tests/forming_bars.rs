// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The host's intrabar feed: a forming bar driven snapshot by snapshot.
//!
//! `calc_on_every_tick` is a live-bar property — TradingView recalculates
//! the strategy on every tick of a forming bar, and the Python twin's
//! historical run runs a strategy once per closed bar either way. A live
//! host feeds the forming bar through [`Session::begin_forming`] and
//! [`Session::update_forming`]: each snapshot restarts the walk from the
//! committed broker, resumes it from the previous snapshot
//! ([`joseph_backtest::Broker::resume_fill_bar`]) so orders fill once and
//! only on what is new, and runs the script on every update only with the
//! property. The vectors are hand-built to Pine's forming-bar semantics;
//! `tests/live_bars.rs` holds the same walk at the `Broker` level, with
//! TradingView Replay snapshots.

use joseph_backtest::{
    Bar, BarInput, Broker, CloseAllArgs, Command, Direction, EntryArgs, ExitArgs, Props,
    ReportContext, RunSettings, ScriptSession, Session, Stage, Step, bar_inputs, run, script_props,
    verify,
};
use serde_json::Map;

/// Returns the bar at `(time, open, high, low, close)` with volume 1.
fn bar((time, open, high, low, close): (i64, f64, f64, f64, f64)) -> Bar {
    Bar::new(time, open, high, low, close, 1.0)
}

/// Returns the input of `bar` with no intrabar data, session or rate.
fn input(bar: Bar) -> BarInput {
    BarInput::from(bar)
}

/// Returns oscillating bars an hour apart.
fn bars() -> Vec<Bar> {
    (0..30)
        .map(|i| {
            let x = f64::from(i);
            let close = 100.0 + 5.0 * (x / 3.0).sin();
            bar((
                i64::from(i) * 3_600_000,
                close - 0.5,
                close + 1.5,
                close - 1.5,
                close,
            ))
        })
        .collect()
}

/// Runs `script` at every execution of the session, as a host drives one.
fn drain(session: &mut Session, mut script: impl FnMut(&mut Session)) {
    while session.next_stage().is_some() {
        script(session);
    }
}

/// Checks the Python twin's definition of a historical run: a strategy
/// with `calc_on_every_tick` runs once per closed bar like one without
/// it — the same fills and the same tape — and the host verifies the
/// record with the property resolved.
#[test]
fn history_runs_once_per_bar_with_or_without_the_property() {
    let bars = bars();
    let driven = |props: Props| {
        let mut session = ScriptSession::new(props, Map::new());
        for (index, input) in bar_inputs(&bars, "1h").iter().enumerate() {
            session.session.begin_bar(index, input);
            while session.session.next_stage().is_some() {
                let commands = if index == 0 {
                    vec![Command::Entry(
                        EntryArgs::new("L", Direction::Long).qty(2.0),
                    )]
                } else if session.session.broker().position_size() != 0.0 {
                    vec![Command::Exit(
                        ExitArgs::new("X", "L").profit(300.0).loss(200.0),
                    )]
                } else {
                    Vec::new()
                };
                for command in commands {
                    session.send(command).expect("the command is in bounds");
                }
            }
        }
        session.finish()
    };
    let plain = driven(Props::default());
    let ticked = driven(Props {
        calc_on_every_tick: true,
        ..Props::default()
    });
    assert!(!ticked.0.fills.is_empty(), "the scenario must fill");
    assert_eq!(
        ticked.0.fills, plain.0.fills,
        "a historical run fills the same with or without the property"
    );
    assert_eq!(
        ticked.1.tape, plain.1.tape,
        "and runs the script the same number of times"
    );
    let props = script_props(
        &Map::new(),
        &RunSettings {
            strategy_properties: Some(
                serde_json::json!({"calc_on_every_tick": true})
                    .as_object()
                    .expect("an object")
                    .clone(),
            ),
            mintick: 0.01,
            ..RunSettings::default()
        },
        bars[0].open,
    )
    .expect("the property resolves for SDK runs");
    let verified = verify(props, &bars, "1h", &ticked.1, &ReportContext::default())
        .expect("the host verifies the record");
    assert_eq!(verified.run.broker.fills, ticked.1.fills);
}

/// Checks that the script runs on every update of a forming bar only with
/// `calc_on_every_tick`: three snapshots, the last confirming the bar —
/// three executions with the property, the confirmed one alone without.
#[test]
fn the_script_runs_on_every_update_only_with_the_property() {
    for every_tick in [true, false] {
        let props = Props {
            calc_on_every_tick: every_tick,
            ..Props::default()
        };
        let mut session = Session::new(props);
        let snapshots = [
            bar((60_000, 100.0, 100.0, 100.0, 100.0)),
            bar((60_000, 100.0, 101.0, 99.0, 100.5)),
            bar((60_000, 100.0, 101.0, 99.0, 100.0)),
        ];
        let mut runs = 0;
        session.begin_forming(0, &input(snapshots[0]));
        drain(&mut session, |_| runs += 1);
        for (index, snapshot) in snapshots[1..].iter().enumerate() {
            session.update_forming(&input(*snapshot), index == 1);
            drain(&mut session, |_| runs += 1);
        }
        assert_eq!(
            runs,
            if every_tick { 3 } else { 1 },
            "calc_on_every_tick={every_tick}"
        );
    }
}

/// Checks the forming bar's orders fill once and only on what is new:
/// TradingView Replay snapshots (BYBIT:SOLUSDT 4h) from `live_bars.rs` —
/// a limit exit placed on the first forming update of the target bar
/// survives the seven later ones and fills once, at the take-profit, on
/// the confirmed update, with or without `calc_on_order_fills`.
#[test]
fn orders_fill_once_and_only_on_what_is_new() {
    for coof in [true, false] {
        let seed = 1_795_896_000_000;
        let target = 1_795_939_200_000;
        let tp = 69.14;
        let props = Props {
            calc_on_every_tick: true,
            calc_on_order_fills: coof,
            ..Props::default()
        };
        let mut session = Session::new(props);
        let mut submitted = false;
        // Short the seed bar; on the first forming update of the target
        // bar, place the take-profit limit once the position is open.
        let mut script = |time_ms: i64, low: f64, confirmed: bool, session: &mut Session| {
            if time_ms == seed {
                session.send(Command::Entry(
                    EntryArgs::new("S", Direction::Short).qty(1.0),
                ));
            }
            if time_ms == target
                && !confirmed
                && session.broker().lots.len() == 1
                && !submitted
                && low > tp
            {
                session.send(Command::Exit(ExitArgs::new("TP", "S").limit(tp)));
                submitted = true;
            }
        };
        // Closed spot bars from the frozen 4h prefix, ending at 04:00 UTC.
        let history = [
            (seed, 70.57, 70.74, 70.07, 70.53),
            (1_795_910_400_000, 70.53, 70.74, 70.11, 70.35),
            (1_795_924_800_000, 70.35, 71.21, 70.25, 70.74),
        ];
        for (index, closed) in history.into_iter().enumerate() {
            let closed = bar(closed);
            session.begin_bar(index, &input(closed));
            drain(&mut session, |session| {
                script(closed.time_ms, closed.low, true, session);
            });
        }
        // Native TradingView Replay snapshots, before any recomputation.
        let snapshots = [
            (target, 70.74, 70.74, 70.74, 70.74),
            (target, 70.74, 70.9, 69.32, 69.99),
            (target, 70.74, 70.9, 69.32, 69.81),
            (target, 70.74, 70.9, 69.32, 69.61),
            (target, 70.74, 70.9, 69.32, 69.39),
            (target, 70.74, 70.9, 69.32, 69.44),
            (target, 70.74, 70.9, 69.32, 69.95),
            (target, 70.74, 70.9, 69.32, 69.95),
        ];
        let first = bar(snapshots[0]);
        session.begin_forming(3, &input(first));
        drain(&mut session, |session| {
            script(target, first.low, false, session);
        });
        for snapshot in &snapshots[1..] {
            let snapshot = bar(*snapshot);
            session.update_forming(&input(snapshot), false);
            drain(&mut session, |session| {
                script(target, snapshot.low, false, session);
            });
        }
        // TradingView's Pine Logs report this closing update immediately
        // before the first 12:00 update.
        let closing = bar((target, 70.74, 70.9, 69.12, 70.5));
        session.update_forming(&input(closing), true);
        drain(&mut session, |session| {
            script(target, closing.low, true, session);
        });
        let broker = session.finish().broker;
        let exits: Vec<(&str, usize, f64)> = broker
            .fills
            .iter()
            .filter(|f| f.exit)
            .map(|f| (f.id.as_str(), f.bar, f.price))
            .collect();
        assert_eq!(exits, [("TP", 3, tp)], "coof={coof}");
        assert_eq!(broker.trades.len(), 1, "coof={coof}");
        assert!(broker.lots.is_empty(), "coof={coof}");
    }
}

/// Checks a confirmed forming bar fills like the same bar run as history:
/// a limit entry and a bracket exit, driven snapshot by snapshot against
/// the `run` loop over the whole series — with and without
/// `calc_on_every_tick`.
#[test]
fn a_confirmed_forming_bar_fills_like_history() {
    for every_tick in [true, false] {
        let h = 3_600_000;
        let props = Props {
            calc_on_every_tick: every_tick,
            ..Props::default()
        };
        let flat = |i: usize| {
            bar((
                i64::try_from(i).expect("a small index") * h,
                100.0,
                100.5,
                99.5,
                100.0,
            ))
        };
        let script = |index: usize, session: &mut Session| {
            if index == 2 {
                session.send(Command::Entry(
                    EntryArgs::new("L", Direction::Long).qty(1.0).limit(96.0),
                ));
            }
            if session.broker().position_size() > 0.0 {
                session.send(Command::Exit(
                    ExitArgs::new("X", "L").limit(104.0).stop(90.0),
                ));
            }
        };
        let mut session = Session::new(props.clone());
        for index in 0..3 {
            session.begin_bar(index, &input(flat(index)));
            drain(&mut session, |session| script(index, session));
        }
        // The live bar: up to 101, down through the limit to 95, close 97.
        let updates = [
            (100.0, 100.0, 100.0, 100.0),
            (100.0, 101.0, 100.0, 100.5),
            (100.0, 101.0, 98.0, 98.5),
            (100.0, 101.0, 95.0, 96.0),
            (100.0, 101.0, 95.0, 97.0),
        ];
        let (first, rest) = updates.split_first().expect("a first snapshot");
        session.begin_forming(3, &input(bar((3 * h, first.0, first.1, first.2, first.3))));
        drain(&mut session, |session| script(3, session));
        for (open, high, low, close) in rest {
            let snapshot = bar((3 * h, *open, *high, *low, *close));
            session.update_forming(&input(snapshot), false);
            drain(&mut session, |session| script(3, session));
        }
        let closed = bar((3 * h, 100.0, 101.0, 95.0, 97.0));
        session.update_forming(&input(closed), true);
        drain(&mut session, |session| script(3, session));
        session.begin_bar(4, &input(bar((4 * h, 97.0, 97.0, 97.0, 97.0))));
        drain(&mut session, |session| script(4, session));
        let driven = session.finish().broker;

        // The same series as history, through the `run` loop.
        let mut history: Vec<Bar> = (0..3).map(flat).collect();
        history.push(closed);
        history.push(bar((4 * h, 97.0, 97.0, 97.0, 97.0)));
        let ran = run(
            props,
            &history.into_iter().map(Into::into).collect::<Vec<_>>(),
            |ctx| {
                let index = ctx.index();
                if index == 2 {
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
            fills(&driven),
            [("L".to_owned(), 3, 96.0)],
            "calc_on_every_tick={every_tick}"
        );
        assert_eq!(
            fills(&driven),
            fills(&ran.broker),
            "calc_on_every_tick={every_tick}"
        );
        assert_eq!(
            driven.equity, ran.broker.equity,
            "calc_on_every_tick={every_tick}"
        );
    }
}

/// Checks the tape holds the closed bars around a forming one: the
/// forming bar's executions apply to the broker — its limit fills — but
/// the tape, the replayable record over closed bars, records none of
/// them; the historical bars keep theirs.
#[test]
fn the_tape_holds_the_closed_bars_around_a_forming_one() {
    let h = 3_600_000;
    let props = Props {
        calc_on_every_tick: true,
        ..Props::default()
    };
    let mut session = Session::new(props);
    let script = |index: usize, confirmed: bool, session: &mut Session| match index {
        1 if !confirmed => {
            if session.broker().position_size() == 0.0 {
                session.send(Command::Entry(
                    EntryArgs::new("L", Direction::Long).limit(99.5),
                ));
            }
        }
        2 => {
            if session.broker().position_size() > 0.0 {
                session.send(Command::CloseAll(CloseAllArgs::default()));
            }
        }
        _ => {}
    };
    session.begin_bar(0, &input(bar((0, 100.0, 100.0, 100.0, 100.0))));
    drain(&mut session, |session| script(0, true, session));
    let snapshots = [
        bar((h, 100.0, 100.0, 100.0, 100.0)),
        bar((h, 100.0, 100.0, 99.0, 99.5)),
        bar((h, 100.0, 100.0, 99.0, 100.0)),
    ];
    session.begin_forming(1, &input(snapshots[0]));
    drain(&mut session, |session| script(1, false, session));
    for (index, snapshot) in snapshots[1..].iter().enumerate() {
        session.update_forming(&input(*snapshot), index == 1);
        drain(&mut session, |session| script(1, index == 1, session));
    }
    session.begin_bar(2, &input(bar((2 * h, 100.5, 100.5, 100.5, 100.5))));
    drain(&mut session, |session| script(2, true, session));
    session.begin_bar(3, &input(bar((3 * h, 100.5, 100.5, 100.5, 100.5))));
    drain(&mut session, |session| script(3, true, session));
    let ran = session.finish();
    let fills: Vec<(usize, f64)> = ran.broker.fills.iter().map(|f| (f.bar, f.price)).collect();
    assert_eq!(
        fills,
        [(1, 99.5), (3, 100.5)],
        "the forming bar's limit fills, and the close fills on the next bar"
    );
    assert_eq!(
        ran.tape.steps,
        vec![Step {
            bar: 2,
            stage: Stage::Close,
            commands: vec![Command::CloseAll(CloseAllArgs::default())],
        }],
        "only the closed bars' executions are on the tape"
    );
}
