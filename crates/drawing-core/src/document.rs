// SPDX-License-Identifier: MIT
//! The drawing document of one instrument: objects, selection, commands
//! and undo/redo.
//!
//! Every change is a [`Command`]. [`Document::execute`] validates it
//! against all its targets first, so a command applies to every target or
//! to none (a group edit of a selection with one locked drawing changes
//! nothing). The changes it made are recorded as one history entry holding
//! the objects before and after, so [`Document::undo`] and
//! [`Document::redo`] restore exact states — object ids included, and with
//! them the copy-on-write sources: undoing every edit of an imported
//! drawing makes it write back its original bytes again. Consecutive
//! commands sharing a merge key (one drag gesture) collapse into one entry.
//!
//! Locked drawings refuse every edit except unlocking and hiding or showing;
//! deleting them is refused too, as in the Terminal's store. Opaque objects can
//! only be deleted (and restored by undo); their bytes never change.

use std::collections::BTreeSet;

use rust_decimal::Decimal;
use serde_json::value::RawValue;
use thiserror::Error;

use crate::anchor::Anchor;
use crate::drawing::{Drawing, MAX_TEXT_CHARS, Object, ObjectId, read_drawing};
use crate::geom::{Point, Rect};
use crate::geometry::{self, Context, Hit, Tolerance};
use crate::intervals::Intervals;
use crate::json::{RawObject, join_array, raw_array};
use crate::style::{Settings, Style};
use crate::tool::Tool;
use crate::transform::Viewport;

/// The collection schema version (contract `DrawingCollection`).
pub const COLLECTION_SCHEMA_VERSION: i64 = 1;

/// The default number of undo entries kept (the Terminal's).
pub const DEFAULT_HISTORY_LIMIT: usize = 200;

/// A change request.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Adds a drawing of `tool` on top of the others.
    Create {
        /// The tool.
        tool: Tool,
        /// Its anchors (positions: entry, target, stop).
        anchors: Vec<Anchor>,
        /// Its style; the tool's default when `None`.
        style: Option<Style>,
        /// Its settings; the defaults when `None`.
        settings: Option<Settings>,
        /// Its text.
        text: Option<String>,
    },
    /// Drags handle `handle` of drawing `id` to `to`.
    MoveHandle {
        /// The drawing.
        id: ObjectId,
        /// The handle index (see [`geometry::handles`]).
        handle: usize,
        /// Where it is dropped.
        to: Anchor,
    },
    /// Moves drawings by an exact time and price offset.
    Translate {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// Time offset in milliseconds.
        delta_ms: i64,
        /// Exact price offset.
        delta_price: Decimal,
    },
    /// Replaces the style of drawings.
    Restyle {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// The new style.
        style: Style,
    },
    /// Replaces the tool settings of drawings.
    SetSettings {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// The new settings.
        settings: Settings,
    },
    /// Replaces the text of a drawing.
    SetText {
        /// The drawing.
        id: ObjectId,
        /// The new text.
        text: Option<String>,
    },
    /// Locks or unlocks drawings.
    SetLocked {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// Whether they are locked.
        locked: bool,
    },
    /// Shows or hides drawings.
    SetVisible {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// Whether they are shown.
        visible: bool,
    },
    /// Deletes objects (drawings or opaque payloads).
    Delete {
        /// The objects.
        ids: Vec<ObjectId>,
    },
    /// Sets the intervals drawings show on (`None` = every interval);
    /// refused on locked drawings, like a style change.
    SetIntervals {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// The new intervals.
        intervals: Option<Intervals>,
    },
    /// Copies the style, the intervals and (between drawings of the same
    /// tool) the settings of one drawing onto others; text is not copied.
    CopyStyle {
        /// The drawing whose look is copied.
        from: ObjectId,
        /// The drawings that get it.
        to: Vec<ObjectId>,
    },
}

/// Why a command was refused; nothing changed.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum CommandError {
    /// No object has this id.
    #[error("no object {0}")]
    UnknownObject(ObjectId),
    /// The drawing is locked.
    #[error("drawing {0} is locked")]
    Locked(ObjectId),
    /// The object is an opaque payload that cannot be edited.
    #[error("object {0} is read-only")]
    ReadOnly(ObjectId),
    /// The tool is a pointer mode or rejects the anchor count.
    #[error("{tool:?} does not take {count} anchors")]
    Anchors {
        /// The tool.
        tool: Tool,
        /// The anchor count given.
        count: usize,
    },
    /// The drawing has no handle with this index.
    #[error("drawing {0} has no handle {1}")]
    NoHandle(ObjectId, usize),
    /// A time or price left its numeric range.
    #[error("the move overflows a time or price")]
    Overflow,
    /// The style is outside the contract limits.
    #[error("the style is outside the contract limits")]
    InvalidStyle,
    /// The intervals are outside the contract limits.
    #[error("the intervals are outside the contract limits")]
    InvalidIntervals,
    /// The text is longer than the contract allows.
    #[error("the text is longer than {MAX_TEXT_CHARS} characters")]
    TextTooLong,
}

