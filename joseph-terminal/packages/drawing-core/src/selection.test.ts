/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for multi-selection (Ctrl/Cmd + click, Ctrl/Cmd +
 * drag box), group moves and deletes as one undo entry, the Alt magnet
 * modifier, the hide-all and lock-all modes, off-interval drawings and the
 * user's default look for new drawings.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DrawingController, type DrawingControllerOptions} from './controller';
import {createDrawing} from './document';
import {distanceToSegment} from './geometry';
import {onlyTimeframe} from './intervals';
import {DrawingStore} from './store';
import type {
  DrawingSurface,
  PixelTransform,
  SnapBar,
  SurfaceEventMap,
  SurfacePointerEvent,
} from './surface';
import {ToolRegistry, type ToolPlugin} from './tool';

/** Linear transform: 10 px per minute; price 200 at y=0, 100 at y=500. */
const TRANSFORM: PixelTransform = {
  width: 1000,
  height: 500,
  timeToX: t => (t / 60_000) * 10,
  xToTime: x => (x / 10) * 60_000,
  priceToY: p => ((200 - p) / 100) * 500,
  yToPrice: y => 200 - (y / 500) * 100,
};

/** Modifier keys of a synthetic event. */
interface Keys {
  /** Ctrl or Cmd. */
  mod?: boolean;
  /** Alt. */
  alt?: boolean;
}

/** Surface firing synthetic pointer events. */
class Surface implements DrawingSurface {
  private readonly handlers = new Map<string, Array<(e: never) => void>>();

  /**
   * Subscribes to a pointer event.
   * @param event Event name.
   * @param handler Called by `fire`.
   * @return No-op disposer.
   */
  on<E extends keyof SurfaceEventMap>(
    event: E,
    handler: (payload: SurfaceEventMap[E]) => void
  ): () => void {
    const list = this.handlers.get(event) ?? [];
    list.push(handler);
    this.handlers.set(event, list);
    return () => undefined;
  }

  /**
   * Accepts any layer and ignores it.
   * @return No-op disposer.
   */
  addCanvasLayer(): () => void {
    return () => undefined;
  }

  /** No-op repaint. */
  invalidate(): void {}

  /** Ignores interactivity. */
  setInteractive(): void {}

  /**
   * Returns the fixed test transform.
   * @return `TRANSFORM`.
   */
  transform(): PixelTransform {
    return TRANSFORM;
  }

  /**
   * Fires a primary-button pointer event at a pixel position.
   * @param kind Event kind.
   * @param x X in CSS pixels.
   * @param y Y in CSS pixels.
   * @param keys Modifier keys held.
   */
  fire(
    kind: 'pointerDown' | 'pointerMove' | 'pointerUp',
    x: number,
    y: number,
    keys: Keys = {}
  ): void {
    const event: SurfacePointerEvent = {
      x,
      y,
      timeMs: TRANSFORM.xToTime(x),
      price: TRANSFORM.yToPrice(y),
      button: 0,
      shiftKey: false,
      modKey: keys.mod ?? false,
      altKey: keys.alt ?? false,
      preventDefault: () => undefined,
    };
    // Handlers of every event share one map; all of them take a pointer event.
    for (const handler of this.handlers.get(kind) ?? []) {
      (handler as (e: SurfacePointerEvent) => void)(event);
    }
  }

  /**
   * Drags from one point to another.
   * @param from Start `[x, y]`.
   * @param to End `[x, y]`.
   * @param keys Modifier keys held.
   */
  drag(from: [number, number], to: [number, number], keys: Keys = {}): void {
    this.fire('pointerDown', from[0], from[1], keys);
    this.fire('pointerMove', (from[0] + to[0]) / 2, to[1], keys);
    this.fire('pointerMove', to[0], to[1], keys);
    this.fire('pointerUp', to[0], to[1], keys);
  }

  /**
   * Clicks at a point.
   * @param x X in CSS pixels.
   * @param y Y in CSS pixels.
   * @param keys Modifier keys held.
   */
  click(x: number, y: number, keys: Keys = {}): void {
    this.fire('pointerDown', x, y, keys);
    this.fire('pointerUp', x, y, keys);
  }
}

