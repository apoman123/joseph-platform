// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Runs a compiled script bar by bar. Every series variable lives in a
//! frame slot; slots that are read with `[n]` keep a ring of past values,
//! pushed once at the end of each bar in which the slot was set (so a
//! function's locals only grow history on bars where it was called, as in
//! Pine). The whole state is `Clone`, which is how the forming bar is
//! computed and rolled back.
//!
//! Ported from OpenTern `crates/pine/src/run.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: strategies drive
//! `joseph-backtest`'s broker (`PineStudy::strategy_bar`, `fill_bar`), with
//! currency rates and bar-magnifier bars from the host and
//! `calc_on_every_history_tick`;
//! OpenTern's market tables are replaced by the host's `SessionCalendar`;
//! logs are structured; the loop limit adds a per-bar time budget;
//! `barstate.isnew` follows the first tick; `varip` objects survive ticks.

use crate::compile::{Bin, Block, Conv, E, Field, Func, Layout, MethodCand, Program, S, This};
use crate::heap::{Drawings, Heap, Obj};

/// `chart.point` is a built-in object type with these fields.
pub(crate) const CHART_POINT: u16 = u16::MAX - 1;
/// The field names of `chart.point`, in field order.
pub(crate) const CHART_POINT_FIELDS: [&str; 3] = ["index", "time", "price"];
use crate::bar::{Bar, Timeframe, Unit};
use crate::calendar::{DAY, SessionCalendar, date_of, days_to, local_day_in, midnight, session_on};
pub(crate) use crate::calendar::{close_in, day_of, local_day, open_in};
use crate::natives::{self, NatDef, Ta};
use crate::study::{Ctx, Inputs};
use crate::value::{self, V};
use crate::{Env, Error};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;

/// The most times one bar may run for order fills before the script stops.
const MAX_FILL_EXECUTIONS: usize = 10_000;

/// Returns the runtime error for reading `k` bars back from a series that
/// keeps `cap` bars of history.
fn beyond_buffer(k: usize, cap: usize) -> Stop {
    Stop::Err(format!(
        "The requested historical offset ({k}) is beyond the historical buffer's limit ({cap}). \
         Raise it with max_bars_back = N in the declaration, or max_bars_back(variable, N)."
    ))
}

/// A colour that draws nothing (alpha 0; never 0, which means "palette").
pub const INVISIBLE: u32 = 0xFFFF_FF00;

/// What an `input.source` reads: a field of the bar, or another indicator's
/// plot on the chart (the input is linked; see `crate::study::link_key`).
#[derive(Clone, Debug)]
pub(crate) enum Src {
    /// A field of the bar (`close`, `hl2`, …).
    Field(Field),
    /// Linked: the values come with each bar (`Ctx::links`), by input id.
    Link(Arc<str>),
}

/// A bounded history: the newest `cap` values pushed, oldest dropped first.
#[derive(Clone, Debug)]
pub(crate) struct Ring<T> {
    /// The values, oldest first.
    buf: VecDeque<T>,
    /// The most values kept (at least 1).
    cap: usize,
}

impl<T: Clone> Ring<T> {
    /// Returns an empty ring that keeps at most `cap` values (at least 1).
    pub fn new(cap: usize) -> Ring<T> {
        Ring {
            buf: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    /// Pushes `x` as the newest value, dropping the oldest when the ring is full.
    pub fn push(&mut self, x: T) {
        if self.buf.len() == self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(x);
    }

    /// `k` = 0 is the newest.
    pub fn get(&self, k: usize) -> Option<&T> {
        let n = self.buf.len();
        (k < n).then(|| &self.buf[n - 1 - k])
    }

    /// Returns the value `k` pushes ago for writing; `k` = 0 is the newest.
    pub fn get_mut(&mut self, k: usize) -> Option<&mut T> {
        let n = self.buf.len();
        (k < n).then(|| &mut self.buf[n - 1 - k])
    }

    /// Returns the values, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.buf.iter()
    }
}

/// The slots of the main script or of one user-function call site.
#[derive(Clone, Debug)]
pub(crate) struct Frame {
    /// Each slot's current value.
    pub v: Vec<V>,
    /// Each slot's past values, for the slots read with `[n]`; `None` for the others.
    pub hist: Vec<Option<Ring<V>>>,
    /// The bar number each slot was last set on.
    pub touched: Vec<u32>,
    /// Whether each `var`/`varip` slot has run its initialiser.
    pub inited: Vec<bool>,
    /// The state of each `ta.*` (stateful built-in) call site.
    pub st: Vec<Option<Ta>>,
    /// The frame of each user-function call site, made on its first call.
    pub calls: Vec<Option<Box<Frame>>>,
    /// The state of each `request.*` call site.
    pub secs: Vec<crate::natives::Contexts>,
}

impl Frame {
    /// Returns an empty frame with the slots, states and call sites of layout `l`.
    pub fn new(l: &Layout) -> Frame {
        Frame {
            v: vec![V::Na; l.slots],
            hist: l
                .hist
                .iter()
                .map(|&h| (h > 0).then(|| Ring::new(h)))
                .collect(),
            touched: vec![0; l.slots],
            inited: vec![false; l.slots],
            st: vec![None; l.states],
            calls: vec![None; l.calls.len()],
            secs: vec![Default::default(); l.secs],
        }
    }

    /// Returns slot `slot`'s value `k` bars ago: `na` before the series has
    /// that many bars, and a runtime error when `k` is beyond the history
    /// kept for it (TradingView's "historical buffer's limit").
    fn hist(&self, slot: u16, k: usize) -> R<V> {
        if k == 0 {
            return Ok(self.v[slot as usize].clone());
        }
        match &self.hist[slot as usize] {
            Some(r) if k <= r.cap => Ok(r.get(k - 1).cloned().unwrap_or(V::Na)),
            Some(r) => Err(beyond_buffer(k, r.cap)),
            None => Err(beyond_buffer(k, 0)),
        }
    }

    /// Takes over the `varip` values `from`, another run of the same bar,
    /// left. Arrays, maps, matrices and objects they hold are copied from
    /// that run's heap `old` into `heap` (`copied` maps old handles to new
    /// ones), so they survive realtime ticks as scalars do.
    fn carry(
        &mut self,
        from: &Frame,
        l: &Layout,
        funcs: &[Func],
        heap: &mut Heap,
        old: &Heap,
        copied: &mut std::collections::HashMap<u32, u32>,
    ) {
        for &s in &l.varips {
            let s = s as usize;
            if from.inited[s] {
                self.v[s] = heap.import(old, &from.v[s], copied);
                self.inited[s] = true;
            }
        }
        for (k, c) in from.calls.iter().enumerate() {
            let Some(c) = c else { continue };
            let l = &funcs[l.calls[k] as usize].layout;
            if l.varips.is_empty() && l.calls.is_empty() {
                continue;
            }
            self.calls[k]
                .get_or_insert_with(|| Box::new(Frame::new(l)))
                .carry(c, l, funcs, heap, old, copied);
        }
    }

    /// Pushes this bar's values into the histories (recursively for the
    /// call sites that ran).
    pub fn commit(&mut self, l: &Layout, funcs: &[Func], bar: u32) {
        for (i, h) in self.hist.iter_mut().enumerate() {
            if let Some(r) = h
                && self.touched[i] == bar
            {
                r.push(self.v[i].clone());
            }
        }
        for (k, c) in self.calls.iter_mut().enumerate() {
            if let Some(c) = c {
                c.commit(&funcs[l.calls[k] as usize].layout, funcs, bar);
            }
        }
    }

    /// A copy without the histories, which change only when a bar is
    /// committed, so a recalculation can take them back from the frame.
    fn snapshot(&self) -> Frame {
        Frame {
            v: self.v.clone(),
            hist: Vec::new(),
            touched: self.touched.clone(),
            inited: self.inited.clone(),
            st: self.st.clone(),
            calls: self
                .calls
                .iter()
                .map(|c| c.as_ref().map(|c| Box::new(c.snapshot())))
                .collect(),
            secs: self.secs.clone(),
        }
    }

    /// Moves the histories of `from`, the same frame later in the bar, into
    /// a [`Frame::snapshot`].
    fn take_hist(&mut self, from: &mut Frame, l: &Layout, funcs: &[Func]) {
        self.hist = std::mem::take(&mut from.hist);
        for (site, c) in self.calls.iter_mut().enumerate() {
            if let Some(c) = c {
                let layout = &funcs[l.calls[site] as usize].layout;
                match from.calls.get_mut(site).and_then(|f| f.as_deref_mut()) {
                    Some(f) => c.take_hist(f, layout, funcs),
                    // A frame never goes away during a bar; if one did, its
                    // histories had nothing committed.
                    None => c.take_hist(&mut Frame::new(layout), layout, funcs),
                }
            }
        }
    }

    /// Takes back the `varip` slots of `previous`, the last execution of this bar, for layout `l`
    /// (recursively through `funcs`), and pushes the handles they hold onto `roots`.
    fn retain_varip(&mut self, previous: &Frame, l: &Layout, funcs: &[Func], roots: &mut Vec<u32>) {
        for &slot in &l.varips {
            let i = slot as usize;
            self.v[i] = previous.v[i].clone();
            self.inited[i] = previous.inited[i];
            // Set on an execution that was rolled back, it still goes into
            // the history (TradingView, conditional_state oracle).
            self.touched[i] = previous.touched[i];
            if let V::Ref(id) = self.v[i] {
                roots.push(id);
            }
        }
        for (site, prior) in previous.calls.iter().enumerate() {
            if let Some(prior) = prior {
                let layout = &funcs[l.calls[site] as usize].layout;
                self.calls[site]
                    .get_or_insert_with(|| Box::new(Frame::new(layout)))
                    .retain_varip(prior, layout, funcs, roots);
            }
        }
    }

