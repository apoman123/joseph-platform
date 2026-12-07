// SPDX-License-Identifier: MIT
//! Workspace files chosen in the native open and save dialogs.
//!
//! The Terminal owns the workspace formats and their migrations
//! (`joseph-terminal/packages/terminal-shell/src/persistence.ts`). The shell
//! only recognizes a file before handing its text to the UI, with the same
//! limits and messages, so a wrong file is refused at the dialog:
//!
//! - export format 0: the V4 starter's single chart, an object without
//!   `schema_version` or `format`;
//! - export format 1: a plain `WorkspaceDocument`, schema v1 (migrated by the
//!   UI) or v2;
//! - export format 2: the `joseph.workspace-export` envelope with the
//!   document and the drawings of its instruments.
//!
//! The Terminal of today imports a layout from a `#ws=` share link;
//! [`share_fragment`] builds that link from any of the three formats, so a
//! file opened in the desktop dialog reaches today's UI without changes to
//! it (drawings in format 2 files need the UI's own import, which receives
//! the full text).

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

/// The `format` marker of workspace export files.
pub const EXPORT_FORMAT: &str = "joseph.workspace-export";

/// The current export format version.
pub const EXPORT_VERSION: u64 = 2;

/// The largest workspace file, in UTF-16 code units as the Terminal counts.
pub const MAX_FILE_UNITS: usize = 2 * 1024 * 1024;

/// The largest workspace document in a share link, in UTF-16 code units.
pub const MAX_SHARE_UNITS: usize = 64 * 1024;

/// The most instruments with drawings in one export file.
pub const MAX_EXPORT_COLLECTIONS: usize = 500;

/// The default file name offered by the save dialog.
pub const DEFAULT_FILE_NAME: &str = "joseph-workspace.json";

/// Why a workspace file was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorkspaceFileError {
    /// Reports a file larger than [`MAX_FILE_UNITS`].
    #[error("The workspace file is larger than 2 MB")]
    TooLarge,
    /// Reports text that is not JSON.
    #[error("The file is not valid JSON")]
    NotJson,
    /// Reports JSON that is not an object.
    #[error("Workspace must be an object")]
    NotObject,
    /// Reports an object with a foreign `format` marker.
    #[error("This is not a Joseph workspace file")]
    Foreign,
    /// Reports an export from a newer Terminal.
    #[error(
        "This file was exported by a newer Joseph version (export format {0}); update the terminal to import it"
    )]
    Newer(u64),
    /// Reports an export or document version this build does not know.
    #[error("Unsupported workspace version")]
    Unsupported,
    /// Reports malformed drawings in an export file.
    #[error("The drawings in the file are malformed")]
    BadDrawings,
    /// Reports drawings on too many instruments.
    #[error("The file has drawings on more than 500 instruments")]
    TooManyCollections,
    /// Reports a layout too large for a share link.
    #[error("The workspace layout is larger than 64 KB")]
    ShareTooLarge,
}

/// The export format a file was written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceFormat {
    /// Format 0: the V4 starter's single chart.
    Starter,
    /// Format 1: a plain document at schema version 1, 2 or 3.
    Document {
        /// Holds the document's `schema_version`.
        schema_version: u64,
    },
    /// Format 2: the export envelope with drawings.
    Export {
        /// Holds the number of instruments with drawings.
        collections: usize,
    },
}

/// A recognized workspace file.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WorkspaceFile {
    /// Holds the format the file was written in.
    pub format: WorkspaceFormat,
    /// Holds the file text, unchanged, for the UI's importer.
    pub text: String,
}

/// Returns `text`'s length in UTF-16 code units, as JavaScript counts it.
fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Recognizes `text` as a workspace file of format 0, 1 or 2.
///
/// # Errors
///
/// Returns the [`WorkspaceFileError`] the Terminal would report.
pub fn classify(text: &str) -> Result<WorkspaceFile, WorkspaceFileError> {
    if utf16_len(text) > MAX_FILE_UNITS {
        return Err(WorkspaceFileError::TooLarge);
    }
    let value: Value = serde_json::from_str(text).map_err(|_| WorkspaceFileError::NotJson)?;
    let object = value.as_object().ok_or(WorkspaceFileError::NotObject)?;
    let format = match object.get("format") {
        None => match object.get("schema_version") {
            None => WorkspaceFormat::Starter,
            Some(version) => match version.as_u64() {
                Some(v @ (1..=3)) => WorkspaceFormat::Document { schema_version: v },
                _ => return Err(WorkspaceFileError::Unsupported),
            },
        },
        Some(marker) if marker.as_str() == Some(EXPORT_FORMAT) => {
            match object.get("schema_version").and_then(Value::as_u64) {
                Some(v) if v > EXPORT_VERSION => return Err(WorkspaceFileError::Newer(v)),
                Some(EXPORT_VERSION) => {}
                _ => return Err(WorkspaceFileError::Unsupported),
            }
            if !object.get("workspace").is_some_and(Value::is_object) {
                return Err(WorkspaceFileError::NotObject);
            }
            let collections = match object.get("drawings") {
                None | Some(Value::Null) => 0,
                Some(Value::Array(items)) => items.len(),
                Some(_) => return Err(WorkspaceFileError::BadDrawings),
            };
            if collections > MAX_EXPORT_COLLECTIONS {
                return Err(WorkspaceFileError::TooManyCollections);
            }
            WorkspaceFormat::Export { collections }
        }
        Some(_) => return Err(WorkspaceFileError::Foreign),
    };
    Ok(WorkspaceFile {
        format,
        text: text.to_string(),
    })
}

