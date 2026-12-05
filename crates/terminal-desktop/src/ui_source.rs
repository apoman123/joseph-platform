// SPDX-License-Identifier: AGPL-3.0-only
//! Where the desktop window loads the Terminal UI from.
//!
//! The shell does not link the UI. It loads either a URL (the Next.js
//! Terminal of today, from `pnpm dev` or a deployment) or a folder of
//! static assets (a built Terminal, such as the Rust/WebAssembly
//! `terminal-app` once it ships), served to the window through the
//! `joseph-ui://` protocol by [`resolve_asset`]. The environment variables
//! [`URL_ENV`] and [`DIR_ENV`] override the saved setting for development
//! and packaging.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// The environment variable that points the window at a UI URL.
pub const URL_ENV: &str = "JOSEPH_TERMINAL_URL";

/// The environment variable that points the window at a UI asset folder.
pub const DIR_ENV: &str = "JOSEPH_TERMINAL_DIR";

/// The custom protocol that serves an asset folder.
pub const ASSET_SCHEME: &str = "joseph-ui";

/// The Next.js development server the shell loads when nothing is set.
pub const DEFAULT_URL: &str = "http://localhost:3000/";

/// The UI the window loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum UiSource {
    /// Loads an `http`/`https` URL.
    Url(String),
    /// Serves a folder of built assets through [`ASSET_SCHEME`].
    AssetDir(PathBuf),
}

impl Default for UiSource {
    /// Returns [`DEFAULT_URL`].
    fn default() -> UiSource {
        UiSource::Url(DEFAULT_URL.to_string())
    }
}

/// Why a UI source is not usable.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum UiSourceError {
    /// Reports a URL that does not parse or is not `http`/`https`.
    #[error("the Terminal URL `{0}` is not an http(s) URL")]
    BadUrl(String),
    /// Reports an asset folder that is not an absolute path to a folder
    /// with an `index.html`.
    #[error("the Terminal folder `{0}` is not an absolute folder with an index.html")]
    BadDir(PathBuf),
}

impl UiSource {
    /// Returns the source from [`URL_ENV`] or [`DIR_ENV`] in `env` (looked
    /// up by the closure), else `saved`.
    pub fn from_env_or(env: impl Fn(&str) -> Option<String>, saved: &UiSource) -> UiSource {
        if let Some(url) = env(URL_ENV).filter(|v| !v.is_empty()) {
            return UiSource::Url(url);
        }
        if let Some(dir) = env(DIR_ENV).filter(|v| !v.is_empty()) {
            return UiSource::AssetDir(PathBuf::from(dir));
        }
        saved.clone()
    }

    /// Checks `self` and returns the URL the window opens.
    ///
    /// # Errors
    ///
    /// Returns a [`UiSourceError`] for an unusable URL or folder.
    pub fn start_url(&self) -> Result<Url, UiSourceError> {
        match self {
            UiSource::Url(text) => {
                let url = Url::parse(text).map_err(|_| UiSourceError::BadUrl(text.clone()))?;
                if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() {
                    Ok(url)
                } else {
                    Err(UiSourceError::BadUrl(text.clone()))
                }
            }
            UiSource::AssetDir(dir) => {
                if dir.is_absolute() && dir.join("index.html").is_file() {
                    Url::parse(&format!("{ASSET_SCHEME}://localhost/"))
                        .map_err(|_| UiSourceError::BadDir(dir.clone()))
                } else {
                    Err(UiSourceError::BadDir(dir.clone()))
                }
            }
        }
    }

    /// Returns the origin pattern allowed to call the shell's commands:
    /// the UI URL's origin with any path, or the asset protocol.
    ///
    /// # Errors
    ///
    /// Returns a [`UiSourceError`] for an unusable source.
    pub fn ipc_origin_pattern(&self) -> Result<String, UiSourceError> {
        match self {
            UiSource::Url(_) => {
                let url = self.start_url()?;
                Ok(format!("{}/*", url.origin().ascii_serialization()))
            }
            UiSource::AssetDir(_) => {
                self.start_url()?;
                Ok(format!("{ASSET_SCHEME}://*"))
            }
        }
    }
}

/// Returns whether `url` has the scheme, host and port of `start`, the
/// window's own site. `Url::origin` cannot be used: custom schemes such as
/// [`ASSET_SCHEME`] have opaque origins that never compare equal.
pub fn same_site(url: &Url, start: &Url) -> bool {
    url.scheme() == start.scheme()
        && url.host_str() == start.host_str()
        && url.port_or_known_default() == start.port_or_known_default()
}

