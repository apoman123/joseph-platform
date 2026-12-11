/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview `DrawingController`: binds surface pointer events to tool
 * plugins, the command store and rendering.
 *
 * Creation supports press-drag-release and click-per-anchor. Editing drags
 * bodies or individual handles; a whole drag gesture is one undo entry.
 * Drawings whose tool is missing are rendered as an "unsupported drawing"
 * placeholder and are never deleted implicitly.
 *
 * Pointer positions, slop and hit distances are CSS pixels relative to the
 * plot; anchors are converted to time/price (`anchorFromPoint`) as soon as a
 * pointer event arrives, so drafts and drags survive zoom and scroll.
 *
 * Besides tools, three pointer modes create no drawing (as in OpenTern's
 * `chart/drawing_ui.rs`): the eraser deletes each drawing clicked and stays
 * armed; the measure shows the change, bars, time and volume between a
 * press and a release (or two clicks) until the next press, which also
 * disarms it; the zoom shows the time range dragged (at least two bars) and
 * disarms. Shift with the pointer on an empty spot measures too.
 */

import {
  type BarCalendar,
  Decimal,
  type DrawingAnchor,
  type DrawingDocument,
  type InstrumentId,
  type Timeframe,
} from '@joseph/contracts';
import {
  anchorFromPoint,
  anchorPoints,
  appliesToTimeframe,
  createDrawing,
  translateDrawing,
} from './document';
import {MOUSE_TOLERANCE_PX, decimate, distance, type Point} from './geometry';
import {
  measureLines,
  measureStats,
  paintMeasure,
  type MeasureStats,
} from './measure';
import type {DrawingSeriesState} from './series';
import {magnetSnap} from './snapping';
import {createCommand, type DrawingStore} from './store';
import type {
  Disposer,
  DrawingSurface,
  PixelTransform,
  SnapBar,
  SurfacePointerEvent,
} from './surface';
import {
  MAX_ANCHORS,
  type RenderState,
  type ToolPalette,
  type ToolPlugin,
  type ToolRegistry,
} from './tool';

/** Movement in CSS pixels that turns a press into a drag. */
const DRAG_SLOP_PX = 4;
/** Minimum spacing in CSS pixels between recorded freehand points. */
const FREEHAND_STEP_PX = 3;
/**
 * Distance in CSS pixels from the last vertex within which another click
 * finishes a multi-click drawing (a double-click).
 */
const FINISH_CLICK_PX = 6;

/** Pointer mode that deletes the drawing clicked. */
export const ERASER_MODE = 'eraser';

/** Pointer mode that measures between two points without saving. */
export const MEASURE_MODE = 'measure';

/** Pointer mode that zooms the chart to a dragged time range. */
export const ZOOM_MODE = 'zoom';

/** Pointer modes: ids `setTool` arms without a tool plugin. */
export const POINTER_MODES: readonly string[] = [
  ERASER_MODE,
  MEASURE_MODE,
  ZOOM_MODE,
];

/** Fewest bars a zoom range spans. */
const MIN_ZOOM_BARS = 2;

/**
 * Returns whether an id names a pointer mode rather than a tool.
 * @param id Tool id or pointer mode, or null for the pointer.
 * @return True for the eraser, measure and zoom modes.
 */
export function isPointerMode(id: string | null): boolean {
  return id !== null && POINTER_MODES.includes(id);
}

/** A time range chosen with the zoom pointer mode. */
export interface ZoomRange {
  /** Range start (UTC epoch ms). */
  fromMs: number;
  /** Range end (UTC epoch ms), after the start. */
  toMs: number;
}

/** A quick measure on the chart. */
interface Measure {
  /** Where it starts. */
  a: DrawingAnchor;
  /** Where it ends (follows the pointer until done). */
  b: DrawingAnchor;
  /** Whether the second point is placed. */
  done: boolean;
  /** Press position in CSS pixels (a drag ends it on release). */
  pressPoint: Point;
  /** Whether the Measure mode made it (clearing it then disarms). */
  fromMode: boolean;
}