    /// Pushes onto `out` every heap handle the frame reaches: slots, histories, call sites,
    /// requests and built-in states.
    pub fn refs(&self, out: &mut Vec<u32>) {
        /// Pushes onto `out` the heap handle `v` holds, and those inside a tuple `v`.
        fn walk(v: &V, out: &mut Vec<u32>) {
            match v {
                V::Ref(r) => out.push(*r),
                V::Tuple(t) => t.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        self.v.iter().for_each(|v| walk(v, out));
        for r in self.hist.iter().flatten() {
            r.iter().for_each(|v| walk(v, out));
        }
        for c in self.calls.iter().flatten() {
            c.refs(out);
        }
        for s in &self.secs {
            s.refs(out);
        }
        for t in self.st.iter().flatten() {
            t.refs(out);
        }
    }
}

/// This bar's outputs.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutBuf {
    /// Each plot slot's value (NaN for `na`).
    pub vals: Vec<f64>,
    /// Each plot slot's colour as an index into its palette.
    pub cols: Vec<u8>,
    /// Each plot slot's colour as RGBA when it isn't in the palette; 0 when the palette is used.
    pub raw: Vec<u32>,
    /// Each plot slot's extra colours: text colour, or a candle's wick and border colours.
    pub auxiliary: Vec<[u32; 2]>,
    /// Each fill's colour as an index into its palette.
    pub fill_cols: Vec<u8>,
    /// Each fill's colour as RGBA when it isn't in the palette; 0 when the palette is used.
    pub fill_raw: Vec<u32>,
}

impl OutBuf {
    /// Clears every output to `na` and the default colours before a bar runs.
    fn reset(&mut self) {
        self.vals.fill(f64::NAN);
        self.cols.fill(0);
        self.raw.fill(0);
        self.auxiliary.fill([0; 2]);
        self.fill_cols.fill(0);
        self.fill_raw.fill(0);
    }
}

/// Returns colour `value` as RGBA, or [`INVISIBLE`] for `na` and the palette colour 0.
fn auxiliary_color(value: &V) -> u32 {
    value
        .color()
        .filter(|color| *color != 0)
        .unwrap_or(INVISIBLE)
}

/// An `alert()` call or a triggered `alertcondition`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Alert {
    /// Bar index.
    pub bar: usize,
    /// Bar open time in UTC epoch milliseconds.
    pub time: i64,
    /// The message, placeholders filled in.
    pub message: String,
    /// The `alertcondition` title, empty for `alert()`.
    pub title: String,
    /// "all", "once_per_bar" or "once_per_bar_close".
    pub freq: String,
    /// Raised on a forming bar (a realtime tick) rather than a closed one.
    pub forming: bool,
    /// What raised it.
    #[serde(default)]
    pub kind: AlertKind,
}

/// What raised an [`Alert`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    /// An `alert()` call.
    #[default]
    Alert,
    /// A triggered `alertcondition`.
    Condition,
    /// A strategy order fill (`alert_message`, `//@strategy_alert_message`).
    OrderFill,
}

/// The level of a `log.*` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// `log.info`.
    Info,
    /// `log.warning`.
    Warning,
    /// `log.error`.
    Error,
    /// A note from the engine itself.
    Note,
}

/// One `log.*` entry.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LogEntry {
    /// Level.
    pub level: LogLevel,
    /// Bar index the entry was written on.
    pub bar: usize,
    /// That bar's open time in UTC epoch milliseconds.
    pub time: i64,
    /// Source line of the `log.*` call; 0 for engine notes.
    pub line: usize,
    /// The formatted message.
    pub message: String,
    /// Written on a forming bar (a realtime tick).
    pub forming: bool,
}

/// Everything a running script holds besides its frames.
#[derive(Clone, Debug)]
pub(crate) struct G {
    /// The host environment: symbol, limits, libraries and calendar.
    pub env: Arc<Env>,
    /// The time zone `time` functions use by default (the exchange's, else UTC).
    pub tz: jiff::tz::TimeZone,
    /// The Pine version the script declares (5 or 6).
    pub version: u8,
    /// The bars seen so far, newest first, as many as the script reads back.
    pub bars: Ring<Bar>,
    /// The current bar's index (`bar_index`).
    pub index: usize,
    /// The number of bars run, which marks when a slot was last set.
    pub bar_no: u32,
    /// The number of bars in the series (`last_bar_index + 1`).
    pub count: usize,
    /// Bars when the script started (see `Ctx::loaded`).
    pub loaded: usize,
    /// Whether the current bar is still forming (a realtime tick).
    pub forming: bool,
    /// Whether the current bar opens a new trading day (`session.isfirstbar`).
    pub new_session: bool,
    /// The interval of the bars being run (a request's own while one runs).
    pub tf: Timeframe,
    /// The script's arrays, maps, objects and drawings.
    pub heap: Heap,
    /// The current bar's plot outputs.
    pub out: OutBuf,
    /// The source line of the statement running now.
    pub line: u32,
    /// The column of the statement running now (0 when unknown).
    pub col: u32,
    /// Loop iterations counted on the current bar, against the iteration cap.
    pub ops: u64,
    /// The `log.*` entries written so far.
    pub logs: Vec<LogEntry>,
    /// The alerts raised so far.
    pub alerts: Vec<Alert>,
    /// This bar's `alertcondition`s, before their text is written.
    pub pending_alerts: Vec<(usize, Alert)>,
    /// The number of user-defined types in the program.
    pub ntypes: usize,
    /// Each user-defined type's field names (`sort_field` by name).
    pub udt_fields: Arc<[Vec<String>]>,
    /// The bar index and the `alert()` call sites (line, column) that
    /// fired on it with `alert.freq_once_per_bar`, carried across ticks.
    pub alerts_fired: (usize, Vec<(u32, u32)>),
    /// The chart's last bar (`last_bar_time`).
    pub last_time: i64,
    /// The chart's first bar (the default `chart.left_visible_bar_time`).
    pub first_time: i64,
    /// The chart's interval (`tf` is a request's own while one runs).
    pub main_tf: Timeframe,
    /// The finished bars before this one, kept when the script makes
    /// requests.
    pub all: Arc<Vec<Bar>>,
    /// Whether to keep every finished bar in `all`, because the script makes requests.
    pub keep_all: bool,
    /// Inside a request: nothing is drawn, ordered, logged or alerted.
    pub quiet: bool,
    /// Other indicators' plots the linked `input.source`s read, and the
    /// chart bar they're read at (from the `Ctx` of the bar being run).
    pub links: crate::study::Links,
    /// The chart bar index the linked sources are read at.
    pub link_at: usize,
    /// How many requests are running inside each other (a request whose
    /// prelude or post calls a function holding another one nests them).
    pub sec_nest: usize,
    /// The feeds (symbol as written, timeframe) the requests actually read:
    /// a feed's refresh only has to step the charts that read it.
    pub feeds_read: Vec<(String, Timeframe)>,
    /// The local day of the newest bar, and the day's first bar's time.
    pub day: (i64, i64),
    /// Series `request.security` asked for that aren't loaded yet.
    pub wanted: Vec<(String, Timeframe)>,
    /// The chart symbol's exchange calendar (for when bars really open and
    /// close); `None` trades around the clock.
    pub cal: Option<Arc<dyn SessionCalendar>>,
    /// The first run of this bar (`barstate.isnew`).
    pub first_tick: bool,
    /// When this bar started running, for the per-bar time budget.
    pub started: Option<std::time::Instant>,
    /// The chart's whole series, kept only when a request may look ahead.
    pub series: Arc<[Bar]>,
    /// A strategy's broker and alert bookkeeping; `None` for indicators.
    pub strategy: Option<Box<natives::Strategy>>,
}

impl G {
    /// Returns the state for a script of Pine `version` in `env` that keeps `bar_hist` bars of
    /// history.
    pub fn new(env: Arc<Env>, version: u8, bar_hist: usize) -> G {
        let tz = jiff::tz::TimeZone::get(&env.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
        let cal = env.calendar.clone();
        G {
            env,
            tz,
            version,
            bars: Ring::new(bar_hist),
            index: 0,
            bar_no: 0,
            count: 0,
            loaded: 0,
            forming: false,
            new_session: false,
            tf: Timeframe::new(1, Unit::Day),
            heap: Heap::default(),
            out: OutBuf::default(),
            line: 0,
            col: 0,
            ops: 0,
            logs: Vec::new(),
            alerts: Vec::new(),
            pending_alerts: Vec::new(),
            ntypes: 0,
            udt_fields: Arc::default(),
            alerts_fired: (usize::MAX, Vec::new()),
            last_time: 0,
            first_time: 0,
            main_tf: Timeframe::new(1, Unit::Day),
            all: Arc::default(),
            keep_all: false,
            quiet: false,
            links: Vec::new(),
            link_at: 0,
            sec_nest: 0,
            feeds_read: Vec::new(),
            day: (i64::MIN, 0),
            wanted: Vec::new(),
            cal,
            first_tick: true,
            started: None,
            series: Arc::from(Vec::new()),
            strategy: None,
        }
    }

    /// For folding constants at compile time.
    pub fn scratch(env: Arc<Env>, version: u8) -> G {
        G::new(env, version, 1)
    }

    /// Returns the current bar, or a bar of `na` values before the first one.
    pub fn bar(&self) -> Bar {
        self.bars.get(0).copied().unwrap_or(Bar {
            time: 0,
            open: f64::NAN,
            high: f64::NAN,
            low: f64::NAN,
            close: f64::NAN,
            volume: f64::NAN,
        })
    }

    /// Records a log entry at `level` with `message`.
    pub fn log(&mut self, level: LogLevel, message: String) {
        if self.logs.len() >= self.env.limits.max_log_lines.max(1) {
            self.logs.remove(0);
        }
        let entry = LogEntry {
            level,
            bar: self.index,
            time: self.bar().time,
            line: self.line as usize,
            message,
            forming: self.forming,
        };
        self.logs.push(entry);
    }

    /// Records `alert`, dropping the oldest past the limit.
    pub fn push_alert(&mut self, alert: Alert) {
        if self.alerts.len() >= self.env.limits.max_alerts.max(1) {
            self.alerts.remove(0);
        }
        self.alerts.push(alert);
    }

    /// Returns the calendar as a reference.
    pub fn cal(&self) -> Option<&dyn SessionCalendar> {
        self.cal.as_deref()
    }

    /// When the bar stamped `t` really opens. Daily and longer bars are
    /// stamped at 00:00 UTC of their local date; a script sees their
    /// session's open, as on TradingView.
    pub fn open_time(&self, t: i64) -> i64 {
        open_in(self.tf, t, &self.tz, self.cal())
    }

    /// When the bar stamped `t` really closes.
    pub fn close_time(&self, t: i64) -> i64 {
        close_in(self.tf, t, &self.tz, self.cal())
    }

    /// The newest bar's open time.
    pub fn now(&self) -> i64 {
        self.open_time(self.bar().time)
    }

    /// Which `tf` bar the bar stamped `t` is part of: the stamp that bar
    /// has. Intraday bars are counted from the day's first (a session's
    /// open, or midnight), as the chart's own are.
    pub fn bucket(&self, tf: Timeframe, t: i64) -> i64 {
        let day = day_of(self.tf, t, &self.tz);
        if !tf.is_intraday() {
            return calendar_bucket(day, tf);
        }
        if !self.tf.is_intraday() {
            return self.open_time(t);
        }
        let ms = tf.millis().unwrap_or(60_000).max(1);
        let anchor = self.anchor(day);
        anchor + (t - anchor).div_euclid(ms) * ms
    }

    /// Whether an intraday bar is in regular trading hours (always, for
    /// markets without set ones).
    pub fn in_hours(&self, t: i64) -> bool {
        match session_on(self.cal(), local_day_in(self.cal(), t)) {
            Some((open, close)) => {
                // A bar that's under way at the open counts.
                t < close && t + self.tf.millis().unwrap_or(0) > open
            }
            None => true,
        }
    }

    /// Where a local day's intraday bars are counted from.
    fn anchor(&self, day: i64) -> i64 {
        let first = (self.day.0 == day).then_some(self.day.1);
        let open = session_on(self.cal(), day).map(|(o, _)| o);
        match (open, first) {
            (Some(o), Some(f)) => o.min(f),
            (Some(o), None) => o,
            _ => midnight(day, &self.tz),
        }
    }
}

/// The stamp of the daily-or-longer bar a local date falls in (as the
/// chart's own are grouped; see `opentern_data::resample`).
pub(crate) fn calendar_bucket(day: i64, tf: Timeframe) -> i64 {
    let n = tf.count.max(1) as i64;
    match tf.unit {
        Unit::Week => {
            // 1970-01-01 was a Thursday; weeks start on Monday.
            let monday = day - (day + 3).rem_euclid(7);
            let week = (monday + 3).div_euclid(7);
            (week.div_euclid(n) * n * 7 - 3) * DAY
        }
        Unit::Month => {
            let d = date_of(day);
            let m = (d.year() as i64 * 12 + d.month() as i64 - 1).div_euclid(n) * n;
            let first = jiff::civil::date(m.div_euclid(12) as i16, (m.rem_euclid(12) + 1) as i8, 1);
            days_to(first) * DAY
        }
        _ => day.div_euclid(n) * n * DAY,
    }
}

/// Returns bar field `f` of bar `b`, whose index is `index`, using `g` for its open and close
/// times; `na` for the empty bar.
pub(crate) fn field(b: &Bar, f: Field, index: i64, g: &G) -> V {
    if b.time == 0 && b.open.is_nan() {
        return V::Na;
    }
    match f {
        Field::Open => V::Float(b.open),
        Field::High => V::Float(b.high),
        Field::Low => V::Float(b.low),
        Field::Close => V::Float(b.close),
        Field::Volume => V::Float(b.volume),
        Field::Hl2 => V::Float((b.high + b.low) / 2.0),
        Field::Hlc3 => V::Float((b.high + b.low + b.close) / 3.0),
        Field::Ohlc4 => V::Float((b.open + b.high + b.low + b.close) / 4.0),
        Field::Hlcc4 => V::Float((b.high + b.low + b.close + b.close) / 4.0),
        Field::Time => V::Int(g.open_time(b.time)),
        Field::TimeClose => V::Int(g.close_time(b.time)),
        Field::BarIndex => V::Int(index),
    }
}

/// Parses colour `s` as `#RRGGBB` (opaque) or `#RRGGBBAA` into RGBA.
pub(crate) fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok().map(value::opaque),
        8 => u32::from_str_radix(h, 16).ok(),
        _ => None,
    }
}

