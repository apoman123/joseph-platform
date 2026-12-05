// SPDX-License-Identifier: AGPL-3.0-only
//! Platform keyboard conventions: physical modifiers to Terminal chords and
//! native menu accelerators.
//!
//! The Terminal keymap (`joseph-terminal-keymap`) speaks of one *primary*
//! modifier. On Windows and Linux it is the Ctrl key; on macOS it is Cmd,
//! and Ctrl there is a separate key the keymap never binds. The desktop shell
//! applies that rule in two places:
//!
//! - [`chord_from_native`] turns a key event (the DOM `KeyboardEvent.key` or
//!   `code` plus the four physical modifier flags) into a [`Chord`], so the
//!   shell and the web UI agree on what a key press means;
//! - [`accelerator`] spells a chord for the native menu (`CmdOrCtrl+Shift+T`)
//!   and [`free_menu_chord`] gives a menu item its preferred chord only when
//!   no Terminal action or contextual key already uses it, because the
//!   desktop app keeps every Terminal binding, browser-reserved ones
//!   included (`Ctrl/Cmd+T`, `Ctrl/Cmd+W`, ...).

use joseph_terminal_keymap::{Chord, FocusContext, Key, Keymap, Modifiers, Platform};

/// Returns the platform this binary was compiled for.
pub const fn current_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Linux
    }
}

/// Returns the platform's id as the web UI receives it (`windows`,
/// `linux` or `macos`) for `platform`.
pub const fn platform_id(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => "windows",
        Platform::Linux => "linux",
        Platform::MacOs => "macos",
    }
}

/// The physical modifier keys held during a key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeModifiers {
    /// Holds whether a Control key is down.
    pub ctrl: bool,
    /// Holds whether the Meta key is down: Cmd on macOS, the Windows or
    /// Super key elsewhere.
    pub meta: bool,
    /// Holds whether an Alt (Option) key is down.
    pub alt: bool,
    /// Holds whether a Shift key is down.
    pub shift: bool,
}

/// Returns the keymap modifiers meant by the physical `modifiers` on
/// `platform`, or `None` when the event holds a modifier the Terminal never
/// binds there (Ctrl on macOS; the Windows/Super key elsewhere, which the
/// OS keeps).
pub fn logical_modifiers(modifiers: NativeModifiers, platform: Platform) -> Option<Modifiers> {
    let (primary, foreign) = match platform {
        Platform::MacOs => (modifiers.meta, modifiers.ctrl),
        Platform::Windows | Platform::Linux => (modifiers.ctrl, modifiers.meta),
    };
    if foreign {
        return None;
    }
    Some(Modifiers {
        primary,
        alt: modifiers.alt,
        shift: modifiers.shift,
    })
}

/// Returns the Terminal chord for a key event on `platform`: `key` is the
/// DOM `KeyboardEvent.code` (`KeyT`, `Digit7`) or key name (`T`, `Tab`)
/// and `modifiers` the physical modifiers. Returns `None` for keys the
/// keymap does not know and for modifier sets [`logical_modifiers`] rejects.
pub fn chord_from_native(
    key: &str,
    modifiers: NativeModifiers,
    platform: Platform,
) -> Option<Chord> {
    let key = Key::from_name(key)?;
    Some(Chord::new(logical_modifiers(modifiers, platform)?, key))
}

/// Returns the accelerator key code of `key` for the native menu (the DOM
/// `code` spelling Tauri accepts), or `None` for a key no keyboard has as a
/// key of its own (`Plus`, which is Shift with `=`).
const fn accelerator_key(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "KeyA",
        Key::B => "KeyB",
        Key::C => "KeyC",
        Key::D => "KeyD",
        Key::E => "KeyE",
        Key::F => "KeyF",
        Key::G => "KeyG",
        Key::H => "KeyH",
        Key::I => "KeyI",
        Key::J => "KeyJ",
        Key::K => "KeyK",
        Key::L => "KeyL",
        Key::M => "KeyM",
        Key::N => "KeyN",
        Key::O => "KeyO",
        Key::P => "KeyP",
        Key::Q => "KeyQ",
        Key::R => "KeyR",
        Key::S => "KeyS",
        Key::T => "KeyT",
        Key::U => "KeyU",
        Key::V => "KeyV",
        Key::W => "KeyW",
        Key::X => "KeyX",
        Key::Y => "KeyY",
        Key::Z => "KeyZ",
        Key::Digit0 => "Digit0",
        Key::Digit1 => "Digit1",
        Key::Digit2 => "Digit2",
        Key::Digit3 => "Digit3",
        Key::Digit4 => "Digit4",
        Key::Digit5 => "Digit5",
        Key::Digit6 => "Digit6",
        Key::Digit7 => "Digit7",
        Key::Digit8 => "Digit8",
        Key::Digit9 => "Digit9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Enter => "Enter",
        Key::Space => "Space",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Minus => "Minus",
        Key::Equals => "Equal",
        Key::Plus => return None,
        Key::Comma => "Comma",
        Key::Period => "Period",
        Key::Slash => "Slash",
        Key::Backslash => "Backslash",
        Key::Semicolon => "Semicolon",
        Key::Quote => "Quote",
        Key::Backtick => "Backquote",
        Key::OpenBracket => "BracketLeft",
        Key::CloseBracket => "BracketRight",
    })
}

