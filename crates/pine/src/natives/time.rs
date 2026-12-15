// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Time, session, timeframe and date helpers: timeframe parsing and text, session
//! matching, timestamps, timezone parsing and Java-style date formatting. Split from
//! `natives/mod.rs` unchanged.

use super::*;

/// The regular session holding an intraday bar's open time `t`, when the
/// calendar has set hours and `t` is in them (not in pre- or post-market).
pub(crate) fn regular_session(g: &G, t: i64) -> Option<(i64, i64)> {
    let cal = g.cal()?;
    if cal.extended_phase(t).is_some() {
        return None;
    }
    let (open, close) =
        crate::calendar::session_on(Some(cal), crate::calendar::local_day_in(Some(cal), t))?;
    (t + g.tf.millis().unwrap_or(0) > open && t < close).then_some((open, close))
}

/// `session.isfirstbar_regular`: the bar holds the regular session's open.
/// Without set hours every day is regular, as `session.isfirstbar`.
pub(crate) fn first_regular(g: &G) -> bool {
    if !g.tf.is_intraday() || g.cal().is_none() {
        return g.new_session;
    }
    let t = g.bar().time;
    regular_session(g, t).is_some_and(|(open, _)| t - open < tf_ms(g))
}

/// `session.islastbar_regular`: the bar holds the regular session's close.
pub(crate) fn last_regular(g: &G) -> bool {
    if !g.tf.is_intraday() || g.cal().is_none() {
        return last_of_session(g);
    }
    let t = g.bar().time;
    regular_session(g, t).is_some_and(|(_, close)| t + tf_ms(g) >= close)
}

/// The length of an intraday bar in milliseconds.
pub(crate) fn tf_ms(g: &G) -> i64 {
    g.tf.millis().unwrap_or(60_000).max(1)
}

/// Whether the bar came in while the script was running.
pub(crate) fn realtime(g: &G) -> bool {
    g.forming || g.index + 1 >= g.loaded
}

/// Whether the bar is its session's last: it ends when the session does.
pub(crate) fn last_of_session(g: &G) -> bool {
    if !g.tf.is_intraday() {
        return true;
    }
    let end = g.close_time(g.bar().time);
    match g.cal() {
        // Without a calendar the market trades around the clock: days end
        // at 00:00.
        None => crate::run::local_day(end, &g.tz) != crate::run::local_day(g.bar().time, &g.tz),
        cal => crate::calendar::closes_at(cal, end),
    }
}

/// Returns the extended-hours phase of the bar, for intraday bars of
/// exchanges that have one.
pub(crate) fn extended(g: &G) -> Option<crate::calendar::ExtendedPhase> {
    if !g.tf.is_intraday() {
        return None;
    }
    g.cal()?.extended_phase(g.bar().time)
}

/// Returns the time zone that `v` names, or the script's (`g.tz`) when `v` is empty, `na` or
/// unknown.
pub(crate) fn tz_arg(g: &G, v: &V) -> jiff::tz::TimeZone {
    match v.as_str() {
        Some(s) if !s.is_empty() => parse_tz(s).unwrap_or_else(|| g.tz.clone()),
        _ => g.tz.clone(),
    }
}

/// "America/New_York", "UTC", "GMT+5:30", "UTC-4".
pub(crate) fn parse_tz(s: &str) -> Option<jiff::tz::TimeZone> {
    let s = s.trim();
    if let Ok(tz) = jiff::tz::TimeZone::get(s) {
        return Some(tz);
    }
    let rest = s.strip_prefix("GMT").or_else(|| s.strip_prefix("UTC"))?;
    if rest.is_empty() {
        return Some(jiff::tz::TimeZone::UTC);
    }
    fixed_tz(rest)
}

