// SPDX-License-Identifier: MIT
//! Example Strategy: order-level alert arguments.
//!
//! It places the same orders with the same alert arguments as the Python
//! twin (`crates/script-runner/tests/parity/strategy_order_alerts.py`)
//! and the Pine twin (`strategy_order_alerts.pine`), so all three get the
//! same fills and the same order-fill alerts. The template leaves out
//! `{{ticker}}`: the legs run on instruments whose tickers differ.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, ExitArgs, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// The alert-message template every twin declares.
const TEMPLATE: &str = "{{strategy.order.action}} {{strategy.order.contracts}} {{strategy.order.id}} msg={{strategy.order.alert_message}} pos={{strategy.position_size}} {{strategy.prev_market_position}}>{{strategy.market_position}} size={{strategy.market_position_size}} was={{strategy.prev_market_position_size}} @ {{strategy.order.price}} c={{strategy.order.comment}}";

/// Places orders whose fills raise templated alerts.
#[derive(Default)]
pub struct OrderAlertsStrategy;

impl Script for OrderAlertsStrategy {
    /// Declares the alert-message template and room for both entries.
    fn declaration() -> Declaration {
        Declaration::new("rust_order_alerts_strategy")
            .title("Order alerts strategy (Rust)")
            .description(
                "The same orders with the same alert arguments as the Python and Pine twins.",
            )
            .property("pyramiding", 2)
            .alert_message(TEMPLATE)
    }
}

impl Strategy for OrderAlertsStrategy {
    /// Places the alert-bearing orders on the first bars.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        match ctx.bar_index() {
            Some(0) => ctx.strategy().entry(
                EntryArgs::new("L", Direction::Long)
                    .qty(2.0)
                    .alert_message("go long"),
            )?,
            Some(1) => ctx.strategy().entry(
                EntryArgs::new("S", Direction::Short)
                    .qty(1.0)
                    .alert_message("go short")
                    .comment("rev"),
            )?,
            Some(2) => {
                ctx.strategy()
                    .close_all(CloseAllArgs::new().alert_message("flat"))?;
            }
            Some(3) => ctx.strategy().entry(
                EntryArgs::new("Q", Direction::Long)
                    .qty(1.0)
                    .disable_alert(true)
                    .alert_message("quiet"),
            )?,
            Some(4) => ctx
                .strategy()
                .entry(EntryArgs::new("W", Direction::Long).qty(1.0).when(false))?,
            Some(5) => ctx.strategy().entry(
                EntryArgs::new("E", Direction::Long)
                    .qty(1.0)
                    .alert_message("in"),
            )?,
            Some(8) => ctx.strategy().exit(
                ExitArgs::new("X", "E")
                    .profit(100.0)
                    .loss(100.0)
                    .alert_message("out")
                    .alert_profit("won")
                    .alert_loss("lost")
                    .alert_trailing("trailed"),
            )?,
            _ => {}
        }
        Ok(())
    }
}

export_script!(strategy: OrderAlertsStrategy);
