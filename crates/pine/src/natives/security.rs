//! `request.security` and `request.security_lower_tf`.
//!
//! A request runs its expression (and the script's variables it needs, see
//! `Sec::prelude`) on other bars, in a frame of its own. Each symbol and
//! timeframe a call site asks for is a *context* with its own bars and
//! state, so a request in a loop over symbols or timeframes keeps them
//! apart. A context catches up with every bar it hasn't seen, so a request
//! in a branch or a function that isn't reached on each bar still sees all
//! of them.
//!
//! The chart's own symbol at its own interval is built from the chart's
//! bars; at a longer one, from the host's deep feed when it serves one --
//! the chart's bars cover only the loaded window -- and the request is
//! listed in [`crate::Instance::wanted`] until it does, the chart's bars
//! standing in for good when it serves none. Anything else comes from the
//! host (`Host::bars`).
//!
//! That catch-up is history, not the chart bar's work: a bar which ended
//! before the chart bar being run is computed under its own loop budget
//! and iteration count (see `rebudget`), so a deep feed fails a runaway
//! expression on one of its bars, never the chart bar that first meets
//! the feed.
//!
//! The symbol is a ticker id ([`crate::TickerId`]): a plain symbol, or one
//! with modifiers. The session, adjustment, back-adjustment and settlement
//! modifiers go to the host with the symbol ([`TickerId::data_symbol`]);
//! the chart type and the currency the engine applies itself. Heikin Ashi
//! bars are built one for one from the standard bars; Renko, Line Break,
//! Kagi and Point & Figure bars by [`super::chart_bars`], from the host's
//! feed or, for the chart's own symbol at its own timeframe, from the
//! chart's bars. With a `currency` argument (or a ticker id that carries
//! one) different from the symbol's, each standard bar's open, high, low
//! and close are multiplied by the host's rate at the bar's time
//! ([`crate::Host::currency_rate`]); volume is not converted, every value
//! the expression derives from prices follows, and `syminfo.currency` in
//! the request is the target currency. A bar with no rate keeps the last
//! known one; bars before the first known rate are `na`.
//!
//! Ported from OpenTern `crates/pine/src/natives/security.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: feeds, other
//! symbols' details and their calendars come from the [`crate::Host`]
//! instead of a shared feed map and OpenTern's market tables; ticker ids
//! with modifiers, non-standard chart types and currency conversion.

use super::chart_bars::Builder;
use crate::bar::{Bar, Timeframe, Unit};
use crate::calendar::SessionCalendar;
use crate::compile::{Sec, SecBody};
use crate::host::{ChartBars, TickerId, rate_between};
use crate::run::{Frame, G, Ring, Stop, X, close_in, day_of, open_in};
use crate::value::V;
use crate::{Env, natives::parse_tf};
use std::sync::Arc;
use std::time::Instant;

/// The most contexts one call site may ask for.
const MAX_CONTEXTS: usize = 256;

/// How deeply requests may run inside each other. A request whose state is
/// built by statements that call back into a function holding another request
/// nests them a few levels (the compiler counts them and allows 4); more than
/// this means a request is running itself, which would never end.
const MAX_NEST: usize = 16;

/// One symbol and timeframe of a call site.
#[derive(Clone, Debug)]
pub(crate) struct SecState {
    /// The request's variables and their history in this context.
    frame: Frame,
    /// The recent bars, as the expression sees them (Heikin Ashi when asked for).
    bars: Ring<Bar>,
    /// Its finished bars, for requests inside this one.
    all: Arc<Vec<Bar>>,
    /// Heikin Ashi bars: the last finished one's open and close.
    ha: Option<Option<(f64, f64)>>,
    /// The newest bar as it came.
    raw: Option<Bar>,
    /// The period being built from chart bars: its key and real end.
    open: Option<(i64, i64)>,
    /// The last period that's over.
    done: i64,
    /// How many bars this context has had.
    count: usize,
    /// How many of its bars have been run for good.
    bar_no: u32,
    /// The last finished bar's value.
    last: V,
    /// The timeframe of its bars.
    tf: Timeframe,
    /// How many source bars have been run.
    k: usize,
    /// What it returned on the chart bar it last ran on.
    out: Option<(usize, V)>,
    /// The last bar's day, and the day's first bar.
    day: (i64, i64),
    /// Whether the newest bar starts a new session (always on daily and longer timeframes).
    new_session: bool,
    /// Another symbol's surroundings.
    env: Option<Arc<Env>>,
    /// The time zone its days are counted in.
    tz: jiff::tz::TimeZone,
    /// Another symbol's calendar.
    cal: Option<Arc<dyn SessionCalendar>>,
    /// Builds Renko, Line Break, Kagi or Point & Figure bars.
    conv: Option<Box<Builder>>,
    /// Converts prices: from and to which currency, and the last rate.
    fx: Option<(Arc<str>, Arc<str>, Option<f64>)>,
}