/// Returns the MIME type for `path`'s extension.
pub fn mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Decodes `%XX` escapes in `path`; returns `None` for malformed escapes
/// or bytes that are not UTF-8.
fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = path.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Returns the file under `root` that serves the request path `path` (the
/// URL path, query excluded) and its MIME type, or `None` when the request
/// would leave `root` or nothing serves it. `/` and extensionless paths
/// with no file fall back to `index.html`, as a single-page app expects.
pub fn resolve_asset(root: &Path, path: &str) -> Option<(PathBuf, &'static str)> {
    let decoded = percent_decode(path)?;
    if decoded.contains('\\') || decoded.contains('\0') {
        return None;
    }
    let relative = Path::new(decoded.trim_start_matches('/'));
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let mut candidate = root.join(relative);
    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }
    if !candidate.is_file() {
        if relative.extension().is_some() {
            return None;
        }
        candidate = root.join("index.html");
    }
    // Symbolic links must not lead out of the folder.
    let real = candidate.canonicalize().ok()?;
    if !real.starts_with(&root) {
        return None;
    }
    let mime = mime_type(&real);
    Some((real, mime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Checks the environment overrides and the default.
    #[test]
    fn environment_overrides_the_saved_source() {
        let saved = UiSource::default();
        let none = |_: &str| None;
        assert_eq!(UiSource::from_env_or(none, &saved), saved);
        let url = |k: &str| (k == URL_ENV).then(|| "https://t.example/app".to_string());
        assert_eq!(
            UiSource::from_env_or(url, &saved),
            UiSource::Url("https://t.example/app".into())
        );
        let dir = |k: &str| (k == DIR_ENV).then(|| "/opt/joseph/ui".to_string());
        assert_eq!(
            UiSource::from_env_or(dir, &saved),
            UiSource::AssetDir("/opt/joseph/ui".into())
        );
    }

    /// Checks URL validation and the IPC origin pattern.
    #[test]
    fn urls_must_be_http() {
        let source = UiSource::Url("https://t.example:8443/terminal".into());
        assert_eq!(
            source.ipc_origin_pattern().expect("valid"),
            "https://t.example:8443/*"
        );
        for bad in ["file:///etc", "javascript:alert(1)", "nope"] {
            assert!(UiSource::Url(bad.into()).start_url().is_err(), "{bad}");
        }
        assert!(UiSource::AssetDir("relative".into()).start_url().is_err());
    }

    /// Checks that the asset protocol counts as one site and other sites
    /// do not.
    #[test]
    fn same_site_handles_custom_schemes() {
        let parse = |s: &str| Url::parse(s).expect("valid URL");
        let asset = parse("joseph-ui://localhost/");
        assert!(same_site(
            &parse("joseph-ui://localhost/charts?x=1"),
            &asset
        ));
        assert!(!same_site(&parse("https://localhost/"), &asset));
        let web = parse("http://localhost:3000/");
        assert!(same_site(&parse("http://localhost:3000/a#ws=x"), &web));
        assert!(!same_site(&parse("http://localhost:3001/"), &web));
        assert!(!same_site(&parse("https://evil.example/"), &web));
    }

    /// Checks asset resolution, SPA fallback and traversal refusal.
    #[test]
    fn assets_stay_inside_the_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        fs::write(root.join("index.html"), "<html>").expect("writes");
        fs::create_dir(root.join("pkg")).expect("mkdir");
        fs::write(root.join("pkg/app.wasm"), b"\0asm").expect("writes");
        let source = UiSource::AssetDir(root.to_path_buf());
        assert_eq!(
            source.start_url().expect("valid").as_str(),
            "joseph-ui://localhost/"
        );
        let (path, mime) = resolve_asset(root, "/pkg/app.wasm").expect("found");
        assert!(path.ends_with("pkg/app.wasm"));
        assert_eq!(mime, "application/wasm");
        let (index, mime) = resolve_asset(root, "/").expect("index");
        assert!(index.ends_with("index.html"));
        assert_eq!(mime, "text/html; charset=utf-8");
        assert!(resolve_asset(root, "/charts/btc").is_some(), "SPA fallback");
        assert!(resolve_asset(root, "/missing.js").is_none());
        for bad in ["/../secret", "/pkg/%2e%2e/%2e%2e/x", "/a\\..\\b", "/%zz"] {
            assert!(resolve_asset(root, bad).is_none(), "{bad}");
        }
    }

    /// Checks that a symbolic link out of the folder is not served.
    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape() {
        let outside = tempfile::tempdir().expect("temp dir");
        fs::write(outside.path().join("secret.txt"), "s").expect("writes");
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("index.html"), "<html>").expect("writes");
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("leak.txt"),
        )
        .expect("symlink");
        assert!(resolve_asset(dir.path(), "/leak.txt").is_none());
    }
}
