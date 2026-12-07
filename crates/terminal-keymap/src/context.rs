// SPDX-License-Identifier: MIT
//! Focus contexts and their fixed, non-configurable keys.
//!
//! Where keyboard focus is decides what a key does. Each [`FocusContext`]
//! has a table of contextual keys ([`FocusContext::bindings`]), may inherit
//! its parent's table ([`FocusContext::parent`]) and either allows or blocks
//! the configurable global bindings ([`FocusContext::allows_global_bindings`]).
//! [`Keymap::resolve`](crate::Keymap::resolve) combines them so a key does at
//! most one thing.

use crate::action::ActionId;
use crate::chord::{Chord, Modifiers};
use crate::key::Key;

/// Where keyboard focus is when a key is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FocusContext {
    /// The app with nothing more specific focused (a side panel, the top
    /// bar). Global bindings apply.
    Workspace,
    /// A chart has focus: typing searches, digits change the interval and
    /// Esc, Delete and the arrows act on drawings and the view. Global
    /// bindings apply.
    Chart,
    /// A chart while an indicator input waits to be placed on it; Esc cancels
    /// the placement. Global bindings apply.
    MarkerPlacement,
    /// A chart while the agent waits for a numbered confirmation answer.
    /// Global bindings apply.
    AgentConfirmation,
    /// The market overview heatmap; Esc leaves a sector, then the overview.
    /// Global bindings apply.
    Overview,
    /// The script editor tab outside its text and file tree. Global bindings
    /// apply, but the editor's own keys win.
    Editor,
    /// The script editor's code text. Global bindings are blocked.
    EditorText,
    /// The script editor's file tree. Global bindings are blocked.
    EditorTree,
    /// Any other text field. Global bindings are blocked; keys type.
    TextInput,
    /// An input method editor is composing text. Every key belongs to the
    /// IME; nothing in the keymap fires.
    ImeComposition,
    /// The agent panel's prompt box. Global bindings are blocked.
    AgentInput,
    /// A modal dialog or picker. Global bindings are blocked.
    Dialog,
    /// The symbol search dialog. Global bindings are blocked.
    SymbolSearch,
    /// The settings sheet waits for the keys of a shortcut being recorded.
    /// Every key goes to the recorder.
    Recording,
}

impl FocusContext {
    /// Lists every context.
    pub const ALL: [FocusContext; 14] = [
        FocusContext::Workspace,
        FocusContext::Chart,
        FocusContext::MarkerPlacement,
        FocusContext::AgentConfirmation,
        FocusContext::Overview,
        FocusContext::Editor,
        FocusContext::EditorText,
        FocusContext::EditorTree,
        FocusContext::TextInput,
        FocusContext::ImeComposition,
        FocusContext::AgentInput,
        FocusContext::Dialog,
        FocusContext::SymbolSearch,
        FocusContext::Recording,
    ];

    /// Returns the stable string ID of `self` in the keymap contract, such
    /// as `editorText`.
    pub const fn id(self) -> &'static str {
        use FocusContext::*;
        match self {
            Workspace => "workspace",
            Chart => "chart",
            MarkerPlacement => "markerPlacement",
            AgentConfirmation => "agentConfirmation",
            Overview => "overview",
            Editor => "editor",
            EditorText => "editorText",
            EditorTree => "editorTree",
            TextInput => "textInput",
            ImeComposition => "imeComposition",
            AgentInput => "agentInput",
            Dialog => "dialog",
            SymbolSearch => "symbolSearch",
            Recording => "recording",
        }
    }

    /// Returns the context whose contextual keys `self` also uses after its
    /// own, if any.
    pub const fn parent(self) -> Option<FocusContext> {
        use FocusContext::*;
        match self {
            Chart | Overview | Editor => Some(Workspace),
            MarkerPlacement | AgentConfirmation => Some(Chart),
            EditorText | EditorTree => Some(Editor),
            SymbolSearch => Some(Dialog),
            Workspace | TextInput | ImeComposition | AgentInput | Dialog | Recording => None,
        }
    }

    /// Returns whether configurable global bindings may fire in `self`.
    /// Text entry, dialogs, IME composition and recording block them.
    pub const fn allows_global_bindings(self) -> bool {
        use FocusContext::*;
        matches!(
            self,
            Workspace | Chart | MarkerPlacement | AgentConfirmation | Overview | Editor
        )
    }

    /// Returns `self` followed by its ancestors, innermost first.
    pub fn chain(self) -> impl Iterator<Item = FocusContext> {
        std::iter::successors(Some(self), |context| context.parent())
    }

    /// Returns the fixed keys of `self` itself, not including its parent's.
    pub const fn bindings(self) -> &'static [ContextBinding] {
        use FocusContext::*;
        match self {
            Workspace => WORKSPACE,
            Chart => CHART,
            MarkerPlacement => MARKER_PLACEMENT,
            AgentConfirmation => AGENT_CONFIRMATION,
            Overview => OVERVIEW,
            Editor => EDITOR,
            EditorText => EDITOR_TEXT,
            EditorTree => EDITOR_TREE,
            AgentInput => AGENT_INPUT,
            Dialog => DIALOG,
            SymbolSearch => SYMBOL_SEARCH,
            Recording => RECORDING,
            TextInput | ImeComposition => &[],
        }
    }
}