impl SecState {
    /// Appends to `out` the heap handles that its frame and last value hold.
    pub fn refs(&self, out: &mut Vec<u32>) {
        self.frame.refs(out);
        match &self.last {
            V::Ref(r) => out.push(*r),
            V::Tuple(t) => out.extend(t.iter().filter_map(|v| match v {
                V::Ref(r) => Some(*r),
                _ => None,
            })),
            _ => {}
        }
    }

    /// Its period is over.
    fn close(&mut self) {
        if let Some((k, _)) = self.open.take() {
            self.done = k;
        }
    }

    /// A bar as the expression sees it.
    fn shown(&self, b: &Bar) -> Bar {
        let Some(prev) = self.ha else { return *b };
        let close = (b.open + b.high + b.low + b.close) / 4.0;
        let open = match prev {
            Some((o, c)) => (o + c) / 2.0,
            None => (b.open + b.close) / 2.0,
        };
        Bar {
            open,
            high: b.high.max(open).max(close),
            low: b.low.min(open).min(close),
            close,
            ..*b
        }
    }

    /// A new bar of this context.
    fn push(&mut self, b: Bar) {
        self.raw = Some(b);
        self.bars.push(self.shown(&b));
        self.count += 1;
        let day = day_of(self.tf, b.time, &self.tz);
        self.new_session = !self.tf.is_intraday() || day != self.day.0;
        if day != self.day.0 {
            self.day = (day, b.time);
        }
    }
}

/// A call site's contexts.
#[derive(Clone, Debug, Default)]
pub(crate) struct Contexts(Vec<Context>);

/// One symbol and timeframe that a call site asked for, with its state.
#[derive(Clone, Debug)]
struct Context {
    /// The other symbol, or `None` for the chart's own.
    symbol: Option<Arc<str>>,
    /// The non-standard chart type asked for.
    chart: Option<ChartBars>,
    /// The currency asked for.
    currency: Option<Arc<str>>,
    /// The timeframe asked for.
    tf: Timeframe,
    /// Its state, built on first use.
    state: Option<Box<SecState>>,
}

impl Contexts {
    /// Appends to `out` the heap handles that every context's state holds.
    pub fn refs(&self, out: &mut Vec<u32>) {
        self.0
            .iter()
            .filter_map(|c| c.state.as_ref())
            .for_each(|s| s.refs(out));
    }
}

/// Rough length, to tell higher from lower timeframes.
pub(crate) fn approx_ms(tf: Timeframe) -> i64 {
    tf.millis().unwrap_or(match tf.unit {
        Unit::Month => tf.count as i64 * 30 * 86_400_000,
        _ => 86_400_000,
    })
}

/// Returns whether the `gaps` or `lookahead` argument `v` is on (`true` or a `barmerge.*_on`
/// value).
fn truthy(v: &V) -> bool {
    matches!(v, V::Bool(true)) || v.as_str().is_some_and(|s| s.ends_with("_on"))
}

/// Gives the next computation its own one-bar accounting: the loop
/// iteration count and the time budget restart, exactly as the run loop
/// does for a chart bar.
///
/// A request catches up on bars it has not run yet — feed bars or chart
/// bars that ended before the chart bar being run. That catch-up is the
/// context's history, not the chart bar's work: charging it to the bar
/// fails every script whose request expression costs more than the budget
/// over a deep feed, however small each bar's computation is. Each bar
/// the context catches up on is therefore computed under its own budget
/// and iteration cap, while a runaway loop inside one of them still
/// fails the run.
fn rebudget(x: &mut X) {
    x.g.ops = 0;
    x.g.started = x.g.env.limits.bar_time_budget.map(|_| Instant::now());
}

