// SPDX-License-Identifier: MIT
//! Example Strategy: closes the entry an exit names (the ANY rule).
//!
//! The itinerary is the FIFO sibling's: two entries at different prices
//! and a close of the newer one by name. Under the ANY rule the close
//! takes the entry it names. The Python twin
//! (`crates/script-runner/tests/parity/strategy_close_any.py`) and a
//! Pine version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, CloseArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Closes the entry an exit names (the ANY close rule).
#[derive(Default)]
pub struct CloseAnyStrategy;

impl Script for CloseAnyStrategy {
    /// Declares the strategy's properties, including the ANY rule.
    fn declaration() -> Declaration {
        Declaration::new("rust_close_any_strategy")
            .title("Close ANY strategy (Rust)")
            .description("Closes the entry an exit names.")
            .property("initial_capital", 10_000)
            .property("pyramiding", 2)
            .property("close_entries_rule", "any")
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for CloseAnyStrategy {
    /// Places the itinerary's orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("A", Direction::Long).qty(1.0))?;
        } else if index == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("B", Direction::Long).qty(1.0))?;
        } else if index == 3 {
            ctx.strategy()
                .close(CloseArgs::new("B").comment("close-b"))?;
        } else if index == 4 {
            ctx.strategy()
                .close_all(CloseAllArgs::new().comment("end"))?;
        }
        Ok(())
    }
}

export_script!(strategy: CloseAnyStrategy);