/** Environment the controller reads on every gesture. */
export interface DrawingControllerOptions {
  /** Instrument shown on the chart. */
  instrumentId: () => InstrumentId;
  /** Timeframe shown on the chart. */
  timeframe: () => Timeframe;
  /** Tick size (decimal string) anchor prices round to, or null for none. */
  tickSize: () => string | null;
  /** Bars for magnet snapping, sorted by start time. */
  bars: () => readonly SnapBar[];
  /** Bar duration in milliseconds. */
  durationMs: () => number;
  /**
   * Session calendar of the instrument (bar counts and widths in session
   * bars); UTC bars when absent.
   */
  calendar?: () => BarCalendar;
  /** Whether magnet snapping is on (Ctrl/Meta inverts it per gesture). */
  magnet: () => boolean;
  /** Theme palette. */
  palette: () => ToolPalette;
  /** Clock in epoch ms (document timestamps). */
  now: () => number;
  /** Returns a fresh drawing id. */
  newId: () => string;
  /** Called when the armed tool changes (null = pointer). */
  onToolChange?: (toolId: string | null) => void;
  /**
   * Called with the range chosen by the zoom pointer mode; the host shows
   * it (`setVisibleRange`).
   */
  onZoom?: (range: ZoomRange) => void;
  /** Called whenever the quick measure changes (null when it goes). */
  onMeasure?: (stats: MeasureStats | null) => void;
  /** Called when the selection changes. */
  onSelectionChange?: (drawingId: string | null) => void;
  /** Whether the armed tool stays armed after a drawing (default false). */
  stickyTools?: () => boolean;
  /**
   * Engine series of a drawing (engine-backed tools), usually from a
   * `DrawingSeriesSync`.
   */
  series?: (doc: DrawingDocument) => DrawingSeriesState | null;
}

/** In-progress creation. */
interface Draft {
  /** Tool id. */
  toolId: string;
  /**
   * Anchors so far; except in freehand mode the last one is a floating
   * copy that follows the pointer.
   */
  anchors: DrawingAnchor[];
  /** Anchors confirmed so far. */
  placed: number;
  /** Where the latest press started, in CSS pixels. */
  pressPoint: Point;
  /** Creation mode of the tool. */
  mode: 'anchors' | 'multi-click' | 'freehand';
  /**
   * Last recorded pointer position in CSS pixels (freehand spacing and
   * multi-click double-click detection).
   */
  lastPoint: Point;
}

/** In-progress edit drag. */
interface EditDrag {
  /** Drawing id. */
  id: string;
  /**
   * Handle index (the anchor index, unless the tool's `moveHandle` maps
   * it), or null for body moves.
   */
  handleIndex: number | null;
  /** Anchor under the pointer at press time. */
  origin: DrawingAnchor;
  /**
   * Document at press time; every move is computed from it, so rounding
   * never accumulates over a drag.
   */
  original: DrawingDocument;
  /** Merge key shared by every update of this drag (one undo entry). */
  gesture: string;
  /** Whether the pointer moved beyond the slop. */
  moved: boolean;
  /** Press position in CSS pixels. */
  pressPoint: Point;
}

/** Drawing interaction controller for one chart surface. */
export class DrawingController {
  private toolId: string | null = null;
  private selectedId: string | null = null;
  private draft: Draft | null = null;
  private edit: EditDrag | null = null;
  private measure: Measure | null = null;
  private zoom: {from: Point; to: Point} | null = null;
  private gestureSeq = 0;
  private readonly disposers: Disposer[] = [];

  /**
   * Creates and attaches the controller.
   * @param surface Chart surface.
   * @param store Drawing store for the current instrument.
   * @param tools Tool registry.
   * @param options Environment accessors.
   */
  constructor(
    private readonly surface: DrawingSurface,
    private readonly store: DrawingStore,
    private readonly tools: ToolRegistry,
    private readonly options: DrawingControllerOptions
  ) {
    this.disposers.push(
      surface.on('pointerDown', event => void this.onPointerDown(event)),
      surface.on('pointerMove', event => void this.onPointerMove(event)),
      surface.on('pointerUp', event => void this.onPointerUp(event)),
      surface.addCanvasLayer({
        id: 'drawings',
        zIndex: 100,
        draw: (ctx, transform) => void this.render(ctx, transform),
      }),
      store.subscribe(() => void surface.invalidate()),
      tools.subscribe(() => void surface.invalidate())
    );
  }

