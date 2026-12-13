// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The rules Python and Rust SDK strategies share with their hosts.
//!
//! An SDK strategy runs where its code runs (a Wasm guest, a sandboxed
//! Python worker) on a [`Session`]: it reads the broker and sends
//! [`Command`]s. It reports the run as a [`Backtest`]: its declared
//! properties, the [`Tape`] of its commands, the fills it saw and the
//! protective levels of its entries. The host never trusts that record.
//! [`verify`] checks the tape, replays it over the host's own bars with the
//! properties the host resolves, compares the fills, and returns the
//! host's broker, Strategy Report and summary. A script therefore can't
//! fake a fill: the only thing it controls is which orders it places.
//!
//! Both SDKs and both hosts call the same functions:
//!
//! - [`script_props`] resolves a run's [`Props`] from the strategy's
//!   declared properties, the run's legacy settings and its
//!   `strategy_properties`.
//! - [`new_sessions`] marks the bars that open a trading session.
//! - [`target_commands`] turns the SDKs' original `entry(side, quantity)`
//!   and `close()` calls into broker commands.
//! - [`check_command`] bounds what a script may send.

use crate::bar::{Bar, BarInput};
use crate::broker::Broker;
use crate::ledger::Fill;
use crate::order::{Direction, OrderKind};
use crate::outcome::{LastBar, Protection, StrategyReport, Summary, summarize};
use crate::props::{Props, merge_json};
use crate::report::ReportContext;
use crate::risk::RiskRule;
use crate::run::{Run, Stage, Tape, replay};
use crate::session::Session;
use crate::strategy::{CloseAllArgs, Command, EntryArgs};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;

/// Starting capital of an SDK strategy that declares none: the original
/// Python and Rust simulators' default equity.
pub const DEFAULT_CAPITAL: f64 = 10_000.0;

/// Longest order id an SDK strategy may use.
pub const MAX_ID_CHARS: usize = 64;

/// Longest order comment an SDK strategy may use.
pub const MAX_COMMENT_CHARS: usize = 120;

/// Largest magnitude of any number an SDK command carries.
pub const MAX_NUMBER: f64 = 1e15;

/// Most commands one execution of an SDK strategy may send.
pub const MAX_COMMANDS_PER_BAR: usize = 64;

/// Most commands a whole SDK strategy run may send.
pub const MAX_COMMANDS: usize = 100_000;

/// The `strategy()` arguments an SDK strategy may declare or a run may
/// override.
pub const PROPERTY_NAMES: [&str; 18] = [
    "initial_capital",
    "default_qty_type",
    "default_qty_value",
    "pyramiding",
    "commission_type",
    "commission_value",
    "slippage",
    "process_orders_on_close",
    "margin_long",
    "margin_short",
    "close_entries_rule",
    "backtest_fill_limits_assumption",
    "risk_free_rate",
    "pine_version",
    "calc_on_order_fills",
    "calc_on_every_tick",
    "use_bar_magnifier",
    "currency",
];

/// Why a strategy's properties, commands or record were refused.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum ScriptError {
    /// A property is unknown, unsupported or out of range.
    #[error("{0}")]
    Property(String),
    /// A command breaks the SDK's bounds.
    #[error("{0}")]
    Command(String),
    /// The record of a run is malformed or does not reproduce.
    #[error("{0}")]
    Record(String),
}

/// The run settings the host passes with an SDK strategy job.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunSettings {
    /// `strategy()` arguments the run replaces (the Properties dialog).
    pub strategy_properties: Option<Map<String, Value>>,
    /// The original `initial_equity` setting; used unless it is the
    /// default 10,000.
    pub initial_equity: Option<f64>,
    /// The original `commission_bps` setting: percent commission of
    /// `bps / 100`; used when above zero.
    pub commission_bps: Option<f64>,
    /// The original `slippage_bps` setting; used when above zero, in ticks
    /// at the first bar's open.
    pub slippage_bps: Option<f64>,
    /// The symbol's tick size.
    pub mintick: f64,
    /// The symbol's smallest tradable quantity; 0 for fractional.
    pub min_qty: f64,
    /// The account currency's rate feed: `(time each takes effect, rate)`
    /// pairs — the previous daily closes of the pair, in units of the
    /// account currency per unit of the symbol's currency, as TradingView
    /// takes them. `None` when the strategy runs in the symbol's own
    /// currency (rate 1); the host resolves it when the run declares a
    /// different `currency`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_rates: Option<Vec<(i64, f64)>>,
    /// The instrument exchange's IANA time zone (`syminfo.timezone`), as
    /// the Pine environment carries it: intraday sessions open on its
    /// local day, not the UTC day. `None` — or a zone that does not
    /// resolve — is UTC, as for markets that trade around the clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// Returns the decimal-text or number field `name` of `body`, when finite.
fn number(body: &Value, name: &str) -> Option<f64> {
    match &body[name] {
        Value::String(text) => text.parse().ok(),
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
    .filter(|value: &f64| value.is_finite())
}

/// Returns the `syminfo.type` of the contract `Instrument` `body`, as the
/// Pine host reads it (`joseph-pine-host`'s `symbols::kind_of`).
fn kind_of(body: &Value) -> &'static str {
    let key = &body["key"];
    let field = |value: &Value, name: &str| value[name].as_str().unwrap_or_default().to_owned();
    let market = field(key, "market_type");
    let asset = field(body, "asset_class");
    match market.as_str() {
        "stock" => "stock",
        "etf" => "fund",
        "rate" => "bond",
        _ if field(key, "venue") == "deriv" && field(key, "venue_market_id").starts_with("frx") => {
            "forex"
        }
        "future" | "perp" if !matches!(asset.as_str(), "CRYPTO" | "RWA" | "") => "futures",
        _ => "crypto",
    }
}

/// A host's run request for an SDK strategy, before [`RunSettings`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunRequest {
    /// The contract `Instrument` the strategy runs on.
    pub instrument: Value,
    /// The run's `strategy_properties`.
    pub strategy_properties: Option<Map<String, Value>>,
    /// The run's `initial_equity`.
    pub initial_equity: Option<f64>,
    /// The run's `commission_bps`.
    pub commission_bps: Option<f64>,
    /// The run's `slippage_bps`.
    pub slippage_bps: Option<f64>,
    /// The account currency's rate feed, as [`RunSettings::currency_rates`];
    /// the host resolves it from the pair's previous daily closes when the
    /// run declares a `currency` other than the symbol's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_rates: Option<Vec<(i64, f64)>>,
}

