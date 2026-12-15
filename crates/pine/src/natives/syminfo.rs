// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Symbol, currency and ticker facts: `currency.*` codes, ticker-id modifiers, the
//! ticker of a drawn chart, `syminfo.root` and the price-step helpers. Split from
//! `natives/mod.rs` unchanged.

use super::*;

/// Returns `id` with the modifiers `mods` (`session`, `adjustment`,
/// `backadjustment`, `settlement_as_close`, each `na` or `*.inherit` to keep
/// what `id` has) as a ticker id string.
pub(crate) fn modify(mut id: TickerId, mods: &[V]) -> V {
    let text = |k: usize| {
        arg(mods, k)
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(s) = text(0).and_then(crate::host::SessionKind::parse) {
        id.session = Some(s);
    }
    if let Some(adj) = text(1).map(|s| s.trim_start_matches("adjustment.")) {
        id.adjustment = Some(adj.to_string());
    }
    let switch = |s: &str| match s.rsplit('.').next().unwrap_or(s) {
        "on" => Some(Some(true)),
        "off" => Some(Some(false)),
        "inherit" => Some(None),
        _ => None,
    };
    if let Some(b) = text(2).and_then(switch) {
        id.backadjustment = b.or(id.backadjustment);
    }
    if let Some(b) = text(3).and_then(switch) {
        id.settlement_as_close = b.or(id.settlement_as_close);
    }
    V::str(id.to_string())
}

/// Returns the currency code a `currency.*` value or text names, `None` for
/// `currency.NONE`, an empty string or `na`.
pub(crate) fn currency_code(v: &V) -> Option<String> {
    let s = v
        .as_str()?
        .trim()
        .trim_start_matches("currency.")
        .to_ascii_uppercase();
    (!s.is_empty() && s != "NONE").then_some(s)
}

/// The ticker id of `a[0]` (the chart's symbol when `na`) drawn as `chart`.
pub(crate) fn chart_ticker(g: &G, a: &[V], chart: ChartBars) -> V {
    let sym = str_or(a, 0, g.env.tickerid.as_str());
    let id = TickerId {
        chart: Some(chart),
        ..TickerId::parse(sym)
    };
    V::str(id.to_string())
}

/// The codes of the `currency.*` constants of Pine v6.
pub(crate) const CURRENCIES: &[&str] = &[
    "NONE", "USD", "EUR", "AUD", "GBP", "NZD", "CAD", "CHF", "HKD", "JPY", "NOK", "SEK", "SGD",
    "TRY", "ZAR", "RUB", "BTC", "ETH", "MYR", "KRW", "USDT", "INR", "PLN", "PKR", "EGP", "AED",
    "COP", "MXN", "CLP", "BRL", "ARS", "PEN", "IDR", "SAR", "BDT", "BHD", "CNY", "CZK", "DKK",
    "HUF", "ILS", "ISK", "KES", "KWD", "LKR", "MAD", "NGN", "PHP", "QAR", "RON", "RSD", "THB",
    "TND", "TWD", "VES", "VND",
];

/// `syminfo.root` derived from a ticker: a future's root (`ES` for the
/// continuous `ES1!` or the contract `ESZ2025`), any other ticker as it is.
pub(crate) fn futures_root<'a>(ticker: &'a str, kind: &str) -> &'a str {
    /// Futures month codes, January to December.
    const MONTHS: &str = "FGHJKMNQUVXZ";
    if let Some(head) = ticker.strip_suffix('!') {
        let root = head.trim_end_matches(|c: char| c.is_ascii_digit());
        if !root.is_empty() {
            return root;
        }
    }
    if kind == "futures" {
        let head = ticker.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = ticker.len() - head.len();
        if matches!(digits, 1 | 2 | 4)
            && let Some(month) = head.chars().last()
            && MONTHS.contains(month)
            && head.len() > 1
        {
            return &head[..head.len() - 1];
        }
    }
    ticker
}

/// Facts that need data Joseph doesn't serve: `na`, as they are on
/// TradingView for symbols without them.
pub(crate) const UNKNOWN: &[&str] = &[
    "dividends.future_amount",
    "dividends.future_ex_date",
    "dividends.future_pay_date",
    "earnings.future_eps",
    "earnings.future_period_end_time",
    "earnings.future_revenue",
    "earnings.future_time",
];

/// (`syminfo.minmove`, `syminfo.pricescale`): 0.05 is 5/100.
pub(crate) fn price_steps(tick: f64) -> (i64, i64) {
    let scale = 10i64.pow(decimals_of(tick).min(12) as u32);
    (((tick * scale as f64).round() as i64).max(1), scale)
}
