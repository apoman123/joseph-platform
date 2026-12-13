// SPDX-License-Identifier: MIT
//! The bar loop that runs one role over one job.
//!
//! [`Entrypoint`] adapts a role implementation to the wire documents. The
//! [`crate::export_script!`] macro exports one entrypoint from a guest module;
//! native tests call [`run_json`] or [`Entrypoint::evaluate`] directly, so the
//! same loop runs inside and outside the sandbox.

use crate::context::{Context, StrategyContext};
use crate::declare::Inputs;
use crate::wire::{GuestError, GuestInput, GuestOutput, Manifest, RunResult};
use crate::{
    ABI_VERSION, Alert, Decision, Declaration, ErrorKind, Filter, Indicator, Role, SDK_VERSION,
    Script, ScriptError, Strategy,
};
use std::marker::PhantomData;

/// One script role implementation adapted to the wire documents.
pub trait Entrypoint {
    /// Role the script implements.
    const ROLE: Role;

    /// Returns the script's declaration.
    fn declaration() -> Declaration;

    /// Runs the job `input` through the bar loop and returns its outputs.
    fn evaluate(input: GuestInput) -> Result<RunResult, ScriptError>;
}

/// Entrypoint of an [`Indicator`] `T`.
pub struct IndicatorEntry<T>(PhantomData<T>);

/// Entrypoint of an [`Alert`] `T`.
pub struct AlertEntry<T>(PhantomData<T>);

/// Entrypoint of a [`Strategy`] `T`.
pub struct StrategyEntry<T>(PhantomData<T>);

/// Entrypoint of a [`Filter`] `T`.
pub struct FilterEntry<T>(PhantomData<T>);

/// Checks `input` against `role`, resolves the inputs of `T` and returns a
/// fresh script with a context before the first bar.
fn prepare<T: Script>(role: Role, input: GuestInput) -> Result<(T, Context), ScriptError> {
    if input.abi != ABI_VERSION {
        return Err(ScriptError::InvalidJob(format!(
            "the job uses ABI {} but the script was built for ABI {ABI_VERSION}",
            input.abi
        )));
    }
    if input.role != role {
        return Err(ScriptError::InvalidJob(format!(
            "the job runs a {} but the script is a {role}",
            input.role
        )));
    }
    let mut previous = None;
    for bar in &input.bars {
        let prices = [bar.open, bar.high, bar.low, bar.close, bar.volume];
        if prices.iter().any(|price| !price.is_finite()) {
            return Err(ScriptError::InvalidJob(format!(
                "bar {} has a non-finite price or volume",
                bar.time_ms
            )));
        }
        if previous.is_some_and(|time_ms| bar.time_ms <= time_ms) {
            return Err(ScriptError::InvalidJob(format!(
                "bar {} is not after the previous bar",
                bar.time_ms
            )));
        }
        previous = Some(bar.time_ms);
    }
    let declaration = T::declaration();
    declaration.validate()?;
    if role != Role::Strategy && !declaration.properties.is_empty() {
        return Err(ScriptError::InvalidDeclaration(
            "only strategies declare strategy properties".to_owned(),
        ));
    }
    let inputs = Inputs::resolve(&declaration, &input.params)?;
    let mut script = T::default();
    script.start(&inputs)?;
    Ok((script, Context::new(role, inputs, input)))
}

impl<T: Indicator> Entrypoint for IndicatorEntry<T> {
    const ROLE: Role = Role::Indicator;

    /// Returns the indicator's declaration.
    fn declaration() -> Declaration {
        T::declaration()
    }

    /// Calls `on_bar` once per bar of `input`, oldest first.
    fn evaluate(input: GuestInput) -> Result<RunResult, ScriptError> {
        let (mut script, mut ctx) = prepare::<T>(Self::ROLE, input)?;
        while ctx.advance() {
            script.on_bar(&mut ctx)?;
        }
        Ok(ctx.finish(None, None))
    }
}

impl<T: Alert> Entrypoint for AlertEntry<T> {
    const ROLE: Role = Role::Alert;

    /// Returns the alert's declaration.
    fn declaration() -> Declaration {
        T::declaration()
    }

