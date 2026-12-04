// SPDX-License-Identifier: AGPL-3.0-only
//! The keymap in use: default chords plus the user's overrides, conflict
//! reports and key resolution under a focus context.

use crate::action::ActionId;
use crate::chord::{Chord, ChordParseError, Platform};
use crate::context::{ContextCommand, FocusContext, Precedence, Target};
use std::collections::{BTreeMap, BTreeSet};

/// What a key press does after [`Keymap::resolve`]; at most one thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Resolution {
    /// Runs a configurable action.
    Action(ActionId),
    /// Runs a fixed command of the focus context.
    Command(ContextCommand),
    /// Gives the chord to the shortcut being recorded.
    Record(Chord),
    /// Swallows the key: the recorder is waiting but cannot use it.
    Ignored,
    /// Leaves the key to the focused widget (typing, IME composition, or
    /// nothing at all).
    Unhandled,
}

/// Several actions bound to the same chord.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// Holds the shared chord.
    pub chord: Chord,
    /// Holds the actions sharing it, the one that runs first.
    pub actions: Vec<ActionId>,
}

/// Explains why a chord cannot be bound to an action.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BindError {
    /// Reports a chord that types or has a fixed job (see
    /// [`Chord::is_assignable`]) and is not the action's default.
    #[error("`{chord}` cannot be assigned to `{action}`: it types text or has a fixed job")]
    NotAssignable {
        /// Holds the action being bound.
        action: ActionId,
        /// Holds the rejected chord.
        chord: Chord,
    },
}

/// Explains why one saved override was not applied; the action keeps its
/// default.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OverrideError {
    /// Reports a value that does not parse as a chord.
    #[error("the shortcut saved for `{id}` is not a chord (`{value}`): {source}")]
    InvalidChord {
        /// Holds the action ID.
        id: String,
        /// Holds the saved value.
        value: String,
        /// Holds the parse error.
        source: ChordParseError,
    },
    /// Reports a chord that cannot be assigned to the action.
    #[error("the shortcut saved for `{id}` cannot be assigned: `{chord}`")]
    NotAssignable {
        /// Holds the action ID.
        id: String,
        /// Holds the rejected chord.
        chord: Chord,
    },
}

/// A keymap read from saved overrides, with the entries that were skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedKeymap {
    /// Holds the keymap built from the valid overrides.
    pub keymap: Keymap,
    /// Holds one error per override that was not applied.
    pub errors: Vec<OverrideError>,
}

/// The shortcuts in use: every action's default chord with the user's
/// overrides on top.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    /// Holds the actions whose chord differs from the default (`None` when
    /// unbound).
    overrides: BTreeMap<ActionId, Option<Chord>>,
    /// Holds overrides for action IDs this version does not know, kept
    /// verbatim so saving does not lose a newer version's settings.
    unknown: BTreeMap<String, String>,
}

impl Keymap {
    /// Returns a keymap with every action at its default chord.
    pub fn new() -> Keymap {
        Keymap::default()
    }

    /// Returns the chord `action` has now, or `None` when it is unbound.
    pub fn chord(&self, action: ActionId) -> Option<Chord> {
        match self.overrides.get(&action) {
            Some(chord) => *chord,
            None => action.default_chord(),
        }
    }

    /// Returns the label of `action`'s chord on `platform`, or an empty
    /// string when it is unbound.
    pub fn label(&self, action: ActionId, platform: Platform) -> String {
        self.chord(action)
            .map(|chord| chord.label(platform))
            .unwrap_or_default()
    }

    /// Returns whether `action` has its default chord.
    pub fn is_default(&self, action: ActionId) -> bool {
        !self.overrides.contains_key(&action)
    }

