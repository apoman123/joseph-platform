/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's drawing controller: one live store per
 * instrument, shared by every workspace chart of it, with engine-backed
 * series synced from the pane's bars and the quick measure read out under
 * the canvas.
 */

'use client';
import {themeFromCss, type ChartBar, type ChartPort} from '@joseph/chart-core';
import {
  TIMEFRAME_MS,
  type BarCalendar,
  type InstrumentId,
  type Timeframe,
} from '@joseph/contracts';
import {
  DrawingController,
  DrawingRepository,
  DrawingSeriesSync,
  seriesAsOf,
  type MeasureStats,
} from '@joseph/drawing-core';
import {type RefObject, useEffect, useState} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {cssVar} from './chart-pane-model';
import {drawingSessionOptions} from './drawing-session';
import {runDrawingScript} from './drawing-scripts';
import {ids} from './ids';

/** Inputs of the drawing controller hook. */
export interface DrawingControllerInputs {
  /** Chart port (null before mount). */
  port: ChartPort | null;
  /** Runtime whose drawing registries host the controller. */
  runtime: TerminalRuntime;
  /** Chart identity. */
  chartId: string;
  /** Instrument the drawings belong to. */
  instrumentId: InstrumentId;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Finest tick that can apply (read by the controller). */
  tickSizeRef: RefObject<string | null>;
  /** Bars displayed (the controller snaps to them). */
  shownRef: RefObject<readonly ChartBar[]>;
  /** Session calendar of the instrument. */
  calendarRef: RefObject<BarCalendar>;
  /** Time the pane shows data up to (replay cursor). */
  atMsRef: RefObject<number | null>;
}

/**
 * Builds the drawing controller of this exact instrument: every workspace
 * shares the instrument's live store, engine-backed drawings run their
 * built-in scripts on the engine, and the quick measure is reported while
 * it shows.
 * @param inputs Hook inputs.
 * @return The quick measure, or null while it is not shown.
 */
export function useDrawingController(
  inputs: DrawingControllerInputs
): MeasureStats | null {
  const {
    atMsRef,
    calendarRef,
    chartId,
    instrumentId,
    port,
    runtime,
    shownRef,
    timeframe,
    tickSizeRef,
  } = inputs;
  const [measure, setMeasure] = useState<MeasureStats | null>(null);

  // Drawings for this exact instrument.
  useEffect(() => {
    if (!port) return;
    // Drawings belong to the instrument: every workspace shares them.
    const repository = new DrawingRepository(
      runtime.storage,
      runtime.drawingNamespace,
      runtime.tools
    );
    // Every chart of this instrument edits one live store.
    const lease = runtime.drawing.shared.acquire(repository, instrumentId);
    const store = lease.store;
    const palette = () => {
      const t = themeFromCss(cssVar);
      return {
        user: t.user,
        text: t.text,
        bid: t.bid,
        ask: t.ask,
        background: t.background,
        fontFamily: t.fontFamily,
        warning: t.warning,
      };
    };
    // Engine-backed drawings run their built-in scripts on the engine.
    const series = new DrawingSeriesSync(store, runtime.tools, {
      fetch: query => runDrawingScript(runtime, query),
      instrumentId: () => instrumentId,
      timeframe: () => timeframe,
      calendar: () => calendarRef.current,
      onChange: () => {
        port.invalidate();
        runtime.drawing.revision.update(n => n + 1);
      },
    });
    const controller = new DrawingController(port, store, runtime.tools, {
      instrumentId: () => instrumentId,
      timeframe: () => timeframe,
      tickSize: () => tickSizeRef.current,
      bars: () => shownRef.current,
      durationMs: () => TIMEFRAME_MS[timeframe],
      calendar: () => calendarRef.current,
      magnet: () => runtime.drawing.magnet.get(),
      palette,
      now: () => Date.now(),
      newId: ids.next,
      series: doc => seriesAsOf(series.get(doc.drawing_id), atMsRef.current),
      onToolChange: tool => {
        if (runtime.selection.get().chartId === chartId) {
          runtime.drawing.activeTool.set(tool);
        }
      },
      // The zoom pointer mode shows the range dragged.
      onZoom: range => void port.setVisibleRange(range),
      onMeasure: setMeasure,
      // Selection, the hide/lock-all and stay-in-drawing modes, defaults.
      ...drawingSessionOptions(runtime, chartId),
    });
    const offStore = store.subscribe(
      () => void runtime.drawing.revision.update(n => n + 1)
    );
    runtime.drawing.controllers.set(chartId, controller);
    runtime.drawing.stores.set(chartId, store);
    runtime.drawing.series.set(chartId, series);
    const armed = runtime.drawing.activeTool.get();
    if (armed && runtime.selection.get().chartId === chartId) {
      controller.setTool(armed);
    }
    runtime.drawing.revision.update(n => n + 1);
    return () => {
      offStore();
      if (runtime.drawing.selection.get()?.chartId === chartId) {
        runtime.drawing.selection.set(null);
      }
      controller.dispose();
      setMeasure(null);
      series.dispose();
      if (runtime.drawing.series.get(chartId) === series) {
        runtime.drawing.series.delete(chartId);
      }
      if (runtime.drawing.controllers.get(chartId) === controller) {
        runtime.drawing.controllers.delete(chartId);
      }
      if (runtime.drawing.stores.get(chartId) === store) {
        runtime.drawing.stores.delete(chartId);
      }
      lease.release();
    };
  }, [
    port,
    instrumentId,
    timeframe,
    chartId,
    runtime,
    tickSizeRef,
    shownRef,
    calendarRef,
    atMsRef,
  ]);

  return measure;
}
