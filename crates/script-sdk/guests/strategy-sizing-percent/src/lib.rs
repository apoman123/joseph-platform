// SPDX-License-Identifier: MIT
//! Example Strategy: Sizes orders with a percentage of the account equity.
//!
//! The itinerary enters without a quantity, so the default sizing
//! decides how much it trades. The Python twin
//! (`crates/script-runner/tests/parity/strategy_sizing_percent.py`)
//! and a Pine version send the same orders on every bar; the other
//! sizing siblings differ only in their declared ``default_qty_type``.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Sizes orders with a percentage of the account equity.
#[derive(Default)]
pub struct SizingPercentStrategy;

impl Script for SizingPercentStrategy {
    /// Declares the strategy's properties, including the default sizing.
    fn declaration() -> Declaration {
        Declaration::new("rust_sizing_percent_strategy")
            .title("Sizing percent of equity strategy (Rust)")
            .description("Sizes orders with a percentage of the account equity.")
            .property("initial_capital", 10_000)
            .property("default_qty_type", "strategy.percent_of_equity")
            .property("default_qty_value", 10.0)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for SizingPercentStrategy {
    /// Places the itinerary's orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy().entry(EntryArgs::new("D", Direction::Long))?;
        } else if index == 1 {
            ctx.strategy()
                .close_all(CloseAllArgs::new().comment("end"))?;
        }
        Ok(())
    }
}

export_script!(strategy: SizingPercentStrategy);