/** A two-anchor line tool hit within the tolerance of its segment. */
const LINE: ToolPlugin = {
  manifest: {
    id: 'line',
    version: 1,
    displayName: 'Line',
    group: 'lines',
    icon: 'minus',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
  }),
  defaultProps: () => ({stats: false}),
  render: () => undefined,
  hitTest: (doc, transform, point, tolerance) => {
    const [a, b] = doc.anchors.map(anchor => ({
      x: transform.timeToX(anchor.time_ms) ?? 0,
      y: transform.priceToY(Number(anchor.price)) ?? 0,
    }));
    if (!a || !b) return null;
    return distanceToSegment(point, a, b) <= tolerance ? {part: 'body'} : null;
  },
};

/** One-minute bars at minutes 0 to 59 (open 150, high 160, low 140). */
const BARS: SnapBar[] = Array.from({length: 60}, (_, i) => ({
  timeMs: i * 60_000,
  open: 150,
  high: 160,
  low: 140,
  close: 155,
}));

/**
 * Returns a saved horizontal line at a price from minute 10 to minute 30
 * (x 100 to 300).
 * @param id Drawing id.
 * @param price Price (y = (200 - price) * 5).
 * @param extra Fields to override.
 * @return Document.
 */
function line(
  id: string,
  price: string,
  extra: Partial<DrawingDocument> = {}
): DrawingDocument {
  return {
    ...createDrawing({
      toolId: 'line',
      toolVersion: 1,
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: null,
      anchors: [
        {time_ms: 600_000, price},
        {time_ms: 1_800_000, price},
      ],
      style: {color: '#ffffff', line_width: 1, line_style: 'solid'},
      zIndex: 1,
      nowMs: 1,
      newId: () => id,
    }),
    ...extra,
  };
}

/**
 * Creates a controller with three lines: `a` at 180 (y 100), `b` at 160
 * (y 200) and `c` at 140 (y 300).
 * @param options Options to override.
 * @param docs Drawings to start with.
 * @return Controller, surface, store and the selection changes reported.
 */
function setup(
  options: Partial<DrawingControllerOptions> = {},
  docs: DrawingDocument[] = [
    line('a', '180'),
    line('b', '160'),
    line('c', '140'),
  ]
) {
  const tools = new ToolRegistry();
  tools.register(LINE);
  const store = new DrawingStore({drawings: docs, opaque: []});
  const surface = new Surface();
  const reported: Array<readonly string[]> = [];
  const controller = new DrawingController(surface, store, tools, {
    instrumentId: () => 'mock:perp:BTCUSD',
    timeframe: () => '1m',
    tickSize: () => '0.5',
    bars: () => BARS,
    durationMs: () => 60_000,
    magnet: () => false,
    palette: () => ({
      user: '#e66fd2',
      text: '#ffffff',
      bid: '#00ff00',
      ask: '#ff0000',
      background: '#000000',
      fontFamily: 'Archivo',
    }),
    now: () => 5,
    newId: () => 'new',
    onSelectionChange: (_primary, ids) => void reported.push(ids),
    ...options,
  });
  return {controller, surface, store, reported};
}

/**
 * Returns the price of a drawing's first anchor.
 * @param store Store.
 * @param id Drawing id.
 * @return Price text.
 */
function priceOf(store: DrawingStore, id: string): string | undefined {
  return store.find(id)?.anchors[0]?.price;
}

