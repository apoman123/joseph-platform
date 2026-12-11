// SPDX-License-Identifier: MIT
//! Lossless import and export of saved Terminal workspaces and drawings.
//!
//! [`import`] reads every format the Terminal's `parseWorkspaceFile` and
//! drawing repository accept, plus newer versions it refuses:
//!
//! | Input | [`FileFormat`] | Drawings |
//! |---|---|---|
//! | V4 starter object (no `schema_version`) | `Starter` | none |
//! | `WorkspaceDocument` schema v1 or v2 (export format 1) | `Workspace` | none |
//! | `WorkspaceExport` (`format: joseph.workspace-export`, version 2) | `Export` | per instrument |
//! | `WorkspaceExport` of a newer version | `NewerExport` | kept, not read |
//! | `DrawingCollection` (`joseph.drawings.v1.*` storage) | `Collection` | one instrument |
//!
//! The workspace layout itself (charts, studies, panels) is not this
//! crate's: its bytes are kept and written back untouched, whatever its
//! schema version; the Terminal's `migrateWorkspaceV1` stays the authority
//! for it. Drawings are read per [`crate::migration`] into
//! [`Document`]s.
//!
//! # Copy-on-write and idempotency
//!
//! The imported text is kept as the backup ([`ImportedFile::original`]).
//! [`ImportedFile::export`] returns it byte for byte while every document is
//! pristine (no object changed, added, removed or reordered). Otherwise only
//! the changed collections are rebuilt: their other fields, every unchanged
//! drawing and every opaque payload keep their exact bytes, and only the
//! changed drawings' changed fields are rewritten (see
//! [`crate::drawing`]). Re-importing an export yields equal documents, and
//! exporting those again yields the same bytes.
//!
//! Unlike the Terminal's importer nothing is dropped: entries it would
//! drop (malformed drawings, collections of invalid or repeated
//! instruments, entries beyond the contract's counts) are kept verbatim and
//! reported.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::value::RawValue;
use thiserror::Error;

use crate::document::{Document, read_items};
use crate::drawing::{Compat, Object};
use crate::json::{RawObject, is_object, join_array, raw_array};

/// The `format` marker of workspace export files.
pub const WORKSPACE_EXPORT_FORMAT: &str = "joseph.workspace-export";

/// The export file version this crate reads and writes.
pub const WORKSPACE_EXPORT_VERSION: i64 = 2;

/// The kind of file imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFormat {
    /// The V4 starter's single-chart object (export format 0).
    Starter,
    /// A plain workspace document (export format 1) of this schema version.
    Workspace {
        /// Its `schema_version` (1 to 3 today; newer ones are kept as is).
        schema_version: i64,
    },
    /// A workspace export with drawings (format 2).
    Export,
    /// A workspace export of a newer format version, kept byte for byte.
    NewerExport {
        /// Its `schema_version`.
        schema_version: i64,
    },
    /// A stored drawing collection of one instrument.
    Collection,
}

/// Why a file cannot be imported at all.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ImportError {
    /// The text is not JSON.
    #[error("the file is not valid JSON")]
    NotJson,
    /// The JSON is not an object.
    #[error("a workspace must be an object")]
    NotAnObject,
    /// The `format` marker is not the workspace export's.
    #[error("this is not a Joseph workspace file")]
    ForeignFormat,
    /// An export file without a usable version.
    #[error("unsupported workspace export version")]
    UnsupportedVersion,
    /// The export's `drawings` is not an array.
    #[error("the drawings in the file are malformed")]
    MalformedDrawings,
}

/// The drawings of one instrument in an imported file.
#[derive(Clone, Debug)]
pub struct ImportedCollection {
    /// The instrument id, when the entry names a valid one.
    pub instrument_id: Option<String>,
    /// The entry's exact bytes.
    raw: Box<RawValue>,
    /// The entry's fields, when it is an object.
    entry: Option<RawObject>,
    /// The drawings, when the entry could be read.
    document: Option<Document>,
    /// Why the entry was kept unread, when it was.
    pub kept_reason: Option<String>,
}

impl ImportedCollection {
    /// Returns the drawings, when the entry could be read.
    pub fn document(&self) -> Option<&Document> {
        self.document.as_ref()
    }

    /// Returns the drawings for editing, when the entry could be read.
    pub fn document_mut(&mut self) -> Option<&mut Document> {
        self.document.as_mut()
    }

