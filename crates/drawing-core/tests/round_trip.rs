// SPDX-License-Identifier: MIT
//! Round-trips the generated Terminal fixtures through import and export.
//!
//! `tests/fixtures/reference-export.json` holds one drawing per
//! `reference.*` kind, placed by the `lightweight-charts-drawing` package and
//! serialized as the Terminal's bridge does; `first-party-export.json` holds
//! one drawing per first-party tool in a schema-v1 workspace plus a legacy
//! schema-0 drawing, an unknown tool, a newer schema and malformed data.
//! Both are written by `tools/drawing_reference_kinds.mjs`.

use joseph_drawing_core::geometry::{self, Context};
use joseph_drawing_core::migration::{self, Mapping};
use joseph_drawing_core::{
    Anchor, Command, Compat, Document, FileFormat, ImportedFile, Object, ObjectId, PriceAxis,
    PriceScaleMode, TimeAxis, Tool, Viewport, import,
};
use rust_decimal::Decimal;

/// The fixture instrument.
const INSTRUMENT: &str = "binance:perp:BTCUSDT";

/// The reference fixture.
const REFERENCE: &str = include_str!("fixtures/reference-export.json");

/// The first-party fixture.
const FIRST_PARTY: &str = include_str!("fixtures/first-party-export.json");

/// Imports `text`, which must succeed.
fn load(text: &str) -> ImportedFile {
    import::import(text, "rust-").expect("the fixture imports")
}

/// Returns the fixture document.
fn document(file: &ImportedFile) -> &Document {
    file.document(INSTRUMENT).expect("the fixture instrument")
}

/// Returns the fixture chart's viewport: a bar a minute every 10 px from
/// the first fixture bar, prices 100 to 200 over 500 px.
fn viewport() -> Viewport {
    let time = TimeAxis::linear(1_795_000_020_000, 60_000, 0.0, 10.0).unwrap();
    let price = PriceAxis::new(100.0, 200.0, 500.0, PriceScaleMode::Linear).unwrap();
    Viewport::new(time, price, 1000.0).unwrap()
}

/// Every reference kind lands on its table status, and the untouched file
/// exports byte for byte.
#[test]
fn reference_kinds_import_with_their_status() {
    let file = load(REFERENCE);
    assert_eq!(file.format(), FileFormat::Export);
    let objects = document(&file).objects();
    assert_eq!(objects.len(), 86);
    for object in objects {
        let kind = object.id().as_str().strip_prefix("ref-").unwrap();
        let row = migration::lookup(&format!("reference.{kind}")).unwrap();
        assert_eq!(object.compat(), row.compat(), "{kind}");
        if let (Object::Drawing(d), Mapping::Tool { tool, .. }) = (object, row.mapping) {
            assert_eq!(d.tool, tool);
            assert_eq!(d.stored_tool_id(), format!("reference.{kind}"));
        }
    }
    assert_eq!(file.export(), REFERENCE);
}

/// Every editable fixture drawing draws, has handles and is hit at its
/// first handle on the fixture chart.
#[test]
fn imported_drawings_draw_and_hit() {
    let view = viewport();
    for text in [REFERENCE, FIRST_PARTY] {
        let file = load(text);
        for object in document(&file).objects() {
            let Object::Drawing(d) = object else { continue };
            let ctx = Context::default();
            let geo = geometry::geometry(d, &view, &ctx).unwrap_or_else(|| panic!("{}", d.id));
            assert!(!geo.primitives.is_empty(), "{}", d.id);
            let handles = geometry::handles(d, &view, &ctx);
            let first = handles
                .first()
                .unwrap_or_else(|| panic!("{} has no handles", d.id));
            let hit = geometry::hit_test(d, &view, &ctx, first.at, Default::default());
            assert!(hit.is_some(), "{}", d.id);
        }
    }
}

