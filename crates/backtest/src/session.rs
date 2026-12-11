// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! A backtest driven one bar at a time by a host that owns its bar loop.
//!
//! [`crate::run`] calls the script itself; the script SDKs can't hand it a
//! closure, because their own loop runs the script (a Wasm guest's
//! `on_bar`, a Python worker's). A [`Session`] turns the same loop inside
//! out: the host starts each bar with [`Session::begin_bar`], asks
//! [`Session::next_stage`] where the script runs next, runs it, sends its
//! commands with [`Session::send`], and repeats until `next_stage` returns
//! `None`. [`crate::run`] and [`crate::replay`] drive a `Session` too, so
//! every host fills orders through the same steps and records the same
//! [`Tape`].
//!
//! ```text
//! for each bar i:
//!     session.begin_bar(i, &input)
//!     while let Some(stage) = session.next_stage():
//!         run the script; session.send(command) for each call
//! let run = session.finish()
//! ```

use crate::bar::{Bar, BarInput};
use crate::broker::Broker;
use crate::props::Props;
use crate::run::{Run, Stage, Step, Tape};
use crate::strategy::Command;

/// Where the walk of the current bar stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// With `calc_on_order_fills`: the next fill group to look for.
    Fills(u32),
    /// The closing calculation comes next.
    Close,
    /// The closing calculation ran; the bar closes on the next call.
    Closing,
    /// No bar is open.
    Idle,
}

/// A broker, its tape and the bar being walked.
#[derive(Clone, Debug)]
pub struct Session {
    /// The broker.
    broker: Broker,
    /// Every command sent so far, by execution.
    tape: Tape,
    /// The bar being walked, its index and the phase of the walk.
    bar: Option<(usize, Bar)>,
    /// Where the walk stands.
    phase: Phase,
    /// The stage the script runs at now, between `next_stage` calls.
    stage: Option<Stage>,
    /// Commands the current execution sent.
    commands: Vec<Command>,
}

impl Session {
    /// Returns a session with a flat broker of `props`.
    pub fn new(props: Props) -> Self {
        Self {
            broker: Broker::new(props),
            tape: Tape::default(),
            bar: None,
            phase: Phase::Idle,
            stage: None,
            commands: Vec::new(),
        }
    }

    /// Returns the broker as it stands; change it only through
    /// [`Session::send`], so the tape stays complete.
    pub fn broker(&self) -> &Broker {
        &self.broker
    }

    /// Returns the commands recorded so far (the execution in progress
    /// is added when it ends).
    pub fn tape(&self) -> &Tape {
        &self.tape
    }

    /// Returns where the script runs now, or `None` between executions.
    pub fn stage(&self) -> Option<Stage> {
        self.stage
    }

    /// Returns the index of the bar being walked, or of the last bar.
    pub fn bar_index(&self) -> Option<usize> {
        self.bar.map(|(index, _)| index)
    }

    /// Starts bar `index` of `input`: sets its currency rate, starts a new
    /// session when it opens one, and fills what was ordered before it (at
    /// the open and along the path, or up to the first fill group with
    /// `calc_on_order_fills`). A bar still open is finished first.
    pub fn begin_bar(&mut self, index: usize, input: &BarInput) {
        while self.phase != Phase::Idle {
            self.next_stage();
        }
        self.broker.set_fx_rate(input.fx_rate);
        if input.new_session {
            self.broker.new_day();
        }
        let intrabar: &[Bar] = if self.broker.props.use_bar_magnifier {
            &input.intrabar
        } else {
            &[]
        };
        if self.broker.props.calc_on_order_fills {
            self.broker
                .begin_fill_bar_magnified(index, &input.bar, intrabar);
            self.phase = Phase::Fills(0);
        } else {
            self.broker.open_bar_magnified(index, &input.bar, intrabar);
            self.phase = Phase::Close;
        }
        self.bar = Some((index, input.bar));
    }

