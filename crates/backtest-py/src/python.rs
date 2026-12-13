// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! PyO3 glue of the `joseph_backtest` extension module: the `Session` class
//! a Python strategy run drives, and functions over JSON text.

use joseph_backtest::{Bar, new_sessions, new_sessions_in};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;

/// Returns `message` as a Python `ValueError`.
fn invalid(message: String) -> PyErr {
    PyValueError::new_err(message)
}

/// A Python strategy's run on the broker emulator.
#[pyclass(module = "joseph_backtest", name = "Session")]
struct Session {
    /// The run; `None` once finished.
    run: Option<crate::StrategyRun>,
}

impl Session {
    /// Returns the run, or an error once it has finished.
    fn run(&self) -> PyResult<&crate::StrategyRun> {
        self.run
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("the session has finished"))
    }

    /// Returns the run mutably, or an error once it has finished.
    fn run_mut(&mut self) -> PyResult<&mut crate::StrategyRun> {
        self.run
            .as_mut()
            .ok_or_else(|| PyRuntimeError::new_err("the session has finished"))
    }
}

#[pymethods]
impl Session {
    /// Starts a run with the `Props` JSON `props` of a strategy that
    /// declared the JSON object `declared`.
    #[new]
    fn new(props: &str, declared: &str) -> PyResult<Self> {
        Ok(Self {
            run: Some(crate::StrategyRun::new(props, declared).map_err(invalid)?),
        })
    }

    /// Starts bar `index` and fills what was ordered before it. The
    /// `intrabar` JSON array holds the bar magnifier's lower-timeframe
    /// bars of the bar; the session walks them when the strategy declared
    /// `use_bar_magnifier`. The `fx_rate` converts at the account
    /// currency's rate in effect at the bar's open (1 for the run's own
    /// currency); see `joseph_backtest.fx_rate_at`.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (index, time_ms, open, high, low, close, volume, new_session, intrabar = "[]", fx_rate = 1.0))]
    fn begin_bar(
        &mut self,
        index: usize,
        time_ms: i64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
        new_session: bool,
        intrabar: &str,
        fx_rate: f64,
    ) -> PyResult<()> {
        let bar = Bar::new(time_ms, open, high, low, close, volume);
        let intrabar: Vec<Bar> =
            serde_json::from_str(intrabar).map_err(|error| invalid(error.to_string()))?;
        self.run_mut()?
            .begin_bar_with_intrabar(index, bar, new_session, intrabar, fx_rate);
        Ok(())
    }

    /// Returns where the strategy runs next on this bar, or None once the
    /// bar has closed.
    fn next_stage(&mut self) -> PyResult<Option<String>> {
        Ok(self.run_mut()?.next_stage())
    }

    /// Checks and sends a JSON command.
    fn send(&mut self, command: &str) -> PyResult<()> {
        self.run_mut()?.send(command).map_err(invalid)
    }

    /// Sends an original `entry(side, quantity)` (side None: `close()`).
    #[pyo3(signature = (side, quantity, comment, stop = None, target = None))]
    fn send_target(
        &mut self,
        side: Option<&str>,
        quantity: f64,
        comment: &str,
        stop: Option<f64>,
        target: Option<f64>,
    ) -> PyResult<()> {
        self.run_mut()?
            .send_target(side, quantity, comment, stop, target)
            .map_err(invalid)
    }

    /// Withdraws the original-API entries still waiting (`long` and
    /// `short`); returns whether there was one.
    fn cancel_original(&mut self) -> PyResult<bool> {
        self.run_mut()?.cancel_original().map_err(invalid)
    }

    /// Sets the alert-message template the strategy's order fills raise
    /// (None uses TradingView's default) and the ticker `{{ticker}}`
    /// resolves to.
    #[pyo3(signature = (template = None, ticker = ""))]
    fn configure_fill_alerts(&mut self, template: Option<&str>, ticker: &str) -> PyResult<()> {
        self.run_mut()?.configure_fill_alerts(template, ticker);
        Ok(())
    }

    /// Returns the JSON array of the order-fill alerts of the fills made
    /// since the previous call.
    fn fill_alerts(&mut self) -> PyResult<String> {
        Ok(self.run_mut()?.fill_alerts())
    }

