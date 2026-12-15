// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Logging and alert helpers: `log.info`/`warning`/`error`, alert firing across a
//! bar's ticks and the `{{close}}`-style alert placeholders. Split from
//! `natives/mod.rs` unchanged.

use super::*;

/// Whether an `alert()` call with frequency `freq` (`all`,
/// `once_per_bar`, `once_per_bar_close`) fires on this run of a realtime
/// bar, as TradingView's: every run, the first run that calls it (the call
/// site is remembered across the bar's ticks), or the bar's closing run.
/// Historical bars report every call, as they always did; hosts deliver
/// realtime ones.
pub(crate) fn alert_fires(g: &mut G, freq: &str) -> bool {
    match freq {
        "all" => true,
        "once_per_bar_close" => !g.forming,
        _ => {
            let site = (g.line, g.col);
            if g.alerts_fired.0 != g.index {
                g.alerts_fired = (g.index, Vec::new());
            }
            if g.alerts_fired.1.contains(&site) {
                false
            } else {
                g.alerts_fired.1.push(site);
                true
            }
        }
    }
}

/// `log.info`, `log.warning` and `log.error`: formats `a` and records it at
/// `level`.
pub(crate) fn log(g: &mut G, level: crate::run::LogLevel, a: &[V]) -> R {
    let msg = match a.first() {
        Some(V::Str(f)) if a.len() > 1 => format_msg(g, f, &a[1..]),
        Some(v) => text_of(g, v, None),
        None => String::new(),
    };
    g.log(level, msg);
    Ok(V::Na)
}

/// `{{close}}`-style placeholders in alert messages.
pub(crate) fn alert_placeholders(g: &G, msg: &str, plots: &[crate::compile::PlotDef]) -> String {
    if !msg.contains("{{") {
        return msg.to_string();
    }
    let b = g.bar();
    let t = g.env.mintick;
    let px = |x: f64| tostring(&V::Float(x), Some("format.mintick"), t);
    let mut msg = msg
        .replace("{{close}}", &px(b.close))
        .replace("{{open}}", &px(b.open))
        .replace("{{high}}", &px(b.high))
        .replace("{{low}}", &px(b.low))
        .replace("{{volume}}", &value::fmt_num(b.volume))
        .replace("{{ticker}}", g.env.ticker())
        .replace("{{exchange}}", g.env.prefix())
        .replace("{{interval}}", &tf_string(g.tf, 5))
        .replace("{{syminfo.currency}}", &g.env.currency)
        .replace(
            "{{time}}",
            &format_time(
                g.now(),
                "yyyy-MM-dd'T'HH:mm:ss'Z'",
                &jiff::tz::TimeZone::UTC,
            ),
        )
        .replace("{{timenow}}", &Timestamp::now().to_string());
    // {{plot_0}}, {{plot("Title")}}
    for (i, p) in plots.iter().enumerate() {
        let v = value::fmt_num(g.out.vals.get(i).copied().unwrap_or(f64::NAN));
        msg = msg
            .replace(&format!("{{{{plot_{i}}}}}"), &v)
            .replace(&format!("{{{{plot(\"{}\")}}}}", p.title), &v)
            .replace(&format!("{{{{plot('{}')}}}}", p.title), &v);
    }
    msg
}