    /// Ends the execution in progress, if any, and returns where the script
    /// runs next on this bar: after a group of fills, then at the close.
    /// Returns `None` once the bar has closed (its close fills done and its
    /// equity recorded), and when no bar was begun.
    pub fn next_stage(&mut self) -> Option<Stage> {
        self.end_execution();
        let (_, bar) = self.bar?;
        let stage = match self.phase {
            Phase::Fills(group) => {
                if self.broker.next_bar_fill_group() {
                    self.phase = Phase::Fills(group + 1);
                    Stage::Fill(group)
                } else {
                    self.phase = Phase::Closing;
                    Stage::Close
                }
            }
            Phase::Close => {
                self.phase = Phase::Closing;
                Stage::Close
            }
            Phase::Closing => {
                if self.broker.props.calc_on_order_fills {
                    // Orders filled at the close show on the next bar.
                    self.broker.begin_close_fills();
                    while self.broker.next_bar_fill_group() {}
                    self.broker.finish_fill_bar(&bar);
                } else {
                    self.broker.close_bar(&bar);
                }
                self.phase = Phase::Idle;
                return None;
            }
            Phase::Idle => return None,
        };
        self.stage = Some(stage);
        Some(stage)
    }

    /// Applies `command` and records it for the execution in progress.
    /// Outside an execution (before the first `next_stage` of a bar, or
    /// after it returned `None`) the command is ignored, because a replay
    /// could not place it.
    pub fn send(&mut self, command: Command) {
        if self.stage.is_none() {
            return;
        }
        self.broker.apply(&command);
        self.commands.push(command);
    }

    /// Records the commands of the execution in progress on the tape.
    fn end_execution(&mut self) {
        let Some(stage) = self.stage.take() else {
            return;
        };
        if self.commands.is_empty() {
            return;
        }
        let bar = self.bar.map_or(0, |(index, _)| index);
        self.tape.steps.push(Step {
            bar,
            stage,
            commands: std::mem::take(&mut self.commands),
        });
    }

    /// Finishes the bar in progress and returns the broker and the tape.
    pub fn finish(mut self) -> Run {
        while self.phase != Phase::Idle {
            self.next_stage();
        }
        self.end_execution();
        Run {
            broker: self.broker,
            tape: self.tape,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order::Direction;
    use crate::strategy::{CloseAllArgs, EntryArgs};

    /// Returns flat-ish bars rising by one.
    fn bars() -> Vec<BarInput> {
        (0..4)
            .map(|i| {
                let price = 100.0 + f64::from(i);
                BarInput::from(Bar::new(
                    i64::from(i) * 60_000,
                    price,
                    price + 1.0,
                    price - 1.0,
                    price + 0.5,
                    1.0,
                ))
            })
            .collect()
    }

    /// Checks that a session the host drives fills and records like `run`.
    #[test]
    fn a_driven_session_matches_run() {
        let script = |index: usize, broker: &Broker| -> Vec<Command> {
            match index {
                0 => vec![Command::Entry(EntryArgs::new("L", Direction::Long))],
                2 if broker.position_size() > 0.0 => {
                    vec![Command::CloseAll(CloseAllArgs::default())]
                }
                _ => Vec::new(),
            }
        };
        let ran = crate::run(Props::default(), &bars(), |ctx| {
            for command in script(ctx.index(), ctx.broker()) {
                ctx.send(command);
            }
        });
        let mut session = Session::new(Props::default());
        for (index, input) in bars().iter().enumerate() {
            session.send(Command::CancelAll);
            session.begin_bar(index, input);
            while let Some(stage) = session.next_stage() {
                assert_eq!(stage, Stage::Close);
                for command in script(index, session.broker()) {
                    session.send(command);
                }
            }
        }
        let driven = session.finish();
        assert_eq!(driven, ran);
        assert_eq!(driven.broker.trades.len(), 1);
        assert_eq!(driven.tape.steps.len(), 2);
    }

    /// Checks that a bar left open is finished by the next bar and by
    /// `finish`.
    #[test]
    fn open_bars_are_finished() {
        let mut session = Session::new(Props::default());
        let bars = bars();
        session.begin_bar(0, &bars[0]);
        assert_eq!(session.next_stage(), Some(Stage::Close));
        session.send(Command::Entry(EntryArgs::new("L", Direction::Long)));
        session.begin_bar(1, &bars[1]);
        assert_eq!(session.broker().position_size(), 1.0);
        let run = session.finish();
        assert_eq!(run.broker.equity.len(), 2);
        assert_eq!(run.tape.steps.len(), 1);
    }
}