impl RunSettings {
    /// Returns the settings of `request`: its properties and original
    /// settings, and the instrument's tick size (`syminfo.mintick`, 0.01
    /// when unknown) and minimum quantity (`syminfo.mincontract`: the lot
    /// size, or 1 for markets that trade whole units and 0 for crypto and
    /// forex), as a Pine strategy on the same instrument gets them.
    pub fn from_request(request: &RunRequest) -> Self {
        let body = &request.instrument;
        let min_qty = number(body, "lot_size")
            .filter(|lot| *lot > 0.0)
            .unwrap_or_else(|| match kind_of(body) {
                "crypto" | "forex" => 0.0,
                _ => 1.0,
            });
        Self {
            strategy_properties: request.strategy_properties.clone(),
            initial_equity: request.initial_equity,
            commission_bps: request.commission_bps,
            slippage_bps: request.slippage_bps,
            mintick: number(body, "tick_size")
                .filter(|tick| *tick > 0.0)
                .unwrap_or(0.01),
            min_qty,
            currency_rates: request.currency_rates.clone(),
            timezone: zone_of_calendar(body),
        }
    }
}

/// Returns the instrument exchange's IANA time zone from the contract
/// `Instrument` `body`'s calendar id, as the Pine host's `zone_of` reads
/// it; `None` for markets that trade around the clock (24x7) or an
/// unknown calendar.
fn zone_of_calendar(body: &Value) -> Option<String> {
    match body.get("calendar").and_then(Value::as_str) {
        Some("XNYS" | "USBOND") => Some("America/New_York".to_owned()),
        Some("XTAI") => Some("Asia/Taipei".to_owned()),
        Some("XNSE") => Some("Asia/Kolkata".to_owned()),
        _ => None,
    }
}

/// [`RunSettings::from_request`] over JSON.
///
/// # Errors
///
/// Returns the message of a malformed request.
pub fn run_settings_json(request: &str) -> Result<String, String> {
    let request: RunRequest = serde_json::from_str(request)
        .map_err(|error| format!("the run request is malformed: {error}"))?;
    serde_json::to_string(&RunSettings::from_request(&request)).map_err(|error| error.to_string())
}

/// Checks that `properties` is an object of known `strategy()` arguments.
fn check_names(properties: &Map<String, Value>, what: &str) -> Result<(), ScriptError> {
    for name in properties.keys() {
        if !PROPERTY_NAMES.contains(&name.as_str()) {
            return Err(ScriptError::Property(format!(
                "{what} has an unknown strategy property {name:?}"
            )));
        }
    }
    Ok(())
}

/// Returns the properties of an SDK strategy run.
///
/// The `declared` properties (the strategy class's) apply over the SDK
/// defaults (TradingView's, with [`DEFAULT_CAPITAL`]); the run's original
/// settings over those (`initial_equity` unless it is 10,000,
/// `commission_bps` as percent commission, `slippage_bps` converted to
/// ticks at `first_open`); and the run's `strategy_properties` last.
///
/// # Errors
///
/// Returns [`ScriptError::Property`] for an unknown property or a value
/// the emulator can't run with.
pub fn script_props(
    declared: &Map<String, Value>,
    settings: &RunSettings,
    first_open: f64,
) -> Result<Props, ScriptError> {
    check_names(declared, "the strategy")?;
    let mut args = json!({"initial_capital": DEFAULT_CAPITAL});
    args = merge_json(&args, &Value::Object(declared.clone()));
    let mut legacy = Map::new();
    if let Some(equity) = settings.initial_equity
        && equity != DEFAULT_CAPITAL
    {
        legacy.insert("initial_capital".into(), json!(equity));
    }
    if let Some(bps) = settings.commission_bps
        && bps > 0.0
    {
        legacy.insert("commission_type".into(), json!("percent"));
        legacy.insert("commission_value".into(), json!(bps / 100.0));
    }
    if let Some(bps) = settings.slippage_bps
        && bps > 0.0
        && settings.mintick > 0.0
        && first_open.is_finite()
    {
        let ticks = (first_open.abs() * bps / 10_000.0 / settings.mintick).round();
        legacy.insert("slippage".into(), json!(ticks.min(f64::from(u32::MAX))));
    }
    args = merge_json(&args, &Value::Object(legacy));
    if let Some(overrides) = &settings.strategy_properties {
        check_names(overrides, "strategy_properties")?;
        args = merge_json(&args, &Value::Object(overrides.clone()));
    }
    let props = Props::from_json(&args, settings.mintick, settings.min_qty);
    props
        .validate()
        .map_err(|error| ScriptError::Property(error.to_string()))?;
    Ok(props)
}

/// Returns whether `timeframe` (`"1m"`, `"4h"`, `"1d"`, …) is shorter than a
/// day.
fn intraday(timeframe: &str) -> bool {
    matches!(timeframe.chars().last(), Some('s' | 'm' | 'h'))
}

/// Marks the bars starting at `times_ms` that open a trading session: a
/// new UTC day on intraday timeframes, every bar on daily and longer ones,
/// as TradingView treats them.
pub fn new_sessions(times_ms: &[i64], timeframe: &str) -> Vec<bool> {
    new_sessions_in(times_ms, timeframe, "UTC")
}

