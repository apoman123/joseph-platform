// SPDX-License-Identifier: MIT
//! Example Strategy: trades until the halting risk rules stop it.
//!
//! On daily bars every bar is a session, so the itinerary shows what the
//! halting rules do: a losing bar trips `max_intraday_loss`, which
//! closes the position and stops trading for that session only; two
//! losing sessions in a row then trip `max_cons_loss_days`, which stops
//! trading for good. The Python twin
//! (`crates/script-runner/tests/parity/strategy_risk_halts.py`) and a
//! Pine version send the same orders on every bar.

use joseph_script_sdk::{
    Declaration, Direction, EntryArgs, LossLimit, RiskRule, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Trades until the halting risk rules stop it.
#[derive(Default)]
pub struct RiskHaltsStrategy;

impl Script for RiskHaltsStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_risk_halts_strategy")
            .title("Risk halts strategy (Rust)")
            .description("Trades until the halting risk rules stop it.")
            .property("initial_capital", 10_000)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for RiskHaltsStrategy {
    /// Sets the halting rules, then places the itinerary's entries.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        if index == 0 {
            ctx.strategy().risk(RiskRule::MaxIntradayLoss {
                limit: LossLimit {
                    value: 50.0,
                    percent: false,
                },
            })?;
            ctx.strategy()
                .risk(RiskRule::MaxConsLossDays { count: 2 })?;
            ctx.strategy()
                .entry(EntryArgs::new("L1", Direction::Long).qty(10.0))?;
        } else if index == 2 {
            ctx.strategy()
                .entry(EntryArgs::new("L2", Direction::Long).qty(10.0))?;
        } else if index == 4 {
            ctx.strategy()
                .entry(EntryArgs::new("L3", Direction::Long).qty(10.0))?;
        }
        Ok(())
    }
}

export_script!(strategy: RiskHaltsStrategy);