/// Implements `request.security` and `request.security_lower_tf` for `sec`: evaluates its symbol
/// and timeframe in frame `f` (with `root`), then runs its expression in the matching context of
/// `x`.
pub(crate) fn security(
    x: &mut X,
    sec: &Sec,
    f: &mut Frame,
    root: Option<&Frame>,
) -> Result<V, Stop> {
    if x.g.sec_nest >= MAX_NEST {
        return Err(Stop::Err(
            "request.security() keeps calling itself: the script's variables this request needs are built by statements that request it again."
                .into(),
        ));
    }
    let tf_v = x.eval(&sec.tf, f, root)?;
    let tf_s = tf_v.as_str().unwrap_or("").trim();
    let here = x.g.tf;
    let tf = if tf_s.is_empty() {
        here
    } else {
        parse_tf(tf_s).ok_or_else(|| Stop::Err(format!("\"{tf_s}\" isn't a timeframe.")))?
    };
    let (symbol, chart, id_currency) = match &sec.symbol {
        Some(e) => {
            let v = x.eval(e, f, root)?;
            let mut id = TickerId::parse(v.as_str().unwrap_or(""));
            let env = &x.g.env;
            // The chart's own session is what a ticker without one gets.
            if id.session == Some(env.details.session) {
                id.session = None;
            }
            let data = id.data_symbol();
            let own = id.symbol.is_empty()
                || (data == id.symbol && (id.symbol == env.tickerid || id.symbol == env.ticker()));
            ((!own).then(|| Arc::from(data)), id.chart, id.currency)
        }
        None => (None, None, None),
    };
    let currency: Option<Arc<str>> = super::currency_code(&x.eval(&sec.currency, f, root)?)
        .or_else(|| {
            id_currency
                .as_deref()
                .and_then(|c| super::currency_code(&V::str(c)))
        })
        .map(Arc::from);
    let body = sec.body(x.p);
    let gaps = !sec.lower && truthy(&x.eval(&sec.gaps, f, root)?);
    let lookahead = !sec.lower && truthy(&x.eval(&sec.lookahead, f, root)?);
    let built = chart.as_ref().is_some_and(|c| *c != ChartBars::Heikinashi);
    // The chart's own symbol at a longer interval: the chart's bars cover
    // only the loaded window, so a host that serves the symbol's deep feed
    // at this interval answers the request -- the feed the services
    // prefetch for `Script::requests()`; the chart's bars stand in until
    // it does (see `from_chart`).
    let own_longer = symbol.is_none() && approx_ms(tf) > approx_ms(here);
    let fed = sec.lower
        || built
        || symbol.is_some()
        || approx_ms(tf) < approx_ms(here)
        || (own_longer
            && x.g
                .env
                .host
                .bars(&x.g.env.tickerid, tf)
                .is_some_and(|feed| !feed.is_empty()));

    let contexts = &mut f.secs[sec.site as usize].0;
    let at = match contexts.iter().position(|c| {
        c.tf == tf && c.chart == chart && c.symbol == symbol && c.currency == currency
    }) {
        Some(k) => k,
        None => {
            if contexts.len() >= MAX_CONTEXTS {
                return Err(Stop::Err(format!(
                    "This request.security() asks for more than {MAX_CONTEXTS} symbols and timeframes."
                )));
            }
            contexts.push(Context {
                symbol: symbol.clone(),
                chart: chart.clone(),
                currency: currency.clone(),
                tf,
                state: None,
            });
            contexts.len() - 1
        }
    };
    let mut st = match contexts[at].state.take() {
        Some(s) => s,
        None => Box::new(new_state(
            x,
            body,
            symbol.as_deref(),
            tf,
            chart.as_ref(),
            currency,
        )),
    };
    // Asked again on this bar (in a loop): the same answer.
    let now = x.g.all.len();
    let r = match &st.out {
        Some((k, v)) if *k == now && !sec.lower => Ok(v.clone()),
        _ => {
            let r = if fed {
                from_feed(
                    x,
                    body,
                    &mut st,
                    symbol.as_deref(),
                    (gaps, lookahead, sec.lower),
                )
            } else {
                from_chart(x, body, &mut st, gaps, lookahead)
            };
            if let Ok(v) = &r {
                st.out = Some((now, v.clone()));
            }
            r
        }
    };
    f.secs[sec.site as usize].0[at].state = Some(st);
    r
}

