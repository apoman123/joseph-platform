// SPDX-License-Identifier: MIT
//! Example Strategy: Pays account currency per contract on every fill.
//!
//! The itinerary trades two entries of different sizes, each closed by
//! its own exit, so the commission form shows up in every trade. The
//! Python twin (`crates/script-runner/tests/parity/strategy_commission_per_contract.py`)
//! and a Pine version send the same orders on every bar.

use joseph_script_sdk::{
    CloseArgs, Declaration, Direction, EntryArgs, Script, ScriptError, Strategy, StrategyContext,
    export_script,
};

/// Pays account currency per contract on every fill.
#[derive(Default)]
pub struct CommissionPerContractStrategy;

impl Script for CommissionPerContractStrategy {
    /// Declares the strategy's properties, including the commission form.
    fn declaration() -> Declaration {
        Declaration::new("rust_commission_per_contract_strategy")
            .title("Commission per contract strategy (Rust)")
            .description("Pays account currency per contract on every fill.")
            .property("initial_capital", 10_000)
            .property("commission_type", "strategy.commission.cash_per_contract")
            .property("commission_value", 0.5)
            .property("slippage", 0)
    }
}

impl Strategy for CommissionPerContractStrategy {
    /// Places the itinerary's orders.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy()
                .entry(EntryArgs::new("C1", Direction::Long).qty(2.0))?;
        } else if index == 1 {
            ctx.strategy()
                .close(CloseArgs::new("C1").comment("close-c1"))?;
        } else if index == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("C2", Direction::Long).qty(1.0))?;
        } else if index == 3 {
            ctx.strategy()
                .close(CloseArgs::new("C2").comment("close-c2"))?;
        }
        Ok(())
    }
}

export_script!(strategy: CommissionPerContractStrategy);