  /**
   * Returns the armed tool id.
   * @return Tool id, or null when the pointer (select/edit) is active.
   */
  get activeTool(): string | null {
    return this.toolId;
  }

  /**
   * Returns the selected drawing id.
   * @return Drawing id, or null when nothing is selected.
   */
  get selection(): string | null {
    return this.selectedId;
  }

  /**
   * Arms a tool or pointer mode (or the pointer with null), dropping any
   * draft, measure or zoom box. Chart pan and zoom are off while one is
   * armed. Unknown ids are ignored.
   * @param toolId Tool id, pointer mode, or null for the pointer.
   */
  setTool(toolId: string | null): void {
    if (toolId !== null && !isPointerMode(toolId) && !this.tools.get(toolId)) {
      return;
    }
    this.toolId = toolId;
    this.draft = null;
    this.zoom = null;
    this.setMeasure(null);
    this.surface.setInteractive(toolId === null);
    this.options.onToolChange?.(toolId);
    this.surface.invalidate();
  }

  /**
   * Returns the quick measure's figures.
   * @return Measures, or null when no measure is shown.
   */
  get measuring(): MeasureStats | null {
    return this.measure ? this.statsOf(this.measure) : null;
  }

  /**
   * Computes a measure's figures.
   * @param measure Measure.
   * @return Figures.
   */
  private statsOf(measure: Measure): MeasureStats {
    return measureStats(
      measure.a,
      measure.b,
      this.options.bars(),
      this.options.durationMs(),
      this.options.tickSize()
    );
  }

  /**
   * Replaces the quick measure and reports it.
   * @param measure New measure, or null to remove it.
   */
  private setMeasure(measure: Measure | null): void {
    if (measure === null && this.measure === null) return;
    this.measure = measure;
    this.options.onMeasure?.(measure ? this.statsOf(measure) : null);
    this.surface.invalidate();
  }

  /**
   * Selects a drawing.
   * @param id Drawing id, or null to clear the selection.
   */
  select(id: string | null): void {
    if (this.selectedId === id) return;
    this.selectedId = id;
    this.options.onSelectionChange?.(id);
    this.surface.invalidate();
  }

  /**
   * Handles a keyboard key: Escape finishes or cancels a draft, then
   * disarms the tool, then clears the selection; Delete and Backspace
   * delete the selected drawing unless it is locked.
   * @param key `KeyboardEvent.key`.
   * @return True when the key was consumed.
   */
  handleKey(key: string): boolean {
    if (key === 'Escape') {
      if (this.measure || this.zoom) {
        this.zoom = null;
        this.setMeasure(null);
        return true;
      }
      if (this.draft) {
        // Escape finishes a polyline that already has a segment.
        if (!this.finishDraft()) {
          this.draft = null;
          this.surface.invalidate();
        }
        return true;
      }
      if (this.toolId) {
        this.setTool(null);
        return true;
      }
      this.select(null);
      return true;
    }
    if ((key === 'Delete' || key === 'Backspace') && this.selectedId) {
      const removed = this.store.remove(this.selectedId);
      if (removed) this.select(null);
      return removed;
    }
    return false;
  }

  /**
   * Finishes a multi-click drawing with the anchors placed so far (at least
   * two, and at least the tool's `anchorCount`).
   * @return True when a drawing was created.
   */
  finishDraft(): boolean {
    const draft = this.draft;
    const tool = draft ? this.tools.get(draft.toolId) : undefined;
    if (!draft || !tool || draft.mode !== 'multi-click') return false;
    const placed = draft.anchors.slice(0, draft.placed);
    if (placed.length < Math.max(2, tool.manifest.anchorCount)) return false;
    this.draft = null;
    this.commit(draft.toolId, placed);
    this.surface.invalidate();
    return true;
  }

  /**
   * Returns whether a drawing is being created.
   * @return True while a draft exists (any creation mode).
   */
  get drafting(): boolean {
    return this.draft !== null;
  }