/// A fixed job a key does in a focus context; not configurable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContextCommand {
    /// Cancels the drawing in progress and returns to the cursor tool.
    CancelDrawing,
    /// Deletes the selected drawings.
    DeleteSelectedDrawing,
    /// Pans the chart one bar into the past.
    PanBackward,
    /// Pans the chart one bar into the future.
    PanForward,
    /// Opens the indicator picker.
    OpenIndicators,
    /// Opens the interval prompt, starting with the digit typed.
    OpenIntervalPrompt,
    /// Opens symbol search, starting with the letter typed.
    OpenSymbolSearch,
    /// Cancels placing an indicator input on the chart.
    CancelMarkerPlacement,
    /// Answers the agent's confirmation prompt with its first option.
    AnswerOption1,
    /// Answers the agent's confirmation prompt with its second option.
    AnswerOption2,
    /// Answers the agent's confirmation prompt with its third option.
    AnswerOption3,
    /// Leaves the zoomed sector, or the overview when none is zoomed.
    OverviewBack,
    /// Runs the active script.
    RunScript,
    /// Saves the active script.
    SaveScript,
    /// Closes the active script tab when it has no unsaved changes.
    CloseScriptTab,
    /// Shows or hides the editor's side bar.
    ToggleEditorSidebar,
    /// Indents the selected lines.
    Indent,
    /// Outdents the selected lines.
    Outdent,
    /// Starts a new line with the current indentation.
    NewLineKeepIndent,
    /// Comments or uncomments the selected lines.
    ToggleComment,
    /// Moves the file tree cursor up.
    TreeUp,
    /// Moves the file tree cursor down.
    TreeDown,
    /// Collapses the folder, or moves to the parent folder.
    TreeCollapse,
    /// Expands the folder, or moves into it.
    TreeExpand,
    /// Moves the file tree cursor to the first row.
    TreeFirst,
    /// Moves the file tree cursor to the last row.
    TreeLast,
    /// Opens the file, or acts on the folder, under the cursor.
    TreeOpen,
    /// Renames the entry under the cursor.
    TreeRename,
    /// Deletes the entry under the cursor.
    TreeDelete,
    /// Gives focus back from the file tree.
    TreeLeave,
    /// Copies the entry under the cursor.
    TreeCopy,
    /// Cuts the entry under the cursor.
    TreeCut,
    /// Pastes the copied or cut entry into the folder under the cursor.
    TreePaste,
    /// Sends the agent prompt.
    SendPrompt,
    /// Inserts a new line in the agent prompt.
    PromptNewLine,
    /// Pastes an image from the clipboard into the agent prompt.
    PasteImage,
    /// Closes the dialog, or goes back one level.
    CloseDialog,
    /// Selects the previous row of a list or picker.
    SelectPrevious,
    /// Selects the next row of a list or picker.
    SelectNext,
    /// Commits the dialog's selection.
    Submit,
    /// Shows the next symbol search category.
    NextCategory,
    /// Shows the previous symbol search category.
    PreviousCategory,
    /// Opens the selected symbol on the chart.
    OpenSymbol,
    /// Adds the selected symbol to the watchlist.
    AddSymbolToWatchlist,
    /// Stops recording and keeps the shortcut as it was.
    CancelRecording,
    /// Stops recording and leaves the action unbound.
    ClearRecordedBinding,
}

