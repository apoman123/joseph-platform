// SPDX-License-Identifier: MIT
//! Example Rust Strategy: a higher-timeframe trend filter read with
//! `ctx.request`.
//!
//! It declares a 4h request, reads the last closed 4h bar's open and
//! close without future-bar leakage, and stays long while that bar is
//! bullish (close above open), flat while it is bearish. The Python twin
//! (`crates/script-runner/tests/parity/strategy_htf.py`) and a Pine
//! version read the same closed bars, so all three get the same fills.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, Request, RequestField, Script, ScriptError,
    Strategy, StrategyContext, export_script,
};

/// Trades the direction of the last closed higher-timeframe bar.
#[derive(Default)]
pub struct HtfFilterStrategy;

impl Script for HtfFilterStrategy {
    /// Declares the strategy and its single 4h series request.
    fn declaration() -> Declaration {
        Declaration::new("rust_htf_filter_strategy")
            .title("HTF filter strategy (Rust)")
            .description("Long while the last closed 4h bar is bullish, flat while it is bearish.")
            .overlay(false)
            .request("htf", Request::new("4h"))
    }
}

impl Strategy for HtfFilterStrategy {
    /// Enters one unit long on a bullish 4h bar and closes everything on
    /// a bearish one.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let closes = ctx.request("htf", RequestField::Close)?;
        let opens = ctx.request("htf", RequestField::Open)?;
        if closes.is_empty() || opens.is_empty() {
            return Ok(());
        }
        let bullish = closes[closes.len() - 1] > opens[opens.len() - 1];
        if bullish {
            if ctx.position_size() <= 0.0 {
                ctx.strategy().entry(
                    EntryArgs::new("Long", Direction::Long)
                        .qty(1.0)
                        .comment("htf up"),
                )?;
            }
        } else if ctx.position_size() > 0.0 {
            ctx.strategy().close_all(CloseAllArgs {
                comment: "htf down".into(),
                immediately: false,
                ..Default::default()
            })?;
        }
        Ok(())
    }
}

export_script!(strategy: HtfFilterStrategy);