/// Opaque payloads keep their exact bytes through edits of other drawings,
/// export and re-import.
#[test]
fn opaque_kinds_round_trip_byte_for_byte() {
    let mut file = load(REFERENCE);
    let opaque: Vec<(ObjectId, String)> = document(&file)
        .objects()
        .iter()
        .filter_map(|o| match o {
            Object::Opaque(o) => Some((o.id.clone(), o.json().to_owned())),
            Object::Drawing(_) => None,
        })
        .collect();
    assert_eq!(
        opaque.len(),
        49,
        "every reference kind without an equivalent"
    );
    for (_, json) in &opaque {
        assert!(
            REFERENCE.contains(json.as_str()),
            "the bytes are the file's"
        );
    }
    let doc = file.document_mut(INSTRUMENT).unwrap();
    doc.execute(
        Command::Translate {
            ids: vec![
                ObjectId::from("ref-trend-line"),
                ObjectId::from("ref-rectangle"),
            ],
            delta_ms: 60_000,
            delta_price: Decimal::new(25, 1),
        },
        1_795_000_200_000,
        None,
    )
    .unwrap();
    let exported = file.export();
    assert_ne!(exported, REFERENCE);
    for (_, json) in &opaque {
        assert!(exported.contains(json.as_str()));
    }
    let again = load(&exported);
    for (id, json) in &opaque {
        let Some(Object::Opaque(o)) = document(&again).get(id) else {
            panic!("{id} lost");
        };
        assert_eq!(o.json(), json);
    }
    // Re-import is idempotent: equal documents and identical bytes.
    assert_eq!(document(&again), document(&file));
    assert_eq!(again.export(), exported);
    assert_eq!(load(&again.export()).export(), exported);
}