impl ContextCommand {
    /// Returns the stable string ID of `self` for the Terminal's command
    /// registry.
    pub const fn id(self) -> &'static str {
        use ContextCommand::*;
        match self {
            CancelDrawing => "drawing.cancel",
            DeleteSelectedDrawing => "drawing.delete",
            PanBackward => "chart.pan.backward",
            PanForward => "chart.pan.forward",
            OpenIndicators => "indicators.open",
            OpenIntervalPrompt => "chart.interval.prompt",
            OpenSymbolSearch => "symbol.search.open",
            CancelMarkerPlacement => "indicators.placement.cancel",
            AnswerOption1 => "agent.confirm.1",
            AnswerOption2 => "agent.confirm.2",
            AnswerOption3 => "agent.confirm.3",
            OverviewBack => "market.overview.back",
            RunScript => "editor.run",
            SaveScript => "editor.save",
            CloseScriptTab => "editor.tab.close",
            ToggleEditorSidebar => "editor.sidebar.toggle",
            Indent => "editor.indent",
            Outdent => "editor.outdent",
            NewLineKeepIndent => "editor.newline",
            ToggleComment => "editor.comment.toggle",
            TreeUp => "editor.tree.up",
            TreeDown => "editor.tree.down",
            TreeCollapse => "editor.tree.collapse",
            TreeExpand => "editor.tree.expand",
            TreeFirst => "editor.tree.first",
            TreeLast => "editor.tree.last",
            TreeOpen => "editor.tree.open",
            TreeRename => "editor.tree.rename",
            TreeDelete => "editor.tree.delete",
            TreeLeave => "editor.tree.leave",
            TreeCopy => "editor.tree.copy",
            TreeCut => "editor.tree.cut",
            TreePaste => "editor.tree.paste",
            SendPrompt => "agent.prompt.send",
            PromptNewLine => "agent.prompt.newline",
            PasteImage => "agent.prompt.paste-image",
            CloseDialog => "dialog.close",
            SelectPrevious => "list.select.previous",
            SelectNext => "list.select.next",
            Submit => "dialog.submit",
            NextCategory => "symbol.search.category.next",
            PreviousCategory => "symbol.search.category.previous",
            OpenSymbol => "symbol.search.open-symbol",
            AddSymbolToWatchlist => "symbol.search.watch",
            CancelRecording => "shortcuts.recording.cancel",
            ClearRecordedBinding => "shortcuts.recording.clear",
        }
    }
}

/// Which keys a contextual binding matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyPattern {
    /// Matches exactly one chord.
    Exact(Chord),
    /// Matches any digit key pressed without modifiers.
    AnyDigit,
    /// Matches any letter key, alone or with Shift (typing).
    AnyLetter,
}

impl KeyPattern {
    /// Returns whether `chord` matches `self`.
    pub fn matches(self, chord: Chord) -> bool {
        match self {
            KeyPattern::Exact(exact) => exact == chord,
            KeyPattern::AnyDigit => chord.modifiers.is_none() && chord.key.is_digit(),
            KeyPattern::AnyLetter => {
                !chord.modifiers.primary && !chord.modifiers.alt && chord.key.is_letter()
            }
        }
    }
}

/// How a contextual binding ranks against the configurable global ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Precedence {
    /// Wins over any global binding of the same chord in this context.
    Override,
    /// Applies only when no global binding has the chord.
    Fallback,
}

/// What a contextual binding does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// Runs a configurable action, as a second key for it. Such bindings
    /// honour [`FocusContext::allows_global_bindings`].
    Action(ActionId),
    /// Runs a fixed contextual command.
    Command(ContextCommand),
}

/// A fixed key of a focus context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContextBinding {
    /// Holds the keys that trigger it.
    pub pattern: KeyPattern,
    /// Holds what it does.
    pub target: Target,
    /// Holds how it ranks against global bindings.
    pub precedence: Precedence,
}

