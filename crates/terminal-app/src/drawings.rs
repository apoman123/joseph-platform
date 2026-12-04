// SPDX-License-Identifier: AGPL-3.0-only
//! Pointer interactions with `joseph-drawing-core` drawings: placing a
//! drawing with its tool's placement, selecting, dragging handles and
//! bodies, the eraser, the measure and zoom boxes, delete and undo/redo.
//!
//! Every change goes through [`Document::execute`], so the document's
//! history is the undo stack; one pointer gesture is one undo entry.

use joseph_drawing_core::geometry::{self, Primitive};
use joseph_drawing_core::{
    Anchor, Command, Context, Document, Drawing, Hit, ObjectId, Placement, Point, PriceRounding,
    Style, Tolerance, Tool, Viewport,
};
use std::collections::BTreeMap;

/// Pixels the pointer must travel for a press to count as a drag.
const DRAG_SLOP_PX: f64 = 4.0;
/// Pixels between sampled points of a freehand stroke.
const FREEHAND_STEP_PX: f64 = 3.0;
/// Bars between a position's entry and its right edge when placed.
const POSITION_BARS: f64 = 20.0;

/// What a pointer event did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerResult {
    /// Nothing here; the chart may pan instead.
    Ignored,
    /// The drawings used the event; repaint.
    Handled,
    /// The zoom box asks to show the times `from_ms` to `to_ms`.
    ZoomTo {
        /// Left time.
        from_ms: f64,
        /// Right time.
        to_ms: f64,
    },
}

/// A drag in progress.
#[derive(Clone, Debug, PartialEq)]
enum Drag {
    /// Moving handle `handle` of drawing `id`.
    Handle {
        /// The drawing.
        id: ObjectId,
        /// The handle index.
        handle: usize,
    },
    /// Moving the selected drawings; `last` is the anchor under the pointer
    /// at the previous move.
    Body {
        /// The drawings.
        ids: Vec<ObjectId>,
        /// Previous pointer anchor.
        last: Anchor,
    },
    /// Sampling a freehand stroke into the pending anchors.
    Freehand,
    /// Measuring or zooming from a pixel point.
    Box {
        /// Where the press started.
        from: Point,
    },
}

/// One drawing to paint.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneItem {
    /// Primitives from `joseph_drawing_core::geometry`.
    pub primitives: Vec<Primitive>,
    /// The drawing's style.
    pub style: Style,
    /// Handle positions when selected.
    pub handles: Vec<Point>,
    /// Whether it is the drawing being placed.
    pub preview: bool,
}

/// The drawings of every instrument and the pointer state of the chart.
#[derive(Debug)]
pub struct DrawingSession {
    /// Documents by instrument ID.
    documents: BTreeMap<String, Document>,
    /// The instrument on the chart.
    current: String,
    /// The tool in use; `None` is the cursor.
    tool: Option<Tool>,
    /// Anchors placed so far by the active tool.
    pending: Vec<Anchor>,
    /// Anchor under the pointer while placing.
    hover: Option<Anchor>,
    /// Where the current press started.
    down_at: Option<Point>,
    /// The drag in progress.
    drag: Option<Drag>,
    /// Pointer position of a box drag.
    box_to: Option<Point>,
    /// Gesture counter for undo merge keys.
    gesture: u64,
    /// Whether drawings are hidden from view.
    pub hidden: bool,
}

impl Default for DrawingSession {
    /// Returns a session with no drawings.
    fn default() -> Self {
        DrawingSession::new("")
    }
}

impl DrawingSession {
    /// Returns a session showing the drawings of `instrument_id`.
    pub fn new(instrument_id: &str) -> DrawingSession {
        let mut documents = BTreeMap::new();
        documents.insert(instrument_id.to_string(), Document::new(instrument_id, "d"));
        DrawingSession {
            documents,
            current: instrument_id.to_string(),
            tool: None,
            pending: Vec::new(),
            hover: None,
            down_at: None,
            drag: None,
            box_to: None,
            gesture: 0,
            hidden: false,
        }
    }

