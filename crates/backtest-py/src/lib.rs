// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python bindings of Joseph's broker emulator (`joseph-backtest`).
//!
//! The `joseph_backtest` extension module serves two callers:
//!
//! - **Python strategies.** The script worker (`joseph.scripts.worker`,
//!   also inside the sandboxed tenant runner) drives a [`StrategyRun`]
//!   bar by bar: the strategy's `ctx.strategy.*` calls become broker
//!   commands, its readers read the broker, and the run ends with the
//!   record the host verifies.
//! - **The Python Market service.** `joseph.scripts.accounting` verifies
//!   that record with [`verify`], the function the Rust Market service
//!   calls directly, so both services return the same Strategy Report.
//!
//! Requests and replies are JSON text, as `joseph-backtest` serializes
//! them. Everything here is plain Rust, tested without Python; the PyO3
//! glue is behind the `python` feature, which maturin enables together
//! with `extension-module`, so `cargo test --workspace` needs neither an
//! interpreter nor libpython.

#[cfg(feature = "python")]
mod python;

use joseph_backtest::{
    Bar, BarInput, Broker, Command, Direction, FillAlerts, OrderKind, Props, ScriptSession, Stage,
    check_command, order_alerts_of, target_commands,
};
use serde_json::{Map, Value};

/// Returns `error` as text.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A Python strategy's run on the broker emulator.
#[derive(Clone, Debug)]
pub struct StrategyRun {
    /// The broker session and the record it builds.
    session: ScriptSession,
    /// The close of the bar being calculated, where equity is marked.
    close: f64,
    /// The order-fill alerts of the fills made so far.
    alerts: FillAlerts,
}

impl StrategyRun {
    /// Returns a run with the properties `props` (a `Props` JSON object, as
    /// [`script_props`] returns it) for a strategy that declared
    /// `declared` (a JSON object).
    ///
    /// # Errors
    ///
    /// Returns a message when either document is malformed.
    pub fn new(props: &str, declared: &str) -> Result<Self, String> {
        let props: Props = serde_json::from_str(props).map_err(text)?;
        let declared: Map<String, Value> = serde_json::from_str(declared).map_err(text)?;
        Ok(Self {
            session: ScriptSession::new(props, declared),
            close: f64::NAN,
            alerts: FillAlerts::new(None, ""),
        })
    }

    /// Starts bar `index`, `bar`, which opens a trading session when
    /// `new_session`, and fills what was ordered before it.
    pub fn begin_bar(&mut self, index: usize, bar: Bar, new_session: bool) {
        self.begin_bar_with_intrabar(index, bar, new_session, Vec::new(), 1.0);
    }

    /// Starts bar `index` like [`Self::begin_bar`], walking the bar
    /// magnifier's `intrabar` bars when the strategy declared
    /// `use_bar_magnifier`, and converting at the account currency's
    /// `fx_rate` (1 for the run's own currency).
    pub fn begin_bar_with_intrabar(
        &mut self,
        index: usize,
        bar: Bar,
        new_session: bool,
        intrabar: Vec<Bar>,
        fx_rate: f64,
    ) {
        self.close = bar.close;
        let input = BarInput {
            intrabar,
            new_session,
            fx_rate,
            ..BarInput::from(bar)
        };
        self.session.session.begin_bar(index, &input);
    }

    /// Returns where the strategy runs next on this bar (`"close"`, or
    /// `"fill:N"` after the Nth group of fills), or `None` once the bar
    /// has closed.
    pub fn next_stage(&mut self) -> Option<String> {
        self.session.session.next_stage().map(|stage| match stage {
            Stage::Close => "close".to_owned(),
            Stage::Fill(group) => format!("fill:{group}"),
        })
    }

    /// Checks and sends the JSON command `command`.
    ///
    /// # Errors
    ///
    /// Returns a message when the command is malformed, out of bounds, or
    /// sent outside the strategy's calculation.
    pub fn send(&mut self, command: &str) -> Result<(), String> {
        let command: Command = serde_json::from_str(command).map_err(text)?;
        self.note_alerts(&command);
        self.session.send(command).map_err(text)
    }

    /// Records what the order `command` places says about the alerts its
    /// fills raise; commands that place no order record nothing.
    fn note_alerts(&mut self, command: &Command) {
        if let Some(alerts) = order_alerts_of(command) {
            self.alerts.note(alerts);
        }
    }

