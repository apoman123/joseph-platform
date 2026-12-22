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
import {useTranslation} from 'react-i18next';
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
  const {t} = useTranslation('shell');
  return (
    <>
      {status.phase === 'loading' && (
        <div className="pane__overlay j-muted">{t('Loading candles…')}</div>
      )}
      {status.phase === 'empty' && (
        <div className="pane__overlay">
          <div className="j-empty">
            <strong>{t('No candles for this range')}</strong>
            <p>
              {t(
                'The venue returned no bars for {{venue}} on {{timeframe}}. Try another timeframe.',
                {venue: venueMarketId, timeframe}
              )}
            </p>
          </div>
        </div>
      )}
      {status.phase === 'error' && (
        <div className="pane__overlay" role="alert">
          <div className="j-empty">
            <strong>{t('Candles didn’t load')}</strong>
            <p>{status.error}</p>
            <p>{t('Check the market engine connection, then retry.')}</p>
            <button
              className="j-btn"
              onClick={() => void setLoadAttempt(n => n + 1)}
            >
              {t('Retry candles')}
            </button>
          </div>
        </div>
      )}
      {status.phase === 'ready' && status.error && (
        <div className="pane__stale j-notice j-notice--danger" role="alert">
          {t('History request failed: {{error}}', {error: status.error})}{' '}
          <button
            className="j-btn"
            onClick={() => void setLoadAttempt(n => n + 1)}
          >
            {t('Retry candles')}
          </button>
        </div>
      )}
      {effectiveState === 'STALE' && status.phase === 'ready' && (
        <div className="pane__stale j-notice j-notice--danger" role="status">
          {t(
            'No update for {{age}}. Prices may be out of date; new exposure is blocked server-side until the feed recovers.',
            {age: formatAge(ageMs)}
          )}
        </div>
      )}
    </>
  );
}