/// One recorded change.
#[derive(Clone, Debug, PartialEq)]
enum Change {
    /// `object` was inserted at `index`.
    Insert {
        /// Position.
        index: usize,
        /// The object.
        object: Object,
    },
    /// `object` was removed from `index`.
    Remove {
        /// Position.
        index: usize,
        /// The object.
        object: Object,
    },
    /// The object at `index` was replaced.
    Replace {
        /// Position.
        index: usize,
        /// The object before.
        before: Object,
        /// The object after.
        after: Object,
    },
}

/// One undo step.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    /// Changes in the order they were applied.
    changes: Vec<Change>,
    /// The gesture it belongs to, if any.
    merge_key: Option<String>,
}

/// What a successful command produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The id of a created drawing.
    pub created: Option<ObjectId>,
    /// Whether anything changed (an edit to the current value does not).
    pub changed: bool,
}

/// The drawings of one instrument.
#[derive(Clone, Debug)]
pub struct Document {
    /// Exact instrument id.
    instrument_id: String,
    /// Objects in stored order (paint order is by z index, then this).
    objects: Vec<Object>,
    /// Selected object ids.
    selection: BTreeSet<ObjectId>,
    /// Undo entries, oldest first.
    undo: Vec<Entry>,
    /// Redo entries, most recently undone last.
    redo: Vec<Entry>,
    /// Most undo entries kept.
    history_limit: usize,
    /// Prefix of generated ids.
    id_prefix: String,
    /// Next generated id number.
    next_id: u64,
    /// Object ids as loaded, to tell whether the order changed.
    loaded: Vec<ObjectId>,
    /// The chart timeframe shown, if set: drawings not shown on it are not
    /// hit or box-selected.
    timeframe: Option<String>,
}

impl PartialEq for Document {
    /// Compares instrument, objects and selection (not history).
    fn eq(&self, other: &Self) -> bool {
        self.instrument_id == other.instrument_id
            && self.objects == other.objects
            && self.selection == other.selection
    }
}

impl Document {
    /// Returns an empty document for `instrument_id` whose new drawings get
    /// ids `<id_prefix><n>` (unique within the document).
    pub fn new(instrument_id: &str, id_prefix: &str) -> Document {
        Document {
            instrument_id: instrument_id.to_owned(),
            objects: Vec::new(),
            selection: BTreeSet::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            history_limit: DEFAULT_HISTORY_LIMIT,
            id_prefix: id_prefix.to_owned(),
            next_id: 1,
            loaded: Vec::new(),
            timeframe: None,
        }
    }

    /// Returns a document of already-read `objects`, making ids unique (a
    /// repeated drawing id is kept as an opaque duplicate under a new
    /// internal id) and recording the load order.
    pub(crate) fn from_objects(
        instrument_id: &str,
        id_prefix: &str,
        objects: Vec<Object>,
    ) -> Document {
        let mut document = Document::new(instrument_id, id_prefix);
        let mut seen = BTreeSet::new();
        for mut object in objects {
            if !seen.insert(object.id().clone()) {
                object = crate::drawing::duplicate(object, |n| {
                    let id = ObjectId(format!("#duplicate-{n}"));
                    (!seen.contains(&id)).then_some(id)
                });
                seen.insert(object.id().clone());
            }
            document.objects.push(object);
        }
        document.loaded = document.objects.iter().map(|o| o.id().clone()).collect();
        document
    }

    /// Reads a stored collection (contract `DrawingCollection`, as the
    /// Terminal keeps under `joseph.drawings.v1.<workspace>.<instrument>`).
    /// Every entry is kept: unreadable ones as opaque objects.
    pub fn from_collection_json(text: &str, id_prefix: &str) -> Result<Document, LoadError> {
        let object = RawObject::parse(text).map_err(|_| LoadError::NotAnObject)?;
        let version: i64 = object
            .read("schema_version")
            .map_err(|_| LoadError::Field("schema_version"))?
            .ok_or(LoadError::Field("schema_version"))?;
        if version > COLLECTION_SCHEMA_VERSION {
            return Err(LoadError::NewerVersion(version));
        }
        let instrument: String = object
            .read("instrument_id")
            .map_err(|_| LoadError::Field("instrument_id"))?
            .ok_or(LoadError::Field("instrument_id"))?;
        let items = match object.get("drawings") {
            Some(items) => raw_array(items.get()).map_err(|_| LoadError::Field("drawings"))?,
            None => Vec::new(),
        };
        Ok(Document::from_objects(
            &instrument,
            id_prefix,
            read_items(&items, &instrument, false, 0),
        ))
    }