  /**
   * Converts a pointer event to a (magnet-snapped) anchor.
   * @param event Pointer event.
   * @return Anchor, or null without a transform or outside the data space.
   */
  private anchorFor(event: SurfacePointerEvent): DrawingAnchor | null {
    const transform = this.surface.transform();
    if (!transform) return null;
    let point: Point = {x: event.x, y: event.y};
    // Holding Ctrl/Meta inverts the magnet setting for this gesture.
    if (this.options.magnet() !== event.modKey) {
      point = magnetSnap(
        point,
        this.options.bars(),
        transform,
        this.options.durationMs()
      );
    }
    return anchorFromPoint(transform, point, this.options.tickSize());
  }

  /**
   * Handles a primary-button press: advances creation while a tool is
   * armed, otherwise selects the drawing under the pointer and starts an
   * edit drag on it.
   * @param event Pointer event.
   */
  private onPointerDown(event: SurfacePointerEvent): void {
    if (event.button !== 0) return;
    if (this.pointerModeDown(event)) return;
    if (this.toolId) {
      event.preventDefault();
      this.startOrAdvanceDraft(event);
      return;
    }
    const hit = this.hitTest({x: event.x, y: event.y});
    if (!hit && event.shiftKey) {
      this.startMeasure(event, false);
      return;
    }
    if (!hit) {
      this.select(null);
      return;
    }
    this.select(hit.doc.drawing_id);
    if (hit.doc.locked || !this.tools.get(hit.doc.tool_id)) return;
    const origin = this.anchorFor(event);
    if (!origin) return;
    event.preventDefault();
    this.gestureSeq += 1;
    this.edit = {
      id: hit.doc.drawing_id,
      handleIndex: hit.handleIndex,
      origin,
      original: hit.doc,
      gesture: `drag:${hit.doc.drawing_id}:${this.gestureSeq}`,
      moved: false,
      pressPoint: {x: event.x, y: event.y},
    };
  }

  /**
   * Handles a press for the pointer modes and the quick measure.
   * @param event Pointer event.
   * @return True when the press was used (nothing else handles it).
   */
  private pointerModeDown(event: SurfacePointerEvent): boolean {
    const measure = this.measure;
    if (measure?.done) {
      // A finished measure goes on the next press; the Measure mode then
      // returns to the pointer, which is all that press does.
      this.setMeasure(null);
      if (measure.fromMode && this.toolId === MEASURE_MODE) {
        event.preventDefault();
        this.setTool(null);
        return true;
      }
    } else if (measure) {
      // The second click of a click-click measure.
      const anchor = this.anchorFor(event);
      event.preventDefault();
      if (anchor) this.setMeasure({...measure, b: anchor, done: true});
      return true;
    }
    if (this.toolId === MEASURE_MODE) {
      this.startMeasure(event, true);
      return true;
    }
    if (this.toolId === ZOOM_MODE) {
      event.preventDefault();
      const point = {x: event.x, y: event.y};
      this.zoom = {from: point, to: point};
      return true;
    }
    if (this.toolId === ERASER_MODE) {
      event.preventDefault();
      const hit = this.hitTest({x: event.x, y: event.y});
      if (hit && this.store.remove(hit.doc.drawing_id)) {
        if (this.selectedId === hit.doc.drawing_id) this.select(null);
      }
      return true;
    }
    return false;
  }

  /**
   * Starts a quick measure at the pointer.
   * @param event Pointer event.
   * @param fromMode Whether the Measure mode starts it.
   */
  private startMeasure(event: SurfacePointerEvent, fromMode: boolean): void {
    const anchor = this.anchorFor(event);
    if (!anchor) return;
    event.preventDefault();
    this.select(null);
    this.setMeasure({
      a: anchor,
      b: {...anchor},
      done: false,
      pressPoint: {x: event.x, y: event.y},
      fromMode,
    });
  }

