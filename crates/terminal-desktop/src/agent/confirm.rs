// SPDX-License-Identifier: MIT
//! The chat-scoped confirmation policy behind the ACP approval transport
//! (T3 C1).
//!
//! Tier 3 of the agent panel is execution *with approvals*: the agent may
//! run, but a dangerous action only happens when the user answers a
//! permission request on the panel. This module holds the policy half of
//! that contract; [`super::acp`] holds the transport half.
//!
//! # What requires confirmation, and who decides
//!
//! The host never second-guesses the agent's own approval gate. Hermes's
//! ACP server runs every turn with its interactive approval context bound
//! (a contextvar, not the `HERMES_INTERACTIVE` environment variable), so:
//!
//! - a command matching Hermes's dangerous patterns (a recursive delete,
//!   a force push, a pipe-to-shell, …) reaches the approval gate; the
//!   gate's decision is what the panel sees. Under the default
//!   `approvals.mode: smart` ([`DEFAULT_APPROVALS_MODE`], Hermes's
//!   built-in default) a guardian LLM reviews the flagged command first:
//!   the clearly safe auto-approve, and the uncertain and the genuinely
//!   dangerous arrive as an ACP `session/request_permission` request —
//!   the panel's decision is the decision. Under `manual` every flagged
//!   command asks; under `off` the recoverable layer is bypassed (the
//!   floors still apply);
//! - the floors (hardline patterns, `sudo -S` password piping, the
//!   user's own `approvals.deny` globs) fire *before* any prompt, before
//!   the guardian and before every bypass (`--yolo`, `approvals.mode:
//!   off`, an unattended approve knob): a floored command never produces
//!   a permission request at all — it is blocked inside the turn. There
//!   is nothing for the panel to approve, and this host never offers a
//!   way around a floor;
//! - file edits follow the ACP session mode (`default` asks,
//!   `accept_edits`/`dont_ask` relax workspace edits, sensitive paths
//!   always ask). The host surfaces the mode; switching it is the
//!   panel's explicit user action, never a silent default.
//!
//! # The chat-scoped model
//!
//! A permission request is scoped to one chat: the ACP `sessionId` it
//! carries maps to the chat through the host's session registry, and the
//! panel's answer is only accepted for that same chat. The rules the
//! host enforces, all fail-closed:
//!
//! 1. **No auto-approval.** Every request is surfaced to the panel; the
//!    host never answers one on the user's behalf.
//! 2. **No answer is a deny.** Hermes self-denies after
//!    `approvals.timeout` (default 300 s) when nobody answers; the host
//!    answers `cancelled` for a request whose session it cannot map to a
//!    chat, so an unmapped request can never execute anything.
//! 3. **The option set is the request's.** An answer must carry an
//!    `optionId` the request offered; anything else is rejected here
//!    (Hermes would deny it too — [`hermes_approval_result`] documents
//!    the mapping).
//! 4. **Nothing loosens the guardrails.** The host never passes
//!    `--yolo`, never sets `HERMES_*`/`JOSEPH_*` variables, and never
//!    writes Hermes's config: [`ApprovalsPolicy`] *reads* the profile's
//!    `approvals` settings so the panel can surface them (for example
//!    `single_query_mode: approve` making headless runs
//!    unattended-capable — the floors still apply), and changes nothing.
//!
//! # Reading the profile's approvals settings
//!
//! [`ApprovalsPolicy::read`] parses the `approvals` section of the
//! profile's `config.yaml` (`$HOME/.hermes/config.yaml` for the default
//! profile, `$HOME/.hermes/profiles/<name>/config.yaml` for a named one
//! — the layout Hermes's `-p` flag selects). The parse is deliberately
//! narrow: Hermes writes the file itself, so a line-oriented reader
//! extracts the documented keys (`mode`, `timeout`, `deny`,
//! `single_query_mode`, `cron_mode`, `unattended_mode`) and reports
//! everything else as unset. It is a read-only display: an unreadable or
//! malformed file is reported, never repaired, and the panel shows the
//! settings as they are.

use std::path::PathBuf;

use serde::Serialize;

use super::bridge::is_valid_hermes_profile;

