// SPDX-License-Identifier: AGPL-3.0-only
//! Checks that the checked-in Terminal keymap contract matches the crate.

use joseph_terminal_keymap::{CONTRACT_PATH, default_keymap_json};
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