  /**
   * Ends a zoom drag: shows the range dragged when it spans at least
   * `MIN_ZOOM_BARS` bars, then returns to the pointer.
   * @param zoom Press and release positions.
   */
  private finishZoom(zoom: {from: Point; to: Point}): void {
    const transform = this.surface.transform();
    const a = transform?.xToTime(Math.min(zoom.from.x, zoom.to.x)) ?? null;
    const b = transform?.xToTime(Math.max(zoom.from.x, zoom.to.x)) ?? null;
    const duration = Math.max(1, this.options.durationMs());
    if (a !== null && b !== null && (b - a) / duration >= MIN_ZOOM_BARS) {
      this.options.onZoom?.({fromMs: a, toMs: b});
    }
    this.setTool(null);
  }

  /**
   * Starts a draft or confirms the next anchor (click-per-anchor mode).
   * One-anchor tools are committed on the first press.
   * @param event Pointer event.
   */
  private startOrAdvanceDraft(event: SurfacePointerEvent): void {
    const tool = this.toolId ? this.tools.get(this.toolId) : undefined;
    const anchor = this.anchorFor(event);
    if (!tool || !anchor) return;
    const mode = tool.manifest.creation ?? 'anchors';
    const point = {x: event.x, y: event.y};
    if (mode === 'freehand') {
      this.draft = {
        toolId: tool.manifest.id,
        anchors: [anchor],
        placed: 1,
        pressPoint: point,
        mode,
        lastPoint: point,
      };
      this.surface.invalidate();
      return;
    }
    if (!this.draft) {
      if (mode === 'anchors' && tool.manifest.anchorCount <= 1) {
        this.commit(tool.manifest.id, [anchor]);
        return;
      }
      // The copy is the floating anchor that follows the pointer.
      this.draft = {
        toolId: tool.manifest.id,
        anchors: [anchor, {...anchor}],
        placed: 1,
        pressPoint: point,
        mode,
        lastPoint: point,
      };
    } else if (this.draft.mode === 'multi-click') {
      this.advanceMultiClick(tool, anchor, point);
    } else {
      this.draft.anchors[this.draft.anchors.length - 1] = anchor;
      this.draft.placed += 1;
      this.draft.pressPoint = {x: event.x, y: event.y};
      this.advanceOrCommit(tool.manifest.anchorCount);
    }
    this.surface.invalidate();
  }

  /**
   * Places the next polyline vertex, or finishes on a second click at the
   * same spot (double-click) or when the anchor cap is reached.
   * @param tool Tool plugin.
   * @param anchor Anchor under the pointer.
   * @param point Pointer position in CSS pixels.
   */
  private advanceMultiClick(
    tool: ToolPlugin,
    anchor: DrawingAnchor,
    point: Point
  ): void {
    const draft = this.draft;
    if (!draft) return;
    if (distance(draft.lastPoint, point) <= FINISH_CLICK_PX) {
      this.finishDraft();
      return;
    }
    draft.anchors[draft.anchors.length - 1] = anchor;
    draft.placed += 1;
    draft.pressPoint = point;
    draft.lastPoint = point;
    const cap = Math.min(MAX_ANCHORS, tool.manifest.maxAnchors ?? MAX_ANCHORS);
    if (draft.placed >= cap) {
      this.finishDraft();
      return;
    }
    draft.anchors.push({...anchor});
  }

  /**
   * Commits the draft when complete, otherwise adds a floating anchor that
   * follows the pointer.
   * @param anchorCount Anchors the tool needs.
   */
  private advanceOrCommit(anchorCount: number): void {
    const draft = this.draft;
    if (!draft) return;
    if (draft.placed >= anchorCount) {
      this.draft = null;
      this.commit(draft.toolId, draft.anchors.slice(0, anchorCount));
    } else {
      const last = draft.anchors[draft.anchors.length - 1];
      if (last) draft.anchors.push({...last});
    }
  }

