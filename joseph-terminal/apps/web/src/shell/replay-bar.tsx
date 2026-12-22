/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Bar replay controls shown inside a chart pane.
 */

'use client';
import type {ReplayState} from '@joseph/terminal-shell';
import {
  ChevronLeft,
  ChevronRight,
  Pause,
  Play,
  SkipForward,
  X,
} from 'lucide-react';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {formatUtcTime} from './format';

/** Replay bar props. */
export interface ReplayBarProps {
  /** Replay state. */
  state: ReplayState;
  /** Number of bars shown (up to the cursor). */
  shown: number;
  /** Number of bars loaded. */
  total: number;
  /** Whether the cursor is on the newest bar. */
  atEnd: boolean;
  /** Steps by a number of bars (negative steps back). */
  onStep: (delta: number) => void;
  /** Toggles playback. */
  onPlayPause: () => void;
  /** Cycles the playback speed. */
  onSpeed: () => void;
  /** Starts at the default lookback. */
  onStartDefault: () => void;
  /** Leaves replay. */
  onExit: () => void;
}

/**
 * Renders the replay controls as a labelled `role="toolbar"`. Icon buttons
 * carry `aria-label`s. Stepping is disabled while playing, stepping forward
 * also at the newest bar.
 * @param props Props.
 * @return Toolbar element.
 */
export function ReplayBar({
  state,
  shown,
  total,
  atEnd,
  onStep,
  onPlayPause,
  onSpeed,
  onStartDefault,
  onExit,
}: ReplayBarProps): ReactElement {
  const {t} = useTranslation('shell');
  const playing = state.phase === 'playing';
  return (
    <div
      className="replay-bar"
      role="toolbar"
      aria-label={t('Bar replay')}
      data-testid="replay-bar"
      data-phase={state.phase}
    >
      <span className="replay-bar__badge">{t('Replay')}</span>
      {state.phase === 'select' ? (
        <>
          <span className="replay-bar__hint">
            {t('Click a bar to replay from it, or')}
          </span>
          <button
            type="button"
            className="j-btn j-btn--sm"
            data-testid="replay-start-default"
            onClick={onStartDefault}
          >
            {t('Start 100 bars back')}
          </button>
        </>
      ) : (
        <>
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost j-btn--icon"
            aria-label={t('Step back one bar')}
            disabled={playing}
            onClick={() => void onStep(-1)}
          >
            <ChevronLeft size={15} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--icon"
            aria-label={playing ? t('Pause replay') : t('Play replay')}
            data-testid="replay-play"
            disabled={atEnd && !playing}
            onClick={onPlayPause}
          >
            {playing ? (
              <Pause size={15} aria-hidden="true" />
            ) : (
              <Play size={15} aria-hidden="true" />
            )}
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost j-btn--icon"
            aria-label={t('Step forward one bar')}
            data-testid="replay-step"
            disabled={atEnd || playing}
            onClick={() => void onStep(1)}
          >
            <ChevronRight size={15} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost"
            aria-label={t('{{speed}}× speed (bars per second): change speed', {
              speed: state.speed,
            })}
            data-testid="replay-speed"
            onClick={onSpeed}
          >
            <SkipForward size={14} aria-hidden="true" />
            {state.speed}×
          </button>
          <span className="replay-bar__pos j-tabular" data-testid="replay-pos">
            {state.cursorMs !== null && formatUtcTime(state.cursorMs, false)} ·{' '}
            {t('bar {{shown}} of {{total}}', {shown, total})}
          </span>
        </>
      )}
      <span className="replay-bar__note">
        {t('Trading is off while replaying')}
      </span>
      <button
        type="button"
        className="j-btn j-btn--sm j-btn--ghost"
        data-testid="replay-exit"
        onClick={onExit}
      >
        <X size={14} aria-hidden="true" />
        {t('Back to live')}
      </button>
    </div>
  );
}
