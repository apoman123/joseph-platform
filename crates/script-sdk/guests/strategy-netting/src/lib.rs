// SPDX-License-Identifier: MIT
//! Example Strategy: nets a position with `strategy.order`.
//!
//! `strategy.order` adds to or reduces the position as it stands instead
//! of reversing it, which the itinerary shows step by step before
//! `close_all` ends the run flat. The Python twin
//! (`crates/script-runner/tests/parity/strategy_netting.py`) and a Pine
//! version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Nets a position with `strategy.order` instead of reversing it.
#[derive(Default)]
pub struct NettingStrategy;

impl Script for NettingStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_netting_strategy")
            .title("Netting strategy (Rust)")
            .description("Nets a position with strategy.order.")
            .property("initial_capital", 10_000)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for NettingStrategy {
    /// Places the itinerary's netting orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy()
                .order(EntryArgs::new("N1", Direction::Long).qty(1.0))?;
        } else if index == 2 {
            ctx.strategy()
                .order(EntryArgs::new("N2", Direction::Short).qty(0.4))?;
        } else if index == 4 {
            ctx.strategy()
                .order(EntryArgs::new("N3", Direction::Short).qty(1.0))?;
        } else if index == 6 {
            ctx.strategy()
                .close_all(CloseAllArgs::new().comment("end"))?;
        }
        Ok(())
    }
}

export_script!(strategy: NettingStrategy);