describe('multi-selection', () => {
  it('toggles drawings with Ctrl/Cmd + click', () => {
    const {controller, surface, reported} = setup();
    surface.click(200, 100);
    expect(controller.selectionIds).toEqual(['a']);
    surface.click(200, 200, {mod: true});
    expect(controller.selectionIds).toEqual(['a', 'b']);
    expect(controller.selection).toBe('b');
    surface.click(200, 100, {mod: true});
    expect(controller.selectionIds).toEqual(['b']);
    expect(reported.at(-1)).toEqual(['b']);
    // A plain click selects one again.
    surface.click(200, 300);
    expect(controller.selectionIds).toEqual(['c']);
  });

  it('adds what a Ctrl/Cmd + drag box covers', () => {
    const {controller, surface} = setup();
    surface.click(200, 300);
    // From an empty spot left of the lines over the anchors of a and b.
    surface.drag([50, 50], [150, 250], {mod: true});
    expect([...controller.selectionIds].sort()).toEqual(['a', 'b', 'c']);
    surface.click(600, 450);
    expect(controller.selectionIds).toEqual([]);
    surface.drag([50, 150], [150, 250], {mod: true});
    expect(controller.selectionIds).toEqual(['b']);
  });

  it('moves every selected drawing together as one undo entry', () => {
    const {controller, surface, store} = setup();
    controller.setSelection(['a', 'b']);
    // Drag line a down by 50 px (10 price units).
    surface.drag([200, 100], [200, 150]);
    expect(priceOf(store, 'a')).toBe('170');
    expect(priceOf(store, 'b')).toBe('150');
    expect(priceOf(store, 'c')).toBe('140');
    expect(controller.selectionIds).toEqual(['a', 'b']);
    expect(store.undo()).toBe(true);
    expect(priceOf(store, 'a')).toBe('180');
    expect(priceOf(store, 'b')).toBe('160');
    expect(store.canUndo()).toBe(false);
  });

  it('leaves locked drawings in place during a group move', () => {
    const {controller, surface, store} = setup({}, [
      line('a', '180'),
      line('b', '160', {locked: true}),
    ]);
    controller.setSelection(['a', 'b']);
    surface.drag([200, 100], [200, 150]);
    expect(priceOf(store, 'a')).toBe('170');
    expect(priceOf(store, 'b')).toBe('160');
  });

  it('deletes the whole selection with one undo entry', () => {
    const {controller, store} = setup();
    controller.setSelection(['a', 'c']);
    expect(controller.handleKey('Delete')).toBe(true);
    expect(store.get().drawings.map(d => d.drawing_id)).toEqual(['b']);
    expect(controller.selectionIds).toEqual([]);
    store.undo();
    expect(store.get().drawings).toHaveLength(3);
  });

  it('drops drawings deleted elsewhere from the selection', () => {
    const {controller, store} = setup();
    controller.setSelection(['a', 'b']);
    store.remove('a');
    expect(controller.selectionIds).toEqual(['b']);
  });
});

describe('modes and filters', () => {
  it('inverts the magnet with Alt, not Ctrl', () => {
    const {controller, surface, store} = setup({}, []);
    controller.setTool('line');
    // y 195 is price 161, 5 px from the bars' 160 high.
    surface.click(200, 195, {alt: true});
    surface.click(300, 195, {alt: true});
    controller.setTool('line');
    surface.click(200, 195, {mod: true});
    surface.click(300, 195, {mod: true});
    const [snapped, free] = store.get().drawings;
    expect(snapped?.anchors.map(a => a.price)).toEqual(['160', '160']);
    expect(free?.anchors.map(a => a.price)).toEqual(['161', '161']);
  });

  it('hides and protects every drawing in the hide-all mode', () => {
    let hidden = true;
    const {controller, surface} = setup({hideAll: () => hidden});
    expect(controller.visibleDrawings()).toEqual([]);
    surface.click(200, 100);
    expect(controller.selectionIds).toEqual([]);
    hidden = false;
    expect(controller.visibleDrawings()).toHaveLength(3);
  });

  it('keeps drawings in place in the lock-all mode', () => {
    const {controller, surface, store} = setup({lockAll: () => true});
    surface.drag([200, 100], [200, 150]);
    expect(controller.selectionIds).toEqual(['a']);
    expect(priceOf(store, 'a')).toBe('180');
    expect(controller.handleKey('Delete')).toBe(false);
    expect(store.find('a')?.locked).toBe(false);
  });

  it('neither draws nor hits drawings off the chart interval', () => {
    const {controller, surface} = setup({}, [
      line('a', '180', {intervals: onlyTimeframe('1h')}),
      line('b', '160'),
    ]);
    expect(controller.visibleDrawings().map(d => d.drawing_id)).toEqual(['b']);
    surface.click(200, 100);
    expect(controller.selectionIds).toEqual([]);
    surface.drag([50, 50], [150, 250], {mod: true});
    expect(controller.selectionIds).toEqual(['b']);
  });

  it('starts new drawings with the user default look', () => {
    const {controller, surface, store} = setup(
      {
        newDrawingDefaults: id =>
          id === 'line'
            ? {style: {color: '#00ff00', line_width: 3}, props: {stats: true}}
            : null,
      },
      []
    );
    controller.setTool('line');
    surface.click(100, 100);
    surface.click(200, 100);
    const drawn = store.get().drawings[0];
    expect(drawn?.style).toMatchObject({color: '#00ff00', line_width: 3});
    expect(drawn?.props).toEqual({stats: true});
  });
});
