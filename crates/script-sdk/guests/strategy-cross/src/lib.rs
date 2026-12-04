// SPDX-License-Identifier: AGPL-3.0-only
//! Example Strategy: a simple moving average crossover with a stop.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/strategy_cross.py`; both queue the
//! same intents and get the same simulated fills.

use joseph_script_sdk::{
    Declaration, Entry, Input, Plot, PriceSource, Script, ScriptError, Strategy, StrategyContext,
    export_script,
};

/// Goes long when the fast average crosses above the slow one and closes
/// on the cross back or when a bar trades through the stop.
#[derive(Default)]
pub struct SmaCrossStrategy {
    /// Fast and slow averages of the previous bar that had both.
    previous: Option<(f64, f64)>,
}

impl Script for SmaCrossStrategy {
    /// Declares the lengths, quantity and stop distance.
    fn declaration() -> Declaration {
        Declaration::new("rust_sma_cross_strategy")
            .title("SMA cross strategy (Rust)")
            .description(
                "Long while the fast simple average is above the slow one, with a percentage stop.",
            )
            .input(
                "fast",
                Input::new(5)
                    .title("Fast length")
                    .minimum(1.0)
                    .maximum(500.0),
            )
            .input(
                "slow",
                Input::new(20)
                    .title("Slow length")
                    .minimum(2.0)
                    .maximum(2000.0),
            )
            .input(
                "quantity",
                Input::new(1.0).title("Quantity").minimum(0.0001),
            )
            .input(
                "stop_pct",
                Input::new(2.0).title("Stop %").minimum(0.1).maximum(50.0),
            )
    }
}

impl Strategy for SmaCrossStrategy {
    /// Plots both averages of `ctx` and queues an entry, stop exit or
    /// crossover exit.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
        let fast_length = ctx.inputs().length("fast")?;
        let slow_length = ctx.inputs().length("slow")?;
        let quantity = ctx.inputs().f64("quantity")?;
        let stop_pct = ctx.inputs().f64("stop_pct")?;
        let fast = ctx.sma(PriceSource::Close, fast_length)?;
        let slow = ctx.sma(PriceSource::Close, slow_length)?;
        ctx.plot_with("Fast", fast, &Plot::color("#26a69a"))?;
        ctx.plot_with("Slow", slow, &Plot::color("#ef5350"))?;
        let (Some(fast), Some(slow)) = (fast, slow) else {
            return Ok(());
        };
        let bar = ctx.bar().clone();
        let stopped = ctx.position_stop().is_some_and(|stop| bar.low <= stop);
        if ctx.position_size() > 0.0 && stopped {
            ctx.close("stop")?;
        } else if let Some((previous_fast, previous_slow)) = self.previous {
            if previous_fast <= previous_slow && fast > slow && ctx.position_size() <= 0.0 {
                let entry = Entry::long(quantity)
                    .stop(bar.close * (1.0 - stop_pct / 100.0))
                    .comment("fast above slow");
                ctx.entry_with(entry)?;
            } else if previous_fast >= previous_slow && fast < slow && ctx.position_size() > 0.0 {
                ctx.close("fast below slow")?;
            }
        }
        self.previous = Some((fast, slow));
        Ok(())
    }
}

export_script!(strategy: SmaCrossStrategy);