    /// Shows the drawings of `instrument_id`, cancelling any placement.
    pub fn set_instrument(&mut self, instrument_id: &str) {
        self.cancel_placement();
        if self.current != instrument_id {
            self.current = instrument_id.to_string();
            self.documents
                .entry(instrument_id.to_string())
                .or_insert_with(|| Document::new(instrument_id, "d"));
        }
    }

    /// Returns the current instrument's document.
    pub fn document(&self) -> &Document {
        self.documents
            .get(&self.current)
            .expect("the current instrument always has a document")
    }

    /// Returns the current instrument's document for changes.
    fn document_mut(&mut self) -> &mut Document {
        self.documents
            .entry(self.current.clone())
            .or_insert_with_key(|id| Document::new(id, "d"))
    }

    /// Returns the tool in use, `None` for the cursor.
    pub fn tool(&self) -> Option<Tool> {
        self.tool
    }

    /// Picks `tool` (`None` or a repeated pick returns to the cursor) and
    /// drops a placement in progress.
    pub fn select_tool(&mut self, tool: Option<Tool>) {
        self.cancel_placement();
        self.tool = if tool == self.tool { None } else { tool };
    }

    /// Drops the anchors placed so far and any drag.
    fn cancel_placement(&mut self) {
        self.pending.clear();
        self.hover = None;
        self.drag = None;
        self.box_to = None;
        self.down_at = None;
    }

    /// Handles Esc: cancels a placement, else leaves the tool, else clears
    /// the selection. Returns whether anything changed.
    pub fn cancel(&mut self) -> bool {
        if !self.pending.is_empty() || self.drag.is_some() {
            self.cancel_placement();
            true
        } else if self.tool.is_some() {
            self.tool = None;
            true
        } else if !self.document().selection().is_empty() {
            self.document_mut().select([]);
            true
        } else {
            false
        }
    }

    /// Returns the anchor under `p` on `view`, snapped to a bar slot.
    fn anchor(view: &Viewport, p: Point) -> Option<Anchor> {
        view.anchor(p, true, PriceRounding::default())
    }

    /// Returns a merge key for the current gesture.
    fn merge_key(&self) -> String {
        format!("gesture-{}", self.gesture)
    }

    /// Creates a drawing of `tool` with `anchors` at `now_ms`, selects it and
    /// returns to the cursor. Returns whether it was created.
    fn create(&mut self, tool: Tool, anchors: Vec<Anchor>, now_ms: i64) -> bool {
        self.cancel_placement();
        self.tool = None;
        let text = tool.is_text().then(|| "Text".to_string());
        let command = Command::Create {
            tool,
            anchors,
            style: None,
            settings: None,
            text,
        };
        match self.document_mut().execute(command, now_ms, None) {
            Ok(outcome) => {
                if let Some(id) = outcome.created {
                    self.document_mut().select([id]);
                }
                true
            }
            Err(_) => false,
        }
    }

    /// Handles a press at `p` on `view` at time `now_ms`.
    pub fn pointer_down(&mut self, view: &Viewport, p: Point, now_ms: i64) -> PointerResult {
        self.gesture += 1;
        self.down_at = Some(p);
        let Some(tool) = self.tool else {
            return self.press_cursor(view, p);
        };
        if tool == Tool::Eraser {
            let hit = self
                .document()
                .hit(view, p, Tolerance::default(), |_| Context::default());
            if let Some((id, _)) = hit {
                let _ =
                    self.document_mut()
                        .execute(Command::Delete { ids: vec![id] }, now_ms, None);
            }
            return PointerResult::Handled;
        }
        match tool.placement() {
            Placement::None => PointerResult::Ignored,
            Placement::Drag => {
                self.drag = Some(Drag::Box { from: p });
                self.box_to = Some(p);
                PointerResult::Handled
            }
            _ => {
                let Some(anchor) = Self::anchor(view, p) else {
                    return PointerResult::Ignored;
                };
                self.place(view, tool, anchor, p, now_ms);
                PointerResult::Handled
            }
        }
    }

