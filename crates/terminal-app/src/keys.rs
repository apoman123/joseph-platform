// SPDX-License-Identifier: AGPL-3.0-only
//! Keyboard shortcuts: browser key events become `joseph-terminal-keymap`
//! chords, [`Keymap::resolve`] picks at most one action or contextual
//! command for the focus context, and [`command_for`] turns it into what
//! the Terminal does.

use crate::workspace::WorkspaceAction;
use joseph_drawing_core::Tool;
use joseph_terminal_keymap::{
    ActionId, Chord, ContextCommand, FocusContext, Key, Keymap, Modifiers, Resolution,
};

/// The parts of a DOM `KeyboardEvent` the keymap needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyInput<'a> {
    /// `KeyboardEvent.code`, the physical key (`KeyA`, `Digit1`, `Slash`).
    pub code: &'a str,
    /// `KeyboardEvent.key`, the produced character or key name.
    pub key: &'a str,
    /// Control held.
    pub ctrl: bool,
    /// Meta (Cmd or Windows) held.
    pub meta: bool,
    /// Alt (Option) held.
    pub alt: bool,
    /// Shift held.
    pub shift: bool,
}

/// Returns the chord of `input`, where `mac` makes Cmd the primary modifier.
/// The physical key wins over the produced character so `Alt+M` stays `M`
/// on layouts where Alt composes characters. `None` for modifier keys, a
/// non-primary Ctrl/Meta, or keys the keymap does not know.
pub fn chord(input: KeyInput<'_>, mac: bool) -> Option<Chord> {
    let (primary, other) = if mac {
        (input.meta, input.ctrl)
    } else {
        (input.ctrl, input.meta)
    };
    if other {
        return None;
    }
    let key = code_key(input.code).or_else(|| Key::from_name(input.key))?;
    Some(Chord::new(
        Modifiers {
            primary,
            alt: input.alt,
            shift: input.shift,
        },
        key,
    ))
}

/// Returns the key of DOM `code`, including the punctuation codes the key
/// table spells differently.
fn code_key(code: &str) -> Option<Key> {
    match code {
        "NumpadEnter" => Some(Key::Enter),
        "Equal" => Some(Key::Equals),
        _ => Key::from_name(code),
    }
}

/// Returns the Web build's keymap: the defaults, with each browser-reserved
/// default replaced by the action's [`ActionId::web_alternative`].
pub fn web_keymap() -> Keymap {
    let mut keymap = Keymap::new();
    for action in ActionId::ALL {
        if let Some(chord) = action.web_alternative() {
            // Web alternatives are assignable chords by construction.
            let _ = keymap.bind(action, chord);
        }
    }
    keymap
}

