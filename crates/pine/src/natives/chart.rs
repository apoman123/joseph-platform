// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Chart-context argument helpers: box-style arguments, chart-type tests and the
//! positive-number argument. Split from `natives/mod.rs` unchanged.

use super::*;

/// The box style argument `a[k]` of `fname` (`Traditional` when `na`).
pub(crate) fn box_style(a: &[V], k: usize, fname: &str) -> Result<BoxStyle, String> {
    match arg(a, k).as_str() {
        None => Ok(BoxStyle::Traditional),
        Some(s) => BoxStyle::parse(s).ok_or_else(|| {
            format!("{fname}()'s style must be \"Traditional\", \"ATR\" or \"PercentageLTP\", not \"{s}\".")
        }),
    }
}

/// The positive number argument `a[k]`, called `param` in `fname`.
pub(crate) fn positive(a: &[V], k: usize, fname: &str, param: &str) -> Result<f64, String> {
    let x = num(a, k);
    if x.is_finite() && x > 0.0 {
        Ok(x)
    } else {
        Err(format!("{fname}()'s {param} must be greater than 0."))
    }
}

/// Whether the chart is of type `t`.
pub(crate) fn chart_is(g: &G, t: ChartType) -> V {
    V::Bool(g.env.chart.chart_type == t)
}