    /// Writes the document as a stored collection (contract
    /// `DrawingCollection`, schema 1) for `workspace_id`: every object in
    /// stored order, opaque payloads byte for byte.
    pub fn to_collection_json(&self, workspace_id: &str) -> String {
        let mut object = RawObject::new();
        // Plain strings and integers always serialize.
        let _ = object.set("schema_version", &COLLECTION_SCHEMA_VERSION);
        let _ = object.set("workspace_id", workspace_id);
        let _ = object.set("instrument_id", &self.instrument_id);
        let items: Vec<Box<RawValue>> = self.objects.iter().map(Object::to_raw).collect();
        object.set_raw("drawings", join_array(items.iter().map(|i| i.get())));
        object.to_json()
    }

    /// Returns the stored forms split as a workspace export lists them: the
    /// `drawings` list and the `opaque` list.
    pub fn export_lists(&self) -> (Vec<Box<RawValue>>, Vec<Box<RawValue>>) {
        let mut drawings = Vec::new();
        let mut opaque = Vec::new();
        for object in &self.objects {
            match object {
                Object::Opaque(o) if o.in_opaque_list => opaque.push(object.to_raw()),
                _ => drawings.push(object.to_raw()),
            }
        }
        (drawings, opaque)
    }

    /// Returns whether every object is as loaded, in the loaded order.
    pub fn is_pristine(&self) -> bool {
        self.objects.len() == self.loaded.len()
            && self
                .objects
                .iter()
                .zip(&self.loaded)
                .all(|(object, id)| object.id() == id && !object.is_modified())
    }

