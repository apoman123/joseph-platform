// SPDX-License-Identifier: AGPL-3.0-only
//! Chords: a key with modifiers, their string syntax and display.
//!
//! The stored form is the OpenTern syntax, modifiers then key separated by
//! spaces in the fixed order `Ctrl Alt Shift`, for example `Ctrl Shift T`.
//! `Ctrl` there is the platform's primary modifier: Ctrl on Windows and
//! Linux, Cmd on macOS. Parsing is lenient (any order, `+` separators, case,
//! `Cmd`/`Mod`/`Option` spellings) but formatting is canonical, so two chords
//! that mean the same keys compare equal and print the same.

use crate::key::Key;
use std::fmt;
use std::str::FromStr;

/// The modifier keys a chord holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Modifiers {
    /// Holds the primary modifier: Ctrl on Windows and Linux, Cmd on macOS.
    pub primary: bool,
    /// Holds Alt (Option on macOS).
    pub alt: bool,
    /// Holds Shift.
    pub shift: bool,
}

impl Modifiers {
    /// Holds no modifier.
    pub const NONE: Modifiers = Modifiers {
        primary: false,
        alt: false,
        shift: false,
    };
    /// Holds only the primary modifier (Ctrl or Cmd).
    pub const PRIMARY: Modifiers = Modifiers {
        primary: true,
        alt: false,
        shift: false,
    };
    /// Holds only Alt.
    pub const ALT: Modifiers = Modifiers {
        primary: false,
        alt: true,
        shift: false,
    };
    /// Holds only Shift.
    pub const SHIFT: Modifiers = Modifiers {
        primary: false,
        alt: false,
        shift: true,
    };
    /// Holds the primary modifier and Shift.
    pub const PRIMARY_SHIFT: Modifiers = Modifiers {
        primary: true,
        alt: false,
        shift: true,
    };
    /// Holds the primary modifier and Alt.
    pub const PRIMARY_ALT: Modifiers = Modifiers {
        primary: true,
        alt: true,
        shift: false,
    };
    /// Holds Alt and Shift.
    pub const ALT_SHIFT: Modifiers = Modifiers {
        primary: false,
        alt: true,
        shift: true,
    };

    /// Returns whether no modifier is held in `self`.
    pub const fn is_none(self) -> bool {
        !self.primary && !self.alt && !self.shift
    }
}

/// A desktop platform whose conventions decide how chords are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    /// Windows: the primary modifier shows as `Ctrl`.
    Windows,
    /// Linux and other Unix desktops: the primary modifier shows as `Ctrl`.
    Linux,
    /// macOS: the primary modifier shows as `Cmd` and Alt as `Option`.
    MacOs,
}

/// A key pressed together with a set of modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    /// Holds the modifiers held with the key.
    pub modifiers: Modifiers,
    /// Holds the key itself.
    pub key: Key,
}

/// Lists the chords browsers keep for themselves (tabs and windows), with
/// the primary modifier meaning Ctrl or Cmd; pages never receive them.
const BROWSER_RESERVED: &[Chord] = &[
    Chord::new(Modifiers::PRIMARY, Key::T),
    Chord::new(Modifiers::PRIMARY, Key::N),
    Chord::new(Modifiers::PRIMARY, Key::W),
    Chord::new(Modifiers::PRIMARY, Key::Q),
    Chord::new(Modifiers::PRIMARY, Key::Tab),
    Chord::new(Modifiers::PRIMARY, Key::PageUp),
    Chord::new(Modifiers::PRIMARY, Key::PageDown),
    Chord::new(Modifiers::PRIMARY_SHIFT, Key::T),
    Chord::new(Modifiers::PRIMARY_SHIFT, Key::N),
    Chord::new(Modifiers::PRIMARY_SHIFT, Key::W),
    Chord::new(Modifiers::PRIMARY_SHIFT, Key::Q),
    Chord::new(Modifiers::PRIMARY_SHIFT, Key::Tab),
];

/// Explains why a chord string could not be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChordParseError {
    /// Reports a string with no words at all.
    #[error("the chord is empty")]
    Empty,
    /// Reports modifiers with no key, such as `Ctrl Shift`.
    #[error("the chord has modifiers but no key")]
    MissingKey,
    /// Reports a word that is neither a modifier nor a known key.
    #[error("unknown key or modifier `{0}`")]
    UnknownToken(String),
    /// Reports a second key, such as `Alt T H`; a chord holds one key.
    #[error("the chord names two keys, `{first}` and `{second}`")]
    MultipleKeys {
        /// Holds the first key named.
        first: Key,
        /// Holds the extra key named.
        second: Key,
    },
}

