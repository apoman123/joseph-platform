// SPDX-License-Identifier: MIT
//! Example Strategy: a moving-average cross that reads every strategy
//! aggregate, the Rust twin of the Python ``strategy_readers`` case and
//! its Pine twin ``strategy_readers.pine``.
//!
//! It enters long when the fast average crosses above the slow one and
//! short when it crosses below, closing an opposite position first with
//! a comment that proves ``account_currency`` and
//! ``position_entry_name``; every bar plots the broker's aggregate
//! readers, so all three languages must publish the same values.

use joseph_script_sdk::{
    CloseAllArgs, Declaration, Direction, EntryArgs, PriceSource, Script, ScriptError, Strategy,
    StrategyContext, export_script,
};

/// Trades the crosses of two simple moving averages and plots the
/// strategy aggregates.
#[derive(Default)]
pub struct ReadersStrategy {
    /// Fast and slow averages of the previous bar that had both.
    previous: Option<(f64, f64)>,
}

impl Script for ReadersStrategy {
    /// Declares the script's identity; the run gives every property.
    fn declaration() -> Declaration {
        Declaration::new("rust_readers_strategy")
            .title("Readers strategy (Rust)")
            .description("Moving average cross reading every strategy aggregate.")
    }
}

impl Strategy for ReadersStrategy {
    /// Trades the crosses of `ctx` and plots every aggregate reader.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let fast = ctx.sma(PriceSource::Close, 5)?;
        let slow = ctx.sma(PriceSource::Close, 20)?;
        let (mut crossed_up, mut crossed_down) = (false, false);
        if let (Some(fast), Some(slow)) = (fast, slow) {
            if let Some((previous_fast, previous_slow)) = self.previous {
                crossed_up = previous_fast <= previous_slow && fast > slow;
                crossed_down = previous_fast >= previous_slow && fast < slow;
            }
            self.previous = Some((fast, slow));
        }
        let size = ctx.position_size();
        let (currency, entry_name) = {
            let orders = ctx.strategy();
            (orders.account_currency(), orders.position_entry_name())
        };
        if crossed_up && size < 0.0 {
            ctx.strategy().close_all(CloseAllArgs {
                comment: format!("{currency}|{entry_name}").into(),
                immediately: false,
                ..Default::default()
            })?;
        } else if crossed_up && size == 0.0 {
            ctx.strategy().entry(
                EntryArgs::new("Long", Direction::Long)
                    .qty(1.0)
                    .comment("cross up"),
            )?;
        }
        if crossed_down && size > 0.0 {
            ctx.strategy().close_all(CloseAllArgs {
                comment: format!("{currency}|{entry_name}").into(),
                immediately: false,
                ..Default::default()
            })?;
        } else if crossed_down && size == 0.0 {
            ctx.strategy().entry(
                EntryArgs::new("Short", Direction::Short)
                    .qty(1.0)
                    .comment("cross down"),
            )?;
        }
        plot_readers(ctx)?;
        Ok(())
    }
}

/// Plots every strategy aggregate of `ctx` on the current bar.
fn plot_readers(ctx: &mut StrategyContext) -> Result<(), ScriptError> {
    let close = ctx.bar().close;
    let (
        avg_trade,
        avg_trade_percent,
        avg_winning_trade,
        avg_winning_trade_percent,
        avg_losing_trade,
        avg_losing_trade_percent,
        gross_profit,
        gross_profit_percent,
        gross_loss,
        gross_loss_percent,
        win_trades,
        loss_trades,
        even_trades,
        max_runup,
        max_runup_percent,
        max_drawdown,
        max_drawdown_percent,
        margin_liquidation_price,
        max_contracts_held_all,
        max_contracts_held_long,
        max_contracts_held_short,
        default_entry_qty,
        convert_to_account,
        convert_to_symbol,
    ) = {
        let orders = ctx.strategy();
        (
            orders.avg_trade(),
            orders.avg_trade_percent(),
            orders.avg_winning_trade(),
            orders.avg_winning_trade_percent(),
            orders.avg_losing_trade(),
            orders.avg_losing_trade_percent(),
            orders.gross_profit(),
            orders.gross_profit_percent(),
            orders.gross_loss(),
            orders.gross_loss_percent(),
            orders.win_trades(),
            orders.loss_trades(),
            orders.even_trades(),
            orders.max_runup(),
            orders.max_runup_percent(),
            orders.max_drawdown(),
            orders.max_drawdown_percent(),
            orders.margin_liquidation_price(),
            orders.max_contracts_held_all(),
            orders.max_contracts_held_long(),
            orders.max_contracts_held_short(),
            orders.default_entry_qty(close),
            orders.convert_to_account(100.0),
            orders.convert_to_symbol(100.0),
        )
    };
    ctx.plot("AvgTrade", avg_trade)?;
    ctx.plot("AvgTradePercent", avg_trade_percent)?;
    ctx.plot("AvgWinningTrade", avg_winning_trade)?;
    ctx.plot("AvgWinningTradePercent", avg_winning_trade_percent)?;
    ctx.plot("AvgLosingTrade", avg_losing_trade)?;
    ctx.plot("AvgLosingTradePercent", avg_losing_trade_percent)?;
    ctx.plot("GrossProfit", gross_profit)?;
    ctx.plot("GrossProfitPercent", gross_profit_percent)?;
    ctx.plot("GrossLoss", gross_loss)?;
    ctx.plot("GrossLossPercent", gross_loss_percent)?;
    ctx.plot("WinTrades", win_trades as f64)?;
    ctx.plot("LossTrades", loss_trades as f64)?;
    ctx.plot("EvenTrades", even_trades as f64)?;
    ctx.plot("MaxRunup", max_runup)?;
    ctx.plot("MaxRunupPercent", max_runup_percent)?;
    ctx.plot("MaxDrawdown", max_drawdown)?;
    ctx.plot("MaxDrawdownPercent", max_drawdown_percent)?;
    ctx.plot("MarginLiquidationPrice", margin_liquidation_price)?;
    ctx.plot("MaxContractsHeldAll", max_contracts_held_all)?;
    ctx.plot("MaxContractsHeldLong", max_contracts_held_long)?;
    ctx.plot("MaxContractsHeldShort", max_contracts_held_short)?;
    ctx.plot("DefaultEntryQty", default_entry_qty)?;
    ctx.plot("ConvertToAccount", convert_to_account)?;
    ctx.plot("ConvertToSymbol", convert_to_symbol)?;
    Ok(())
}

export_script!(strategy: ReadersStrategy);