/// The option id for "allow this one action".
pub const OPTION_ALLOW_ONCE: &str = "allow_once";
/// The option id for "allow this action for the rest of the session".
pub const OPTION_ALLOW_SESSION: &str = "allow_session";
/// The option id for "allow this action permanently".
pub const OPTION_ALLOW_ALWAYS: &str = "allow_always";
/// The option id for "deny this one action".
pub const OPTION_DENY: &str = "deny";
/// The option id for "deny this action and never ask again".
pub const OPTION_DENY_ALWAYS: &str = "deny_always";

/// Returns the Hermes approval result the option id `option_id` produces
/// (`once`, `session`, `always` or `deny`), or `None` for an id Hermes
/// would not recognise — Hermes denies those too
/// (`acp_adapter/permissions.py`'s `_OPTION_ID_TO_HERMES`).
pub fn hermes_approval_result(option_id: &str) -> Option<&'static str> {
    match option_id {
        OPTION_ALLOW_ONCE => Some("once"),
        OPTION_ALLOW_SESSION => Some("session"),
        OPTION_ALLOW_ALWAYS => Some("always"),
        OPTION_DENY | OPTION_DENY_ALWAYS => Some("deny"),
        _ => None,
    }
}

/// Why a confirmation answer was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfirmError {
    /// Reports an answer whose option id the request did not offer;
    /// Hermes would deny it, the host rejects it before the wire.
    #[error("the option `{0}` was not offered by the permission request")]
    UnknownOption(String),
    /// Reports an answer for a different chat than the request's.
    #[error("the permission request belongs to another chat")]
    CrossChat,
    /// Reports an answer to a request that was already answered or
    /// expired (Hermes's timeout self-denies it).
    #[error("the permission request is no longer pending")]
    NotPending,
}

/// The user's decision on one permission request, in ACP wire shape.
///
/// A selected option carries its `optionId`; the deny paths Hermes maps
/// to `deny` (`deny`, `deny_always`) are selections like any other —
/// Hermes's `_map_outcome_to_hermes` reads the id. `Cancelled` is the
/// protocol's explicit denial (no selection), which the host uses for
/// the fail-closed paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    /// The user selected an offered option.
    Selected {
        /// Holds the `optionId` the user chose.
        option_id: String,
    },
    /// The request was denied without a selection.
    Cancelled,
}

impl PermissionDecision {
    /// Validates `option_id` against the options `offered` and returns
    /// the decision the host sends back to ACP.
    ///
    /// # Errors
    ///
    /// Returns [`ConfirmError::UnknownOption`] when the id is not one of
    /// `offered` — an unoffered option can never reach the wire, even
    /// though Hermes would deny it, so the panel's mistake is visible.
    pub fn validate(
        option_id: &str,
        offered: &[String],
    ) -> Result<PermissionDecision, ConfirmError> {
        if offered.iter().any(|id| id == option_id) {
            Ok(PermissionDecision::Selected {
                option_id: option_id.to_string(),
            })
        } else {
            Err(ConfirmError::UnknownOption(option_id.to_string()))
        }
    }

    /// Returns the decision the host sends for a request it cannot map
    /// to a chat: an explicit denial. Fail-closed — an unmapped request
    /// can never execute anything.
    pub fn unknown_session() -> PermissionDecision {
        PermissionDecision::Cancelled
    }

    /// Returns the decision as the `outcome` object of an ACP
    /// `session/request_permission` response.
    pub fn to_wire(&self) -> serde_json::Value {
        match self {
            PermissionDecision::Selected { option_id } => serde_json::json!({
                "outcome": {"outcome": "selected", "optionId": option_id},
            }),
            PermissionDecision::Cancelled => serde_json::json!({
                "outcome": {"outcome": "cancelled"},
            }),
        }
    }
}

/// The chat-scoped confirmation policy the ACP host enforces.
///
/// A unit struct: the policy is the set of rules, not per-host state —
/// the host keeps the per-chat pending-request state itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfirmationPolicy;

