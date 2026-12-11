// SPDX-License-Identifier: MIT
//! Drawing objects and their stored form (contract `DrawingDocument`).
//!
//! A document holds [`Object`]s: editable [`Drawing`]s of a [`Tool`], and
//! [`OpaqueObject`]s — payloads this crate cannot edit (a kind with no Rust
//! equivalent, an unknown tool, a newer schema, malformed data). Each has a
//! stable [`ObjectId`] (the stored `drawing_id`) and a [`Compat`] status the
//! object tree shows.
//!
//! # Copy-on-write
//!
//! A drawing read from storage keeps its source: the exact original bytes,
//! the object's raw entries and a baseline of the parsed fields. Writing it
//! back ([`Drawing::to_raw`]) returns the original bytes while the drawing
//! equals its baseline (also after an edit is undone). Once it differs, only
//! the changed fields are rewritten into the raw entries; unknown fields,
//! `props` keys this crate does not own (`reference_style`,
//! `reference_data`, ...) and number spellings stay as they were. A drawing
//! of an older schema (0 or 1) is upgraded to schema 2 in memory, step by
//! step; the upgrade is written only when the drawing is changed, and its
//! original bytes stay available through [`Drawing::original_json`].
//! Opaque payloads are never rewritten.
//!
//! # Schema 2
//!
//! Schema 2 adds `intervals` ([`Intervals`]): the chart intervals the
//! drawing shows on (absent or null = every interval). The 1 → 2 upgrade
//! turns a schema-1 `timeframe` into `intervals` showing only that
//! timeframe and sets `timeframe` to null; a null `timeframe` adds no
//! `intervals` key.

use std::fmt;
use std::sync::Arc;

use rust_decimal::Decimal;
use serde_json::value::RawValue;

use crate::anchor::{Anchor, parse_decimal_string};
use crate::intervals::{self, Intervals};
use crate::json::{RawObject, is_object, raw};
use crate::migration::{self, Mapping, Variant};
use crate::style::{Color, Fork, Level, Settings, Sizing, Style};
use crate::tool::{MAX_ANCHORS, Tool};

/// The drawing schema version this crate reads and writes.
pub const DRAWING_SCHEMA_VERSION: i64 = 2;

/// The longest drawing text (contract `DrawingDocument.text`).
pub const MAX_TEXT_CHARS: usize = 2000;

/// The longest drawing id and tool id, in characters.
pub const MAX_ID_CHARS: usize = 128;

/// A stable object identity: the stored `drawing_id`, or an internal id for
/// a payload without a usable one (never written into the payload).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(pub String);

impl ObjectId {
    /// Returns the id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ObjectId {
    /// Writes the id.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for ObjectId {
    /// Wraps a string id.
    fn from(value: &str) -> Self {
        ObjectId(value.to_owned())
    }
}

/// How an object relates to the Rust tool set, for the object tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Compat {
    /// Stored under the Rust tool's own tool id; fully editable.
    Native,
    /// A legacy tool id with equivalent geometry, handles and hit-testing;
    /// fully editable and written back under its own id.
    Alias,
    /// A known Joseph kind with no Rust equivalent; shown read-only and
    /// exported byte for byte.
    NoEquivalent,
    /// A tool id in no migration table (for example a removed plugin);
    /// kept and exported byte for byte.
    UnknownTool,
    /// Saved by a newer drawing schema; kept and exported byte for byte.
    NewerSchema,
    /// Malformed or outside the contract limits; kept and exported byte
    /// for byte.
    Invalid,
}

impl Compat {
    /// Returns whether objects with this status can be edited.
    pub const fn is_editable(self) -> bool {
        matches!(self, Compat::Native | Compat::Alias)
    }

    /// Returns the stable status id shown in the object tree.
    pub const fn id(self) -> &'static str {
        match self {
            Compat::Native => "native",
            Compat::Alias => "alias",
            Compat::NoEquivalent => "no-equivalent",
            Compat::UnknownTool => "unknown-tool",
            Compat::NewerSchema => "newer-schema",
            Compat::Invalid => "invalid",
        }
    }
}

/// Where a drawing came from, for copy-on-write write-back.
#[derive(Debug)]
pub(crate) struct Source {
    /// The exact stored bytes.
    original: Box<RawValue>,
    /// The (possibly upgraded) object's raw entries.
    object: RawObject,
    /// The drawing as read, to tell whether it changed.
    baseline: Drawing,
    /// The stored `tool_id` (an alias or the tool's own id).
    tool_id: String,
    /// The stored `schema_version` (0 when absent).
    schema_version: i64,
}

/// An editable drawing.
#[derive(Clone, Debug)]
pub struct Drawing {
    /// Stable identity (`drawing_id`).
    pub id: ObjectId,
    /// The Rust tool.
    pub tool: Tool,
    /// Data-space points, in the tool's order.
    pub anchors: Vec<Anchor>,
    /// Contract style.
    pub style: Style,
    /// Tool options kept in `props`.
    pub settings: Settings,
    /// Text of text-bearing tools (and optional labels of others).
    pub text: Option<String>,
    /// Whether edits other than unlocking, hiding and reordering are refused.
    pub locked: bool,
    /// Whether it is drawn.
    pub visible: bool,
    /// Paint order; higher draws on top.
    pub z_index: i64,
    /// Exact instrument id it belongs to.
    pub instrument_id: String,
    /// Timeframe it is shown on, or `None` for every timeframe (schema 1's
    /// scope; the upgrade to schema 2 turns it into `intervals`).
    pub timeframe: Option<String>,
    /// Intervals it is shown on, or `None` for every interval (schema 2).
    pub intervals: Option<Intervals>,
    /// Creation time, UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Last change, UTC epoch milliseconds.
    pub updated_at_ms: i64,
    /// Stored form, for drawings read from storage.
    pub(crate) source: Option<Arc<Source>>,
}