/// Returns `f` of the time `a[0]` (the bar's open time when `na`) in the time zone `a[1]`, for
/// `year`, `month` and the like.
pub(crate) fn time_part(g: &G, a: &[V], f: impl Fn(&jiff::Zoned) -> i64) -> V {
    let t = match arg(a, 0) {
        V::Na => g.now(),
        v => match v.i() {
            Some(t) => t,
            None => return V::Na,
        },
    };
    let tz = tz_arg(g, arg(a, 1));
    match Timestamp::from_millisecond(t) {
        Ok(ts) => V::Int(f(&ts.to_zoned(tz))),
        Err(_) => V::Na,
    }
}

/// Bar time for `time(timeframe, session, timezone, bars_back,
/// timeframe_bars_back)` and `time_close(…)`, and their form without a
/// time zone, `(timeframe, session, bars_back, timeframe_bars_back)`: a
/// number third is `bars_back`. `bars_back` counts chart bars (negative
/// ones, down to -500, are the expected future bars); `timeframe_bars_back`
/// then counts bars of `timeframe` from the one that holds that chart bar.
pub(crate) fn bar_time(g: &G, a: &[V], close: bool) -> R {
    let (tz, back, tf_back) = match arg(a, 2) {
        v @ (V::Int(_) | V::Float(_)) => {
            let tf_back = if arg(a, 4).is_na() {
                arg(a, 3)
            } else {
                arg(a, 4)
            };
            (&V::Na, v.i_or(0), tf_back.i_or(0))
        }
        tz => (tz, int_or(a, 3, 0), int_or(a, 4, 0)),
    };
    if back < -500 || tf_back < -500 {
        return Err("time()'s bars_back and timeframe_bars_back can't be below -500.".into());
    }
    let t = if back >= 0 {
        match g.bars.get(back as usize) {
            Some(b) => b.time,
            None => return Ok(V::Na),
        }
    } else {
        shift_periods(g, g.tf, g.bar().time, back)
    };
    let tz = tz_arg(g, tz);
    if let Some(sess) = arg(a, 1).as_str().filter(|s| !s.is_empty())
        && !in_session(g.open_time(t), sess, &tz)
    {
        return Ok(V::Na);
    }
    let tf = match arg(a, 0) {
        V::Str(s) if !s.is_empty() => {
            parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
        }
        _ => g.tf,
    };
    let mut stamp = if tf == g.tf { t } else { g.bucket(tf, t) };
    if tf_back != 0 {
        stamp = shift_periods(g, tf, stamp, tf_back);
    }
    Ok(V::Int(if close {
        crate::run::close_in(tf, stamp, &g.tz, g.cal())
    } else {
        crate::run::open_in(tf, stamp, &g.tz, g.cal())
    }))
}

/// Returns the stamp of the `tf` bar `n` bars before the one stamped `key`
/// (after it when `n` is negative), skipping the hours and days the
/// exchange is closed.
pub(crate) fn shift_periods(g: &G, tf: Timeframe, key: i64, n: i64) -> i64 {
    use crate::calendar::{local_day_in, session_on};
    let cal = g.cal();
    let mut k = key;
    for _ in 0..n.unsigned_abs().min(10_000) {
        k = if !tf.is_intraday() {
            // Days and longer: the next or previous local date in another
            // period, on a trading day for daily bars.
            let mut d = crate::run::day_of(tf, k, &g.tz);
            let step = if n > 0 { -1 } else { 1 };
            let mut next = k;
            for _ in 0..800 {
                d += step;
                let b = crate::run::calendar_bucket(d, tf);
                let trades = cal.is_none() || tf.unit != Unit::Day || session_on(cal, d).is_some();
                if b != k && trades {
                    next = b;
                    break;
                }
            }
            next
        } else if n > 0 {
            let mut t = k - 1;
            if cal.is_some() {
                let day = local_day_in(cal, t);
                for d in (day - 15..=day).rev() {
                    if let Some((open, close)) = session_on(cal, d)
                        && open <= t
                    {
                        t = t.min(close - 1);
                        break;
                    }
                }
            }
            g.bucket(tf, t)
        } else {
            let mut t = k + tf.millis().unwrap_or(60_000).max(1);
            if cal.is_some() {
                let day = local_day_in(cal, t);
                for d in day..day + 15 {
                    if let Some((open, close)) = session_on(cal, d)
                        && close > t
                    {
                        t = t.max(open);
                        break;
                    }
                }
            }
            g.bucket(tf, t)
        };
    }
    k
}

