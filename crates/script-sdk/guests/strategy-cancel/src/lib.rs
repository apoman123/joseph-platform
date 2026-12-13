// SPDX-License-Identifier: MIT
//! Example Strategy: the original-API `cancel()` call.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/strategy_cancel.py`; both place
//! the same original-API entries, cancel some and get the same
//! simulated fills and protective levels.

use joseph_script_sdk::{
    Declaration, Entry, Script, ScriptError, Side, Strategy, StrategyContext, export_script,
};

/// Places original-API entries, cancels the ones of the first two bars
/// and lets the third one fill.
#[derive(Default)]
pub struct CancelStrategy;

impl Script for CancelStrategy {
    /// Declares nothing.
    fn declaration() -> Declaration {
        Declaration::new("rust_cancel_strategy")
            .title("Original-API cancel strategy (Rust)")
            .description("Places original-API entries, cancels some, lets one fill.")
    }
}

impl Strategy for CancelStrategy {
    /// Cancels the entries of the first two bars, lets the third fill
    /// and closes the position on bar four.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or(0);
        let close = ctx.bar().close;
        if index == 0 {
            ctx.entry(Side::Long, 2.0)?;
            let cancelled = ctx.cancel();
            ctx.plot("Cancelled", if cancelled { 1.0 } else { 0.0 })?;
        } else if index == 1 {
            ctx.entry_with(Entry::short(1.0).stop(close * 1.05))?;
            let cancelled = ctx.cancel();
            ctx.plot("Cancelled", if cancelled { 1.0 } else { 0.0 })?;
        } else if index == 2 {
            ctx.entry_with(Entry::long(1.0).stop(close * 0.95))?;
            ctx.plot("Cancelled", 0.0)?;
        } else if index == 3 {
            let cancelled = ctx.cancel();
            ctx.plot("Cancelled", if cancelled { 1.0 } else { 0.0 })?;
        } else if index == 4 {
            ctx.close("done")?;
        }
        let position = ctx.position_size();
        ctx.plot("Position", position)
    }
}

export_script!(strategy: CancelStrategy);