    /// Calls `on_bar` once per bar of `input`, oldest first.
    fn evaluate(input: GuestInput) -> Result<RunResult, ScriptError> {
        let (mut script, mut ctx) = prepare::<T>(Self::ROLE, input)?;
        while ctx.advance() {
            script.on_bar(&mut ctx)?;
        }
        Ok(ctx.finish(None, None))
    }
}

impl<T: Strategy> Entrypoint for StrategyEntry<T> {
    const ROLE: Role = Role::Strategy;

    /// Returns the strategy's declaration.
    fn declaration() -> Declaration {
        T::declaration()
    }

    /// Runs the strategy on the broker emulator: each bar fills what was
    /// ordered before it, then `on_bar` runs on its close, oldest first.
    /// The result carries the record the host verifies.
    fn evaluate(input: GuestInput) -> Result<RunResult, ScriptError> {
        // The ticker `{{ticker}}` resolves to: the instrument's own id.
        let ticker = input
            .instrument_id
            .rsplit(':')
            .next()
            .unwrap_or_default()
            .to_owned();
        let declaration = T::declaration();
        let (mut script, ctx) = prepare::<T>(Self::ROLE, input)?;
        let mut ctx = StrategyContext::new(ctx, declaration.properties)?;
        ctx.configure_order_alerts(declaration.alert_message.as_deref(), &ticker);
        while ctx.advance() {
            while ctx.next_stage() {
                script.on_bar(&mut ctx)?;
            }
        }
        Ok(ctx.finish())
    }
}

impl<T: Filter> Entrypoint for FilterEntry<T> {
    const ROLE: Role = Role::Filter;

    /// Returns the filter's declaration.
    fn declaration() -> Declaration {
        T::declaration()
    }

    /// Replays the bars of `input` through `on_bar`, then asks `matches`.
    fn evaluate(input: GuestInput) -> Result<RunResult, ScriptError> {
        let (mut script, mut ctx) = prepare::<T>(Self::ROLE, input)?;
        while ctx.advance() {
            script.on_bar(&mut ctx)?;
        }
        let (matched, unavailable) = match script.matches(&ctx)? {
            Decision::Match => (true, None),
            Decision::NoMatch => (false, None),
            Decision::Unavailable(reason) => {
                let reason = if reason.is_empty() {
                    "required data unavailable".to_owned()
                } else {
                    reason.chars().take(300).collect()
                };
                (false, Some(reason))
            }
        };
        Ok(ctx.finish(Some(matched), unavailable))
    }
}

/// Returns the manifest of entrypoint `E`.
pub fn manifest<E: Entrypoint>() -> Manifest {
    Manifest {
        abi: ABI_VERSION,
        sdk_version: SDK_VERSION.to_owned(),
        role: E::ROLE,
        declaration: E::declaration(),
    }
}

/// Returns the manifest of entrypoint `E` as JSON.
pub fn describe_json<E: Entrypoint>() -> Vec<u8> {
    serde_json::to_vec(&manifest::<E>()).unwrap_or_default()
}