    /// Binds `chord` to `action`. Another action with the same chord keeps
    /// it; [`Keymap::clashes`] reports the pair and the one bound by the
    /// user runs.
    ///
    /// # Errors
    ///
    /// Returns [`BindError::NotAssignable`] when `chord` types text or has a
    /// fixed job and is not `action`'s default.
    pub fn bind(&mut self, action: ActionId, chord: Chord) -> Result<(), BindError> {
        if Some(chord) != action.default_chord() && !chord.is_assignable() {
            return Err(BindError::NotAssignable { action, chord });
        }
        self.set(action, Some(chord));
        Ok(())
    }

    /// Leaves `action` without a chord.
    pub fn unbind(&mut self, action: ActionId) {
        self.set(action, None);
    }

    /// Gives `action` its default chord back.
    pub fn reset(&mut self, action: ActionId) {
        self.overrides.remove(&action);
    }

    /// Gives every action its default chord back, dropping the overrides of
    /// unknown actions too.
    pub fn reset_all(&mut self) {
        self.overrides.clear();
        self.unknown.clear();
    }

    /// Stores `chord` for `action`, as no override when it is the default.
    fn set(&mut self, action: ActionId, chord: Option<Chord>) {
        if chord == action.default_chord() {
            self.overrides.remove(&action);
        } else {
            self.overrides.insert(action, chord);
        }
    }

    /// Returns every action bound to `chord`, the one that runs first: the
    /// actions the user bound before those on their default, each group in
    /// [`ActionId::ALL`] order.
    pub fn actions_for(&self, chord: Chord) -> Vec<ActionId> {
        let (mut chosen, defaults): (Vec<ActionId>, Vec<ActionId>) = ActionId::ALL
            .into_iter()
            .filter(|action| self.chord(*action) == Some(chord))
            .partition(|action| !self.is_default(*action));
        chosen.extend(defaults);
        chosen
    }

    /// Returns the action `chord` runs where global bindings apply, if any.
    pub fn action_for(&self, chord: Chord) -> Option<ActionId> {
        self.actions_for(chord).into_iter().next()
    }

    /// Returns the other actions that share `action`'s chord.
    pub fn clashes(&self, action: ActionId) -> Vec<ActionId> {
        match self.chord(action) {
            Some(chord) => self
                .actions_for(chord)
                .into_iter()
                .filter(|other| *other != action)
                .collect(),
            None => Vec::new(),
        }
    }