/// [`new_sessions`] with the instrument exchange's `timezone` (an IANA
/// name): an intraday bar opens a session when its local day differs from
/// the previous bar's, as the Pine host marks them. A zone that does not
/// resolve is UTC.
pub fn new_sessions_in(times_ms: &[i64], timeframe: &str, timezone: &str) -> Vec<bool> {
    if !intraday(timeframe) {
        return vec![true; times_ms.len()];
    }
    let zone = jiff::tz::TimeZone::get(timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let epoch = jiff::civil::date(1970, 1, 1);
    let local_day = |time: i64| match jiff::Timestamp::from_millisecond(time) {
        Ok(timestamp) => epoch
            .until(timestamp.to_zoned(zone.clone()).date())
            .map_or(0, |span| i64::from(span.get_days())),
        Err(_) => time.div_euclid(86_400_000),
    };
    let mut last = None;
    times_ms
        .iter()
        .map(|time| {
            let day = local_day(*time);
            let new = last != Some(day);
            last = Some(day);
            new
        })
        .collect()
}

/// Returns `bars` as broker input, with the sessions `timeframe` gives.
pub fn bar_inputs(bars: &[Bar], timeframe: &str) -> Vec<BarInput> {
    bar_inputs_with(bars, timeframe, &[])
}

/// Returns `bars` as broker input, with the sessions `timeframe` gives and
/// the bar magnifier's `intrabars` when they are aligned with `bars`.
///
/// A bar whose intrabar list is absent or empty keeps the standard
/// four-point path; the session only reads them when the strategy declared
/// `use_bar_magnifier`.
pub fn bar_inputs_with(bars: &[Bar], timeframe: &str, intrabars: &[Vec<Bar>]) -> Vec<BarInput> {
    let times: Vec<i64> = bars.iter().map(|bar| bar.time_ms).collect();
    bars.iter()
        .zip(new_sessions(&times, timeframe))
        .enumerate()
        .map(|(index, (bar, new_session))| BarInput {
            intrabar: intrabars.get(index).cloned().unwrap_or_default(),
            new_session,
            ..BarInput::from(*bar)
        })
        .collect()
}

/// Returns the account currency's rate in effect at `time_ms`: the last
/// `(time, rate)` of `rates` whose time is at or before `time_ms`, or
/// `None` when the feed has none — the lookup TradingView's previous
/// daily close takes, and the one the Pine host's rate feed makes.
pub fn fx_rate_at(rates: &[(i64, f64)], time_ms: i64) -> Option<f64> {
    let at = rates.partition_point(|rate| rate.0 <= time_ms);
    at.checked_sub(1).map(|index| rates[index].1)
}

/// [`bar_inputs_with`] with the account currency's `rates` and the
/// instrument exchange's `timezone` (an IANA name, `None` for UTC): every
/// bar's `fx_rate` is the rate in effect at its open, or 1 when the feed
/// has no rate yet (the run's own currency, or bars before the first
/// close), and the sessions open on the exchange's local day.
pub fn bar_inputs_with_rates(
    bars: &[Bar],
    timeframe: &str,
    intrabars: &[Vec<Bar>],
    rates: &[(i64, f64)],
    timezone: Option<&str>,
) -> Vec<BarInput> {
    let times: Vec<i64> = bars.iter().map(|bar| bar.time_ms).collect();
    let sessions = match timezone {
        Some(zone) => new_sessions_in(&times, timeframe, zone),
        None => new_sessions(&times, timeframe),
    };
    bars.iter()
        .zip(sessions)
        .enumerate()
        .map(|(index, (bar, new_session))| BarInput {
            intrabar: intrabars.get(index).cloned().unwrap_or_default(),
            new_session,
            fx_rate: fx_rate_at(rates, bar.time_ms).unwrap_or(1.0),
            ..BarInput::from(*bar)
        })
        .collect()
}

/// Returns the commands of the SDKs' original order calls on `broker`:
/// `entry(side, quantity)` (`target` is the side) or `close()` (`target`
/// is `None`). The last such call on a bar wins, as it always did: an
/// entry of either side still waiting is cancelled first. The entry is a
/// `strategy.entry` named after its side, so it reverses an opposite
/// position; the close is a `strategy.close_all`.
pub fn target_commands(
    broker: &Broker,
    target: Option<Direction>,
    quantity: f64,
    comment: &str,
) -> Vec<Command> {
    let mut commands: Vec<Command> = ["long", "short"]
        .into_iter()
        .filter(|id| {
            broker
                .pending
                .iter()
                .any(|order| order.kind == OrderKind::Entry && order.id == *id)
        })
        .map(|id| Command::Cancel { id: id.to_owned() })
        .collect();
    commands.push(match target {
        Some(direction) => {
            let id = if direction.is_long() { "long" } else { "short" };
            Command::Entry(EntryArgs::new(id, direction).qty(quantity).comment(comment))
        }
        None => Command::CloseAll(CloseAllArgs {
            comment: comment.to_owned(),
            immediately: false,
            ..Default::default()
        }),
    });
    commands
}

/// Checks a text field of a command.
fn check_text(text: &str, limit: usize, what: &str) -> Result<(), ScriptError> {
    if text.chars().count() > limit {
        return Err(ScriptError::Command(format!(
            "{what} is longer than {limit} characters"
        )));
    }
    Ok(())
}

/// Checks an order id.
fn check_id(id: &str, what: &str) -> Result<(), ScriptError> {
    if id.is_empty() {
        return Err(ScriptError::Command(format!("{what} must not be empty")));
    }
    check_text(id, MAX_ID_CHARS, what)
}

/// Checks an optional number: finite, at most [`MAX_NUMBER`], and above
/// zero (`positive`) or not negative.
fn check_number(value: Option<f64>, positive: bool, what: &str) -> Result<(), ScriptError> {
    let Some(value) = value else {
        return Ok(());
    };
    let ok = value.is_finite()
        && value.abs() <= MAX_NUMBER
        && if positive { value > 0.0 } else { value >= 0.0 };
    if ok {
        Ok(())
    } else {
        let bound = if positive {
            "above zero"
        } else {
            "zero or more"
        };
        Err(ScriptError::Command(format!(
            "{what} must be a finite number {bound}"
        )))
    }
}

/// Checks that `command` is within the SDKs' bounds: ids of 1 to
/// [`MAX_ID_CHARS`] characters, comments of at most [`MAX_COMMENT_CHARS`],
/// quantities and prices above zero, tick distances and risk limits of
/// zero or more, and a percentage of at most 100. Pine's own calls aren't
/// bounded like this; SDK strategies get errors instead of orders that do
/// nothing.
///
/// # Errors
///
/// Returns [`ScriptError::Command`] naming the first field out of bounds.
pub fn check_command(command: &Command) -> Result<(), ScriptError> {
    match command {
        Command::Entry(args) | Command::Order(args) => {
            check_id(&args.id, "the order id")?;
            check_text(&args.comment, MAX_COMMENT_CHARS, "the comment")?;
            check_text(&args.oca_name, MAX_ID_CHARS, "the OCA group name")?;
            check_number(args.qty, true, "qty")?;
            check_number(args.limit, true, "limit")?;
            check_number(args.stop, true, "stop")
        }
        Command::Exit(args) => {
            check_id(&args.id, "the exit id")?;
            check_text(&args.from_entry, MAX_ID_CHARS, "from_entry")?;
            check_text(&args.oca_name, MAX_ID_CHARS, "the OCA group name")?;
            for (text, what) in [
                (&args.comment, "the comment"),
                (&args.comment_profit, "comment_profit"),
                (&args.comment_loss, "comment_loss"),
                (&args.comment_trailing, "comment_trailing"),
            ] {
                check_text(text, MAX_COMMENT_CHARS, what)?;
            }
            check_number(args.qty, true, "qty")?;
            check_number(args.qty_percent, true, "qty_percent")?;
            if args.qty_percent.is_some_and(|p| p > 100.0) {
                return Err(ScriptError::Command(
                    "qty_percent must be at most 100".into(),
                ));
            }
            check_number(args.limit, true, "limit")?;
            check_number(args.stop, true, "stop")?;
            check_number(args.trail_price, true, "trail_price")?;
            check_number(args.profit, false, "profit")?;
            check_number(args.loss, false, "loss")?;
            check_number(args.trail_points, false, "trail_points")?;
            check_number(args.trail_offset, false, "trail_offset")
        }
        Command::Close(args) => {
            check_id(&args.id, "the entry id")?;
            check_text(&args.comment, MAX_COMMENT_CHARS, "the comment")?;
            check_number(args.qty, true, "qty")?;
            check_number(args.qty_percent, true, "qty_percent")?;
            if args.qty_percent.is_some_and(|p| p > 100.0) {
                return Err(ScriptError::Command(
                    "qty_percent must be at most 100".into(),
                ));
            }
            Ok(())
        }
        Command::CloseAll(args) => check_text(&args.comment, MAX_COMMENT_CHARS, "the comment"),
        Command::Cancel { id } => check_id(id, "the order id"),
        Command::CancelAll => Ok(()),
        Command::Risk(rule) => match rule {
            RiskRule::AllowEntryIn { .. }
            | RiskRule::MaxConsLossDays { .. }
            | RiskRule::MaxIntradayFilledOrders { .. } => Ok(()),
            RiskRule::MaxDrawdown { limit } | RiskRule::MaxIntradayLoss { limit } => {
                check_number(Some(limit.value), false, "the loss limit")
            }
            RiskRule::MaxPositionSize { contracts } => {
                check_number(Some(*contracts), true, "contracts")
            }
        },
    }
}

/// What an SDK strategy run reports about its orders: the record the host
/// verifies.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backtest {
    /// The properties the strategy declares (its class's).
    pub declared: Map<String, Value>,
    /// Every command it sent.
    pub tape: Tape,
    /// The fills it saw.
    pub fills: Vec<Fill>,
    /// Protective levels of its entries.
    pub protections: Vec<Protection>,
}

