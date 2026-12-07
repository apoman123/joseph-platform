/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the pointer modes (eraser, measure, zoom), the
 * Shift+drag quick measure and the measure figures.
 */

import {describe, expect, it} from 'vitest';
import {
  DrawingController,
  ERASER_MODE,
  MEASURE_MODE,
  ZOOM_MODE,
  isPointerMode,
  type ZoomRange,
} from './controller';
import {createDrawing} from './document';
import {distanceToSegment} from './geometry';
import {
  barIndexAt,
  formatSpan,
  measureLines,
  measureStats,
  type MeasureStats,
} from './measure';
import {DrawingStore, createCommand} from './store';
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

/** Surface firing synthetic pointer events and recording pan locks. */
class Surface implements DrawingSurface {
  private readonly handlers = new Map<string, Array<(e: never) => void>>();
  /** Last `setInteractive` value. */
  interactive = true;
  /** Number of `preventDefault` calls (pan locks for one gesture). */
  locks = 0;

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

  /**
   * Records interactivity.
   * @param enabled Whether pan and zoom are on.
   */
  setInteractive(enabled: boolean): void {
    this.interactive = enabled;
  }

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
   * @param shiftKey Whether Shift is held.
   */
  fire(
    kind: 'pointerDown' | 'pointerMove' | 'pointerUp',
    x: number,
    y: number,
    shiftKey = false
  ): void {
    const event: SurfacePointerEvent = {
      x,
      y,
      timeMs: TRANSFORM.xToTime(x),
      price: TRANSFORM.yToPrice(y),
      button: 0,
      shiftKey,
      modKey: false,
      preventDefault: () => {
        this.locks += 1;
      },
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
   * @param shiftKey Whether Shift is held.
   */
  drag(from: [number, number], to: [number, number], shiftKey = false): void {
    this.fire('pointerDown', from[0], from[1], shiftKey);
    this.fire('pointerMove', (from[0] + to[0]) / 2, to[1], shiftKey);
    this.fire('pointerMove', to[0], to[1], shiftKey);
    this.fire('pointerUp', to[0], to[1], shiftKey);
  }

  /**
   * Clicks (down + up) at a point.
   * @param x X in CSS pixels.
   * @param y Y in CSS pixels.
   * @param shiftKey Whether Shift is held.
   */
  click(x: number, y: number, shiftKey = false): void {
    this.fire('pointerDown', x, y, shiftKey);
    this.fire('pointerUp', x, y, shiftKey);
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
  render: () => undefined,
  hitTest: (doc, transform, point, tolerance) => {
    const [a, b] = doc.anchors.map(anchor => ({
      x: transform.timeToX(anchor.time_ms) ?? 0,
      y: transform.priceToY(Number(anchor.price)) ?? 0,
    }));
    if (!a || !b) return null;
    return distanceToSegment(point, a, b) <= tolerance
      ? {part: 'body'}
      : null;
  },
};

/** One-minute bars at minutes 0 to 9, each with volume 2. */
const BARS: SnapBar[] = Array.from({length: 10}, (_, i) => ({
  timeMs: i * 60_000,
  open: 150,
  high: 151,
  low: 149,
  close: 150,
  volume: 2,
}));

/**
 * Creates a controller with the line tool and one saved line from
 * (100, 100) to (300, 100) in pixels.
 * @return Controller, surface, store and what the host received.
 */
function setup() {
  const tools = new ToolRegistry();
  tools.register(LINE);
  const store = new DrawingStore();
  store.execute(
    createCommand(
      createDrawing({
        toolId: 'line',
        toolVersion: 1,
        instrumentId: 'mock:perp:BTCUSD',
        timeframe: null,
        anchors: [
          {time_ms: 600_000, price: '180'},
          {time_ms: 1_800_000, price: '180'},
        ],
        style: {color: '#fff', line_width: 1, line_style: 'solid'},
        zIndex: 1,
        nowMs: 1,
        newId: () => 'saved',
      })
    )
  );
  const surface = new Surface();
  const zooms: ZoomRange[] = [];
  const measures: Array<MeasureStats | null> = [];
  const armed: Array<string | null> = [];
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
    onZoom: range => void zooms.push(range),
    onMeasure: stats => void measures.push(stats),
    onToolChange: tool => void armed.push(tool),
  });
  return {controller, surface, store, zooms, measures, armed};
}

describe('pointer modes', () => {
  it('names the three modes', () => {
    expect(isPointerMode(ERASER_MODE)).toBe(true);
    expect(isPointerMode(MEASURE_MODE)).toBe(true);
    expect(isPointerMode(ZOOM_MODE)).toBe(true);
    expect(isPointerMode('line')).toBe(false);
    expect(isPointerMode(null)).toBe(false);
  });

  it('erases each drawing clicked and stays armed; undo restores it', () => {
    const {controller, surface, store} = setup();
    controller.setTool(ERASER_MODE);
    expect(controller.activeTool).toBe(ERASER_MODE);
    expect(surface.interactive).toBe(false);
    surface.click(500, 400);
    expect(store.get().drawings).toHaveLength(1);
    surface.click(200, 100);
    expect(store.get().drawings).toHaveLength(0);
    expect(controller.activeTool).toBe(ERASER_MODE);
    store.undo();
    expect(store.get().drawings).toHaveLength(1);
  });

  it('never erases a locked drawing', () => {
    const {controller, surface, store} = setup();
    store.update('saved', d => ({...d, locked: true}), 'Lock');
    controller.setTool(ERASER_MODE);
    surface.click(200, 100);
    expect(store.get().drawings).toHaveLength(1);
  });

  it('zooms to a dragged range of two or more bars, then disarms', () => {
    const {controller, surface, zooms, armed} = setup();
    controller.setTool(ZOOM_MODE);
    surface.drag([400, 200], [100, 250]);
    expect(zooms).toEqual([{fromMs: 600_000, toMs: 2_400_000}]);
    expect(controller.activeTool).toBeNull();
    expect(armed.at(-1)).toBeNull();
    controller.setTool(ZOOM_MODE);
    surface.drag([100, 200], [115, 200]);
    expect(zooms).toHaveLength(1);
    expect(controller.activeTool).toBeNull();
  });

  it('measures a drag with the Measure mode; the next press disarms', () => {
    const {controller, surface, store, measures} = setup();
    controller.setTool(MEASURE_MODE);
    surface.drag([0, 250], [50, 0]);
    const stats = controller.measuring;
    expect(stats).toMatchObject({
      change: 50,
      ticks: 100,
      bars: 5,
      spanMs: 300_000,
      volume: 12,
      up: true,
    });
    expect(stats?.percent).toBeCloseTo(100 / 3);
    expect(measures.at(-1)).toEqual(stats);
    expect(store.get().drawings).toHaveLength(1);
    surface.click(700, 400);
    expect(controller.measuring).toBeNull();
    expect(measures.at(-1)).toBeNull();
    expect(controller.activeTool).toBeNull();
  });

  it('measures click then click', () => {
    const {controller, surface} = setup();
    controller.setTool(MEASURE_MODE);
    surface.click(50, 0);
    surface.fire('pointerMove', 20, 250);
    expect(controller.measuring?.change).toBe(-50);
    surface.click(0, 250);
    expect(controller.measuring).toMatchObject({change: -50, bars: -5});
    expect(controller.activeTool).toBe(MEASURE_MODE);
  });

  it('measures Shift+drag on an empty spot with the pointer', () => {
    const {controller, surface, store} = setup();
    surface.drag([0, 250], [50, 0], true);
    expect(controller.measuring?.change).toBe(50);
    expect(surface.locks).toBeGreaterThan(0);
    // The next press clears it and selects as usual.
    surface.click(200, 100);
    expect(controller.measuring).toBeNull();
    expect(controller.selection).toBe('saved');
    expect(store.get().drawings).toHaveLength(1);
    // Shift on a drawing still edits it (angle constraint), no measure.
    surface.fire('pointerDown', 200, 100, true);
    expect(controller.measuring).toBeNull();
  });

  it('drops a measure with Escape and when a tool is armed', () => {
    const {controller, surface} = setup();
    surface.drag([0, 250], [50, 0], true);
    expect(controller.handleKey('Escape')).toBe(true);
    expect(controller.measuring).toBeNull();
    surface.drag([0, 250], [50, 0], true);
    controller.setTool('line');
    expect(controller.measuring).toBeNull();
  });
});

describe('measure figures', () => {
  it('counts bars by index, extrapolating past the loaded bars', () => {
    expect(barIndexAt(BARS, 120_000, 60_000)).toBe(2);
    expect(barIndexAt(BARS, 150_000, 60_000)).toBe(2.5);
    expect(barIndexAt(BARS, 660_000, 60_000)).toBe(11);
    expect(barIndexAt(BARS, -60_000, 60_000)).toBe(-1);
    expect(barIndexAt([], 120_000, 60_000)).toBe(2);
  });

  it('counts session bars over a gap', () => {
    const gapped: SnapBar[] = [
      {timeMs: 0, open: 1, high: 1, low: 1, close: 1},
      {timeMs: 60_000, open: 1, high: 1, low: 1, close: 1},
      {timeMs: 3_600_000, open: 1, high: 1, low: 1, close: 1},
    ];
    const stats = measureStats(
      {time_ms: 0, price: '1'},
      {time_ms: 3_600_000, price: '1'},
      gapped,
      60_000,
      null
    );
    expect(stats.bars).toBe(2);
    expect(stats.spanMs).toBe(3_600_000);
    expect(stats.volume).toBeNull();
    expect(stats.ticks).toBeNull();
  });

  it('writes spans and labels like TradingView', () => {
    expect(formatSpan(45 * 60_000)).toBe('45m');
    expect(formatSpan(5 * 3_600_000)).toBe('5h');
    expect(formatSpan(5.5 * 3_600_000)).toBe('5h 30m');
    expect(formatSpan(3 * 86_400_000)).toBe('3d');
    expect(formatSpan(3 * 86_400_000 + 4 * 3_600_000)).toBe('3d 4h');
    expect(formatSpan(30_000)).toBe('30s');
    const down = measureStats(
      {time_ms: 0, price: '200'},
      {time_ms: 120_000, price: '150'},
      BARS,
      60_000,
      '0.5'
    );
    expect(measureLines(down, '0.5')).toEqual([
      '−50.0 (−25.00%) −100',
      '2 bars, 2m',
      'Vol 6',
    ]);
  });
});