    /// Returns every chord bound to more than one action, in chord order.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let chords: BTreeSet<Chord> = ActionId::ALL
            .into_iter()
            .filter_map(|action| self.chord(action))
            .collect();
        chords
            .into_iter()
            .filter_map(|chord| {
                let actions = self.actions_for(chord);
                (actions.len() > 1).then_some(Conflict { chord, actions })
            })
            .collect()
    }

    /// Returns the focus contexts where a fixed key takes `action`'s chord
    /// first, with the command that runs there instead.
    pub fn shadowed_in(&self, action: ActionId) -> Vec<(FocusContext, ContextCommand)> {
        let Some(chord) = self.chord(action) else {
            return Vec::new();
        };
        FocusContext::ALL
            .into_iter()
            .filter(|context| context.allows_global_bindings())
            .filter_map(|context| {
                context
                    .chain()
                    .flat_map(|c| c.bindings().iter())
                    .find(|b| b.precedence == Precedence::Override && b.pattern.matches(chord))
                    .and_then(|b| match b.target {
                        Target::Command(command) => Some((context, command)),
                        Target::Action(_) => None,
                    })
            })
            .collect()
    }

    /// Returns the actions whose chord browsers keep for themselves, so the
    /// Web build must offer another way to run them; the desktop app keeps
    /// the bindings as they are.
    pub fn browser_reserved_actions(&self) -> Vec<ActionId> {
        ActionId::ALL
            .into_iter()
            .filter(|action| self.chord(*action).is_some_and(Chord::is_browser_reserved))
            .collect()
    }

    /// Returns what pressing `chord` does with focus in `context`.
    ///
    /// The order is: the context's overriding fixed keys (innermost context
    /// first, then its parents), then the configurable global bindings if
    /// the context allows them, then the fixed fallback keys. While
    /// recording, any other assignable chord is recorded and the rest are
    /// ignored. Fixed keys that run a configurable action (redo's
    /// Ctrl+Shift+Z) count as global bindings, so text entry blocks them too.
    pub fn resolve(&self, context: FocusContext, chord: Chord) -> Resolution {
        let globals = context.allows_global_bindings();
        let fixed = |precedence: Precedence| {
            context
                .chain()
                .flat_map(|c| c.bindings().iter())
                .filter(|b| b.precedence == precedence && b.pattern.matches(chord))
                .find_map(|b| match b.target {
                    Target::Command(command) => Some(Resolution::Command(command)),
                    Target::Action(action) => globals.then_some(Resolution::Action(action)),
                })
        };
        if let Some(found) = fixed(Precedence::Override) {
            return found;
        }
        if globals && let Some(action) = self.action_for(chord) {
            return Resolution::Action(action);
        }
        if let Some(found) = fixed(Precedence::Fallback) {
            return found;
        }
        match context {
            FocusContext::Recording if chord.is_assignable() => Resolution::Record(chord),
            FocusContext::Recording => Resolution::Ignored,
            _ => Resolution::Unhandled,
        }
    }

    /// Returns the overrides as a map from stable action ID to chord string
    /// (empty for unbound), including the kept entries of unknown actions.
    /// Actions on their default are left out.
    pub fn to_overrides(&self) -> BTreeMap<String, String> {
        let mut map = self.unknown.clone();
        for (action, chord) in &self.overrides {
            map.insert(
                action.id().to_string(),
                chord.map(|c| c.to_string()).unwrap_or_default(),
            );
        }
        map
    }

    /// Reads a keymap from saved overrides keyed by stable action ID, with
    /// values in the chord syntax of [`Chord::parse`] and an empty value for
    /// unbound. Unknown IDs (from a newer version) are kept for saving but
    /// otherwise ignored; invalid values are reported in
    /// [`LoadedKeymap::errors`] and leave the action on its default.
    pub fn from_overrides<I, K, V>(entries: I) -> LoadedKeymap
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut keymap = Keymap::new();
        let mut errors = Vec::new();
        for (id, value) in entries {
            let (id, value) = (id.as_ref(), value.as_ref());
            let Some(action) = ActionId::from_id(id) else {
                keymap.unknown.insert(id.to_string(), value.to_string());
                continue;
            };
            if value.trim().is_empty() {
                keymap.unbind(action);
                continue;
            }
            match Chord::parse(value) {
                Ok(chord) => {
                    if keymap.bind(action, chord).is_err() {
                        errors.push(OverrideError::NotAssignable {
                            id: id.to_string(),
                            chord,
                        });
                    }
                }
                Err(source) => errors.push(OverrideError::InvalidChord {
                    id: id.to_string(),
                    value: value.to_string(),
                    source,
                }),
            }
        }
        LoadedKeymap { keymap, errors }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::DrawingTool;
    use crate::key::Key;

    /// Parses `text`, failing the test when it is not a chord.
    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    /// Checks that defaults resolve to their actions on the chart.
    #[test]
    fn defaults_resolve_on_the_chart() {
        let keymap = Keymap::new();
        for action in ActionId::ALL {
            let Some(c) = action.default_chord() else {
                assert_eq!(keymap.chord(action), None, "{action:?}");
                continue;
            };
            assert_eq!(keymap.action_for(c), Some(action), "{action:?}");
            assert_eq!(
                keymap.resolve(FocusContext::Chart, c),
                Resolution::Action(action)
            );
        }
        assert!(keymap.conflicts().is_empty());
        assert!(keymap.to_overrides().is_empty());
    }

    /// Checks that binding a used chord keeps both, reports the clash, runs
    /// the user's choice and that reset removes the clash.
    #[test]
    fn shared_chords_clash_and_the_bound_one_wins() {
        let mut keymap = Keymap::new();
        let alt_t = chord("Alt T");
        let trend = ActionId::Tool(DrawingTool::TrendLine);
        assert_eq!(keymap.bind(ActionId::Snapshot, alt_t), Ok(()));
        assert_eq!(keymap.chord(trend), Some(alt_t));
        assert_eq!(keymap.clashes(ActionId::Snapshot), [trend]);
        assert_eq!(keymap.clashes(trend), [ActionId::Snapshot]);
        assert_eq!(
            keymap.conflicts(),
            [Conflict {
                chord: alt_t,
                actions: vec![ActionId::Snapshot, trend]
            }]
        );
        assert_eq!(keymap.action_for(alt_t), Some(ActionId::Snapshot));
        assert_eq!(keymap.action_for(chord("Alt S")), None, "Alt S is free now");
        keymap.reset(ActionId::Snapshot);
        assert!(keymap.clashes(ActionId::Snapshot).is_empty());
        assert_eq!(keymap.action_for(alt_t), Some(trend));
        assert_eq!(keymap, Keymap::new());
    }

    /// Checks unbinding, binding back to the default and resetting all.
    #[test]
    fn unbind_and_reset() {
        let mut keymap = Keymap::new();
        keymap.unbind(ActionId::Undo);
        assert_eq!(keymap.chord(ActionId::Undo), None);
        assert!(!keymap.is_default(ActionId::Undo));
        assert_eq!(
            keymap.resolve(FocusContext::Chart, chord("Ctrl Z")),
            Resolution::Unhandled
        );
        assert_eq!(keymap.label(ActionId::Undo, Platform::Windows), "");
        keymap.reset(ActionId::Undo);
        assert_eq!(keymap.chord(ActionId::Undo), Some(chord("Ctrl Z")));

        let unbound_tool = ActionId::Tool(DrawingTool::Highlighter);
        keymap.unbind(unbound_tool);
        assert!(
            keymap.is_default(unbound_tool),
            "unbinding an unbound default is no change"
        );
        assert_eq!(keymap.bind(unbound_tool, chord("Ctrl Alt G")), Ok(()));
        assert_eq!(
            keymap.resolve(FocusContext::Chart, chord("Ctrl Alt G")),
            Resolution::Action(unbound_tool)
        );

        assert_eq!(
            keymap.bind(ActionId::FullScreen, chord("Shift F")),
            Ok(()),
            "own default"
        );
        assert_eq!(keymap.bind(ActionId::Redo, chord("Ctrl Y")), Ok(()));
        assert!(
            keymap.is_default(ActionId::Redo),
            "binding the default stores nothing"
        );
        assert_eq!(
            keymap.bind(ActionId::Snapshot, chord("Shift G")),
            Err(BindError::NotAssignable {
                action: ActionId::Snapshot,
                chord: chord("Shift G")
            })
        );
        keymap.unbind(ActionId::Alert);
        keymap.reset_all();
        assert_eq!(keymap, Keymap::new());
    }

    /// Checks that overrides save and reload, keep unknown IDs and report
    /// invalid values.
    #[test]
    fn overrides_save_and_reload() {
        let mut keymap = Keymap::new();
        keymap
            .bind(ActionId::Snapshot, chord("Ctrl Alt S"))
            .unwrap_or_else(|e| panic!("{e}"));
        keymap.unbind(ActionId::Undo);
        let saved = keymap.to_overrides();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved["chart.snapshot"], "Ctrl Alt S");
        assert_eq!(saved["drawing.undo"], "");
        let loaded = Keymap::from_overrides(&saved);
        assert!(loaded.errors.is_empty());
        assert_eq!(loaded.keymap, keymap);
        assert_eq!(loaded.keymap.chord(ActionId::Redo), Some(chord("Ctrl Y")));

        let newer = [
            ("chart.snapshot", "Ctrl Alt S"),
            ("future.action", "Alt Shift 9"),
            ("drawing.redo", "Alt Nope"),
            ("alert.create", "Shift A"),
            ("market.overview.toggle", "alt+m"),
        ];
        let loaded = Keymap::from_overrides(newer);
        assert_eq!(
            loaded.keymap.chord(ActionId::Snapshot),
            Some(chord("Ctrl Alt S"))
        );
        assert_eq!(loaded.keymap.chord(ActionId::Redo), Some(chord("Ctrl Y")));
        assert_eq!(loaded.keymap.chord(ActionId::Alert), Some(chord("Alt A")));
        assert!(loaded.keymap.is_default(ActionId::Overview));
        assert_eq!(
            loaded.errors,
            [
                OverrideError::InvalidChord {
                    id: "drawing.redo".into(),
                    value: "Alt Nope".into(),
                    source: ChordParseError::UnknownToken("Nope".into()),
                },
                OverrideError::NotAssignable {
                    id: "alert.create".into(),
                    chord: chord("Shift A"),
                },
            ]
        );
        let resaved = loaded.keymap.to_overrides();
        assert_eq!(resaved.len(), 2);
        assert_eq!(
            resaved["future.action"], "Alt Shift 9",
            "kept for the newer version"
        );
        assert_eq!(resaved["chart.snapshot"], "Ctrl Alt S");
    }

    /// Checks redo's second key: Ctrl+Shift+Z redoes until an action is
    /// bound to it, and never fires from text entry.
    #[test]
    fn redo_fallback_yields_to_bindings() {
        let ctrl_shift_z = chord("Ctrl Shift Z");
        let mut keymap = Keymap::new();
        assert_eq!(keymap.action_for(ctrl_shift_z), None);
        for context in [
            FocusContext::Chart,
            FocusContext::Workspace,
            FocusContext::Editor,
        ] {
            assert_eq!(
                keymap.resolve(context, ctrl_shift_z),
                Resolution::Action(ActionId::Redo),
                "{context:?}"
            );
        }
        assert_eq!(
            keymap.resolve(FocusContext::Chart, chord("Cmd Shift Z")),
            Resolution::Action(ActionId::Redo),
            "Cmd on macOS is the same chord"
        );
        assert_eq!(
            keymap.resolve(FocusContext::TextInput, ctrl_shift_z),
            Resolution::Unhandled
        );
        assert_eq!(
            keymap.resolve(FocusContext::EditorText, ctrl_shift_z),
            Resolution::Unhandled
        );
        keymap.unbind(ActionId::Redo);
        assert_eq!(
            keymap.resolve(FocusContext::Chart, ctrl_shift_z),
            Resolution::Action(ActionId::Redo),
            "the second key works with Ctrl+Y taken off"
        );
        keymap
            .bind(ActionId::HideDrawings, ctrl_shift_z)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            keymap.resolve(FocusContext::Chart, ctrl_shift_z),
            Resolution::Action(ActionId::HideDrawings),
            "a binding takes the chord from the fallback"
        );
        keymap.reset_all();
        assert_eq!(
            keymap.resolve(FocusContext::Chart, ctrl_shift_z),
            Resolution::Action(ActionId::Redo)
        );
    }

    /// Checks that typing in any text field never triggers a global action.
    #[test]
    fn text_entry_never_runs_global_actions() {
        let mut keymap = Keymap::new();
        keymap
            .bind(ActionId::Tool(DrawingTool::Callout), chord("F7"))
            .unwrap_or_else(|e| panic!("{e}"));
        let blocked = [
            FocusContext::TextInput,
            FocusContext::EditorText,
            FocusContext::EditorTree,
            FocusContext::AgentInput,
            FocusContext::Dialog,
            FocusContext::SymbolSearch,
            FocusContext::ImeComposition,
            FocusContext::Recording,
        ];
        for context in blocked {
            assert!(!context.allows_global_bindings());
            for modifiers in 0..8u8 {
                for key in Key::ALL {
                    let c = Chord::new(
                        crate::Modifiers {
                            primary: modifiers & 1 != 0,
                            alt: modifiers & 2 != 0,
                            shift: modifiers & 4 != 0,
                        },
                        *key,
                    );
                    let resolved = keymap.resolve(context, c);
                    assert!(
                        !matches!(resolved, Resolution::Action(_)),
                        "{context:?} {c}: {resolved:?}"
                    );
                }
            }
        }
        for c in ["A", "Shift A", "7", "Slash", "Alt T", "Ctrl Z", "Escape"] {
            assert_eq!(
                keymap.resolve(FocusContext::TextInput, chord(c)),
                Resolution::Unhandled
            );
        }
    }

    /// Checks that IME composition leaves every key to the IME.
    #[test]
    fn ime_composition_suppresses_everything() {
        let keymap = Keymap::new();
        for modifiers in 0..8u8 {
            for key in Key::ALL {
                let c = Chord::new(
                    crate::Modifiers {
                        primary: modifiers & 1 != 0,
                        alt: modifiers & 2 != 0,
                        shift: modifiers & 4 != 0,
                    },
                    *key,
                );
                assert_eq!(
                    keymap.resolve(FocusContext::ImeComposition, c),
                    Resolution::Unhandled,
                    "{c}"
                );
            }
        }
    }

    /// Checks the chart's fixed keys and their order against globals.
    #[test]
    fn chart_keys() {
        let keymap = Keymap::new();
        let on_chart = |text: &str| keymap.resolve(FocusContext::Chart, chord(text));
        use ContextCommand::*;
        assert_eq!(on_chart("Escape"), Resolution::Command(CancelDrawing));
        assert_eq!(
            on_chart("Delete"),
            Resolution::Command(DeleteSelectedDrawing)
        );
        assert_eq!(
            on_chart("Backspace"),
            Resolution::Command(DeleteSelectedDrawing)
        );
        assert_eq!(on_chart("ArrowLeft"), Resolution::Command(PanBackward));
        assert_eq!(on_chart("ArrowRight"), Resolution::Command(PanForward));
        assert_eq!(
            on_chart("Alt ArrowLeft"),
            Resolution::Action(ActionId::ChartLeft)
        );
        assert_eq!(on_chart("Slash"), Resolution::Command(OpenIndicators));
        assert_eq!(on_chart("4"), Resolution::Command(OpenIntervalPrompt));
        assert_eq!(on_chart("Alt 4"), Resolution::Action(ActionId::Workspace4));
        assert_eq!(on_chart("K"), Resolution::Command(OpenSymbolSearch));
        assert_eq!(on_chart("Shift K"), Resolution::Command(OpenSymbolSearch));
        assert_eq!(
            on_chart("Shift F"),
            Resolution::Action(ActionId::FullScreen),
            "global first"
        );
        assert_eq!(on_chart("Alt K"), Resolution::Unhandled);
        assert_eq!(on_chart("ArrowUp"), Resolution::Unhandled);
    }

    /// Checks the inner contexts that refine the chart.
    #[test]
    fn chart_refinements() {
        let keymap = Keymap::new();
        let esc = chord("Escape");
        assert_eq!(
            keymap.resolve(FocusContext::MarkerPlacement, esc),
            Resolution::Command(ContextCommand::CancelMarkerPlacement)
        );
        assert_eq!(
            keymap.resolve(FocusContext::MarkerPlacement, chord("Delete")),
            Resolution::Command(ContextCommand::DeleteSelectedDrawing),
            "the chart's other keys still work"
        );
        assert_eq!(
            keymap.resolve(FocusContext::MarkerPlacement, chord("Alt T")),
            Resolution::Action(ActionId::Tool(DrawingTool::TrendLine))
        );
        assert_eq!(
            keymap.resolve(FocusContext::AgentConfirmation, chord("2")),
            Resolution::Command(ContextCommand::AnswerOption2)
        );
        assert_eq!(
            keymap.resolve(FocusContext::AgentConfirmation, chord("5")),
            Resolution::Command(ContextCommand::OpenIntervalPrompt)
        );
        assert_eq!(
            keymap.resolve(FocusContext::Overview, esc),
            Resolution::Command(ContextCommand::OverviewBack)
        );
        assert_eq!(
            keymap.resolve(FocusContext::Overview, chord("Alt M")),
            Resolution::Action(ActionId::Overview)
        );
        assert_eq!(
            keymap.resolve(FocusContext::Workspace, esc),
            Resolution::Unhandled
        );
    }

    /// Checks the editor's keys and that they win over global bindings.
    #[test]
    fn editor_keys() {
        let keymap = Keymap::new();
        use ContextCommand::*;
        let ctrl_w = chord("Ctrl W");
        assert_eq!(
            keymap.resolve(FocusContext::Chart, ctrl_w),
            Resolution::Action(ActionId::CloseWorkspace)
        );
        assert_eq!(
            keymap.resolve(FocusContext::Editor, ctrl_w),
            Resolution::Command(CloseScriptTab)
        );
        assert_eq!(
            keymap.resolve(FocusContext::EditorText, ctrl_w),
            Resolution::Command(CloseScriptTab)
        );
        assert_eq!(
            keymap.resolve(FocusContext::Editor, chord("Ctrl T")),
            Resolution::Action(ActionId::NewWorkspace)
        );
        assert_eq!(
            keymap.resolve(FocusContext::EditorText, chord("Ctrl T")),
            Resolution::Unhandled
        );
        let text = |t: &str| keymap.resolve(FocusContext::EditorText, chord(t));
        assert_eq!(text("Ctrl Enter"), Resolution::Command(RunScript));
        assert_eq!(text("Ctrl S"), Resolution::Command(SaveScript));
        assert_eq!(text("Ctrl B"), Resolution::Command(ToggleEditorSidebar));
        assert_eq!(text("Ctrl Slash"), Resolution::Command(ToggleComment));
        assert_eq!(text("Tab"), Resolution::Command(Indent));
        assert_eq!(text("Shift Tab"), Resolution::Command(Outdent));
        assert_eq!(text("Enter"), Resolution::Command(NewLineKeepIndent));
        assert_eq!(text("A"), Resolution::Unhandled);
        let tree = |t: &str| keymap.resolve(FocusContext::EditorTree, chord(t));
        assert_eq!(tree("ArrowLeft"), Resolution::Command(TreeCollapse));
        assert_eq!(tree("Home"), Resolution::Command(TreeFirst));
        assert_eq!(tree("F2"), Resolution::Command(TreeRename));
        assert_eq!(tree("Delete"), Resolution::Command(TreeDelete));
        assert_eq!(tree("Escape"), Resolution::Command(TreeLeave));
        assert_eq!(tree("Ctrl V"), Resolution::Command(TreePaste));
        assert_eq!(tree("Ctrl S"), Resolution::Command(SaveScript));
        assert_eq!(
            keymap.shadowed_in(ActionId::CloseWorkspace),
            [(FocusContext::Editor, CloseScriptTab)]
        );
        assert!(keymap.shadowed_in(ActionId::Undo).is_empty());
    }

    /// Checks symbol search, plain dialogs and the agent prompt.
    #[test]
    fn dialog_and_agent_keys() {
        let keymap = Keymap::new();
        use ContextCommand::*;
        let search = |t: &str| keymap.resolve(FocusContext::SymbolSearch, chord(t));
        assert_eq!(search("Tab"), Resolution::Command(NextCategory));
        assert_eq!(search("Shift Tab"), Resolution::Command(PreviousCategory));
        assert_eq!(search("ArrowUp"), Resolution::Command(SelectPrevious));
        assert_eq!(search("ArrowDown"), Resolution::Command(SelectNext));
        assert_eq!(search("Enter"), Resolution::Command(OpenSymbol));
        assert_eq!(
            search("Shift Enter"),
            Resolution::Command(AddSymbolToWatchlist)
        );
        assert_eq!(search("Escape"), Resolution::Command(CloseDialog));
        assert_eq!(
            search("Alt T"),
            Resolution::Unhandled,
            "typing goes to the field"
        );
        let dialog = |t: &str| keymap.resolve(FocusContext::Dialog, chord(t));
        assert_eq!(dialog("Enter"), Resolution::Command(Submit));
        assert_eq!(dialog("Escape"), Resolution::Command(CloseDialog));
        assert_eq!(dialog("Ctrl Z"), Resolution::Unhandled);
        let agent = |t: &str| keymap.resolve(FocusContext::AgentInput, chord(t));
        assert_eq!(agent("Enter"), Resolution::Command(SendPrompt));
        assert_eq!(agent("Shift Enter"), Resolution::Command(PromptNewLine));
        assert_eq!(agent("Ctrl V"), Resolution::Command(PasteImage));
        assert_eq!(agent("1"), Resolution::Unhandled);
    }

    /// Checks the recorder: Esc cancels, Delete clears, assignable chords
    /// are recorded and the rest ignored.
    #[test]
    fn recording() {
        let keymap = Keymap::new();
        let rec = |t: &str| keymap.resolve(FocusContext::Recording, chord(t));
        assert_eq!(
            rec("Escape"),
            Resolution::Command(ContextCommand::CancelRecording)
        );
        assert_eq!(
            rec("Delete"),
            Resolution::Command(ContextCommand::ClearRecordedBinding)
        );
        assert_eq!(
            rec("Backspace"),
            Resolution::Command(ContextCommand::ClearRecordedBinding)
        );
        assert_eq!(rec("Ctrl Alt S"), Resolution::Record(chord("Ctrl Alt S")));
        assert_eq!(
            rec("Alt T"),
            Resolution::Record(chord("Alt T")),
            "even when in use"
        );
        assert_eq!(rec("F5"), Resolution::Record(chord("F5")));
        assert_eq!(rec("K"), Resolution::Ignored);
        assert_eq!(rec("Shift F"), Resolution::Ignored);
        assert_eq!(rec("Ctrl Delete"), Resolution::Ignored);
    }

    /// Checks that exactly the workspace tab keys are browser-reserved by
    /// default, and that rebinding clears the flag.
    #[test]
    fn browser_reserved_defaults() {
        let mut keymap = Keymap::new();
        assert_eq!(
            keymap.browser_reserved_actions(),
            [
                ActionId::NextWorkspace,
                ActionId::PrevWorkspace,
                ActionId::NewWorkspace,
                ActionId::CloseWorkspace,
                ActionId::ReopenWorkspace,
            ]
        );
        keymap
            .bind(ActionId::NewWorkspace, chord("Ctrl Alt N"))
            .unwrap_or_else(|e| panic!("{e}"));
        keymap.unbind(ActionId::CloseWorkspace);
        assert_eq!(
            keymap.browser_reserved_actions(),
            [
                ActionId::NextWorkspace,
                ActionId::PrevWorkspace,
                ActionId::ReopenWorkspace,
            ]
        );
        assert_eq!(
            keymap.resolve(FocusContext::Chart, chord("Ctrl Shift T")),
            Resolution::Action(ActionId::ReopenWorkspace),
            "the desktop binding stays"
        );
    }

    /// Checks labels per platform through the keymap.
    #[test]
    fn labels() {
        let keymap = Keymap::new();
        assert_eq!(
            keymap.label(ActionId::ReopenWorkspace, Platform::Windows),
            "Ctrl+Shift+T"
        );
        assert_eq!(
            keymap.label(ActionId::ReopenWorkspace, Platform::MacOs),
            "Cmd+Shift+T"
        );
        assert_eq!(keymap.label(ActionId::Overview, Platform::Linux), "Alt+M");
        assert_eq!(
            keymap.label(ActionId::Tool(DrawingTool::Abcd), Platform::Linux),
            "",
            "unbound"
        );
    }
}