/// Returns the negation of number `v`, or `na` for anything else.
pub(crate) fn neg(v: &V) -> V {
    match v {
        V::Int(i) => V::Int(i.wrapping_neg()),
        V::Float(f) => V::Float(-f),
        _ => V::Na,
    }
}

/// Applies binary operator `op` to `a` and `b` with Pine's rules for `na`, ints, strings and
/// division by zero.
pub(crate) fn binary(op: Bin, a: &V, b: &V) -> V {
    if let (V::Display(a), V::Display(b)) = (a, b) {
        return match op {
            Bin::Add => V::Display(a.union(*b)),
            Bin::Sub => V::Display(a.without(*b)),
            Bin::Eq => V::Bool(a == b),
            Bin::Ne => V::Bool(a != b),
            _ => V::Na,
        };
    }
    match op {
        Bin::Eq => V::Bool(a.equals(b)),
        // IEEE semantics, as Pine's runtime: `na != x` is true.
        Bin::Ne => V::Bool(match (a, b) {
            (V::Na, _) | (_, V::Na) => true,
            _ => !a.equals(b),
        }),
        Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge => {
            if let (V::Str(x), V::Str(y)) = (a, b) {
                let o = x.cmp(y);
                return V::Bool(match op {
                    Bin::Lt => o.is_lt(),
                    Bin::Le => o.is_le(),
                    Bin::Gt => o.is_gt(),
                    _ => o.is_ge(),
                });
            }
            if let (V::Int(x), V::Int(y)) = (a, b) {
                return V::Bool(match op {
                    Bin::Lt => x < y,
                    Bin::Le => x <= y,
                    Bin::Gt => x > y,
                    _ => x >= y,
                });
            }
            let (x, y) = (a.f(), b.f());
            V::Bool(match op {
                Bin::Lt => x < y,
                Bin::Le => x <= y,
                Bin::Gt => x > y,
                _ => x >= y,
            })
        }
        Bin::Add if matches!(a, V::Str(_)) || matches!(b, V::Str(_)) => {
            let s = |v: &V| match v {
                V::Str(s) => s.to_string(),
                V::Na => "NaN".into(),
                other => value::fmt_num(other.f()),
            };
            V::str(s(a) + &s(b))
        }
        _ => {
            if a.is_na() || b.is_na() {
                return V::Na;
            }
            if let (V::Int(x), V::Int(y)) = (a, b) {
                return match op {
                    Bin::Add => V::Int(x.wrapping_add(*y)),
                    Bin::Sub => V::Int(x.wrapping_sub(*y)),
                    Bin::Mul => V::Int(x.wrapping_mul(*y)),
                    Bin::Div => {
                        if *y == 0 {
                            V::Na
                        } else {
                            V::Float(*x as f64 / *y as f64)
                        }
                    }
                    Bin::Mod => {
                        if *y == 0 {
                            V::Na
                        } else {
                            V::Int(x.wrapping_rem(*y))
                        }
                    }
                    _ => V::Na,
                };
            }
            let (x, y) = (a.f(), b.f());
            V::Float(match op {
                Bin::Add => x + y,
                Bin::Sub => x - y,
                Bin::Mul => x * y,
                Bin::Div => {
                    if y == 0.0 {
                        f64::NAN
                    } else {
                        x / y
                    }
                }
                Bin::Mod => {
                    if y == 0.0 {
                        f64::NAN
                    } else {
                        x % y
                    }
                }
                _ => f64::NAN,
            })
        }
    }
}

/// Why evaluation stopped early.
#[derive(Debug)]
pub(crate) enum Stop {
    /// A runtime error with its message.
    Err(String),
    /// A `break` leaving the innermost loop.
    Break,
    /// A `continue` going to the innermost loop's next iteration.
    Continue,
}

impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Err(s)
    }
}

/// The result of evaluating a node: a value, or why evaluation stopped.
type R<T> = Result<T, Stop>;

/// Call arguments, without a heap allocation for the usual few.
pub(crate) type Args = smallvec::SmallVec<[V; 6]>;

/// One step's evaluator.
pub(crate) struct X<'a> {
    /// The compiled program.
    pub p: &'a Program,
    /// The input values, by input index.
    pub inputs: &'a [V],
    /// What each `input.source` reads, by input index.
    pub srcs: &'a [Src],
    /// The running script's state besides its frames.
    pub g: &'a mut G,
}

/// Text that doubles in a loop would outgrow memory.
fn sized(v: V) -> R<V> {
    match &v {
        V::Str(s) if s.len() > 1_000_000 => Err(Stop::Err(
            "This text is over a million characters long.".into(),
        )),
        _ => Ok(v),
    }
}

/// A history offset; a `na` one reads `na`.
fn index_of(v: &V) -> R<Option<usize>> {
    match v.i() {
        Some(k) if k >= 0 => Ok(Some(k as usize)),
        Some(_) => Err(Stop::Err("History offsets can't be negative.".into())),
        None => Ok(None),
    }
}

