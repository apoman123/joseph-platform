// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The v6 built-in signatures the checker uses: every function overload
//! with its parameters and the qualified types each accepts, every method,
//! variable and constant. The table (`v6.sigs`) is generated from
//! TradingView's reference data by `tools/pine_reference_signatures.py`;
//! its header describes the format.

use super::types::{Qual, T, Ty};
use std::collections::HashMap;
use std::sync::OnceLock;

/// What a parameter accepts.
#[derive(Clone, Debug)]
pub(crate) enum Accept {
    /// A value of type `T` with at most qualifier `Qual` (`int` widens to
    /// `float`).
    Ty(T, Qual),
    /// Any array, matrix or map (`array<>`).
    AnyOf(&'static str),
    /// The element type of the call's collection argument.
    Elem,
    /// The key or value type of the call's map, by parameter name.
    MapItem,
    /// Anything.
    Anything,
    /// Any enum with at most qualifier `Qual`.
    Enum(Qual),
    /// A tuple of constants (`options = [1, 2, 3]`).
    TupleOf,
}

/// A parameter of a built-in overload.
#[derive(Clone, Debug)]
pub(crate) struct Param {
    /// Its name (`length`), or the variadic list's (`number0,number1,...`).
    pub name: String,
    /// May be left out.
    pub optional: bool,
    /// Takes every remaining positional argument.
    pub variadic: bool,
    /// The types it accepts.
    pub accepts: Vec<Accept>,
}

/// One overload of a built-in function.
#[derive(Clone, Debug)]
pub(crate) struct Overload {
    /// The returned type as written in the table (generic placeholders
    /// such as `series@<elem>` are resolved per call).
    pub ret: String,
    /// The parameters in order.
    pub params: Vec<Param>,
}

/// The whole table.
#[derive(Debug, Default)]
pub(crate) struct Sigs {
    /// Overloads by function name.
    pub funcs: HashMap<String, Vec<Overload>>,
    /// Methods by name: (function called, receiver types).
    pub methods: HashMap<String, Vec<(String, Vec<T>)>>,
    /// Variables by name.
    pub vars: HashMap<String, Ty>,
    /// Constants by name.
    pub consts: HashMap<String, Ty>,
}

/// Returns the signature table, parsed on first use.
pub(crate) fn sigs() -> &'static Sigs {
    /// The parsed table.
    static SIGS: OnceLock<Sigs> = OnceLock::new();
    SIGS.get_or_init(|| {
        let mut s = parse(include_str!("v6.sigs"));
        // The reference data marks `nz()`'s replacement as required, but
        // `nz(x)` is documented and common.
        for o in s.funcs.get_mut("nz").into_iter().flatten() {
            if let Some(p) = o.params.get_mut(1) {
                p.optional = true;
            }
        }
        s
    })
}

/// Parses one accepted type (`int@S`, `array<>@-`, `<elem>@S`).
fn accept(tok: &str) -> Accept {
    let (base, q) = tok.rsplit_once('@').unwrap_or((tok, "S"));
    let q = Qual::of_letter(q.chars().next().unwrap_or('S'));
    match base {
        "<elem>" => Accept::Elem,
        "<mapitem>" => Accept::MapItem,
        "<any>" => Accept::Anything,
        "enum" => Accept::Enum(q),
        "array<>" => Accept::AnyOf("array"),
        "matrix<>" => Accept::AnyOf("matrix"),
        "map<>" => Accept::AnyOf("map"),
        b if b.starts_with('[') => Accept::TupleOf,
        b => match T::parse(b, &|_| None) {
            Some(t) => Accept::Ty(t, q),
            None => Accept::Anything,
        },
    }
}

/// Splits the accepted-type list at commas outside `<…>`.
fn split_types(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (k, c) in text.char_indices() {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&text[start..k]);
                start = k + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// Parses the table.
fn parse(text: &str) -> Sigs {
    let mut s = Sigs::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["f", name, ret, params] => {
                let params = params
                    .split(';')
                    .filter(|p| !p.is_empty())
                    .filter_map(|p| {
                        let (head, types) = p.split_once('=')?;
                        let (name, optional) = match head.strip_suffix('?') {
                            Some(n) => (n, true),
                            None => (head, false),
                        };
                        Some(Param {
                            name: name.to_string(),
                            optional,
                            variadic: name.contains("..."),
                            accepts: split_types(types).into_iter().map(accept).collect(),
                        })
                    })
                    .collect();
                s.funcs.entry(name.to_string()).or_default().push(Overload {
                    ret: ret.to_string(),
                    params,
                });
            }
            ["f", name, ret] => {
                s.funcs.entry(name.to_string()).or_default().push(Overload {
                    ret: ret.to_string(),
                    params: Vec::new(),
                });
            }
            ["m", name, func, this] => {
                let this = split_types(this)
                    .into_iter()
                    .map(|t| {
                        let base = t.split_once('@').map_or(t, |(_, b)| b);
                        match base {
                            "array<>" => T::Array(Box::new(T::Any)),
                            "matrix<>" => T::Matrix(Box::new(T::Any)),
                            "map<>" => T::Map(Box::new(T::Any), Box::new(T::Any)),
                            b => T::parse(b, &|_| None).unwrap_or(T::Any),
                        }
                    })
                    .collect();
                s.methods
                    .entry(name.to_string())
                    .or_default()
                    .push((func.to_string(), this));
            }
            ["v", name, ty] => {
                s.vars.insert(name.to_string(), Ty::from_sig(ty));
            }
            ["k", name, ty] => {
                s.consts.insert(name.to_string(), Ty::from_sig(ty));
            }
            _ => {}
        }
    }
    s
}

/// Tests the signature table.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the table holds the reference's functions with their overloads.
    #[test]
    fn the_table_loads() {
        let s = sigs();
        assert!(s.funcs.len() > 450, "{} functions", s.funcs.len());
        let sma = &s.funcs["ta.sma"][0];
        assert_eq!(sma.ret, "series@float");
        assert_eq!(sma.params[1].name, "length");
        assert!(matches!(
            sma.params[1].accepts[0],
            Accept::Ty(T::Int, Qual::Series)
        ));
        assert!(s.funcs["math.max"][0].params[0].variadic);
        assert_eq!(s.vars["close"].to_string(), "series float");
        assert_eq!(s.consts["plot.style_line"].to_string(), "const plot_style");
        assert!(s.methods["push"].iter().any(|(f, _)| f == "array.push"));
    }
}
