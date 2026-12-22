/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shared constants, types and helpers of the chart pane: the
 * saved pane-shares panel key, the history sizes, the feed modes and link
 * groups offered in the header, the pane load status and context-menu
 * request, the chart canvas caption the pane gives its canvas, and the CSS
 * custom property reader the pane's effects share.
 */

import type {ChartBar} from '@joseph/chart-core';
import {
  type ChartState,
  type FeedMode,
  type FeedState,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/** Workspace panel key holding the saved pane shares of each chart. */
export const PANE_SHARES_PANEL_KEY = 'shell.pane-shares';

/** Bars requested on load. */
export const HISTORY_BARS = 500;
/** Bars shown when a chart opens without a saved viewport. */
export const INITIAL_VISIBLE_BARS = 140;
/** Feed modes offered per chart (REPLAY is entered with bar replay). */
export const FEED_MODES: ReadonlyArray<[FeedMode, string]> = [
  ['AUTO', 'Auto feed'],
  ['NATIVE_WS', 'WebSocket'],
  ['REST_POLL', 'REST polling'],
];
/** Link groups cycled from the pane header. */
export const LINK_GROUPS: ReadonlyArray<ChartState['link_group']> = [
  null,
  'A',
  'B',
  'C',
  'D',
];

/** Pane load status. */
export interface PaneStatus {
  /** Loading phase. */
  phase: 'loading' | 'ready' | 'error' | 'empty';
  /** Provenance of what is displayed, as the engine reported it. */
  feedState: FeedState;
  /** Actionable error, or null. */
  error: string | null;
  /** When the latest data arrived (UTC ms), or null before any. */
  lastUpdateMs: number | null;
}

/** Context-menu request. */
export interface PaneMenu {
  /** X in CSS pixels, relative to the plot area of the chart canvas. */
  x: number;
  /** Y in CSS pixels, relative to the chart canvas. */
  y: number;
  /** Price under the pointer, or null when the chart cannot map it. */
  price: number | null;
  /** Time under the pointer (UTC ms), or null when the chart cannot map it. */
  timeMs: number | null;
  /** Menu of the chart area, or of its price scale (pointer over it). */
  kind?: 'chart' | 'scale';
}

/**
 * Reads a CSS custom property from the document root.
 * @param name Property name, e.g. `--chart-bg`.
 * @return Computed value; empty when the property is not set.
 */
export function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name);
}

/**
 * Builds the accessible name of the chart canvas: the label the pane region
 * carries, followed by the finality of the latest displayed bar. The canvas
 * itself is pixels, so the caption is what screen readers announce for it.
 * @param symbol Display symbol of the instrument.
 * @param timeframe Chart timeframe.
 * @param last Latest displayed bar, or null before bars arrive.
 * @return Caption naming the chart and the state of its last bar.
 */
export function chartCanvasCaption(
  symbol: string,
  timeframe: ChartState['timeframe'],
  last: ChartBar | null
): string {
  if (last === null) {
    return translate('Chart {{symbol}} {{timeframe}}', 'shell', {
      symbol,
      timeframe,
    });
  }
  return translate(
    last.final
      ? 'Chart {{symbol}} {{timeframe}}, last bar closed'
      : 'Chart {{symbol}} {{timeframe}}, last bar forming',
    'shell',
    {symbol, timeframe}
  );
}