impl Chord {
    /// Returns the chord of `key` held with `modifiers`.
    pub const fn new(modifiers: Modifiers, key: Key) -> Chord {
        Chord { modifiers, key }
    }

    /// Returns `key` pressed with no modifier.
    pub const fn plain(key: Key) -> Chord {
        Chord::new(Modifiers::NONE, key)
    }

    /// Reads a chord from `text` such as `Ctrl Alt H`, `Alt+Shift+R`,
    /// `cmd+z` or `shift+mod+z`. Words may be separated by spaces or `+` and
    /// come in any order; `Ctrl`, `Control`, `Cmd`, `Command`, `Meta` and
    /// `Mod` all mean the primary modifier, `Option`/`Opt` mean Alt.
    ///
    /// # Errors
    ///
    /// Returns a [`ChordParseError`] when `text` is empty, has no key, names
    /// two keys or contains an unknown word.
    pub fn parse(text: &str) -> Result<Chord, ChordParseError> {
        let mut modifiers = Modifiers::NONE;
        let mut key: Option<Key> = None;
        let mut words = 0usize;
        for word in text
            .split(|c: char| c.is_whitespace() || c == '+')
            .filter(|w| !w.is_empty())
        {
            words += 1;
            let lower = word.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" | "cmd" | "command" | "meta" | "mod" => modifiers.primary = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                _ => {
                    let found = Key::from_name(word)
                        .ok_or_else(|| ChordParseError::UnknownToken(word.to_string()))?;
                    if let Some(first) = key {
                        return Err(ChordParseError::MultipleKeys {
                            first,
                            second: found,
                        });
                    }
                    key = Some(found);
                }
            }
        }
        if words == 0 {
            return Err(ChordParseError::Empty);
        }
        key.map(|key| Chord::new(modifiers, key))
            .ok_or(ChordParseError::MissingKey)
    }

    /// Returns the label of `self` for menus and tooltips on `platform`,
    /// such as `Ctrl+Shift+T` on Windows or `Cmd+Shift+T` on macOS.
    pub fn label(self, platform: Platform) -> String {
        let (primary, alt) = match platform {
            Platform::Windows | Platform::Linux => ("Ctrl", "Alt"),
            Platform::MacOs => ("Cmd", "Option"),
        };
        let mut parts = Vec::with_capacity(4);
        if self.modifiers.primary {
            parts.push(primary);
        }
        if self.modifiers.alt {
            parts.push(alt);
        }
        if self.modifiers.shift {
            parts.push("Shift");
        }
        parts.push(self.key.label());
        parts.join("+")
    }

    /// Returns `self` in the TypeScript Terminal's normalized combo form:
    /// lowercase, `+`-joined, modifiers in the order `shift`, `alt`, `mod`,
    /// for example `shift+mod+z`.
    pub fn to_combo(self) -> String {
        let mut parts = Vec::with_capacity(4);
        if self.modifiers.shift {
            parts.push("shift");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.primary {
            parts.push("mod");
        }
        parts.push(self.key.combo_name());
        parts.join("+")
    }

    /// Returns whether a user may give `self` to an action: it needs the
    /// primary modifier or Alt (plain keys and Shift with a key are typing),
    /// unless it is a function key; Esc, Delete and Backspace keep their
    /// fixed jobs whatever the modifiers.
    pub const fn is_assignable(self) -> bool {
        let fixed = matches!(self.key, Key::Escape | Key::Delete | Key::Backspace);
        !fixed && (self.modifiers.primary || self.modifiers.alt || self.key.is_function())
    }

    /// Returns whether browsers keep `self` for their own tabs and windows,
    /// so a page never receives it. The Web build shows another way to run
    /// an action bound to such a chord; the desktop app keeps the binding.
    pub fn is_browser_reserved(self) -> bool {
        BROWSER_RESERVED.contains(&self)
    }
}

impl fmt::Display for Chord {
    /// Writes the canonical stored form, such as `Ctrl Alt Shift K`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.primary {
            f.write_str("Ctrl ")?;
        }
        if self.modifiers.alt {
            f.write_str("Alt ")?;
        }
        if self.modifiers.shift {
            f.write_str("Shift ")?;
        }
        f.write_str(self.key.name())
    }
}

