// SPDX-License-Identifier: AGPL-3.0-only
//! Example Filter: the close above its simple moving average.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/filter_trend.py`; both decide the same
//! instruments the same way.

use joseph_script_sdk::{
    Context, Decision, Declaration, Filter, Input, PriceSource, Script, ScriptError, export_script,
};

/// Matches instruments closing at least `min_gap_pct` above their simple
/// moving average; unavailable without enough history.
#[derive(Default)]
pub struct AboveAverage;

impl Script for AboveAverage {
    /// Declares the average length and the minimum gap.
    fn declaration() -> Declaration {
        Declaration::new("rust_above_average")
            .title("Above average (Rust)")
            .description("Keeps instruments closing above their simple moving average.")
            .input(
                "length",
                Input::new(20).title("Length").minimum(1.0).maximum(500.0),
            )
            .input(
                "min_gap_pct",
                Input::new(0.0).title("Min gap %").minimum(0.0),
            )
    }
}

impl Filter for AboveAverage {
    /// Decides from the replayed history of `ctx`.
    fn matches(&mut self, ctx: &Context) -> Result<Decision, ScriptError> {
        let length = ctx.inputs().length("length")?;
        let gap = ctx.inputs().f64("min_gap_pct")?;
        let bars = ctx.history().len();
        let (Some(average), Some(bar)) = (ctx.sma(PriceSource::Close, length)?, ctx.last_bar())
        else {
            return Ok(Decision::unavailable(format!(
                "needs {length} closed bars, has {bars}"
            )));
        };
        Ok(Decision::from(bar.close >= average * (1.0 + gap / 100.0)))
    }
}

export_script!(filter: AboveAverage);
