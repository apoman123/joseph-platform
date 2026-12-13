// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Every order type and strategy property through the Rust SDK's order API.
//!
//! Each test runs a small strategy through the SDK's own bar loop
//! ([`Entrypoint::evaluate`], the code a Wasm guest runs), then verifies
//! its record the way the Market service does
//! ([`joseph_backtest::verify_run`]), and checks the host's broker.

use joseph_script_sdk::backtest::{
    Bar as BtBar, Broker, ExitLeg, HostRun, OrderKind, RunSettings, verify_run,
};
use joseph_script_sdk::runtime::{Entrypoint, StrategyEntry};
use joseph_script_sdk::wire::{Bar, GuestInput, Simulation};
use joseph_script_sdk::{
    ABI_VERSION, CloseAllArgs, CloseArgs, Declaration, Direction, EntryArgs, ErrorKind, ExitArgs,
    OcaType, RiskRule, Role, Script, ScriptError, Strategy, StrategyContext,
};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// What a test strategy does on bar `index`.
type Plan = fn(usize, &mut StrategyContext) -> Result<(), ScriptError>;

thread_local! {
    /// The running test's declared properties and plan.
    static PLAN: RefCell<(Map<String, Value>, Option<Plan>)> = RefCell::new((Map::new(), None));
}

/// A strategy that declares and does what the running test set.
#[derive(Default)]
struct Planned;

impl Script for Planned {
    /// Declares the test's properties.
    fn declaration() -> Declaration {
        Declaration::new("planned").properties(PLAN.with(|plan| plan.borrow().0.clone()))
    }
}

impl Strategy for Planned {
    /// Runs the test's plan.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let plan = PLAN.with(|plan| plan.borrow().1).expect("a plan is set");
        plan(ctx.bar_index().expect("a bar is visible"), ctx)
    }
}

/// Returns the standard test bars (hourly, open/high/low/close).
fn standard() -> Vec<(f64, f64, f64, f64)> {
    vec![
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 102.0, 98.0, 101.0),
        (101.0, 106.0, 100.0, 105.0),
        (105.0, 107.0, 95.0, 96.0),
        (96.0, 99.0, 90.0, 98.0),
        (98.0, 110.0, 97.0, 109.0),
        (109.0, 112.0, 108.0, 111.0),
    ]
}

/// Returns `prices` as hourly wire bars.
fn bars(prices: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &(o, h, l, c))| Bar::new(i as i64 * 3_600_000, o, h, l, c, 10.0))
        .collect()
}

/// Returns a job over `prices` with `settings`.
fn job(prices: &[(f64, f64, f64, f64)], settings: Option<RunSettings>) -> GuestInput {
    GuestInput {
        abi: ABI_VERSION,
        role: Role::Strategy,
        params: Map::new(),
        bars: bars(prices),
        intrabars: Vec::new(),
        extra_series: BTreeMap::new(),
        periods: BTreeMap::new(),
        instrument_id: "test:spot:AAA".into(),
        timeframe: "1h".into(),
        snapshot: Map::new(),
        simulation: Simulation::default(),
        strategy_settings: settings,
    }
}

/// Returns settings with a 0.01 tick and the run `overrides`.
fn settings(overrides: Value) -> RunSettings {
    RunSettings {
        strategy_properties: overrides.as_object().cloned(),
        mintick: 0.01,
        ..RunSettings::default()
    }
}