/// Edited aliases keep their id and every field they did not change.
#[test]
fn aliases_write_back_under_their_id() {
    let mut file = load(REFERENCE);
    let id = ObjectId::from("ref-schiff-pitchfork");
    let original = document(&file).get(&id).unwrap().to_raw().get().to_owned();
    let doc = file.document_mut(INSTRUMENT).unwrap();
    assert_eq!(doc.get(&id).unwrap().compat(), Compat::Alias);
    let to = Anchor::new(1_795_001_220_000, Decimal::new(140, 0));
    doc.execute(
        Command::MoveHandle {
            id: id.clone(),
            handle: 2,
            to,
        },
        7,
        None,
    )
    .unwrap();
    let written = doc.get(&id).unwrap().to_raw().get().to_owned();
    assert_ne!(written, original);
    assert!(written.contains(r#""tool_id":"reference.schiff-pitchfork""#));
    assert!(written.contains(r#""price":"140""#));
    assert!(
        written.contains(r#""reference_style": {"#),
        "upstream style kept as written"
    );
    // Undoing restores the original bytes and the pristine export.
    doc.undo();
    assert_eq!(doc.get(&id).unwrap().to_raw().get(), original);
    assert_eq!(file.export(), REFERENCE);
}

/// The first-party fixture: a schema-v1 workspace, every first-party tool,
/// a legacy drawing upgraded copy-on-write and payloads kept opaque.
#[test]
fn first_party_workspace_v1() {
    let mut file = load(FIRST_PARTY);
    let report = file.report();
    assert_eq!(report.workspace_schema_version, Some(1));
    // Every drawing of an older schema is upgraded to schema 2 in memory;
    // one of them is the schema-0 legacy drawing.
    let drawings: Vec<_> = document(&file)
        .objects()
        .iter()
        .filter_map(Object::as_drawing)
        .collect();
    assert_eq!(
        report.upgraded,
        drawings.iter().filter(|d| d.was_upgraded()).count()
    );
    assert!(report.upgraded > 1);
    assert_eq!(
        drawings
            .iter()
            .filter(|d| d.source_schema_version() == Some(0))
            .count(),
        1
    );
    let status = |id: &str| document(&file).get(&ObjectId::from(id)).unwrap().compat();
    assert_eq!(status("fp-trendline"), Compat::Native);
    assert_eq!(status("fp-gann-box"), Compat::NoEquivalent);
    assert_eq!(status("legacy-v0"), Compat::Native);
    assert_eq!(status("unknown-tool"), Compat::UnknownTool);
    assert_eq!(status("future"), Compat::NewerSchema);
    assert_eq!(status("bad-style"), Compat::Invalid);
    assert_eq!(status("from-the-future"), Compat::NewerSchema);
    assert_eq!(file.export(), FIRST_PARTY);
    let workspace = file.workspace_json().unwrap().to_owned();
    assert!(
        workspace.contains("indicator_layers"),
        "the v1 workspace is untouched"
    );
    let doc = file.document_mut(INSTRUMENT).unwrap();
    let legacy = ObjectId::from("legacy-v0");
    let original = doc
        .drawing(&legacy)
        .unwrap()
        .original_json()
        .unwrap()
        .to_owned();
    doc.execute(
        Command::SetLocked {
            ids: vec![legacy.clone()],
            locked: true,
        },
        9,
        None,
    )
    .unwrap();
    let exported = file.export();
    assert!(!exported.contains(&original), "the edit writes the upgrade");
    let again = load(&exported);
    let upgraded = document(&again).drawing(&legacy).unwrap();
    assert!(!upgraded.was_upgraded());
    assert!(upgraded.locked);
    assert_eq!(again.workspace_json(), Some(workspace.as_str()));
    assert!(exported.contains(r#""drawing_id": "from-the-future""#));
    assert_eq!(again.export(), exported);
}

/// Every first-party tool with a Rust equivalent opens as that tool.
#[test]
fn first_party_tools_map_to_rust_tools() {
    let file = load(FIRST_PARTY);
    for object in document(&file).objects() {
        let Some(tool_id) = object.id().as_str().strip_prefix("fp-") else {
            continue;
        };
        let row = migration::lookup(tool_id).unwrap();
        match (object, row.tool()) {
            (Object::Drawing(d), Some(tool)) => {
                assert_eq!(d.tool, tool);
                // Variant ids (the Schiff pitchforks, the info line) are
                // aliases of their tool; every other id is its own.
                assert_eq!(
                    Some(tool_id) == tool.stored_tool_id(),
                    row.compat() == Compat::Native,
                    "{tool_id}"
                );
                assert_eq!(d.compat(), row.compat(), "{tool_id}");
            }
            (Object::Opaque(o), None) => assert_eq!(o.status, Compat::NoEquivalent),
            (object, tool) => panic!("{tool_id}: {:?} vs {tool:?}", object.compat()),
        }
    }
}

/// New drawings are stored under ids the current Terminal renders.
#[test]
fn new_drawings_use_terminal_tool_ids() {
    let mut file = load(FIRST_PARTY);
    let doc = file.document_mut(INSTRUMENT).unwrap();
    let created = doc
        .execute(
            Command::Create {
                tool: Tool::DateRange,
                anchors: vec![
                    Anchor::new(1_795_000_620_000, Decimal::new(125, 0)),
                    Anchor::new(1_795_000_920_000, Decimal::new(128, 0)),
                ],
                style: None,
                settings: None,
                text: None,
            },
            10,
            None,
        )
        .unwrap()
        .created
        .unwrap();
    assert_eq!(created.as_str(), "rust-1");
    let written = doc.get(&created).unwrap().to_raw().get().to_owned();
    let stored = Tool::DateRange.stored_tool_id().unwrap();
    assert!(written.starts_with(&format!(
        r#"{{"schema_version":2,"drawing_id":"rust-1","tool_id":"{stored}""#
    )));
    let again = load(&file.export());
    assert_eq!(
        document(&again).get(&created).unwrap().compat(),
        Compat::Native
    );
}

/// A stored collection round-trips through the document's serialization.
#[test]
fn collection_round_trip() {
    let file = load(REFERENCE);
    let collection = document(&file).to_collection_json("fixture");
    let doc = Document::from_collection_json(&collection, "rust-").unwrap();
    assert_eq!(&doc, document(&file));
    assert_eq!(doc.to_collection_json("fixture"), collection);
    let stored = load(&collection);
    assert_eq!(stored.format(), FileFormat::Collection);
    assert_eq!(stored.export(), collection);
}