/// Returns an overriding binding of `chord` to `command`.
const fn over(chord: Chord, command: ContextCommand) -> ContextBinding {
    ContextBinding {
        pattern: KeyPattern::Exact(chord),
        target: Target::Command(command),
        precedence: Precedence::Override,
    }
}

/// Returns `key` without modifiers.
const fn plain(key: Key) -> Chord {
    Chord::plain(key)
}

/// Returns `key` with Shift.
const fn shift(key: Key) -> Chord {
    Chord::new(Modifiers::SHIFT, key)
}

/// Returns `key` with the primary modifier (Ctrl or Cmd).
const fn primary(key: Key) -> Chord {
    Chord::new(Modifiers::PRIMARY, key)
}

/// Lists the app-wide fixed keys: Ctrl+Shift+Z as redo's second key, used
/// only while no configurable action has that chord.
const WORKSPACE: &[ContextBinding] = &[ContextBinding {
    pattern: KeyPattern::Exact(Chord::new(Modifiers::PRIMARY_SHIFT, Key::Z)),
    target: Target::Action(ActionId::Redo),
    precedence: Precedence::Fallback,
}];

/// Lists the chart's fixed keys.
const CHART: &[ContextBinding] = &[
    over(plain(Key::Escape), ContextCommand::CancelDrawing),
    over(plain(Key::Delete), ContextCommand::DeleteSelectedDrawing),
    over(plain(Key::Backspace), ContextCommand::DeleteSelectedDrawing),
    over(plain(Key::ArrowLeft), ContextCommand::PanBackward),
    over(plain(Key::ArrowRight), ContextCommand::PanForward),
    over(plain(Key::Slash), ContextCommand::OpenIndicators),
    ContextBinding {
        pattern: KeyPattern::AnyDigit,
        target: Target::Command(ContextCommand::OpenIntervalPrompt),
        precedence: Precedence::Override,
    },
    ContextBinding {
        pattern: KeyPattern::AnyLetter,
        target: Target::Command(ContextCommand::OpenSymbolSearch),
        precedence: Precedence::Fallback,
    },
];

/// Lists the fixed keys while an indicator input is being placed.
const MARKER_PLACEMENT: &[ContextBinding] = &[over(
    plain(Key::Escape),
    ContextCommand::CancelMarkerPlacement,
)];

/// Lists the fixed keys while the agent waits for a numbered answer.
const AGENT_CONFIRMATION: &[ContextBinding] = &[
    over(plain(Key::Digit1), ContextCommand::AnswerOption1),
    over(plain(Key::Digit2), ContextCommand::AnswerOption2),
    over(plain(Key::Digit3), ContextCommand::AnswerOption3),
];

/// Lists the market overview's fixed keys.
const OVERVIEW: &[ContextBinding] = &[over(plain(Key::Escape), ContextCommand::OverviewBack)];

/// Lists the script editor's tab-wide fixed keys.
const EDITOR: &[ContextBinding] = &[
    over(primary(Key::Enter), ContextCommand::RunScript),
    over(primary(Key::S), ContextCommand::SaveScript),
    over(primary(Key::W), ContextCommand::CloseScriptTab),
    over(primary(Key::B), ContextCommand::ToggleEditorSidebar),
];

/// Lists the script editor text's fixed keys.
const EDITOR_TEXT: &[ContextBinding] = &[
    over(plain(Key::Tab), ContextCommand::Indent),
    over(shift(Key::Tab), ContextCommand::Outdent),
    over(plain(Key::Enter), ContextCommand::NewLineKeepIndent),
    over(primary(Key::Slash), ContextCommand::ToggleComment),
];

/// Lists the script editor file tree's fixed keys.
const EDITOR_TREE: &[ContextBinding] = &[
    over(plain(Key::ArrowUp), ContextCommand::TreeUp),
    over(plain(Key::ArrowDown), ContextCommand::TreeDown),
    over(plain(Key::ArrowLeft), ContextCommand::TreeCollapse),
    over(plain(Key::ArrowRight), ContextCommand::TreeExpand),
    over(plain(Key::Home), ContextCommand::TreeFirst),
    over(plain(Key::End), ContextCommand::TreeLast),
    over(plain(Key::Enter), ContextCommand::TreeOpen),
    over(plain(Key::F2), ContextCommand::TreeRename),
    over(plain(Key::Delete), ContextCommand::TreeDelete),
    over(plain(Key::Escape), ContextCommand::TreeLeave),
    over(primary(Key::C), ContextCommand::TreeCopy),
    over(primary(Key::X), ContextCommand::TreeCut),
    over(primary(Key::V), ContextCommand::TreePaste),
];

