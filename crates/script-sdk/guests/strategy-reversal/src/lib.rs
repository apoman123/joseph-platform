// SPDX-License-Identifier: MIT
//! Example Strategy: reverses a position with an opposite entry.
//!
//! `strategy.entry` the other way closes everything first and opens the
//! new side, which the itinerary shows before `close_all` ends the run
//! flat. The Python twin (`crates/script-runner/tests/parity/strategy_reversal.py`)
//! and a Pine version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Reverses a position with an opposite `strategy.entry`.
#[derive(Default)]
pub struct ReversalStrategy;

impl Script for ReversalStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_reversal_strategy")
            .title("Reversal strategy (Rust)")
            .description("Reverses a position with an opposite entry.")
            .property("initial_capital", 10_000)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for ReversalStrategy {
    /// Places the itinerary's orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("R1", Direction::Long).qty(1.0))?;
        } else if index == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("R2", Direction::Short).qty(1.0))?;
        } else if index == 4 {
            ctx.strategy()
                .close_all(CloseAllArgs::new().comment("end"))?;
        }
        Ok(())
    }
}

export_script!(strategy: ReversalStrategy);