impl FromStr for Chord {
    /// Uses the parse error of [`Chord::parse`].
    type Err = ChordParseError;

    /// Reads a chord from `text` with [`Chord::parse`].
    fn from_str(text: &str) -> Result<Chord, ChordParseError> {
        Chord::parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses `text`, failing the test when it is not a chord.
    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    /// Checks that canonical strings read and write unchanged.
    #[test]
    fn canonical_round_trip() {
        for text in [
            "Alt T",
            "Ctrl Alt H",
            "Ctrl Shift Z",
            "Shift F",
            "Alt Shift F",
            "F5",
            "Alt PageDown",
            "Alt ArrowLeft",
            "Ctrl Shift Tab",
            "Alt 7",
        ] {
            assert_eq!(chord(text).to_string(), text);
        }
    }

    /// Checks that different spellings of the same keys compare equal.
    #[test]
    fn spellings_are_canonical() {
        let ctrl_shift_z = chord("Ctrl Shift Z");
        for text in [
            "Cmd Shift Z",
            "shift+mod+z",
            "Shift+Ctrl+Z",
            "control shift z",
            "Meta + Shift + Z",
            "Ctrl Ctrl Shift Z",
        ] {
            assert_eq!(chord(text), ctrl_shift_z, "{text}");
        }
        assert_eq!(chord("Option Esc"), chord("Alt Escape"));
    }

    /// Checks the parse errors.
    #[test]
    fn parse_errors() {
        assert_eq!(Chord::parse(""), Err(ChordParseError::Empty));
        assert_eq!(Chord::parse("  + "), Err(ChordParseError::Empty));
        assert_eq!(Chord::parse("Alt"), Err(ChordParseError::MissingKey));
        assert_eq!(
            Chord::parse("Alt Nope"),
            Err(ChordParseError::UnknownToken("Nope".into()))
        );
        assert_eq!(
            Chord::parse("Alt T H"),
            Err(ChordParseError::MultipleKeys {
                first: Key::T,
                second: Key::H
            })
        );
    }

    /// Checks the platform labels: Ctrl on Windows and Linux, Cmd on macOS.
    #[test]
    fn platform_labels() {
        let c = chord("Ctrl Alt Shift ArrowLeft");
        assert_eq!(c.label(Platform::Windows), "Ctrl+Alt+Shift+←");
        assert_eq!(c.label(Platform::Linux), "Ctrl+Alt+Shift+←");
        assert_eq!(c.label(Platform::MacOs), "Cmd+Option+Shift+←");
        assert_eq!(
            chord("Alt PageDown").label(Platform::Windows),
            "Alt+Page Down"
        );
    }

    /// Checks the TypeScript Terminal combo spelling against its defaults.
    #[test]
    fn terminal_combos() {
        assert_eq!(chord("Ctrl Shift Z").to_combo(), "shift+mod+z");
        assert_eq!(chord("Alt M").to_combo(), "alt+m");
        assert_eq!(chord("Alt Shift Q").to_combo(), "shift+alt+q");
        assert_eq!(chord("Escape").to_combo(), "escape");
        assert_eq!(chord("Ctrl Slash").to_combo(), "mod+/");
        for text in [
            "shift+mod+z",
            "alt+m",
            "shift+alt+q",
            "mod+/",
            "alt+arrowleft",
        ] {
            assert_eq!(chord(text).to_combo(), text);
        }
    }

    /// Checks which chords a user may assign.
    #[test]
    fn assignable() {
        assert!(chord("Alt T").is_assignable());
        assert!(chord("Ctrl Enter").is_assignable());
        assert!(chord("F5").is_assignable());
        assert!(!chord("Shift F").is_assignable(), "Shift+letter is typing");
        assert!(!chord("K").is_assignable());
        assert!(!chord("ArrowLeft").is_assignable());
        assert!(!chord("Alt Escape").is_assignable());
        assert!(!chord("Ctrl Delete").is_assignable());
    }

    /// Checks the browser-reserved list.
    #[test]
    fn browser_reserved() {
        for text in [
            "Ctrl T",
            "Cmd W",
            "Ctrl Tab",
            "Ctrl Shift Tab",
            "Ctrl Shift T",
            "Ctrl N",
        ] {
            assert!(chord(text).is_browser_reserved(), "{text}");
        }
        for text in ["Alt T", "Ctrl Z", "Ctrl Alt T", "Alt Tab", "Ctrl S"] {
            assert!(!chord(text).is_browser_reserved(), "{text}");
        }
    }
}