/// Whether `t` falls in a session like "0930-1600" or "0930-1600:23456".
pub(crate) fn in_session(t: i64, sess: &str, tz: &jiff::tz::TimeZone) -> bool {
    let Ok(ts) = Timestamp::from_millisecond(t) else {
        return false;
    };
    let z = ts.to_zoned(tz.clone());
    let now = z.hour() as i32 * 60 + z.minute() as i32;
    let dow = z.weekday().to_sunday_one_offset() as u32;
    let hm = |s: &str| -> Option<i32> {
        let s = s.trim();
        if s.len() != 4 {
            return None;
        }
        Some(s.get(..2)?.parse::<i32>().ok()? * 60 + s.get(2..)?.parse::<i32>().ok()?)
    };
    // "0930-1200,1300-1600:23456": the days go with every range.
    let (ranges, days) = match sess.split_once(':') {
        Some((r, d)) => (r, Some(d)),
        None => (sess, None),
    };
    let on = |d: u32| days.is_none_or(|days| days.chars().any(|c| c.to_digit(10) == Some(d)));
    ranges.split(',').any(|range| {
        let Some((start, end)) = range
            .split_once('-')
            .and_then(|(a, b)| Some((hm(a)?, hm(b)?)))
        else {
            // "24x7"
            return on(dow);
        };
        if start < end {
            return now >= start && now < end && on(dow);
        }
        if start == 0 && end == 0 {
            return on(dow);
        }
        // Overnight: the evening belongs to the next day's session.
        if now >= start {
            on(dow % 7 + 1)
        } else {
            now < end && on(dow)
        }
    })
}

/// Pine's timeframe strings: "1", "60", "240", "D", "2D", "W", "M", "15S".
pub(crate) fn parse_tf(s: &str) -> Option<Timeframe> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, suffix) = s.split_at(split);
    let n: u32 = if num.is_empty() { 1 } else { num.parse().ok()? };
    if n == 0 {
        return None;
    }
    Some(match suffix {
        "" => {
            if n.is_multiple_of(60) && n < 1440 {
                Timeframe::new(n / 60, Unit::Hour)
            } else if n.is_multiple_of(1440) {
                Timeframe::new(n / 1440, Unit::Day)
            } else {
                Timeframe::new(n, Unit::Minute)
            }
        }
        "S" | "s" => Timeframe::new(n, Unit::Second),
        "D" | "d" => Timeframe::new(n, Unit::Day),
        "W" | "w" => Timeframe::new(n, Unit::Week),
        "M" => Timeframe::new(n, Unit::Month),
        "H" | "h" => Timeframe::new(n, Unit::Hour),
        _ => return None,
    })
}

/// Returns `tf` as Pine's `timeframe.period` text for script `version` (`D` before v6, `1D` from
/// v6).
pub(crate) fn tf_string(tf: Timeframe, version: u8) -> String {
    let n = tf.count;
    let one = |u: &str| {
        if n == 1 && version < 6 {
            u.to_string()
        } else {
            format!("{n}{u}")
        }
    };
    match tf.unit {
        Unit::Second => format!("{n}S"),
        Unit::Minute => n.to_string(),
        Unit::Hour => (n * 60).to_string(),
        Unit::Day => one("D"),
        Unit::Week => one("W"),
        Unit::Month => one("M"),
    }
}