    /// Sets how many undo entries are kept (at least one).
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history_limit = limit.max(1);
        let excess = self.undo.len().saturating_sub(self.history_limit);
        self.undo.drain(..excess);
    }

    /// Returns the instrument id.
    pub fn instrument_id(&self) -> &str {
        &self.instrument_id
    }

    /// Returns the objects in stored order.
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    /// Returns the object with `id`.
    pub fn get(&self, id: &ObjectId) -> Option<&Object> {
        self.objects.iter().find(|o| o.id() == id)
    }

    /// Returns the drawing with `id`, when it is editable.
    pub fn drawing(&self, id: &ObjectId) -> Option<&Drawing> {
        self.get(id).and_then(Object::as_drawing)
    }

    /// Sets the chart timeframe the document is shown on (such as `15m`),
    /// or `None` for none in particular. While set, drawings that do not
    /// show on it ([`Drawing::shown_on`]) are skipped by [`Document::hit`],
    /// [`Document::select_in_rect`] and [`Document::shown_paint_order`], and
    /// they leave the selection.
    pub fn set_timeframe(&mut self, timeframe: Option<&str>) {
        self.timeframe = timeframe.map(str::to_owned);
        self.prune_selection();
    }

    /// Returns the chart timeframe set by [`Document::set_timeframe`].
    pub fn timeframe(&self) -> Option<&str> {
        self.timeframe.as_deref()
    }

    /// Returns whether `object` shows on the current timeframe (always,
    /// when none is set, and for opaque payloads).
    fn shown(&self, object: &Object) -> bool {
        match (object, &self.timeframe) {
            (Object::Drawing(d), Some(timeframe)) => d.shown_on(timeframe),
            _ => true,
        }
    }

    /// Returns the objects to paint on the current timeframe, in paint
    /// order: hidden drawings (`visible` false) are included for the
    /// renderer to skip, drawings off the timeframe are not.
    pub fn shown_paint_order(&self) -> Vec<&Object> {
        let mut order = self.paint_order();
        order.retain(|object| self.shown(object));
        order
    }

    /// Returns the objects in paint order: by z index, then stored order.
    pub fn paint_order(&self) -> Vec<&Object> {
        let mut order: Vec<&Object> = self.objects.iter().collect();
        order.sort_by_key(|o| o.z_index());
        order
    }

    /// Returns the selected ids.
    pub fn selection(&self) -> &BTreeSet<ObjectId> {
        &self.selection
    }

    /// Returns the selected ids as a list, for group commands.
    pub fn selected_ids(&self) -> Vec<ObjectId> {
        self.selection.iter().cloned().collect()
    }

    /// Replaces the selection with the ids among `ids` of objects that
    /// exist and show on the current timeframe.
    pub fn select(&mut self, ids: impl IntoIterator<Item = ObjectId>) {
        self.selection = ids
            .into_iter()
            .filter(|id| self.get(id).is_some_and(|o| self.shown(o)))
            .collect();
    }

    /// Adds `id` to the selection (when it exists and shows on the current
    /// timeframe), or removes it when selected.
    pub fn toggle_selected(&mut self, id: &ObjectId) {
        if !self.selection.remove(id) && self.get(id).is_some_and(|o| self.shown(o)) {
            self.selection.insert(id.clone());
        }
    }

    /// Selects the visible drawings with every anchor inside `area` on
    /// `view` (a marquee), adding to the selection when `extend`.
    pub fn select_in_rect(&mut self, view: &Viewport, area: Rect, extend: bool) {
        if !extend {
            self.selection.clear();
        }
        for object in &self.objects {
            if let Object::Drawing(d) = object {
                let inside = d.visible
                    && self.shown(object)
                    && view
                        .points(&d.anchors)
                        .is_some_and(|pts| pts.iter().all(|p| area.contains(*p)));
                if inside {
                    self.selection.insert(d.id.clone());
                }
            }
        }
    }

    /// Returns the topmost visible drawing under `p` and the part hit, with
    /// `context` giving each drawing's study values and tick.
    pub fn hit<'a>(
        &'a self,
        view: &Viewport,
        p: Point,
        tolerance: Tolerance,
        context: impl Fn(&Drawing) -> Context<'a>,
    ) -> Option<(ObjectId, Hit)> {
        self.shown_paint_order()
            .into_iter()
            .rev()
            .find_map(|object| {
                let d = object.as_drawing()?;
                geometry::hit_test(d, view, &context(d), p, tolerance)
                    .map(|hit| (d.id.clone(), hit))
            })
    }

    /// Returns whether there is something to undo.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Returns whether there is something to redo.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Returns a new id unused in the document.
    fn new_id(&mut self) -> ObjectId {
        loop {
            let id = ObjectId(format!("{}{}", self.id_prefix, self.next_id));
            self.next_id += 1;
            if self.get(&id).is_none() {
                return id;
            }
        }
    }

    /// Returns the index of `id`.
    fn index(&self, id: &ObjectId) -> Result<usize, CommandError> {
        self.objects
            .iter()
            .position(|o| o.id() == id)
            .ok_or_else(|| CommandError::UnknownObject(id.clone()))
    }

    /// Returns the index and drawing of `id` for an edit: it must exist, be
    /// editable and, unless `flags_only`, be unlocked.
    fn editable(&self, id: &ObjectId, flags_only: bool) -> Result<(usize, &Drawing), CommandError> {
        let index = self.index(id)?;
        match &self.objects[index] {
            Object::Opaque(_) => Err(CommandError::ReadOnly(id.clone())),
            Object::Drawing(d) if d.locked && !flags_only => Err(CommandError::Locked(id.clone())),
            Object::Drawing(d) => Ok((index, d)),
        }
    }

    /// Builds replacements of the drawings `ids` by `edit`, validating all
    /// of them before any is applied; unchanged drawings are skipped.
    fn edit_each(
        &self,
        ids: &[ObjectId],
        flags_only: bool,
        now_ms: i64,
        mut edit: impl FnMut(&mut Drawing) -> Result<(), CommandError>,
    ) -> Result<Vec<Change>, CommandError> {
        let mut changes = Vec::new();
        let mut seen = BTreeSet::new();
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            let (index, before) = self.editable(id, flags_only)?;
            let mut after = before.clone();
            edit(&mut after)?;
            if after != *before {
                after.updated_at_ms = now_ms;
                changes.push(Change::Replace {
                    index,
                    before: Object::Drawing(Box::new(before.clone())),
                    after: Object::Drawing(Box::new(after)),
                });
            }
        }
        Ok(changes)
    }

    /// Validates and applies `command` at time `now_ms` (UTC epoch ms,
    /// stamped on changed drawings), recording it for undo. Commands with
    /// the same non-`None` `merge_key` in a row form one undo entry.
    pub fn execute(
        &mut self,
        command: Command,
        now_ms: i64,
        merge_key: Option<&str>,
    ) -> Result<Outcome, CommandError> {
        let mut created = None;
        let changes = match command {
            Command::Create {
                tool,
                anchors,
                style,
                settings,
                text,
            } => {
                let count = anchors.len();
                let id = self.new_id();
                let mut drawing =
                    Drawing::new(id.clone(), tool, anchors, &self.instrument_id, now_ms)
                        .ok_or(CommandError::Anchors { tool, count })?;
                if let Some(style) = style {
                    if !style.is_valid() {
                        return Err(CommandError::InvalidStyle);
                    }
                    drawing.style = style;
                }
                drawing.settings = settings.unwrap_or_default();
                check_text(&text)?;
                drawing.text = text;
                drawing.z_index = self
                    .objects
                    .iter()
                    .map(Object::z_index)
                    .max()
                    .map_or(0, |z| z + 1);
                created = Some(id);
                vec![Change::Insert {
                    index: self.objects.len(),
                    object: Object::Drawing(Box::new(drawing)),
                }]
            }
            Command::MoveHandle { id, handle, to } => {
                self.edit_each(std::slice::from_ref(&id), false, now_ms, |d| {
                    d.anchors = geometry::move_handle(d.tool, &d.anchors, handle, to)
                        .ok_or_else(|| CommandError::NoHandle(d.id.clone(), handle))?;
                    Ok(())
                })?
            }
            Command::Translate {
                ids,
                delta_ms,
                delta_price,
            } => self.edit_each(&ids, false, now_ms, |d| {
                d.anchors = d
                    .anchors
                    .iter()
                    .map(|a| {
                        a.translated(delta_ms, delta_price)
                            .filter(|a| a.time_ms >= 0)
                            .ok_or(CommandError::Overflow)
                    })
                    .collect::<Result<_, _>>()?;
                Ok(())
            })?,
            Command::Restyle { ids, style } => {
                if !style.is_valid() {
                    return Err(CommandError::InvalidStyle);
                }
                self.edit_each(&ids, false, now_ms, |d| {
                    d.style = style.clone();
                    Ok(())
                })?
            }
            Command::SetSettings { ids, settings } => self.edit_each(&ids, false, now_ms, |d| {
                d.settings = settings.clone();
                Ok(())
            })?,
            Command::SetText { id, text } => {
                check_text(&text)?;
                self.edit_each(std::slice::from_ref(&id), false, now_ms, |d| {
                    d.text = text.clone();
                    Ok(())
                })?
            }
            Command::SetIntervals { ids, intervals } => {
                if intervals.as_ref().is_some_and(|i| !i.is_valid()) {
                    return Err(CommandError::InvalidIntervals);
                }
                self.edit_each(&ids, false, now_ms, |d| {
                    d.intervals = intervals;
                    Ok(())
                })?
            }
            Command::SetLocked { ids, locked } => self.edit_each(&ids, true, now_ms, |d| {
                d.locked = locked;
                Ok(())
            })?,
            Command::SetVisible { ids, visible } => self.edit_each(&ids, true, now_ms, |d| {
                d.visible = visible;
                Ok(())
            })?,
            Command::CopyStyle { from, to } => {
                let source = match self.get(&from) {
                    Some(Object::Drawing(d)) => d.clone(),
                    Some(Object::Opaque(_)) => return Err(CommandError::ReadOnly(from)),
                    None => return Err(CommandError::UnknownObject(from)),
                };
                self.edit_each(&to, false, now_ms, |d| {
                    d.style = source.style.clone();
                    d.intervals = source.intervals;
                    if d.tool == source.tool {
                        d.settings = source.settings.clone();
                    }
                    Ok(())
                })?
            }
            Command::Delete { ids } => {
                let mut indexes = BTreeSet::new();
                for id in &ids {
                    let index = self.index(id)?;
                    if let Object::Drawing(d) = &self.objects[index]
                        && d.locked
                    {
                        return Err(CommandError::Locked(id.clone()));
                    }
                    indexes.insert(index);
                }
                // Highest index first, so earlier indexes stay valid.
                indexes
                    .into_iter()
                    .rev()
                    .map(|index| Change::Remove {
                        index,
                        object: self.objects[index].clone(),
                    })
                    .collect()
            }
        };
        if changes.is_empty() {
            return Ok(Outcome {
                created,
                changed: false,
            });
        }
        for change in &changes {
            self.apply(change);
        }
        self.record(changes, merge_key);
        self.prune_selection();
        Ok(Outcome {
            created,
            changed: true,
        })
    }

    /// Records applied `changes` as an undo entry, merging into the last
    /// entry when both carry `merge_key`.
    fn record(&mut self, changes: Vec<Change>, merge_key: Option<&str>) {
        self.redo.clear();
        if let (Some(key), Some(last)) = (merge_key, self.undo.last_mut())
            && last.merge_key.as_deref() == Some(key)
        {
            last.changes.extend(changes);
            return;
        }
        self.undo.push(Entry {
            changes,
            merge_key: merge_key.map(str::to_owned),
        });
        let excess = self.undo.len().saturating_sub(self.history_limit);
        self.undo.drain(..excess);
    }

    /// Applies one change.
    fn apply(&mut self, change: &Change) {
        match change {
            Change::Insert { index, object } => self.objects.insert(*index, object.clone()),
            Change::Remove { index, .. } => {
                self.objects.remove(*index);
            }
            Change::Replace { index, after, .. } => self.objects[*index] = after.clone(),
        }
    }

    /// Reverts one change.
    fn revert(&mut self, change: &Change) {
        match change {
            Change::Insert { index, .. } => {
                self.objects.remove(*index);
            }
            Change::Remove { index, object } => self.objects.insert(*index, object.clone()),
            Change::Replace { index, before, .. } => self.objects[*index] = before.clone(),
        }
    }

    /// Drops selected ids that no longer exist or do not show on the
    /// current timeframe.
    fn prune_selection(&mut self) {
        let existing: BTreeSet<&ObjectId> = self
            .objects
            .iter()
            .filter(|object| self.shown(object))
            .map(Object::id)
            .collect();
        self.selection.retain(|id| existing.contains(id));
    }

    /// Undoes the last entry; returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        for change in entry.changes.iter().rev() {
            self.revert(change);
        }
        self.redo.push(entry);
        self.prune_selection();
        true
    }

    /// Redoes the last undone entry; returns whether there was one.
    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        for change in &entry.changes {
            self.apply(change);
        }
        self.undo.push(entry);
        self.prune_selection();
        true
    }
}

