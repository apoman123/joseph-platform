// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Text, number, colour and formatting helpers: `str.tostring`, number and tick
//! formatting, colour channels and the `str.format` placeholder engine. Split from
//! `natives/mod.rs` unchanged.

use super::*;

/// Returns the int `v`, or `na`.
pub(crate) fn opt_int(v: Option<i64>) -> V {
    v.map_or(V::Na, V::Int)
}

/// Returns the float `v`, or `na`.
pub(crate) fn opt_float(v: Option<f64>) -> V {
    v.map_or(V::Na, V::Float)
}

/// Compiles the Java-style regular expression `s` (look-around and
/// back-references included) with size and backtracking limits, or returns
/// an error that names it.
pub(crate) fn regex_of(s: &str) -> Result<fancy_regex::Regex, String> {
    fancy_regex::RegexBuilder::new(s)
        .delegate_size_limit(1 << 20)
        .backtrack_limit(1_000_000)
        .build()
        .map_err(|_| format!("\"{s}\" isn't a pattern this engine understands."))
}

/// `str.match`: the first match of `pattern` in `source`, empty when none.
pub(crate) fn first_match(source: &str, pattern: &str) -> R {
    let re = regex_of(pattern)?;
    match re.find(source) {
        Ok(m) => Ok(V::str(m.map_or("", |m| m.as_str()))),
        Err(_) => Err(format!(
            "\"{pattern}\" takes too long to match; simplify the pattern."
        )),
    }
}

/// `str.tostring`, with arrays and matrices written out.
pub(crate) fn text_of(g: &G, v: &V, fmt: Option<&str>) -> String {
    use crate::heap::Obj;
    let t = g.env.mintick;
    let list = |xs: &[V]| {
        xs.iter()
            .map(|x| tostring(x, fmt, t))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match v {
        V::Ref(r) => match g.heap.get(*r) {
            Some(Obj::Array(_) | Obj::Slice { .. }) => {
                format!("[{}]", list(g.heap.items(*r).unwrap_or_default()))
            }
            Some(Obj::Matrix { cols, data, .. }) => data
                .chunks((*cols).max(1))
                .map(|row| format!("[{}]", list(row)))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => tostring(v, fmt, t),
        },
        _ => tostring(v, fmt, t),
    }
}

/// Converts the finite float `v` to an int, and anything else to `na`.
pub(crate) fn to_int(v: V) -> V {
    match v {
        V::Float(f) if f.is_finite() => V::Int(f as i64),
        _ => V::Na,
    }
}

/// Pine rounds halves up (toward +∞), like JavaScript.
pub(crate) fn round_half_up(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Reduces the arguments `a` with `pick` (`math.max`, `math.min`): an int when all are ints, `na`
/// when any is `na`.
pub(crate) fn fold(a: &[V], pick: impl Fn(f64, f64) -> f64) -> V {
    if a.is_empty() || a.iter().any(|v| v.is_na()) {
        return V::Na;
    }
    let ints = a.iter().all(|v| matches!(v, V::Int(_)));
    let r = a.iter().map(|v| v.f()).reduce(&pick).unwrap_or(f64::NAN);
    if ints { V::Int(r as i64) } else { V::Float(r) }
}

/// Returns the 8-bit channel at bit `shift` of the colour argument in `a` (`color.r`, `color.g`,
/// `color.b`).
pub(crate) fn chan(a: &[V], shift: u32) -> V {
    arg(a, 0)
        .color()
        .map(|c| V::Float(((c >> shift) & 0xFF) as f64))
        .unwrap_or(V::Na)
}

/// `str.tostring`.
pub(crate) fn tostring(v: &V, fmt: Option<&str>, mintick: f64) -> String {
    match v {
        V::Na => "NaN".into(),
        V::Bool(b) => b.to_string(),
        V::Str(s) | V::Enum(_, s) => s.to_string(),
        V::Color(c) => format!("#{c:08X}"),
        V::Tuple(t) => format!(
            "[{}]",
            t.iter()
                .map(|x| tostring(x, fmt, mintick))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        V::Ref(_) => "object".into(),
        V::Int(i) if fmt.is_none() => i.to_string(),
        _ => {
            let f = v.f();
            match fmt {
                Some("format.mintick") => {
                    let dec = decimals_of(mintick);
                    format!("{:.*}", dec, round_half_up(f / mintick) * mintick)
                }
                Some(p) => value::fmt_pattern(f, p),
                None => value::fmt_num(f),
            }
        }
    }
}

/// Returns how many decimal places the tick size `tick` has, at most 12.
pub(crate) fn decimals_of(tick: f64) -> usize {
    let mut d = 0;
    let mut t = tick;
    while d < 12 && (t - t.round()).abs() > 1e-9 {
        t *= 10.0;
        d += 1;
    }
    d
}

/// Java-style `{0}` / `{0,number,#.##}` placeholders (`str.format`).
/// Text in single quotes is taken as it is, and `''` is a quote.
pub(crate) fn format_msg(g: &G, fmt: &str, args: &[V]) -> String {
    let mut out = String::new();
    let c: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut quoted = false;
    while i < c.len() {
        match c[i] {
            '\'' if c.get(i + 1) == Some(&'\'') => {
                out.push('\'');
                i += 2;
            }
            '\'' => {
                quoted = !quoted;
                i += 1;
            }
            '{' if !quoted => {
                let Some(e) = c[i..].iter().position(|x| *x == '}') else {
                    out.extend(&c[i..]);
                    return out;
                };
                let inner: String = c[i + 1..i + e].iter().collect();
                out.push_str(&placeholder(g, &inner, args).unwrap_or(format!("{{{inner}}}")));
                i += e + 1;
            }
            x => {
                out.push(x);
                i += 1;
            }
        }
    }
    out
}

/// Formats the `str.format` placeholder `inner` (`0`, `0,number,#.##`, `0,date`, …) with `args` and
/// `g`, or returns `None` when its index isn't a number.
pub(crate) fn placeholder(g: &G, inner: &str, args: &[V]) -> Option<String> {
    let mut parts = inner.splitn(3, ',');
    let i = parts.next()?.trim().parse::<usize>().ok()?;
    let v = args.get(i).cloned().unwrap_or_default();
    let kind = parts.next().map(|s| s.trim());
    let pat = parts.next().map(|s| s.trim());
    Some(match (kind, pat) {
        (Some("number"), Some("integer")) => value::fmt_pattern(v.f(), "#,##0"),
        (Some("number"), Some("percent")) => value::fmt_pattern(v.f(), "#,##0%"),
        (Some("number"), Some("currency")) => format!("${}", value::fmt_pattern(v.f(), "#,##0.00")),
        (Some("number"), Some(p)) => value::fmt_pattern(v.f(), p),
        (Some("number"), None) => value::fmt_pattern(v.f(), "#,##0.###"),
        (Some("date" | "time"), p) => match v.i() {
            Some(t) => format_time(t, p.unwrap_or("yyyy-MM-dd HH:mm"), &jiff::tz::TimeZone::UTC),
            None => "NaN".into(),
        },
        _ => match v {
            // Numbers are grouped and rounded to three places by default.
            V::Int(_) | V::Float(_) => value::fmt_pattern(v.f(), "#,##0.###"),
            v => text_of(g, &v, None),
        },
    })
}