/// Runs `plan` declaring `props` over `prices` with `settings`, verifies the
/// record as the host does, and returns the host's broker.
fn run_with(
    props: Value,
    prices: &[(f64, f64, f64, f64)],
    settings: RunSettings,
    plan: Plan,
) -> Result<Broker, ScriptError> {
    PLAN.with(|cell| {
        *cell.borrow_mut() = (props.as_object().cloned().unwrap_or_default(), Some(plan))
    });
    let input = job(prices, Some(settings.clone()));
    let result = StrategyEntry::<Planned>::evaluate(input.clone())?;
    let record = result.backtest.expect("a strategy reports its record");
    let host = HostRun {
        settings,
        bars: input
            .bars
            .iter()
            .map(|b| BtBar::new(b.time_ms, b.open, b.high, b.low, b.close, b.volume))
            .collect(),
        timeframe: "1h".into(),
        record,
        context: Default::default(),
        intrabars: Vec::new(),
    };
    let verified = verify_run(&host).expect("the host's replay reproduces the run");
    Ok(verified.run.broker)
}

/// Runs `plan` declaring `props` over the standard bars.
fn run(props: Value, plan: Plan) -> Broker {
    run_with(props, &standard(), settings(json!({})), plan).expect("runs")
}

/// Returns the fill prices of `broker`.
fn prices(broker: &Broker) -> Vec<f64> {
    broker.fills.iter().map(|fill| fill.price).collect()
}

/// A market entry fills at the next bar's open.
#[test]
fn market_entries_fill_at_the_next_open() {
    let broker = run(json!({}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0)),
        _ => Ok(()),
    });
    assert_eq!(prices(&broker), [100.0]);
    assert_eq!(broker.fills[0].bar, 1);
    assert_eq!(broker.position_size(), 1.0);
}

/// Limit, stop and stop-limit entries fill along the bar's path.
#[test]
fn limit_stop_and_stop_limit_entries_fill_on_the_path() {
    let limit = run(json!({}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0).limit(98.5)),
        _ => Ok(()),
    });
    assert_eq!(prices(&limit), [98.5]);
    let stop = run(json!({}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0).stop(103.0)),
        _ => Ok(()),
    });
    assert_eq!(prices(&stop), [103.0]);
    assert_eq!(stop.fills[0].bar, 2);
    let stop_limit = run(json!({}), |i, ctx| match i {
        0 => ctx.strategy().entry(
            EntryArgs::new("L", Direction::Long)
                .qty(1.0)
                .stop(101.5)
                .limit(100.5),
        ),
        _ => Ok(()),
    });
    assert_eq!(prices(&stop_limit), [100.5]);
}

/// An exit bracket takes profit at its target and a trailing stop follows
/// the best price.
#[test]
fn exit_brackets_take_profit_stop_out_and_trail() {
    let bracket = run(json!({}), |i, ctx| {
        if i == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(1.0))?;
            ctx.strategy()
                .exit(ExitArgs::new("X", "L").profit(500.0).loss(300.0))?;
        }
        Ok(())
    });
    assert_eq!(prices(&bracket), [100.0, 105.0]);
    assert_eq!(bracket.fills[1].leg, Some(ExitLeg::Target));
    let stopped = run(json!({}), |i, ctx| {
        if i == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(1.0))?;
            ctx.strategy()
                .exit(ExitArgs::new("X", "L").profit(500.0).loss(300.0))?;
        }
        Ok(())
    });
    assert_eq!(prices(&stopped), [105.0, 102.0]);
    assert_eq!(stopped.fills[1].leg, Some(ExitLeg::Stop));
    let trailed = run(json!({}), |i, ctx| {
        if i == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(1.0))?;
            ctx.strategy()
                .exit(ExitArgs::new("X", "L").trail_points(200.0, 100.0))?;
        }
        Ok(())
    });
    assert_eq!(prices(&trailed), [100.0, 101.0]);
    assert_eq!(trailed.fills[1].leg, Some(ExitLeg::Trail));
}

