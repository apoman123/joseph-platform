// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! A whole backtest over historical bars, and its replayable command tape.
//!
//! [`run`] drives the broker the way TradingView runs a strategy on history:
//! the script runs on each bar's close and, with `calc_on_order_fills`,
//! once more after each group of fills along the bar's path. Every command
//! the script sends is recorded on a [`Tape`] with the bar and the point in
//! the bar it was sent at. [`replay`] feeds a tape back through a fresh
//! broker and reproduces the run exactly, which is how a host verifies a
//! run made somewhere it doesn't trust (a Wasm guest, a Python worker): it
//! replays the guest's tape over its own bars and keeps its own result.
//!
//! The loop follows OpenTern's `PineStudy::fill_bar` and `bar`
//! (`crates/pine/src/run.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`) minus the Pine state
//! rollback, which belongs to the script engine.

use crate::bar::BarInput;
use crate::broker::Broker;
use crate::props::Props;
use crate::strategy::Command;
use serde::{Deserialize, Serialize};

/// Where in a bar the script ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// After the `n`th group of fills on the bar's path (from 0), with
    /// `calc_on_order_fills`.
    Fill(u32),
    /// The ordinary calculation on the bar's close.
    Close,
}

/// The commands one script execution sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// The bar index.
    pub bar: usize,
    /// Where in the bar the script ran.
    pub stage: Stage,
    /// The commands, in the order they were sent.
    pub commands: Vec<Command>,
}

/// Every command a run's script sent; executions that sent none are left
/// out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tape {
    /// The executions that sent commands, in order.
    pub steps: Vec<Step>,
}

/// What the script sees and does during one execution.
pub struct Ctx<'a> {
    /// The broker; read it freely, change it only through [`Ctx::send`] so
    /// the tape stays complete.
    broker: &'a mut Broker,
    /// The bar being calculated.
    input: &'a BarInput,
    /// The bar index.
    index: usize,
    /// Where in the bar the script runs.
    stage: Stage,
    /// The commands sent so far.
    commands: Vec<Command>,
}

impl Ctx<'_> {
    /// Returns the broker as it stands.
    pub fn broker(&self) -> &Broker {
        self.broker
    }

    /// Returns the bar being calculated.
    pub fn input(&self) -> &BarInput {
        self.input
    }

    /// Returns the bar index.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Returns where in the bar the script runs.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Applies `command` and records it.
    pub fn send(&mut self, command: Command) {
        self.broker.apply(&command);
        self.commands.push(command);
    }
}

/// A finished backtest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    /// The broker after the last bar.
    pub broker: Broker,
    /// Every command the script sent.
    pub tape: Tape,
}