impl X<'_> {
    /// Evaluates expression `e` in frame `f`, with `root` as the main script's frame when `f`
    /// is a function's.
    pub fn eval(&mut self, e: &E, f: &mut Frame, root: Option<&Frame>) -> R<V> {
        Ok(match e {
            E::K(v) => v.clone(),
            E::L(s) => f.v[*s as usize].clone(),
            E::G(s) => root.map(|r| r.v[*s as usize].clone()).unwrap_or_default(),
            E::Bar(fld) => {
                let b = self.g.bar();
                field(&b, *fld, self.g.index as i64, self.g)
            }
            E::In(i) => self.inputs[*i as usize].clone(),
            E::InSrc(i) => self.src_value(*i, 0)?,
            E::Neg(x) => neg(&self.eval(x, f, root)?),
            E::Not(x) => V::Bool(!self.eval(x, f, root)?.truthy()),
            E::Bin(op, a, b) => {
                // Constants are compared in place (no clone of strings).
                let v = match (&**a, &**b) {
                    (a, E::K(kb)) => binary(*op, &self.eval(a, f, root)?, kb),
                    (E::K(ka), b) => binary(*op, ka, &self.eval(b, f, root)?),
                    (a, b) => {
                        let a = self.eval(a, f, root)?;
                        binary(*op, &a, &self.eval(b, f, root)?)
                    }
                };
                return sized(v);
            }
            E::And(a, b, lazy) => {
                let x = self.eval(a, f, root)?.truthy();
                if *lazy && !x {
                    return Ok(V::Bool(false));
                }
                let y = self.eval(b, f, root)?.truthy();
                V::Bool(x && y)
            }
            E::Or(a, b, lazy) => {
                let x = self.eval(a, f, root)?.truthy();
                if *lazy && x {
                    return Ok(V::Bool(true));
                }
                let y = self.eval(b, f, root)?.truthy();
                V::Bool(x || y)
            }
            E::Tern(c, a, b) => {
                if self.eval(c, f, root)?.truthy() {
                    self.eval(a, f, root)?
                } else {
                    self.eval(b, f, root)?
                }
            }
            E::Call { f: fid, site, args } => self.eval_call(*fid, *site, args, f, root)?,
            E::Nat { f: def, args, site } => self.eval_nat(def, args, *site, f, root)?,
            e => return self.eval_rest(e, f, root),
        })
    }

    /// The less common expressions, so `eval`'s stack frame stays small.
    #[inline(never)]
    fn eval_rest(&mut self, e: &E, f: &mut Frame, root: Option<&Frame>) -> R<V> {
        Ok(match e {
            E::LH(s, i) => {
                let Some(k) = index_of(&self.eval(i, f, root)?)? else {
                    return Ok(V::Na);
                };
                let h = f.hist(*s, k)?;
                self.never_na_bool(&f.v[*s as usize], h)
            }
            E::GH(s, i) => {
                let Some(k) = index_of(&self.eval(i, f, root)?)? else {
                    return Ok(V::Na);
                };
                match root {
                    Some(r) => {
                        let h = r.hist(*s, k)?;
                        self.never_na_bool(&r.v[*s as usize], h)
                    }
                    None => V::Na,
                }
            }
            E::BarH(fld, i) => {
                let Some(k) = index_of(&self.eval(i, f, root)?)? else {
                    return Ok(V::Na);
                };
                self.bar_back(*fld, k)?
            }
            E::InSrcH(i, k) => {
                let Some(k) = index_of(&self.eval(k, f, root)?)? else {
                    return Ok(V::Na);
                };
                self.src_value(*i, k)?
            }
            E::If(branches, otherwise) => {
                for (c, b) in branches {
                    if self.eval(c, f, root)?.truthy() {
                        return self.exec(b, f, root);
                    }
                }
                match otherwise {
                    Some(b) => self.exec(b, f, root)?,
                    None => V::Na,
                }
            }
            E::Switch(subject, cases) => {
                let subj = match subject {
                    Some(s) => Some(self.eval(s, f, root)?),
                    None => None,
                };
                for (c, b) in cases {
                    let hit = match (c, &subj) {
                        (None, _) => true,
                        (Some(E::K(k)), Some(s)) => k.same(s),
                        (Some(c), Some(s)) => self.eval(c, f, root)?.same(s),
                        (Some(c), None) => self.eval(c, f, root)?.truthy(),
                    };
                    if hit {
                        return self.exec(b, f, root);
                    }
                }
                V::Na
            }
            E::Tuple(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for a in items {
                    vals.push(self.eval(a, f, root)?);
                }
                V::Tuple(vals.into())
            }
            E::HistOf { slot, val, idx } => {
                let v = self.eval(val, f, root)?;
                let s = *slot as usize;
                f.v[s] = v;
                f.touched[s] = self.g.bar_no;
                let Some(k) = index_of(&self.eval(idx, f, root)?)? else {
                    return Ok(V::Na);
                };
                let h = f.hist(*slot, k)?;
                self.never_na_bool(&f.v[s], h)
            }
            E::Get(obj, name) => {
                let o = self.eval(obj, f, root)?;
                self.get_field(&o, name)?
            }
            E::New(ty, vals) => {
                let mut fields = Vec::with_capacity(vals.len());
                let ftypes = self
                    .p
                    .types
                    .get(*ty as usize)
                    .map(|t| &t.ftypes[..])
                    .unwrap_or(&[]);
                for (k, a) in vals.iter().enumerate() {
                    let v = self.eval(a, f, root)?;
                    // v6: a bool field is never na; it starts false.
                    let bool_field = ftypes.get(k).and_then(|t| t.as_deref()) == Some("bool");
                    fields.push(if bool_field && v.is_na() && self.g.version >= 6 {
                        V::Bool(false)
                    } else {
                        v
                    });
                }
                V::Ref(self.g.heap.alloc(Obj::Udt { ty: *ty, fields }))
            }
            E::Method { recv, args, site } => self.eval_method(
                (&site.name, &site.native),
                recv,
                args,
                &site.names,
                (&site.user, site.hint.as_deref()),
                f,
                root,
            )?,
            E::Security(sec) => natives::security(self, sec, f, root)?,
            E::Loop(s) => self.stmt(s, f, root)?,
            e => return self.eval(e, f, root),
        })
    }

    // The call arms live outside `eval` so its stack frame stays small
    // (it recurses for every node).

    /// Evaluates `args` and calls user function `fid` at call site `site` of frame `f`.
    #[inline(never)]
    fn eval_call(
        &mut self,
        fid: u16,
        site: u16,
        args: &[E],
        f: &mut Frame,
        root: Option<&Frame>,
    ) -> R<V> {
        let mut vals = Args::new();
        for a in args {
            vals.push(self.eval(a, f, root)?);
        }
        self.call_user(fid, site, vals, f, root)
    }

    /// Evaluates `args` and calls built-in `def`, with the state of call site `site` in frame `f`
    /// (`u16::MAX` for none).
    #[inline(never)]
    fn eval_nat(
        &mut self,
        def: &NatDef,
        args: &[E],
        site: u16,
        f: &mut Frame,
        root: Option<&Frame>,
    ) -> R<V> {
        let mut vals = Args::new();
        for a in args {
            vals.push(self.eval(a, f, root)?);
        }
        if self.g.quiet && def.effect {
            return Ok(V::Na);
        }
        let mut none = None;
        let st = if site == u16::MAX {
            &mut none
        } else {
            &mut f.st[site as usize]
        };
        // A window whose length is a series.
        if def.window && vals.len() > def.params.len() {
            return Ok(natives::replay(def, self.g, &vals, st)?);
        }
        sized(natives::call(def, self.g, &vals, st)?)
    }

    /// Evaluates receiver `recv` and `args` and calls method `dispatch` with argument `names`,
    /// trying the `user` methods first.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn eval_method(
        &mut self,
        dispatch: (&str, &natives::NativeMethods),
        recv: &E,
        args: &[E],
        names: &[Option<Arc<str>>],
        user: (&[MethodCand], Option<&str>),
        f: &mut Frame,
        root: Option<&Frame>,
    ) -> R<V> {
        let r = self.eval(recv, f, root)?;
        let mut vals = Args::new();
        vals.push(r);
        for a in args {
            vals.push(self.eval(a, f, root)?);
        }
        self.method(dispatch, vals, names, user, f, root)
    }
}

/// A method's arguments in parameter order (`args::bind`): the receiver,
/// then positional ones, then named ones in their slots; `None` where
/// nothing was passed.
fn order_args(
    fname: &str,
    params: &[&str],
    vals: Args,
    names: &[Option<Arc<str>>],
) -> R<Vec<Option<V>>> {
    let mut it = vals.into_iter();
    let recv = it.next().map(|v| (None, v));
    let rest = it.zip(names).map(|(v, n)| (n.as_deref(), v));
    crate::args::bind(fname, params, recv.into_iter().chain(rest)).map_err(Stop::Err)
}