/// Returns the native menu accelerator for `chord`, such as
/// `CmdOrCtrl+Shift+KeyT`, which Tauri shows as Cmd on macOS and Ctrl
/// elsewhere, or `None` when the key has no accelerator spelling.
pub fn accelerator(chord: Chord) -> Option<String> {
    let key = accelerator_key(chord.key)?;
    let mut parts = Vec::with_capacity(4);
    if chord.modifiers.primary {
        parts.push("CmdOrCtrl");
    }
    if chord.modifiers.alt {
        parts.push("Alt");
    }
    if chord.modifiers.shift {
        parts.push("Shift");
    }
    parts.push(key);
    Some(parts.join("+"))
}

/// Lists the focus contexts in which a native menu accelerator could steal
/// a key from the Terminal.
const MENU_SENSITIVE_CONTEXTS: &[FocusContext] = &[FocusContext::Chart, FocusContext::Editor];

/// Returns `preferred` when a native menu item may use it as its
/// accelerator: no action of `keymap` is bound to it and no contextual key
/// of the chart or editor matches it. Otherwise returns `None` and the menu
/// item goes without an accelerator, so the Terminal keeps the key.
pub fn free_menu_chord(preferred: Chord, keymap: &Keymap) -> Option<Chord> {
    if keymap.action_for(preferred).is_some() {
        return None;
    }
    let contextual = MENU_SENSITIVE_CONTEXTS.iter().any(|context| {
        context
            .chain()
            .any(|ctx| ctx.bindings().iter().any(|b| b.pattern.matches(preferred)))
    });
    (!contextual).then_some(preferred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_terminal_keymap::ActionId;

    /// Builds native modifiers from the four flags `ctrl`, `meta`, `alt`
    /// and `shift`.
    fn mods(ctrl: bool, meta: bool, alt: bool, shift: bool) -> NativeModifiers {
        NativeModifiers {
            ctrl,
            meta,
            alt,
            shift,
        }
    }

    /// Checks that Cmd is the primary modifier on macOS and Ctrl elsewhere.
    #[test]
    fn primary_modifier_follows_the_platform() {
        let ctrl_t = chord_from_native("KeyT", mods(true, false, false, false), Platform::Linux);
        let cmd_t = chord_from_native("KeyT", mods(false, true, false, false), Platform::MacOs);
        let expected = Chord::new(Modifiers::PRIMARY, Key::T);
        assert_eq!(ctrl_t, Some(expected));
        assert_eq!(cmd_t, Some(expected));
        assert_eq!(
            chord_from_native("t", mods(true, false, false, false), Platform::Windows),
            Some(expected)
        );
    }

    /// Checks that Ctrl on macOS and the Super key elsewhere make no chord.
    #[test]
    fn foreign_modifiers_make_no_chord() {
        assert_eq!(
            chord_from_native("KeyT", mods(true, false, false, false), Platform::MacOs),
            None
        );
        assert_eq!(
            chord_from_native("KeyT", mods(false, true, false, false), Platform::Linux),
            None
        );
        assert_eq!(
            chord_from_native("Unidentified", NativeModifiers::default(), Platform::Linux),
            None
        );
    }

    /// Checks that Option maps to Alt and Shift is kept on macOS.
    #[test]
    fn option_and_shift_are_kept() {
        let chord = chord_from_native("KeyH", mods(false, true, true, true), Platform::MacOs);
        assert_eq!(
            chord,
            Some(Chord::new(
                Modifiers {
                    primary: true,
                    alt: true,
                    shift: true
                },
                Key::H
            ))
        );
        let label = chord.map(|c| c.label(Platform::MacOs));
        assert_eq!(label.as_deref(), Some("Cmd+Option+Shift+H"));
    }

    /// Checks accelerator spellings, including keys without one.
    #[test]
    fn accelerators_use_cmd_or_ctrl() {
        let chord = Chord::new(Modifiers::PRIMARY_SHIFT, Key::T);
        assert_eq!(accelerator(chord).as_deref(), Some("CmdOrCtrl+Shift+KeyT"));
        assert_eq!(accelerator(Chord::plain(Key::F5)).as_deref(), Some("F5"));
        assert_eq!(accelerator(Chord::new(Modifiers::PRIMARY, Key::Plus)), None);
        for key in Key::ALL {
            if *key != Key::Plus {
                assert!(accelerator(Chord::plain(*key)).is_some(), "{key:?}");
            }
        }
    }

    /// Checks that a menu item never takes a chord a Terminal action uses,
    /// browser-reserved ones included, and keeps a free one.
    #[test]
    fn menu_items_yield_to_terminal_bindings() {
        let keymap = Keymap::new();
        let reserved = keymap.browser_reserved_actions();
        assert!(!reserved.is_empty());
        let bound: Vec<Chord> = reserved
            .into_iter()
            .chain(ActionId::workspace(1))
            .filter_map(|action| keymap.chord(action))
            .collect();
        assert!(bound.contains(&Chord::new(Modifiers::PRIMARY, Key::T)));
        for chord in bound {
            assert_eq!(free_menu_chord(chord, &keymap), None, "{chord}");
        }
        let unused = Chord::new(
            Modifiers {
                primary: true,
                alt: true,
                shift: true,
            },
            Key::F12,
        );
        assert_eq!(keymap.action_for(unused), None);
        assert_eq!(free_menu_chord(unused, &keymap), Some(unused));
    }

    /// Checks the platform ids sent to the web UI.
    #[test]
    fn platform_ids_are_stable() {
        assert_eq!(platform_id(Platform::MacOs), "macos");
        assert_eq!(platform_id(Platform::Windows), "windows");
        assert_eq!(platform_id(Platform::Linux), "linux");
        assert_eq!(
            platform_id(current_platform()),
            if cfg!(target_os = "macos") {
                "macos"
            } else if cfg!(target_os = "windows") {
                "windows"
            } else {
                "linux"
            }
        );
    }
}