/// A fill in a one-cancels-all group cancels the rest of it.
#[test]
fn oca_groups_cancel_the_other_orders() {
    let broker = run(json!({}), |i, ctx| {
        if i == 0 {
            ctx.strategy().entry(
                EntryArgs::new("A", Direction::Long)
                    .qty(1.0)
                    .stop(103.0)
                    .oca("g", OcaType::Cancel),
            )?;
            ctx.strategy().entry(
                EntryArgs::new("B", Direction::Long)
                    .qty(1.0)
                    .limit(95.5)
                    .oca("g", OcaType::Cancel),
            )?;
        }
        Ok(())
    });
    assert_eq!(prices(&broker), [103.0]);
    assert!(broker.pending.is_empty());
}

/// Pyramiding limits same-direction entries; a named close is FIFO.
#[test]
fn pyramiding_and_fifo_closes() {
    let pyramid = run(json!({"pyramiding": 2}), |i, ctx| match i {
        0..=2 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0)),
        _ => Ok(()),
    });
    assert_eq!(pyramid.position_size(), 2.0);
    let fifo = run(json!({"pyramiding": 2}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("A", Direction::Long).qty(1.0)),
        1 => ctx
            .strategy()
            .entry(EntryArgs::new("B", Direction::Long).qty(2.0)),
        2 => ctx.strategy().close(CloseArgs::new("B")),
        _ => Ok(()),
    });
    assert_eq!(fifo.position_size(), 1.0);
    assert_eq!(fifo.lots[0].id, "B");
    assert_eq!(fifo.trades[0].entry_id, "A");
}

/// close_all, cancel and cancel_all.
#[test]
fn close_all_cancel_and_cancel_all() {
    let closed = run(json!({}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0)),
        1 => ctx.strategy().close_all(CloseAllArgs::default()),
        _ => Ok(()),
    });
    assert_eq!(prices(&closed), [100.0, 101.0]);
    assert_eq!(closed.position_size(), 0.0);
    let cancelled = run(json!({}), |i, ctx| {
        if i == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(1.0).limit(50.0))?;
            ctx.strategy()
                .entry(EntryArgs::new("S", Direction::Short).qty(1.0).limit(150.0))?;
            ctx.strategy()
                .entry(EntryArgs::new("M", Direction::Long).qty(1.0).limit(60.0))?;
            ctx.strategy().cancel("L")?;
            assert_eq!(ctx.broker().pending.len(), 2);
            ctx.strategy().cancel_all()?;
        }
        Ok(())
    });
    assert!(cancelled.fills.is_empty() && cancelled.pending.is_empty());
}

/// Default order sizes: fixed, cash and percent of equity.
#[test]
fn order_size_types() {
    let percent = run(
        json!({"default_qty_type": "percent_of_equity", "default_qty_value": 50}),
        |i, ctx| match i {
            0 => ctx.strategy().entry(EntryArgs::new("L", Direction::Long)),
            _ => Ok(()),
        },
    );
    assert_eq!(percent.fills[0].qty, 50.0);
    let cash = run(
        json!({"default_qty_type": "cash", "default_qty_value": 1000}),
        |i, ctx| match i {
            0 => ctx.strategy().entry(EntryArgs::new("L", Direction::Long)),
            _ => Ok(()),
        },
    );
    assert_eq!(cash.fills[0].qty, 10.0);
    let fixed = run(json!({"default_qty_value": 3}), |i, ctx| match i {
        0 => ctx.strategy().entry(EntryArgs::new("L", Direction::Long)),
        _ => Ok(()),
    });
    assert_eq!(fixed.fills[0].qty, 3.0);
}

/// Commission types and tick slippage.
#[test]
fn commission_and_slippage_types() {
    /// Enters 4 contracts on the first bar.
    fn enter(i: usize, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        match i {
            0 => ctx
                .strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(4.0)),
            _ => Ok(()),
        }
    }
    let per_order = run(
        json!({"commission_type": "cash_per_order", "commission_value": 2}),
        enter,
    );
    assert_eq!(per_order.fills[0].commission, 2.0);
    let per_contract = run(
        json!({"commission_type": "cash_per_contract", "commission_value": 0.5}),
        enter,
    );
    assert_eq!(per_contract.fills[0].commission, 2.0);
    let percent = run(
        json!({"commission_type": "percent", "commission_value": 0.1}),
        enter,
    );
    assert!((percent.fills[0].commission - 0.4).abs() < 1e-12);
    let slipped = run(json!({"slippage": 3}), enter);
    assert!((slipped.fills[0].price - 100.03).abs() < 1e-9);
}