/// Returns the length of `tf` in seconds, counting a month as 2,628,003 seconds.
pub(crate) fn tf_seconds(tf: Timeframe) -> f64 {
    match tf.millis() {
        Some(ms) => ms as f64 / 1000.0,
        None => tf.count as f64 * 2_628_003.0,
    }
}

/// `timestamp(year, month, day, hour, minute, second)`,
/// `timestamp(timezone, year, …)` or `timestamp("2020-02-20 15:30 +0300")`.
pub(crate) fn timestamp(g: &mut G, a: &[V], _: &mut Option<Ta>) -> R {
    if a.len() == 1
        && let Some(s) = a[0].as_str()
    {
        // Without a timezone of its own, text is in GMT.
        return Ok(parse_date(s, &jiff::tz::TimeZone::UTC)
            .map(V::Int)
            .unwrap_or(V::Na));
    }
    let (tz, rest) = match a.first() {
        Some(V::Str(s)) => (parse_tz(s).unwrap_or_else(|| g.tz.clone()), &a[1..]),
        _ => (g.tz.clone(), a),
    };
    let n = |k: usize, d: i64| rest.get(k).and_then(|v| v.i()).unwrap_or(d);
    if rest.iter().take(3).any(|v| v.is_na()) {
        return Ok(V::Na);
    }
    let (y, mo, d) = (n(0, 1970), n(1, 1), n(2, 1));
    let (h, mi, s) = (n(3, 0), n(4, 0), n(5, 0));
    // Out-of-range parts roll over, as in Pine (day 0 = last of previous month).
    let make = || -> Option<jiff::civil::DateTime> {
        let base = jiff::civil::Date::new(i16::try_from(y).ok()?, 1, 1)
            .ok()?
            .at(0, 0, 0, 0);
        let span = jiff::Span::new()
            .try_months(mo - 1)
            .and_then(|p| p.try_days(d - 1))
            .and_then(|p| p.try_hours(h))
            .and_then(|p| p.try_minutes(mi))
            .and_then(|p| p.try_seconds(s))
            .ok()?;
        base.checked_add(span).ok()
    };
    let Some(dt) = make() else { return Ok(V::Na) };
    Ok(dt
        .to_zoned(tz)
        .map(|z| V::Int(z.timestamp().as_millisecond()))
        .unwrap_or(V::Na))
}

/// Parses the date text `s` (ISO, `2020-02-20 15:30`, `20 Feb 2020 15:30 +0300`, …) into Unix
/// milliseconds, in `tz` unless the text names its own zone.
pub(crate) fn parse_date(s: &str, tz: &jiff::tz::TimeZone) -> Option<i64> {
    let s = s.trim();
    if let Ok(ts) = s.parse::<Timestamp>() {
        return Some(ts.as_millisecond());
    }
    // "2020-02-20", "2020-02-20 15:30", "20 Feb 2020 15:30 +0000".
    if let Ok(dt) = s.parse::<jiff::civil::DateTime>() {
        return dt
            .to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond());
    }
    if let Ok(d) = s.parse::<jiff::civil::Date>() {
        return d
            .to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond());
    }
    // A timezone at the end: "+0300", "GMT-05:00", "UTC".
    let (s, tz) = match s.rsplit_once(' ') {
        Some((head, z)) if z.starts_with(['+', '-']) && z.len() >= 5 => (head, fixed_tz(z)?),
        Some((head, z)) if z.starts_with("GMT") || z.starts_with("UTC") => (
            head,
            match &z[3..] {
                "" => jiff::tz::TimeZone::UTC,
                off => fixed_tz(off)?,
            },
        ),
        _ => (s, tz.clone()),
    };
    let ms = |dt: jiff::civil::DateTime| {
        dt.to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond())
    };
    /// The date layouts tried, each followed by the time layouts, when parsing text.
    const DATES: [&str; 6] = [
        "%Y-%m-%d",
        "%d %b %Y",
        "%d %B %Y",
        "%b %d %Y",
        "%B %d %Y",
        "%b %d, %Y",
    ];
    for f in DATES {
        for time in [" %H:%M:%S", " %H:%M", "T%H:%M:%S", "T%H:%M"] {
            if let Ok(dt) = jiff::civil::DateTime::strptime(format!("{f}{time}"), s) {
                return ms(dt);
            }
        }
        if let Ok(d) = jiff::civil::Date::strptime(f, s) {
            return ms(d.at(0, 0, 0, 0));
        }
    }
    None
}

