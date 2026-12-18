// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Drives a script over a series as Pine's execution model says: each closed
//! bar is stepped once into the committed state; the forming bar is stepped
//! on a copy of it, recomputed on every tick and thrown away, keeping only
//! what `varip` keeps.
//!
//! Ported from OpenTern `crates/series/src/study.rs` (`Instance`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: the runner is
//! specific to [`PineStudy`] (no `dyn Study` and no downcasts), session
//! starts come from the script's own time zone, the external and built-in
//! study modes are gone, and each step tells the script whether it is the
//! first run of its bar, so `barstate.isnew` is false on later ticks.

use crate::bar::{Bar, Timeframe};
use crate::calendar::local_day;
use crate::drawings::Drawings;
use crate::run::{Alert, LogEntry, PineStudy};
use crate::study::{Ctx, InputKind, Inputs, Links, Output, parse_link};
use crate::{Error, Request, Script};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A script running on one series.
#[derive(Clone)]
pub struct Instance {
    /// The compiled script.
    script: Script,
    /// Input values, normalized against the declaration.
    inputs: Inputs,
    /// Output columns, one entry per bar.
    out: Output,
    /// What the script has drawn after the latest bar, if anything.
    drawings: Option<Arc<Drawings>>,
    /// The state after the last closed bar.
    committed: PineStudy,
    /// The state after the forming bar (thrown away on the next update).
    forming: Option<PineStudy>,
    /// The newest bar's confirmed state, kept apart in case its data is revised.
    last_closed: Option<(Bar, PineStudy)>,
    /// How many bars there were on the last update.
    seen: usize,
    /// How many there were when the script started.
    loaded: usize,
    /// Bars stepped into `committed`.
    done: usize,
    /// Other studies' plots the linked inputs read.
    links: Links,
    /// Simulation start (epoch ms): order commands on bars starting before
    /// this are dropped as indicator warmup. Kept on the instance because
    /// `recompute_until` rebuilds the committed study (and its broker).
    sim_start_ms: Option<i64>,
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance")
            .field("script", &self.script)
            .field("done", &self.done)
            .field("seen", &self.seen)
            .finish_non_exhaustive()
    }
}

impl Instance {
    /// Returns a runner for `script` with `inputs` (normalized against its
    /// declaration).
    pub fn new(script: Script, inputs: &Inputs) -> Instance {
        let inputs = inputs.normalized(script.meta());
        let committed = script.study(&inputs);
        Instance {
            out: Output::for_meta(script.meta()),
            script,
            inputs,
            drawings: None,
            committed,
            forming: None,
            last_closed: None,
            seen: 0,
            loaded: 0,
            done: 0,
            links: Vec::new(),
            sim_start_ms: None,
        }
    }

    /// Returns the compiled script.
    pub fn script(&self) -> &Script {
        &self.script
    }

    /// Returns the normalized input values.
    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    /// Sets the simulation start: order commands on bars starting before
    /// `ms` are dropped as indicator warmup, matching TradingView's
    /// backtest date range. Stored on the instance so it survives the
    /// committed-study rebuild inside `recompute_until`.
    pub fn set_sim_start(&mut self, ms: i64) {
        self.sim_start_ms = Some(ms);
        self.committed.set_sim_start(ms);
    }

    /// Returns the output columns, one entry per bar.
    pub fn output(&self) -> &Output {
        &self.out
    }

    /// Returns the drawings after the latest bar, forming bar included.
    pub fn drawings(&self) -> Option<&Arc<Drawings>> {
        self.drawings.as_ref()
    }

    /// Returns the state after the last closed bar.
    pub fn committed(&self) -> &PineStudy {
        &self.committed
    }

    /// Returns the state after the latest run, the forming bar included.
    pub fn latest(&self) -> &PineStudy {
        self.last_closed
            .as_ref()
            .map(|(_, s)| s)
            .or(self.forming.as_ref())
            .unwrap_or(&self.committed)
    }

    /// Returns the runtime error that stopped the script, if any.
    pub fn error(&self) -> Option<&Error> {
        self.latest().error()
    }

    /// Returns the `log.*` entries of the latest run, oldest first.
    pub fn logs(&self) -> &[LogEntry] {
        self.latest().logs()
    }

    /// Returns the alerts of the latest run, oldest first.
    pub fn alerts(&self) -> &[Alert] {
        self.latest().alerts()
    }

    /// Returns a strategy's broker after the latest run, the forming bar
    /// included; `None` for an indicator.
    pub fn broker(&self) -> Option<&joseph_backtest::Broker> {
        self.latest().broker()
    }

    /// Returns a strategy's Strategy Report after the latest run on `bars`
    /// (the series last passed to [`Instance::update`]) at interval `tf`;
    /// `None` for an indicator.
    pub fn report(&self, bars: &[Bar], tf: Timeframe) -> Option<crate::strategy::StrategyReport> {
        self.latest().report(bars, tf)
    }

    /// Like [`Instance::report`], but compares the run against the
    /// benchmark symbol `benchmark` (the host fetches its closes and
    /// aligns them with `bars`); the report's benchmark analytics come
    /// from it.
    pub fn report_with(
        &self,
        bars: &[Bar],
        tf: Timeframe,
        benchmark: Option<&joseph_backtest::BenchmarkContext>,
    ) -> Option<crate::strategy::StrategyReport> {
        self.latest().report_with(bars, tf, benchmark)
    }

    /// Returns the series `request.*` asked for that the host had not
    /// loaded; load them and recompute.
    pub fn wanted(&self) -> Vec<Request> {
        self.latest().wanted()
    }

    /// Returns whether the newest bar has been confirmed.
    pub fn last_is_closed(&self) -> bool {
        self.last_closed.is_some()
    }