    /// Handles a press with the cursor: grabs a handle or body, or clears
    /// the selection and lets the chart pan.
    fn press_cursor(&mut self, view: &Viewport, p: Point) -> PointerResult {
        if self.hidden {
            return PointerResult::Ignored;
        }
        let hit = self
            .document()
            .hit(view, p, Tolerance::default(), |_| Context::default());
        match hit {
            Some((id, Hit::Handle(handle))) => {
                self.document_mut().select([id.clone()]);
                self.drag = Some(Drag::Handle { id, handle });
                PointerResult::Handled
            }
            Some((id, Hit::Body)) => {
                if !self.document().selection().contains(&id) {
                    self.document_mut().select([id]);
                }
                let Some(last) = Self::anchor(view, p) else {
                    return PointerResult::Handled;
                };
                self.drag = Some(Drag::Body {
                    ids: self.document().selected_ids(),
                    last,
                });
                PointerResult::Handled
            }
            None => {
                self.document_mut().select([]);
                PointerResult::Ignored
            }
        }
    }

    /// Adds `anchor` (pixel `p`) to the placement of `tool`, finishing the
    /// drawing when its placement is complete.
    fn place(&mut self, view: &Viewport, tool: Tool, anchor: Anchor, p: Point, now_ms: i64) {
        match tool.placement() {
            Placement::Clicks(1) if matches!(tool, Tool::LongPosition | Tool::ShortPosition) => {
                let sign = if tool == Tool::LongPosition {
                    1.0
                } else {
                    -1.0
                };
                let right = p.x + POSITION_BARS * view.time.bar_spacing();
                let target = Self::anchor(view, Point::new(right, p.y - sign * 60.0));
                let stop = Self::anchor(view, Point::new(right, p.y + sign * 40.0));
                if let (Some(target), Some(stop)) = (target, stop) {
                    self.create(tool, vec![anchor, target, stop], now_ms);
                }
            }
            Placement::Clicks(n) => {
                self.pending.push(anchor);
                if self.pending.len() >= usize::from(n) {
                    let anchors = std::mem::take(&mut self.pending);
                    self.create(tool, anchors, now_ms);
                }
            }
            Placement::MultiClick { max, .. } => {
                self.pending.push(anchor);
                if self.pending.len() >= usize::from(max) {
                    let anchors = std::mem::take(&mut self.pending);
                    self.create(tool, anchors, now_ms);
                }
            }
            Placement::Freehand { .. } => {
                self.pending = vec![anchor];
                self.drag = Some(Drag::Freehand);
            }
            Placement::None | Placement::Drag => {}
        }
    }

    /// Handles a pointer move to `p` on `view` at `now_ms`. Returns whether
    /// to repaint.
    pub fn pointer_move(&mut self, view: &Viewport, p: Point, now_ms: i64) -> bool {
        let key = self.merge_key();
        match self.drag.clone() {
            Some(Drag::Handle { id, handle }) => {
                let Some(to) = Self::anchor(view, p) else {
                    return false;
                };
                let command = Command::MoveHandle { id, handle, to };
                self.document_mut()
                    .execute(command, now_ms, Some(&key))
                    .is_ok_and(|outcome| outcome.changed)
            }
            Some(Drag::Body { ids, last }) => {
                let Some(at) = Self::anchor(view, p) else {
                    return false;
                };
                let (delta_ms, delta_price) = (at.time_ms - last.time_ms, at.price - last.price);
                if delta_ms == 0 && delta_price.is_zero() {
                    return false;
                }
                let command = Command::Translate {
                    ids: ids.clone(),
                    delta_ms,
                    delta_price,
                };
                let moved = self
                    .document_mut()
                    .execute(command, now_ms, Some(&key))
                    .is_ok();
                if moved {
                    self.drag = Some(Drag::Body { ids, last: at });
                }
                moved
            }
            Some(Drag::Freehand) => {
                let Some(tool) = self.tool else {
                    return false;
                };
                let far_enough = self
                    .pending
                    .last()
                    .and_then(|last| view.point(last))
                    .is_none_or(|last| last.distance(p) >= FREEHAND_STEP_PX);
                let room = self.pending.len() < tool.anchor_range().1;
                match Self::anchor(view, p) {
                    Some(anchor) if far_enough && room => {
                        self.pending.push(anchor);
                        true
                    }
                    _ => false,
                }
            }
            Some(Drag::Box { .. }) => {
                self.box_to = Some(p);
                true
            }
            None => {
                if self.tool.is_some_and(Tool::is_drawing) {
                    self.hover = Self::anchor(view, p);
                    return true;
                }
                false
            }
        }
    }

