// SPDX-License-Identifier: MIT
//! Example Indicator: one object of every visual category.
//!
//! The script draws a fixed visual set with deterministic ids on every
//! bar, so its records equal the Python twin `indicator_visuals.py` in the
//! language-matrix test.

use joseph_script_sdk::{
    BoxOptions, CandleOptions, Context, Declaration, FillOptions, HlineOptions, Indicator,
    LabelOptions, LineOptions, LinefillOptions, MarkerPosition, PlotarrowOptions, PlotcharOptions,
    PolylineOptions, Script, ScriptError, ShapeOptions, TableOptions, VisualShape, export_script,
};

/// One hour in UTC epoch milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// Draws one object of every visual category with fixed anchors.
#[derive(Default)]
pub struct Visuals;

impl Script for Visuals {
    /// Declares a script without inputs.
    fn declaration() -> Declaration {
        Declaration::new("rust_visuals").title("Visuals (Rust)")
    }
}

impl Indicator for Visuals {
    /// Draws the fixed visual set of the current bar.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        // Copy the bar's fields out so later calls can borrow `ctx` mutably.
        let (time_ms, end, open, high, low, close) = {
            let bar = ctx.bar();
            (
                bar.time_ms,
                bar.end_ms.unwrap_or(bar.time_ms),
                bar.open,
                bar.high,
                bar.low,
                bar.close,
            )
        };
        ctx.plot("Close", close)?;
        // Persistent objects replace in place, so every bar redraws the set.
        ctx.hline("entry", 105.0, &HlineOptions::default())?;
        ctx.line(time_ms, low, end, high, &LineOptions::default().id("a"))?;
        ctx.line(time_ms, open, end, close, &LineOptions::default().id("b"))?;
        ctx.linefill(
            "a",
            "b",
            &LinefillOptions::default().color("#e44b4b").opacity(0.2),
        )?;
        ctx.polyline(
            &[(time_ms, open), (end, close), (end + HOUR_MS, high)],
            &PolylineOptions::default().id("trend").color("#ff9800"),
        )?;
        ctx.r#box(
            time_ms,
            end,
            low,
            high,
            &BoxOptions::default()
                .id("zone")
                .color("#5cb8e6")
                .opacity(0.15)
                .text("zone"),
        )?;
        // The default id allocates from the number of objects so far.
        ctx.label("label", &LabelOptions::default())?;
        ctx.table(
            "stats",
            &[
                vec!["parity".to_owned(), "visuals".to_owned()],
                vec!["tf".to_owned(), "1h".to_owned()],
            ],
            &TableOptions::default(),
        )?;
        ctx.fill("entry", "exit", &FillOptions::default())?;
        // An object created and deleted again leaves no trace.
        ctx.hline("temp", 99.0, &HlineOptions::default())?;
        ctx.delete("temp");
        if !ctx.is_last() {
            return Ok(());
        }
        // The per-bar objects only live on the final bar.
        ctx.bgcolor("#5cb8e6", 0.15)?;
        ctx.barcolor("#ff9800")?;
        ctx.plotshape(
            &ShapeOptions::default()
                .shape(VisualShape::Diamond)
                .text("D")
                .position(MarkerPosition::Above)
                .color("#e44b4b"),
        )?;
        ctx.plotchar("*", &PlotcharOptions::default())?;
        ctx.plotarrow(1.0, &PlotarrowOptions::default())?;
        ctx.plotarrow(-1.0, &PlotarrowOptions::default())?;
        // A zero arrow draws nothing in both languages.
        ctx.plotarrow(0.0, &PlotarrowOptions::default())?;
        ctx.plotcandle("custom", open, high, low, close, &CandleOptions::default())?;
        ctx.plotbar("bars", open, high, low, close, &CandleOptions::default())?;
        Ok(())
    }
}

export_script!(indicator: Visuals);