impl PartialEq for Drawing {
    /// Compares content and stored tool id, not the source bytes.
    fn eq(&self, other: &Self) -> bool {
        self.same_content(other) && self.stored_tool_id() == other.stored_tool_id()
    }
}

impl Drawing {
    /// Returns a new visible, unlocked drawing of `tool` with `anchors`,
    /// stored under the tool's own tool id. `None` for pointer modes or an
    /// anchor count the tool does not accept.
    pub fn new(
        id: ObjectId,
        tool: Tool,
        anchors: Vec<Anchor>,
        instrument_id: &str,
        now_ms: i64,
    ) -> Option<Drawing> {
        if !tool.is_drawing() || !tool.accepts_anchor_count(anchors.len()) {
            return None;
        }
        Some(Drawing {
            id,
            tool,
            anchors,
            style: Style::default_for(tool),
            settings: Settings::default(),
            text: None,
            locked: false,
            visible: true,
            z_index: 0,
            instrument_id: instrument_id.to_owned(),
            timeframe: None,
            intervals: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            source: None,
        })
    }

    /// Returns whether `self` and `other` have the same fields (ignoring
    /// where they came from).
    fn same_content(&self, other: &Drawing) -> bool {
        self.id == other.id
            && self.tool == other.tool
            && self.anchors == other.anchors
            && self.style == other.style
            && self.settings == other.settings
            && self.text == other.text
            && self.locked == other.locked
            && self.visible == other.visible
            && self.z_index == other.z_index
            && self.instrument_id == other.instrument_id
            && self.timeframe == other.timeframe
            && self.intervals == other.intervals
            && self.created_at_ms == other.created_at_ms
            && self.updated_at_ms == other.updated_at_ms
    }

    /// Returns the `tool_id` the drawing is stored under.
    pub fn stored_tool_id(&self) -> &str {
        match &self.source {
            Some(source) => &source.tool_id,
            None => self.tool.stored_tool_id().unwrap_or_default(),
        }
    }

    /// Returns [`Compat::Native`] when stored under the tool's own id,
    /// else [`Compat::Alias`].
    pub fn compat(&self) -> Compat {
        if Some(self.stored_tool_id()) == self.tool.stored_tool_id() {
            Compat::Native
        } else {
            Compat::Alias
        }
    }

    /// Returns whether the drawing differs from what was read (always true
    /// for drawings created here).
    pub fn is_modified(&self) -> bool {
        self.source
            .as_ref()
            .is_none_or(|source| !self.same_content(&source.baseline))
    }

    /// Returns whether the stored payload was upgraded from an older schema
    /// (0 or 1) in memory.
    pub fn was_upgraded(&self) -> bool {
        self.source_schema_version()
            .is_some_and(|version| version < DRAWING_SCHEMA_VERSION)
    }

    /// Returns the `schema_version` the drawing was read with (0 when the
    /// payload had none), or `None` for drawings created here.
    pub fn source_schema_version(&self) -> Option<i64> {
        self.source.as_ref().map(|source| source.schema_version)
    }

    /// Returns whether the drawing shows on chart timeframe `timeframe`
    /// (such as `15m`): its `timeframe`, if any, is that one, and its
    /// `intervals`, if any, show it. The `visible` flag is not considered.
    pub fn shown_on(&self, timeframe: &str) -> bool {
        intervals::shown_on(
            self.timeframe.as_deref(),
            self.intervals.as_ref(),
            timeframe,
        )
    }

    /// Returns the exact bytes the drawing was read from, if it was read.
    pub fn original_json(&self) -> Option<&str> {
        self.source.as_ref().map(|source| source.original.get())
    }

    /// Returns the stored form: the original bytes while unchanged, else the
    /// source object with the changed fields rewritten (or a new contract
    /// document for drawings created here).
    pub fn to_raw(&self) -> Box<RawValue> {
        let Some(source) = &self.source else {
            return self.fresh_object().to_raw();
        };
        if self.same_content(&source.baseline) {
            return source.original.clone();
        }
        let base = &source.baseline;
        let mut object = source.object.clone();
        let mut put = |key: &str, value: Box<RawValue>| object.set_raw(key, value);
        if self.id != base.id {
            put("drawing_id", to_raw(&self.id.0));
        }
        if self.anchors != base.anchors {
            put("anchors", to_raw(&self.anchors));
        }
        if self.style != base.style {
            put("style", self.style.to_raw());
        }
        if self.text != base.text {
            put("text", to_raw(&self.text));
        }
        if self.settings != base.settings {
            let props = object
                .get("props")
                .filter(|props| is_object(props))
                .and_then(|props| RawObject::parse(props.get()).ok())
                .unwrap_or_default();
            object.set_raw("props", write_settings(props, &self.settings).to_raw());
        }
        let mut put = |key: &str, value: Box<RawValue>| object.set_raw(key, value);
        if self.locked != base.locked {
            put("locked", to_raw(&self.locked));
        }
        if self.visible != base.visible {
            put("visible", to_raw(&self.visible));
        }
        if self.z_index != base.z_index {
            put("z_index", to_raw(&self.z_index));
        }
        if self.instrument_id != base.instrument_id {
            put("instrument_id", to_raw(&self.instrument_id));
        }
        if self.timeframe != base.timeframe {
            put("timeframe", to_raw(&self.timeframe));
        }
        if self.intervals != base.intervals {
            put("intervals", to_raw(&self.intervals));
        }
        if self.created_at_ms != base.created_at_ms {
            put("created_at_ms", to_raw(&self.created_at_ms));
        }
        if self.updated_at_ms != base.updated_at_ms {
            put("updated_at_ms", to_raw(&self.updated_at_ms));
        }
        object.to_raw()
    }