/// Returns the `#ws=<token>` fragment that makes today's Terminal import
/// the layout of `file`, as `encodeShareLink` writes it: the document with
/// its panel state emptied, base64url without padding. Drawings in a
/// format 2 file are not part of a share link.
///
/// # Errors
///
/// Returns [`WorkspaceFileError::ShareTooLarge`] when the layout does not
/// fit a share link, or a parse error.
pub fn share_fragment(file: &WorkspaceFile) -> Result<String, WorkspaceFileError> {
    let value: Value = serde_json::from_str(&file.text).map_err(|_| WorkspaceFileError::NotJson)?;
    let mut document = match file.format {
        WorkspaceFormat::Export { .. } => value
            .get("workspace")
            .cloned()
            .ok_or(WorkspaceFileError::NotObject)?,
        WorkspaceFormat::Starter | WorkspaceFormat::Document { .. } => value,
    };
    if let (Some(object), WorkspaceFormat::Document { .. } | WorkspaceFormat::Export { .. }) =
        (document.as_object_mut(), file.format)
    {
        object.insert("panels".into(), Value::Object(serde_json::Map::new()));
    }
    let json = serde_json::to_string(&document).map_err(|_| WorkspaceFileError::NotJson)?;
    if utf16_len(&json) > MAX_SHARE_UNITS {
        return Err(WorkspaceFileError::ShareTooLarge);
    }
    Ok(format!("ws={}", URL_SAFE_NO_PAD.encode(json.as_bytes())))
}

/// Reads and recognizes the workspace file at `path`, reading no more than
/// the size limit allows.
///
/// # Errors
///
/// Returns an [`io::Error`] for read failures; the inner result carries the
/// format verdict.
pub fn read_file(path: &Path) -> io::Result<Result<WorkspaceFile, WorkspaceFileError>> {
    // Four UTF-8 bytes per unit at most, plus one byte to detect overflow.
    let limit = (MAX_FILE_UNITS * 4 + 1) as u64;
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 >= limit {
        return Ok(Err(WorkspaceFileError::TooLarge));
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(Err(WorkspaceFileError::NotJson));
    };
    Ok(classify(text.strip_prefix('\u{feff}').unwrap_or(&text)))
}

