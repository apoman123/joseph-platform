// SPDX-License-Identifier: MIT
//! Example Strategy: trades until the drawdown rule stops it for good.
//!
//! On daily bars every bar is a session, so the itinerary shows what
//! `max_drawdown` does: the crash bar takes equity far below the running
//! peak, which closes the position and stops trading for good. The
//! Python twin (`crates/script-runner/tests/parity/strategy_risk_drawdown.py`)
//! and a Pine version send the same orders on every bar.

use joseph_script_sdk::{
    Declaration, Direction, EntryArgs, LossLimit, RiskRule, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Trades until the drawdown rule stops it for good.
#[derive(Default)]
pub struct RiskDrawdownStrategy;

impl Script for RiskDrawdownStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_risk_drawdown_strategy")
            .title("Risk drawdown strategy (Rust)")
            .description("Trades until the drawdown rule stops it for good.")
            .property("initial_capital", 10_000)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for RiskDrawdownStrategy {
    /// Sets the drawdown rule, then places the itinerary's entries.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy().risk(RiskRule::MaxDrawdown {
                limit: LossLimit {
                    value: 40.0,
                    percent: false,
                },
            })?;
            ctx.strategy()
                .entry(EntryArgs::new("L1", Direction::Long).qty(10.0))?;
        } else if index == 3 {
            ctx.strategy()
                .entry(EntryArgs::new("L2", Direction::Long).qty(10.0))?;
        }
        Ok(())
    }
}

export_script!(strategy: RiskDrawdownStrategy);
