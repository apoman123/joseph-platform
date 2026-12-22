/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Renko brick size field in the top bar: a number input
 * shown only while the active chart is a Renko chart. An empty field leaves
 * the box size on automatic; a number fixes it in price units.
 */

'use client';
import {type ChartState} from '@joseph/contracts';
import {useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {MAX_BRICK_SIZE, isValidRenkoBrickSize} from './renko';
import {useRuntime} from './runtime-context';

/**
 * Renders the brick size field for one chart. Keystrokes that are not yet a
 * valid size stay in the field's draft; leaving the field returns it to the
 * stored value.
 * @param props Chart whose brick size the field edits.
 * @return Input element with an "auto" placeholder.
 */
export function RenkoBrickSize({chart}: {chart: ChartState}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const stored = chart.settings?.renko?.brick_size ?? null;
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (text: string): void => {
    const trimmed = text.trim();
    if (trimmed === '') {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId: chart.chart_id,
        patch: {renko: {brick_size: null}},
      });
      return;
    }
    const size = Number(trimmed);
    if (isValidRenkoBrickSize(size) && size <= MAX_BRICK_SIZE) {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId: chart.chart_id,
        patch: {renko: {brick_size: size}},
      });
    }
  };
  return (
    <>
      <label className="sr-only" htmlFor="renko-brick-size">
        {t('Renko brick size')}
      </label>
      <input
        id="renko-brick-size"
        data-testid="renko-brick-size"
        className="j-input topbar__brick"
        type="number"
        min="0"
        step="any"
        placeholder={t('auto')}
        title={t(
          'Brick size in price units; empty derives one from recent movement. Renko bricks are display only — studies, scripts and orders still use the raw bars.'
        )}
        aria-label={t('Renko brick size')}
        value={draft ?? (stored === null ? '' : String(stored))}
        onChange={event => {
          setDraft(event.target.value);
          commit(event.target.value);
        }}
        onBlur={() => {
          setDraft(null);
        }}
        onKeyDown={event => {
          if (event.key === 'Enter') event.currentTarget.blur();
        }}
      />
    </>
  );
}
