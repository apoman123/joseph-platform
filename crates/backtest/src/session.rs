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
//! A live host drives the forming bar the same way — the host's intrabar
//! feed for `calc_on_every_tick`: [`Session::begin_forming`] and
//! [`Session::update_forming`] walk each snapshot of the bar, resuming the
//! broker's walk from the previous one ([`Broker::resume_fill_bar`]) so
//! orders fill once and only on what is new, and running the script on
//! every update when the strategy declares `calc_on_every_tick`. A
//! forming bar's executions are live-bar calculations: the tape — the
//! replayable record of a backtest over closed bars — holds none of them,
//! and the bar commits when a confirmed update closes it.
//!
//! ```text
//! for each bar i:
//!     session.begin_bar(i, &input)
//!     while let Some(stage) = session.next_stage():
//!         run the script; session.send(command) for each call
//! let run = session.finish()
//! ```
//!
//! A forming bar replaces `begin_bar` with the snapshots:
//!
//! ```text
//! session.begin_forming(i, &first_snapshot)
//! while let Some(stage) = session.next_stage():
//!     run the script; session.send(command) for each call
//! for each later snapshot:
//!     session.update_forming(&snapshot, confirmed)
//!     while let Some(stage) = session.next_stage():
//!         run the script; session.send(command) for each call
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

/// The host's intrabar feed of one forming bar: the committed broker the
/// bar walks from, the last update kept for resuming the walk, the bar's
/// index, and whether the update being walked confirms it.
#[derive(Clone, Debug)]
struct Forming {
    /// The broker after the last confirmed bar; every update starts from
    /// a clone of it, as a live host's does.
    committed: Broker,
    /// The last update's broker and snapshot, so the walk resumes from
    /// what that update saw.
    last: Option<(Broker, Bar)>,
    /// The forming bar's index.
    index: usize,
    /// Whether the walk being set up confirms the bar.
    confirmed: bool,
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
    /// The forming bar's state, when a live host is feeding one.
    forming: Option<Forming>,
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
            forming: None,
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
    /// `calc_on_order_fills`). A bar still open is finished first; a
    /// forming bar left unconfirmed is abandoned at its last snapshot.
    pub fn begin_bar(&mut self, index: usize, input: &BarInput) {
        while self.phase != Phase::Idle {
            self.next_stage();
        }
        self.forming = None;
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

    /// Starts the forming bar `index` on the host's first snapshot
    /// `input` — the host's intrabar feed for `calc_on_every_tick`. The
    /// bar walks its path so orders fill, but the script runs on it only
    /// with `calc_on_every_tick`, and the bar does not close: a forming
    /// bar's executions are live-bar calculations the tape holds none of.
    /// A bar still open is finished first, and one forming bar replaced
    /// by another is abandoned at its last snapshot.
    pub fn begin_forming(&mut self, index: usize, input: &BarInput) {
        while self.phase != Phase::Idle {
            self.next_stage();
        }
        self.forming = Some(Forming {
            committed: self.broker.clone(),
            last: None,
            index,
            confirmed: false,
        });
        self.broker.set_fx_rate(input.fx_rate);
        if input.new_session {
            self.broker.new_day();
        }
        self.walk_forming(input);
    }

    /// Feeds the next snapshot of the forming bar, `input`: the working
    /// broker restarts from the committed one, and when the strategy
    /// declared `calc_on_every_tick` or `calc_on_order_fills` and the
    /// snapshot is the same bar as the last update, the walk resumes from
    /// that update ([`Broker::resume_fill_bar`]), so orders fill once and
    /// only on what is new. `confirmed` closes the bar: the confirmed
    /// update runs the closing calculation like a historical bar and
    /// commits it; without either live property the script does not run
    /// on the update, and the bar's orders are as if it ran once, at the
    /// close. Returns without doing anything when no forming bar is open
    /// (`begin_forming` first).
    pub fn update_forming(&mut self, input: &BarInput, confirmed: bool) {
        while self.phase != Phase::Idle {
            self.next_stage();
        }
        let Some(forming) = self.forming.as_mut() else {
            return;
        };
        self.broker.clone_from(&forming.committed);
        let carries = self.broker.props.calc_on_every_tick || self.broker.props.calc_on_order_fills;
        if let Some((last, previous)) = forming.last.take().filter(|_| carries)
            && previous.time_ms == input.bar.time_ms
        {
            self.broker.resume_fill_bar(&last, &previous, &input.bar);
        }
        self.broker.set_fx_rate(input.fx_rate);
        forming.confirmed = confirmed;
        self.walk_forming(input);
    }

    /// Sets up one forming update's walk of `input`'s snapshot, as the
    /// Pine engine walks a forming bar: a fill-group walk when
    /// `calc_on_order_fills` is set or a resume started one, the standard
    /// path otherwise; the closing calculation when the update confirms
    /// or `calc_on_every_tick` runs the script, an eager close otherwise.
    fn walk_forming(&mut self, input: &BarInput) {
        let Some(index) = self.forming.as_ref().map(|forming| forming.index) else {
            return;
        };
        let confirmed = self
            .forming
            .as_ref()
            .is_some_and(|forming| forming.confirmed);
        let ordinary = confirmed || self.broker.props.calc_on_every_tick;
        let intrabar: &[Bar] = if self.broker.props.use_bar_magnifier {
            &input.intrabar
        } else {
            &[]
        };
        self.bar = Some((index, input.bar));
        if self.broker.props.calc_on_order_fills || self.broker.fill_bar_started() {
            if !self.broker.fill_bar_started() {
                // A resumed walk carries its cursor; a fresh one starts here.
                self.broker
                    .begin_fill_bar_magnified(index, &input.bar, intrabar);
            }
            if self.broker.props.calc_on_order_fills {
                self.phase = Phase::Fills(0);
            } else {
                // Resumed without `calc_on_order_fills` only with
                // `calc_on_every_tick`, so the walk advances to the
                // update's end without running the script between groups,
                // and the closing calculation follows.
                while self.broker.next_bar_fill_group() {}
                self.phase = Phase::Close;
            }
        } else {
            self.broker.open_bar_magnified(index, &input.bar, intrabar);
            if ordinary {
                self.phase = Phase::Close;
            } else {
                self.broker.close_bar(&input.bar);
                self.end_forming_update();
            }
        }
    }

    /// Records the end of a forming update's walk: the confirmed bar
    /// commits — the broker holds it, and the tape records no more of
    /// the bar — and an unconfirmed one is kept for the next update's
    /// resume.
    fn end_forming_update(&mut self) {
        if self.forming.as_ref().is_some_and(|f| f.confirmed) {
            self.forming = None;
        } else if let (Some(forming), Some((_, bar))) = (self.forming.as_mut(), self.bar) {
            forming.last = Some((self.broker.clone(), bar));
        }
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
                if self.broker.props.calc_on_order_fills || self.broker.fill_bar_started() {
                    // Orders filled at the close show on the next bar.
                    self.broker.begin_close_fills();
                    while self.broker.next_bar_fill_group() {}
                    self.broker.finish_fill_bar(&bar);
                } else {
                    self.broker.close_bar(&bar);
                }
                if self.forming.is_some() {
                    self.end_forming_update();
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

    /// Records the commands of the execution in progress on the tape. A
    /// forming bar's executions are live-bar calculations: they apply to
    /// the broker, but the tape — the replayable record of a backtest
    /// over closed bars — holds none of them.
    fn end_execution(&mut self) {
        let Some(stage) = self.stage.take() else {
            return;
        };
        if self.forming.is_some() {
            self.commands.clear();
            return;
        }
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
