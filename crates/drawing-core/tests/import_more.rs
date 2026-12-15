// SPDX-License-Identifier: MIT
//! The import-side accessors the round-trip test does not reach:
//! `statuses`, `original`, `collections` and the `import` refusals, on
//! the generated fixtures (untouched) and on hand-written edge inputs.

use joseph_drawing_core::{Compat, FileFormat, ImportError, import};

/// The fixture instrument.
const INSTRUMENT: &str = "binance:perp:BTCUSDT";

/// The reference fixture.
const REFERENCE: &str = include_str!("fixtures/reference-export.json");

/// The first-party fixture.
const FIRST_PARTY: &str = include_str!("fixtures/first-party-export.json");

/// `statuses` lists every readable object's compatibility, in file order.
#[test]
fn statuses_list_every_object() {
    let file = import::import(REFERENCE, "rust-").expect("the fixture imports");
    let statuses = file.statuses();
    assert_eq!(statuses.len(), 86, "one per reference kind");
    for (instrument, id, _) in &statuses {
        assert_eq!(instrument, INSTRUMENT);
        assert!(id.starts_with("ref-"), "{id}");
    }
    // The statuses agree with the migration table.
    for (_, id, compat) in &statuses {
        let kind = id.strip_prefix("ref-").unwrap();
        let row = joseph_drawing_core::migration::lookup(&format!("reference.{kind}"))
            .unwrap_or_else(|| panic!("no row for {kind}"));
        assert_eq!(*compat, row.compat(), "{kind}");
    }

    let file = import::import(FIRST_PARTY, "rust-").expect("the fixture imports");
    let statuses = file.statuses();
    let status_of = |id: &str| {
        statuses
            .iter()
            .find(|(_, object, _)| object == id)
            .map(|(_, _, compat)| *compat)
            .unwrap_or_else(|| panic!("{id} is not listed"))
    };
    assert_eq!(status_of("fp-trendline"), Compat::Native);
    assert_eq!(status_of("fp-gann-box"), Compat::NoEquivalent);
    assert_eq!(status_of("unknown-tool"), Compat::UnknownTool);
    assert_eq!(status_of("future"), Compat::NewerSchema);
    assert_eq!(status_of("bad-style"), Compat::Invalid);
}

/// `original` is the exact imported text and the pristine file exports
/// byte for byte; `collections` names the fixture instrument.
#[test]
fn original_collections_and_pristine_export() {
    for text in [REFERENCE, FIRST_PARTY] {
        let file = import::import(text, "rust-").expect("the fixture imports");
        assert_eq!(file.original(), text);
        assert!(file.is_pristine());
        assert_eq!(file.export(), text, "pristine exports verbatim");
        let collections = file.collections();
        assert!(!collections.is_empty());
        assert_eq!(collections[0].instrument_id.as_deref(), Some(INSTRUMENT));
        assert!(collections[0].document().is_some());
        assert!(collections[0].kept_reason.is_none());
        assert!(file.document(INSTRUMENT).is_some());
    }
}

/// The format detection: a workspace export of a newer schema reads as
/// `NewerExport`, and the malformed files are refused with their reason.
#[test]
fn import_refusals_and_newer_schema() {
    assert!(matches!(
        import::import("not json", "rust-"),
        Err(ImportError::NotJson)
    ));
    assert!(matches!(
        import::import("[1, 2]", "rust-"),
        Err(ImportError::NotAnObject)
    ));
    assert!(matches!(
        import::import(r#"{"format": "someone.else"}"#, "rust-"),
        Err(ImportError::ForeignFormat)
    ));
    assert!(matches!(
        import::import(
            r#"{"format": "joseph.workspace-export", "schema_version": 0}"#,
            "rust-"
        ),
        Err(ImportError::UnsupportedVersion)
    ));
    let newer = import::import(
        r#"{"format": "joseph.workspace-export", "schema_version": 99}"#,
        "rust-",
    )
    .expect("a newer schema reads");
    assert_eq!(
        newer.format(),
        FileFormat::NewerExport { schema_version: 99 }
    );
    assert!(newer.collections().is_empty());
    assert!(newer.statuses().is_empty());
    assert!(newer.is_pristine());
}