    /// Handles a release at `p` on `view` at `now_ms`.
    pub fn pointer_up(&mut self, view: &Viewport, p: Point, now_ms: i64) -> PointerResult {
        let dragged = self
            .down_at
            .take()
            .is_some_and(|down| down.distance(p) > DRAG_SLOP_PX);
        match self.drag.take() {
            Some(Drag::Freehand) => {
                if let Some(tool) = self.tool {
                    let anchors = std::mem::take(&mut self.pending);
                    if !self.create(tool, anchors, now_ms) {
                        self.tool = Some(tool);
                    }
                }
                PointerResult::Handled
            }
            Some(Drag::Box { from }) => {
                self.box_to = None;
                if self.tool == Some(Tool::Zoom) && dragged {
                    self.tool = None;
                    let time = |x: f64| view.time.time(view.time.index_at(x)) as f64;
                    return PointerResult::ZoomTo {
                        from_ms: time(from.x.min(p.x)),
                        to_ms: time(from.x.max(p.x)),
                    };
                }
                PointerResult::Handled
            }
            Some(_) => PointerResult::Handled,
            None => {
                // A two-click tool can also be dragged out in one gesture.
                if let Some(tool) = self.tool
                    && dragged
                    && tool.placement() == Placement::Clicks(2)
                    && self.pending.len() == 1
                    && let Some(anchor) = Self::anchor(view, p)
                {
                    self.place(view, tool, anchor, p, now_ms);
                    return PointerResult::Handled;
                }
                PointerResult::Ignored
            }
        }
    }

    /// Finishes a multi-click placement on a double-click at `now_ms`; the
    /// double-click's second press repeats the last anchor, which is dropped.
    pub fn double_click(&mut self, now_ms: i64) -> bool {
        let Some(tool) = self.tool else {
            return false;
        };
        let Placement::MultiClick { min, .. } = tool.placement() else {
            return false;
        };
        let n = self.pending.len();
        if n >= 2 && self.pending[n - 1] == self.pending[n - 2] {
            self.pending.pop();
        }
        if self.pending.len() < usize::from(min) {
            return false;
        }
        let anchors = std::mem::take(&mut self.pending);
        self.create(tool, anchors, now_ms)
    }

    /// Deletes the selected drawings at `now_ms`. Returns whether any were.
    pub fn delete_selected(&mut self, now_ms: i64) -> bool {
        let ids = self.document().selected_ids();
        if ids.is_empty() {
            return false;
        }
        self.document_mut()
            .execute(Command::Delete { ids }, now_ms, None)
            .is_ok_and(|outcome| outcome.changed)
    }

