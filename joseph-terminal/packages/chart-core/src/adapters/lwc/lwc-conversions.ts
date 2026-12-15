/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Boundary conversions of the Lightweight Charts adapter:
 * port times become LWC `UTCTimestamp`s, bar sets become the `TimeIndex`
 * that maps times to logical positions, logical indices become x
 * coordinates and overlay markers become LWC markers.
 */

import type {SeriesMarker, Time, UTCTimestamp} from 'lightweight-charts';
import type {ChartBar, ChartTheme, SeriesConfig} from '../../chart-port';
import type {MarkerOverlay} from '../../overlay-model';
import {toneColor} from '../../theme';
import {TimeIndex} from '../../time-index';
import {TIMEFRAME_MS} from '@joseph/contracts';

/**
 * Builds the time index of the main series' bars.
 * @param bars Bars on the main series.
 * @param config Series configuration (null before `setSeries`).
 * @return Index (session-aware for exchange calendars).
 */
export function indexFor(
  bars: readonly ChartBar[],
  config: SeriesConfig | null
): TimeIndex {
  // Without a timeframe yet, extrapolate by one minute per bar.
  if (!config) return new TimeIndex(bars, 60_000);
  return new TimeIndex(
    bars,
    TIMEFRAME_MS[config.timeframe],
    config.calendar
      ? {calendar: config.calendar, timeframe: config.timeframe}
      : null
  );
}

/**
 * Converts milliseconds to an LWC UTC timestamp (whole seconds; the
 * shortest timeframe is one second, so no bar start loses precision).
 * @param timeMs UTC ms.
 * @return LWC time.
 */
export function toTime(timeMs: number): UTCTimestamp {
  return Math.floor(timeMs / 1000) as UTCTimestamp;
}

/**
 * Converts a fractional logical index to an x coordinate.
 *
 * LWC 5.3 places whole indices only: `logicalToCoordinate` returns 0 for a
 * fraction, which would draw times inside a bar, in a session gap or at an
 * unaligned future anchor at the left edge. The x is interpolated linearly
 * between the two neighbouring whole indices, which are one bar spacing
 * apart. LWC places any whole index, with or without a bar, so past the
 * last bar (and before the first) the same pair extrapolates by the bar
 * spacing.
 * @param logical Logical index (fractions, negative and past-the-end values
 *     allowed).
 * @param indexToX Returns the x of a whole logical index, or null when the
 *     time scale is empty.
 * @return X coordinate, or null when the time scale is empty.
 */
export function logicalToX(
  logical: number,
  indexToX: (index: number) => number | null
): number | null {
  const lower = Math.floor(logical);
  const lowerX = indexToX(lower);
  if (lowerX === null || lower === logical) return lowerX;
  const upperX = indexToX(lower + 1);
  if (upperX === null) return null;
  return lowerX + (logical - lower) * (upperX - lowerX);
}

/**
 * Maps a marker model to an LWC marker.
 * @param marker Marker model.
 * @param theme Theme that resolves the marker's tone.
 * @param snap Returns the start of the bar containing a time, or null when
 *     there are no bars (the marker's own time is then used).
 * @return LWC marker.
 */
export function toLwcMarker(
  marker: MarkerOverlay,
  theme: ChartTheme,
  snap: (timeMs: number) => number | null
): SeriesMarker<Time> {
  const position =
    marker.position === 'above'
      ? 'aboveBar'
      : marker.position === 'below'
        ? 'belowBar'
        : 'inBar';
  const shape =
    marker.shape === 'arrow-up'
      ? 'arrowUp'
      : marker.shape === 'arrow-down'
        ? 'arrowDown'
        : marker.shape;
  return {
    time: toTime(snap(marker.timeMs) ?? marker.timeMs),
    position,
    shape,
    color: marker.color ?? toneColor(theme, marker.tone),
    text: marker.text ?? '',
  };
}