/// Runs `script` over `bars` with `props` and returns the broker and the
/// tape. `script` runs on each bar's close and, with
/// `calc_on_order_fills`, after each group of fills.
pub fn run(props: Props, bars: &[BarInput], mut script: impl FnMut(&mut Ctx<'_>)) -> Run {
    drive(props, bars, |broker, input, index, stage| {
        let mut ctx = Ctx {
            broker,
            input,
            index,
            stage,
            commands: Vec::new(),
        };
        script(&mut ctx);
        ctx.commands
    })
}

/// Replays `tape` over `bars` with `props` and returns the run it
/// reproduces.
pub fn replay(props: Props, bars: &[BarInput], tape: &Tape) -> Run {
    let mut steps = tape.steps.iter().peekable();
    drive(props, bars, |broker, _, index, stage| {
        let Some(step) = steps.next_if(|step| step.bar == index && step.stage == stage) else {
            return Vec::new();
        };
        for command in &step.commands {
            broker.apply(command);
        }
        step.commands.clone()
    })
}

/// Drives a broker over `bars`, calling `execute` wherever the script runs;
/// `execute` returns the commands it sent.
fn drive(
    props: Props,
    bars: &[BarInput],
    mut execute: impl FnMut(&mut Broker, &BarInput, usize, Stage) -> Vec<Command>,
) -> Run {
    let magnify = props.use_bar_magnifier;
    let mut broker = Broker::new(props);
    let mut tape = Tape::default();
    let mut record = |index: usize, stage: Stage, commands: Vec<Command>| {
        if !commands.is_empty() {
            tape.steps.push(Step {
                bar: index,
                stage,
                commands,
            });
        }
    };
    for (index, input) in bars.iter().enumerate() {
        broker.set_fx_rate(input.fx_rate);
        if input.new_session {
            broker.new_day();
        }
        let intrabar: &[crate::Bar] = if magnify { &input.intrabar } else { &[] };
        if broker.props.calc_on_order_fills {
            broker.begin_fill_bar_magnified(index, &input.bar, intrabar);
            let mut group = 0;
            while broker.next_bar_fill_group() {
                let commands = execute(&mut broker, input, index, Stage::Fill(group));
                record(index, Stage::Fill(group), commands);
                group += 1;
            }
            let commands = execute(&mut broker, input, index, Stage::Close);
            record(index, Stage::Close, commands);
            // Orders filled at the close show on the next bar.
            broker.begin_close_fills();
            while broker.next_bar_fill_group() {}
            broker.finish_fill_bar(&input.bar);
        } else {
            broker.open_bar_magnified(index, &input.bar, intrabar);
            let commands = execute(&mut broker, input, index, Stage::Close);
            record(index, Stage::Close, commands);
            broker.close_bar(&input.bar);
        }
    }
    Run { broker, tape }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::Bar;
    use crate::order::Direction;
    use crate::strategy::{EntryArgs, ExitArgs};

    /// Returns bars that rise, dip and rise again.
    fn bars() -> Vec<BarInput> {
        [
            (100.0, 101.0, 99.0, 100.0),
            (100.0, 106.0, 98.0, 105.0),
            (105.0, 107.0, 95.0, 96.0),
            (96.0, 112.0, 96.0, 111.0),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (o, h, l, c))| BarInput::from(Bar::new(i as i64 * 60_000, o, h, l, c, 1.0)))
        .collect()
    }

    /// Returns a script that enters on the first bar and exits with a
    /// bracket while the position is open.
    fn script(ctx: &mut Ctx<'_>) {
        if ctx.index() == 0 {
            ctx.send(Command::Entry(EntryArgs::new("L", Direction::Long)));
        }
        if ctx.broker().position_size() > 0.0 {
            ctx.send(Command::Exit(
                ExitArgs::new("X", "L").limit(110.0).stop(96.5),
            ));
        }
    }

    /// Checks that a replayed tape reproduces the run, with and without
    /// recalculation on fills.
    #[test]
    fn replay_reproduces_the_run() {
        for coof in [false, true] {
            let props = Props {
                calc_on_order_fills: coof,
                ..Props::default()
            };
            let ran = run(props.clone(), &bars(), script);
            assert_eq!(ran.broker.trades.len(), 1, "calc_on_order_fills={coof}");
            let again = replay(props, &bars(), &ran.tape);
            assert_eq!(again, ran, "calc_on_order_fills={coof}");
            let json = serde_json::to_string(&ran.tape).unwrap();
            assert_eq!(serde_json::from_str::<Tape>(&json).unwrap(), ran.tape);
        }
    }

    /// Checks that each fill group gets its own stage.
    #[test]
    fn fill_groups_are_numbered() {
        let props = Props {
            calc_on_order_fills: true,
            ..Props::default()
        };
        let mut stages = Vec::new();
        run(props, &bars(), |ctx| {
            stages.push((ctx.index(), ctx.stage()));
            script(ctx);
        });
        assert_eq!(
            &stages[..3],
            [(0, Stage::Close), (1, Stage::Fill(0)), (1, Stage::Close)]
        );
    }
}
