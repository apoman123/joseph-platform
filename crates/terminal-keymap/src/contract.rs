// SPDX-License-Identifier: MIT
//! The keymap contract the TypeScript Terminal reads: every action with its
//! default chord, the key table and the chords browsers keep, as JSON.
//!
//! The checked-in copy lives at [`CONTRACT_PATH`]; the `export-keymap`
//! binary writes it and the `keymap_contract` test fails when it is stale.
//! The JSON is printed the way `JSON.stringify(value, null, 2)` prints it,
//! with a final newline, so the file diffs cleanly.

use crate::action::{ActionId, Category};
use crate::chord::{Chord, Modifiers};
use crate::context::{ContextBinding, FocusContext, KeyPattern, Precedence, Target};
use crate::key::Key;
use std::fmt::Write as _;

/// The contract format version; it grows when a field changes meaning or
/// goes away (new fields keep the version).
pub const CONTRACT_VERSION: u32 = 1;

/// The path of the checked-in contract, relative to the repository root.
pub const CONTRACT_PATH: &str = "joseph-terminal/packages/contracts/keymap/default-keymap.json";

/// A JSON value with object members in insertion order.
enum Json {
    /// The `null` literal.
    Null,
    /// A `true` or `false` literal.
    Bool(bool),
    /// A non-negative integer.
    Number(u32),
    /// A string.
    Str(String),
    /// An array.
    Array(Vec<Json>),
    /// An object whose members keep the given order.
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    /// Returns `text` as a JSON string value.
    fn str(text: &str) -> Json {
        Json::Str(text.to_string())
    }

    /// Returns `value` as a JSON string, or `null` when it is `None`.
    fn optional(value: Option<String>) -> Json {
        value.map_or(Json::Null, Json::Str)
    }

    /// Appends `self` to `out` indented by `depth` levels of two spaces.
    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Json::Number(value) => {
                let _ = write!(out, "{value}");
            }
            Json::Str(text) => write_string(out, text),
            Json::Array(items) if items.is_empty() => out.push_str("[]"),
            Json::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    newline(out, depth + 1);
                    item.write(out, depth + 1);
                }
                newline(out, depth);
                out.push(']');
            }
            Json::Object(members) if members.is_empty() => out.push_str("{}"),
            Json::Object(members) => {
                out.push('{');
                for (index, (name, value)) in members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    newline(out, depth + 1);
                    write_string(out, name);
                    out.push_str(": ");
                    value.write(out, depth + 1);
                }
                newline(out, depth);
                out.push('}');
            }
        }
    }
}

/// Appends a line break and `depth` levels of two-space indent to `out`.
fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// Appends `text` to `out` as a quoted JSON string.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Returns `chord` as a contract object with its stored form and combo.
fn chord_object(chord: Chord) -> Json {
    Json::Object(vec![
        ("chord", Json::Str(chord.to_string())),
        ("combo", Json::Str(chord.to_combo())),
    ])
}

/// Returns the contract entry of `action`.
fn action_object(action: ActionId) -> Json {
    let default = action.default_chord();
    Json::Object(vec![
        ("id", Json::str(action.id())),
        ("title", Json::str(action.title())),
        ("category", Json::str(action.category().id())),
        ("chord", Json::optional(default.map(|c| c.to_string()))),
        ("combo", Json::optional(default.map(Chord::to_combo))),
        (
            "browserReserved",
            Json::Bool(default.is_some_and(Chord::is_browser_reserved)),
        ),
        (
            "webAlternative",
            action.web_alternative().map_or(Json::Null, chord_object),
        ),
    ])
}

/// Returns the contract entry of one fixed key of a focus context.
///
/// `pattern` is `exact` (with the chord and combo), `anyDigit` or
/// `anyLetter` (chord and combo `null`); exactly one of `command` (a
/// [`ContextCommand`](crate::ContextCommand) ID) and `action` (an
/// [`ActionId`] ID) is set.
fn binding_object(binding: &ContextBinding) -> Json {
    let (pattern, chord) = match binding.pattern {
        KeyPattern::Exact(chord) => ("exact", Some(chord)),
        KeyPattern::AnyDigit => ("anyDigit", None),
        KeyPattern::AnyLetter => ("anyLetter", None),
    };
    let (command, action) = match binding.target {
        Target::Command(command) => (Some(command.id()), None),
        Target::Action(action) => (None, Some(action.id())),
    };
    Json::Object(vec![
        ("pattern", Json::str(pattern)),
        ("chord", Json::optional(chord.map(|c| c.to_string()))),
        ("combo", Json::optional(chord.map(Chord::to_combo))),
        ("command", Json::optional(command.map(str::to_owned))),
        ("action", Json::optional(action.map(str::to_owned))),
        (
            "precedence",
            Json::str(match binding.precedence {
                Precedence::Override => "override",
                Precedence::Fallback => "fallback",
            }),
        ),
    ])
}