/// A verified SDK strategy run: the host's own broker, report and summary.
#[derive(Clone, Debug, PartialEq)]
pub struct Verified {
    /// The host's replay.
    pub run: Run,
    /// The Strategy Report.
    pub report: StrategyReport,
    /// The result's summary fields.
    pub summary: Summary,
}

/// Returns whether `a` and `b` agree to about nine significant digits.
fn close(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// Returns whether stage `a` runs before stage `b` on the same bar.
fn stage_before(a: Stage, b: Stage) -> bool {
    match (a, b) {
        (Stage::Fill(x), Stage::Fill(y)) => x < y,
        (Stage::Fill(_), Stage::Close) => true,
        _ => false,
    }
}

/// Checks the shape of `record` against `bars` bars.
///
/// With `calc_on_order_fills` a bar carries one execution per fill group
/// followed by the close, so a tape holds several steps on one bar; their
/// stages must still rise and the close comes last. Orders outside a fill
/// group only happen with the property set.
fn check_record(
    record: &Backtest,
    bars: usize,
    calc_on_order_fills: bool,
) -> Result<(), ScriptError> {
    let mut previous: Option<(usize, Stage)> = None;
    let mut current_bar: Option<usize> = None;
    let mut bar_orders = 0;
    let mut total = 0;
    for step in &record.tape.steps {
        if step.bar >= bars {
            return Err(ScriptError::Record(
                "the strategy's orders do not follow the run's bars".into(),
            ));
        }
        if step.stage != Stage::Close && !calc_on_order_fills {
            return Err(ScriptError::Record(
                "SDK strategies place orders on the bar's close only unless \
                 calc_on_order_fills is set"
                    .into(),
            ));
        }
        if let Some((bar, stage)) = previous {
            if step.bar < bar {
                return Err(ScriptError::Record(
                    "the strategy's orders do not follow the run's bars".into(),
                ));
            }
            if step.bar == bar && !stage_before(stage, step.stage) {
                return Err(ScriptError::Record(
                    "the strategy's orders are out of order on a bar".into(),
                ));
            }
        }
        if current_bar != Some(step.bar) {
            if bar_orders > MAX_COMMANDS_PER_BAR {
                return Err(ScriptError::Record(format!(
                    "a strategy may send at most {MAX_COMMANDS_PER_BAR} orders per bar"
                )));
            }
            current_bar = Some(step.bar);
            bar_orders = 0;
        }
        bar_orders += step.commands.len();
        total += step.commands.len();
        for command in &step.commands {
            check_command(command)?;
        }
        previous = Some((step.bar, step.stage));
    }
    if bar_orders > MAX_COMMANDS_PER_BAR {
        return Err(ScriptError::Record(format!(
            "a strategy may send at most {MAX_COMMANDS_PER_BAR} orders per bar"
        )));
    }
    if total > MAX_COMMANDS {
        return Err(ScriptError::Record(format!(
            "a strategy may send at most {MAX_COMMANDS} orders per run"
        )));
    }
    if record.protections.len() > bars.max(1) {
        return Err(ScriptError::Record(
            "more protective levels than bars".into(),
        ));
    }
    for protection in &record.protections {
        let levels = [protection.stop, protection.target];
        let bad_level = levels
            .into_iter()
            .flatten()
            .any(|level| !(level.is_finite() && level > 0.0 && level <= MAX_NUMBER));
        if protection.bar >= bars || bad_level {
            return Err(ScriptError::Record(
                "a protective level is not a positive price on a run bar".into(),
            ));
        }
        check_id(&protection.id, "the protected entry id")?;
    }
    Ok(())
}

/// Returns whether the fills a script saw are the host's.
fn same_fills(claimed: &[Fill], host: &[Fill]) -> bool {
    claimed.len() == host.len()
        && claimed.iter().zip(host).all(|(a, b)| {
            a.bar == b.bar
                && a.time_ms == b.time_ms
                && a.exit == b.exit
                && a.id == b.id
                && a.kind == b.kind
                && a.leg == b.leg
                && close(a.price, b.price)
                && close(a.qty, b.qty)
                && close(a.commission, b.commission)
        })
}

/// Verifies an SDK strategy's `record` over the host's `bars` at
/// `timeframe` with the `props` the host resolved (see [`script_props`]),
/// and returns the host's run, report and summary; `context` fills the
/// report's Properties tab.
///
/// # Errors
///
/// Returns [`ScriptError::Record`] (or [`ScriptError::Command`]) when the
/// tape is malformed or out of bounds, or when its replay gives fills other
/// than the ones the script saw.
pub fn verify(
    props: Props,
    bars: &[Bar],
    timeframe: &str,
    record: &Backtest,
    context: &ReportContext,
) -> Result<Verified, ScriptError> {
    verify_with_intrabars(props, bars, timeframe, record, context, &[])
}

/// [`verify`] with the bar magnifier's `intrabars`, aligned with `bars`.
///
/// The host passes the lower-timeframe bars it fetched for each chart
/// bar; the replay fills them along when the strategy declared
/// `use_bar_magnifier`, exactly as the script saw them.
///
/// # Errors
///
/// As [`verify`].
pub fn verify_with_intrabars(
    props: Props,
    bars: &[Bar],
    timeframe: &str,
    record: &Backtest,
    context: &ReportContext,
    intrabars: &[Vec<Bar>],
) -> Result<Verified, ScriptError> {
    verify_with_rates(
        props,
        bars,
        timeframe,
        record,
        context,
        intrabars,
        &[],
        None,
    )
}

/// [`verify_with_intrabars`] with the account currency's `rates` and the
/// instrument exchange's `timezone` (an IANA name, `None` for UTC): the
/// replay feeds every bar the rate in effect at its open — the same feed
/// the script's session got — and marks the sessions on the exchange's
/// local day, so the converted report reconciles too.
///
/// # Errors
///
/// As [`verify`].
#[allow(clippy::too_many_arguments)]
pub fn verify_with_rates(
    props: Props,
    bars: &[Bar],
    timeframe: &str,
    record: &Backtest,
    context: &ReportContext,
    intrabars: &[Vec<Bar>],
    rates: &[(i64, f64)],
    timezone: Option<&str>,
) -> Result<Verified, ScriptError> {
    check_record(record, bars.len(), props.calc_on_order_fills)?;
    let run = replay(
        props,
        &bar_inputs_with_rates(bars, timeframe, intrabars, rates, timezone),
        &record.tape,
    );
    if !same_fills(&record.fills, &run.broker.fills) {
        return Err(ScriptError::Record(
            "simulated fills do not reconcile with the host's replay of the strategy's orders"
                .into(),
        ));
    }
    let report = StrategyReport::new(&run.broker, bars, context);
    let last = bars.last().map(|bar| LastBar {
        index: bars.len() - 1,
        time_ms: bar.time_ms,
        close: bar.close,
        forming: false,
    });
    let summary = summarize(&run.broker, &report, last, &record.protections);
    Ok(Verified {
        run,
        report,
        summary,
    })
}

/// What a host verifies after an SDK strategy run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostRun {
    /// The run's settings, as the host gave them to the script.
    pub settings: RunSettings,
    /// The host's bars, oldest first.
    pub bars: Vec<Bar>,
    /// The bars' timeframe (`"1h"`, `"1d"`, …).
    pub timeframe: String,
    /// What the script reported.
    pub record: Backtest,
    /// The Properties tab's symbol, timeframe and inputs.
    pub context: ReportContext,
    /// The bar magnifier's lower-timeframe bars inside each chart bar,
    /// aligned with `bars`; empty where the host fetched none or the run
    /// did not declare `use_bar_magnifier`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intrabars: Vec<Vec<Bar>>,
}

