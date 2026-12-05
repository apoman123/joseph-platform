// SPDX-License-Identifier: AGPL-3.0-only
//! `joseph://` deep links and launch arguments.
//!
//! The OS hands the app a deep link (or a file opened with it) either at
//! launch or, through the single-instance plugin, to the instance already
//! running. [`parse_launch_args`] turns those arguments into
//! [`LaunchRequest`]s. Links are untrusted input from any web page or
//! document, so only a few harmless forms are accepted:
//!
//! - `joseph://open` brings the window to the front;
//! - `joseph://open?ws=<token>` opens a workspace share token (the same
//!   base64url token as a `#ws=` share link); the UI validates it and asks
//!   nothing of the shell;
//! - a path to an existing `.json` file imports it as a workspace file.
//!
//! Nothing in a link can trigger a handoff, an update, an agent run or
//! reach a session token.

use std::path::PathBuf;

use url::Url;

/// The URL scheme the desktop app registers.
pub const SCHEME: &str = "joseph";

/// The longest share token accepted, matching the Terminal's share link
/// limit (64 KiB of JSON as base64).
pub const MAX_TOKEN_CHARS: usize = 64 * 1024 * 4 / 3 + 4;

/// What a launch argument asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchRequest {
    /// Shows and focuses the window.
    Focus,
    /// Opens a workspace share token.
    ShareToken(String),
    /// Imports the workspace file at the path.
    ImportFile(PathBuf),
}

/// Reads one `joseph://` link; returns `None` for anything not accepted.
pub fn parse_link(text: &str) -> Option<LaunchRequest> {
    let url = Url::parse(text).ok()?;
    if url.scheme() != SCHEME {
        return None;
    }
    // `joseph://open` parses with `open` as the host; `joseph:open` as the
    // path. Both spellings are accepted.
    let action = url
        .host_str()
        .unwrap_or_else(|| url.path().trim_matches('/'));
    if action != "open" {
        return None;
    }
    let token = url
        .query_pairs()
        .find(|(key, _)| key == "ws")
        .map(|(_, value)| value.into_owned());
    match token {
        None => Some(LaunchRequest::Focus),
        Some(token)
            if !token.is_empty()
                && token.len() <= MAX_TOKEN_CHARS
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
        {
            Some(LaunchRequest::ShareToken(token))
        }
        Some(_) => None,
    }
}

/// Turns the process arguments `args` (without the program name) into
/// launch requests, skipping flags and anything not accepted.
pub fn parse_launch_args<I, S>(args: I) -> Vec<LaunchRequest>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .filter_map(|arg| {
            let arg = arg.as_ref();
            if arg.starts_with(&format!("{SCHEME}:")) {
                return parse_link(arg);
            }
            if arg.starts_with('-') {
                return None;
            }
            let path = PathBuf::from(arg);
            let is_json = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            (is_json && path.is_file()).then_some(LaunchRequest::ImportFile(path))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the accepted link forms.
    #[test]
    fn accepts_open_links() {
        assert_eq!(parse_link("joseph://open"), Some(LaunchRequest::Focus));
        assert_eq!(parse_link("joseph:open"), Some(LaunchRequest::Focus));
        assert_eq!(
            parse_link("joseph://open?ws=eyJ4IjoxfQ"),
            Some(LaunchRequest::ShareToken("eyJ4IjoxfQ".into()))
        );
    }

    /// Checks that other schemes, actions and malformed tokens are refused.
    #[test]
    fn refuses_everything_else() {
        for bad in [
            "https://open?ws=abc",
            "joseph://handoff?code=123456",
            "joseph://update",
            "joseph://open?ws=",
            "joseph://open?ws=a%20b",
            "joseph://open?ws=<script>",
        ] {
            assert_eq!(parse_link(bad), None, "{bad}");
        }
        let long = format!("joseph://open?ws={}", "a".repeat(MAX_TOKEN_CHARS + 1));
        assert_eq!(parse_link(&long), None);
    }

    /// Checks argument parsing with flags, links and files.
    #[test]
    fn parses_launch_arguments() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("w.JSON");
        std::fs::write(&file, "{}").expect("writes");
        let missing = dir.path().join("missing.json");
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "x").expect("writes");
        let args = [
            "--minimized".to_string(),
            "joseph://open".to_string(),
            file.display().to_string(),
            missing.display().to_string(),
            text.display().to_string(),
        ];
        assert_eq!(
            parse_launch_args(args),
            vec![LaunchRequest::Focus, LaunchRequest::ImportFile(file)]
        );
    }
}