impl ConfirmationPolicy {
    /// Validates the panel's answer to a pending permission request and
    /// returns the decision to send back to ACP.
    ///
    /// `chat_id` must be the chat the request arrived for and
    /// `option_id` must be one of the request's offered options; both
    /// checks are fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`ConfirmError::CrossChat`] for another chat's request,
    /// [`ConfirmError::NotPending`] when the request is no longer
    /// pending, or [`ConfirmError::UnknownOption`] for an unoffered
    /// option id.
    pub fn decide(
        &self,
        pending_chat: &str,
        pending: bool,
        chat_id: &str,
        option_id: &str,
        offered: &[String],
    ) -> Result<PermissionDecision, ConfirmError> {
        if pending_chat != chat_id {
            return Err(ConfirmError::CrossChat);
        }
        if !pending {
            return Err(ConfirmError::NotPending);
        }
        PermissionDecision::validate(option_id, offered)
    }
}

/// The mode Hermes runs on when the profile configures none: its
/// built-in `DEFAULT_CONFIG` (`hermes_cli/config_defaults.py`) sets
/// `approvals.mode` to `smart` — a guardian LLM reviews flagged commands
/// and auto-approves the clearly safe ones; the uncertain and the
/// genuinely dangerous reach the human surface (the panel's card).
pub const DEFAULT_APPROVALS_MODE: &str = "smart";

/// The `approvals` settings of one Hermes profile, as the panel surfaces
/// them. Read-only: nothing here changes Hermes's configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ApprovalsPolicy {
    /// Holds the profile name the settings were read from, or `None`
    /// for the default profile.
    pub profile: Option<String>,
    /// Holds the config file the settings were read from.
    pub config_path: PathBuf,
    /// Holds whether the config file exists and was read.
    pub found: bool,
    /// Holds `approvals.mode` (`manual`, `smart` or `off`), or `None`
    /// when unset — the effective mode is then
    /// [`DEFAULT_APPROVALS_MODE`], Hermes's built-in default. `off`
    /// bypasses the recoverable approval layer only; the floors still
    /// apply.
    pub mode: Option<String>,
    /// Holds `approvals.timeout` in seconds — how long Hermes waits for
    /// an answer before it self-denies (Hermes's default is 300).
    pub timeout_secs: Option<u64>,
    /// Holds `approvals.single_query_mode` (`approve` or `deny`; Hermes
    /// defaults to `deny`): whether `chat -q` single-query runs may
    /// execute dangerous commands without a user present.
    pub single_query_mode: Option<String>,
    /// Holds `approvals.cron_mode` (`approve` or `deny`; default `deny`).
    pub cron_mode: Option<String>,
    /// Holds `approvals.unattended_mode` (`approve` or `deny`; default
    /// `deny`).
    pub unattended_mode: Option<String>,
    /// Holds the user's `approvals.deny` globs — commands blocked
    /// unconditionally, before every bypass.
    pub deny_globs: Vec<String>,
    /// Holds why the file could not be read or parsed, when it could not.
    pub read_error: Option<String>,
}

impl ApprovalsPolicy {
    /// Returns the policy of the profile `profile` (`None` for the
    /// default profile), read from its `config.yaml` under `$HOME/.hermes`
    /// — the layout Hermes's `-p` flag selects. A missing file is not an
    /// error (Hermes runs on defaults); a malformed one is reported.
    ///
    /// # Errors
    ///
    /// Returns [`ApprovalsError::MissingHome`] when `$HOME` is not set
    /// and [`ApprovalsError::BadProfile`] for a profile name that cannot
    /// name a directory. An unreadable file is reported in
    /// [`ApprovalsPolicy::read_error`], not as an error.
    pub fn read(profile: Option<&str>) -> Result<ApprovalsPolicy, ApprovalsError> {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or(ApprovalsError::MissingHome)?;
        let mut root = home.join(".hermes");
        if let Some(name) = profile {
            if !is_valid_hermes_profile(name) {
                return Err(ApprovalsError::BadProfile(name.to_string()));
            }
            root = root.join("profiles").join(name);
        }
        let config_path = root.join("config.yaml");
        let mut policy = ApprovalsPolicy {
            profile: profile.map(str::to_string),
            config_path: config_path.clone(),
            ..ApprovalsPolicy::default()
        };
        let Ok(text) = std::fs::read_to_string(&config_path) else {
            // A missing config is Hermes's first-run state: the defaults
            // govern (mode manual, the unattended knobs deny).
            policy.found = config_path.is_file();
            return Ok(policy);
        };
        policy.found = true;
        let section = approvals_section(&text);
        policy.mode = section.scalar("mode");
        policy.timeout_secs = section.scalar("timeout").and_then(|v| v.parse().ok());
        policy.single_query_mode = section.scalar("single_query_mode");
        policy.cron_mode = section.scalar("cron_mode");
        policy.unattended_mode = section.scalar("unattended_mode");
        policy.deny_globs = section.list("deny");
        Ok(policy)
    }