    /// Returns a contract document for a drawing created here, fields in
    /// the Terminal's `createDrawing` order.
    fn fresh_object(&self) -> RawObject {
        let mut object = RawObject::new();
        let mut put = |key: &str, value: Box<RawValue>| object.set_raw(key, value);
        put("schema_version", to_raw(&DRAWING_SCHEMA_VERSION));
        put("drawing_id", to_raw(&self.id.0));
        put("tool_id", to_raw(self.stored_tool_id()));
        put("tool_version", to_raw(&1));
        put("instrument_id", to_raw(&self.instrument_id));
        put("timeframe", to_raw(&self.timeframe));
        if self.intervals.is_some() {
            put("intervals", to_raw(&self.intervals));
        }
        put("anchors", to_raw(&self.anchors));
        put("style", self.style.to_raw());
        put("text", to_raw(&self.text));
        put(
            "props",
            write_settings(RawObject::new(), &self.settings).to_raw(),
        );
        put("locked", to_raw(&self.locked));
        put("visible", to_raw(&self.visible));
        put("z_index", to_raw(&self.z_index));
        put("created_at_ms", to_raw(&self.created_at_ms));
        put("updated_at_ms", to_raw(&self.updated_at_ms));
        object
    }
}

/// Serializes `value`, which cannot fail for this crate's plain types.
fn to_raw<T: serde::Serialize + ?Sized>(value: &T) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).unwrap_or_else(|_| crate::json::null())
}

/// A payload kept verbatim.
#[derive(Clone, Debug)]
pub struct OpaqueObject {
    /// Stable identity: the payload's `drawing_id` when usable, else an
    /// internal id.
    pub id: ObjectId,
    /// Why it is opaque.
    pub status: Compat,
    /// A human-readable reason for the object tree.
    pub reason: String,
    /// The stored `tool_id`, when the payload has one.
    pub tool_id: Option<String>,
    /// Whether it came from (and goes back to) a collection's `opaque`
    /// list rather than its `drawings` list.
    pub in_opaque_list: bool,
    /// The exact stored bytes.
    raw: Arc<RawValue>,
}

impl PartialEq for OpaqueObject {
    /// Compares identity, status and bytes.
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.status == other.status
            && self.in_opaque_list == other.in_opaque_list
            && self.raw.get() == other.raw.get()
    }
}

impl OpaqueObject {
    /// Returns the exact stored bytes.
    pub fn json(&self) -> &str {
        self.raw.get()
    }
}

/// A document object.
#[derive(Clone, Debug, PartialEq)]
pub enum Object {
    /// An editable drawing (boxed: it is much larger than a payload).
    Drawing(Box<Drawing>),
    /// A payload kept verbatim.
    Opaque(OpaqueObject),
}

impl Object {
    /// Returns the object's stable id.
    pub fn id(&self) -> &ObjectId {
        match self {
            Object::Drawing(drawing) => &drawing.id,
            Object::Opaque(opaque) => &opaque.id,
        }
    }

    /// Returns the compatibility status.
    pub fn compat(&self) -> Compat {
        match self {
            Object::Drawing(drawing) => drawing.compat(),
            Object::Opaque(opaque) => opaque.status,
        }
    }

    /// Returns the drawing, when editable.
    pub fn as_drawing(&self) -> Option<&Drawing> {
        match self {
            Object::Drawing(drawing) => Some(drawing),
            Object::Opaque(_) => None,
        }
    }

    /// Returns the stored form.
    pub fn to_raw(&self) -> Box<RawValue> {
        match self {
            Object::Drawing(drawing) => drawing.to_raw(),
            Object::Opaque(opaque) => opaque.raw.as_ref().to_owned(),
        }
    }

    /// Returns whether the object differs from its stored form.
    pub fn is_modified(&self) -> bool {
        match self {
            Object::Drawing(drawing) => drawing.is_modified(),
            Object::Opaque(_) => false,
        }
    }

    /// Returns the paint order (opaque payloads keep their `z_index` when
    /// they have one, else 0).
    pub fn z_index(&self) -> i64 {
        match self {
            Object::Drawing(drawing) => drawing.z_index,
            Object::Opaque(opaque) => RawObject::parse(opaque.raw.get())
                .ok()
                .and_then(|object| object.read::<i64>("z_index").ok().flatten())
                .unwrap_or(0),
        }
    }
}

/// Returns `object` as an opaque duplicate (its id repeats an earlier
/// object's) under the first id `free_id(n)` accepts for n = 1, 2, ...;
/// its bytes are kept and written back unchanged.
pub(crate) fn duplicate(
    object: Object,
    mut free_id: impl FnMut(u64) -> Option<ObjectId>,
) -> Object {
    let in_opaque_list = matches!(&object, Object::Opaque(o) if o.in_opaque_list);
    let tool_id = match &object {
        Object::Drawing(d) => Some(d.stored_tool_id().to_owned()),
        Object::Opaque(o) => o.tool_id.clone(),
    };
    let mut n = 1;
    let id = loop {
        if let Some(id) = free_id(n) {
            break id;
        }
        n += 1;
    };
    Object::Opaque(OpaqueObject {
        id,
        status: Compat::Invalid,
        reason: format!("repeats drawing id {}", object.id()),
        tool_id,
        in_opaque_list,
        raw: Arc::from(object.to_raw()),
    })
}

