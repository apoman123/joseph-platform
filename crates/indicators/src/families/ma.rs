// SPDX-License-Identifier: AGPL-3.0-only
//! Moving averages.

use crate::bar::{Bar, PriceSource};
use crate::spec::{Category, Format, Placement, Spec, length, line, offset, palette, source};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Returns the declaration shared by single-line averages: `length` with
/// `default_length`, `source` and a drawing `offset`, plotting one line.
fn single_line(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    default_length: i64,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category: Category::MovingAverage,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![length(default_length), source("close"), offset()],
        plots: vec![line("ma", short_name, palette::BLUE).shifted_by("offset")],
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Simple moving average of a price source.
#[derive(Clone)]
struct SimpleAverage {
    /// Price source averaged.
    source: PriceSource,
    /// Rolling average.
    average: ta::Sma,
}

impl Study for SimpleAverage {
    /// Returns the simple average of the source including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.average.update(self.source.of(bar))])
    }

    clone_checkpoint!();
}

/// Creates a simple moving average from `params`; `context` is unused.
fn create_sma(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(SimpleAverage {
        source: params.source("source"),
        average: ta::Sma::new(params.len("length")),
    })
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    vec![Builtin {
        spec: single_line("sma", "Moving Average Simple", "SMA", 9),
        create: create_sma,
    }]
}

#[cfg(test)]
mod tests {
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };

    /// Checks the simple average's warmup, values and source selection.
    #[test]
    fn sma_averages_the_selected_source() {
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 4.0]);
        let output = run("sma", &[("length", 3.into())], &bars);
        assert_close(&output.plots[0], &[f64::NAN, f64::NAN, 2.0, 3.0]);
        let highs = run(
            "sma",
            &[("length", 2.into()), ("source", "high".into())],
            &bars,
        );
        // `bars_from_closes` sets each high one above the close.
        assert_close(&highs.plots[0], &[f64::NAN, 2.5, 3.5, 4.5]);
        assert_incremental_matches_batch("sma", &[("length", 3.into())], &bars);
    }
}