    /// Returns the linked `input.source`s: (input id, study uid, plot index).
    pub fn linked_inputs(&self) -> Vec<(String, u64, usize)> {
        self.script
            .meta()
            .inputs
            .iter()
            .filter(|i| matches!(i.kind, InputKind::Source))
            .filter_map(|i| {
                let (uid, plot) = parse_link(self.inputs.text(&i.id))?;
                Some((i.id.clone(), uid, plot))
            })
            .collect()
    }

    /// Sets the plots the linked inputs read, before a run.
    pub fn set_links(&mut self, links: Links) {
        self.links = links;
    }

    /// Returns the price and colour of each `hline` whose inputs move it.
    pub fn levels(&self) -> Vec<(f64, Option<u32>)> {
        self.committed.levels()
    }

    /// Returns the same script with new `inputs`, not yet run.
    pub fn with_inputs(&self, inputs: &Inputs) -> Instance {
        Instance::new(self.script.clone(), inputs)
    }

    /// Recomputes the whole series `bars` at interval `tf`; the newest bar is
    /// forming when `forming` is set.
    pub fn recompute(&mut self, bars: &[Bar], tf: Timeframe, forming: bool) {
        self.recompute_until(bars, tf, forming, &AtomicBool::new(false));
    }

    /// As [`Instance::recompute`], giving up when `stop` is set (checked
    /// before every bar). Returns whether it finished.
    pub fn recompute_until(
        &mut self,
        bars: &[Bar],
        tf: Timeframe,
        forming: bool,
        stop: &AtomicBool,
    ) -> bool {
        self.committed = self.script.study(&self.inputs);
        if let Some(ms) = self.sim_start_ms {
            self.committed.set_sim_start(ms);
        }
        self.forming = None;
        self.last_closed = None;
        self.done = 0;
        self.seen = 0;
        self.loaded = bars.len() + usize::from(!forming && !bars.is_empty());
        self.out = Output::for_meta(self.script.meta());
        self.update_until(bars, tf, forming, Some(stop))
    }

    /// Catches up after new bars arrived or the newest bar changed: every
    /// bar but the last is final and stepped once; the last is stepped on a
    /// copy, kept as forming when `last_forming` is set.
    pub fn update(&mut self, bars: &[Bar], tf: Timeframe, last_forming: bool) {
        self.update_until(bars, tf, last_forming, None);
    }

    /// Steps `bars` as [`Instance::update`] does, checking `stop`.
    fn update_until(
        &mut self,
        bars: &[Bar],
        tf: Timeframe,
        last_forming: bool,
        stop: Option<&AtomicBool>,
    ) -> bool {
        let n = bars.len();
        self.out.resize(n);
        if n == 0 {
            return true;
        }
        if self.loaded == 0 {
            self.loaded = n + usize::from(!last_forming);
        }
        let tz = self.committed.time_zone().clone();
        let new_session = |i: usize| {
            !tf.is_intraday()
                || i == 0
                || local_day(bars[i].time, &tz) != local_day(bars[i - 1].time, &tz)
        };
        let links = std::mem::take(&mut self.links);
        while self.done < n - 1 {
            let i = self.done;
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                self.links = links;
                return false;
            }
            if i + 1 == self.seen
                && let Some((bar, state)) = self.last_closed.take()
                && bar == bars[i]
            {
                self.committed = state;
                self.done += 1;
                continue;
            }
            // The bar that was forming has closed or its final snapshot changed.
            let mut first_tick = true;
            if i + 1 == self.seen
                && let Some(last) = self.forming.as_ref()
            {
                self.committed.carry_bar(last, &bars[i]);
                first_tick = false;
            }
            let c = Ctx {
                bar: &bars[i],
                index: i,
                new_session: new_session(i),
                tf,
                forming: false,
                first_tick,
                count: n,
                last_time: bars[n - 1].time,
                loaded: self.loaded,
                links: &links,
                bars,
            };
            if let Some(o) = self.committed.step(&c) {
                self.out.write(i, &o);
            }
            self.done += 1;
        }
        let mut last = self.committed.clone();
        let mut first_tick = true;
        if self.seen == n
            && let Some(previous) = self.forming.as_ref()
        {
            last.carry_bar(previous, &bars[n - 1]);
            first_tick = false;
        } else {
            self.forming = None;
        }
        self.seen = n;
        let c = Ctx {
            bar: &bars[n - 1],
            index: n - 1,
            new_session: new_session(n - 1),
            tf,
            forming: last_forming,
            first_tick,
            count: n,
            last_time: bars[n - 1].time,
            loaded: self.loaded,
            links: &links,
            bars,
        };
        if let Some(o) = last.step(&c) {
            self.out.write(n - 1, &o);
        }
        self.links = links;
        let d = last.drawings();
        self.drawings = (!d.is_empty()).then(|| Arc::new(d));
        if last_forming {
            self.last_closed = None;
            self.forming = Some(last);
        } else {
            self.last_closed = Some((bars[n - 1], last));
        }
        true
    }

    /// Keeps the outputs aligned when `older` bars arrived in front of the
    /// ones the script ran on, or, with `None`, discards them (different
    /// bars; `n` is the new count) until the next run.
    pub fn realign(&mut self, older: Option<usize>, n: usize) {
        match older {
            Some(k) if k > 0 => {
                self.out.prepend(k);
                if let Some(d) = &self.drawings {
                    let mut d = (**d).clone();
                    d.shift_bars(k as i64);
                    self.drawings = Some(Arc::new(d));
                }
            }
            Some(_) => {}
            None => {
                *self = self.with_inputs(&self.inputs.clone());
                self.out.resize(n);
            }
        }
    }
}