/// Returns the contract entry of `context`: its ID, parent ID, whether
/// global bindings may fire in it and its own fixed keys.
fn context_object(context: FocusContext) -> Json {
    Json::Object(vec![
        ("id", Json::str(context.id())),
        (
            "parent",
            Json::optional(context.parent().map(|p| p.id().to_owned())),
        ),
        (
            "allowsGlobalBindings",
            Json::Bool(context.allows_global_bindings()),
        ),
        (
            "bindings",
            Json::Array(context.bindings().iter().map(binding_object).collect()),
        ),
    ])
}

/// Lists every modifier set a chord can hold.
const MODIFIER_SETS: [Modifiers; 8] = {
    let mut sets = [Modifiers::NONE; 8];
    let mut bits = 0;
    while bits < 8 {
        sets[bits] = Modifiers {
            primary: bits & 1 != 0,
            alt: bits & 2 != 0,
            shift: bits & 4 != 0,
        };
        bits += 1;
    }
    sets
};

/// Returns the combos of every chord browsers keep for themselves.
fn browser_reserved_combos() -> Vec<Json> {
    MODIFIER_SETS
        .into_iter()
        .flat_map(|modifiers| Key::ALL.iter().map(move |key| Chord::new(modifiers, *key)))
        .filter(|chord| chord.is_browser_reserved())
        .map(|chord| Json::Str(chord.to_combo()))
        .collect()
}

/// Returns the combo spelling of every key matching `keep`.
fn key_combos(keep: impl Fn(Key) -> bool) -> Vec<Json> {
    Key::ALL
        .iter()
        .copied()
        .filter(|key| keep(*key))
        .map(|key| Json::str(key.combo_name()))
        .collect()
}

/// Returns the keymap contract as pretty-printed JSON ending in a newline.
///
/// It holds the format version, the categories in sheet order, the key
/// table (stored name, combo spelling and label), the keys that can never
/// be assigned, the keys assignable without a modifier, the combos browsers
/// keep, and the 73 actions in [`ActionId::ALL`] order, each with its ID,
/// title, category, default chord and combo (`null` when unbound), whether
/// browsers keep that default and the Web alternative chord, then the 14
/// focus contexts in [`FocusContext::ALL`] order with their parent, whether
/// global bindings may fire and their fixed, non-configurable keys.
pub fn default_keymap_json() -> String {
    let categories = Category::ALL
        .into_iter()
        .map(|category| {
            Json::Object(vec![
                ("id", Json::str(category.id())),
                ("title", Json::str(category.title())),
            ])
        })
        .collect();
    let keys = Key::ALL
        .iter()
        .map(|key| {
            Json::Object(vec![
                ("name", Json::str(key.name())),
                ("combo", Json::str(key.combo_name())),
                ("label", Json::str(key.label())),
            ])
        })
        .collect();
    let contract = Json::Object(vec![
        (
            "$comment",
            Json::str(
                "Generated by `cargo run -p joseph-terminal-keymap --bin export-keymap`; do not edit.",
            ),
        ),
        ("version", Json::Number(CONTRACT_VERSION)),
        ("categories", Json::Array(categories)),
        ("keys", Json::Array(keys)),
        (
            "unassignableKeys",
            Json::Array(key_combos(|key| {
                !Chord::new(Modifiers::PRIMARY, key).is_assignable()
            })),
        ),
        (
            "plainAssignableKeys",
            Json::Array(key_combos(|key| Chord::plain(key).is_assignable())),
        ),
        ("browserReserved", Json::Array(browser_reserved_combos())),
        (
            "actions",
            Json::Array(ActionId::ALL.into_iter().map(action_object).collect()),
        ),
        (
            "contexts",
            Json::Array(FocusContext::ALL.into_iter().map(context_object).collect()),
        ),
    ]);
    let mut out = String::new();
    contract.write(&mut out, 0);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the printer against the layout of `JSON.stringify(v, null, 2)`.
    #[test]
    fn prints_like_json_stringify() {
        let value = Json::Object(vec![
            ("a", Json::Array(vec![Json::Number(1), Json::Null])),
            ("b", Json::Array(Vec::new())),
            ("c", Json::Object(Vec::new())),
            ("d", Json::str("q\"\\\n\u{1}")),
            ("e", Json::Bool(false)),
        ]);
        let mut out = String::new();
        value.write(&mut out, 0);
        assert_eq!(
            out,
            "{\n  \"a\": [\n    1,\n    null\n  ],\n  \"b\": [],\n  \"c\": {},\n  \"d\": \"q\\\"\\\\\\n\\u0001\",\n  \"e\": false\n}"
        );
    }

    /// Checks the derived key classes and browser-reserved combos.
    #[test]
    fn derived_lists() {
        let json = default_keymap_json();
        assert!(json.contains(
            "\"unassignableKeys\": [\n    \"escape\",\n    \"backspace\",\n    \"delete\"\n  ]"
        ));
        let reserved = browser_reserved_combos();
        assert_eq!(reserved.len(), 12);
        assert!(json.contains("\"mod+t\""));
        assert!(json.contains("\"shift+mod+tab\""));
        assert_eq!(json.matches("\"id\": ").count(), 73 + 5 + 14);
        assert!(json.contains("\"command\": \"editor.comment.toggle\""));
        assert!(json.ends_with("}\n"));
    }
}