    /// Returns the entry as written back: its bytes while pristine, else
    /// its fields with the drawing lists rebuilt.
    fn to_raw(&self, format: FileFormat) -> Box<RawValue> {
        let (Some(document), Some(entry)) = (&self.document, &self.entry) else {
            return self.raw.clone();
        };
        if document.is_pristine() {
            return self.raw.clone();
        }
        let mut entry = entry.clone();
        if format == FileFormat::Collection {
            let items: Vec<_> = document.objects().iter().map(Object::to_raw).collect();
            entry.set_raw("drawings", join_array(items.iter().map(|i| i.get())));
            return entry.to_raw();
        }
        let (drawings, opaque) = document.export_lists();
        entry.set_raw("drawings", join_array(drawings.iter().map(|i| i.get())));
        if !opaque.is_empty() || entry.contains("opaque") {
            entry.set_raw("opaque", join_array(opaque.iter().map(|i| i.get())));
        }
        entry.to_raw()
    }
}

/// Counts of what an import found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Objects by compatibility status id (see [`Compat::id`]).
    pub by_status: BTreeMap<&'static str, usize>,
    /// Drawings read from an older schema (0 or 1) and upgraded in memory.
    pub upgraded: usize,
    /// Collection entries kept unread (invalid or repeated instrument).
    pub kept_collections: usize,
    /// The workspace document's `schema_version`, when the file has one.
    pub workspace_schema_version: Option<i64>,
}

/// An imported file: the original text, its format and its drawings.
#[derive(Clone, Debug)]
pub struct ImportedFile {
    /// The exact imported text (the copy-on-write backup).
    original: String,
    /// The format.
    format: FileFormat,
    /// The top-level fields.
    top: RawObject,
    /// The drawing collections, in file order.
    collections: Vec<ImportedCollection>,
}

/// Returns whether `id` has the shape of a canonical instrument id,
/// `{venue}:{market_type}:{venue_market_id}`.
fn is_instrument_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split(':').collect();
    parts.len() == 3
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && !parts[0].is_empty()
        && parts[1].bytes().all(|b| b.is_ascii_lowercase())
        && !parts[1].is_empty()
        && (1..=64).contains(&parts[2].len())
        && parts[2]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
}

/// Imports a saved workspace file, workspace document or drawing
/// collection `text` (see the module docs for the formats). New drawings
/// later created in its documents get ids starting with `id_prefix`.
pub fn import(text: &str, id_prefix: &str) -> Result<ImportedFile, ImportError> {
    let value: Box<RawValue> = serde_json::from_str(text).map_err(|_| ImportError::NotJson)?;
    if !is_object(&value) {
        return Err(ImportError::NotAnObject);
    }
    let top = RawObject::parse(text).map_err(|_| ImportError::NotAnObject)?;
    let version = top.read::<i64>("schema_version").ok().flatten();
    let mut file = ImportedFile {
        original: text.to_owned(),
        format: FileFormat::Starter,
        top,
        collections: Vec::new(),
    };
    if file.top.contains("format") {
        if file.top.read::<String>("format").ok().flatten().as_deref()
            != Some(WORKSPACE_EXPORT_FORMAT)
        {
            return Err(ImportError::ForeignFormat);
        }
        match version {
            Some(v) if v > WORKSPACE_EXPORT_VERSION => {
                file.format = FileFormat::NewerExport { schema_version: v };
                return Ok(file);
            }
            Some(WORKSPACE_EXPORT_VERSION) => file.format = FileFormat::Export,
            _ => return Err(ImportError::UnsupportedVersion),
        }
        let entries = match file.top.get("drawings") {
            None => Vec::new(),
            Some(list) => raw_array(list.get()).map_err(|_| ImportError::MalformedDrawings)?,
        };
        let mut seen = BTreeSet::new();
        file.collections = entries
            .into_iter()
            .map(|raw| read_export_entry(raw, &mut seen, id_prefix))
            .collect();
        return Ok(file);
    }
    let is_collection = file.top.contains("instrument_id")
        && file.top.contains("drawings")
        && !file.top.contains("charts");
    if is_collection {
        file.format = FileFormat::Collection;
        let raw = value;
        let collection = match Document::from_collection_json(text, id_prefix) {
            Ok(document) => ImportedCollection {
                instrument_id: Some(document.instrument_id().to_owned()),
                raw,
                entry: Some(file.top.clone()),
                document: Some(document),
                kept_reason: None,
            },
            Err(error) => ImportedCollection {
                instrument_id: None,
                raw,
                entry: None,
                document: None,
                kept_reason: Some(error.to_string()),
            },
        };
        file.collections.push(collection);
        return Ok(file);
    }
    file.format = match version {
        None => FileFormat::Starter,
        Some(schema_version) => FileFormat::Workspace { schema_version },
    };
    Ok(file)
}

