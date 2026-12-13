// SPDX-License-Identifier: MIT
//! Example Strategy: adds a follow-up entry after its first fill.
//!
//! With `calc_on_order_fills` the script recalculates on every fill
//! group, so once F1 has filled the follow-up still places on the same
//! bar. The Python twin
//! (`crates/script-runner/tests/parity/strategy_calc_on_fills.py`) and
//! a Pine version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Adds a follow-up entry after its first fill on the same bar.
#[derive(Default)]
pub struct CalcOnFillsStrategy;

impl Script for CalcOnFillsStrategy {
    /// Declares the strategy's properties, including the fill recalc.
    fn declaration() -> Declaration {
        Declaration::new("rust_calc_on_fills_strategy")
            .title("Calc on order fills strategy (Rust)")
            .description("Adds a follow-up entry after its first fill on the same bar.")
            .property("initial_capital", 10_000)
            .property("pyramiding", 2)
            .property("calc_on_order_fills", true)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for CalcOnFillsStrategy {
    /// Places the itinerary's orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("F1", Direction::Long).qty(1.0))?;
        } else if index == 1 && ctx.position_size() > 0.0 {
            ctx.strategy()
                .entry(EntryArgs::new("F2", Direction::Long).qty(1.0))?;
        } else if index == 3 {
            ctx.strategy()
                .close_all(CloseAllArgs::new().comment("end"))?;
        }
        Ok(())
    }
}

export_script!(strategy: CalcOnFillsStrategy);
