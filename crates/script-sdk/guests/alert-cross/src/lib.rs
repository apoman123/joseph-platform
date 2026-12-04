// SPDX-License-Identifier: AGPL-3.0-only
//! Example Alert: the close crossing its simple moving average.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/alert_cross.py`; both publish the same
//! events on the same bars.

use joseph_script_sdk::{
    Alert, Context, Declaration, Input, PriceSource, Script, ScriptError, Severity, export_script,
};

/// Alerts when the close crosses above or below its simple moving average.
#[derive(Default)]
pub struct SmaCross {
    /// Close and average of the previous bar that had an average.
    previous: Option<(f64, f64)>,
}

impl Script for SmaCross {
    /// Declares the average length.
    fn declaration() -> Declaration {
        Declaration::new("rust_sma_cross_alert")
            .title("SMA cross alert (Rust)")
            .description("Alerts when the close crosses its simple moving average.")
            .input(
                "length",
                Input::new(10).title("Length").minimum(1.0).maximum(2000.0),
            )
    }
}

impl Alert for SmaCross {
    /// Compares the close of `ctx` with its average and alerts on a cross.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let length = ctx.inputs().length("length")?;
        let Some(average) = ctx.sma(PriceSource::Close, length)? else {
            return Ok(());
        };
        let close = ctx.bar().close;
        if let Some((previous_close, previous_average)) = self.previous {
            ctx.alert_condition(
                previous_close <= previous_average && close > average,
                "cross_up",
                &format!("close crossed above SMA({length})"),
                Severity::Info,
            )?;
            ctx.alert_condition(
                previous_close >= previous_average && close < average,
                "cross_down",
                &format!("close crossed below SMA({length})"),
                Severity::Warning,
            )?;
        }
        self.previous = Some((close, average));
        ctx.plot("SMA", average)
    }
}

export_script!(alert: SmaCross);