/// Reads one collection entry of an export's `drawings` list; `seen` holds
/// the instruments already read (a repeated one is kept unread).
fn read_export_entry(
    raw: Box<RawValue>,
    seen: &mut BTreeSet<String>,
    id_prefix: &str,
) -> ImportedCollection {
    let kept = |raw, entry, instrument_id, reason: &str| ImportedCollection {
        instrument_id,
        raw,
        entry,
        document: None,
        kept_reason: Some(reason.to_owned()),
    };
    let Some(entry) = is_object(&raw)
        .then(|| RawObject::parse(raw.get()).ok())
        .flatten()
    else {
        return kept(raw, None, None, "not an object");
    };
    let Some(instrument) = entry
        .read::<String>("instrument_id")
        .ok()
        .flatten()
        .filter(|id| is_instrument_id(id))
    else {
        return kept(raw, Some(entry), None, "invalid instrument id");
    };
    if !seen.insert(instrument.clone()) {
        return kept(raw, Some(entry), Some(instrument), "repeated instrument");
    }
    let list = |key| {
        entry
            .get(key)
            .and_then(|items| raw_array(items.get()).ok())
            .unwrap_or_default()
    };
    let (drawings, opaque) = (list("drawings"), list("opaque"));
    let mut objects = read_items(&drawings, &instrument, false, 0);
    objects.extend(read_items(&opaque, &instrument, true, drawings.len()));
    ImportedCollection {
        instrument_id: Some(instrument.clone()),
        raw,
        entry: Some(entry),
        document: Some(Document::from_objects(&instrument, id_prefix, objects)),
        kept_reason: None,
    }
}

impl ImportedFile {
    /// Returns the exact imported text.
    pub fn original(&self) -> &str {
        &self.original
    }

    /// Returns the file format.
    pub fn format(&self) -> FileFormat {
        self.format
    }

    /// Returns the workspace document's exact bytes, when the file has one
    /// (the whole file for formats 0 and 1).
    pub fn workspace_json(&self) -> Option<&str> {
        match self.format {
            FileFormat::Starter | FileFormat::Workspace { .. } => Some(&self.original),
            FileFormat::Export | FileFormat::NewerExport { .. } => {
                self.top.get("workspace").map(RawValue::get)
            }
            FileFormat::Collection => None,
        }
    }

    /// Returns the drawing collections in file order.
    pub fn collections(&self) -> &[ImportedCollection] {
        &self.collections
    }

    /// Returns the readable drawings of `instrument_id` for editing.
    pub fn document_mut(&mut self, instrument_id: &str) -> Option<&mut Document> {
        self.collections
            .iter_mut()
            .find(|c| c.instrument_id.as_deref() == Some(instrument_id) && c.document.is_some())
            .and_then(ImportedCollection::document_mut)
    }

    /// Returns the readable drawings of `instrument_id`.
    pub fn document(&self, instrument_id: &str) -> Option<&Document> {
        self.collections
            .iter()
            .find(|c| c.instrument_id.as_deref() == Some(instrument_id) && c.document.is_some())
            .and_then(ImportedCollection::document)
    }

    /// Returns whether nothing changed since the import.
    pub fn is_pristine(&self) -> bool {
        self.collections
            .iter()
            .all(|c| c.document.as_ref().is_none_or(Document::is_pristine))
    }

    /// Returns what the import found.
    pub fn report(&self) -> ImportReport {
        let mut report = ImportReport {
            workspace_schema_version: match self.format {
                FileFormat::Workspace { schema_version } => Some(schema_version),
                FileFormat::Export | FileFormat::NewerExport { .. } => self
                    .top
                    .get("workspace")
                    .and_then(|w| RawObject::parse(w.get()).ok())
                    .and_then(|w| w.read::<i64>("schema_version").ok().flatten()),
                _ => None,
            },
            ..ImportReport::default()
        };
        for collection in &self.collections {
            let Some(document) = &collection.document else {
                report.kept_collections += 1;
                continue;
            };
            for object in document.objects() {
                *report.by_status.entry(object.compat().id()).or_default() += 1;
                if object.as_drawing().is_some_and(|d| d.was_upgraded()) {
                    report.upgraded += 1;
                }
            }
        }
        report
    }