/// Checks the contract text limit.
fn check_text(text: &Option<String>) -> Result<(), CommandError> {
    match text {
        Some(text) if text.chars().count() > MAX_TEXT_CHARS => Err(CommandError::TextTooLong),
        _ => Ok(()),
    }
}

/// Reads stored payloads `items` of `instrument_id`; payloads without a
/// usable id get `#opaque-<n>` ids numbered from `first`.
pub(crate) fn read_items(
    items: &[Box<RawValue>],
    instrument_id: &str,
    in_opaque_list: bool,
    first: usize,
) -> Vec<Object> {
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let fallback = ObjectId(format!("#opaque-{}", first + i));
            read_drawing(item, Some(instrument_id), in_opaque_list, fallback)
        })
        .collect()
}

/// Why a stored collection could not be read.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LoadError {
    /// The text is not a JSON object.
    #[error("the collection is not a JSON object")]
    NotAnObject,
    /// A required field is missing or has the wrong type.
    #[error("the collection's {0} is missing or invalid")]
    Field(&'static str),
    /// The collection was written by a newer schema.
    #[error("the collection uses newer schema {0}")]
    NewerVersion(i64),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::Compat;
    use crate::style::{Color, LineStyle};

    /// The instrument of the test documents.
    const INSTRUMENT: &str = "mock:perp:BTCUSD";

    /// Returns an anchor at `time_ms` and the integer `price`.
    fn at(time_ms: i64, price: i64) -> Anchor {
        Anchor::new(time_ms, Decimal::from(price))
    }

    /// Creates a trend line and returns its id.
    fn line(doc: &mut Document, now: i64) -> ObjectId {
        doc.execute(
            Command::Create {
                tool: Tool::TrendLine,
                anchors: vec![at(1_000, 10), at(2_000, 20)],
                style: None,
                settings: None,
                text: None,
            },
            now,
            None,
        )
        .unwrap()
        .created
        .unwrap()
    }

    /// Returns a stored collection with one trend line and one payload of
    /// a newer schema.
    fn stored() -> String {
        r##"{"schema_version":1,"workspace_id":"w","instrument_id":"mock:perp:BTCUSD","drawings":[
            {"schema_version":1,"drawing_id":"a","tool_id":"trendline","tool_version":1,"instrument_id":"mock:perp:BTCUSD","timeframe":null,"anchors":[{"time_ms":1,"price":"1.0"},{"time_ms":2,"price":"2"}],"style":{"color":"#e66fd2","line_width":1,"line_style":"solid"},"text":null,"props":{},"locked":false,"visible":true,"z_index":0,"created_at_ms":1,"updated_at_ms":1},
            {"schema_version":9,"drawing_id":"later","what":"ever"}]}"##
            .to_owned()
    }

    /// Created drawings get stable unique ids and stack on top.
    #[test]
    fn create_assigns_ids_and_order() {
        let mut doc = Document::new(INSTRUMENT, "d-");
        let a = line(&mut doc, 1);
        let b = line(&mut doc, 2);
        assert_eq!((a.as_str(), b.as_str()), ("d-1", "d-2"));
        assert_eq!(doc.drawing(&b).unwrap().z_index, 1);
        doc.undo();
        doc.redo();
        assert_eq!(doc.objects()[1].id(), &b);
        let c = line(&mut doc, 3);
        assert_eq!(c.as_str(), "d-3");
        let bad = doc.execute(
            Command::Create {
                tool: Tool::Measure,
                anchors: vec![at(1, 1), at(2, 2)],
                style: None,
                settings: None,
                text: None,
            },
            4,
            None,
        );
        assert_eq!(
            bad,
            Err(CommandError::Anchors {
                tool: Tool::Measure,
                count: 2
            })
        );
    }

    /// Undo restores the exact previous state, redo the next, and a new
    /// command clears the redo stack.
    #[test]
    fn undo_redo_invariants() {
        let mut doc = Document::from_collection_json(&stored(), "d-").unwrap();
        let a = ObjectId::from("a");
        let snapshots = {
            let mut states = vec![doc.clone()];
            let commands = vec![
                Command::Translate {
                    ids: vec![a.clone()],
                    delta_ms: 60_000,
                    delta_price: Decimal::new(5, 1),
                },
                Command::MoveHandle {
                    id: a.clone(),
                    handle: 1,
                    to: at(9, 9),
                },
                Command::Restyle {
                    ids: vec![a.clone()],
                    style: Style::new(Color::rgb(0x112233), 3),
                },
                Command::SetText {
                    id: a.clone(),
                    text: Some("hi".into()),
                },
                Command::SetLocked {
                    ids: vec![a.clone()],
                    locked: true,
                },
                Command::SetVisible {
                    ids: vec![a.clone()],
                    visible: false,
                },
                Command::SetLocked {
                    ids: vec![a.clone()],
                    locked: false,
                },
                Command::Delete {
                    ids: vec![a.clone(), ObjectId::from("later")],
                },
            ];
            for (i, command) in commands.into_iter().enumerate() {
                assert!(doc.execute(command, 100 + i as i64, None).unwrap().changed);
                states.push(doc.clone());
            }
            states
        };
        let written: Vec<String> = snapshots
            .iter()
            .map(|d| d.to_collection_json("w"))
            .collect();
        for i in (0..snapshots.len() - 1).rev() {
            assert!(doc.undo());
            assert_eq!(doc, snapshots[i], "undo to {i}");
            assert_eq!(doc.to_collection_json("w"), written[i]);
        }
        assert!(!doc.undo());
        assert!(doc.is_pristine());
        for (i, snapshot) in snapshots.iter().enumerate().skip(1) {
            assert!(doc.redo());
            assert_eq!(doc, *snapshot, "redo to {i}");
        }
        assert!(!doc.redo());
        doc.undo();
        line(&mut doc, 500);
        assert!(!doc.can_redo());
    }

    /// Locked drawings refuse content edits and deletion but accept
    /// unlocking and hiding; opaque objects only accept deletion.
    #[test]
    fn locks_and_read_only() {
        let mut doc = Document::from_collection_json(&stored(), "d-").unwrap();
        let (a, later) = (ObjectId::from("a"), ObjectId::from("later"));
        assert_eq!(doc.get(&later).unwrap().compat(), Compat::NewerSchema);
        doc.execute(
            Command::SetLocked {
                ids: vec![a.clone()],
                locked: true,
            },
            1,
            None,
        )
        .unwrap();
        let translate = Command::Translate {
            ids: vec![a.clone()],
            delta_ms: 1,
            delta_price: Decimal::ONE,
        };
        assert_eq!(
            doc.execute(translate, 2, None),
            Err(CommandError::Locked(a.clone()))
        );
        assert_eq!(
            doc.execute(
                Command::Delete {
                    ids: vec![a.clone()]
                },
                2,
                None
            ),
            Err(CommandError::Locked(a.clone()))
        );
        assert!(
            doc.execute(
                Command::SetVisible {
                    ids: vec![a.clone()],
                    visible: false
                },
                3,
                None
            )
            .is_ok()
        );
        assert_eq!(
            doc.execute(
                Command::SetVisible {
                    ids: vec![later.clone()],
                    visible: false
                },
                3,
                None
            ),
            Err(CommandError::ReadOnly(later.clone()))
        );
        let before = doc.clone();
        let group = Command::SetVisible {
            ids: vec![a.clone(), later.clone()],
            visible: true,
        };
        assert!(doc.execute(group, 4, None).is_err());
        assert_eq!(doc, before, "a refused group command changes nothing");
        assert!(
            doc.execute(
                Command::Delete {
                    ids: vec![later.clone()]
                },
                5,
                None
            )
            .is_ok()
        );
        assert!(doc.get(&later).is_none());
        doc.undo();
        assert_eq!(doc.get(&later), before.get(&later));
    }

    /// A drag gesture is one undo entry; a different key starts another.
    #[test]
    fn merges_gestures() {
        let mut doc = Document::new(INSTRUMENT, "d-");
        let id = line(&mut doc, 1);
        for step in 1..=5 {
            let to = at(2_000 + step, 20 + step);
            doc.execute(
                Command::MoveHandle {
                    id: id.clone(),
                    handle: 1,
                    to,
                },
                10 + step,
                Some("drag-1"),
            )
            .unwrap();
        }
        doc.execute(
            Command::MoveHandle {
                id: id.clone(),
                handle: 0,
                to: at(0, 0),
            },
            20,
            Some("drag-2"),
        )
        .unwrap();
        doc.undo();
        assert_eq!(doc.drawing(&id).unwrap().anchors[1], at(2_005, 25));
        doc.undo();
        assert_eq!(doc.drawing(&id).unwrap().anchors[1], at(2_000, 20));
        doc.undo();
        assert!(doc.objects().is_empty());
    }

    /// Group selection, copy style and the history limit.
    #[test]
    fn selection_copy_style_and_limit() {
        let mut doc = Document::new(INSTRUMENT, "d-");
        let a = line(&mut doc, 1);
        let b = line(&mut doc, 2);
        let mut style = Style::new(Color::rgb(0xabcdef), 4);
        style.line_style = LineStyle::Dotted;
        doc.execute(
            Command::Restyle {
                ids: vec![a.clone()],
                style: style.clone(),
            },
            3,
            None,
        )
        .unwrap();
        doc.select([a.clone(), b.clone(), ObjectId::from("ghost")]);
        assert_eq!(doc.selected_ids(), vec![a.clone(), b.clone()]);
        let targets = doc.selected_ids();
        doc.execute(
            Command::CopyStyle {
                from: a.clone(),
                to: targets,
            },
            4,
            None,
        )
        .unwrap();
        assert_eq!(doc.drawing(&b).unwrap().style, style);
        doc.execute(
            Command::Delete {
                ids: vec![b.clone()],
            },
            5,
            None,
        )
        .unwrap();
        assert_eq!(doc.selected_ids(), vec![a.clone()]);
        doc.toggle_selected(&a);
        assert!(doc.selection().is_empty());
        doc.set_history_limit(2);
        let mut undone = 0;
        while doc.undo() {
            undone += 1;
        }
        assert_eq!(undone, 2);
    }

    /// Intervals are set by an undoable command, refused while locked,
    /// copied with the style, and drawings off the current timeframe are
    /// not hit, box-selected or kept selected.
    #[test]
    fn intervals_filter_hits_and_selection() {
        use crate::geom::Rect;
        use crate::transform::{PriceAxis, PriceScaleMode, TimeAxis};
        let mut doc = Document::new(INSTRUMENT, "d-");
        let a = line(&mut doc, 1);
        let b = line(&mut doc, 2);
        let only_hourly = Intervals::only("1h");
        assert_eq!(
            doc.execute(
                Command::SetIntervals {
                    ids: vec![a.clone()],
                    intervals: Some(Intervals {
                        days: crate::intervals::IntervalRange {
                            enabled: true,
                            from: 0,
                            to: 1,
                        },
                        ..Intervals::all()
                    }),
                },
                3,
                None,
            ),
            Err(CommandError::InvalidIntervals)
        );
        doc.execute(
            Command::SetIntervals {
                ids: vec![a.clone()],
                intervals: only_hourly,
            },
            3,
            None,
        )
        .unwrap();
        assert_eq!(doc.drawing(&a).unwrap().intervals, only_hourly);
        assert_eq!(doc.drawing(&a).unwrap().updated_at_ms, 3);

        let time = TimeAxis::linear(0, 1_000, 0.0, 10.0).unwrap();
        let price = PriceAxis::new(0.0, 100.0, 500.0, PriceScaleMode::Linear).unwrap();
        let view = Viewport::new(time, price, 1000.0).unwrap();
        let on_line = view.point(&at(1_500, 15)).unwrap();
        let everything = Rect {
            left: 0.0,
            top: 0.0,
            right: 1000.0,
            bottom: 500.0,
        };
        let hit = |doc: &Document| {
            let context = |_: &Drawing| Context {
                study: None,
                tick: None,
            };
            doc.hit(&view, on_line, Tolerance::default(), context)
                .map(|(id, _)| id)
        };
        // No timeframe set: everything is hit and selected; `b` is on top.
        assert_eq!(hit(&doc), Some(b.clone()));
        doc.select([a.clone(), b.clone()]);
        assert_eq!(doc.selection().len(), 2);

        // On 1h both show; on 1d only `b` does and `a` leaves the selection.
        doc.set_timeframe(Some("1h"));
        assert_eq!(doc.selection().len(), 2);
        doc.set_timeframe(Some("1d"));
        assert_eq!(doc.timeframe(), Some("1d"));
        assert_eq!(doc.selected_ids(), vec![b.clone()]);
        assert_eq!(doc.shown_paint_order().len(), 1);
        assert_eq!(doc.paint_order().len(), 2);
        doc.execute(
            Command::SetVisible {
                ids: vec![b.clone()],
                visible: false,
            },
            4,
            None,
        )
        .unwrap();
        assert_eq!(hit(&doc), None);
        doc.select_in_rect(&view, everything, false);
        assert!(doc.selection().is_empty());
        doc.select([a.clone()]);
        doc.toggle_selected(&a);
        assert!(doc.selection().is_empty());
        doc.undo();
        doc.select_in_rect(&view, everything, false);
        assert_eq!(doc.selected_ids(), vec![b.clone()]);

        // Copying the style copies the intervals; undo restores them.
        doc.set_timeframe(None);
        doc.execute(
            Command::CopyStyle {
                from: a.clone(),
                to: vec![b.clone()],
            },
            5,
            None,
        )
        .unwrap();
        assert_eq!(doc.drawing(&b).unwrap().intervals, only_hourly);
        doc.undo();
        assert_eq!(doc.drawing(&b).unwrap().intervals, None);

        // Locked drawings refuse it; undo clears it.
        doc.execute(
            Command::SetLocked {
                ids: vec![a.clone()],
                locked: true,
            },
            6,
            None,
        )
        .unwrap();
        assert_eq!(
            doc.execute(
                Command::SetIntervals {
                    ids: vec![a.clone()],
                    intervals: None,
                },
                7,
                None,
            ),
            Err(CommandError::Locked(a.clone()))
        );
        doc.undo();
        doc.undo();
        doc.undo();
        assert_eq!(doc.drawing(&a).unwrap().intervals, None);
    }

    /// The collection round-trips byte for byte while unchanged.
    #[test]
    fn collection_round_trip() {
        let doc = Document::from_collection_json(&stored(), "d-").unwrap();
        let written = doc.to_collection_json("w");
        let again = Document::from_collection_json(&written, "d-").unwrap();
        assert_eq!(again, doc);
        assert_eq!(again.to_collection_json("w"), written);
        assert!(written.contains(r#"{"schema_version":9,"drawing_id":"later","what":"ever"}"#));
        assert_eq!(
            Document::from_collection_json(r#"{"schema_version":2,"instrument_id":"x"}"#, "d-"),
            Err(LoadError::NewerVersion(2))
        );
    }
}
