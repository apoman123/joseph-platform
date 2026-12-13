// SPDX-License-Identifier: MIT
//! Example Strategy: order types, partial exits and OCA groups.
//!
//! It enters at market and brackets half of it with a profit target,
//! places a stop-limit entry, and sends two pairs of limit entries — one
//! pair in a cancel group, one in a reduce group — whose limits sit
//! inside the parity series' falling ranges. The Python twin
//! (`crates/script-runner/tests/parity/strategy_order_types.py`) and a
//! Pine version send the same orders on every bar.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, ExitArgs, OcaType, Script, ScriptError,
    Strategy, StrategyContext, export_script,
};

/// Trades the itinerary's order types on the parity series' bars.
#[derive(Default)]
pub struct OrderTypesStrategy;

impl Script for OrderTypesStrategy {
    /// Declares the strategy's properties.
    fn declaration() -> Declaration {
        Declaration::new("rust_order_types_strategy")
            .title("Order types strategy (Rust)")
            .description("Stop-limit entries, a partial exit and two OCA groups.")
            .property("initial_capital", 10_000)
            .property("pyramiding", 5)
            .property("commission_type", "percent")
            .property("commission_value", 0.0)
            .property("slippage", 0)
    }
}

impl Strategy for OrderTypesStrategy {
    /// Places the itinerary's orders; see the Python twin's docstring for
    /// the bars each order targets.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let index = ctx.bar_index().unwrap_or_default();
        let close = ctx.bar().close;
        if index == 0 {
            ctx.strategy().entry(
                EntryArgs::new("M", Direction::Long)
                    .qty(1.0)
                    .comment("market-entry"),
            )?;
            ctx.strategy().exit(
                ExitArgs::new("P", "M")
                    .qty_percent(50.0)
                    .profit(200.0)
                    .comment("partial"),
            )?;
        } else if index == 3 {
            ctx.strategy().entry(
                EntryArgs::new("SL", Direction::Long)
                    .qty(1.0)
                    .stop(close + 0.3)
                    .limit(close + 0.8)
                    .comment("stop-limit"),
            )?;
        } else if index == 21 {
            ctx.strategy().entry(
                EntryArgs::new("OC1", Direction::Long)
                    .qty(1.0)
                    .limit(close - 2.0)
                    .oca("oc-a", OcaType::Cancel)
                    .comment("oca-one"),
            )?;
            ctx.strategy().entry(
                EntryArgs::new("OC2", Direction::Long)
                    .qty(1.0)
                    .limit(close - 2.5)
                    .oca("oc-a", OcaType::Cancel)
                    .comment("oca-two"),
            )?;
        } else if index == 22 {
            ctx.strategy().entry(
                EntryArgs::new("OR1", Direction::Long)
                    .qty(0.3)
                    .limit(close - 0.2)
                    .oca("oc-b", OcaType::Reduce)
                    .comment("oca-red-1"),
            )?;
            ctx.strategy().entry(
                EntryArgs::new("OR2", Direction::Long)
                    .qty(0.5)
                    .limit(close - 0.8)
                    .oca("oc-b", OcaType::Reduce)
                    .comment("oca-red-2"),
            )?;
        } else if index == 24 {
            ctx.strategy().close_all(CloseAllArgs {
                comment: "end".into(),
                ..Default::default()
            })?;
        }
        Ok(())
    }
}

export_script!(strategy: OrderTypesStrategy);