/// Reads one stored drawing payload `raw` of a collection for
/// `instrument_id` (`None` to accept any). Never fails: anything that is
/// not an editable drawing becomes an [`OpaqueObject`] with the reason.
/// `fallback_id` names payloads without a usable `drawing_id`.
pub(crate) fn read_drawing(
    raw: &RawValue,
    instrument_id: Option<&str>,
    in_opaque_list: bool,
    fallback_id: ObjectId,
) -> Object {
    let opaque = |status, reason: String, tool_id: Option<String>, id: Option<String>| {
        Object::Opaque(OpaqueObject {
            id: id.map(ObjectId).unwrap_or_else(|| fallback_id.clone()),
            status,
            reason,
            tool_id,
            in_opaque_list,
            raw: Arc::from(raw.to_owned()),
        })
    };
    let Some(object) = is_object(raw)
        .then(|| RawObject::parse(raw.get()).ok())
        .flatten()
    else {
        return opaque(Compat::Invalid, "not a JSON object".into(), None, None);
    };
    let id = object
        .read::<String>("drawing_id")
        .ok()
        .flatten()
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_ID_CHARS);
    let version = match object.get("schema_version") {
        None => 0,
        Some(value) => match serde_json::from_str::<i64>(value.get()) {
            Ok(version) => version,
            Err(_) => {
                return opaque(
                    Compat::Invalid,
                    "schema_version is not an integer".into(),
                    None,
                    id,
                );
            }
        },
    };
    if version > DRAWING_SCHEMA_VERSION {
        let reason = format!("saved by a newer drawing schema ({version})");
        return opaque(Compat::NewerSchema, reason, None, id);
    }
    if in_opaque_list {
        let tool_id = object.read::<String>("tool_id").ok().flatten();
        return opaque(
            Compat::Invalid,
            "kept as opaque by its writer".into(),
            tool_id,
            id,
        );
    }
    if version < 0 {
        return opaque(
            Compat::Invalid,
            format!("schema version {version}"),
            None,
            id,
        );
    }
    let object = if version == 0 {
        match upgrade_v0(&object) {
            Some(upgraded) => upgraded,
            None => {
                return opaque(
                    Compat::Invalid,
                    "unreadable schema 0 drawing".into(),
                    None,
                    id,
                );
            }
        }
    } else {
        object
    };
    let object = if version <= 1 {
        upgrade_v1(object)
    } else {
        object
    };
    let tool_id = object.read::<String>("tool_id").ok().flatten();
    let id = object
        .read::<String>("drawing_id")
        .ok()
        .flatten()
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_ID_CHARS);
    // The tool decides first: a kind without an equivalent stays opaque
    // whatever its fields hold (the reference Gann box writes rgba colors).
    let row = tool_id.as_deref().and_then(migration::lookup);
    let (tool, variant) = match (row.map(|row| row.mapping), &tool_id) {
        (Some(Mapping::Tool { tool, variant }), _) => (tool, variant),
        (Some(Mapping::NoEquivalent { reason }), _) => {
            return opaque(Compat::NoEquivalent, reason.into(), tool_id, id);
        }
        (None, Some(name)) => {
            let reason = format!("unknown tool {name:?}");
            return opaque(Compat::UnknownTool, reason, tool_id, id);
        }
        (None, None) => return opaque(Compat::Invalid, "tool_id is missing".into(), None, id),
    };
    let fields = match Fields::read(&object, instrument_id) {
        Ok(fields) => fields,
        Err(reason) => return opaque(Compat::Invalid, reason, tool_id, id),
    };
    if !tool.accepts_anchor_count(fields.anchors.len()) {
        let reason = format!(
            "{} anchors do not fit {}",
            fields.anchors.len(),
            tool.title()
        );
        return opaque(Compat::Invalid, reason, tool_id, Some(fields.id));
    }
    let settings = read_settings(fields.props.as_ref(), variant);
    let baseline = Drawing {
        id: ObjectId(fields.id),
        tool,
        anchors: fields.anchors,
        style: fields.style,
        settings,
        text: fields.text,
        locked: fields.locked,
        visible: fields.visible,
        z_index: fields.z_index,
        instrument_id: fields.instrument_id,
        timeframe: fields.timeframe,
        intervals: fields.intervals,
        created_at_ms: fields.created_at_ms,
        updated_at_ms: fields.updated_at_ms,
        source: None,
    };
    let mut drawing = baseline.clone();
    drawing.source = Some(Arc::new(Source {
        original: raw.to_owned(),
        object,
        baseline,
        tool_id: fields.tool_id,
        schema_version: version,
    }));
    Object::Drawing(Box::new(drawing))
}

/// The contract fields of a schema-2 document.
struct Fields {
    /// `drawing_id`.
    id: String,
    /// `tool_id`.
    tool_id: String,
    /// `instrument_id`.
    instrument_id: String,
    /// `timeframe`.
    timeframe: Option<String>,
    /// `intervals`.
    intervals: Option<Intervals>,
    /// `anchors`.
    anchors: Vec<Anchor>,
    /// `style`.
    style: Style,
    /// `text`.
    text: Option<String>,
    /// `props`, when an object.
    props: Option<RawObject>,
    /// `locked`.
    locked: bool,
    /// `visible`.
    visible: bool,
    /// `z_index`.
    z_index: i64,
    /// `created_at_ms` (0 when absent).
    created_at_ms: i64,
    /// `updated_at_ms` (0 when absent).
    updated_at_ms: i64,
}