    /// Sets the alert-message template the strategy's order fills raise
    /// (`None` uses TradingView's default) and the ticker `{{ticker}}`
    /// resolves to.
    pub fn configure_fill_alerts(&mut self, template: Option<&str>, ticker: &str) {
        self.alerts.configure(template, ticker);
    }

    /// Returns the JSON array of the order-fill alerts of the fills made
    /// since the previous call: `{"bar", "time_ms", "message"}` objects.
    pub fn fill_alerts(&mut self) -> String {
        let broker = self.session.session.broker();
        let alerts = self.alerts.fill_alerts(broker);
        serde_json::to_string(&alerts).unwrap_or_else(|_| "[]".to_owned())
    }

    /// Sends the commands of the original `entry(side, quantity)` call
    /// (`side` `"long"` or `"short"`) or of `close()` (`side` `None`), and
    /// records the entry's protective `stop` and `target`.
    ///
    /// # Errors
    ///
    /// Returns a message for another side or a command out of bounds.
    pub fn send_target(
        &mut self,
        side: Option<&str>,
        quantity: f64,
        comment: &str,
        stop: Option<f64>,
        target: Option<f64>,
    ) -> Result<(), String> {
        let direction = match side {
            None => None,
            Some("long") => Some(Direction::Long),
            Some("short") => Some(Direction::Short),
            Some(other) => return Err(format!("unknown side {other:?}")),
        };
        let commands = target_commands(self.broker(), direction, quantity, comment);
        for command in &commands {
            check_command(command).map_err(text)?;
        }
        for command in commands {
            self.session.send(command).map_err(text)?;
        }
        self.session.protect(side.unwrap_or_default(), stop, target);
        Ok(())
    }

    /// Withdraws the original-API entries still waiting (`long` and
    /// `short`), dropping their protective levels; returns whether there
    /// was one. A close can't be withdrawn.
    ///
    /// # Errors
    ///
    /// Returns a message when a withdraw command is refused.
    pub fn cancel_original(&mut self) -> Result<bool, String> {
        let waiting: Vec<String> = self
            .broker()
            .pending
            .iter()
            .filter(|order| {
                matches!(order.kind, OrderKind::Entry)
                    && matches!(order.id.as_str(), "long" | "short")
            })
            .map(|order| order.id.clone())
            .collect();
        for id in &waiting {
            self.session
                .send(Command::Cancel { id: id.clone() })
                .map_err(text)?;
        }
        if !waiting.is_empty() {
            self.session.protect("", None, None);
        }
        Ok(!waiting.is_empty())
    }

    /// Returns the broker as it stands.
    pub fn broker(&self) -> &Broker {
        self.session.session.broker()
    }

    /// Returns the equity marked at the current bar's close.
    pub fn equity(&self) -> f64 {
        self.broker().equity_at(self.close)
    }

    /// Returns the open profit marked at the current bar's close.
    pub fn open_profit(&self) -> f64 {
        self.broker().open_profit(self.close)
    }

    /// Returns the JSON array of the broker field `field`: `pending`,
    /// `lots`, `trades` or `fills`.
    pub fn read(&self, field: &str) -> Option<String> {
        let broker = self.broker();
        let value = match field {
            "pending" => serde_json::to_string(&broker.pending),
            "lots" => serde_json::to_string(&broker.lots),
            "trades" => serde_json::to_string(&broker.trades),
            "fills" => serde_json::to_string(&broker.fills),
            "props" => serde_json::to_string(&broker.props),
            _ => return None,
        };
        value.ok()
    }

    /// Finishes the run and returns the record the host verifies, as JSON.
    pub fn finish(self) -> String {
        let (_, record) = self.session.finish();
        serde_json::to_string(&record).unwrap_or_default()
    }
}

/// Returns the `Props` JSON of a run of a strategy that declared
/// `declared` (JSON object) with the host's `settings` (a `RunSettings`
/// JSON object) over bars that open at `first_open`.
///
/// # Errors
///
/// Returns a message for a malformed document or a refused property.
pub fn script_props(declared: &str, settings: &str, first_open: f64) -> Result<String, String> {
    let declared: Map<String, Value> = serde_json::from_str(declared).map_err(text)?;
    let settings = serde_json::from_str(settings).map_err(text)?;
    let props = joseph_backtest::script_props(&declared, &settings, first_open).map_err(text)?;
    serde_json::to_string(&props).map_err(text)
}

/// Verifies a strategy's record; see [`joseph_backtest::verify_json`].
///
/// # Errors
///
/// Returns the message of a malformed request or a refused run.
pub fn verify(request: &str) -> Result<String, String> {
    joseph_backtest::verify_json(request)
}