  /**
   * Handles pointer movement: records freehand points, moves the floating
   * draft anchor or applies an edit drag.
   * @param event Pointer event.
   */
  private onPointerMove(event: SurfacePointerEvent): void {
    if (this.zoom) {
      this.zoom = {...this.zoom, to: {x: event.x, y: event.y}};
      this.surface.invalidate();
      return;
    }
    if (this.measure && !this.measure.done) {
      const anchor = this.anchorFor(event);
      if (anchor) this.setMeasure({...this.measure, b: anchor});
      return;
    }
    if (this.draft?.mode === 'freehand') {
      const point = {x: event.x, y: event.y};
      if (distance(this.draft.lastPoint, point) < FREEHAND_STEP_PX) return;
      const anchor = this.anchorFor(event);
      if (anchor) {
        this.draft.anchors.push(anchor);
        this.draft.lastPoint = point;
        this.surface.invalidate();
      }
      return;
    }
    if (this.draft) {
      const anchor = this.anchorFor(event);
      if (anchor) {
        this.draft.anchors[this.draft.anchors.length - 1] = anchor;
        this.surface.invalidate();
      }
      return;
    }
    const edit = this.edit;
    if (!edit) return;
    if (!edit.moved && distance(edit.pressPoint, event) < DRAG_SLOP_PX) return;
    edit.moved = true;
    const anchor = this.anchorFor(event);
    if (!anchor) return;
    const now = this.options.now();
    // Every update of the drag shares `edit.gesture` as its merge key, so
    // the whole drag undoes as one entry.
    this.store.update(
      edit.id,
      () => {
        const geometry = this.tools.get(edit.original.tool_id)?.edit?.(
          edit.original,
          {
            handleIndex: edit.handleIndex,
            start: edit.pressPoint,
            current: event,
            constrain: event.shiftKey,
          },
          {
            transform: this.surface.transform(),
            bars: this.options.bars(),
            durationMs: this.options.durationMs(),
            tickSize: this.options.tickSize(),
          }
        );
        if (geometry) {
          return {...edit.original, ...geometry, updated_at_ms: now};
        }
        if (edit.handleIndex === null) {
          const deltaPrice = Decimal.parse(anchor.price)
            .sub(Decimal.parse(edit.origin.price))
            .toString();
          return translateDrawing(
            edit.original,
            anchor.time_ms - edit.origin.time_ms,
            deltaPrice,
            now
          );
        }
        const handleIndex = edit.handleIndex;
        const tool = this.tools.get(edit.original.tool_id);
        const anchors = tool?.moveHandle
          ? tool.moveHandle(edit.original, handleIndex, anchor)
          : edit.original.anchors.map((a, i) =>
              i === handleIndex ? anchor : a
            );
        return {...edit.original, anchors, updated_at_ms: now};
      },
      edit.handleIndex === null ? 'Move drawing' : 'Resize drawing',
      edit.gesture
    );
  }

  /**
   * Handles a pointer release: commits freehand strokes, places the anchor
   * of a press-drag-release gesture and ends edit drags.
   * @param event Pointer event.
   */
  private onPointerUp(event: SurfacePointerEvent): void {
    const zoom = this.zoom;
    if (zoom) {
      this.zoom = null;
      this.finishZoom({...zoom, to: {x: event.x, y: event.y}});
      return;
    }
    const measure = this.measure;
    if (measure && !measure.done) {
      // A drag places the second point at the release; a click waits for
      // the second click.
      if (distance(measure.pressPoint, event) >= DRAG_SLOP_PX) {
        const anchor = this.anchorFor(event);
        this.setMeasure({...measure, b: anchor ?? measure.b, done: true});
      }
      return;
    }
    const draft = this.draft;
    if (draft?.mode === 'freehand') {
      const tool = this.tools.get(draft.toolId);
      this.draft = null;
      if (tool && draft.anchors.length >= 2) {
        const cap = Math.min(
          MAX_ANCHORS,
          tool.manifest.maxAnchors ?? MAX_ANCHORS
        );
        this.commit(draft.toolId, decimate(draft.anchors, cap));
      }
      this.surface.invalidate();
      return;
    }
    if (draft?.mode === 'multi-click') {
      // Vertices are placed by clicks; a drag places one at the release.
      if (distance(draft.pressPoint, event) >= DRAG_SLOP_PX) {
        const tool = this.tools.get(draft.toolId);
        const anchor = this.anchorFor(event);
        if (tool && anchor) {
          this.advanceMultiClick(tool, anchor, {x: event.x, y: event.y});
        }
      }
      this.surface.invalidate();
      return;
    }
    if (draft) {
      const tool = this.tools.get(draft.toolId);
      const dragged = distance(draft.pressPoint, event) >= DRAG_SLOP_PX;
      if (tool && dragged) {
        const anchor = this.anchorFor(event);
        if (anchor) draft.anchors[draft.anchors.length - 1] = anchor;
        draft.placed += 1;
        draft.pressPoint = {x: event.x, y: event.y};
        this.advanceOrCommit(tool.manifest.anchorCount);
      }
      this.surface.invalidate();
      return;
    }
    if (this.edit) {
      this.edit = null;
      this.surface.setInteractive(this.toolId === null);
    }
  }