/// The host's answer for a verified run, as the result carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostOutcome {
    /// The Strategy Report contract.
    pub strategy: StrategyReport,
    /// The summary fields.
    pub summary: Summary,
}

/// Resolves the properties of `run` with [`script_props`] (the declared
/// ones as the script reported them) and [`verify`]s it.
///
/// # Errors
///
/// Returns the [`ScriptError`] of the properties or the record.
pub fn verify_run(run: &HostRun) -> Result<Verified, ScriptError> {
    let first_open = run.bars.first().map_or(f64::NAN, |bar| bar.open);
    let props = script_props(&run.record.declared, &run.settings, first_open)?;
    let rates = run.settings.currency_rates.clone().unwrap_or_default();
    verify_with_rates(
        props,
        &run.bars,
        &run.timeframe,
        &run.record,
        &run.context,
        &run.intrabars,
        &rates,
        run.settings.timezone.as_deref(),
    )
}

/// [`verify_run`] over JSON: reads a [`HostRun`] and returns the
/// [`HostOutcome`] as JSON text.
///
/// # Errors
///
/// Returns the message of a malformed request or a refused run.
pub fn verify_json(request: &str) -> Result<String, String> {
    let run: HostRun = serde_json::from_str(request)
        .map_err(|error| format!("the strategy record is malformed: {error}"))?;
    let verified = verify_run(&run).map_err(|error| error.to_string())?;
    let outcome = HostOutcome {
        strategy: verified.report,
        summary: verified.summary,
    };
    serde_json::to_string(&outcome).map_err(|error| error.to_string())
}

/// Runs the session of an SDK strategy: a [`Session`] with the protective
/// levels its entries declared, which the SDK reports as a [`Backtest`].
#[derive(Clone, Debug)]
pub struct ScriptSession {
    /// The broker session.
    pub session: Session,
    /// The declared properties, reported back.
    pub declared: Map<String, Value>,
    /// Protective levels by entry.
    pub protections: Vec<Protection>,
}

impl ScriptSession {
    /// Returns a session with `props` for a strategy that declared
    /// `declared`.
    pub fn new(props: Props, declared: Map<String, Value>) -> Self {
        Self {
            session: Session::new(props),
            declared,
            protections: Vec::new(),
        }
    }

    /// Checks `command` and sends it.
    ///
    /// # Errors
    ///
    /// Returns [`ScriptError::Command`] when it is out of bounds, or when
    /// the script is not running (no stage), or sent too many commands.
    pub fn send(&mut self, command: Command) -> Result<(), ScriptError> {
        check_command(&command)?;
        if self.session.stage().is_none() {
            return Err(ScriptError::Command(
                "orders can only be placed while the strategy runs on a bar".into(),
            ));
        }
        self.session.send(command);
        Ok(())
    }

    /// Records protective levels for entry `id` placed on the current bar.
    pub fn protect(&mut self, id: &str, stop: Option<f64>, target: Option<f64>) {
        let Some(bar) = self.session.bar_index() else {
            return;
        };
        self.protections
            .retain(|p| !(p.bar == bar && (p.id == "long" || p.id == "short")));
        if stop.is_some() || target.is_some() {
            self.protections.push(Protection {
                bar,
                id: id.to_owned(),
                stop,
                target,
            });
        }
    }

