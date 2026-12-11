// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine `import` paths and how they map onto a tenant's library versions.
//!
//! A Pine script imports a library as `import publisher/name/version`.
//! Joseph resolves the path in this order:
//!
//! 1. The libraries bundled with the engine (`TradingView/ta/9`,
//!    `TradingView/RelativeValue/3`) resolve inside the engine.
//! 2. A pin in the importing version's `libraries` whose key is the import
//!    path (`{"alice/Utils/3": {"script_id": "utils", "version": 3}}`)
//!    names the tenant script and version.
//! 3. Otherwise the tenant's own Pine library whose script id is the
//!    path's name as a slug ([`tenant_script_id`]: lowercase, `_` and
//!    spaces as `-`) at the path's version. Joseph has no public library
//!    namespace, so the publisher is not checked: `import me/utils/2` and
//!    `import alice/utils/2` both read the tenant's `utils` version 2.
//!
//! Every library resolves within the tenant that owns the importing script;
//! a path never reaches another tenant's scripts.

use joseph_pine::LibraryPath;

/// The publisher of the libraries bundled with the engine.
pub const BUNDLED_PUBLISHER: &str = "TradingView";

/// Returns the library paths `source` imports, in order and without
/// repeats. Lines that are not `import publisher/name/version [as alias]`
/// are ignored, so a malformed import is reported by the compiler instead.
pub fn imports(source: &str) -> Vec<LibraryPath> {
    let mut found: Vec<LibraryPath> = Vec::new();
    for line in source.lines() {
        let Some(rest) = line.strip_prefix("import ") else {
            continue;
        };
        let Some(path) = rest.split_whitespace().next() else {
            continue;
        };
        if let Some(path) = LibraryPath::parse(path)
            && !found.contains(&path)
        {
            found.push(path);
        }
    }
    found
}

/// Returns whether `path` names a library bundled with the engine's
/// publisher, which never resolves to a tenant script.
pub fn is_bundled(path: &LibraryPath) -> bool {
    path.publisher == BUNDLED_PUBLISHER
}

/// Returns the tenant script id a library `path` resolves to without a pin:
/// its name lowercased with `_` and spaces written as `-`; None for the
/// bundled publisher or a name that makes no valid script id.
pub fn tenant_script_id(path: &LibraryPath) -> Option<String> {
    if is_bundled(path) {
        return None;
    }
    let slug: String = path
        .name
        .chars()
        .map(|c| match c {
            '_' | ' ' => '-',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    let mut chars = slug.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && slug.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(slug)
}

/// Tests import parsing and the tenant mapping.
#[cfg(test)]
mod tests {
    use super::*;

    /// Reads import paths in order, once each.
    #[test]
    fn reads_imports() {
        let source = "//@version=6\nindicator(\"x\")\nimport alice/Utils/3 as u\n\
                      import TradingView/ta/9\nimport alice/Utils/3 as v\n  import x\n";
        let paths: Vec<String> = imports(source).iter().map(ToString::to_string).collect();
        assert_eq!(paths, ["alice/Utils/3", "TradingView/ta/9"]);
    }

    /// Maps names to slugs and leaves bundled libraries to the engine.
    #[test]
    fn maps_names_to_script_ids() {
        let path = |text: &str| LibraryPath::parse(text).expect("path");
        assert_eq!(
            tenant_script_id(&path("alice/My_Utils/3")).as_deref(),
            Some("my-utils")
        );
        assert_eq!(
            tenant_script_id(&path("me/utils/1")).as_deref(),
            Some("utils")
        );
        assert_eq!(tenant_script_id(&path("TradingView/ta/9")), None);
        assert_eq!(tenant_script_id(&path("me/9lives/1")), None);
    }
}