/// Returns a fresh context for the request body `sec` on `symbol` (the chart's when `None`) at
/// timeframe `tf`, with `chart` bars and prices in `currency` when asked for.
fn new_state(
    x: &X,
    sec: &SecBody,
    symbol: Option<&str>,
    tf: Timeframe,
    chart: Option<&ChartBars>,
    currency: Option<Arc<str>>,
) -> SecState {
    let g = &*x.g;
    let (mut env, tz, cal) = match symbol {
        None => (None, g.tz.clone(), g.cal.clone()),
        Some(s) => {
            let host = &g.env.host;
            let id = TickerId::parse(s);
            let base = id.symbol.as_str();
            let same_exchange = base.split_once(':').map(|(p, _)| p) == Some(g.env.prefix());
            // Without details from the host, another symbol is taken to
            // trade like the chart's.
            let mut info = host.symbol(base).unwrap_or_else(|| crate::SymbolInfo {
                tickerid: base.to_string(),
                ..g.env.symbol_info()
            });
            if let Some(session) = id.session {
                info.details.session = session;
            }
            let cal = host
                .calendar(base)
                .or_else(|| same_exchange.then(|| g.cal.clone()).flatten());
            let tz = jiff::tz::TimeZone::get(&info.timezone).unwrap_or_else(|_| g.tz.clone());
            let env = g.env.for_symbol(info, cal.clone());
            (Some(Arc::new(env)), tz, cal)
        }
    };
    // Prices in another currency: so is `syminfo.currency` in the request.
    let from: Arc<str> = Arc::from(env.as_deref().unwrap_or(&g.env).currency.as_str());
    let fx = currency.filter(|to| **to != *from).map(|to| {
        let mut e = env.as_deref().unwrap_or(&g.env).clone();
        e.currency = to.to_string();
        env = Some(Arc::new(e));
        (from, to, None)
    });
    SecState {
        frame: Frame::new(&sec.layout),
        // Functions shared with the rest of the script look back as far as
        // the script does.
        bars: Ring::new(sec.bar_hist.max(x.p.bar_hist) + 1),
        all: Arc::default(),
        ha: (chart == Some(&ChartBars::Heikinashi)).then_some(None),
        raw: None,
        open: None,
        done: i64::MIN,
        count: 0,
        bar_no: 0,
        last: V::Na,
        tf,
        k: 0,
        out: None,
        day: (i64::MIN, 0),
        new_session: false,
        env,
        tz,
        cal,
        conv: chart.and_then(Builder::new).map(Box::new),
        fx,
    }
}

/// Returns `b` with its prices in the request's currency, when it asks for
/// one: at the host's rate for the bar's time, or the last rate known (`na`
/// prices before the first).
fn converted(host: &dyn crate::Host, st: &mut SecState, b: Bar) -> Bar {
    let Some((from, to, last)) = &mut st.fx else {
        return b;
    };
    if let Some(r) = rate_between(host, from, to, b.time) {
        *last = Some(r);
    }
    let r = last.unwrap_or(f64::NAN);
    Bar {
        open: b.open * r,
        high: b.high * r,
        low: b.low * r,
        close: b.close * r,
        ..b
    }
}

/// Evaluates the request with the context's bars standing in for the chart's.
fn run_on(x: &mut X, sec: &SecBody, st: &mut SecState, fr: &mut Frame) -> Result<V, Stop> {
    /// Swaps the chart's bars, session, timeframe, timezone, calendar and environment in `g`
    /// with the request state `st`'s, and the series too when `nested`.
    fn swap(g: &mut G, st: &mut SecState, nested: bool) {
        std::mem::swap(&mut g.bars, &mut st.bars);
        std::mem::swap(&mut g.day, &mut st.day);
        std::mem::swap(&mut g.new_session, &mut st.new_session);
        std::mem::swap(&mut g.tf, &mut st.tf);
        std::mem::swap(&mut g.tz, &mut st.tz);
        std::mem::swap(&mut g.cal, &mut st.cal);
        if let Some(e) = &mut st.env {
            std::mem::swap(&mut g.env, e);
        }
        if nested {
            std::mem::swap(&mut g.all, &mut st.all);
        }
    }
    let saved = (x.g.index, x.g.bar_no, x.g.line);
    swap(x.g, st, sec.nested);
    let quiet = std::mem::replace(&mut x.g.quiet, true);
    x.g.sec_nest += 1;
    (x.g.index, x.g.bar_no) = (st.count.saturating_sub(1), st.bar_no + 1);
    let r = x
        .exec(&sec.prelude, fr, None)
        .and_then(|_| match &sec.expr {
            Some(e) => x.eval(e, fr, None),
            None => Ok(V::Na),
        })
        .and_then(|v| x.exec(&sec.post, fr, None).map(|_| v));
    x.g.sec_nest -= 1;
    swap(x.g, st, sec.nested);
    (x.g.index, x.g.bar_no) = (saved.0, saved.1);
    x.g.quiet = quiet;
    if r.is_ok() {
        x.g.line = saved.2;
    }
    r
}