impl Fields {
    /// Reads and checks the contract fields of `object` as the Terminal's
    /// `isDrawingDocument` and `isImportableDrawing` do, or returns why not.
    fn read(object: &RawObject, instrument_id: Option<&str>) -> Result<Fields, String> {
        /// Reads a required field.
        fn required<T: serde::de::DeserializeOwned>(
            object: &RawObject,
            key: &str,
        ) -> Result<T, String> {
            object
                .read::<T>(key)
                .map_err(|_| format!("{key} has the wrong type"))?
                .ok_or_else(|| format!("{key} is missing"))
        }
        /// Reads an optional field.
        fn optional<T: serde::de::DeserializeOwned>(
            object: &RawObject,
            key: &str,
        ) -> Result<Option<T>, String> {
            object
                .read::<Option<T>>(key)
                .map(Option::flatten)
                .map_err(|_| format!("{key} has the wrong type"))
        }
        let id: String = required(object, "drawing_id")?;
        let tool_id: String = required(object, "tool_id")?;
        if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
            return Err("drawing_id is empty or too long".into());
        }
        if tool_id.is_empty() || tool_id.chars().count() > MAX_ID_CHARS {
            return Err("tool_id is empty or too long".into());
        }
        let tool_version: i64 = required(object, "tool_version")?;
        if tool_version < 1 {
            return Err("tool_version is below 1".into());
        }
        let instrument: String = required(object, "instrument_id")?;
        if instrument_id.is_some_and(|expected| expected != instrument) {
            return Err("belongs to another instrument".into());
        }
        let anchors: Vec<Anchor> = required(object, "anchors")?;
        if anchors.len() > MAX_ANCHORS || anchors.iter().any(|a| a.time_ms < 0) {
            return Err("anchors are outside the contract limits".into());
        }
        let style = object
            .get("style")
            .filter(|style| is_object(style))
            .and_then(|style| RawObject::parse(style.get()).ok())
            .and_then(|style| Style::from_raw(&style))
            .ok_or("style is invalid")?;
        let text: Option<String> = optional(object, "text")?;
        if text
            .as_ref()
            .is_some_and(|text| text.chars().count() > MAX_TEXT_CHARS)
        {
            return Err("text is too long".into());
        }
        let props = match object.get("props") {
            None => None,
            Some(props) if is_object(props) => Some(
                RawObject::parse(props.get()).map_err(|_| "props is not an object".to_owned())?,
            ),
            Some(_) => return Err("props is not an object".into()),
        };
        let intervals: Option<Intervals> = optional(object, "intervals")?;
        if intervals.as_ref().is_some_and(|i| !i.is_valid()) {
            return Err("intervals are outside the contract limits".into());
        }
        Ok(Fields {
            id,
            tool_id,
            instrument_id: instrument,
            timeframe: optional(object, "timeframe")?,
            intervals,
            anchors,
            style,
            text,
            props,
            locked: required(object, "locked")?,
            visible: required(object, "visible")?,
            z_index: required(object, "z_index")?,
            created_at_ms: optional(object, "created_at_ms")?.unwrap_or(0),
            updated_at_ms: optional(object, "updated_at_ms")?.unwrap_or(0),
        })
    }
}

/// Upgrades a schema-0 drawing (numeric `points` `{t, p}`, a color, no
/// version) to schema 1 as the Terminal's `migrateV0ToV1` does. Prices keep
/// the stored number spelling. `None` when a point cannot be read.
fn upgrade_v0(legacy: &RawObject) -> Option<RawObject> {
    let points: Vec<Box<RawValue>> = legacy.read("points").ok().flatten().unwrap_or_default();
    let mut anchors = Vec::with_capacity(points.len());
    for point in &points {
        let point = RawObject::parse(point.get()).ok()?;
        let time: f64 = point.read("t").ok()??;
        let price = point.get("p")?.get().trim().to_owned();
        parse_decimal_string(&price)?;
        anchors.push((time.round().max(0.0) as i64, price));
    }
    let first_ms = anchors.first().map_or(0, |(time, _)| *time);
    /// Returns a JSON string value's text, or a fallback.
    fn text(object: &RawObject, key: &str, fallback: String) -> String {
        object
            .read::<serde_json::Value>(key)
            .ok()
            .flatten()
            .map(|value| match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            })
            .unwrap_or(fallback)
    }
    let color = legacy
        .read::<String>("color")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#e66fd2".to_owned());
    let mut object = RawObject::new();
    object.set("schema_version", &1).ok()?;
    object
        .set(
            "drawing_id",
            &text(legacy, "id", format!("legacy-{first_ms}")),
        )
        .ok()?;
    object
        .set("tool_id", &text(legacy, "tool", "horizontal-line".into()))
        .ok()?;
    object.set("tool_version", &1).ok()?;
    object
        .set("instrument_id", &text(legacy, "instrument", String::new()))
        .ok()?;
    object.set_raw("timeframe", crate::json::null());
    let anchors_json = anchors
        .iter()
        .map(|(time, price)| serde_json::json!({"time_ms": time, "price": price}).to_string())
        .collect::<Vec<_>>()
        .join(",");
    object.set_raw("anchors", raw(format!("[{anchors_json}]")));
    object
        .set(
            "style",
            &serde_json::json!({"color": color, "line_width": 1, "line_style": "solid"}),
        )
        .ok()?;
    object.set_raw("text", crate::json::null());
    object.set_raw("props", raw("{}".to_owned()));
    object.set("locked", &false).ok()?;
    object.set("visible", &true).ok()?;
    object.set("z_index", &0).ok()?;
    object.set("created_at_ms", &first_ms).ok()?;
    object.set("updated_at_ms", &first_ms).ok()?;
    Some(object)
}