/// What the Terminal does for a key.
#[derive(Clone, Debug, PartialEq)]
pub enum AppCommand {
    /// Opens or closes the market overview.
    ToggleOverview,
    /// Undoes the last drawing change.
    Undo,
    /// Redoes the last undone drawing change.
    Redo,
    /// Resets the chart view to the latest bars.
    ResetView,
    /// Hides or shows the drawings.
    HideDrawings,
    /// Changes the workspaces.
    Workspace(WorkspaceAction),
    /// Picks a drawing tool.
    PickTool(Tool),
    /// Cancels a placement, leaves the tool or clears the selection.
    CancelDrawing,
    /// Deletes the selected drawings.
    DeleteSelection,
    /// Pans the chart by this many bars (negative is the past).
    Pan(f64),
    /// Opens the indicator list.
    OpenIndicators,
    /// Opens the interval prompt with the typed text.
    OpenIntervalPrompt(String),
    /// Opens symbol search with the typed text.
    OpenSymbolSearch(String),
    /// Leaves the zoomed sector or the overview.
    OverviewBack,
    /// Adds the chart's instrument to the watchlist.
    Watch,
    /// Closes the open dialog.
    CloseDialog,
    /// Moves the dialog selection up.
    SelectPrevious,
    /// Moves the dialog selection down.
    SelectNext,
    /// Commits the dialog selection.
    Submit,
    /// An action this build does not offer yet; the title is shown.
    Unavailable(&'static str),
}

/// Returns the command for `resolution`, with `typed` the text the key
/// produced (for search and interval prompts). `None` leaves the key to the
/// focused widget.
pub fn command_for(resolution: Resolution, typed: &str) -> Option<AppCommand> {
    use AppCommand as C;
    Some(match resolution {
        Resolution::Action(action) => match action {
            ActionId::Overview => C::ToggleOverview,
            ActionId::Undo => C::Undo,
            ActionId::Redo => C::Redo,
            ActionId::ResetView => C::ResetView,
            ActionId::HideDrawings => C::HideDrawings,
            ActionId::Watch => C::Watch,
            ActionId::NewWorkspace => C::Workspace(WorkspaceAction::New),
            ActionId::CloseWorkspace => C::Workspace(WorkspaceAction::CloseActive),
            ActionId::ReopenWorkspace => C::Workspace(WorkspaceAction::Reopen),
            ActionId::NextWorkspace => C::Workspace(WorkspaceAction::Next),
            ActionId::PrevWorkspace => C::Workspace(WorkspaceAction::Previous),
            ActionId::Tool(_) => match Tool::from_id(action.id()) {
                Some(tool) => C::PickTool(tool),
                None => C::Unavailable(action.title()),
            },
            other => match other.workspace_number() {
                Some(number) => C::Workspace(WorkspaceAction::SelectNumber(number)),
                None => C::Unavailable(other.title()),
            },
        },
        Resolution::Command(command) => match command {
            ContextCommand::CancelDrawing => C::CancelDrawing,
            ContextCommand::DeleteSelectedDrawing => C::DeleteSelection,
            ContextCommand::PanBackward => C::Pan(-1.0),
            ContextCommand::PanForward => C::Pan(1.0),
            ContextCommand::OpenIndicators => C::OpenIndicators,
            ContextCommand::OpenIntervalPrompt => C::OpenIntervalPrompt(typed.to_string()),
            ContextCommand::OpenSymbolSearch => C::OpenSymbolSearch(typed.to_string()),
            ContextCommand::OverviewBack => C::OverviewBack,
            ContextCommand::CloseDialog => C::CloseDialog,
            ContextCommand::SelectPrevious => C::SelectPrevious,
            ContextCommand::SelectNext => C::SelectNext,
            ContextCommand::Submit | ContextCommand::OpenSymbol => C::Submit,
            ContextCommand::AddSymbolToWatchlist => C::Watch,
            _ => return None,
        },
        Resolution::Record(_) | Resolution::Ignored | Resolution::Unhandled => return None,
    })
}

/// Resolves `input` in `context` with `keymap` (Cmd primary when `mac`)
/// into a command. IME composition passes nothing through.
pub fn dispatch(
    keymap: &Keymap,
    context: FocusContext,
    input: KeyInput<'_>,
    mac: bool,
) -> Option<AppCommand> {
    let chord = chord(input, mac)?;
    command_for(keymap.resolve(context, chord), input.key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Returns a key input of `code` and `key` with `mods` among `c a s m`.
    fn input<'a>(code: &'a str, key: &'a str, mods: &str) -> KeyInput<'a> {
        KeyInput {
            code,
            key,
            ctrl: mods.contains('c'),
            meta: mods.contains('m'),
            alt: mods.contains('a'),
            shift: mods.contains('s'),
        }
    }

    /// Physical keys and the platform's primary modifier make the chord.
    #[test]
    fn chords_from_dom_events() {
        let alt_m = chord(input("KeyM", "µ", "a"), false).unwrap();
        assert_eq!(alt_m, Chord::new(Modifiers::ALT, Key::M));
        assert_eq!(
            chord(input("KeyZ", "z", "m"), true),
            Some(Chord::new(Modifiers::PRIMARY, Key::Z))
        );
        assert_eq!(chord(input("KeyZ", "z", "m"), false), None);
        assert_eq!(chord(input("ShiftLeft", "Shift", "s"), false), None);
        assert_eq!(
            chord(input("Slash", "/", ""), false),
            Some(Chord::plain(Key::Slash))
        );
        assert_eq!(
            chord(input("Digit1", "1", "a"), false),
            Some(Chord::new(Modifiers::ALT, Key::Digit1))
        );
    }

    /// Global actions fire on the chart and in the workspace, never in text.
    #[test]
    fn dispatches_global_actions_by_focus() {
        let keymap = web_keymap();
        let alt_m = input("KeyM", "m", "a");
        for context in [
            FocusContext::Chart,
            FocusContext::Workspace,
            FocusContext::Overview,
        ] {
            assert_eq!(
                dispatch(&keymap, context, alt_m, false),
                Some(AppCommand::ToggleOverview)
            );
        }
        assert_eq!(
            dispatch(&keymap, FocusContext::TextInput, alt_m, false),
            None
        );
        assert_eq!(
            dispatch(&keymap, FocusContext::ImeComposition, alt_m, false),
            None
        );
        assert_eq!(
            dispatch(&keymap, FocusContext::Chart, input("KeyZ", "z", "c"), false),
            Some(AppCommand::Undo)
        );
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Chart,
                input("KeyZ", "Z", "cs"),
                false
            ),
            Some(AppCommand::Redo)
        );
        assert_eq!(
            dispatch(&keymap, FocusContext::Chart, input("KeyT", "t", "a"), false),
            Some(AppCommand::PickTool(Tool::TrendLine))
        );
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Chart,
                input("Digit2", "2", "a"),
                false
            ),
            Some(AppCommand::Workspace(WorkspaceAction::SelectNumber(2)))
        );
    }

    /// The chart's own keys: Esc, Delete, arrows, `/`, digits and letters.
    #[test]
    fn dispatches_chart_keys() {
        let keymap = web_keymap();
        let on_chart =
            |code, key| dispatch(&keymap, FocusContext::Chart, input(code, key, ""), false);
        assert_eq!(
            on_chart("Escape", "Escape"),
            Some(AppCommand::CancelDrawing)
        );
        assert_eq!(
            on_chart("Delete", "Delete"),
            Some(AppCommand::DeleteSelection)
        );
        assert_eq!(
            on_chart("Backspace", "Backspace"),
            Some(AppCommand::DeleteSelection)
        );
        assert_eq!(
            on_chart("ArrowLeft", "ArrowLeft"),
            Some(AppCommand::Pan(-1.0))
        );
        assert_eq!(on_chart("Slash", "/"), Some(AppCommand::OpenIndicators));
        assert_eq!(
            on_chart("Digit5", "5"),
            Some(AppCommand::OpenIntervalPrompt("5".into()))
        );
        assert_eq!(
            on_chart("KeyE", "e"),
            Some(AppCommand::OpenSymbolSearch("e".into()))
        );
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Workspace,
                input("KeyE", "e", ""),
                false
            ),
            None
        );
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Overview,
                input("Escape", "Escape", ""),
                false
            ),
            Some(AppCommand::OverviewBack)
        );
        let in_search = |code, key, mods| {
            dispatch(
                &keymap,
                FocusContext::SymbolSearch,
                input(code, key, mods),
                false,
            )
        };
        assert_eq!(
            in_search("ArrowDown", "ArrowDown", ""),
            Some(AppCommand::SelectNext)
        );
        assert_eq!(in_search("Enter", "Enter", ""), Some(AppCommand::Submit));
        assert_eq!(in_search("Enter", "Enter", "s"), Some(AppCommand::Watch));
        assert_eq!(
            in_search("Escape", "Escape", ""),
            Some(AppCommand::CloseDialog)
        );
        assert_eq!(in_search("KeyA", "a", ""), None);
    }

    /// Browser-reserved workspace chords use their Web alternatives, which
    /// match the checked-in keymap contract.
    #[test]
    fn web_alternatives_match_the_contract() {
        let keymap = web_keymap();
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Chart,
                input("KeyN", "n", "ca"),
                false
            ),
            Some(AppCommand::Workspace(WorkspaceAction::New))
        );
        assert_eq!(
            dispatch(
                &keymap,
                FocusContext::Chart,
                input("PageDown", "PageDown", "as"),
                false
            ),
            Some(AppCommand::Workspace(WorkspaceAction::Next))
        );
        let contract: Value = serde_json::from_str(include_str!(
            "../../../joseph-terminal/packages/contracts/keymap/default-keymap.json"
        ))
        .unwrap();
        let actions = contract["actions"].as_array().unwrap();
        assert_eq!(actions.len(), ActionId::ALL.len());
        for entry in actions {
            let action = ActionId::from_id(entry["id"].as_str().unwrap()).unwrap();
            let expected = entry["webAlternative"]["chord"]
                .as_str()
                .or_else(|| entry["chord"].as_str())
                .map(|text| Chord::parse(text).unwrap());
            assert_eq!(keymap.chord(action), expected, "{}", action.id());
            assert!(command_for(Resolution::Action(action), "").is_some());
        }
    }
}