  /**
   * Creates a drawing from anchors via an undoable command, on top of the
   * z order and on all timeframes, then selects it and disarms the tool
   * unless tools are sticky.
   * @param toolId Tool id.
   * @param anchors Anchors placed by the user (the tool may expand them).
   */
  private commit(toolId: string, anchors: DrawingAnchor[]): void {
    const tool = this.tools.get(toolId);
    if (!tool) return;
    const complete =
      tool.expandAnchors?.(anchors, {
        durationMs: this.options.durationMs(),
        tickSize: this.options.tickSize(),
        timeframe: this.options.timeframe(),
        calendar: this.options.calendar?.(),
      }) ?? anchors;
    const drawings = this.store.get().drawings;
    const zIndex = drawings.reduce((max, d) => Math.max(max, d.z_index), 0) + 1;
    const doc = createDrawing({
      toolId,
      toolVersion: tool.manifest.version,
      instrumentId: this.options.instrumentId(),
      timeframe: null,
      anchors: complete,
      style: tool.defaultStyle(this.options.palette()),
      props: tool.defaultProps?.(),
      text: toolId === 'text' ? 'Note' : null,
      zIndex,
      nowMs: this.options.now(),
      newId: this.options.newId,
    });
    const geometry = tool.place?.(anchors, {
      transform: this.surface.transform(),
      bars: this.options.bars(),
      durationMs: this.options.durationMs(),
      tickSize: this.options.tickSize(),
    });
    if (tool.place && !geometry) return;
    this.store.execute(createCommand({...doc, ...geometry}));
    this.select(doc.drawing_id);
    if (!this.options.stickyTools?.()) this.setTool(null);
  }

  /**
   * Finds the topmost visible drawing under a point.
   * @param point Point in CSS pixels, plot-relative.
   * @return Hit drawing and handle index (null for a body hit), or null when
   *     nothing is hit or there is no transform yet.
   */
  hitTest(
    point: Point
  ): {doc: DrawingDocument; handleIndex: number | null} | null {
    const transform = this.surface.transform();
    if (!transform) return null;
    const visible = this.visibleDrawings();
    for (const doc of [...visible].reverse()) {
      const tool = this.tools.get(doc.tool_id);
      if (!tool) {
        // Placeholders of unknown tools are selectable near their anchors,
        // with a wider radius since no shape is drawn.
        const points = anchorPoints(transform, doc) ?? [];
        if (points.some(p => distance(p, point) <= MOUSE_TOLERANCE_PX * 2)) {
          return {doc, handleIndex: null};
        }
        continue;
      }
      const hit = tool.hitTest(
        doc,
        transform,
        point,
        MOUSE_TOLERANCE_PX,
        this.options.series?.(doc) ?? null
      );
      if (hit) {
        return {
          doc,
          handleIndex: hit.part === 'handle' ? (hit.handleIndex ?? null) : null,
        };
      }
    }
    return null;
  }

  /**
   * Returns the drawings shown for the current instrument and timeframe.
   * @return Visible drawings in z order (ascending).
   */
  visibleDrawings(): DrawingDocument[] {
    const instrumentId = this.options.instrumentId();
    const timeframe = this.options.timeframe();
    return this.store
      .get()
      .drawings.filter(
        doc =>
          doc.visible &&
          doc.instrument_id === instrumentId &&
          appliesToTimeframe(doc, timeframe)
      );
  }