    /// Finishes the run and returns its broker with the record to report.
    pub fn finish(self) -> (Broker, Backtest) {
        let run = self.session.finish();
        let record = Backtest {
            declared: self.declared,
            fills: run.broker.fills.clone(),
            tape: run.tape,
            protections: self.protections,
        };
        (run.broker, record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::run;
    use crate::strategy::{CloseArgs, ExitArgs};

    /// Returns oscillating bars.
    fn bars() -> Vec<Bar> {
        (0..30)
            .map(|i| {
                let x = f64::from(i);
                let close = 100.0 + 5.0 * (x / 3.0).sin();
                Bar::new(
                    i64::from(i) * 3_600_000,
                    close - 0.5,
                    close + 1.5,
                    close - 1.5,
                    close,
                    1.0,
                )
            })
            .collect()
    }

    /// Runs a script on a [`ScriptSession`] the way the SDKs do.
    fn guest(props: Props, script: impl Fn(usize, &Broker) -> Vec<Command>) -> Backtest {
        let mut session = ScriptSession::new(props, Map::new());
        for (index, input) in bar_inputs(&bars(), "1h").iter().enumerate() {
            session.session.begin_bar(index, input);
            while session.session.next_stage().is_some() {
                for command in script(index, session.session.broker()) {
                    session.send(command).unwrap();
                }
            }
        }
        session.finish().1
    }

    /// Returns a strategy that enters every 6 bars with a bracket.
    fn bracket(index: usize, broker: &Broker) -> Vec<Command> {
        if index.is_multiple_of(6) && broker.position_size() == 0.0 {
            vec![
                Command::Entry(EntryArgs::new("L", Direction::Long).qty(2.0)),
                Command::Exit(ExitArgs::new("X", "L").profit(300.0).loss(200.0)),
            ]
        } else {
            Vec::new()
        }
    }

    /// The `order_fills.rs` same-bar-exit script: enter on the first bar,
    /// then at the first fill group of the second bar — once the market
    /// entry has filled — place a limit exit that fills along the path.
    fn order_fills_script(index: usize, stage: Stage, broker: &Broker) -> Vec<Command> {
        let mut commands = Vec::new();
        if index == 0 {
            commands.push(Command::Entry(EntryArgs::new("L1", Direction::Long)));
        }
        if index == 1 && matches!(stage, Stage::Fill(0)) && broker.position_size() != 0.0 {
            commands.push(Command::Exit(ExitArgs::new("TP", "L1").limit(108.0)));
        }
        commands
    }

    /// Runs a script on a [`ScriptSession`] over `inputs` the way an SDK
    /// host does and returns its broker and record.
    fn guest_run(
        props: Props,
        inputs: &[BarInput],
        script: impl Fn(usize, Stage, &Broker) -> Vec<Command>,
    ) -> (Broker, Backtest) {
        let mut session = ScriptSession::new(props, Map::new());
        for (index, input) in inputs.iter().enumerate() {
            session.session.begin_bar(index, input);
            while let Some(stage) = session.session.next_stage() {
                let commands = script(index, stage, session.session.broker());
                for command in commands {
                    session.send(command).unwrap();
                }
            }
        }
        session.finish()
    }

    /// Checks an SDK-style session with `calc_on_order_fills` fills like
    /// the broker loop on a bar where a market fill arms a same-bar exit,
    /// and that the host verifies the run.
    #[test]
    fn sdk_session_fills_like_the_broker_with_order_fills() {
        // Flat at 100, a bar from 100 up to 110, down to 80 and closing at
        // 105, then flat at 105.
        let bars: Vec<Bar> = [
            (100.0, 100.0, 100.0, 100.0),
            (100.0, 110.0, 80.0, 105.0),
            (105.0, 105.0, 105.0, 105.0),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (o, h, l, c))| Bar::new(i as i64 * 60_000, o, h, l, c, 1.0))
        .collect();
        let inputs = bar_inputs(&bars, "1m");
        let props = Props {
            calc_on_order_fills: true,
            ..Props::default()
        };
        let ran = run(props.clone(), &inputs, |ctx| {
            let commands = order_fills_script(ctx.index(), ctx.stage(), ctx.broker());
            for command in commands {
                ctx.send(command);
            }
        });
        let (driven, record) = guest_run(props.clone(), &inputs, order_fills_script);
        assert!(!driven.fills.is_empty(), "the scenario must fill");
        assert_eq!(
            driven.fills, ran.broker.fills,
            "the SDK-style session must fill like the broker loop"
        );
        let verified = verify(props, &bars, "1m", &record, &ReportContext::default())
            .expect("a calc_on_order_fills record verifies");
        assert_eq!(verified.run.broker.fills, record.fills);
    }

    /// The three `order_fills.rs` bars: flat at 100, a bar from 100 up to
    /// 110, down to 80 and closing at 105, then flat at 105.
    fn order_fills_bars() -> Vec<Bar> {
        [
            (100.0, 100.0, 100.0, 100.0),
            (100.0, 110.0, 80.0, 105.0),
            (105.0, 105.0, 105.0, 105.0),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (o, h, l, c))| Bar::new(i as i64 * 60_000, o, h, l, c, 1.0))
        .collect()
    }

    /// Runs `script` as both the broker loop and an SDK-style session over
    /// `inputs`, checks the fills are identical, and returns the broker.
    fn fills_match_both_ways(
        props: Props,
        inputs: &[BarInput],
        script: fn(usize, Stage, &Broker) -> Vec<Command>,
    ) -> Broker {
        let ran = run(props.clone(), inputs, |ctx| {
            for command in script(ctx.index(), ctx.stage(), ctx.broker()) {
                ctx.send(command);
            }
        });
        let (driven, _record) = guest_run(props, inputs, script);
        assert_eq!(
            driven.fills, ran.broker.fills,
            "the SDK-style session must fill like the broker loop"
        );
        ran.broker
    }

    /// Sends one buy limit at 95 on the first bar.
    fn buy_limit_script(index: usize, _stage: Stage, _broker: &Broker) -> Vec<Command> {
        if index == 0 {
            vec![Command::Entry(
                EntryArgs::new("A", Direction::Long).limit(95.0),
            )]
        } else {
            Vec::new()
        }
    }

    /// Goes long the default quantity on the first bar and closes it on
    /// the second-to-last one (a market order fills on the next bar's
    /// open), so the run realizes a profit to convert.
    fn entry_script(index: usize, _stage: Stage, _broker: &Broker) -> Vec<Command> {
        if index == 0 {
            vec![Command::Entry(EntryArgs::new("A", Direction::Long))]
        } else if index == 28 {
            vec![Command::Close(CloseArgs::new("A"))]
        } else {
            Vec::new()
        }
    }

    /// Goes long on the first bar, then reverses to short once the position
    /// is long; the reversal is one command but fills an exit and an entry.
    fn reversal_script(index: usize, _stage: Stage, broker: &Broker) -> Vec<Command> {
        let mut commands = Vec::new();
        if index == 0 {
            commands.push(Command::Entry(EntryArgs::new("A", Direction::Long)));
        }
        if broker.position_size() > 0.0 {
            commands.push(Command::Entry(EntryArgs::new("R", Direction::Short)));
        }
        commands
    }

    /// Checks an SDK-style session fills a buy limit like the broker loop,
    /// at the limit price and without adverse slippage.
    #[test]
    fn sdk_session_buy_limit_fills_like_the_broker() {
        let inputs = bar_inputs(&order_fills_bars(), "1m");
        let props = Props {
            slippage: 3,
            calc_on_order_fills: true,
            ..Props::default()
        };
        let broker = fills_match_both_ways(props, &inputs, buy_limit_script);
        assert_eq!(broker.fills.len(), 1, "the limit fills once");
        assert_eq!(broker.fills[0].price, 95.0, "a buy limit takes no slippage");
    }

