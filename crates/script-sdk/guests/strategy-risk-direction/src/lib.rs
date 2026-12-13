// SPDX-License-Identifier: MIT
//! Example Strategy: a direction filter and a position-size cap.
//!
//! It enters long, then sends entries against the allowed direction and
//! past the position cap, showing what the two soft risk rules do: an
//! entry the other way only closes the position or is ignored while
//! flat, and an entry past the cap fills only up to it. The Python twin
//! (`crates/script-runner/tests/parity/strategy_risk_direction.py`) and a
//! Pine version send the same orders on every bar.

use joseph_script_sdk::{
    Declaration, Direction, EntryArgs, RiskRule, Script, ScriptError, Strategy, StrategyContext,
    export_script,
};

/// Trades under a direction filter and a position-size cap.
#[derive(Default)]
pub struct RiskDirectionStrategy;

impl Script for RiskDirectionStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_risk_direction_strategy")
            .title("Risk direction strategy (Rust)")
            .description("A direction filter and a position-size cap.")
            .property("initial_capital", 10_000)
            .property("pyramiding", 3)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for RiskDirectionStrategy {
    /// Sets the two soft rules, then places the itinerary's entries.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy().risk(RiskRule::AllowEntryIn {
                direction: Some(Direction::Long),
            })?;
            ctx.strategy()
                .risk(RiskRule::MaxPositionSize { contracts: 2.0 })?;
            ctx.strategy()
                .entry(EntryArgs::new("L1", Direction::Long).qty(1.0))?;
        } else if index == 1 {
            ctx.strategy()
                .entry(EntryArgs::new("S1", Direction::Short).qty(1.0))?;
        } else if index == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("L2", Direction::Long).qty(5.0))?;
        } else if index == 3 {
            ctx.strategy()
                .entry(EntryArgs::new("L3", Direction::Long).qty(1.0))?;
        } else if index == 4 {
            ctx.strategy()
                .entry(EntryArgs::new("S2", Direction::Short).qty(1.0))?;
        } else if index == 5 {
            ctx.strategy()
                .entry(EntryArgs::new("S3", Direction::Short).qty(1.0))?;
        }
        Ok(())
    }
}

export_script!(strategy: RiskDirectionStrategy);