/// Runs the context's newest bar for good.
fn finish(x: &mut X, sec: &SecBody, st: &mut SecState) -> Result<(), Stop> {
    let mut fr = std::mem::replace(&mut st.frame, Frame::new(&sec.layout));
    let v = run_on(x, sec, st, &mut fr);
    st.bar_no += 1;
    fr.commit(&sec.layout, &x.p.funcs, st.bar_no);
    st.frame = fr;
    st.last = v?;
    if st.ha.is_some()
        && let Some(b) = st.bars.get(0)
    {
        st.ha = Some(Some((b.open, b.close)));
    }
    if sec.nested
        && let Some(b) = st.bars.get(0).copied()
    {
        Arc::make_mut(&mut st.all).push(b);
    }
    Ok(())
}

/// Runs the context's newest bar as it stands, on a copy.
fn peek(x: &mut X, sec: &SecBody, st: &SecState) -> Result<V, Stop> {
    let mut tmp = st.clone();
    let mut fr = std::mem::replace(&mut tmp.frame, Frame::new(&sec.layout));
    run_on(x, sec, &mut tmp, &mut fr)
}

/// This symbol at the same or a longer interval, built from the bars here.
fn from_chart(
    x: &mut X,
    sec: &SecBody,
    st: &mut SecState,
    gaps: bool,
    lookahead: bool,
) -> Result<V, Stop> {
    // This symbol at a longer interval: the chart's bars only cover the
    // loaded window, so the request is listed for the host's deep feed --
    // the services load what `wanted` names and run the script again, and
    // `from_feed` then answers it. The chart's bars stand in until it
    // arrives, and for good when the host serves none.
    let asked = (x.g.env.tickerid.clone(), st.tf);
    if approx_ms(st.tf) > approx_ms(x.g.tf) && !x.g.wanted.contains(&asked) {
        x.g.wanted.push(asked);
    }
    let all = x.g.all.clone();
    let host = x.g.env.host.clone();
    let mut fresh = false;
    // The loop only runs when the context is behind — a request first
    // reached on a later chart bar, or a window that moved back. The bars
    // it folds ended before this one, so they are history catch-up, each
    // computed under its own budget and iteration count (see
    // `from_feed`'s catch-up).
    let mut caught_up = false;
    while st.k < all.len() {
        let b = converted(&*host, st, all[st.k]);
        st.k += 1;
        caught_up = true;
        rebudget(x);
        fold(x, sec, st, &b)?;
    }
    if caught_up {
        rebudget(x);
    }
    let bar = converted(&*host, st, x.g.bar());
    let started = fold_open(x, sec, st, &bar, &mut fresh)?;
    let ended = ends(x, st, &bar);
    let value = if st.open.is_none() {
        st.last.clone()
    } else if ended && !x.g.forming {
        finish(x, sec, st)?;
        st.close();
        fresh = true;
        st.last.clone()
    } else if lookahead && !x.g.forming && x.g.sec_nest == 0 {
        // On history, lookahead sees the whole longer bar, later chart bars
        // included (TradingView's repainting lookahead).
        let whole = whole_period(x, st);
        let v = peek(x, sec, &whole)?;
        fresh = started;
        v
    } else if lookahead || x.g.forming {
        let v = peek(x, sec, st)?;
        if lookahead {
            fresh = started;
        }
        v
    } else {
        st.last.clone()
    };
    // This bar is done; the next call starts after it.
    st.k = all.len() + 1;
    Ok(if gaps && !fresh { V::Na } else { value })
}