    /// Checks an SDK-style session with `use_bar_magnifier` fills along the
    /// intrabar path the host supplied, and that the host's verification
    /// reproduces it only when given the same intrabars.
    #[test]
    fn sdk_session_fills_along_the_magnifier_path() {
        // The wide bar (100 → 110 → 80 → 105) fills a 95 buy limit on its
        // way down; the intrabar path (100 → 101) never reaches it.
        let bars = order_fills_bars();
        let intrabars = vec![
            Vec::new(),
            vec![Bar::new(60_000, 100.0, 101.0, 100.0, 101.0, 1.0)],
            Vec::new(),
        ];
        let props = Props {
            use_bar_magnifier: true,
            ..Props::default()
        };
        let magnified = bar_inputs_with(&bars, "1m", &intrabars);
        let (driven, record) = guest_run(props.clone(), &magnified, buy_limit_script);
        assert!(
            driven.fills.is_empty(),
            "the intrabar path never reaches the limit"
        );
        let verified = verify_with_intrabars(
            props.clone(),
            &bars,
            "1m",
            &record,
            &ReportContext::default(),
            &intrabars,
        )
        .expect("the host's replay with the same intrabars verifies");
        assert_eq!(verified.run.broker.fills, record.fills);
        assert!(
            verify(props, &bars, "1m", &record, &ReportContext::default()).is_err(),
            "the standard path fills the limit, so it must refuse the record"
        );
        // Without the magnifier the same script fills at the limit, as the
        // broker loop does.
        let broker =
            fills_match_both_ways(Props::default(), &bar_inputs(&bars, "1m"), buy_limit_script);
        assert_eq!(broker.fills.len(), 1);
        assert_eq!(broker.fills[0].price, 95.0);
    }

    /// Checks the rate lookup takes the previous close, like TradingView
    /// and the Pine host's rate feed do.
    #[test]
    fn fx_rate_lookup_takes_the_previous_close() {
        let rates = [(0, 1.10), (86_400_000, 1.20)];
        assert_eq!(fx_rate_at(&rates, -1), None, "before the first close");
        assert_eq!(fx_rate_at(&rates, 0), Some(1.10));
        assert_eq!(fx_rate_at(&rates, 86_399_999), Some(1.10));
        assert_eq!(
            fx_rate_at(&rates, 86_400_000),
            Some(1.20),
            "the close in effect at the bar's open"
        );
        assert_eq!(fx_rate_at(&[], 5), None, "an empty feed has no rate");
    }

    /// Checks the rates reach the broker and the host's replay converts
    /// the report along, while bars before the first close keep rate 1.
    #[test]
    fn rates_reach_the_broker_and_the_replay_converts() {
        let bars = bars();
        let rates = [(0, 1.10), (43_200_000, 1.20)];
        let inputs = bar_inputs_with_rates(&bars, "1h", &[], &rates, None);
        assert_eq!(inputs[0].fx_rate, 1.10);
        assert_eq!(inputs[11].fx_rate, 1.10);
        assert_eq!(inputs[12].fx_rate, 1.20, "the rate at bar 12's open");
        let (driven, record) = guest_run(Props::default(), &inputs, entry_script);
        assert_eq!(driven.fx_rate(), 1.20, "the session ran at the last rate");
        let context = ReportContext::default();
        let converted = verify_with_rates(
            Props::default(),
            &bars,
            "1h",
            &record,
            &context,
            &[],
            &rates,
            None,
        )
        .expect("the replay with the same rates verifies");
        let plain = verify(Props::default(), &bars, "1h", &record, &context)
            .expect("the replay at rate 1 verifies the same fills");
        assert_eq!(converted.run.broker.fills, plain.run.broker.fills);
        assert_ne!(
            converted.report.report.all.net_profit, plain.report.report.all.net_profit,
            "the converted report differs from the unconverted one"
        );
    }

