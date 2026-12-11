// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Compiler annotations: the documentation a script writes in `//@…`
//! comments, kept for editor hovers and generated library documentation.
//!
//! `//@description` documents the script; `//@function`, `//@param` and
//! `//@returns` the function or method below them; `//@type` and
//! `//@field` a user-defined type; `//@enum` and `//@field` an enum;
//! `//@variable` a declaration. An annotation's text continues on the
//! following `//` lines until the next annotation or code line, as in the
//! Pine Editor. Annotations never change how a script compiles or runs.
//! `//@version` and `//@strategy_alert_message` are read elsewhere.
//!
//! Written for Joseph; OpenTern dropped annotations with the comments.

use serde::{Deserialize, Serialize};

/// What a documented declaration is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    /// A function or method.
    Function,
    /// A user-defined type.
    Type,
    /// An enum.
    Enum,
    /// A variable.
    Variable,
}

/// The documentation of one declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doc {
    /// What it documents.
    pub kind: DocKind,
    /// The declared name (`f`, `Point`, `len`).
    pub name: String,
    /// The 1-based line of the declaration.
    pub line: usize,
    /// The `@function`, `@type`, `@enum` or `@variable` text.
    pub description: String,
    /// `@param` texts by parameter name, in order.
    pub params: Vec<(String, String)>,
    /// The `@returns` text.
    pub returns: Option<String>,
    /// `@field` texts by field or member name, in order.
    pub fields: Vec<(String, String)>,
}

/// A script's documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Docs {
    /// The `@description` text.
    pub description: Option<String>,
    /// The documented declarations, in source order.
    pub items: Vec<Doc>,
}

/// One annotation being read: its kind, the name it starts with (for
/// `@param` and `@field`) and its text.
type Pending = (String, Option<String>, String);

/// Returns the documentation the annotations of `src` give.
pub fn docs(src: &str) -> Docs {
    let mut out = Docs::default();
    let mut pending: Vec<Pending> = Vec::new();
    for (n, raw) in src.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if let Some(comment) = line.strip_prefix("//") {
            let body = comment.trim_start();
            if let Some(rest) = body.strip_prefix('@') {
                let (kind, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let kind = kind.trim_end_matches(':').to_string();
                if kind.starts_with("version") || kind == "strategy_alert_message" {
                    continue;
                }
                let text = text.trim();
                let (name, text) = if matches!(kind.as_str(), "param" | "field") {
                    let (name, text) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
                    (Some(name.to_string()), text.trim().to_string())
                } else {
                    (None, text.to_string())
                };
                if kind == "description" {
                    out.description = Some(text);
                    continue;
                }
                pending.push((kind, name, text));
            } else if let Some(last) = pending.last_mut()
                && !body.is_empty()
            {
                // A continuation line of the last annotation.
                if !last.2.is_empty() {
                    last.2.push(' ');
                }
                last.2.push_str(body.trim());
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if !pending.is_empty() {
            if let Some((kind, name)) = declared(line) {
                out.items
                    .push(collect(kind, name, n + 1, std::mem::take(&mut pending)));
            }
            pending.clear();
        }
    }
    out
}

/// Builds a [`Doc`] from the annotations above a declaration.
fn collect(kind: DocKind, name: String, line: usize, notes: Vec<Pending>) -> Doc {
    let mut doc = Doc {
        kind,
        name,
        line,
        description: String::new(),
        params: Vec::new(),
        returns: None,
        fields: Vec::new(),
    };
    for (k, name, text) in notes {
        match (k.as_str(), name) {
            ("param", Some(n)) => doc.params.push((n, text)),
            ("field", Some(n)) => doc.fields.push((n, text)),
            ("returns", _) => doc.returns = Some(text),
            ("function" | "type" | "enum" | "variable", _) => doc.description = text,
            _ => {}
        }
    }
    doc
}

/// Returns what the code line `line` declares and its name, if anything.
fn declared(line: &str) -> Option<(DocKind, String)> {
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let word = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
            .collect()
    };
    if let Some(rest) = line.strip_prefix("type ") {
        return Some((DocKind::Type, word(rest.trim())));
    }
    if let Some(rest) = line.strip_prefix("enum ") {
        return Some((DocKind::Enum, word(rest.trim())));
    }
    let rest = line.strip_prefix("method ").unwrap_or(line);
    let name = word(rest);
    if !name.is_empty() && rest[name.len()..].starts_with('(') && rest.contains("=>") {
        return Some((DocKind::Function, name));
    }
    // [var|varip] [qualifier] [type] name = …
    let lhs = line
        .split_once(":=")
        .map_or_else(|| line.split_once('=').map(|(l, _)| l), |_| None)?;
    let lhs = lhs.trim();
    if lhs.starts_with('[') {
        return Some((DocKind::Variable, lhs.trim_matches(['[', ']']).to_string()));
    }
    let name = lhs.split_whitespace().last()?;
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| (DocKind::Variable, name.to_string()))
}

/// Tests reading annotations.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks every annotation lands on its declaration.
    #[test]
    fn annotations_document_declarations() {
        let src = "//@version=6
// @description Helpers for averages.
library(\"Avg\")
//@function Returns the mean of `a` and `b`,
//          rounded to the tick.
//@param a The first value.
//@param b The second value.
//@returns The mean.
export mean(float a, float b) => math.round_to_mintick((a + b) / 2)
//@type A price point.
//@field index The bar.
//@field price The price.
type Point
    int index
    float price
//@enum Directions.
enum Dir
    up
//@variable The length.
var int LEN = 14
plot(close)";
        let d = docs(src);
        assert_eq!(d.description.as_deref(), Some("Helpers for averages."));
        assert_eq!(d.items.len(), 4);
        let f = &d.items[0];
        assert_eq!(
            (f.kind, f.name.as_str(), f.line),
            (DocKind::Function, "mean", 9)
        );
        assert_eq!(
            f.description,
            "Returns the mean of `a` and `b`, rounded to the tick."
        );
        assert_eq!(f.params[1], ("b".into(), "The second value.".into()));
        assert_eq!(f.returns.as_deref(), Some("The mean."));
        assert_eq!(d.items[1].fields.len(), 2);
        assert_eq!(
            (d.items[2].kind, d.items[2].name.as_str()),
            (DocKind::Enum, "Dir")
        );
        assert_eq!(
            (d.items[3].kind, d.items[3].name.as_str()),
            (DocKind::Variable, "LEN")
        );
    }
}