/// Returns a copy of `st` whose open period also holds the chart's later
/// bars of the same period, for lookahead on historical bars.
fn whole_period(x: &X, st: &SecState) -> SecState {
    let mut tmp = st.clone();
    let Some((key, _)) = tmp.open else { return tmp };
    let series = x.g.series.clone();
    let host = x.g.env.host.clone();
    for b in series.iter().skip(x.g.index + 1) {
        let b = &converted(&*host, &mut tmp, *b);
        let k = if tmp.tf == x.g.tf {
            b.time
        } else {
            x.g.bucket(tmp.tf, b.time)
        };
        if k != key {
            break;
        }
        if !tmp.tf.is_intraday() && x.g.tf.is_intraday() && !x.g.in_hours(b.time) {
            continue;
        }
        if let Some(h) = &mut tmp.raw {
            h.high = h.high.max(b.high);
            h.low = h.low.min(b.low);
            h.close = b.close;
            h.volume += b.volume;
            let h = *h;
            let shown = tmp.shown(&h);
            if let Some(top) = tmp.bars.get_mut(0) {
                *top = shown;
            }
        }
    }
    tmp
}

/// Takes in a bar that's over.
fn fold(x: &mut X, sec: &SecBody, st: &mut SecState, b: &Bar) -> Result<(), Stop> {
    fold_open(x, sec, st, b, &mut false)?;
    if ends(x, st, b) {
        finish(x, sec, st)?;
        st.close();
    }
    Ok(())
}

/// Whether the period being built ends with bar `b`.
fn ends(x: &X, st: &SecState, b: &Bar) -> bool {
    st.open.is_some()
        && (st.tf == x.g.tf
            || st
                .open
                .is_some_and(|(_, end)| x.g.close_time(b.time) >= end))
}

/// Adds `b` to the period it belongs to, after finishing the one before.
/// Returns whether it started one.
fn fold_open(
    x: &mut X,
    sec: &SecBody,
    st: &mut SecState,
    b: &Bar,
    fresh: &mut bool,
) -> Result<bool, Stop> {
    let key = if st.tf == x.g.tf {
        b.time
    } else {
        x.g.bucket(st.tf, b.time)
    };
    if let Some((k, _)) = st.open
        && k != key
    {
        finish(x, sec, st)?;
        (st.open, st.done) = (None, k);
        *fresh = true;
    }
    // A bar after the period's close (a stock's after hours) isn't part of
    // it, nor a period of its own; nor, for days and longer, is one before
    // the session.
    if st.open.is_none() && key == st.done && st.tf != x.g.tf {
        return Ok(false);
    }
    if !st.tf.is_intraday() && x.g.tf.is_intraday() && !x.g.in_hours(b.time) {
        return Ok(false);
    }
    if st.open.is_some() {
        if let Some(h) = &mut st.raw {
            h.high = h.high.max(b.high);
            h.low = h.low.min(b.low);
            h.close = b.close;
            h.volume += b.volume;
            let h = *h;
            let shown = st.shown(&h);
            if let Some(top) = st.bars.get_mut(0) {
                *top = shown;
            }
        }
        return Ok(false);
    }
    st.push(Bar { time: key, ..*b });
    st.open = Some((key, close_in(st.tf, key, &st.tz, st.cal.as_deref())));
    Ok(true)
}

/// What `security_lower_tf`'s expression returns, to shape an empty result:
/// it runs once on a throwaway copy of the state, on this chart bar.
fn probe(x: &mut X, sec: &SecBody, st: &SecState) -> Result<V, Stop> {
    let mut tmp = st.clone();
    tmp.push(x.g.bar());
    peek(x, sec, &tmp)
}

/// `security_lower_tf`'s result: an array of the values, or for a tuple
/// expression a tuple of arrays, one per element (`shape` is any value
/// the expression returned).
fn lower_arrays(x: &mut X, vals: Vec<V>, shape: &V) -> V {
    let arr = |x: &mut X, v: Vec<V>| V::Ref(x.g.heap.alloc(crate::heap::Obj::Array(v)));
    match shape {
        V::Tuple(t) => {
            let cols: Vec<V> = (0..t.len())
                .map(|i| {
                    let col = vals
                        .iter()
                        .map(|v| match v {
                            V::Tuple(t) => t.get(i).cloned().unwrap_or(V::Na),
                            _ => V::Na,
                        })
                        .collect();
                    arr(x, col)
                })
                .collect();
            V::Tuple(cols.into())
        }
        _ => arr(x, vals),
    }
}