    /// Checks an SDK-style session fills a reversal like the broker loop:
    /// one short command against a long position fills an exit and an entry.
    #[test]
    fn sdk_session_reversal_fills_like_the_broker() {
        let inputs = bar_inputs(&order_fills_bars(), "1m");
        let props = Props {
            calc_on_order_fills: true,
            ..Props::default()
        };
        let broker = fills_match_both_ways(props, &inputs, reversal_script);
        let ids: Vec<&str> = broker.fills.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            ["A", "R", "R"],
            "the reversal fills an exit and an entry"
        );
    }

    /// Checks that the host's replay of an honest record verifies and that
    /// a forged fill or a malformed tape is refused.
    #[test]
    fn verify_replays_and_refuses_forged_records() {
        let props = Props::default();
        let record = guest(props.clone(), bracket);
        assert!(!record.fills.is_empty());
        let verified = verify(
            props.clone(),
            &bars(),
            "1h",
            &record,
            &ReportContext::default(),
        )
        .expect("an honest record verifies");
        assert_eq!(verified.run.broker.fills, record.fills);
        assert_eq!(verified.summary.fills.len(), verified.report.fills.len());
        let mut forged = record.clone();
        forged.fills[0].price -= 1.0;
        assert!(matches!(
            verify(
                props.clone(),
                &bars(),
                "1h",
                &forged,
                &ReportContext::default()
            ),
            Err(ScriptError::Record(_))
        ));
        let mut extra = record.clone();
        extra.fills.pop();
        assert!(
            verify(
                props.clone(),
                &bars(),
                "1h",
                &extra,
                &ReportContext::default()
            )
            .is_err()
        );
        let mut late = record.clone();
        late.tape.steps[0].bar = 99;
        assert!(
            verify(
                props.clone(),
                &bars(),
                "1h",
                &late,
                &ReportContext::default()
            )
            .is_err()
        );
        let mut fills_stage = record.clone();
        fills_stage.tape.steps[0].stage = Stage::Fill(0);
        assert!(
            verify(
                props.clone(),
                &bars(),
                "1h",
                &fills_stage,
                &ReportContext::default()
            )
            .is_err()
        );
        let mut long_id = record;
        long_id.tape.steps[0].commands[0] =
            Command::Entry(EntryArgs::new(&"x".repeat(65), Direction::Long));
        assert!(matches!(
            verify(props, &bars(), "1h", &long_id, &ReportContext::default()),
            Err(ScriptError::Command(_))
        ));
    }

    /// Checks how a run's properties are resolved, and the refusals.
    #[test]
    fn script_props_layer_declared_legacy_and_overrides() {
        let settings = RunSettings {
            mintick: 0.01,
            ..RunSettings::default()
        };
        let props = script_props(&Map::new(), &settings, 100.0).unwrap();
        assert_eq!(props.initial_capital, DEFAULT_CAPITAL);
        let declared: Map<String, Value> =
            serde_json::from_str(r#"{"initial_capital": 5000, "pyramiding": 3}"#).unwrap();
        let legacy = RunSettings {
            initial_equity: Some(20_000.0),
            commission_bps: Some(10.0),
            slippage_bps: Some(2.0),
            strategy_properties: Some(serde_json::from_str(r#"{"pyramiding": 1}"#).unwrap()),
            mintick: 0.01,
            min_qty: 0.0,
            currency_rates: None,
            timezone: None,
        };
        let props = script_props(&declared, &legacy, 100.0).unwrap();
        assert_eq!(props.initial_capital, 20_000.0);
        assert_eq!(props.commission_value, 0.1);
        assert_eq!(props.slippage, 2);
        assert_eq!(props.pyramiding, 1);
        let default_equity = RunSettings {
            initial_equity: Some(DEFAULT_CAPITAL),
            mintick: 0.01,
            ..RunSettings::default()
        };
        assert_eq!(
            script_props(&declared, &default_equity, 100.0)
                .unwrap()
                .initial_capital,
            5_000.0
        );
        let unknown: Map<String, Value> = serde_json::from_str(r#"{"title": "x"}"#).unwrap();
        assert!(script_props(&unknown, &settings, 100.0).is_err());
        // The four formerly Pine-only properties are accepted for SDK runs.
        let live_bar: Map<String, Value> = serde_json::from_str(
            r#"{"calc_on_order_fills": true, "calc_on_every_tick": true,
               "use_bar_magnifier": true, "currency": "EUR"}"#,
        )
        .unwrap();
        assert!(script_props(&live_bar, &settings, 100.0).is_ok());
        let negative: Map<String, Value> =
            serde_json::from_str(r#"{"initial_capital": -1}"#).unwrap();
        assert!(script_props(&negative, &settings, 100.0).is_err());
    }

    /// Checks the instrument terms a run takes, as Pine's `syminfo` has them.
    #[test]
    fn run_settings_take_the_instruments_terms() {
        let request: RunRequest = serde_json::from_value(json!({
            "instrument": {"tick_size": "0.5", "key": {"market_type": "stock"}},
            "initial_equity": 5000.0,
        }))
        .unwrap();
        let settings = RunSettings::from_request(&request);
        assert_eq!((settings.mintick, settings.min_qty), (0.5, 1.0));
        assert_eq!(settings.initial_equity, Some(5000.0));
        let crypto = json!({"instrument": {"lot_size": "0.001", "key": {"market_type": "perp"}}});
        let settings: RunSettings =
            serde_json::from_str(&run_settings_json(&crypto.to_string()).unwrap()).unwrap();
        assert_eq!((settings.mintick, settings.min_qty), (0.01, 0.001));
        let bare = RunSettings::from_request(&RunRequest::default());
        assert_eq!(bare.min_qty, 0.0, "an unknown market trades like crypto");
        assert!(run_settings_json("[").is_err());
    }

    /// Checks session starts on intraday and daily timeframes.
    #[test]
    fn sessions_start_on_new_utc_days() {
        let hour = 3_600_000;
        let times = [0, 12 * hour, 24 * hour, 25 * hour, 50 * hour];
        assert_eq!(new_sessions(&times, "1h"), [true, false, true, false, true]);
        assert_eq!(new_sessions(&times, "1d"), [true; 5]);
        assert_eq!(new_sessions(&times, "1M"), [true; 5]);
    }

    /// Checks intraday sessions open on the exchange's local day, as the
    /// Pine host marks them, and an unknown zone falls back to UTC.
    #[test]
    fn sessions_open_on_the_exchange_local_day() {
        let hour = 3_600_000;
        // A winter day: New York is UTC-5, so its local midnight falls at
        // 05:00 UTC.
        let day = 20_454 * 24 * hour;
        let times = [day + 4 * hour, day + 5 * hour, day + 6 * hour];
        assert_eq!(
            new_sessions(&times, "1h"),
            [true, false, false],
            "UTC sees one day"
        );
        assert_eq!(
            new_sessions_in(&times, "1h", "America/New_York"),
            [true, true, false],
            "the 05:00 UTC bar opens the New York day"
        );
        assert_eq!(
            new_sessions_in(&times, "1h", "Not/AZone"),
            [true, false, false],
            "an unknown zone is UTC"
        );
        assert_eq!(new_sessions_in(&times, "1d", "America/New_York"), [true; 3]);
    }

    /// Checks the run settings carry the instrument exchange's time zone,
    /// as the Pine environment does; 24x7 markets and unknown calendars
    /// stay on UTC.
    #[test]
    fn settings_carry_the_instrument_time_zone() {
        let request = |body: Value| RunRequest {
            instrument: body,
            ..RunRequest::default()
        };
        assert_eq!(
            RunSettings::from_request(&request(json!({"calendar": "XNYS"})))
                .timezone
                .as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            RunSettings::from_request(&request(json!({"calendar": "USBOND"})))
                .timezone
                .as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            RunSettings::from_request(&request(json!({"calendar": "XTAI"})))
                .timezone
                .as_deref(),
            Some("Asia/Taipei")
        );
        assert_eq!(
            RunSettings::from_request(&request(json!({"calendar": "XNSE"})))
                .timezone
                .as_deref(),
            Some("Asia/Kolkata")
        );
        assert_eq!(
            RunSettings::from_request(&request(json!({"calendar": "24x7"}))).timezone,
            None
        );
        assert_eq!(
            RunSettings::from_request(&request(json!({}))).timezone,
            None,
            "an instrument without a calendar is UTC"
        );
    }

    /// Checks that the original calls keep "the last call on a bar wins".
    #[test]
    fn target_commands_replace_the_bars_earlier_call() {
        let mut broker = Broker::default();
        for command in target_commands(&broker, Some(Direction::Long), 2.0, "go") {
            broker.apply(&command);
        }
        let commands = target_commands(&broker, Some(Direction::Short), 1.0, "");
        assert_eq!(commands[0], Command::Cancel { id: "long".into() });
        for command in commands {
            broker.apply(&command);
        }
        assert_eq!(broker.pending.len(), 1);
        assert_eq!(broker.pending[0].id, "short");
        let closing = target_commands(&broker, None, 0.0, "flat");
        for command in closing {
            broker.apply(&command);
        }
        assert!(broker.pending.is_empty(), "closing flat cancels the entry");
    }

    /// Checks the command bounds.
    #[test]
    fn commands_are_bounded() {
        let ok = Command::Entry(EntryArgs::new("L", Direction::Long).qty(1.0).limit(10.0));
        assert!(check_command(&ok).is_ok());
        for bad in [
            Command::Entry(EntryArgs::new("", Direction::Long)),
            Command::Entry(EntryArgs::new("L", Direction::Long).qty(0.0)),
            Command::Entry(EntryArgs::new("L", Direction::Long).limit(-1.0)),
            Command::Exit(ExitArgs::new("X", "L").qty_percent(150.0)),
            Command::Exit(ExitArgs::new("X", "L").loss(-1.0)),
            Command::CloseAll(CloseAllArgs {
                comment: "c".repeat(121),
                immediately: false,
                ..Default::default()
            }),
        ] {
            assert!(check_command(&bad).is_err(), "{bad:?}");
        }
    }
}