    /// Undoes the last change. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        self.cancel_placement();
        self.document_mut().undo()
    }

    /// Redoes the last undone change. Returns whether there was one.
    pub fn redo(&mut self) -> bool {
        self.cancel_placement();
        self.document_mut().redo()
    }

    /// Returns the measure or zoom box in pixels while one is dragged.
    pub fn box_drag(&self) -> Option<(Point, Point, Tool)> {
        match (&self.drag, self.box_to, self.tool) {
            (Some(Drag::Box { from }), Some(to), Some(tool)) => Some((*from, to, tool)),
            _ => None,
        }
    }

    /// Returns the anchors of the placement in progress, with the hover
    /// anchor last.
    pub fn pending(&self) -> Vec<Anchor> {
        let mut anchors = self.pending.clone();
        if !anchors.is_empty() && !matches!(self.drag, Some(Drag::Freehand)) {
            anchors.extend(self.hover);
        }
        anchors
    }

    /// Returns what to paint on `view`: every visible drawing in paint order
    /// (unless hidden), with handles on the selected ones, then the drawing
    /// being placed.
    pub fn scene(&self, view: &Viewport) -> Vec<SceneItem> {
        let mut items = Vec::new();
        let ctx = Context::default();
        let document = self.document();
        if !self.hidden {
            for object in document.paint_order() {
                let Some(drawing) = object.as_drawing() else {
                    continue;
                };
                let Some(shape) = geometry::geometry(drawing, view, &ctx) else {
                    continue;
                };
                let handles = if document.selection().contains(&drawing.id) {
                    geometry::handles(drawing, view, &ctx)
                        .into_iter()
                        .map(|h| h.at)
                        .collect()
                } else {
                    Vec::new()
                };
                items.push(SceneItem {
                    primitives: shape.primitives,
                    style: drawing.style.clone(),
                    handles,
                    preview: false,
                });
            }
        }
        if let Some(tool) = self.tool {
            let anchors = self.pending();
            let preview = Drawing::new(
                ObjectId::from("preview"),
                tool,
                anchors.clone(),
                &self.current,
                0,
            )
            .and_then(|d| {
                let shape = geometry::geometry(&d, view, &ctx)?;
                Some(SceneItem {
                    primitives: shape.primitives,
                    style: d.style,
                    handles: Vec::new(),
                    preview: true,
                })
            })
            .or_else(|| {
                let points = view.points(&anchors)?;
                (points.len() >= 2).then(|| SceneItem {
                    primitives: vec![Primitive::Polyline {
                        points: points.clone(),
                        closed: false,
                        role: geometry::Role::Guide,
                    }],
                    style: Style::default_for(tool),
                    handles: points,
                    preview: true,
                })
            });
            items.extend(preview);
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_drawing_core::{PriceAxis, PriceScaleMode, TimeAxis};

    /// Returns a 500×100 view: 10 px per one-minute bar, prices 0 to 100.
    fn view() -> Viewport {
        let time = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let price = PriceAxis::new(0.0, 100.0, 100.0, PriceScaleMode::Linear).unwrap();
        Viewport::new(time, price, 500.0).unwrap()
    }

    /// Returns a point.
    fn at(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    /// Clicks at `p`.
    fn click(session: &mut DrawingSession, p: Point) -> PointerResult {
        let result = session.pointer_down(&view(), p, 1);
        session.pointer_up(&view(), p, 1);
        result
    }

    /// Returns the only drawing.
    fn only(session: &DrawingSession) -> Drawing {
        let objects = session.document().objects();
        assert_eq!(objects.len(), 1);
        objects[0].as_drawing().unwrap().clone()
    }

    /// Two clicks place a trend line on bar slots and select it.
    #[test]
    fn places_trend_line_by_clicks() {
        let mut session = DrawingSession::new("binance:spot:BTCUSDT");
        session.select_tool(Some(Tool::TrendLine));
        assert_eq!(click(&mut session, at(100.0, 50.0)), PointerResult::Handled);
        session.pointer_move(&view(), at(204.0, 20.0), 2);
        let scene = session.scene(&view());
        assert!(scene.last().unwrap().preview);
        click(&mut session, at(204.0, 20.0));
        let line = only(&session);
        assert_eq!(line.tool, Tool::TrendLine);
        assert_eq!(line.anchors[0].time_ms, 600_000);
        assert_eq!(line.anchors[1].time_ms, 1_200_000);
        assert_eq!(line.anchors[1].price.to_string(), "80");
        assert_eq!(session.tool(), None);
        assert_eq!(session.document().selected_ids(), vec![line.id.clone()]);
        assert!(!session.scene(&view())[0].handles.is_empty());
    }

    /// A two-click tool can be dragged out in one gesture.
    #[test]
    fn places_by_dragging() {
        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::Rectangle));
        session.pointer_down(&view(), at(100.0, 50.0), 1);
        session.pointer_move(&view(), at(150.0, 30.0), 1);
        session.pointer_up(&view(), at(200.0, 30.0), 1);
        assert_eq!(only(&session).anchors.len(), 2);
    }

    /// Handles and bodies drag as one undo step each; undo and redo work.
    #[test]
    fn moves_handles_and_bodies_with_undo() {
        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::TrendLine));
        click(&mut session, at(100.0, 50.0));
        click(&mut session, at(200.0, 50.0));
        session.pointer_down(&view(), at(200.0, 50.0), 2);
        session.pointer_move(&view(), at(250.0, 40.0), 2);
        session.pointer_move(&view(), at(300.0, 30.0), 2);
        session.pointer_up(&view(), at(300.0, 30.0), 2);
        assert_eq!(only(&session).anchors[1].time_ms, 1_800_000);
        assert!(session.undo());
        assert_eq!(only(&session).anchors[1].time_ms, 1_200_000);
        assert!(session.redo());
        assert_eq!(only(&session).anchors[1].time_ms, 1_800_000);

        session.pointer_down(&view(), at(150.0, 45.0), 3);
        session.pointer_move(&view(), at(170.0, 35.0), 3);
        session.pointer_up(&view(), at(170.0, 35.0), 3);
        let moved = only(&session);
        assert_eq!(moved.anchors[0].time_ms, 600_000 + 120_000);
        assert_eq!(moved.anchors[0].price.to_string(), "60");
        assert!(session.undo());
        assert_eq!(only(&session).anchors[0].time_ms, 600_000);
    }

    /// Pressing empty space clears the selection and lets the chart pan;
    /// delete removes the selection; Esc steps back.
    #[test]
    fn selection_delete_and_cancel() {
        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::HorizontalLine));
        click(&mut session, at(100.0, 50.0));
        assert_eq!(session.document().selected_ids().len(), 1);
        assert_eq!(
            session.pointer_down(&view(), at(100.0, 90.0), 2),
            PointerResult::Ignored
        );
        assert!(session.document().selected_ids().is_empty());
        assert!(!session.delete_selected(3));
        click(&mut session, at(400.0, 50.0));
        assert!(session.delete_selected(3));
        assert!(session.document().objects().is_empty());
        assert!(session.undo());
        assert_eq!(session.document().objects().len(), 1);

        session.select_tool(Some(Tool::TrendLine));
        click(&mut session, at(10.0, 10.0));
        assert!(session.cancel());
        assert_eq!(session.tool(), Some(Tool::TrendLine));
        assert!(session.cancel());
        assert_eq!(session.tool(), None);
        session.document_mut().select([ObjectId::from("d1")]);
        assert!(session.cancel());
        assert!(!session.cancel());
    }

    /// Freehand strokes sample while held; paths finish on double-click.
    #[test]
    fn freehand_and_multi_click() {
        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::Brush));
        session.pointer_down(&view(), at(10.0, 10.0), 1);
        for x in 1..20 {
            session.pointer_move(
                &view(),
                at(10.0 + f64::from(x) * 10.0, 10.0 + f64::from(x)),
                1,
            );
        }
        session.pointer_up(&view(), at(200.0, 30.0), 1);
        assert!(only(&session).anchors.len() >= 10);

        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::Path));
        click(&mut session, at(10.0, 10.0));
        click(&mut session, at(100.0, 40.0));
        click(&mut session, at(200.0, 20.0));
        click(&mut session, at(200.0, 20.0));
        assert!(session.double_click(1));
        assert_eq!(only(&session).anchors.len(), 3);
    }

    /// The eraser deletes what it touches; positions place three anchors;
    /// the zoom box reports its time range; a new instrument has its own
    /// document.
    #[test]
    fn eraser_positions_zoom_and_instruments() {
        let mut session = DrawingSession::new("x");
        session.select_tool(Some(Tool::LongPosition));
        click(&mut session, at(100.0, 50.0));
        assert_eq!(only(&session).anchors.len(), 3);
        session.select_tool(Some(Tool::Eraser));
        click(&mut session, at(100.0, 50.0));
        assert!(session.document().objects().is_empty());

        session.select_tool(Some(Tool::Zoom));
        session.pointer_down(&view(), at(100.0, 50.0), 1);
        session.pointer_move(&view(), at(300.0, 50.0), 1);
        assert!(session.box_drag().is_some());
        assert_eq!(
            session.pointer_up(&view(), at(300.0, 50.0), 1),
            PointerResult::ZoomTo {
                from_ms: 600_000.0,
                to_ms: 1_800_000.0
            }
        );

        session.select_tool(Some(Tool::VerticalLine));
        click(&mut session, at(100.0, 50.0));
        session.set_instrument("y");
        assert!(session.document().objects().is_empty());
        session.set_instrument("x");
        assert_eq!(session.document().objects().len(), 1);
        session.hidden = true;
        assert!(session.scene(&view()).is_empty());
    }
}