/// Writes the workspace `text` to `path` after checking it is a workspace
/// file, through a temporary file and a rename so a failure never leaves a
/// truncated file.
///
/// # Errors
///
/// Returns an [`io::Error`]; an invalid workspace is
/// [`io::ErrorKind::InvalidData`].
pub fn write_file(path: &Path, text: &str) -> io::Result<()> {
    classify(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut tmp_name = name.to_os_string();
    tmp_name.push(".partial");
    let tmp = path.with_file_name(tmp_name);
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Returns a path in `dir` for a download named `name` that does not
/// overwrite an existing file: `name`, then `stem (1).ext`, `stem (2).ext`,
/// ... Path separators in `name` are dropped.
pub fn unique_download_path(dir: &Path, name: &str) -> PathBuf {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "..")
        .unwrap_or(DEFAULT_FILE_NAME);
    let candidate = dir.join(base);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (base, String::new()),
    };
    (1u32..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds a minimal schema v2 document.
    const V2: &str = r#"{"schema_version":2,"workspace_id":"w","layout":"1","charts":[{"chart_id":"c","instrument_id":"binance:spot:BTCUSDT","studies":[]}],"sync":{"crosshair":true},"panels":{"secret":1}}"#;

    /// Checks recognition of all three formats.
    #[test]
    fn recognizes_formats() {
        let starter = classify(r#"{"exchange":"binance","symbol":"btcusdt"}"#).expect("ok");
        assert_eq!(starter.format, WorkspaceFormat::Starter);
        let v1 = classify(r#"{"schema_version":1,"workspace_id":"w"}"#).expect("ok");
        assert_eq!(v1.format, WorkspaceFormat::Document { schema_version: 1 });
        assert_eq!(
            classify(V2).expect("ok").format,
            WorkspaceFormat::Document { schema_version: 2 }
        );
        let v3 = V2.replacen(r#""schema_version":2"#, r#""schema_version":3"#, 1);
        assert_eq!(
            classify(&v3).expect("ok").format,
            WorkspaceFormat::Document { schema_version: 3 }
        );
        assert_eq!(
            classify(r#"{"schema_version":4}"#),
            Err(WorkspaceFileError::Unsupported)
        );
        let export = format!(
            r#"{{"format":"joseph.workspace-export","schema_version":2,"exported_at_ms":1,"workspace":{V2},"drawings":[{{}},{{}}]}}"#
        );
        let file = classify(&export).expect("ok");
        assert_eq!(file.format, WorkspaceFormat::Export { collections: 2 });
        assert_eq!(file.text, export);
    }

    /// Checks the Terminal's refusals.
    #[test]
    fn refuses_what_the_terminal_refuses() {
        assert_eq!(classify("nope"), Err(WorkspaceFileError::NotJson));
        assert_eq!(classify("[]"), Err(WorkspaceFileError::NotObject));
        assert_eq!(
            classify(r#"{"format":"other"}"#),
            Err(WorkspaceFileError::Foreign)
        );
        assert_eq!(
            classify(r#"{"format":"joseph.workspace-export","schema_version":3}"#),
            Err(WorkspaceFileError::Newer(3))
        );
        assert_eq!(
            classify(r#"{"format":"joseph.workspace-export","schema_version":1}"#),
            Err(WorkspaceFileError::Unsupported)
        );
        assert_eq!(
            classify(r#"{"schema_version":7}"#),
            Err(WorkspaceFileError::Unsupported)
        );
        assert_eq!(
            classify(&format!(
                r#"{{"format":"joseph.workspace-export","schema_version":2,"workspace":{V2},"drawings":{{}}}}"#
            )),
            Err(WorkspaceFileError::BadDrawings)
        );
        let big = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_FILE_UNITS));
        assert_eq!(classify(&big), Err(WorkspaceFileError::TooLarge));
    }

    /// Checks that the share fragment matches `encodeShareLink`: panels
    /// emptied, base64url, and the envelope's document for format 2.
    #[test]
    fn share_fragment_empties_panels() {
        let file = classify(V2).expect("ok");
        let fragment = share_fragment(&file).expect("fits");
        let token = fragment.strip_prefix("ws=").expect("prefix");
        let json = URL_SAFE_NO_PAD.decode(token).expect("base64url");
        let value: Value = serde_json::from_slice(&json).expect("json");
        assert_eq!(value["panels"], serde_json::json!({}));
        assert_eq!(value["workspace_id"], "w");
        let export = classify(&format!(
            r#"{{"format":"joseph.workspace-export","schema_version":2,"workspace":{V2}}}"#
        ))
        .expect("ok");
        assert_eq!(share_fragment(&export).expect("fits"), fragment);
    }

    /// Checks atomic writes, refusal of non-workspaces and reading back.
    #[test]
    fn writes_and_reads_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(DEFAULT_FILE_NAME);
        write_file(&path, V2).expect("writes");
        let read = read_file(&path).expect("reads").expect("recognized");
        assert_eq!(read.text, V2);
        let err = write_file(&path, "[]").expect_err("refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).expect("reads"), V2);
        fs::write(&path, format!("\u{feff}{V2}")).expect("writes");
        assert!(read_file(&path).expect("reads").is_ok(), "BOM is ignored");
    }

    /// Checks that downloads never overwrite and never leave the folder.
    #[test]
    fn download_paths_are_unique_and_contained() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = unique_download_path(dir.path(), "joseph-workspace.json");
        assert_eq!(first, dir.path().join("joseph-workspace.json"));
        fs::write(&first, "x").expect("writes");
        assert_eq!(
            unique_download_path(dir.path(), "joseph-workspace.json"),
            dir.path().join("joseph-workspace (1).json")
        );
        assert_eq!(
            unique_download_path(dir.path(), "../../etc/passwd"),
            dir.path().join("passwd")
        );
        assert_eq!(
            unique_download_path(dir.path(), ".."),
            dir.path().join("joseph-workspace (1).json")
        );
    }
}
