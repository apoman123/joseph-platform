// SPDX-License-Identifier: MIT
//! Example Strategy: a simple moving average cross on the broker emulator's
//! order API.
//!
//! It enters long with a limit order when the fast average crosses above
//! the slow one, and short with a stop order when it crosses below; exit
//! brackets with a target, a stop and (for longs) a trailing stop protect
//! both, and every fifth bar closes everything. Sizes come from the
//! declared properties (20% of equity, pyramiding 2, percent commission
//! and two ticks of slippage). The Python twin
//! (`crates/script-runner/tests/parity/strategy_orders.py`) and a Pine
//! version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, ExitArgs, Input, Plot, PriceSource, Script,
    ScriptError, Strategy, StrategyContext, export_script,
};

/// Trades the crosses of two simple moving averages with brackets.
#[derive(Default)]
pub struct OrdersStrategy {
    /// Fast and slow averages of the previous bar that had both.
    previous: Option<(f64, f64)>,
}

impl Script for OrdersStrategy {
    /// Declares the lengths and the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_orders_strategy")
            .title("Orders strategy (Rust)")
            .description(
                "Moving average cross with limit and stop entries, exit brackets and a trailing stop.",
            )
            .input("fast", Input::new(5).title("Fast length").minimum(1.0))
            .input("slow", Input::new(20).title("Slow length").minimum(2.0))
            .property("initial_capital", 10_000)
            .property("default_qty_type", "percent_of_equity")
            .property("default_qty_value", 20)
            .property("pyramiding", 2)
            .property("commission_type", "percent")
            .property("commission_value", 0.05)
            .property("slippage", 2)
    }
}

impl Strategy for OrdersStrategy {
    /// Plots both averages of `ctx`, enters on crosses and keeps the exit
    /// brackets in place.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let fast_length = ctx.inputs().length("fast")?;
        let slow_length = ctx.inputs().length("slow")?;
        let fast = ctx.sma(PriceSource::Close, fast_length)?;
        let slow = ctx.sma(PriceSource::Close, slow_length)?;
        ctx.plot_with("Fast", fast, &Plot::color("#26a69a"))?;
        ctx.plot_with("Slow", slow, &Plot::color("#ef5350"))?;
        let (mut crossed_up, mut crossed_down) = (false, false);
        if let (Some(fast), Some(slow)) = (fast, slow) {
            if let Some((previous_fast, previous_slow)) = self.previous {
                crossed_up = previous_fast <= previous_slow && fast > slow;
                crossed_down = previous_fast >= previous_slow && fast < slow;
            }
            self.previous = Some((fast, slow));
        }
        let bar = ctx.bar().clone();
        if crossed_up {
            ctx.strategy().entry(
                EntryArgs::new("Long", Direction::Long)
                    .limit(bar.close - 0.5)
                    .comment("fast above slow"),
            )?;
        }
        if crossed_down {
            ctx.strategy().entry(
                EntryArgs::new("Short", Direction::Short)
                    .stop(bar.low - 0.25)
                    .comment("fast below slow"),
            )?;
        }
        ctx.strategy().exit(
            ExitArgs::new("XL", "Long")
                .profit(600.0)
                .loss(800.0)
                .trail_points(400.0, 200.0),
        )?;
        ctx.strategy()
            .exit(ExitArgs::new("XS", "Short").profit(900.0).loss(150.0))?;
        let index = ctx.bar_index().unwrap_or_default();
        if index > 0 && index.is_multiple_of(5) {
            ctx.strategy().close_all(CloseAllArgs {
                comment: "periodic".into(),
                immediately: false,
                ..Default::default()
            })?;
        }
        Ok(())
    }
}

export_script!(strategy: OrdersStrategy);