impl X<'_> {
    /// An `input.source` `k` bars back: a bar field, or a linked
    /// indicator's plot.
    fn src_value(&self, i: u16, k: usize) -> R<V> {
        match self.srcs[i as usize].clone() {
            Src::Field(fld) if k == 0 => {
                let b = self.g.bar();
                Ok(field(&b, fld, self.g.index as i64, self.g))
            }
            Src::Field(fld) => self.bar_back(fld, k),
            Src::Link(id) => {
                // The plot has this chart's bars; a request runs on others.
                if self.g.quiet {
                    return Err(Stop::Err(
                        "request.security() can't read another indicator's plot: it has this chart's bars only.".into(),
                    ));
                }
                let v = self
                    .g
                    .links
                    .iter()
                    .find(|(key, _)| key.as_str() == AsRef::<str>::as_ref(&id))
                    .and_then(|(_, series)| series.get(self.g.link_at.checked_sub(k)?).copied())
                    .unwrap_or(f64::NAN);
                Ok(if v.is_finite() { V::Float(v) } else { V::Na })
            }
        }
    }

    /// Returns history value `h` of a series whose value now is `now`; in
    /// v6 a bool series is never `na`, so missing history is `false`.
    fn never_na_bool(&self, now: &V, h: V) -> V {
        match (now, &h) {
            (V::Bool(_), V::Na) if self.g.version >= 6 => V::Bool(false),
            _ => h,
        }
    }

    /// Returns bar field `fld` `k` bars ago, `na` before the series has that many bars, or an
    /// error beyond the bar history kept.
    fn bar_back(&self, fld: Field, k: usize) -> R<V> {
        if k >= self.g.bars.cap {
            return Err(beyond_buffer(k, self.g.bars.cap.saturating_sub(1)));
        }
        Ok(match self.g.bars.get(k) {
            Some(b) => field(b, fld, self.g.index as i64 - k as i64, self.g),
            None => V::Na,
        })
    }

    /// The position of field `name` in an object of user type `ty`.
    pub fn field_index(&self, ty: u16, name: &str) -> R<usize> {
        let index = if ty == CHART_POINT {
            CHART_POINT_FIELDS.iter().position(|&f| f == name)
        } else {
            self.p
                .types
                .get(ty as usize)
                .and_then(|t| t.fields.iter().position(|f| f == name))
        };
        index.ok_or_else(|| Stop::Err(format!("This object has no field called \"{name}\".")))
    }

    /// Returns field `name` of object `o`, or an error when `o` is `na` or has no such field.
    pub fn get_field(&self, o: &V, name: &str) -> R<V> {
        match o {
            V::Ref(r) => match self.g.heap.get(*r) {
                Some(Obj::Udt { ty, fields }) => {
                    let k = self.field_index(*ty, name)?;
                    Ok(fields.get(k).cloned().unwrap_or_default())
                }
                _ => Err(Stop::Err("This value has no fields.".into())),
            },
            V::Na => Err(Stop::Err(
                "Can't read a field of an object that is na.".into(),
            )),
            _ => Err(Stop::Err("This value has no fields.".into())),
        }
    }

    /// Calls user function `fid` with arguments `vals` in the frame of call site `site` of `f`,
    /// with `root` as the main script's frame.
    pub fn call_user(
        &mut self,
        fid: u16,
        site: u16,
        vals: Args,
        f: &mut Frame,
        root: Option<&Frame>,
    ) -> R<V> {
        let func = &self.p.funcs[fid as usize];
        let mut child = f.calls[site as usize]
            .take()
            .unwrap_or_else(|| Box::new(Frame::new(&func.layout)));
        let bar = self.g.bar_no;
        for (k, v) in vals.into_iter().enumerate().take(child.v.len()) {
            child.v[k] = v;
            child.touched[k] = bar;
        }
        let saved_line = (self.g.line, self.g.col);
        let r = {
            let globals: &Frame = match root {
                Some(r) => r,
                None => &*f,
            };
            self.exec(&func.body, &mut child, Some(globals))
        };
        f.calls[site as usize] = Some(child);
        // A runtime error keeps the place inside the function that failed.
        if !matches!(r, Err(Stop::Err(_))) {
            (self.g.line, self.g.col) = saved_line;
        }
        match r {
            Ok(v) => Ok(v),
            Err(Stop::Break | Stop::Continue) => Ok(V::Na),
            Err(e) => Err(e),
        }
    }

    /// Calls method `dispatch` on the receiver `vals[0]` with argument `names`: the best-fitting
    /// of the `user` methods, else the built-in for the receiver's family.
    fn method(
        &mut self,
        dispatch: (&str, &natives::NativeMethods),
        mut vals: Args,
        names: &[Option<Arc<str>>],
        user: (&[MethodCand], Option<&str>),
        f: &mut Frame,
        root: Option<&Frame>,
    ) -> R<V> {
        let (name, native) = dispatch;
        // The receiver's type: a user type id, or a built-in family.
        let (tid, family) = match &vals[0] {
            V::Ref(r) => match self.g.heap.get(*r) {
                Some(Obj::Udt { ty, .. }) => (Some(*ty), ""),
                Some(Obj::Array(_) | Obj::Slice { .. }) => (None, "array"),
                Some(Obj::Map(_)) => (None, "map"),
                Some(Obj::Matrix { .. }) => (None, "matrix"),
                Some(Obj::Label(_)) => (None, "label"),
                Some(Obj::Line(_)) => (None, "line"),
                Some(Obj::Box(_)) => (None, "box"),
                Some(Obj::Table(_)) => (None, "table"),
                Some(Obj::Linefill { .. }) => (None, "linefill"),
                Some(Obj::Polyline(_)) => (None, "polyline"),
                None => (None, ""),
            },
            V::Str(_) => (None, "str"),
            V::Color(_) => (None, "color"),
            V::Int(_) | V::Float(_) => (None, "math"),
            _ => (None, ""),
        };
        // A user method for this type: the closest fit.
        let (cands, hint) = user;
        let pick = cands
            .iter()
            .filter_map(|c| Some((self.fits(&c.this, &vals[0], tid, family, hint)?, c)))
            .min_by_key(|(cost, _)| *cost)
            .map(|(_, c)| c);
        if let Some(c) = pick {
            let func = &self.p.funcs[c.f as usize];
            let params: Vec<&str> = func.params.iter().map(|s| s.as_str()).collect();
            let mut out = Vec::new();
            for (k, v) in order_args(name, &params, vals, names)?
                .into_iter()
                .enumerate()
            {
                out.push(match (v, c.defaults.get(k).and_then(|d| d.as_ref())) {
                    (Some(v), _) => v,
                    (None, Some(d)) => self.eval(d, f, root)?,
                    (None, None) => V::default(),
                });
            }
            let vals = out.into_iter().collect();
            return self.call_user(c.f, c.site, vals, f, root);
        }
        // Every user-type object has copy().
        if tid.is_some() && name == "copy" {
            let V::Ref(r) = &vals[0] else { unreachable!() };
            return Ok(self.g.heap.shallow_copy(*r).map(V::Ref).unwrap_or(V::Na));
        }
        if family.is_empty() {
            // A drawing that isn't there: nothing happens, as in Pine.
            if matches!(vals[0], V::Na) && native.accepts_na {
                return Ok(V::Na);
            }
            if matches!(vals[0], V::Na) {
                return Err(Stop::Err(format!(
                    "Can't call {name}() on a value that is na."
                )));
            }
            return Err(Stop::Err(format!(
                "No method called {name}() for this value."
            )));
        }
        match native.for_family(family) {
            Some(def) if self.g.quiet && def.effect => Ok(V::Na),
            Some(def) if !def.state => {
                if def.params != ["*"] {
                    // Which were left out, for drawings (`natives::OMITTED_MASK`).
                    let mut mask = 0i64;
                    if names.iter().all(Option::is_none) {
                        // Positional arguments are already in order. The receiver
                        // is present, and omitted parameters must still read as na.
                        debug_assert_eq!(vals.len(), names.len() + 1);
                        for k in vals.len()..def.params.len() {
                            mask |= 1 << k;
                        }
                        if vals.len() < def.params.len() {
                            vals.resize(def.params.len(), V::Na);
                        }
                    } else {
                        let ordered = order_args(def.name, def.params, vals, names)?;
                        for (k, v) in ordered.iter().enumerate() {
                            if v.is_none() {
                                mask |= 1 << k;
                            }
                        }
                        vals = ordered.into_iter().map(Option::unwrap_or_default).collect();
                    }
                    if natives::OMITTED_MASK.contains(&def.name) {
                        vals.resize(def.params.len(), V::Na);
                        vals.push(V::Int(mask));
                    }
                }
                let mut none = None;
                Ok(natives::call(def, self.g, &vals, &mut none)?)
            }
            _ => Err(Stop::Err(format!(
                "No method called {name}() for {family} values."
            ))),
        }
    }

    /// How well a method for `this` takes a receiver (lower is better), if
    /// it does.
    fn fits(
        &self,
        this: &This,
        v: &V,
        tid: Option<u16>,
        family: &str,
        hint: Option<&str>,
    ) -> Option<u8> {
        let (want, elem) = match this {
            This::Any => return Some(9),
            This::Udt(t) => {
                // A na receiver: what the source says it is.
                let hinted = || {
                    hint.is_some_and(|h| self.p.types.get(*t as usize).is_some_and(|x| x.name == h))
                };
                return match tid {
                    Some(id) => (id == *t).then_some(0),
                    None if matches!(v, V::Na) => Some(if hinted() { 0 } else { 5 }),
                    None => None,
                };
            }
            This::Of(want, elem) => (&**want, elem.as_deref()),
        };
        let kind = |v: &V| match v {
            V::Bool(_) => "bool",
            V::Int(_) => "int",
            V::Float(_) => "float",
            V::Str(_) => "string",
            V::Color(_) => "color",
            _ => "",
        };
        let like = |have: &str, want: &str| match (have, want) {
            (a, b) if a == b => Some(0),
            ("int", "float") => Some(1),
            _ => None,
        };
        match v {
            V::Na => match hint {
                Some(h) if h == want || h.split('<').next() == Some(want) => Some(0),
                Some(h) if h != "na" => like(h, want).map(|c: u8| c + 1),
                _ => Some(5),
            },
            V::Ref(_) if family == want => {
                let (Some(elem), V::Ref(r)) = (elem, v) else {
                    return Some(0);
                };
                if let Some(h) = hint
                    .and_then(|h| h.strip_prefix("array<"))
                    .and_then(|h| h.strip_suffix('>'))
                {
                    return Some(if h == elem { 0 } else { 4 });
                }
                let first = self
                    .g
                    .heap
                    .items(*r)
                    .and_then(|a| a.iter().find(|x| !x.is_na()));
                match first {
                    None => Some(3),
                    Some(x @ V::Ref(id)) => {
                        let _ = x;
                        let name = match self.g.heap.get(*id) {
                            Some(Obj::Udt { ty, .. }) => {
                                self.p.types.get(*ty as usize).map(|t| t.name.as_str())
                            }
                            _ => None,
                        };
                        Some(if name == Some(elem) { 0 } else { 4 })
                    }
                    Some(x) => Some(like(kind(x), elem).unwrap_or(6)),
                }
            }
            V::Ref(_) => None,
            // A float variable can hold a whole number.
            v => like(kind(v), want).or((hint == Some("int") && want == "float").then_some(1)),
        }
    }

    /// Sets slot `slot` of frame `f` to `v` and marks it set on this bar.
    fn set(&mut self, f: &mut Frame, slot: u16, v: V) {
        let s = slot as usize;
        f.v[s] = v;
        f.touched[s] = self.g.bar_no;
    }

    /// Counts one loop iteration against the bar's iteration cap and, every
    /// 1024 iterations, its time budget.
    fn tick(&mut self) -> R<()> {
        self.g.ops += 1;
        let limits = &self.g.env.limits;
        if self.g.ops > limits.max_loop_iterations {
            return Err(Stop::Err(format!(
                "A loop ran more than {} times on one bar. Is it endless?",
                limits.max_loop_iterations
            )));
        }
        if self.g.ops.is_multiple_of(1024)
            && let (Some(budget), Some(started)) = (limits.bar_time_budget, self.g.started)
            && started.elapsed() > budget
        {
            return Err(Stop::Err(format!(
                "The script ran longer than {} ms on one bar. Make its loops shorter.",
                budget.as_millis()
            )));
        }
        Ok(())
    }

    /// Runs a block; its value is the last statement's.
    pub fn exec(&mut self, b: &Block, f: &mut Frame, root: Option<&Frame>) -> R<V> {
        let mut last = V::Na;
        for (at, s) in b {
            self.g.line = at.line;
            self.g.col = at.col;
            last = self.stmt(s, f, root)?;
        }
        Ok(last)
    }

    /// Runs statement `s` in frame `f`, with `root` as the main script's frame, and returns its
    /// value.
    fn stmt(&mut self, s: &S, f: &mut Frame, root: Option<&Frame>) -> R<V> {
        match s {
            S::Let(slot, e) => {
                let v = self.eval(e, f, root)?;
                self.set(f, *slot, v.clone());
                Ok(v)
            }
            S::Var(slot, e) => {
                let i = *slot as usize;
                if !f.inited[i] {
                    let v = self.eval(e, f, root)?;
                    f.v[i] = v;
                    f.inited[i] = true;
                }
                f.touched[i] = self.g.bar_no;
                Ok(f.v[i].clone())
            }
            S::LetTuple(slots, e) => {
                let v = self.eval(e, f, root)?;
                match &v {
                    V::Tuple(items) => {
                        for (k, s) in slots.iter().enumerate() {
                            if let Some(s) = s {
                                self.set(f, *s, items.get(k).cloned().unwrap_or_default());
                            }
                        }
                    }
                    V::Na => {
                        for s in slots.iter().flatten() {
                            self.set(f, *s, V::Na);
                        }
                    }
                    other => {
                        return Err(Stop::Err(format!(
                            "Expected several values on the right (a tuple), got one {}.",
                            other.type_name()
                        )));
                    }
                }
                Ok(v)
            }
            S::Set(slot, op, e) => {
                let v = self.eval(e, f, root)?;
                let nv = match op {
                    None => v,
                    Some(op) => sized(binary(*op, &f.v[*slot as usize], &v))?,
                };
                self.set(f, *slot, nv.clone());
                Ok(nv)
            }
            S::SetField(obj, name, op, e) => {
                let o = self.eval(obj, f, root)?;
                let v = self.eval(e, f, root)?;
                let V::Ref(r) = o else {
                    return Err(Stop::Err(
                        "Can't set a field of an object that is na.".into(),
                    ));
                };
                let ty = match self.g.heap.get(r) {
                    Some(Obj::Udt { ty, .. }) => *ty,
                    _ => return Err(Stop::Err("This value has no fields.".into())),
                };
                let k = self.field_index(ty, name)?;
                match self.g.heap.get_mut(r) {
                    Some(Obj::Udt { fields, .. }) => {
                        if k >= fields.len() {
                            fields.resize(k + 1, V::Na);
                        }
                        let nv = match op {
                            None => v,
                            Some(op) => sized(binary(*op, &fields[k], &v))?,
                        };
                        fields[k] = nv.clone();
                        Ok(nv)
                    }
                    _ => Err(Stop::Err("This value has no fields.".into())),
                }
            }
            S::Expr(e) => self.eval(e, f, root),
            S::For {
                var,
                from,
                to,
                step,
                body,
            } => {
                let a = self.eval(from, f, root)?;
                let mut b = self.eval(to, f, root)?;
                if a.is_na() || b.is_na() {
                    return Ok(V::Na);
                }
                let st = match step {
                    Some(s) => self.eval(s, f, root)?,
                    None => V::Int(1),
                };
                let ints = matches!((&a, &b, &st), (V::Int(_), V::Int(_), V::Int(_)));
                let up = a.f() <= b.f();
                let stepf = st.f().abs();
                if stepf == 0.0 || stepf.is_nan() {
                    return Err(Stop::Err("A for loop's step can't be 0.".into()));
                }
                let mut i = a.f();
                let mut last = V::Na;
                loop {
                    if self.g.version >= 6 && !matches!(to, E::K(_)) && i != a.f() {
                        b = self.eval(to, f, root)?;
                    }
                    let end = b.f();
                    if (up && i > end) || (!up && i < end) || end.is_nan() {
                        break;
                    }
                    self.tick()?;
                    let iv = if ints { V::Int(i as i64) } else { V::Float(i) };
                    self.set(f, *var, iv);
                    match self.exec(body, f, root) {
                        Ok(v) => last = v,
                        Err(Stop::Break) => break,
                        Err(Stop::Continue) => {}
                        Err(e) => return Err(e),
                    }
                    i += if up { stepf } else { -stepf };
                }
                Ok(last)
            }
            S::ForIn {
                idx,
                var,
                over,
                body,
            } => {
                let o = self.eval(over, f, root)?;
                // An array is read as the loop goes: it may change under it.
                if let V::Ref(r) = &o
                    && self.g.heap.items(*r).is_some()
                {
                    let mut last = V::Na;
                    let mut k = 0;
                    loop {
                        let item = self.g.heap.items(*r).and_then(|a| a.get(k).cloned());
                        let Some(v) = item else { break };
                        self.tick()?;
                        if let Some(i) = idx {
                            self.set(f, *i, V::Int(k as i64));
                        }
                        self.set(f, *var, v);
                        match self.exec(body, f, root) {
                            Ok(v) => last = v,
                            Err(Stop::Break) => break,
                            Err(Stop::Continue) => {}
                            Err(e) => return Err(e),
                        }
                        k += 1;
                    }
                    return Ok(last);
                }
                let items: Vec<(V, V)> = match &o {
                    V::Ref(r) => match self.g.heap.get(*r) {
                        Some(Obj::Map(m)) => {
                            m.keys.iter().cloned().zip(m.vals.iter().cloned()).collect()
                        }
                        Some(Obj::Matrix { rows, cols, data }) => {
                            let (rows, cols) = (*rows, *cols);
                            let data = data.clone();
                            (0..rows)
                                .map(|r| {
                                    let row = data[r * cols..(r + 1) * cols].to_vec();
                                    (V::Int(r as i64), V::Ref(self.g.heap.alloc(Obj::Array(row))))
                                })
                                .collect()
                        }
                        _ => {
                            return Err(Stop::Err(
                                "for…in needs an array, a map or a matrix.".into(),
                            ));
                        }
                    },
                    V::Na => Vec::new(),
                    _ => {
                        return Err(Stop::Err(
                            "for…in needs an array, a map or a matrix.".into(),
                        ));
                    }
                };
                let mut last = V::Na;
                for (k, v) in items {
                    self.tick()?;
                    if let Some(i) = idx {
                        self.set(f, *i, k);
                    }
                    self.set(f, *var, v);
                    match self.exec(body, f, root) {
                        Ok(v) => last = v,
                        Err(Stop::Break) => break,
                        Err(Stop::Continue) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(last)
            }
            S::While { cond, body } => {
                let mut last = V::Na;
                while self.eval(cond, f, root)?.truthy() {
                    self.tick()?;
                    match self.exec(body, f, root) {
                        Ok(v) => last = v,
                        Err(Stop::Break) => break,
                        Err(Stop::Continue) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(last)
            }
            S::Break => Err(Stop::Break),
            S::Continue => Err(Stop::Continue),
            S::Plot {
                i,
                val,
                color,
                text_color,
            } => {
                let v = self.eval(val, f, root)?;
                let i = *i as usize;
                self.g.out.vals[i] = v.f();
                if let Some(c) = color {
                    let c = self.eval(c, f, root)?;
                    self.plot_color(i, &c);
                }
                if let Some(c) = text_color {
                    let color = self.eval(c, f, root)?;
                    self.g.out.auxiliary[i][0] = auxiliary_color(&color);
                }
                Ok(V::Na)
            }
            S::ColorPlot { i, color } => {
                let i = *i as usize;
                let c = self.eval(color, f, root)?;
                // `na` or a fully transparent colour paints nothing.
                if c.color().is_some_and(|c| c & 0xFF != 0) {
                    self.g.out.vals[i] = 1.0;
                    self.plot_color(i, &c);
                }
                Ok(V::Na)
            }
            S::Arrow { i, val, up, down } => {
                let x = self.eval(val, f, root)?.f();
                let i = *i as usize;
                if x > 0.0 {
                    self.g.out.vals[i] = x;
                } else if x < 0.0 {
                    self.g.out.vals[i + 1] = x;
                }
                for (i, color) in [(i, up), (i + 1, down)] {
                    if let Some(color) = color {
                        let color = self.eval(color, f, root)?;
                        self.plot_color(i, &color);
                    }
                }
                Ok(V::Na)
            }
            S::Candle {
                i,
                o,
                h,
                l,
                c,
                color,
                wick,
                border,
            } => {
                let i = *i as usize;
                let vals = [
                    self.eval(o, f, root)?,
                    self.eval(h, f, root)?,
                    self.eval(l, f, root)?,
                    self.eval(c, f, root)?,
                ];
                for (k, v) in vals.iter().enumerate() {
                    self.g.out.vals[i + k] = v.f();
                }
                if let Some(c) = color {
                    let c = self.eval(c, f, root)?;
                    self.plot_color(i, &c);
                }
                for (channel, color) in [wick, border].into_iter().enumerate() {
                    if let Some(color) = color {
                        let color = self.eval(color, f, root)?;
                        self.g.out.auxiliary[i][channel] = auxiliary_color(&color);
                    }
                }
                Ok(V::Na)
            }
            S::FillColor { i, color } => {
                let c = self.eval(color, f, root)?;
                let i = *i as usize;
                let pal = &self.p.fills[i].palette;
                match c.color() {
                    Some(c) => match pal.iter().position(|p| *p == c) {
                        Some(k) if k < 256 => self.g.out.fill_cols[i] = k as u8,
                        Some(_) => self.g.out.fill_raw[i] = c,
                        None => self.g.out.fill_raw[i] = if c == 0 { INVISIBLE } else { c },
                    },
                    None => self.g.out.fill_raw[i] = INVISIBLE,
                }
                Ok(V::Na)
            }
            S::Many(v) => {
                for s in v {
                    self.stmt(s, f, root)?;
                }
                Ok(V::Na)
            }
            S::AlertCond { i, cond } => {
                if self.eval(cond, f, root)?.truthy() {
                    let d = &self.p.alertconditions[*i as usize];
                    let b = self.g.bar();
                    let alert = Alert {
                        bar: self.g.index,
                        time: b.time,
                        message: String::new(),
                        title: d.title.clone(),
                        freq: "once_per_bar".into(),
                        forming: self.g.forming,
                        kind: AlertKind::Condition,
                    };
                    self.g.pending_alerts.push((*i as usize, alert));
                }
                Ok(V::Na)
            }
        }
    }

    /// Writes colour `c` for plot slot `i`: as a palette index when it is in the palette, else as
    /// RGBA.
    fn plot_color(&mut self, i: usize, c: &V) {
        let pal = &self.p.plots[i].palette;
        match c.color() {
            Some(c) => match pal.iter().position(|p| *p == c) {
                Some(k) if k < 256 => self.g.out.cols[i] = k as u8,
                Some(_) => self.g.out.raw[i] = c,
                None => self.g.out.raw[i] = if c == 0 { INVISIBLE } else { c },
            },
            None => self.g.out.raw[i] = INVISIBLE,
        }
    }
}

/// Returns the ticks of closed bar `b` before its close, as the broker's
/// path visits them: the open, then the nearer extreme (the high on a
/// tie), then the other one, each as the bar would stand at that tick.
fn path_ticks(b: &Bar) -> [Bar; 3] {
    let high_first = b.high - b.open <= b.open - b.low;
    let open = Bar {
        high: b.open,
        low: b.open,
        close: b.open,
        ..*b
    };
    let nearer = if high_first {
        Bar {
            low: b.open,
            close: b.high,
            ..*b
        }
    } else {
        Bar {
            high: b.open,
            close: b.low,
            ..*b
        }
    };
    let other = Bar {
        close: if high_first { b.low } else { b.high },
        ..*b
    };
    [open, nearer, other]
}

/// A Pine script running on a series.
#[derive(Clone)]
pub struct PineStudy {
    /// The compiled program.
    prog: Arc<Program>,
    /// Input values, in declaration order.
    inputs: Arc<[V]>,
    /// What each `input.source` reads.
    srcs: Arc<[Src]>,
    /// The root frame.
    root: Frame,
    /// The rest of the running state.
    g: G,
    /// The runtime error that stopped the script.
    error: Option<Error>,
    /// `indicator(timeframe = …)`: the bar of it being built.
    higher: Option<Higher>,
}

impl std::fmt::Debug for PineStudy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PineStudy")
            .field("title", &self.prog.title)
            .field("bar", &self.g.index)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// The longer bars an indicator with a `timeframe` runs on.
#[derive(Clone)]
struct Higher {
    /// The longer interval.
    tf: Timeframe,
    /// The longer bar being built.
    bar: Bar,
    /// The bar being built: (stamp, close time).
    open: Option<(i64, i64)>,
    /// The stamp of the last finished bar.
    done: i64,
    /// Longer bars finished.
    count: usize,
    /// The outputs of the last run.
    last: OutBuf,
}

impl PineStudy {
    /// Returns a fresh study of `prog` with `inputs`.
    pub(crate) fn new(prog: Arc<Program>, inputs: &Inputs) -> PineStudy {
        let mut vals = Vec::new();
        let mut srcs = Vec::new();
        for d in &prog.inputs {
            let id = d.spec.id.as_str();
            let v = d.conv.read(id, &d.spec.default, &prog.env, inputs);
            if d.conv == Conv::Source {
                let t = v.as_str().unwrap_or("");
                srcs.push(match Field::by_name(t) {
                    Some(f) => Src::Field(f),
                    None if crate::study::parse_link(t).is_some() => Src::Link(id.into()),
                    None => Src::Field(Field::Close),
                });
            } else {
                srcs.push(Src::Field(Field::Close));
            }
            vals.push(v);
        }
        let mut g = G::new(prog.env.clone(), prog.version, prog.bar_hist);
        g.ntypes = prog.types.len();
        g.udt_fields = prog.types.iter().map(|t| t.fields.clone()).collect();
        g.keep_all = prog.requests;
        g.heap.limits = prog.limits;
        if prog.kind == crate::Kind::Strategy {
            g.strategy = Some(Box::new(natives::Strategy::new(
                &prog.props,
                &prog.env,
                prog.strategy_alert_message.as_deref(),
            )));
        }
        g.out = OutBuf {
            vals: vec![f64::NAN; prog.plots.len()],
            cols: vec![0; prog.plots.len()],
            raw: vec![0; prog.plots.len()],
            auxiliary: vec![[0; 2]; prog.plots.len()],
            fill_cols: vec![0; prog.fills.len()],
            fill_raw: vec![0; prog.fills.len()],
        };
        PineStudy {
            root: Frame::new(&prog.layout),
            prog,
            inputs: vals.into(),
            srcs: srcs.into(),
            g,
            error: None,
            higher: None,
        }
    }

    /// Returns the runtime error that stopped the script, if any.
    pub fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }

    /// Returns the exchange time zone the script runs in.
    pub fn time_zone(&self) -> &jiff::tz::TimeZone {
        &self.g.tz
    }

    /// Returns the script's top-level variables as (name, line), in the
    /// order they are written (for the debugger).
    pub fn variables(&self) -> Vec<(String, usize)> {
        self.prog
            .vars
            .iter()
            .map(|(n, l, _)| (n.clone(), *l))
            .collect()
    }

    /// Returns each top-level variable's value now, as text, in the order of
    /// [`PineStudy::variables`]; a long one is cut short.
    pub fn values(&self) -> Vec<String> {
        /// The longest value text, in characters, before it is cut short.
        const MAX: usize = 120;
        self.prog
            .vars
            .iter()
            .map(|(_, _, slot)| {
                let v = self.root.v.get(*slot as usize).cloned().unwrap_or(V::Na);
                let mut s = match &v {
                    V::Na => "na".to_string(),
                    V::Float(f) if f.is_nan() => "na".to_string(),
                    V::Color(c) => format!("#{c:08X}"),
                    _ => crate::natives::text_of(&self.g, &v, None),
                };
                if s.chars().count() > MAX {
                    s = format!("{}…", s.chars().take(MAX - 1).collect::<String>());
                }
                s
            })
            .collect()
    }

    /// Returns what the script has drawn so far.
    pub fn drawings(&self) -> Drawings {
        self.g.heap.drawings()
    }

    /// Returns the series `request.*` asked for that the host had not
    /// loaded: load them and run the script again.
    pub fn wanted(&self) -> Vec<crate::Request> {
        self.g
            .wanted
            .iter()
            .map(|(symbol, timeframe)| crate::Request {
                symbol: symbol.clone(),
                timeframe: *timeframe,
            })
            .collect()
    }

    /// Returns the series the requests read, so a host only re-runs the
    /// scripts that read a series that changed.
    pub fn read_feeds(&self) -> Vec<crate::Request> {
        self.g
            .feeds_read
            .iter()
            .map(|(symbol, timeframe)| crate::Request {
                symbol: symbol.clone(),
                timeframe: *timeframe,
            })
            .collect()
    }

    /// Returns the `log.*` entries, oldest first.
    pub fn logs(&self) -> &[LogEntry] {
        &self.g.logs
    }

    /// Returns the `alert()`, `alertcondition` and order-fill events,
    /// oldest first.
    pub fn alerts(&self) -> &[Alert] {
        &self.g.alerts
    }

    /// Returns a strategy's broker: its orders, position, trades, fills
    /// and equity so far; `None` for an indicator.
    pub fn broker(&self) -> Option<&joseph_backtest::Broker> {
        self.g.strategy.as_deref().map(|s| &s.broker)
    }

    /// Sets the simulation start: order commands on bars starting before
    /// `ms` are dropped so indicators warm up without trading, matching
    /// TradingView's backtest date range. Risk rules and cancels apply.
    pub fn set_sim_start(&mut self, ms: i64) {
        if let Some(s) = self.g.strategy.as_deref_mut() {
            s.broker.set_sim_start(ms);
        }
    }

    /// Returns a strategy's Strategy Report after running on `bars` (the
    /// series it ran on, oldest first) at interval `tf`, with its fills and
    /// waiting orders; `None` for an indicator.
    pub fn report(&self, bars: &[Bar], tf: Timeframe) -> Option<crate::strategy::StrategyReport> {
        self.report_with(bars, tf, None)
    }

    /// Like [`StudyRun::report`], but compares the run against the
    /// benchmark symbol `benchmark` (the host fetches its closes and
    /// aligns them with `bars`); the report's benchmark analytics come
    /// from it.
    pub fn report_with(
        &self,
        bars: &[Bar],
        tf: Timeframe,
        benchmark: Option<&joseph_backtest::BenchmarkContext>,
    ) -> Option<crate::strategy::StrategyReport> {
        let broker = self.broker()?;
        let inputs = self
            .prog
            .inputs
            .iter()
            .zip(self.inputs.iter())
            .map(|(d, v)| joseph_backtest::InputValue {
                name: d.spec.title.clone(),
                value: natives::text_of(&self.g, v, None),
            })
            .collect();
        let context = joseph_backtest::ReportContext {
            symbol: Some(self.prog.env.tickerid.clone()),
            timeframe: Some(natives::tf_string(tf, self.prog.version)),
            inputs,
            benchmark: benchmark.cloned(),
        };
        let bars: Vec<joseph_backtest::Bar> = bars.iter().map(natives::bt).collect();
        Some(crate::strategy::StrategyReport::new(
            broker, &bars, &context,
        ))
    }

    /// Runs on a whole series `bars` at interval `tf` at once, every bar
    /// final (tests, screeners).
    pub fn run(&mut self, bars: &[Bar], tf: Timeframe) -> crate::study::Output {
        let mut out = crate::study::Output::for_meta(&crate::compile::meta(&self.prog, ""));
        out.resize(bars.len());
        let tz = self.g.tz.clone();
        let sessions = crate::study::sessions(bars, tf, &tz);
        for (i, b) in bars.iter().enumerate() {
            let c = Ctx {
                bar: b,
                index: i,
                new_session: sessions.get(i).copied().unwrap_or(false),
                tf,
                forming: false,
                first_tick: true,
                count: bars.len(),
                last_time: bars.last().map_or(0, |b| b.time),
                // Every bar is closed history here.
                loaded: bars.len() + 1,
                links: &[],
                bars,
            };
            if let Some(o) = self.step(&c) {
                out.write(i, &o);
            }
        }
        out
    }

    /// Returns the longer interval an `indicator(timeframe = …)` runs on
    /// when the chart is at `chart`.
    fn higher_tf(&self, chart: Timeframe) -> Option<Result<Timeframe, String>> {
        let s = self.prog.timeframe.as_deref()?;
        let Some(tf) = natives::parse_tf(s) else {
            return Some(Err(format!("\"{s}\" isn't a timeframe.")));
        };
        if tf == chart {
            return None;
        }
        if natives::approx_ms(tf) < natives::approx_ms(chart) {
            return Some(Err(format!(
                "This script runs on a timeframe of \"{s}\", which is shorter than the chart's."
            )));
        }
        Some(Ok(tf))
    }

    /// Adds the chart bar of `c` to the longer `tf` bar being built, and runs
    /// the script when that one is done (or as it stands, on the forming
    /// bar). Returns whether it ran.
    fn higher_bar(&mut self, c: &Ctx, tf: Timeframe) -> Result<bool, Error> {
        let mut h = self.higher.take().unwrap_or_else(|| Higher {
            tf,
            bar: *c.bar,
            open: None,
            done: i64::MIN,
            count: 0,
            last: self.g.out.clone(),
        });
        let day = day_of(c.tf, c.bar.time, &self.g.tz);
        if day != self.g.day.0 {
            self.g.day = (day, c.bar.time);
        }
        let key = self.g.bucket(tf, c.bar.time);
        let mut ran = false;
        let run = |me: &mut PineStudy, h: &mut Higher, keep: bool| -> Result<(), Error> {
            let (chart, day) = (me.g.tf, me.g.day);
            me.g.tf = h.tf;
            let r = me.bar(h.bar, h.count, true);
            me.g.tf = chart;
            me.g.day = day;
            r?;
            h.last = me.g.out.clone();
            if keep {
                h.count += 1;
                if let Some((k, _)) = h.open.take() {
                    h.done = k;
                }
            }
            Ok(())
        };
        if h.open.is_some_and(|(k, _)| k != key) {
            run(self, &mut h, true)?;
            ran = true;
        }
        if h.open.is_none() && key == h.done {
            self.higher = Some(h);
            return Ok(ran);
        }
        match h.open {
            Some(_) => {
                h.bar.high = h.bar.high.max(c.bar.high);
                h.bar.low = h.bar.low.min(c.bar.low);
                h.bar.close = c.bar.close;
                h.bar.volume += c.bar.volume;
            }
            None => {
                h.bar = Bar {
                    time: key,
                    ..*c.bar
                };
                h.open = Some((key, close_in(tf, key, &self.g.tz, self.g.cal())));
            }
        }
        let done = h
            .open
            .is_some_and(|(_, end)| self.g.close_time(c.bar.time) >= end);
        if done || c.forming {
            // The forming bar runs on a copy of the study, thrown away.
            run(self, &mut h, done)?;
            ran = true;
        }
        self.higher = Some(h);
        Ok(ran)
    }

    /// Runs the script on bar `b` at chart index `index`.
    fn bar(&mut self, b: Bar, index: usize, new_session: bool) -> Result<(), Error> {
        let g = &mut self.g;
        if g.keep_all
            && let Some(prev) = g.bars.get(0).copied()
        {
            Arc::make_mut(&mut g.all).push(prev);
        }
        g.bars.push(b);
        g.index = index;
        g.bar_no += 1;
        g.new_session = new_session;
        g.ops = 0;
        g.started = g
            .env
            .limits
            .bar_time_budget
            .map(|_| std::time::Instant::now());
        let day = day_of(g.tf, b.time, &g.tz);
        if day != g.day.0 {
            g.day = (day, b.time);
        }
        let result = if g.strategy.is_some() {
            self.strategy_bar(b, index, new_session)
        } else {
            self.execute()
        };
        if let Err(e) = result {
            let msg = match e {
                Stop::Err(m) => m,
                Stop::Break | Stop::Continue => "break/continue outside a loop.".into(),
            };
            return Err(Error::at_col(
                self.g.line as usize,
                self.g.col as usize,
                msg,
            ));
        }
        self.root
            .commit(&self.prog.layout, &self.prog.funcs, self.g.bar_no);
        if self.g.heap.wants_gc() {
            self.collect();
        }
        Ok(())
    }

    /// Runs a strategy on bar `b` at index `index` with the broker: the
    /// broker fills at the open and along the path, the script runs on the
    /// close, and the broker closes the bar; or, with `calc_on_order_fills`
    /// and on a forming bar that resumes, in fill groups ([`Self::fill_bar`]).
    /// A strategy that only calculates on the close doesn't run on a
    /// forming bar's ticks, as on TradingView, though its orders fill.
    fn strategy_bar(&mut self, b: Bar, index: usize, new_session: bool) -> R<()> {
        natives::set_rate(&mut self.g, &b)?;
        let intrabar = natives::intrabars(&mut self.g, &b);
        let (forming, first_tick) = (self.g.forming, self.g.first_tick);
        let Some(s) = self.g.strategy.as_deref_mut() else {
            return self.execute();
        };
        if first_tick {
            s.forming_alerted.clear();
        }
        let started = s.broker.fill_bar_started();
        if new_session && !started {
            s.broker.new_day();
        }
        let every = s.every_tick();
        if forming && !every && !started {
            self.g.out.reset();
        }
        if s.broker.props.calc_on_order_fills || started {
            return self.fill_bar(index, &b, &intrabar);
        }
        let bar = natives::bt(&b);
        s.broker.open_bar_magnified(index, &bar, &intrabar);
        natives::fill_alerts(&mut self.g, &self.prog.plots);
        if !forming || every {
            self.execute()?;
        }
        if let Some(s) = self.g.strategy.as_deref_mut() {
            s.broker.close_bar(&bar);
        }
        natives::fill_alerts(&mut self.g, &self.prog.plots);
        Ok(())
    }

    /// Walks bar `b` in fill groups: after each group of fills the script
    /// runs again (`calc_on_order_fills`) from the state the bar began with,
    /// keeping the broker, logs, alerts and `varip` values; then the
    /// closing calculation and the fills at the close. `intrabar` holds the
    /// bar magnifier's lower-timeframe bars.
    fn fill_bar(&mut self, index: usize, b: &Bar, intrabar: &[joseph_backtest::Bar]) -> R<()> {
        let bar = natives::bt(b);
        let forming = self.g.forming;
        let Some(s) = self.g.strategy.as_deref_mut() else {
            return Ok(());
        };
        if !s.broker.fill_bar_started() {
            s.broker.begin_fill_bar_magnified(index, &bar, intrabar);
        }
        let recalc = s.broker.props.calc_on_order_fills;
        let ordinary = !forming || s.every_tick();
        self.g.heap.begin_recalculations();
        // The state the bar began with, saved only on a bar the script can
        // run on more than once: copying it is most of the cost.
        let mut committed: Option<(Frame, Heap)> = None;
        let mut executions = 0;
        let result = self.fill_groups(recalc, ordinary, &bar, &mut committed, &mut executions);
        self.g.heap.end_recalculations();
        result
    }

    /// The loop of [`Self::fill_bar`].
    fn fill_groups(
        &mut self,
        recalc: bool,
        ordinary: bool,
        bar: &joseph_backtest::Bar,
        committed: &mut Option<(Frame, Heap)>,
        executions: &mut usize,
    ) -> R<()> {
        while self
            .g
            .strategy
            .as_deref_mut()
            .is_some_and(|s| s.broker.next_bar_fill_group())
        {
            natives::fill_alerts(&mut self.g, &self.prog.plots);
            if recalc {
                self.recalculate(committed, executions, true)?;
            }
        }
        // The ordinary closing calculation follows the path's last
        // callback. Orders it fills at the close don't run the script
        // again: TradingView shows the position from the next bar
        // (closing_tick oracle with process_orders_on_close).
        if ordinary {
            self.recalculate(committed, executions, false)?;
            if let Some(s) = self.g.strategy.as_deref_mut() {
                s.broker.begin_close_fills();
                while s.broker.next_bar_fill_group() {}
            }
            natives::fill_alerts(&mut self.g, &self.prog.plots);
        }
        if let Some(s) = self.g.strategy.as_deref_mut() {
            s.broker.finish_fill_bar(bar);
        }
        Ok(())
    }

    /// Runs the script once more on this bar. A run after the first starts
    /// again from the state the bar began with (`committed`, saved by the
    /// first run when `again` says another may follow), keeping histories,
    /// `varip` slots and fields, and what they reach.
    fn recalculate(
        &mut self,
        committed: &mut Option<(Frame, Heap)>,
        executions: &mut usize,
        again: bool,
    ) -> R<()> {
        if *executions == MAX_FILL_EXECUTIONS {
            return Err(Stop::Err(
                "Too many order fill recalculations on one bar.".into(),
            ));
        }
        match committed {
            Some((frame, heap)) if *executions != 0 => {
                let (layout, funcs) = (&self.prog.layout, &self.prog.funcs);
                let mut root = frame.clone();
                root.take_hist(&mut self.root, layout, funcs);
                let mut refs = Vec::new();
                root.retain_varip(&self.root, layout, funcs, &mut refs);
                self.root = root;
                self.g.heap =
                    heap.rollback(std::mem::take(&mut self.g.heap), &self.prog.types, refs);
            }
            None if *executions != 0 => {
                // Only a run that can be followed saves the state; never
                // carry on from one that should have been undone.
                return Err(Stop::Err(
                    "The engine couldn't recalculate this bar after an order fill.".into(),
                ));
            }
            None if again => *committed = Some((self.root.snapshot(), self.g.heap.clone())),
            _ => {}
        }
        *executions += 1;
        self.execute()
    }

    /// Runs the root block once and writes the `alertcondition` messages.
    fn execute(&mut self) -> R<()> {
        self.g.out.reset();
        self.g.pending_alerts.clear();
        let prog = &*self.prog;
        let mut x = X {
            p: prog,
            inputs: &self.inputs,
            srcs: &self.srcs,
            g: &mut self.g,
        };
        x.exec(&prog.root, &mut self.root, None)?;
        // Their text can name any plot, so it's written last.
        for (i, alert) in std::mem::take(&mut self.g.pending_alerts) {
            let message =
                natives::alert_placeholders(&self.g, &prog.alertconditions[i].message, &prog.plots);
            self.g.push_alert(Alert { message, ..alert });
        }
        Ok(())
    }

    /// Takes over what survives from `last`, the run of the same forming
    /// bar before this tick: `varip` variables, including the arrays, maps
    /// and objects they hold, and `varip` fields of objects.
    /// A strategy that calculates on every tick or on order fills resumes
    /// the broker's walk of the bar where `last` left it, so its orders
    /// fill once and only on what is new (`bar`, this tick's snapshot).
    pub(crate) fn carry_bar(&mut self, last: &PineStudy, bar: &Bar) {
        if !Arc::ptr_eq(&last.prog, &self.prog) {
            return;
        }
        if let (Some(s), Some(l)) = (self.g.strategy.as_deref_mut(), last.g.strategy.as_deref()) {
            let previous = last.g.bars.get(0).copied();
            let resumed = last.error.is_none() && l.resumes();
            let resumed = match previous.filter(|p| resumed && p.time == bar.time) {
                Some(previous) => {
                    s.broker
                        .resume_fill_bar(&l.broker, &natives::bt(&previous), &natives::bt(bar));
                    if l.broker.props.calc_on_order_fills && !l.every_tick() {
                        // A tick with no new fill still shows the last
                        // callback's output.
                        self.g.out.clone_from(&last.g.out);
                    }
                    true
                }
                None => false,
            };
            s.carry(l, resumed);
        }
        self.g.alerts_fired.clone_from(&last.g.alerts_fired);
        let mut copied = std::collections::HashMap::new();
        self.root.carry(
            &last.root,
            &last.prog.layout,
            &last.prog.funcs,
            &mut self.g.heap,
            &last.g.heap,
            &mut copied,
        );
        self.g
            .heap
            .carry_varip_fields(&last.g.heap, &self.prog.types, &mut copied);
    }

    /// Frees the objects nothing reaches any more.
    fn collect(&mut self) {
        let mut roots = Vec::new();
        self.root.refs(&mut roots);
        self.g.heap.gc(&mut roots.into_iter());
    }

    /// Steps the bar of `c` and returns this bar's outputs, or `None` once a
    /// runtime error has stopped the script.
    pub(crate) fn step(&mut self, c: &Ctx) -> Option<Cow<'_, OutBuf>> {
        if self.error.is_some() {
            return None;
        }
        if !c.forming
            && c.first_tick
            && self.higher.is_none()
            && self.g.strategy.as_deref().is_some_and(|s| s.history_ticks)
        {
            self.history_ticks(c);
            if self.error.is_some() {
                return None;
            }
            return self.step_once(&Ctx {
                first_tick: false,
                ..*c
            });
        }
        self.step_once(c)
    }

    /// `calc_on_every_history_tick`: runs the closed bar of `c` on each
    /// tick of its path first (open, the nearer extreme, the other one),
    /// each on a copy thrown away as a forming bar's is, then carries what
    /// survives into this state for the closing run. The broker resumes from
    /// tick to tick, and the logs and alerts of the ticks are kept.
    fn history_ticks(&mut self, c: &Ctx) {
        let mut last: Option<PineStudy> = None;
        for (k, tick) in path_ticks(c.bar).iter().enumerate() {
            let mut run = self.clone();
            run.set_history_tick(true);
            if let Some(l) = &last {
                run.carry_bar(l, tick);
            }
            run.step_once(&Ctx {
                bar: tick,
                first_tick: k == 0,
                ..*c
            });
            if run.error.is_some() {
                self.error = run.error;
                return;
            }
            last = Some(run);
        }
        if let Some(last) = last {
            self.carry_bar(&last, c.bar);
            self.g.logs.clone_from(&last.g.logs);
            self.g.alerts.clone_from(&last.g.alerts);
        }
    }

    /// Marks the state as running a historical bar tick by tick.
    fn set_history_tick(&mut self, on: bool) {
        if let Some(s) = self.g.strategy.as_deref_mut() {
            s.history_tick = on;
        }
    }

    /// Steps the bar of `c` once (see [`Self::step`]).
    fn step_once(&mut self, c: &Ctx) -> Option<Cow<'_, OutBuf>> {
        if self.error.is_some() {
            return None;
        }
        let g = &mut self.g;
        // Linked sources line up with the chart's bars, not with a script
        // that runs on a higher timeframe of its own.
        let links: &[(String, Arc<Vec<f64>>)] = if self.higher.is_none() { c.links } else { &[] };
        let same = g.links.len() == links.len()
            && g.links
                .iter()
                .zip(links)
                .all(|(a, b)| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1));
        if !same {
            g.links = links.to_vec();
        }
        g.link_at = c.index;
        g.main_tf = c.tf;
        g.last_time = c.last_time;
        g.first_time = c.bars.first().map_or(c.bar.time, |b| b.time);
        g.loaded = c.loaded;
        g.count = c.count;
        g.forming = c.forming;
        g.first_tick = c.first_tick;
        g.tf = c.tf;
        if self.prog.lookahead
            && (g.series.len() != c.bars.len() || g.series.last() != c.bars.last())
        {
            g.series = Arc::from(c.bars);
        }
        let wrote = match self.higher_tf(c.tf) {
            None => self.bar(*c.bar, c.index, c.new_session).map(|_| true),
            Some(Ok(tf)) => self.higher_bar(c, tf),
            Some(Err(e)) => Err(Error::at(0, e)),
        };
        let wrote = match wrote {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e);
                return None;
            }
        };
        Some(match &self.higher {
            Some(h) if !wrote && self.prog.timeframe_gaps => Cow::Owned(OutBuf {
                vals: vec![f64::NAN; h.last.vals.len()],
                ..h.last.clone()
            }),
            Some(h) => Cow::Borrowed(&h.last),
            None => Cow::Borrowed(&self.g.out),
        })
    }

    /// Returns the price and colour of each `hline` whose inputs move it.
    pub(crate) fn levels(&self) -> Vec<(f64, Option<u32>)> {
        let mut g = G::scratch(self.prog.env.clone(), self.prog.version);
        let mut f = Frame::new(&Layout::default());
        let mut x = X {
            p: &self.prog,
            inputs: &self.inputs,
            srcs: &self.srcs,
            g: &mut g,
        };
        let mut eval = |e: &E| x.eval(e, &mut f, None).unwrap_or_default();
        self.prog
            .levels
            .iter()
            .map(|(p, c)| (eval(p).f(), c.as_ref().and_then(|c| eval(c).color())))
            .collect()
    }
}