/// Checks the JSON command `command` against the SDK bounds.
///
/// # Errors
///
/// Returns the message of a malformed or out-of-bounds command.
pub fn check(command: &str) -> Result<(), String> {
    let command: Command = serde_json::from_str(command).map_err(text)?;
    check_command(&command).map_err(text)
}

/// Tests the functions the Python module wraps.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns bars that rise by one.
    fn bars() -> Vec<Bar> {
        (0..6)
            .map(|i| {
                let price = 100.0 + f64::from(i);
                Bar::new(
                    i64::from(i) * 3_600_000,
                    price,
                    price + 2.0,
                    price - 2.0,
                    price + 0.5,
                    1.0,
                )
            })
            .collect()
    }

    /// Runs a strategy the way the Python worker does and verifies the
    /// record the way the Python host does.
    #[test]
    fn a_driven_run_verifies() {
        let settings = json!({"mintick": 0.01, "min_qty": 0.0}).to_string();
        let props = script_props("{}", &settings, 100.0).expect("props");
        let mut run = StrategyRun::new(&props, "{}").expect("run");
        for (index, bar) in bars().into_iter().enumerate() {
            run.begin_bar(index, bar, index == 0);
            while let Some(stage) = run.next_stage() {
                assert_eq!(stage, "close");
                match index {
                    0 => run
                        .send_target(Some("long"), 2.0, "go", Some(90.0), None)
                        .expect("entry"),
                    1 => run
                        .send(r#"{"exit": {"id": "X", "from_entry": "long", "limit": 104.0}}"#)
                        .expect("exit"),
                    _ => {}
                }
                assert!(run.send(r#"{"cancel": {"id": ""}}"#).is_err());
            }
        }
        assert_eq!(run.broker().trades.len(), 1);
        assert!(run.read("fills").expect("fills").contains("\"exit\":true"));
        assert!(run.read("nothing").is_none());
        let record = run.finish();
        let request = json!({
            "settings": serde_json::from_str::<Value>(&settings).unwrap(),
            "bars": bars(),
            "timeframe": "1h",
            "record": serde_json::from_str::<Value>(&record).unwrap(),
        });
        let outcome: Value =
            serde_json::from_str(&verify(&request.to_string()).expect("verifies")).unwrap();
        assert_eq!(outcome["summary"]["trades"][0]["exit_price"], 104.0);
        assert_eq!(outcome["strategy"]["report"]["all"]["total_trades"], 1);
        assert!(verify("{").is_err());
        assert!(check(r#"{"entry": {"id": "", "direction": "long"}}"#).is_err());
        assert!(check(r#""cancel_all""#).is_ok());
    }

    /// Checks that refused properties come back as messages.
    #[test]
    fn refused_properties_are_messages() {
        let settings = json!({"mintick": 0.01}).to_string();
        let error = script_props(r#"{"bogus": 1}"#, &settings, 1.0).unwrap_err();
        assert!(error.contains("unknown strategy property"), "{error}");
        assert!(StrategyRun::new("{", "{}").is_err());
    }

    /// Runs the original-API cancel: a waiting entry is withdrawn and
    /// its protective levels dropped; a second cancel finds nothing.
    #[test]
    fn cancel_original_withdraws_waiting_entries() {
        let settings = json!({"mintick": 0.01, "min_qty": 0.0}).to_string();
        let props = script_props("{}", &settings, 100.0).expect("props");
        let mut run = StrategyRun::new(&props, "{}").expect("run");
        for (index, bar) in bars().into_iter().enumerate() {
            run.begin_bar(index, bar, index == 0);
            while let Some(stage) = run.next_stage() {
                assert_eq!(stage, "close");
                match index {
                    0 => {
                        run.send_target(Some("long"), 2.0, "go", Some(90.0), None)
                            .expect("entry");
                        assert!(run.cancel_original().expect("cancel"));
                    }
                    1 => {
                        // The withdrawn entry never filled.
                        assert_eq!(run.broker().position_size(), 0.0);
                        run.send_target(Some("short"), 1.0, "", None, None)
                            .expect("entry");
                        assert!(run.cancel_original().expect("cancel"));
                        assert!(!run.cancel_original().expect("cancel again"));
                    }
                    _ => {}
                }
            }
        }
        assert!(run.broker().pending.is_empty());
        assert!(run.broker().fills.is_empty());
        let record: Value = serde_json::from_str(&run.finish()).expect("record");
        assert_eq!(record["protections"].as_array().expect("list").len(), 0);
    }
}
