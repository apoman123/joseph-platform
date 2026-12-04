// SPDX-License-Identifier: AGPL-3.0-only
//! Keys a chord can name, with their stored names, aliases and labels.
//!
//! Stored names follow the OpenTern chord syntax (`A`, `7`, `F5`, `Tab`,
//! `PageDown`, `ArrowLeft`, `Slash`, ...). [`Key::from_name`] also accepts
//! common aliases (`Esc`, `Return`, `Left`, `PgDn`), DOM `KeyboardEvent.code`
//! values (`KeyA`, `Digit7`) and the punctuation characters themselves, all
//! ignoring ASCII case.

/// Declares [`Key`] with its canonical name, display label and Terminal combo
/// spelling from one table, so the three can never drift apart.
macro_rules! keys {
    ($($variant:ident => $name:literal, $label:literal, $combo:literal;)*) => {
        /// A key on the keyboard, independent of modifiers and layout.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Key {
            $(
                #[doc = concat!("The `", $name, "` key.")]
                $variant,
            )*
        }

        impl Key {
            /// Lists every key in declaration order.
            pub const ALL: &'static [Key] = &[$(Key::$variant),*];

            /// Returns the stored name of `self`, as written in chord strings.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Key::$variant => $name,)*
                }
            }

            /// Returns the short label of `self` for menus and tooltips.
            pub const fn label(self) -> &'static str {
                match self {
                    $(Key::$variant => $label,)*
                }
            }

            /// Returns the lowercase spelling of `self` used by the TypeScript
            /// Terminal's normalized combos (the DOM `KeyboardEvent.key`
            /// value, lowercased, except `plus` for `+`, which joins the
            /// parts of a combo).
            pub const fn combo_name(self) -> &'static str {
                match self {
                    $(Key::$variant => $combo,)*
                }
            }
        }
    };
}

keys! {
    A => "A", "A", "a";
    B => "B", "B", "b";
    C => "C", "C", "c";
    D => "D", "D", "d";
    E => "E", "E", "e";
    F => "F", "F", "f";
    G => "G", "G", "g";
    H => "H", "H", "h";
    I => "I", "I", "i";
    J => "J", "J", "j";
    K => "K", "K", "k";
    L => "L", "L", "l";
    M => "M", "M", "m";
    N => "N", "N", "n";
    O => "O", "O", "o";
    P => "P", "P", "p";
    Q => "Q", "Q", "q";
    R => "R", "R", "r";
    S => "S", "S", "s";
    T => "T", "T", "t";
    U => "U", "U", "u";
    V => "V", "V", "v";
    W => "W", "W", "w";
    X => "X", "X", "x";
    Y => "Y", "Y", "y";
    Z => "Z", "Z", "z";
    Digit0 => "0", "0", "0";
    Digit1 => "1", "1", "1";
    Digit2 => "2", "2", "2";
    Digit3 => "3", "3", "3";
    Digit4 => "4", "4", "4";
    Digit5 => "5", "5", "5";
    Digit6 => "6", "6", "6";
    Digit7 => "7", "7", "7";
    Digit8 => "8", "8", "8";
    Digit9 => "9", "9", "9";
    F1 => "F1", "F1", "f1";
    F2 => "F2", "F2", "f2";
    F3 => "F3", "F3", "f3";
    F4 => "F4", "F4", "f4";
    F5 => "F5", "F5", "f5";
    F6 => "F6", "F6", "f6";
    F7 => "F7", "F7", "f7";
    F8 => "F8", "F8", "f8";
    F9 => "F9", "F9", "f9";
    F10 => "F10", "F10", "f10";
    F11 => "F11", "F11", "f11";
    F12 => "F12", "F12", "f12";
    ArrowLeft => "ArrowLeft", "←", "arrowleft";
    ArrowRight => "ArrowRight", "→", "arrowright";
    ArrowUp => "ArrowUp", "↑", "arrowup";
    ArrowDown => "ArrowDown", "↓", "arrowdown";
    Escape => "Escape", "Esc", "escape";
    Tab => "Tab", "Tab", "tab";
    Backspace => "Backspace", "Backspace", "backspace";
    Enter => "Enter", "Enter", "enter";
    Space => "Space", "Space", "space";
    Insert => "Insert", "Insert", "insert";
    Delete => "Delete", "Delete", "delete";
    Home => "Home", "Home", "home";
    End => "End", "End", "end";
    PageUp => "PageUp", "Page Up", "pageup";
    PageDown => "PageDown", "Page Down", "pagedown";
    Minus => "Minus", "-", "-";
    Equals => "Equals", "=", "=";
    Plus => "Plus", "+", "plus";
    Comma => "Comma", ",", ",";
    Period => "Period", ".", ".";
    Slash => "Slash", "/", "/";
    Backslash => "Backslash", "\\", "\\";
    Semicolon => "Semicolon", ";", ";";
    Quote => "Quote", "'", "'";
    Backtick => "Backtick", "`", "`";
    OpenBracket => "OpenBracket", "[", "[";
    CloseBracket => "CloseBracket", "]", "]";
}

