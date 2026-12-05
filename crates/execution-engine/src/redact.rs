// SPDX-License-Identifier: AGPL-3.0-only
//! Secret redaction for log lines (port of `platform/logging.py`).
//!
//! The vault registers every plaintext credential value it seals or opens,
//! and configuration registers secret settings; [`redact`] replaces each
//! registered value with `[REDACTED]` and also masks `Bearer <token>` and
//! `secret=...`-style pairs, like Python's `SecretRegistry.scrub`. The
//! service logs through [`log`], which always redacts.

use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock, PoisonError};

/// Shortest value worth registering (Python's threshold).
const MIN_SECRET_LEN: usize = 6;

/// Replacement text of a redacted value.
pub const REDACTED: &str = "[REDACTED]";

/// Key words whose `key=value` / `key: value` values are masked.
const SECRET_KEYS: &[&str] = &[
    "api_secret",
    "api-secret",
    "apisecret",
    "api_key",
    "api-key",
    "apikey",
    "secret",
    "password",
    "passphrase",
    "private_key",
    "private-key",
    "privatekey",
    "token",
    "signature",
];

/// Returns the process-wide registry of secret values.
fn registry() -> &'static Mutex<BTreeSet<String>> {
    static SECRETS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    SECRETS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Registers `value` so later log lines never show it.
pub fn register(value: &str) {
    if value.chars().count() >= MIN_SECRET_LEN {
        registry()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(value.to_owned());
    }
}

/// Checks whether `c` may appear in a bearer token.
fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._~+/=-".contains(c)
}

/// Masks `Bearer <token>` (case-insensitive) in `text`.
fn mask_bearer(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(found) = lower[index..].find("bearer") {
        let start = index + found;
        let after = start + "bearer".len();
        let spaces = text[after..]
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        let token = text[after + spaces..]
            .chars()
            .take_while(|c| is_token_char(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if spaces > 0 && token > 0 {
            out.push_str(&text[index..after + spaces]);
            out.push_str(REDACTED);
            index = after + spaces + token;
        } else {
            out.push_str(&text[index..after]);
            index = after;
        }
    }
    out.push_str(&text[index..]);
    out
}

/// Masks the values of secret-named `key=value` pairs in `text`.
fn mask_pairs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    'scan: while index < text.len() {
        for key in SECRET_KEYS {
            if !lower[index..].starts_with(key) {
                continue;
            }
            let mut cursor = index + key.len();
            let rest = &text[cursor..];
            let mut chars = rest.char_indices().peekable();
            // Optional closing quote of the key, spaces, separator, spaces,
            // optional opening quote.
            let mut offset = 0;
            if let Some((_, q)) = chars.peek().copied()
                && (q == '"' || q == '\'')
            {
                chars.next();
                offset += 1;
            }
            while let Some((_, c)) = chars.peek().copied() {
                if c.is_whitespace() {
                    chars.next();
                    offset += c.len_utf8();
                } else {
                    break;
                }
            }
            match chars.peek().copied() {
                Some((_, ':' | '=')) => {
                    chars.next();
                    offset += 1;
                }
                _ => continue,
            }
            while let Some((_, c)) = chars.peek().copied() {
                if c.is_whitespace() {
                    chars.next();
                    offset += c.len_utf8();
                } else {
                    break;
                }
            }
            if let Some((_, q)) = chars.peek().copied()
                && (q == '"' || q == '\'')
            {
                offset += 1;
            }
            cursor += offset;
            let value = text[cursor..]
                .chars()
                .take_while(|c| !c.is_whitespace() && !",\"'}".contains(*c))
                .map(char::len_utf8)
                .sum::<usize>();
            if value == 0 {
                continue;
            }
            out.push_str(&text[index..cursor]);
            out.push_str(REDACTED);
            index = cursor + value;
            continue 'scan;
        }
        let Some(c) = text[index..].chars().next() else {
            break;
        };
        out.push(c);
        index += c.len_utf8();
    }
    out
}

/// Returns `text` with every registered secret (longest first), bearer
/// token and secret-named pair value replaced by `[REDACTED]`.
pub fn redact(text: &str) -> String {
    let mut out = text.to_owned();
    {
        let secrets = registry().lock().unwrap_or_else(PoisonError::into_inner);
        let mut ordered: Vec<&String> = secrets.iter().collect();
        ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for secret in ordered {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), REDACTED);
            }
        }
    }
    mask_pairs(&mask_bearer(&out))
}

/// Writes the redacted `message` with `level` to standard error.
pub fn log(level: &str, message: &str) {
    eprintln!("{level} joseph_execution_engine: {}", redact(message));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that registered values are removed and short ones ignored.
    #[test]
    fn registered_secrets_are_redacted() {
        register("sk-live-0123456789");
        register("abc");
        let line = redact("value sk-live-0123456789 abc");
        assert_eq!(line, "value [REDACTED] abc");
    }

    /// Checks the bearer and key/value patterns of the Python scrubber.
    #[test]
    fn patterns_are_masked() {
        assert_eq!(
            redact("Authorization: Bearer abc.def-123 ok"),
            "Authorization: Bearer [REDACTED] ok"
        );
        assert_eq!(
            redact(r#"{"api_secret": "xyz", "label": "a"}"#),
            r#"{"api_secret": "[REDACTED]", "label": "a"}"#
        );
        assert_eq!(
            redact("password=hunter2, user=bob"),
            "password=[REDACTED], user=bob"
        );
        assert_eq!(redact("no secrets here"), "no secrets here");
    }
}
