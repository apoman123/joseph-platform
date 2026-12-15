/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's pointer interactions: crosshair sync
 * between charts of one instrument, hover OHLC, the context menu, overlay
 * drags and clicks, pane-height drags, and the viewport saved 600 ms after
 * scrolling or zooming stops.
 */

'use client';
import {type ChartBar, type ChartPort} from '@joseph/chart-core';
import {
  type CalendarId,
  type ChartState,
  type InstrumentId,
  type Timeframe,
} from '@joseph/contracts';
import {type ReplayState, chooseReplayStart} from '@joseph/terminal-shell';
import {
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useEffect,
} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {syncedCrosshair} from './chart-pane-hooks';
import {PANE_SHARES_PANEL_KEY, type PaneMenu} from './chart-pane-model';

/** Inputs of the chart interactions hook. */
export interface ChartInteractionsInputs {
  /** Chart port (null before mount). */
  port: ChartPort | null;
  /** Runtime whose events, crosshair and workspace are wired. */
  runtime: TerminalRuntime;
  /** Chart identity. */
  chartId: string;
  /** Instrument of the chart. */
  instrumentId: InstrumentId;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Opens the context menu (null closes it). */
  onMenu: (chartId: string, menu: PaneMenu | null) => void;
  /** Loaded bars (the crosshair finds the hovered bar in them). */
  barsRef: RefObject<ChartBar[]>;
  /** Replay state (menu and overlay actions are off during replay). */
  replayRef: RefObject<ReplayState | null>;
  /** Page loader installed by the history effect. */
  loadEarlierRef: RefObject<((fromMs: number) => void) | null>;
  /** Calendar id of the instrument (session prefetch on scroll). */
  calendarIdRef: RefObject<CalendarId>;
  /** Latest chart state (for the saved visible range). */
  chartRef: RefObject<ChartState>;
  /** Sets the bar under the crosshair. */
  setHover: Dispatch<SetStateAction<ChartBar | null>>;
}

/**
 * Wires the pane's pointer interactions: the crosshair follows the pointer
 * and other charts of the same instrument, the context menu reports the
 * point, overlay drags and clicks are published, replay clicks choose a
 * replay start, pane heights are saved, and the visible range is dispatched
 * 600 ms after it stops changing.
 * @param inputs Hook inputs.
 */
export function useChartInteractions(inputs: ChartInteractionsInputs): void {
  const {
    barsRef,
    calendarIdRef,
    chartId,
    chartRef,
    instrumentId,
    loadEarlierRef,
    onMenu,
    port,
    replayRef,
    runtime,
    setHover,
    timeframe,
  } = inputs;

  // Crosshair sync, hover OHLC, context menu and overlay drags.
  useEffect(() => {
    if (!port) return;
    const offMove = port.on('crosshairMove', point => {
      if (point?.timeMs != null) {
        const bars = barsRef.current;
        const found = bars.find(bar => bar.timeMs === point.timeMs) ?? null;
        setHover(found);
      } else {
        setHover(null);
      }
      runtime.events.emit('chart.pointer', {
        chartId,
        instrumentId,
        timeframe,
        price: point?.price ?? null,
      });
      runtime.crosshair.emit({
        sourceChartId: chartId,
        instrumentId,
        point:
          point && point.timeMs != null && point.price != null
            ? {timeMs: point.timeMs, price: point.price}
            : null,
      });
    });
    const offSync = runtime.crosshair.subscribe(source => {
      if (
        source.sourceChartId === chartId ||
        !runtime.workspace.get().sync.crosshair
      ) {
        return;
      }
      port.setCrosshair(syncedCrosshair(source, instrumentId));
    });
    const offMenu = port.on('contextMenu', event => {
      if (replayRef.current) return;
      const width = port.transform()?.width ?? Number.POSITIVE_INFINITY;
      // Right of the plot (or left of it) is the price scale.
      const onScale = event.x > width || event.x < 0;
      onMenu(chartId, {
        x: event.x,
        y: event.y,
        price: event.price,
        timeMs: event.timeMs,
        kind: onScale ? 'scale' : 'chart',
      });
      if (onScale) return;
      runtime.events.emit('chart.contextMenu', {
        chartId,
        instrumentId,
        price: event.price ?? 0,
        timeMs: event.timeMs,
        overlay: event.overlay ?? null,
      });
    });
    const offAuto = port.on('autoScaleChange', event => {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {scales: {auto: event.autoScale}},
      });
    });
    const offPanes = port.on('paneResize', event => {
      const panels = runtime.workspace.get().panels as
        Record<string, unknown> | undefined;
      const saved = panels?.[PANE_SHARES_PANEL_KEY] as
        Record<string, unknown> | undefined;
      runtime.dispatch({
        type: 'setPanel',
        featureId: PANE_SHARES_PANEL_KEY,
        state: {...saved, [chartId]: event.shares},
      });
    });
    const offDrag = port.on('overlayDragEnd', event => {
      // Orders are never changed from a replayed chart.
      if (replayRef.current) return;
      runtime.events.emit('chart.overlayDragEnd', {chartId, ...event});
    });
    const offOverlayClick = port.on('overlayClick', event => {
      if (replayRef.current) return;
      runtime.events.emit('chart.overlayClick', {chartId, ...event});
    });
    const offOverlayAction = port.on('overlayAction', event => {
      if (replayRef.current) return;
      runtime.events.emit('chart.overlayAction', {
        chartId,
        instrumentId,
        ...event,
      });
    });
    const offClick = port.on('click', event => {
      const state = replayRef.current;
      if (state?.phase !== 'select' || event.timeMs === null) return;
      const times = barsRef.current.map(bar => bar.timeMs);
      runtime.replay.update(all => ({
        ...all,
        [chartId]: chooseReplayStart(state, times, event.timeMs),
      }));
    });
    // Scrolling and zooming are saved 600 ms after they stop, unless the
    // range is still the saved one (within 1 s at both ends).
    let rangeTimer: ReturnType<typeof setTimeout> | null = null;
    const offRange = port.on('visibleRangeChange', range => {
      if (range) loadEarlierRef.current?.(range.fromMs);
      if (rangeTimer) clearTimeout(rangeTimer);
      rangeTimer = setTimeout(() => {
        if (!range) return;
        // Keep sessions loaded around what the user scrolls to.
        runtime.calendars.prefetch(
          calendarIdRef.current,
          range.fromMs,
          range.toMs
        );
        const saved = chartRef.current.visible_range;
        if (
          saved &&
          Math.abs(saved.from_ms - range.fromMs) < 1000 &&
          Math.abs(saved.to_ms - range.toMs) < 1000
        ) {
          return;
        }
        runtime.dispatch({
          type: 'setVisibleRange',
          chartId,
          range: {
            from_ms: Math.max(0, Math.round(range.fromMs)),
            to_ms: Math.max(0, Math.round(range.toMs)),
          },
        });
      }, 600);
    });
    return () => {
      offMove();
      offSync();
      offMenu();
      offAuto();
      offPanes();
      offDrag();
      offOverlayClick();
      offOverlayAction();
      offClick();
      offRange();
      if (rangeTimer) clearTimeout(rangeTimer);
    };
  }, [
    port,
    chartId,
    instrumentId,
    timeframe,
    runtime,
    onMenu,
    barsRef,
    replayRef,
    loadEarlierRef,
    calendarIdRef,
    chartRef,
    setHover,
  ]);
}