/// Maps alternative spellings (lowercase) to keys, beyond the canonical
/// names and combo spellings.
const ALIASES: &[(&str, Key)] = &[
    ("esc", Key::Escape),
    ("return", Key::Enter),
    ("del", Key::Delete),
    ("ins", Key::Insert),
    ("left", Key::ArrowLeft),
    ("right", Key::ArrowRight),
    ("up", Key::ArrowUp),
    ("down", Key::ArrowDown),
    ("pgup", Key::PageUp),
    ("pgdn", Key::PageDown),
    ("pagedn", Key::PageDown),
    ("spacebar", Key::Space),
    ("equal", Key::Equals),
    ("backquote", Key::Backtick),
    ("bracketleft", Key::OpenBracket),
    ("bracketright", Key::CloseBracket),
    ("+", Key::Plus),
];

impl Key {
    /// Returns the key named `name`, ignoring ASCII case: a stored name, a
    /// Terminal combo spelling, a DOM `code` such as `KeyA` or `Digit7`, or
    /// an alias such as `Esc`. Returns `None` for anything else.
    pub fn from_name(name: &str) -> Option<Key> {
        if name.is_empty() {
            return None;
        }
        let by_table = Key::ALL.iter().copied().find(|key| {
            key.name().eq_ignore_ascii_case(name) || key.combo_name().eq_ignore_ascii_case(name)
        });
        if by_table.is_some() {
            return by_table;
        }
        let lower = name.to_ascii_lowercase();
        if let Some((_, key)) = ALIASES.iter().find(|(alias, _)| *alias == lower) {
            return Some(*key);
        }
        let code = lower
            .strip_prefix("key")
            .filter(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_lowercase())
            .or_else(|| {
                lower
                    .strip_prefix("digit")
                    .filter(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
            })?;
        Key::ALL
            .iter()
            .copied()
            .find(|key| key.combo_name() == code)
    }

    /// Returns whether `self` is a letter `A` to `Z`.
    pub const fn is_letter(self) -> bool {
        (self as u8) <= (Key::Z as u8)
    }

    /// Returns whether `self` is a digit `0` to `9` on the main row.
    pub const fn is_digit(self) -> bool {
        (self as u8) >= (Key::Digit0 as u8) && (self as u8) <= (Key::Digit9 as u8)
    }

    /// Returns whether `self` is a function key `F1` to `F12`.
    pub const fn is_function(self) -> bool {
        (self as u8) >= (Key::F1 as u8) && (self as u8) <= (Key::F12 as u8)
    }

    /// Returns the value 0 to 9 when `self` is a digit key.
    pub const fn digit(self) -> Option<u8> {
        if self.is_digit() {
            Some(self as u8 - Key::Digit0 as u8)
        } else {
            None
        }
    }
}

impl std::fmt::Display for Key {
    /// Writes the stored name of the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that every key reads back from its stored name and its combo
    /// spelling.
    #[test]
    fn names_round_trip() {
        for key in Key::ALL {
            assert_eq!(Key::from_name(key.name()), Some(*key), "{key:?}");
            assert_eq!(Key::from_name(key.combo_name()), Some(*key), "{key:?}");
        }
    }

    /// Checks that names are unique ignoring case, so parsing is unambiguous.
    #[test]
    fn names_are_unique() {
        for (i, a) in Key::ALL.iter().enumerate() {
            for b in &Key::ALL[i + 1..] {
                assert!(!a.name().eq_ignore_ascii_case(b.name()), "{a:?} {b:?}");
                assert_ne!(a.combo_name(), b.combo_name(), "{a:?} {b:?}");
            }
        }
    }

    /// Checks aliases, DOM codes and case-insensitive spellings.
    #[test]
    fn aliases_and_codes() {
        assert_eq!(Key::from_name("Esc"), Some(Key::Escape));
        assert_eq!(Key::from_name("return"), Some(Key::Enter));
        assert_eq!(Key::from_name("PgDn"), Some(Key::PageDown));
        assert_eq!(Key::from_name("KeyQ"), Some(Key::Q));
        assert_eq!(Key::from_name("Digit7"), Some(Key::Digit7));
        assert_eq!(Key::from_name("t"), Some(Key::T));
        assert_eq!(Key::from_name("/"), Some(Key::Slash));
        assert_eq!(Key::from_name("+"), Some(Key::Plus));
        assert_eq!(Key::from_name("plus"), Some(Key::Plus));
        assert_eq!(Key::from_name("pagedown"), Some(Key::PageDown));
        assert_eq!(Key::from_name("Keyboard"), None);
        assert_eq!(Key::from_name("Nope"), None);
        assert_eq!(Key::from_name(""), None);
    }

    /// Checks the letter, digit and function key classes.
    #[test]
    fn classes() {
        assert!(Key::A.is_letter() && Key::Z.is_letter() && !Key::Digit0.is_letter());
        assert!(Key::Digit0.is_digit() && Key::Digit9.is_digit() && !Key::F1.is_digit());
        assert!(Key::F1.is_function() && Key::F12.is_function() && !Key::Tab.is_function());
        assert_eq!(Key::Digit7.digit(), Some(7));
        assert_eq!(Key::A.digit(), None);
        assert_eq!(Key::ALL.iter().filter(|k| k.is_letter()).count(), 26);
        assert_eq!(Key::ALL.iter().filter(|k| k.is_digit()).count(), 10);
    }
}
