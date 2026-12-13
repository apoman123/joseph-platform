// SPDX-License-Identifier: MIT
//! Example Indicator: one input of every typed kind.
//!
//! The Python twin lives in
//! `crates/script-runner/tests/parity/indicator_inputs.py`; both declare
//! the same inputs with the same defaults, UI parameters and plots.

use joseph_script_sdk::{
    Context, Declaration, DisplaySurface, Indicator, Input, InputKind, Script, ScriptError,
    export_script,
};

/// Price sources the `source` input accepts, in the engine's order.
const SOURCES: [&str; 8] = [
    "open", "high", "low", "close", "hl2", "hlc3", "ohlc4", "hlcc4",
];

/// Plots one deterministic value per input family.
#[derive(Default)]
pub struct IndicatorInputs;

impl Script for IndicatorInputs {
    /// Declares the full typed input surface of the parity case.
    fn declaration() -> Declaration {
        Declaration::new("rust_input_kinds")
            .title("Inputs indicator (Rust)")
            .description("One input of every typed kind, with UI parameters.")
            .input(
                "length",
                Input::new(20)
                    .kind(InputKind::Int)
                    .title("Length")
                    .minimum(1.0)
                    .maximum(500.0)
                    .step(1.0)
                    .group("Params")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "factor",
                Input::new(1.5)
                    .kind(InputKind::Float)
                    .title("Factor")
                    .step(0.5)
                    .inline("params")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "use_filter",
                Input::new(true)
                    .kind(InputKind::Bool)
                    .title("Use filter")
                    .confirm(true)
                    .inline("filters"),
            )
            .input(
                "label",
                Input::new("parity")
                    .kind(InputKind::String)
                    .title("Label")
                    .group("Style")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "color",
                Input::new("#F23645FF")
                    .kind(InputKind::Color)
                    .title("Color")
                    .group("Style")
                    .display([DisplaySurface::StatusLine]),
            )
            .input(
                "source",
                Input::new("close")
                    .kind(InputKind::Source)
                    .title("Source")
                    .options(SOURCES)
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "symbol",
                Input::new("BINANCE:BTCUSDT")
                    .kind(InputKind::Symbol)
                    .title("Symbol")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "resolution",
                Input::new("60")
                    .kind(InputKind::Timeframe)
                    .title("Resolution")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "session",
                Input::new("0930-1600")
                    .kind(InputKind::Session)
                    .title("Session")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "time",
                Input::new(1767225600000i64)
                    .kind(InputKind::Time)
                    .title("Time")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "price",
                Input::new(100.5)
                    .kind(InputKind::Price)
                    .title("Price")
                    .step(0.1)
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "notes",
                Input::new("hello")
                    .kind(InputKind::TextArea)
                    .title("Notes")
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "mode",
                Input::new("Fast")
                    .kind(InputKind::Enum)
                    .title("Mode")
                    .options(["Fast", "Slow"])
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow]),
            )
            .input(
                "active_length",
                Input::new(10)
                    .kind(InputKind::Int)
                    .title("Active length")
                    .step(1.0)
                    .display([DisplaySurface::StatusLine, DisplaySurface::DataWindow])
                    .active(|values| values.bool("use_filter").unwrap_or(true)),
            )
    }
}

impl Indicator for IndicatorInputs {
    /// Plots one deterministic value per input family.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let close = ctx.bar().close;
        let length = ctx.inputs().f64("length")?;
        let active_length = ctx.inputs().f64("active_length")?;
        let factor = ctx.inputs().f64("factor")?;
        let use_filter = ctx.inputs().bool("use_filter")?;
        let label = ctx.inputs().text("label")?.to_owned();
        let source = ctx.inputs().text("source")?.to_owned();
        let symbol = ctx.inputs().text("symbol")?.to_owned();
        let resolution = ctx.inputs().text("resolution")?.to_owned();
        let session = ctx.inputs().text("session")?.to_owned();
        let moment = ctx.inputs().f64("time")?;
        let price = ctx.inputs().f64("price")?;
        let notes = ctx.inputs().text("notes")?.to_owned();
        let mode = ctx.inputs().text("mode")?.to_owned();
        let source_index = SOURCES
            .iter()
            .position(|name| *name == source)
            .ok_or_else(|| ScriptError::failed("unknown source"))?;
        ctx.plot("Sum", length + active_length)?;
        ctx.plot("Scaled", close * factor)?;
        ctx.plot("Filtered", if use_filter { 1.0 } else { 0.0 })?;
        ctx.plot("LabelLen", label.chars().count() as f64)?;
        ctx.plot("SourceIdx", source_index as f64)?;
        ctx.plot("PairLen", symbol.chars().count() as f64)?;
        ctx.plot("ResLen", resolution.chars().count() as f64)?;
        ctx.plot("SessionLen", session.chars().count() as f64)?;
        ctx.plot("MomentSec", moment / 1000.0)?;
        ctx.plot("Price", price)?;
        ctx.plot("NotesLen", notes.chars().count() as f64)?;
        ctx.plot("Mode", if mode == "Fast" { 1.0 } else { 0.0 })
    }
}

export_script!(indicator: IndicatorInputs);