    /// Returns the effective `approvals.mode` for the panel: the
    /// configured value, or [`DEFAULT_APPROVALS_MODE`] (`smart`) —
    /// Hermes's built-in default — when unset.
    pub fn effective_mode(&self) -> &str {
        self.mode.as_deref().unwrap_or(DEFAULT_APPROVALS_MODE)
    }
}

/// Why the approvals settings could not be located at all.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalsError {
    /// Reports a shell without `$HOME`: Hermes's profile layout cannot
    /// be located.
    #[error("HOME is not set; the Hermes approvals settings cannot be located")]
    MissingHome,
    /// Reports a profile name that cannot name a directory under
    /// `~/.hermes/profiles`.
    #[error(
        "the Hermes profile name must be 1 to 64 characters of lowercase letters, digits, hyphens and underscores, starting with a letter or digit: {0}"
    )]
    BadProfile(String),
}

/// The top-level `approvals:` block of a Hermes `config.yaml`, parsed.
struct ApprovalsSection {
    /// Holds the `key: value` scalars of the block.
    scalars: Vec<(String, String)>,
    /// Holds the `- item` entries of the block's list keys, by key.
    lists: Vec<(String, Vec<String>)>,
}

impl ApprovalsSection {
    /// Returns the scalar value of `key`, unquoted.
    fn scalar(&self, key: &str) -> Option<String> {
        self.scalars
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    /// Returns the list entries of `key`.
    fn list(&self, key: &str) -> Vec<String> {
        self.lists
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
}

/// Parses the top-level `approvals:` block of `text`: the two-space
/// indented `key: value` scalars and `- item` list entries Hermes writes
/// (and nothing deeper — the documented keys are all scalars or a flat
/// list). Comments and blank lines are skipped; any other shape simply
/// does not match and stays unset.
fn approvals_section(text: &str) -> ApprovalsSection {
    let mut section = ApprovalsSection {
        scalars: Vec::new(),
        lists: Vec::new(),
    };
    let mut inside = false;
    let mut current_list: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_end();
        let content = trimmed.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = trimmed.len() - content.len();
        if indent == 0 {
            // A new top-level key: the approvals block ended.
            inside = content.starts_with("approvals:") && content[10..].trim().is_empty();
            current_list = None;
            continue;
        }
        if !inside {
            continue;
        }
        if indent < 2 {
            // Malformed indentation: not a key this reader understands.
            continue;
        }
        if let Some(item) = content.strip_prefix("- ") {
            if let Some(list) = current_list.as_ref() {
                push_entry(&mut section, list, item.trim());
            }
            continue;
        }
        current_list = None;
        if let Some((key, value)) = content.split_once(':') {
            let key = key.trim();
            let value = unquote(value.trim());
            if value.is_empty() {
                // `deny:` with the entries on the following lines.
                section.lists.push((key.to_string(), Vec::new()));
                current_list = Some(key.to_string());
            } else {
                push_scalar(&mut section, key, &value);
            }
        }
    }
    section
}

/// Records the scalar `key: value`, replacing an earlier value of the
/// same key (Hermes writes one).
fn push_scalar(section: &mut ApprovalsSection, key: &str, value: &str) {
    if let Some(slot) = section.scalars.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value.to_string();
    } else {
        section.scalars.push((key.to_string(), value.to_string()));
    }
}

/// Appends one `- item` entry to the list `key`.
fn push_entry(section: &mut ApprovalsSection, key: &str, item: &str) {
    if item.is_empty() {
        return;
    }
    match section.lists.iter_mut().find(|(k, _)| k == key) {
        Some((_, entries)) => entries.push(unquote(item)),
        None => section.lists.push((key.to_string(), vec![unquote(item)])),
    };
}