    /// Signed position.
    #[getter]
    fn position_size(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().position_size())
    }

    /// Average entry price of the position, or None when flat.
    #[getter]
    fn position_avg_price(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().position_avg_price())
    }

    /// Equity marked at the current bar's close.
    #[getter]
    fn equity(&self) -> PyResult<f64> {
        Ok(self.run()?.equity())
    }

    /// Open profit marked at the current bar's close.
    #[getter]
    fn open_profit(&self) -> PyResult<f64> {
        Ok(self.run()?.open_profit())
    }

    /// Profit of the closed trades.
    #[getter]
    fn net_profit(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().net_profit)
    }

    /// Commission paid so far.
    #[getter]
    fn commission_paid(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().commission_paid)
    }

    /// Starting capital.
    #[getter]
    fn initial_capital(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().props.initial_capital)
    }

    /// Number of open trades.
    #[getter]
    fn open_trades(&self) -> PyResult<usize> {
        Ok(self.run()?.broker().lots.len())
    }

    /// Number of closed trades.
    #[getter]
    fn closed_trades(&self) -> PyResult<usize> {
        Ok(self.run()?.broker().trades.len())
    }

    /// The default order size if an order filled at `price`.
    fn default_qty(&self, price: f64) -> PyResult<f64> {
        Ok(self.run()?.broker().default_qty(price))
    }

    /// The Pine name of [`Self::default_qty`]: `strategy.default_entry_qty`.
    fn default_entry_qty(&self, price: f64) -> PyResult<f64> {
        Ok(self.run()?.broker().default_qty(price))
    }

    /// `value` converted from the symbol's currency to the account's.
    fn convert_to_account(&self, value: f64) -> PyResult<f64> {
        Ok(self.run()?.broker().convert_to_account(value))
    }

    /// `value` converted from the account's currency to the symbol's.
    fn convert_to_symbol(&self, value: f64) -> PyResult<f64> {
        Ok(self.run()?.broker().convert_to_symbol(value))
    }

    /// The account currency: the run's declared one, or the empty string
    /// when the run declares none and carries no instrument quote.
    #[getter]
    fn account_currency(&self) -> PyResult<String> {
        Ok(self
            .run()?
            .broker()
            .props
            .currency
            .clone()
            .unwrap_or_default())
    }

    /// The id of the entry that opened the position, or the empty string
    /// when flat.
    #[getter]
    fn position_entry_name(&self) -> PyResult<String> {
        Ok(self.run()?.broker().position_entry_name().to_owned())
    }

    /// The average profit of the closed trades, or None when there are none.
    #[getter]
    fn avg_trade(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_trade())
    }

    /// [`Self::avg_trade`] in percent of the entry values.
    #[getter]
    fn avg_trade_percent(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_trade_percent())
    }

    /// The average profit of the winning trades, or None when there are none.
    #[getter]
    fn avg_winning_trade(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_winning_trade())
    }

    /// [`Self::avg_winning_trade`] in percent of the entry values.
    #[getter]
    fn avg_winning_trade_percent(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_winning_trade_percent())
    }

    /// The average profit of the losing trades, or None when there are none.
    #[getter]
    fn avg_losing_trade(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_losing_trade())
    }

    /// [`Self::avg_losing_trade`] in percent of the entry values.
    #[getter]
    fn avg_losing_trade_percent(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().avg_losing_trade_percent())
    }

    /// The sum of the winning trades' profits.
    #[getter]
    fn gross_profit(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().gross_profit())
    }

    /// [`Self::gross_profit`] as a percent of the initial capital.
    #[getter]
    fn gross_profit_percent(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().gross_profit_percent())
    }

    /// The sum of the losing trades' losses, as a positive amount.
    #[getter]
    fn gross_loss(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().gross_loss())
    }

    /// [`Self::gross_loss`] as a percent of the initial capital.
    #[getter]
    fn gross_loss_percent(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().gross_loss_percent())
    }

    /// The number of closed trades with a positive profit.
    #[getter]
    fn win_trades(&self) -> PyResult<usize> {
        Ok(self.run()?.broker().wins())
    }

    /// The number of closed trades with a negative profit.
    #[getter]
    fn loss_trades(&self) -> PyResult<usize> {
        Ok(self.run()?.broker().losses())
    }

    /// The number of closed trades with a zero profit.
    #[getter]
    fn even_trades(&self) -> PyResult<usize> {
        Ok(self.run()?.broker().even_trades())
    }

    /// The largest close-to-close run-up of equity so far.
    #[getter]
    fn max_runup(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_runup)
    }

    /// [`Self::max_runup`] as a percentage of the trough it rose from.
    #[getter]
    fn max_runup_percent(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_runup_pct)
    }

    /// The largest close-to-close drawdown of equity so far.
    #[getter]
    fn max_drawdown(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_drawdown)
    }

    /// [`Self::max_drawdown`] as a percentage of the peak it fell from.
    #[getter]
    fn max_drawdown_percent(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_drawdown_pct)
    }

    /// The price that would liquidate the position, or None when flat or
    /// unleveraged.
    #[getter]
    fn margin_liquidation_price(&self) -> PyResult<Option<f64>> {
        Ok(self.run()?.broker().liquidation_price())
    }

    /// The most contracts held at once, long plus short.
    #[getter]
    fn max_contracts_held_all(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_contracts_held_all())
    }

    /// The most contracts held long at once.
    #[getter]
    fn max_contracts_held_long(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_contracts_held_long())
    }

    /// The most contracts held short at once.
    #[getter]
    fn max_contracts_held_short(&self) -> PyResult<f64> {
        Ok(self.run()?.broker().max_contracts_held_short())
    }

    /// Returns the JSON of `pending`, `lots`, `trades`, `fills` or
    /// `props`.
    fn read(&self, field: &str) -> PyResult<String> {
        self.run()?
            .read(field)
            .ok_or_else(|| invalid(format!("unknown broker field {field:?}")))
    }

    /// Finishes the run and returns the JSON record the host verifies.
    fn finish(&mut self) -> PyResult<String> {
        let run = self
            .run
            .take()
            .ok_or_else(|| PyRuntimeError::new_err("the session has finished"))?;
        Ok(run.finish())
    }
}