/// Runs the JSON job `input` through entrypoint `E` and returns the JSON
/// reply; failures are reported inside the reply, never as a panic.
pub fn run_json<E: Entrypoint>(input: &[u8]) -> Vec<u8> {
    let outcome = serde_json::from_slice::<GuestInput>(input)
        .map_err(|error| GuestError {
            kind: ErrorKind::Abi,
            message: format!("the job is not a valid ABI {ABI_VERSION} document: {error}"),
        })
        .and_then(|input| {
            E::evaluate(input).map_err(|error| GuestError {
                kind: error.kind(),
                message: error.to_string(),
            })
        });
    let output = match outcome {
        Ok(result) => GuestOutput {
            abi: ABI_VERSION,
            ok: true,
            result: Some(result),
            error: None,
        },
        Err(error) => GuestOutput {
            abi: ABI_VERSION,
            ok: false,
            result: None,
            error: Some(error),
        },
    };
    serde_json::to_vec(&output).unwrap_or_else(|error| {
        format!(
            r#"{{"abi":{ABI_VERSION},"ok":false,"error":{{"kind":"invalid_output","message":"{}"}}}}"#,
            error.to_string().replace(['"', '\\'], "'")
        )
        .into_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Bar, Severity, Simulation};
    use crate::{CloseAllArgs, Direction, EntryArgs, Input, Side, StrategyContext};
    use serde_json::Map;
    use std::collections::BTreeMap;

    /// A test indicator plotting the close times a factor.
    #[derive(Default)]
    struct Scaled;

    impl Script for Scaled {
        /// Declares the factor input.
        fn declaration() -> Declaration {
            Declaration::new("scaled").input("factor", Input::new(2.0).minimum(0.0))
        }
    }

    impl Indicator for Scaled {
        /// Plots the close times the factor.
        fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
            let factor = ctx.inputs().f64("factor")?;
            let close = ctx.bar().close;
            ctx.plot("Scaled", close * factor)
        }
    }

    /// A test strategy that buys on the first bar and closes on the third.
    #[derive(Default)]
    struct BuyHold;

    impl Script for BuyHold {
        /// Declares nothing.
        fn declaration() -> Declaration {
            Declaration::new("buy_hold")
        }
    }

    impl Strategy for BuyHold {
        /// Buys on the first bar and closes on the third.
        fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
            match ctx.bar_index() {
                Some(0) => ctx.entry(Side::Long, 1.0),
                Some(2) => ctx.close("done"),
                _ => Ok(()),
            }
        }
    }

    /// A test filter that is unavailable without bars.
    #[derive(Default)]
    struct HasBars;

    impl Script for HasBars {
        /// Declares nothing.
        fn declaration() -> Declaration {
            Declaration::new("has_bars")
        }
    }

    impl Filter for HasBars {
        /// Matches rising last bars and is unavailable without bars.
        fn matches(&mut self, ctx: &Context) -> Result<Decision, ScriptError> {
            Ok(match ctx.last_bar() {
                None => Decision::Unavailable(String::new()),
                Some(bar) => Decision::from(bar.close > bar.open),
            })
        }
    }

    /// A test strategy that skips a `when`-false entry, enters one order
    /// silently and one loudly, then closes everything.
    #[derive(Default)]
    struct Alerted;

    impl Script for Alerted {
        /// Declares the alert-message template and room for both entries.
        fn declaration() -> Declaration {
            Declaration::new("alerted")
                .property("pyramiding", 2)
                .alert_message(
                    "{{strategy.order.action}} {{strategy.order.contracts}} {{strategy.order.id}} pos={{strategy.position_size}}",
                )
        }
    }

    impl Strategy for Alerted {
        /// Skips a `when`-false entry, enters silently and loudly, then
        /// closes everything on the next bar.
        fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
            match ctx.bar_index() {
                Some(0) => {
                    ctx.strategy()
                        .entry(EntryArgs::new("W", Direction::Long).qty(1.0).when(false))?;
                    ctx.strategy().entry(
                        EntryArgs::new("Q", Direction::Long)
                            .qty(1.0)
                            .disable_alert(true),
                    )?;
                    ctx.strategy().entry(
                        EntryArgs::new("L", Direction::Long)
                            .qty(1.0)
                            .alert_message("go"),
                    )?;
                }
                Some(1) => {
                    ctx.strategy()
                        .close_all(CloseAllArgs::new().alert_message("out"))?;
                }
                _ => {}
            }
            Ok(())
        }
    }

    /// Returns a job for `role` over five rising bars with `params`.
    fn job(role: Role, params: &str) -> GuestInput {
        GuestInput {
            abi: ABI_VERSION,
            role,
            params: serde_json::from_str::<Map<_, _>>(params).expect("json"),
            bars: (0..5)
                .map(|index| {
                    let price = 100.0 + index as f64;
                    Bar::new(
                        index * 1_000,
                        price,
                        price + 2.0,
                        price - 1.0,
                        price + 1.0,
                        5.0,
                    )
                })
                .collect(),
            intrabars: Vec::new(),
            extra_series: BTreeMap::new(),
            periods: BTreeMap::new(),
            instrument_id: "test:spot:AAA".into(),
            timeframe: "1s".into(),
            snapshot: Map::new(),
            simulation: Simulation::default(),
            strategy_settings: None,
        }
    }

    /// Checks an indicator run end to end through the JSON envelope.
    #[test]
    fn indicator_runs_through_the_json_envelope() {
        let input = serde_json::to_vec(&job(Role::Indicator, r#"{"factor": 3}"#)).expect("json");
        let output: GuestOutput =
            serde_json::from_slice(&run_json::<IndicatorEntry<Scaled>>(&input))
                .expect("valid reply");
        let result = output.result.expect("finished");
        let values: Vec<_> = result.plots[0]
            .points
            .iter()
            .map(|point| point.value)
            .collect();
        assert_eq!(values[0], Some(303.0));
        assert_eq!(values.len(), 5);
        assert!(result.orders.is_empty() && result.equity_curve.is_empty());
    }

    /// Checks that wrong roles, bad inputs, malformed jobs and unordered
    /// bars come back as typed errors.
    #[test]
    fn failures_are_reported_in_the_reply() {
        let reply = |bytes: Vec<u8>| -> GuestError {
            let output: GuestOutput =
                serde_json::from_slice(&run_json::<IndicatorEntry<Scaled>>(&bytes))
                    .expect("valid reply");
            assert!(!output.ok);
            output.error.expect("error set")
        };
        let wrong_role = serde_json::to_vec(&job(Role::Alert, "{}")).expect("json");
        assert_eq!(reply(wrong_role).kind, ErrorKind::InvalidJob);
        let bad_input =
            serde_json::to_vec(&job(Role::Indicator, r#"{"factor": -1}"#)).expect("json");
        assert_eq!(reply(bad_input).kind, ErrorKind::InvalidInput);
        assert_eq!(reply(b"not json".to_vec()).kind, ErrorKind::Abi);
        let mut unordered = job(Role::Indicator, "{}");
        unordered.bars.swap(0, 1);
        assert_eq!(
            reply(serde_json::to_vec(&unordered).expect("json")).kind,
            ErrorKind::InvalidJob
        );
    }

    /// Checks that a strategy's intents fill and report metrics.
    #[test]
    fn strategy_runs_simulate_the_account() {
        let result = StrategyEntry::<BuyHold>::evaluate(job(Role::Strategy, "{}")).expect("runs");
        let record = result.backtest.expect("strategies report their record");
        assert_eq!(record.fills.len(), 2);
        assert_eq!(record.fills[0].price, 101.0);
        assert_eq!(record.fills[1].price, 103.0);
        assert_eq!(record.tape.steps.len(), 2);
        assert!(result.fills.is_empty() && result.equity_curve.is_empty());
    }

    /// Checks the three filter decisions.
    #[test]
    fn filters_decide_match_no_match_or_unavailable() {
        let result = FilterEntry::<HasBars>::evaluate(job(Role::Filter, "{}")).expect("runs");
        assert_eq!(result.decision(), Some(Decision::Match));
        let mut empty = job(Role::Filter, "{}");
        empty.bars.clear();
        let result = FilterEntry::<HasBars>::evaluate(empty).expect("runs");
        assert_eq!(
            result.decision(),
            Some(Decision::Unavailable("required data unavailable".into()))
        );
        assert_eq!(result.matched, Some(false));
        let manifest = manifest::<FilterEntry<HasBars>>();
        assert_eq!((manifest.role, manifest.abi), (Role::Filter, ABI_VERSION));
    }

    /// Checks that a `when` of false places nothing, `disable_alert`
    /// keeps a fill silent and the declared template renders the rest.
    #[test]
    fn order_alerts_follow_the_declaration() {
        let result = StrategyEntry::<Alerted>::evaluate(job(Role::Strategy, "{}")).expect("runs");
        let record = result.backtest.expect("strategies report their record");
        // The `when`-false entry never fills; the other two do, and the
        // closing fill leaves the account flat.
        let fills: Vec<_> = record
            .fills
            .iter()
            .map(|fill| (fill.bar, fill.price, fill.qty))
            .collect();
        assert_eq!(
            fills,
            vec![(1, 101.0, 1.0), (1, 101.0, 1.0), (2, 102.0, -2.0)]
        );
        let alerts: Vec<_> = result
            .alerts
            .iter()
            .map(|alert| alert.message.clone())
            .collect();
        assert_eq!(
            alerts,
            ["buy 1 L pos=2", "sell 2 Close entry(s) order all pos=0",]
        );
        assert!(
            result
                .alerts
                .iter()
                .all(|alert| alert.name == "order fill" && alert.severity == Severity::Info)
        );
    }
}