  /**
   * Paints drawings, placeholders and the draft.
   * @param ctx 2D context in CSS-pixel space.
   * @param transform Transforms of the frame being painted.
   */
  private render(
    ctx: CanvasRenderingContext2D,
    transform: PixelTransform
  ): void {
    const base: Omit<RenderState, 'selected' | 'preview'> = {
      bars: this.options.bars(),
      invalidate: () => void this.surface.invalidate(),
      palette: this.options.palette(),
      tickSize: this.options.tickSize(),
      durationMs: this.options.durationMs(),
      timeframe: this.options.timeframe(),
      calendar: this.options.calendar?.(),
    };
    for (const doc of this.visibleDrawings()) {
      ctx.save();
      const tool = this.tools.get(doc.tool_id);
      const state: RenderState = {
        ...base,
        selected: doc.drawing_id === this.selectedId,
        preview: false,
        series: this.options.series?.(doc) ?? null,
      };
      if (tool) {
        tool.render(ctx, doc, transform, state);
      } else {
        renderUnsupported(ctx, doc, transform, state);
      }
      ctx.restore();
    }
    const measure = this.measure;
    if (measure) {
      const stats = this.statsOf(measure);
      paintMeasure(
        ctx,
        transform,
        measure.a,
        measure.b,
        measureLines(stats, this.options.tickSize()),
        stats.up,
        base.palette.fontFamily
      );
    }
    if (this.zoom) {
      const left = Math.min(this.zoom.from.x, this.zoom.to.x);
      const width = Math.abs(this.zoom.to.x - this.zoom.from.x);
      // The layer's canvas is in device pixels; the box spans its height.
      const height = ctx.canvas
        ? ctx.canvas.height / (globalThis.devicePixelRatio || 1)
        : 0;
      ctx.save();
      ctx.fillStyle = `${base.palette.text}22`;
      ctx.fillRect(left, 0, width, height);
      ctx.restore();
    }
    const draft = this.draft;
    const tool = draft ? this.tools.get(draft.toolId) : undefined;
    if (draft && tool) {
      const preview = createDrawing({
        toolId: draft.toolId,
        toolVersion: tool.manifest.version,
        instrumentId: this.options.instrumentId(),
        timeframe: null,
        anchors: draft.anchors,
        style: tool.defaultStyle(base.palette),
        props: tool.defaultProps?.(),
        zIndex: 0,
        nowMs: 0,
        newId: () => 'draft',
      });
      ctx.save();
      tool.render(ctx, preview, transform, {
        ...base,
        selected: false,
        preview: true,
      });
      ctx.restore();
    }
  }

  /** Detaches every listener and the canvas layer, re-enabling pan/zoom. */
  dispose(): void {
    for (const dispose of this.disposers.splice(0).reverse()) {
      dispose();
    }
    this.surface.setInteractive(true);
  }
}

/**
 * Paints a placeholder for a drawing whose tool is not installed: a dotted
 * line through its anchors and an "Unsupported drawing" label.
 * @param ctx 2D context in CSS-pixel space.
 * @param doc Drawing to paint.
 * @param transform Transforms of the frame being painted.
 * @param state Render state (palette and font).
 */
export function renderUnsupported(
  ctx: CanvasRenderingContext2D,
  doc: DrawingDocument,
  transform: PixelTransform,
  state: RenderState
): void {
  const points = anchorPoints(transform, doc);
  if (!points || points.length === 0) return;
  ctx.strokeStyle = state.palette.text;
  ctx.globalAlpha = 0.6;
  ctx.setLineDash([2, 4]);
  ctx.lineWidth = 1;
  ctx.beginPath();
  points.forEach((point, i) =>
    i === 0
      ? void ctx.moveTo(point.x, point.y)
      : void ctx.lineTo(point.x, point.y)
  );
  ctx.stroke();
  ctx.setLineDash([]);
  const first = points[0];
  if (first) {
    ctx.fillStyle = state.palette.text;
    ctx.font = `11px ${state.palette.fontFamily}`;
    ctx.fillText(
      `Unsupported drawing (${doc.tool_id})`,
      first.x + 6,
      first.y - 6
    );
  }
}