    /// Returns the file to save: the original text while pristine, else
    /// the original fields with the changed collections rebuilt.
    pub fn export(&self) -> String {
        if self.is_pristine() {
            return self.original.clone();
        }
        match self.format {
            FileFormat::Collection => match self.collections.first() {
                Some(collection) => collection.to_raw(self.format).get().to_owned(),
                None => self.original.clone(),
            },
            FileFormat::Export => {
                let mut top = self.top.clone();
                let entries: Vec<_> = self
                    .collections
                    .iter()
                    .map(|c| c.to_raw(self.format))
                    .collect();
                top.set_raw("drawings", join_array(entries.iter().map(|e| e.get())));
                top.to_json()
            }
            _ => self.original.clone(),
        }
    }

    /// Returns every object's compatibility status by id, for the object
    /// tree: `(instrument, object id, status)` in file order.
    pub fn statuses(&self) -> Vec<(String, String, Compat)> {
        self.collections
            .iter()
            .filter_map(|c| Some((c.instrument_id.clone()?, c.document.as_ref()?)))
            .flat_map(|(instrument, document)| {
                document
                    .objects()
                    .iter()
                    .map(move |o| (instrument.clone(), o.id().0.clone(), o.compat()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Instrument ids follow the contract's shape.
    #[test]
    fn instrument_ids() {
        assert!(is_instrument_id("binance:perp:BTCUSDT"));
        assert!(is_instrument_id("tpex:etf:00679B"));
        assert!(!is_instrument_id("BTCUSDT"));
        assert!(!is_instrument_id("binance:perp:"));
        assert!(!is_instrument_id("binance:perp:BTC USDT"));
    }

    /// Plain workspaces and newer exports come back byte for byte.
    #[test]
    fn workspaces_and_newer_exports_are_kept() {
        let v1 = r#"{ "schema_version": 1, "workspace_id": "w", "charts": [] }"#;
        let file = import(v1, "d-").unwrap();
        assert_eq!(file.format(), FileFormat::Workspace { schema_version: 1 });
        assert_eq!(file.export(), v1);
        assert_eq!(file.report().workspace_schema_version, Some(1));
        let starter = r#"{"exchange":"mock","symbol":"ethusd"}"#;
        assert_eq!(import(starter, "d-").unwrap().format(), FileFormat::Starter);
        let newer = r#"{"format":"joseph.workspace-export","schema_version":3,"drawings":"?"}"#;
        let file = import(newer, "d-").unwrap();
        assert_eq!(file.format(), FileFormat::NewerExport { schema_version: 3 });
        assert_eq!(file.export(), newer);
        assert_eq!(import("[]", "d-").unwrap_err(), ImportError::NotAnObject);
        assert_eq!(import("{", "d-").unwrap_err(), ImportError::NotJson);
        let foreign = r#"{"format":"other","schema_version":2}"#;
        assert_eq!(
            import(foreign, "d-").unwrap_err(),
            ImportError::ForeignFormat
        );
        let old = r#"{"format":"joseph.workspace-export","schema_version":1}"#;
        assert_eq!(
            import(old, "d-").unwrap_err(),
            ImportError::UnsupportedVersion
        );
    }

    /// Unreadable collection entries are kept verbatim through an edit.
    #[test]
    fn keeps_unreadable_collections() {
        let text = r#"{"format":"joseph.workspace-export","schema_version":2,"exported_at_ms":1,"workspace":{},"drawings":[
            {"instrument_id":"mock:perp:BTCUSD","drawings":[]},
            {"instrument_id":"mock:perp:BTCUSD","drawings":[{"x":1}]},
            {"instrument_id":"not an id"},
            7]}"#;
        let mut file = import(text, "d-").unwrap();
        assert_eq!(file.report().kept_collections, 3);
        assert_eq!(file.export(), text);
        let document = file.document_mut("mock:perp:BTCUSD").unwrap();
        document
            .execute(
                crate::document::Command::Create {
                    tool: crate::tool::Tool::HorizontalLine,
                    anchors: vec![crate::anchor::Anchor::new(5, rust_decimal::Decimal::ONE)],
                    style: None,
                    settings: None,
                    text: None,
                },
                9,
                None,
            )
            .unwrap();
        let exported = file.export();
        assert!(exported.contains(r#"{"instrument_id":"mock:perp:BTCUSD","drawings":[{"x":1}]}"#));
        assert!(exported.contains(r#"{"instrument_id":"not an id"},"#));
        assert!(exported.ends_with(",7]}"));
        let again = import(&exported, "d-").unwrap();
        assert_eq!(
            again.document("mock:perp:BTCUSD"),
            file.document("mock:perp:BTCUSD")
        );
        assert_eq!(again.export(), exported);
    }
}
