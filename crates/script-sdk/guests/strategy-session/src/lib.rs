// SPDX-License-Identifier: MIT
//! Example Strategy: intraday sessions on the exchange's local day.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/strategy_session.py`; both trade
//! around a session boundary under the same fill-count risk rule and get
//! the same simulated fills, however the exchange's day is offset from
//! UTC.

use joseph_script_sdk::{
    Declaration, RiskRule, Script, ScriptError, Side, Strategy, StrategyContext, export_script,
};

/// Trades two entries around a session boundary under a two-fill cap.
#[derive(Default)]
pub struct SessionStrategy;

impl Script for SessionStrategy {
    /// Declares nothing.
    fn declaration() -> Declaration {
        Declaration::new("rust_session_strategy")
            .title("Intraday session risk strategy (Rust)")
            .description("Trades around a session boundary under a fill cap.")
    }
}

impl Strategy for SessionStrategy {
    /// Sets the fill cap, enters, closes, enters again and closes; the
    /// cap resets on the exchange's local day, not the UTC day.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or(0);
        if index == 0 {
            ctx.strategy()
                .risk(RiskRule::MaxIntradayFilledOrders { count: 2 })?;
            ctx.entry(Side::Long, 1.0)?;
        } else if index == 1 {
            ctx.close("done")?;
        } else if index == 2 {
            ctx.entry(Side::Long, 1.0)?;
        } else if index == 3 {
            ctx.close("done")?;
        }
        Ok(())
    }
}

export_script!(strategy: SessionStrategy);