/// Another symbol, or a shorter interval, from a fetched feed.
fn from_feed(
    x: &mut X,
    sec: &SecBody,
    st: &mut SecState,
    symbol: Option<&str>,
    (gaps, lookahead, lower): (bool, bool, bool),
) -> Result<V, Stop> {
    let own = symbol.is_none();
    let symbol = symbol.unwrap_or(&x.g.env.tickerid).to_string();
    let host = x.g.env.host.clone();
    // A host that doesn't serve a symbol's modifiers serves it without
    // them, as TradingView ignores modifiers that don't apply.
    let plain = TickerId::parse(&symbol).symbol;
    let (symbol, feed) = match host.bars(&symbol, st.tf) {
        Some(f) => (symbol, Some(f)),
        None if plain != symbol => match host.bars(&plain, st.tf) {
            Some(f) => (plain, Some(f)),
            None => (symbol, None),
        },
        None => (symbol, None),
    };
    // The chart's own bars at its own timeframe (for a chart type or a
    // currency of them) come from the chart when the host has none: the
    // finished ones, then this one once it is over.
    let feed = feed.map(|f| (f, None)).or_else(|| {
        (own && st.tf == x.g.tf).then(|| (x.g.all.clone(), (!x.g.forming).then(|| x.g.bar())))
    });
    let Some((feed, extra)) = feed else {
        if !x.g.wanted.iter().any(|(s, t)| *s == symbol && *t == st.tf) {
            x.g.wanted.push((symbol, st.tf));
        }
        return Ok(if lower {
            let shape = probe(x, sec, st)?;
            lower_arrays(x, Vec::new(), &shape)
        } else {
            V::Na
        });
    };
    if !x
        .g
        .feeds_read
        .iter()
        .any(|(s, t)| *s == symbol && *t == st.tf)
    {
        x.g.feeds_read.push((symbol.clone(), st.tf));
    }
    let bar = x.g.bar();
    let (from, to) = (x.g.open_time(bar.time), x.g.close_time(bar.time));
    let opens = |st: &SecState, b: &Bar| open_in(st.tf, b.time, &st.tz, st.cal.as_deref());
    let mut fresh = false;
    let mut inside = Vec::new();
    let at = |k: usize| {
        feed.get(k)
            .copied()
            .or_else(|| extra.filter(|_| k == feed.len()))
    };
    let mut built = Vec::new();
    // Every feed bar that has finished by this chart bar's close.
    let mut caught_up = false;
    while let Some(b) = at(st.k) {
        let ended = close_in(st.tf, b.time, &st.tz, st.cal.as_deref());
        if ended > to {
            break;
        }
        // A period that ended before this chart bar opened is history
        // the context catches up on, not this bar's work: it is computed
        // under its own budget and iteration count (see `rebudget`).
        let historic = ended < from;
        let b = converted(&*host, st, b);
        st.k += 1;
        match st.conv.as_mut() {
            None => built.push(b),
            Some(c) => c.push(&b, &mut built),
        }
        for b in built.drain(..) {
            if historic {
                caught_up = true;
                rebudget(x);
            }
            st.push(b);
            finish(x, sec, st)?;
            if opens(st, &b) >= from {
                inside.push(st.last.clone());
            }
            fresh = true;
        }
    }
    if caught_up {
        // The chart bar's own work from here — the peek below and
        // whatever runs after the request — starts a fresh accounting.
        rebudget(x);
    }
    // The next one, if it has started: what the forming bar (and
    // lookahead) sees, on a copy. Built chart types show finished bars
    // only.
    let next = match at(st.k).filter(|b| st.conv.is_none() && opens(st, b) < to) {
        Some(b) => {
            let rate = st.fx.clone();
            let b = converted(&*host, st, b);
            st.fx = rate;
            Some(b)
        }
        None => None,
    };
    let ahead = |x: &mut X, st: &SecState, b: Bar| {
        let mut tmp = st.clone();
        tmp.push(b);
        peek(x, sec, &tmp)
    };
    if lower {
        if let Some(b) = next.filter(|_| x.g.forming) {
            inside.push(ahead(x, st, b)?);
        }
        let shape = match inside.first() {
            Some(v) => v.clone(),
            None => probe(x, sec, st)?,
        };
        return Ok(lower_arrays(x, inside, &shape));
    }
    let out = match next {
        Some(b) if x.g.forming || (lookahead && opens(st, &b) <= from) => {
            if lookahead {
                fresh = true;
            }
            ahead(x, st, b)?
        }
        _ => st.last.clone(),
    };
    Ok(if gaps && !fresh { V::Na } else { out })
}
