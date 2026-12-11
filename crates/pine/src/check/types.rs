// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine's qualified types: a type ([`T`]) and a qualifier ([`Qual`]).
//!
//! Value types (`int`, `float`, `bool`, `color`, `string`, enums and the
//! unique types of some built-in parameters such as `plot_style`) take any
//! qualifier; reference types (drawings, `chart.point`, collections and
//! user-defined types) are always `series`. [`T::Any`] stands for a type the
//! checker could not work out; it is compatible with everything, so an
//! unknown never rejects a script.

use std::fmt;
use std::sync::Arc as Rc;

/// A type qualifier, weakest first: `const < input < simple < series`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Qual {
    /// Known when the script compiles.
    Const,
    /// Known when the inputs are set.
    Input,
    /// Known on the first bar and fixed after it.
    Simple,
    /// May change on every bar.
    Series,
}

impl Qual {
    /// Returns the qualifier's keyword.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Qual::Const => "const",
            Qual::Input => "input",
            Qual::Simple => "simple",
            Qual::Series => "series",
        }
    }

    /// Returns the qualifier of a keyword (`const`, `simple`, `series`).
    pub(crate) fn of(word: &str) -> Option<Qual> {
        Some(match word {
            "const" => Qual::Const,
            "input" => Qual::Input,
            "simple" => Qual::Simple,
            "series" => Qual::Series,
            _ => return None,
        })
    }

    /// Returns the qualifier from the signature table's letter.
    pub(crate) fn of_letter(c: char) -> Qual {
        match c {
            'c' => Qual::Const,
            'i' => Qual::Input,
            's' => Qual::Simple,
            _ => Qual::Series,
        }
    }
}

/// A type without its qualifier.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum T {
    /// Not known: compatible with everything.
    Any,
    /// The `na` literal before it takes the type it's used as.
    Na,
    /// No value (`plotshape()`, `alert()`, …).
    Void,
    /// `int`.
    Int,
    /// `float`.
    Float,
    /// `bool`.
    Bool,
    /// `string`.
    Str,
    /// `color`.
    Color,
    /// A unique type of some built-in parameters: `plot_style`,
    /// `plot_display`, `sort_order`, `barmerge_gaps`, …
    Unique(Rc<str>),
    /// A built-in reference type: `line`, `label`, `box`, `table`,
    /// `linefill`, `polyline`, `chart.point`, `plot`, `hline`,
    /// `footprint`, `volume_row`.
    Obj(Rc<str>),
    /// `array<T>`.
    Array(Box<T>),
    /// `matrix<T>`.
    Matrix(Box<T>),
    /// `map<K, V>`.
    Map(Box<T>, Box<T>),
    /// A user-defined type, by name.
    Udt(Rc<str>),
    /// An enum, by name.
    Enum(Rc<str>),
    /// Several values (`[a, b]`), each with its qualified type.
    Tuple(Vec<Ty>),
}

/// The built-in reference types.
pub(crate) const OBJECTS: [&str; 11] = [
    "line",
    "label",
    "box",
    "table",
    "linefill",
    "polyline",
    "chart.point",
    "plot",
    "hline",
    "footprint",
    "volume_row",
];

/// The built-in unique types (values only some parameters take).
pub(crate) const UNIQUES: [&str; 13] = [
    "plot_style",
    "plot_display",
    "plot_simple_display",
    "plot_line_style",
    "hline_style",
    "scale_type",
    "barmerge_gaps",
    "barmerge_lookahead",
    "sort_order",
    "strategy_direction",
    "settlement",
    "backadjustment",
    "text_format",
];

impl T {
    /// Returns whether values of this type are references (always `series`).
    pub(crate) fn is_reference(&self) -> bool {
        matches!(
            self,
            T::Obj(_) | T::Array(_) | T::Matrix(_) | T::Map(..) | T::Udt(_)
        )
    }

    /// Returns whether this is `int` or `float`.
    pub(crate) fn is_numeric(&self) -> bool {
        matches!(self, T::Int | T::Float)
    }

    /// Returns whether the type is not known or is `na`.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, T::Any | T::Na)
    }

    /// Parses a type as written in source (`float`, `array<int>`,
    /// `map<string, Point>`, `lib.Type`); `resolve` names user types and
    /// enums. Returns `None` for an unknown name.
    pub(crate) fn parse(text: &str, resolve: &dyn Fn(&str) -> Option<T>) -> Option<T> {
        let text = text.trim();
        if let Some(inner) = generic(text, "array") {
            return Some(T::Array(Box::new(T::parse(inner, resolve)?)));
        }
        if let Some(inner) = generic(text, "matrix") {
            return Some(T::Matrix(Box::new(T::parse(inner, resolve)?)));
        }
        if let Some(inner) = generic(text, "map") {
            let (k, v) = split_top(inner)?;
            return Some(T::Map(
                Box::new(T::parse(k, resolve)?),
                Box::new(T::parse(v, resolve)?),
            ));
        }
        if let Some(base) = text.strip_suffix("[]") {
            return Some(T::Array(Box::new(T::parse(base, resolve)?)));
        }
        Some(match text {
            "int" => T::Int,
            "float" => T::Float,
            "bool" => T::Bool,
            "string" => T::Str,
            "color" => T::Color,
            _ => {
                if let Some(t) = resolve(text) {
                    return Some(t);
                }
                if OBJECTS.contains(&text) {
                    T::Obj(text.into())
                } else if UNIQUES.contains(&text) {
                    T::Unique(text.into())
                } else {
                    return None;
                }
            }
        })
    }
}