/// Returns the `Props` JSON of a strategy run.
#[pyfunction]
fn script_props(declared: &str, settings: &str, first_open: f64) -> PyResult<String> {
    crate::script_props(declared, settings, first_open).map_err(invalid)
}

/// Returns the `RunSettings` JSON of a run request (instrument, properties
/// and the original settings).
#[pyfunction]
fn run_settings(request: &str) -> PyResult<String> {
    joseph_backtest::run_settings_json(request).map_err(invalid)
}

/// Verifies a strategy's record and returns the host's outcome as JSON.
#[pyfunction]
fn verify(py: Python<'_>, request: String) -> PyResult<String> {
    py.detach(move || crate::verify(&request)).map_err(invalid)
}

/// Checks a JSON command against the SDK bounds.
#[pyfunction]
fn check_command(command: &str) -> PyResult<()> {
    crate::check(command).map_err(invalid)
}

/// Marks the bars starting at `times_ms` that open a trading session:
/// a new day of the instrument exchange's `timezone` (an IANA name,
/// `None` for UTC) on intraday timeframes, every bar on daily and longer
/// ones, as TradingView treats them.
#[pyfunction(name = "new_sessions")]
fn sessions(times_ms: Vec<i64>, timeframe: &str, timezone: Option<&str>) -> Vec<bool> {
    match timezone {
        Some(zone) => new_sessions_in(&times_ms, timeframe, zone),
        None => new_sessions(&times_ms, timeframe),
    }
}

/// Returns the bar magnifier's timeframe of a chart bar length in seconds
/// as `(count, unit)`, with the unit one of `"s"`, `"m"`, `"h"` or `"d"`;
/// `None` when the chart is already at one second.
#[pyfunction(name = "magnifier_tf")]
fn magnifier(chart_seconds: u64) -> Option<(u64, String)> {
    joseph_backtest::magnifier_tf(chart_seconds).map(|(count, unit)| (count, unit.to_owned()))
}

/// Returns the account currency's rate in effect at `time_ms`: the last
/// `(time, rate)` of the `rates` JSON feed whose time is at or before
/// `time_ms`, or `None` when the feed has no rate yet. The lookup
/// TradingView's previous daily close takes.
///
/// # Errors
///
/// Returns a `ValueError` when `rates` is not a JSON array of pairs.
#[pyfunction(name = "fx_rate_at")]
fn fx_rate(rates: &str, time_ms: i64) -> PyResult<Option<f64>> {
    let rates: Vec<(i64, f64)> =
        serde_json::from_str(rates).map_err(|error| invalid(error.to_string()))?;
    Ok(joseph_backtest::fx_rate_at(&rates, time_ms))
}

/// The `joseph_backtest` module.
#[pymodule]
#[pyo3(name = "joseph_backtest")]
fn joseph_backtest_module(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_class::<Session>()?;
    module.add_function(wrap_pyfunction!(script_props, module)?)?;
    module.add_function(wrap_pyfunction!(run_settings, module)?)?;
    module.add_function(wrap_pyfunction!(verify, module)?)?;
    module.add_function(wrap_pyfunction!(check_command, module)?)?;
    module.add_function(wrap_pyfunction!(sessions, module)?)?;
    module.add_function(wrap_pyfunction!(magnifier, module)?)?;
    module.add_function(wrap_pyfunction!(fx_rate, module)?)?;
    Ok(())
}