/// Upgrades a schema-1 drawing to schema 2: `schema_version` becomes 2 and
/// a timeframe string becomes `intervals` showing only that timeframe, with
/// `timeframe` set to null. Everything else, including a `timeframe` that is
/// not a readable timeframe (left for the field checks), stays as it was.
fn upgrade_v1(mut object: RawObject) -> RawObject {
    // Integers always serialize.
    let _ = object.set("schema_version", &DRAWING_SCHEMA_VERSION);
    let only = object
        .read::<Option<String>>("timeframe")
        .ok()
        .flatten()
        .flatten()
        .and_then(|timeframe| Intervals::only(&timeframe));
    if let Some(only) = only {
        object.set_raw("intervals", to_raw(&only));
        object.set_raw("timeframe", crate::json::null());
    }
    object
}

/// The `props` keys this crate owns; every other key is left untouched.
const SETTINGS_KEYS: [&str; 5] = ["levels", "fork", "sizing", "deviation", "stats"];

/// Reads tool settings from `props`, falling back to the alias `variant`
/// and to `props.reference_style.levels` of reference drawings.
fn read_settings(props: Option<&RawObject>, variant: Variant) -> Settings {
    let mut settings = Settings::default();
    match variant {
        Variant::Plain => {}
        Variant::Fork(fork) => settings.fork = fork,
        Variant::Stats => settings.stats = true,
    }
    let Some(props) = props else {
        return settings;
    };
    settings.levels = props
        .get("levels")
        .and_then(|levels| read_levels(levels.get()))
        .or_else(|| {
            props
                .read::<RawObject>("reference_style")
                .ok()
                .flatten()
                .and_then(|style| style.get("levels").and_then(|l| read_levels(l.get())))
        });
    if let Ok(Some(fork)) = props.read::<Fork>("fork") {
        settings.fork = fork;
    }
    if let Ok(Some(sizing)) = props.read::<Sizing>("sizing") {
        settings.sizing = Some(sizing);
    }
    if let Ok(Some(deviation)) = props.read::<String>("deviation") {
        settings.deviation = parse_decimal_string(&deviation);
    }
    if let Ok(Some(stats)) = props.read::<bool>("stats") {
        settings.stats = stats;
    }
    settings
}

/// Reads a level list: decimal strings (the Terminal's first-party tools),
/// `{value, color, visible}` objects (this crate) or `{coeff, color,
/// visible}` objects (the reference package). Entries that cannot be read
/// exactly are skipped; `None` when `text` is not an array.
fn read_levels(text: &str) -> Option<Vec<Level>> {
    let items: Vec<Box<RawValue>> = serde_json::from_str(text).ok()?;
    let mut levels = Vec::with_capacity(items.len());
    for item in items {
        if let Ok(value) = serde_json::from_str::<String>(item.get()) {
            if let Some(value) = parse_decimal_string(&value) {
                levels.push(Level {
                    value,
                    color: None,
                    visible: true,
                });
            }
            continue;
        }
        let Ok(object) = RawObject::parse(item.get()) else {
            continue;
        };
        let value = match (object.get("value"), object.get("coeff")) {
            (Some(value), _) => serde_json::from_str::<String>(value.get())
                .ok()
                .and_then(|text| parse_decimal_string(&text)),
            (None, Some(coeff)) => parse_decimal_string(coeff.get().trim()),
            (None, None) => None,
        };
        let Some(value) = value else { continue };
        levels.push(Level {
            value,
            color: object
                .read::<String>("color")
                .ok()
                .flatten()
                .and_then(|color| Color::parse(&color)),
            visible: object
                .read::<bool>("visible")
                .ok()
                .flatten()
                .unwrap_or(true),
        });
    }
    Some(levels)
}

/// Writes `settings` into `props`, replacing only the keys this crate owns:
/// non-default values are set, default ones removed.
fn write_settings(mut props: RawObject, settings: &Settings) -> RawObject {
    for key in SETTINGS_KEYS {
        props.remove(key);
    }
    if let Some(levels) = &settings.levels {
        let plain = levels
            .iter()
            .all(|level| level.visible && level.color.is_none());
        let value = if plain {
            serde_json::json!(
                levels
                    .iter()
                    .map(|level| level.value.to_string())
                    .collect::<Vec<_>>()
            )
        } else {
            serde_json::Value::Array(
                levels
                    .iter()
                    .map(|level| {
                        let mut entry = serde_json::Map::new();
                        entry.insert("value".into(), level.value.to_string().into());
                        if let Some(color) = &level.color {
                            entry.insert("color".into(), color.as_str().into());
                        }
                        entry.insert("visible".into(), level.visible.into());
                        serde_json::Value::Object(entry)
                    })
                    .collect(),
            )
        };
        props.set_raw("levels", to_raw(&value));
    }
    if settings.fork != Fork::Original {
        props.set_raw("fork", to_raw(&settings.fork));
    }
    if let Some(sizing) = &settings.sizing {
        props.set_raw("sizing", to_raw(sizing));
    }
    if let Some(deviation) = settings.deviation {
        props.set_raw("deviation", to_raw(&deviation.to_string()));
    }
    if settings.stats {
        props.set_raw("stats", to_raw(&true));
    }
    props
}