/// Returns `inner` of `name<inner>`.
fn generic<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.strip_prefix(name)?
        .trim_start()
        .strip_prefix('<')?
        .strip_suffix('>')
}

/// Splits `a, b` at its top-level comma.
fn split_top(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    for (k, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => return Some((&text[..k], &text[k + 1..])),
            _ => {}
        }
    }
    None
}

impl fmt::Display for T {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            T::Any => f.write_str("any"),
            T::Na => f.write_str("na"),
            T::Void => f.write_str("void"),
            T::Int => f.write_str("int"),
            T::Float => f.write_str("float"),
            T::Bool => f.write_str("bool"),
            T::Str => f.write_str("string"),
            T::Color => f.write_str("color"),
            T::Unique(n) | T::Obj(n) | T::Udt(n) | T::Enum(n) => f.write_str(n),
            T::Array(e) => write!(f, "array<{e}>"),
            T::Matrix(e) => write!(f, "matrix<{e}>"),
            T::Map(k, v) => write!(f, "map<{k}, {v}>"),
            T::Tuple(items) => {
                f.write_str("[")?;
                for (k, t) in items.iter().enumerate() {
                    if k > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{t}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// A qualified type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Ty {
    /// The type.
    pub t: T,
    /// The qualifier; `series` for reference types.
    pub q: Qual,
}

impl Ty {
    /// Returns the qualified type `t` with `q` (`series` for references).
    pub(crate) fn new(t: T, q: Qual) -> Ty {
        let q = if t.is_reference() { Qual::Series } else { q };
        Ty { t, q }
    }

    /// Returns a type the checker does not know.
    pub(crate) fn any() -> Ty {
        Ty {
            t: T::Any,
            q: Qual::Const,
        }
    }

    /// Returns `void`.
    pub(crate) fn void() -> Ty {
        Ty {
            t: T::Void,
            q: Qual::Series,
        }
    }

    /// Returns a `const` value of type `t`.
    pub(crate) fn konst(t: T) -> Ty {
        Ty::new(t, Qual::Const)
    }

    /// Returns a `series` value of type `t`.
    pub(crate) fn series(t: T) -> Ty {
        Ty::new(t, Qual::Series)
    }

    /// Returns this type with at least qualifier `q`.
    pub(crate) fn at_least(mut self, q: Qual) -> Ty {
        self.q = self.q.max(q);
        if let T::Tuple(items) = &mut self.t {
            for it in items {
                it.q = it.q.max(q);
            }
        }
        self
    }

    /// Parses a type from the signature table: `series@float`, `array<int>`,
    /// `plot`, `[series@float,series@float]`.
    pub(crate) fn from_sig(text: &str) -> Ty {
        if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            let items = inner.split(',').map(Ty::from_sig).collect::<Vec<_>>();
            let q = items.iter().map(|t| t.q).max().unwrap_or(Qual::Series);
            return Ty {
                t: T::Tuple(items),
                q,
            };
        }
        let (q, base) = match text.split_once('@') {
            Some((q, b)) => (Qual::of(q).unwrap_or(Qual::Series), b),
            None => (Qual::Series, text),
        };
        let t = T::parse(base, &|_| None).unwrap_or(match base {
            "void" => T::Void,
            "na" => T::Na,
            _ => T::Any,
        });
        Ty::new(t, q)
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.t {
            T::Array(_) | T::Matrix(_) | T::Map(..) | T::Tuple(_) | T::Void | T::Any => {
                write!(f, "{}", self.t)
            }
            T::Na => f.write_str("na"),
            t => write!(f, "{} {t}", self.q.name()),
        }
    }
}

/// Tests type parsing and display.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks written types parse into the right shape and print back.
    #[test]
    fn types_parse_and_print() {
        let none = |_: &str| None;
        let t = T::parse("map<string, array<float>>", &none).expect("valid type");
        assert_eq!(t.to_string(), "map<string, array<float>>");
        assert_eq!(T::parse("int[]", &none), Some(T::Array(Box::new(T::Int))));
        assert_eq!(T::parse("Point", &none), None);
        let udt = |n: &str| (n == "Point").then(|| T::Udt("Point".into()));
        assert_eq!(
            T::parse("array<Point>", &udt).map(|t| t.to_string()),
            Some("array<Point>".into())
        );
        assert_eq!(Ty::from_sig("simple@int").to_string(), "simple int");
        assert_eq!(Ty::from_sig("series@label").to_string(), "series label");
        assert_eq!(Ty::from_sig("array<float>").to_string(), "array<float>");
        assert!(
            Qual::Const < Qual::Input && Qual::Input < Qual::Simple && Qual::Simple < Qual::Series
        );
    }
}
