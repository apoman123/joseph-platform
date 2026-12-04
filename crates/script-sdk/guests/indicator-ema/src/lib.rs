// SPDX-License-Identifier: AGPL-3.0-only
//! Example Indicator: the built-in exponential moving average.
//!
//! The script calls the `ema` study of `joseph-indicators` bar by bar, so its
//! values equal the chart's built-in EMA and `joseph_indicators::run_batch`.

use joseph_script_sdk::indicators::{self, Study, Value};
use joseph_script_sdk::{
    Context, Declaration, Indicator, Input, Inputs, Plot, Script, ScriptError, export_script,
};

/// Price sources the EMA accepts.
const SOURCES: [&str; 8] = [
    "open", "high", "low", "close", "hl2", "hlc3", "ohlc4", "hlcc4",
];

/// Plots an EMA of the selected source.
#[derive(Default)]
pub struct Ema {
    /// Streaming built-in study, created from the inputs before the first bar.
    study: Option<Box<dyn Study>>,
}

impl Script for Ema {
    /// Declares the length, source and color inputs.
    fn declaration() -> Declaration {
        Declaration::new("rust_ema")
            .title("EMA (Rust)")
            .short_title("EMA")
            .description("Exponential moving average seeded with the simple average of the first length values.")
            .category("Moving averages")
            .input("length", Input::new(9).title("Length").minimum(1.0).maximum(5000.0).step(1.0))
            .input("source", Input::new("close").title("Source").options(SOURCES))
            .input("color", Input::new("#2962ff").title("Color").group("Style"))
    }

    /// Creates the built-in study from the length and source in `inputs`.
    fn start(&mut self, inputs: &Inputs) -> Result<(), ScriptError> {
        let builtin = indicators::by_id("ema")
            .ok_or_else(|| ScriptError::failed("the ema built-in is missing"))?;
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

impl Indicator for Ema {
    /// Feeds the closed bar of `ctx` to the study and plots its value.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let study = self
            .study
            .as_mut()
            .ok_or_else(|| ScriptError::failed("the study was not started"))?;
        let step = study.update(&ctx.bar().to_indicator_bar());
        let value = step.values.first().copied().unwrap_or(f64::NAN);
        let color = ctx.inputs().text("color")?.to_owned();
        ctx.plot_with("EMA", value, &Plot::color(color))
    }
}

export_script!(indicator: Ema);
