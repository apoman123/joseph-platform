// SPDX-License-Identifier: MIT
//! Checks that the checked-in Terminal keymap contract matches the crate.

use joseph_terminal_keymap::{ActionId, CONTRACT_PATH, default_keymap_json};
use std::path::Path;

/// Checks that the JSON the Terminal reads equals the generated contract, so
/// a change to actions, defaults or keys cannot ship without the Terminal
/// seeing it.
#[test]
fn checked_in_contract_is_current() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(CONTRACT_PATH);
    let checked_in = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    assert!(
        checked_in == default_keymap_json(),
        "{CONTRACT_PATH} is stale; regenerate it from the repository root with \
         `cargo run -p joseph-terminal-keymap --bin export-keymap -- {CONTRACT_PATH}`"
    );
}

/// Checks that the Web Terminal gives every action a command: each stable
/// action ID is a key of `ACTION_COMMANDS` in `terminal-shell/src/keymap.ts`,
/// and that table names no action the crate does not know.
#[test]
fn every_action_has_a_web_terminal_command() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../joseph-terminal/packages/terminal-shell/src/keymap.ts");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let start = source
        .find("export const ACTION_COMMANDS")
        .expect("ACTION_COMMANDS in keymap.ts");
    let body = &source[start..];
    let body = &body[..body.find("\n};").expect("end of ACTION_COMMANDS")];
    let keys: Vec<&str> = body
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('\''))
        .filter_map(|rest| rest.split_once("':").map(|(key, _)| key))
        .collect();
    for action in ActionId::ALL {
        assert!(
            keys.contains(&action.id()),
            "{} has no command in ACTION_COMMANDS",
            action.id()
        );
    }
    for key in &keys {
        assert!(
            ActionId::from_id(key).is_some(),
            "ACTION_COMMANDS names unknown action {key}"
        );
    }
    assert_eq!(keys.len(), ActionId::ALL.len());
}
