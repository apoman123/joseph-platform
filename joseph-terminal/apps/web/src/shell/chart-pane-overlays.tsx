/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's load-state overlays: the loading notice,
 * the empty range, the failed history with its retry, the failed refresh
 * on ready history, and the stale-feed notice.
 */

'use client';
import {type ReactElement, type Dispatch, type SetStateAction} from 'react';
import type {ChartState} from '@joseph/contracts';
import {type ChartFeedState} from './feed-status';
import {formatAge} from './format';
import {type PaneStatus} from './chart-pane-model';

/** Props of the chart pane overlays. */
export interface ChartPaneOverlaysProps {
  /** Age of the latest update (ms). */
  ageMs: number;
  /** Displayed provenance of the pane. */
  effectiveState: ChartFeedState;
  /** Raises the load attempt, retrying the history. */
  setLoadAttempt: Dispatch<SetStateAction<number>>;
  /** Load status of the pane. */
  status: PaneStatus;
  /** Chart timeframe. */
  timeframe: ChartState['timeframe'];
  /** Venue market id of the chart's instrument. */
  venueMarketId: string;
}

/**
 * Renders the pane's load-state overlays.
 * @param props Load status and retry.
 * @return The overlay elements, none while the pane is healthy.
 */
export function ChartPaneOverlays({
  ageMs,
  effectiveState,
  setLoadAttempt,
  status,
  timeframe,
  venueMarketId,
}: ChartPaneOverlaysProps): ReactElement {
  return (
    <>
      {status.phase === 'loading' && (
        <div className="pane__overlay j-muted">Loading candles…</div>
      )}
      {status.phase === 'empty' && (
        <div className="pane__overlay">
          <div className="j-empty">
            <strong>No candles for this range</strong>
            <p>
              The venue returned no bars for {venueMarketId} on {timeframe}. Try
              another timeframe.
            </p>
          </div>
        </div>
      )}
      {status.phase === 'error' && (
        <div className="pane__overlay" role="alert">
          <div className="j-empty">
            <strong>Candles didn’t load</strong>
            <p>{status.error}</p>
            <p>Check the market engine connection, then retry.</p>
            <button
              className="j-btn"
              onClick={() => void setLoadAttempt(n => n + 1)}
            >
              Retry candles
            </button>
          </div>
        </div>
      )}
      {status.phase === 'ready' && status.error && (
        <div className="pane__stale j-notice j-notice--danger" role="alert">
          History request failed: {status.error}{' '}
          <button
            className="j-btn"
            onClick={() => void setLoadAttempt(n => n + 1)}
          >
            Retry candles
          </button>
        </div>
      )}
      {effectiveState === 'STALE' && status.phase === 'ready' && (
        <div className="pane__stale j-notice j-notice--danger" role="status">
          No update for {formatAge(ageMs)}. Prices may be out of date; new
          exposure is blocked server-side until the feed recovers.
        </div>
      )}
    </>
  );
}