/// Keep the exchange-local default text when it preserves the instant exactly.
pub(crate) fn input_date(env: &crate::Env, t: i64) -> String {
    let tz = jiff::tz::TimeZone::get(&env.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let pat = if t.rem_euclid(60_000) == 0 {
        "yyyy-MM-dd HH:mm"
    } else {
        "yyyy-MM-dd HH:mm:ss"
    };
    let text = format_time(t, pat, &tz);
    if parse_date(&text, &tz) == Some(t) {
        text
    } else {
        t.to_string()
    }
}

/// Parses the `input.time` text `s` into Unix milliseconds in the exchange time zone of `env`.
pub(crate) fn date_of_input(env: &crate::Env, s: &str) -> Option<i64> {
    let tz = jiff::tz::TimeZone::get(&env.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    crate::parse_input_time(s, &tz)
}

/// "+0300", "-05:00", "+3".
pub(crate) fn fixed_tz(s: &str) -> Option<jiff::tz::TimeZone> {
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let body = s.trim_start_matches(['+', '-']);
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        None if body.len() == 4 => (body.get(..2)?.parse().ok()?, body.get(2..)?.parse().ok()?),
        None => (body.parse::<i32>().ok()?, 0),
    };
    jiff::tz::Offset::from_seconds(sign * (h * 3600 + m * 60))
        .ok()
        .map(jiff::tz::TimeZone::fixed)
}

/// Java-style date patterns (`yyyy-MM-dd HH:mm:ss`).
pub(crate) fn format_time(t: i64, pat: &str, tz: &jiff::tz::TimeZone) -> String {
    let Ok(ts) = Timestamp::from_millisecond(t) else {
        return "NaN".into();
    };
    let z = ts.to_zoned(tz.clone());
    let mut out = String::new();
    let c: Vec<char> = pat.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\'' {
            let mut j = i + 1;
            while j < c.len() && c[j] != '\'' {
                out.push(c[j]);
                j += 1;
            }
            i = j + 1;
            continue;
        }
        let mut n = 1;
        while i + n < c.len() && c[i + n] == ch {
            n += 1;
        }
        let pad = |v: i64, w: usize| format!("{v:0w$}");
        let s = match ch {
            'y' => {
                if n == 2 {
                    pad(z.year() as i64 % 100, 2)
                } else {
                    pad(z.year() as i64, n.max(4))
                }
            }
            'M' => match n {
                1 | 2 => pad(z.month() as i64, n),
                3 => z.strftime("%b").to_string(),
                _ => z.strftime("%B").to_string(),
            },
            'd' => pad(z.day() as i64, n),
            'H' => pad(z.hour() as i64, n),
            'h' => pad(((z.hour() as i64 + 11) % 12) + 1, n),
            'm' => pad(z.minute() as i64, n),
            's' => pad(z.second() as i64, n),
            'S' => pad(z.millisecond() as i64, 3)[..n.min(3)].to_string(),
            'a' => (if z.hour() < 12 { "AM" } else { "PM" }).to_string(),
            'E' => {
                if n >= 4 {
                    z.strftime("%A").to_string()
                } else {
                    z.strftime("%a").to_string()
                }
            }
            'Z' | 'X' => z.strftime("%z").to_string(),
            'z' => z.strftime("%Z").to_string(),
            other => other.to_string().repeat(n),
        };
        out.push_str(&s);
        i += n;
    }
    out
}