/// Lists the agent prompt's fixed keys.
const AGENT_INPUT: &[ContextBinding] = &[
    over(plain(Key::Enter), ContextCommand::SendPrompt),
    over(shift(Key::Enter), ContextCommand::PromptNewLine),
    over(primary(Key::V), ContextCommand::PasteImage),
];

/// Lists the fixed keys of every dialog and picker.
const DIALOG: &[ContextBinding] = &[
    over(plain(Key::Escape), ContextCommand::CloseDialog),
    over(plain(Key::ArrowUp), ContextCommand::SelectPrevious),
    over(plain(Key::ArrowDown), ContextCommand::SelectNext),
    over(plain(Key::Enter), ContextCommand::Submit),
];

/// Lists symbol search's own fixed keys (Esc comes from [`DIALOG`]).
const SYMBOL_SEARCH: &[ContextBinding] = &[
    over(plain(Key::Tab), ContextCommand::NextCategory),
    over(shift(Key::Tab), ContextCommand::PreviousCategory),
    over(plain(Key::ArrowUp), ContextCommand::SelectPrevious),
    over(plain(Key::ArrowDown), ContextCommand::SelectNext),
    over(plain(Key::Enter), ContextCommand::OpenSymbol),
    over(shift(Key::Enter), ContextCommand::AddSymbolToWatchlist),
];

/// Lists the recorder's fixed keys; any other assignable chord is recorded.
const RECORDING: &[ContextBinding] = &[
    over(plain(Key::Escape), ContextCommand::CancelRecording),
    over(plain(Key::Delete), ContextCommand::ClearRecordedBinding),
    over(plain(Key::Backspace), ContextCommand::ClearRecordedBinding),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Checks that parent chains end and never loop.
    #[test]
    fn chains_terminate() {
        for context in FocusContext::ALL {
            let chain: Vec<_> = context.chain().collect();
            assert!(chain.len() <= 3, "{context:?}: {chain:?}");
            assert_eq!(chain[0], context);
        }
    }

    /// Checks that a context never lists two bindings that match the same
    /// exact chord.
    #[test]
    fn tables_have_no_duplicates() {
        for context in FocusContext::ALL {
            let mut seen = BTreeSet::new();
            for binding in context.bindings() {
                if let KeyPattern::Exact(chord) = binding.pattern {
                    assert!(seen.insert(chord), "{context:?}: {chord} twice");
                }
            }
        }
    }

    /// Checks that contextual command IDs are unique.
    #[test]
    fn command_ids_are_unique() {
        let mut ids = BTreeSet::new();
        for context in FocusContext::ALL {
            for binding in context.bindings() {
                if let Target::Command(command) = binding.target {
                    ids.insert((command.id(), command));
                }
            }
        }
        let names: BTreeSet<_> = ids.iter().map(|(id, _)| *id).collect();
        assert_eq!(names.len(), ids.len());
    }

    /// Checks the digit and letter patterns.
    #[test]
    fn patterns() {
        let digit = Chord::plain(Key::Digit4);
        assert!(KeyPattern::AnyDigit.matches(digit));
        assert!(!KeyPattern::AnyDigit.matches(Chord::new(Modifiers::ALT, Key::Digit4)));
        assert!(!KeyPattern::AnyDigit.matches(Chord::plain(Key::A)));
        assert!(KeyPattern::AnyLetter.matches(Chord::plain(Key::A)));
        assert!(KeyPattern::AnyLetter.matches(Chord::new(Modifiers::SHIFT, Key::A)));
        assert!(!KeyPattern::AnyLetter.matches(Chord::new(Modifiers::ALT, Key::A)));
        assert!(!KeyPattern::AnyLetter.matches(Chord::new(Modifiers::PRIMARY, Key::A)));
        assert!(KeyPattern::Exact(digit).matches(digit));
        assert!(!KeyPattern::Exact(digit).matches(Chord::plain(Key::Digit5)));
    }
}