/// Returns `value` as a display float.
pub(crate) fn f64_of(value: Decimal) -> f64 {
    use rust_decimal::prelude::ToPrimitive;
    value.to_f64().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A first-party trend line, pretty-printed as the Terminal stores it.
    const TRENDLINE: &str = r##"{
      "schema_version": 1, "drawing_id": "d1", "tool_id": "trendline", "tool_version": 1,
      "instrument_id": "mock:perp:BTCUSD", "timeframe": null,
      "anchors": [{"time_ms": 1000, "price": "95000.0"}, {"time_ms": 2000, "price": "96000"}],
      "style": {"color": "#E66FD2", "line_width": 1, "line_style": "solid"},
      "text": null, "props": {"note": 1.50}, "locked": false, "visible": true, "z_index": 0,
      "created_at_ms": 1, "updated_at_ms": 1, "future_field": [1e400]
    }"##;

    /// Reads `text` as a payload of the drawings list.
    fn read(text: &str) -> Object {
        let raw = RawValue::from_string(text.to_owned()).unwrap();
        read_drawing(&raw, Some("mock:perp:BTCUSD"), false, ObjectId::from("x"))
    }

    /// An unchanged drawing writes its exact bytes; a change rewrites only
    /// the changed field and an undo restores the bytes.
    #[test]
    fn copy_on_write() {
        let Object::Drawing(mut drawing) = read(TRENDLINE) else {
            panic!("not a drawing");
        };
        assert_eq!(drawing.compat(), Compat::Native);
        assert_eq!(drawing.to_raw().get(), TRENDLINE);
        let before = drawing.clone();
        drawing.locked = true;
        let written = drawing.to_raw();
        assert!(written.get().contains(r#""locked":true"#));
        assert!(written.get().contains(r#""props":{"note": 1.50}"#));
        assert!(written.get().contains(r#""future_field":[1e400]"#));
        assert!(written.get().contains(r#""price": "95000.0""#));
        drawing = before;
        assert_eq!(drawing.to_raw().get(), TRENDLINE);
    }

    /// Schema-0 drawings are upgraded in memory and written as read until
    /// changed.
    #[test]
    fn upgrades_schema_zero_on_write() {
        let legacy = r##"{"id":"old","tool":"trendline","instrument":"mock:perp:BTCUSD","points":[{"t":10.4,"p":1.25},{"t":20,"p":2}],"color":"#00ff00"}"##;
        let Object::Drawing(mut drawing) = read(legacy) else {
            panic!("not a drawing");
        };
        assert!(drawing.was_upgraded());
        assert_eq!(drawing.source_schema_version(), Some(0));
        assert_eq!(drawing.intervals, None);
        assert_eq!(drawing.anchors[0], Anchor::new(10, Decimal::new(125, 2)));
        assert_eq!(drawing.style.color.as_str(), "#00ff00");
        assert_eq!(drawing.to_raw().get(), legacy);
        drawing.visible = false;
        let upgraded = drawing.to_raw();
        assert!(
            upgraded
                .get()
                .starts_with(r#"{"schema_version":2,"drawing_id":"old""#)
        );
        assert_eq!(drawing.original_json(), Some(legacy));
    }

    /// Schema-1 drawings are upgraded to schema 2: a timeframe becomes
    /// intervals; the bytes are written back until the drawing changes.
    #[test]
    fn upgrades_schema_one() {
        let v1 = TRENDLINE.replace(r#""timeframe": null"#, r#""timeframe": "4h""#);
        let Object::Drawing(mut drawing) = read(&v1) else {
            panic!("not a drawing");
        };
        assert!(drawing.was_upgraded());
        assert_eq!(drawing.source_schema_version(), Some(1));
        assert_eq!(drawing.timeframe, None);
        assert_eq!(drawing.intervals, Intervals::only("4h"));
        assert!(drawing.shown_on("4h"));
        assert!(!drawing.shown_on("1h"));
        assert!(!drawing.shown_on("4d"));
        assert_eq!(drawing.to_raw().get(), v1);
        assert_eq!(drawing.compat(), Compat::Native);
        drawing.locked = true;
        let written = drawing.to_raw();
        let written = written.get();
        assert!(written.contains(r#""schema_version":2,"#));
        assert!(written.contains(r#""timeframe":null"#));
        assert!(written.contains(r#""intervals":{"seconds":{"enabled":false,"from":1,"to":59},"#));
        assert!(written.contains(r#""hours":{"enabled":true,"from":4,"to":4}"#));
        assert!(written.contains(r#""future_field":[1e400]"#));
        assert_eq!(drawing.original_json(), Some(v1.as_str()));
        // Read back, it is schema 2 and no longer upgraded.
        let Object::Drawing(again) = read(written) else {
            panic!("not a drawing");
        };
        assert!(!again.was_upgraded());
        assert_eq!(again.intervals, Intervals::only("4h"));
        assert!(again.locked);
        assert_eq!(again.to_raw().get(), written);

        // A null timeframe adds no intervals.
        let Object::Drawing(mut plain) = read(TRENDLINE) else {
            panic!("not a drawing");
        };
        assert!(plain.was_upgraded());
        assert_eq!(plain.intervals, None);
        assert!(plain.shown_on("1m"));
        plain.visible = false;
        let written = plain.to_raw();
        assert!(written.get().contains(r#""schema_version":2,"#));
        assert!(!written.get().contains("intervals"));

        // A timeframe that cannot be read stays a timeframe.
        let odd = TRENDLINE.replace(r#""timeframe": null"#, r#""timeframe": "2y""#);
        let Object::Drawing(odd) = read(&odd) else {
            panic!("not a drawing");
        };
        assert_eq!(odd.timeframe.as_deref(), Some("2y"));
        assert_eq!(odd.intervals, None);
        assert!(odd.shown_on("2y"));
        assert!(!odd.shown_on("1h"));
    }

    /// Schema-2 drawings read and write their intervals; malformed ones are
    /// invalid.
    #[test]
    fn reads_schema_two_intervals() {
        let only = serde_json::to_string(&Intervals::only("15m").unwrap()).unwrap();
        let v2 = TRENDLINE
            .replace(r#""schema_version": 1"#, r#""schema_version": 2"#)
            .replace(
                r#""timeframe": null"#,
                &format!(r#""timeframe": null, "intervals": {only}"#),
            );
        let Object::Drawing(mut drawing) = read(&v2) else {
            panic!("not a drawing");
        };
        assert!(!drawing.was_upgraded());
        assert!(drawing.shown_on("15m"));
        assert!(!drawing.shown_on("5m"));
        assert_eq!(drawing.to_raw().get(), v2);
        drawing.intervals = None;
        assert!(drawing.to_raw().get().contains(r#""intervals":null"#));
        let explicit_null = TRENDLINE
            .replace(r#""schema_version": 1"#, r#""schema_version": 2"#)
            .replace(
                r#""timeframe": null"#,
                r#""timeframe": null, "intervals": null"#,
            );
        assert_eq!(read(&explicit_null).compat(), Compat::Native);
        for bad in [
            r#""intervals": 1"#,
            r#""intervals": {"seconds": {"enabled": true, "from": 1, "to": 59}}"#,
        ] {
            let text = TRENDLINE
                .replace(r#""schema_version": 1"#, r#""schema_version": 2"#)
                .replace(
                    r#""timeframe": null"#,
                    &format!(r#""timeframe": null, {bad}"#),
                );
            assert_eq!(read(&text).compat(), Compat::Invalid, "{bad}");
        }
        let mut out_of_range = Intervals::all();
        out_of_range.weeks.to = 400;
        let text = TRENDLINE.replace(
            r#""timeframe": null"#,
            &format!(
                r#""timeframe": null, "intervals": {}"#,
                serde_json::to_string(&out_of_range).unwrap()
            ),
        );
        assert_eq!(read(&text).compat(), Compat::Invalid);
    }

    /// New drawings are schema 2 and write intervals only when set.
    #[test]
    fn fresh_drawings_are_schema_two() {
        let a = Anchor::new(1, Decimal::ONE);
        let mut drawing = Drawing::new(
            ObjectId::from("n"),
            Tool::TrendLine,
            vec![a, a],
            "mock:perp:BTCUSD",
            5,
        )
        .unwrap();
        let written = drawing.to_raw();
        assert!(
            written
                .get()
                .starts_with(r#"{"schema_version":2,"drawing_id":"n""#)
        );
        assert!(!written.get().contains("intervals"));
        drawing.intervals = Intervals::only("1d");
        let written = drawing.to_raw();
        assert!(written.get().contains(r#""timeframe":null,"intervals":{"#));
        let Object::Drawing(again) = read(written.get()) else {
            panic!("not a drawing");
        };
        assert_eq!(again.intervals, Intervals::only("1d"));
    }

    /// Unreadable payloads stay opaque with a status.
    #[test]
    fn opaque_statuses() {
        let newer = read(r#"{"schema_version":3,"drawing_id":"n"}"#);
        assert_eq!(newer.compat(), Compat::NewerSchema);
        assert_eq!(newer.id().as_str(), "n");
        let unknown = TRENDLINE.replace(r#""trendline""#, r#""removed-tool""#);
        assert_eq!(read(&unknown).compat(), Compat::UnknownTool);
        let other = TRENDLINE.replace("mock:perp:BTCUSD", "mock:perp:ETHUSD");
        assert_eq!(read(&other).compat(), Compat::Invalid);
        assert_eq!(read("[1]").compat(), Compat::Invalid);
        assert_eq!(read("[1]").id().as_str(), "x");
        let gann = TRENDLINE.replace(r#""trendline""#, r#""reference.gann-box""#);
        let gann = read(&gann);
        assert_eq!(gann.compat(), Compat::NoEquivalent);
        assert_eq!(
            gann.to_raw().get(),
            TRENDLINE.replace(r#""trendline""#, r#""reference.gann-box""#)
        );
    }

    /// Settings come from props and alias variants and are written back
    /// next to keys this crate does not own.
    #[test]
    fn settings_round_trip() {
        let props = RawObject::parse(
            r##"{"reference_style":{"levels":[{"coeff":0.618,"color":"#089981","visible":true},{"coeff":1e-9,"visible":true}]},"other":true}"##,
        )
        .unwrap();
        let settings = read_settings(Some(&props), Variant::Fork(Fork::Schiff));
        assert_eq!(settings.fork, Fork::Schiff);
        let levels = settings.levels.clone().unwrap();
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0].value.to_string(), "0.618");
        let written = write_settings(props, &settings).to_json();
        assert!(written.starts_with(r#"{"reference_style":"#));
        assert!(written.contains(r#""other":true"#));
        assert!(
            written.contains(r##""levels":[{"color":"#089981","value":"0.618","visible":true}]"##)
        );
        assert!(written.contains(r#""fork":"schiff""#));
        let first_party = RawObject::parse(r#"{"levels":["0","0.5"]}"#).unwrap();
        let plain = read_settings(Some(&first_party), Variant::Plain);
        assert_eq!(
            write_settings(RawObject::new(), &plain).to_json(),
            r#"{"levels":["0","0.5"]}"#
        );
    }
}