/// A leveraged position that loses too much is margin-called.
#[test]
fn margin_calls_liquidate() {
    let crash = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 60.0, 60.0),
        (60.0, 60.0, 60.0, 60.0),
    ];
    let broker = run_with(
        json!({"margin_long": 50}),
        &crash,
        settings(json!({})),
        |i, ctx| match i {
            0 => ctx
                .strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(180.0)),
            _ => Ok(()),
        },
    )
    .expect("runs");
    assert!(!broker.margin_calls.is_empty());
    assert!(broker.fills.iter().any(|fill| fill.kind.is_none()));
}

/// A risk rule trims an entry to the largest position allowed.
#[test]
fn risk_rules_apply() {
    let broker = run(json!({}), |i, ctx| {
        if i == 0 {
            ctx.strategy()
                .risk(RiskRule::MaxPositionSize { contracts: 2.0 })?;
            ctx.strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(5.0))?;
        }
        Ok(())
    });
    assert_eq!(broker.position_size(), 2.0);
}

/// process_orders_on_close fills market orders at the same close; the
/// fill-limits assumption makes price trade past a limit first.
#[test]
fn close_fills_and_the_fill_limits_assumption() {
    let on_close = run(json!({"process_orders_on_close": true}), |i, ctx| match i {
        0 => ctx
            .strategy()
            .entry(EntryArgs::new("L", Direction::Long).qty(1.0)),
        _ => Ok(()),
    });
    assert_eq!((on_close.fills[0].bar, on_close.fills[0].price), (0, 100.0));
    let assumed = run(
        json!({"backtest_fill_limits_assumption": 100}),
        |i, ctx| match i {
            0 => ctx
                .strategy()
                .entry(EntryArgs::new("L", Direction::Long).qty(1.0).limit(98.5)),
            _ => Ok(()),
        },
    );
    assert_eq!((assumed.fills[0].bar, assumed.fills[0].price), (3, 98.5));
    assert_eq!(assumed.fills[0].kind, Some(OrderKind::Entry));
}

/// The run's settings replace declared properties; the four that used to be
/// Pine-only now run for SDK strategies, and unknown property names are
/// still refused.
#[test]
fn run_settings_override_and_property_handling() {
    let broker = run_with(
        json!({"initial_capital": 5000}),
        &standard(),
        settings(json!({"initial_capital": 500})),
        |_, _| Ok(()),
    )
    .expect("runs");
    assert_eq!(broker.props.initial_capital, 500.0);
    for props in [
        json!({"calc_on_order_fills": true}),
        json!({"calc_on_every_tick": true}),
        json!({"use_bar_magnifier": true}),
        json!({"currency": "EUR"}),
    ] {
        run_with(props, &standard(), settings(json!({})), |_, _| Ok(()))
            .expect("the formerly Pine-only property now runs");
    }
    run_with(
        json!({}),
        &standard(),
        settings(json!({"use_bar_magnifier": true})),
        |_, _| Ok(()),
    )
    .expect("a known run override is accepted");
    let error = run_with(
        json!({}),
        &standard(),
        settings(json!({"title": "x"})),
        |_, _| Ok(()),
    )
    .expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    PLAN.with(|cell| *cell.borrow_mut() = (Map::new(), Some(|_, _| Ok(()))));
    let mut legacy = job(&standard(), None);
    legacy.simulation.initial_equity = 20_000.0;
    let result = StrategyEntry::<Planned>::evaluate(legacy).expect("runs");
    assert!(result.backtest.is_some());
}