/// Strips one matching layer of quotes from a YAML scalar value.
fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the option-id vocabulary: the five ids the ACP transport
    /// offers, their Hermes results, and the deny of an unknown id.
    #[test]
    fn option_ids_map_to_hermes_results() {
        assert_eq!(hermes_approval_result(OPTION_ALLOW_ONCE), Some("once"));
        assert_eq!(
            hermes_approval_result(OPTION_ALLOW_SESSION),
            Some("session")
        );
        assert_eq!(hermes_approval_result(OPTION_ALLOW_ALWAYS), Some("always"));
        assert_eq!(hermes_approval_result(OPTION_DENY), Some("deny"));
        assert_eq!(hermes_approval_result(OPTION_DENY_ALWAYS), Some("deny"));
        assert_eq!(hermes_approval_result("allow_forever"), None);
        assert_eq!(hermes_approval_result(""), None);
    }

    /// Checks the decision validation: an offered option is a selection
    /// with that id, an unoffered one is rejected before the wire, and
    /// the fail-closed paths deny.
    #[test]
    fn decisions_are_validated_fail_closed() {
        let policy = ConfirmationPolicy;
        let offered: Vec<String> = [
            OPTION_ALLOW_ONCE,
            OPTION_ALLOW_SESSION,
            OPTION_DENY,
            OPTION_DENY_ALWAYS,
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let decision = policy
            .decide("chat-1", true, "chat-1", OPTION_ALLOW_ONCE, &offered)
            .expect("an offered option");
        assert_eq!(
            decision,
            PermissionDecision::Selected {
                option_id: OPTION_ALLOW_ONCE.into()
            }
        );
        assert!(matches!(
            policy.decide("chat-1", true, "chat-2", OPTION_DENY, &offered),
            Err(ConfirmError::CrossChat)
        ));
        assert!(matches!(
            policy.decide("chat-1", false, "chat-1", OPTION_DENY, &offered),
            Err(ConfirmError::NotPending)
        ));
        assert!(matches!(
            policy.decide("chat-1", true, "chat-1", "allow_forever", &offered),
            Err(ConfirmError::UnknownOption(_))
        ));
        // The fail-closed decision for an unmapped session is a denial.
        assert_eq!(
            PermissionDecision::unknown_session(),
            PermissionDecision::Cancelled
        );
    }

    /// Checks the wire shapes: a selection carries its option id, the
    /// deny paths are selections too, and the fail-closed denial is the
    /// protocol's cancelled outcome.
    #[test]
    fn decisions_serialize_for_the_acp_wire() {
        let selected = PermissionDecision::Selected {
            option_id: OPTION_ALLOW_SESSION.into(),
        }
        .to_wire();
        assert_eq!(
            selected,
            serde_json::json!({"outcome": {"outcome": "selected", "optionId": "allow_session"}})
        );
        let denied = PermissionDecision::Selected {
            option_id: OPTION_DENY_ALWAYS.into(),
        }
        .to_wire();
        assert_eq!(denied["outcome"]["optionId"], "deny_always");
        let cancelled = PermissionDecision::Cancelled.to_wire();
        assert_eq!(
            cancelled,
            serde_json::json!({"outcome": {"outcome": "cancelled"}})
        );
    }

    /// The fixture: a Hermes `config.yaml` with an approvals block among
    /// unrelated sections, comments and quoted values.
    const CONFIG: &str = "\
# Hermes config (a fixture for the approvals reader)
model: claude-sonnet
approvals:
  # How flagged actions are gated.
  mode: smart
  timeout: 420
  single_query_mode: deny
  cron_mode: approve
  deny:
    - \"git push --force\"
    - 'curl * | sh'
unrelated:
  approvals: nested-not-top-level
  mode: off
";

    /// Checks the narrow reader: the documented keys of the top-level
    /// `approvals` block, quoted scalars and list entries, and the
    /// nested look-alike that must not match.
    #[test]
    fn the_reader_extracts_the_documented_keys() {
        let section = approvals_section(CONFIG);
        assert_eq!(section.scalar("mode").as_deref(), Some("smart"));
        assert_eq!(section.scalar("timeout").as_deref(), Some("420"));
        assert_eq!(section.scalar("single_query_mode").as_deref(), Some("deny"));
        assert_eq!(section.scalar("cron_mode").as_deref(), Some("approve"));
        assert_eq!(section.scalar("unattended_mode"), None);
        assert_eq!(
            section.list("deny"),
            ["git push --force", "curl * | sh"],
            "the globs keep their quotes stripped and their stars"
        );
        // The nested `approvals:` under `unrelated` is not the block.
        assert_eq!(section.scalar("mode"), Some("smart".to_string()));
    }

    /// Checks the reader's edge cases: no block, empty values, a list
    /// without entries, and an unquoted scalar.
    #[test]
    fn the_reader_tolerates_missing_and_empty_shapes() {
        let empty = approvals_section("model: x\n");
        assert_eq!(empty.scalar("mode"), None);
        assert!(empty.list("deny").is_empty());
        let bare = approvals_section("approvals:\n");
        assert_eq!(bare.scalar("mode"), None);
        let partial = "approvals:\n  mode: manual\n  deny:\nother:\n  x: 1\n";
        let section = approvals_section(partial);
        assert_eq!(section.scalar("mode").as_deref(), Some("manual"));
        assert!(section.list("deny").is_empty());
        let plain = approvals_section("approvals:\n  mode: off\n");
        assert_eq!(plain.scalar("mode").as_deref(), Some("off"));
    }

    /// Checks the profile layout: the default profile reads
    /// `$HOME/.hermes/config.yaml`, a named one reads its
    /// `profiles/<name>` directory, a malformed profile name is rejected
    /// before it can become a path, and a missing file is the first-run
    /// state rather than an error.
    #[test]
    fn the_policy_reads_the_profiles_layout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let previous = std::env::var_os("HOME");
        // SAFETY: the test process is single-threaded around this set;
        // the guard below restores it.
        unsafe { std::env::set_var("HOME", dir.path()) };
        struct Guard(Option<std::ffi::OsString>);
        impl Drop for Guard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => unsafe { std::env::set_var("HOME", value) },
                    None => unsafe { std::env::remove_var("HOME") },
                }
            }
        }
        let _guard = Guard(previous);

        // No config anywhere: the defaults govern (Hermes's built-in
        // default is the smart mode), nothing is an error.
        let policy = ApprovalsPolicy::read(None).expect("no home layout yet");
        assert!(!policy.found);
        assert_eq!(policy.effective_mode(), DEFAULT_APPROVALS_MODE);
        assert!(policy.deny_globs.is_empty());

        // The default profile's config is read.
        std::fs::create_dir_all(dir.path().join(".hermes")).expect("mkdir");
        std::fs::write(
            dir.path().join(".hermes/config.yaml"),
            "approvals:\n  mode: off\n  deny:\n    - \"sudo *\"\n",
        )
        .expect("write");
        let policy = ApprovalsPolicy::read(None).expect("default profile");
        assert!(policy.found);
        assert_eq!(policy.config_path, dir.path().join(".hermes/config.yaml"));
        assert_eq!(policy.effective_mode(), "off");
        assert_eq!(policy.deny_globs, ["sudo *"]);

        // A named profile reads its own directory.
        std::fs::create_dir_all(dir.path().join(".hermes/profiles/night-desk")).expect("mkdir");
        std::fs::write(
            dir.path().join(".hermes/profiles/night-desk/config.yaml"),
            "approvals:\n  mode: smart\n  timeout: 60\n  single_query_mode: approve\n",
        )
        .expect("write");
        let policy = ApprovalsPolicy::read(Some("night-desk")).expect("named profile");
        assert!(policy.found);
        assert_eq!(policy.profile.as_deref(), Some("night-desk"));
        assert_eq!(
            policy.config_path,
            dir.path().join(".hermes/profiles/night-desk/config.yaml")
        );
        assert_eq!(policy.effective_mode(), "smart");
        assert_eq!(policy.timeout_secs, Some(60));
        assert_eq!(policy.single_query_mode.as_deref(), Some("approve"));

        // A malformed profile name never becomes a path.
        for bad in ["../etc", "a/b", "Night", "", "-x"] {
            assert!(
                matches!(
                    ApprovalsPolicy::read(Some(bad)),
                    Err(ApprovalsError::BadProfile(_))
                ),
                "{bad:?} must be rejected"
            );
        }
    }
}
