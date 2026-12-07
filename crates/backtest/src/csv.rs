// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The List of trades as CSV, with TradingView's columns.
//!
//! Ported from OpenTern `crates/app/src/strategy.rs` (`trades_csv`) and
//! `crates/engine/src/quant/export.rs` (`cell`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port: it
//! writes the report's rows (open trades included, as TradingView lists
//! them), adds the cumulative-profit, run-up and drawdown percentages, and
//! takes the date format from the host instead of a time zone.

use crate::report::TradeRow;

/// The header row.
const HEADER: &str = "Trade #,Type,Signal,Date/Time,Price,Contracts,Profit,Profit %,Cum. Profit,Cum. Profit %,Run-up,Run-up %,Drawdown,Drawdown %";

/// Returns the text `text` as a CSV cell. Text that starts like a formula
/// (`=`, `+`, `-`, `@`, a tab or carriage return) gets a `'` first, so a
/// spreadsheet shows it instead of running it: ids and comments come from
/// scripts, which may be someone else's.
pub fn cell(text: &str) -> String {
    // Numbers (-5, +1.5) are left alone: they can't run.
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r'])
        && text.trim().parse::<f64>().is_err()
    {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// Returns `value` in full precision, or an empty cell when not finite.
fn number(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        String::new()
    }
}

/// Returns `value` rounded to two decimals, or an empty cell.
fn money(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2}")
    } else {
        String::new()
    }
}

/// Returns the List of trades `rows` as CSV, two rows per trade (entry,
/// then exit, or "Open" for a trade still open), with times written by
/// `date` (for example [`crate::time::utc_minutes`]).
pub fn trades_csv(rows: &[TradeRow], date: impl Fn(i64) -> String) -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    for row in rows {
        let side = if row.long { "long" } else { "short" };
        let exit_kind = if row.open { "Open" } else { "Exit" };
        let entry = (
            "Entry",
            &row.entry_signal,
            Some(row.entry_time_ms),
            row.entry_price,
        );
        let exit_signal = row.exit_signal.clone().unwrap_or_default();
        let exit = (exit_kind, &exit_signal, row.exit_time_ms, row.exit_price);
        for (kind, signal, time, price) in [entry, exit] {
            let fields = [
                row.number.to_string(),
                format!("{kind} {side}"),
                cell(signal),
                time.map(&date).map(|text| cell(&text)).unwrap_or_default(),
                number(price),
                number(row.qty),
                money(row.profit),
                money(row.profit_pct),
                money(row.cum_profit),
                money(row.cum_profit_pct),
                money(row.runup),
                money(row.runup_pct),
                money(row.drawdown),
                money(row.drawdown_pct),
            ];
            out.push_str(&fields.join(","));
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::utc_minutes;

    /// Checks that formulas are neutralised and separators quoted.
    #[test]
    fn cells_neutralise_formulas() {
        assert_eq!(cell("Long"), "Long");
        assert_eq!(cell("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(cell("-5"), "-5");
        assert_eq!(cell("@x"), "'@x");
        assert_eq!(cell("a,b"), "\"a,b\"");
        assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    /// Checks one closed and one open trade.
    #[test]
    fn trades_write_entry_and_exit_rows() {
        let row = TradeRow {
            number: 1,
            long: true,
            qty: 2.0,
            entry_id: "L".to_owned(),
            entry_signal: "Long".to_owned(),
            entry_bar: 1,
            entry_time_ms: 0,
            entry_price: 100.0,
            exit_id: Some("X".to_owned()),
            exit_signal: Some("=bad".to_owned()),
            exit_bar: Some(2),
            exit_time_ms: Some(86_400_000),
            exit_price: 110.5,
            profit: 21.0,
            profit_pct: 10.5,
            cum_profit: 21.0,
            cum_profit_pct: 0.0021,
            runup: 22.0,
            runup_pct: 11.0,
            drawdown: -1.0,
            drawdown_pct: -0.5,
            open: false,
        };
        let open = TradeRow {
            number: 2,
            long: false,
            exit_id: None,
            exit_signal: None,
            exit_bar: None,
            exit_time_ms: None,
            open: true,
            ..row.clone()
        };
        let csv = trades_csv(&[row, open], utc_minutes);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], HEADER);
        assert_eq!(
            lines[1],
            "1,Entry long,Long,1970-01-01 00:00,100,2,21.00,10.50,21.00,0.00,22.00,11.00,-1.00,-0.50"
        );
        assert_eq!(
            lines[2],
            "1,Exit long,'=bad,1970-01-02 00:00,110.5,2,21.00,10.50,21.00,0.00,22.00,11.00,-1.00,-0.50"
        );
        assert!(lines[4].starts_with("2,Open short,,,110.5,2,"));
        assert_eq!(lines.len(), 5);
    }
}
