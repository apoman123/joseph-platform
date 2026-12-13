// SPDX-License-Identifier: MIT
//! Example Strategy: closes the oldest entry first (the default rule).
//!
//! The itinerary opens two entries at different prices and closes the
//! newer one by name: under the FIFO rule the close takes the oldest
//! entry whichever entry the exit names. The Python twin
//! (`crates/script-runner/tests/parity/strategy_close_fifo.py`) and a
//! Pine version send the same orders on every bar; the
//! `strategy-close-any` guest differs only in its declared rule.

use joseph_script_sdk::{
    CloseAllArgs, CloseArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Closes the oldest entry first (the default close rule).
#[derive(Default)]
pub struct CloseFifoStrategy;

impl Script for CloseFifoStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_close_fifo_strategy")
            .title("Close FIFO strategy (Rust)")
            .description("Closes the oldest entry first.")
            .property("initial_capital", 10_000)
            .property("pyramiding", 2)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for CloseFifoStrategy {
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

export_script!(strategy: CloseFifoStrategy);
