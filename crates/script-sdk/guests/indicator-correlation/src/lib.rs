// SPDX-License-Identifier: MIT
//! Example Indicator: the cross-symbol Correlation Coefficient.
//!
//! The script declares a peer-symbol request, pairs each chart bar with the
//! peer's bar of the same start through [`Context::secondary_bar`] and feeds
//! both series to the `correlation` built-in's
//! [`joseph_indicators::Study::update_with`], so a gap or a misaligned bar
//! in the peer stays a missing value and nothing is carried forward.
//!
//! The peer symbol and resolution are part of the static declaration: point
//! the request at a symbol of the deployment's venue, and run the chart at
//! the request's resolution so the bar starts line up. The declaration's
//! DEMO peer keeps the Market engine's Wasm tests hermetic.

use joseph_script_sdk::indicators::{self, Study, Value};
use joseph_script_sdk::{
    Context, Declaration, Indicator, Input, Inputs, Request, Script, ScriptError, export_script,
};

/// Price sources the correlation reads from both series.
const SOURCES: [&str; 8] = [
    "open", "high", "low", "close", "hl2", "hlc3", "ohlc4", "hlcc4",
];

/// The peer symbol of the declaration: the DEMO venue's second perpetual.
const PEER: &str = "mock:perp:ETHUSD";

/// The resolution of the peer request; the chart must run at it so the bar
/// starts line up.
const PEER_TF: &str = "1h";

/// Plots the Pearson correlation of the chart's and the peer symbol's
/// source over the last `length` aligned bars.
#[derive(Default)]
pub struct Correlation {
    /// Streaming built-in study, created from the inputs before the first bar.
    study: Option<Box<dyn Study>>,
}

impl Script for Correlation {
    /// Declares the length and source inputs and the peer symbol request.
    fn declaration() -> Declaration {
        Declaration::new("rust_correlation")
            .title("Correlation (Rust)")
            .short_title("CC")
            .description("Pearson correlation of the chart's and a peer symbol's source over the last length aligned bars.")
            .category("Oscillators")
            .overlay(false)
            .input("length", Input::new(20).title("Length").minimum(1.0).maximum(5000.0).step(1.0))
            .input("source", Input::new("close").title("Source").options(SOURCES))
            .request("peer", Request::new(PEER_TF).symbol(PEER))
    }

    /// Creates the built-in study from the length and source in `inputs`.
    fn start(&mut self, inputs: &Inputs) -> Result<(), ScriptError> {
        let builtin = indicators::by_id("correlation")
            .ok_or_else(|| ScriptError::failed("the correlation built-in is missing"))?;
        let overrides = [
            ("length", Value::Int(inputs.i64("length")?)),
            ("source", Value::Text(inputs.text("source")?.to_owned())),
        ];
        let study = builtin
            .instantiate(&overrides, &indicators::Context::default())
            .map_err(|error| ScriptError::failed(error.to_string()))?;
        self.study = Some(study);
        Ok(())
    }
}

impl Indicator for Correlation {
    /// Feeds the chart bar and the peer bar of the same start to the study
    /// and plots the correlation, leaving a gap where the value is missing.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let study = self
            .study
            .as_mut()
            .ok_or_else(|| ScriptError::failed("the study was not started"))?;
        let secondary = [ctx.secondary_bar("peer")?.map(|bar| bar.to_indicator_bar())];
        let step = study.update_with(&ctx.bar().to_indicator_bar(), &secondary);
        let value = step.values.first().copied().unwrap_or(f64::NAN);
        ctx.plot("Correlation", value)
    }
}

export_script!(indicator: Correlation);
