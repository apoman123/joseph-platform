/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart-style settings fields in the top bar: the
 * baseline level, the Kagi reversal, the Line Break count and the Point &
 * Figure box size and reversal, each shown only while the active chart is
 * that style. An empty field returns its setting to the automatic value or
 * the factory default, as the Renko brick size field does.
 */

'use client';
import {type ChartState} from '@joseph/contracts';
import {type ChartSettingsPatch} from '@joseph/terminal-shell';
import {useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {
  isValidBaselineLevel,
  isValidStyleBoxSize,
  isValidStyleCount,
} from './chart-style-settings';
import {useRuntime} from './runtime-context';

/** One chart-style settings field. */
interface StyleFieldProps {
  /** Chart whose setting the field edits. */
  chart: ChartState;
  /** DOM id and test id of the input. */
  id: string;
  /** Accessible label of the field. */
  label: string;
  /** Smallest value the input's spinner offers. */
  min: string;
  /** Placeholder shown while the setting is automatic or at its default. */
  placeholder: string;
  /** Tooltip describing the field. */
  title: string;
  /** Stored value, or null while the setting is unset. */
  stored: number | null;
  /** Parses the field text; null rejects the keystrokes without committing. */
  parse: (text: string) => number | null;
  /** Builds the settings patch for a committed value; null clears it. */
  patch: (value: number | null) => ChartSettingsPatch;
}

/**
 * Renders one chart-style settings field. The label, placeholder and
 * tooltip are English source text and translate at render. Keystrokes
 * that are not yet a valid value stay in the field's draft; leaving the
 * field returns it to the stored value.
 * @param props Field description.
 * @return Input element with a screen-reader label.
 */
function StyleField({
  chart,
  id,
  label,
  min,
  placeholder,
  title,
  stored,
  parse,
  patch,
}: StyleFieldProps): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (text: string): void => {
    const trimmed = text.trim();
    if (trimmed === '') {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId: chart.chart_id,
        patch: patch(null),
      });
      return;
    }
    const value = parse(trimmed);
    if (value !== null) {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId: chart.chart_id,
        patch: patch(value),
      });
    }
  };
  return (
    <>
      <label className="sr-only" htmlFor={id}>
        {t(label)}
      </label>
      <input
        id={id}
        data-testid={id}
        className="j-input topbar__style-field"
        type="number"
        min={min}
        step="any"
        placeholder={t(placeholder)}
        title={t(title)}
        aria-label={t(label)}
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

/**
 * Renders the baseline level field for one chart. An empty field keeps the
 * factory default (50 percent of the pane's height).
 * @param props Chart whose baseline level the field edits.
 * @return Input element with a "50" placeholder.
 */
export function BaselineLevelField({chart}: {chart: ChartState}): ReactElement {
  return (
    <StyleField
      chart={chart}
      id="baseline-level"
      label="Baseline level"
      min="0"
      placeholder="50"
      title="Level as a percent of the pane's height from the bottom; empty keeps the default of 50. The baseline splits the close line into an up band and a down band — display only."
      stored={chart.settings?.baseline?.level_percent ?? null}
      parse={text => {
        const level = Number(text);
        return isValidBaselineLevel(level) ? level : null;
      }}
      patch={level => ({baseline: {level_percent: level}})}
    />
  );
}

/**
 * Renders the Kagi reversal field for one chart. An empty field leaves the
 * reversal threshold on automatic (the ATR of the last 14 bars).
 * @param props Chart whose Kagi reversal the field edits.
 * @return Input element with an "auto" placeholder.
 */
export function KagiReversalField({chart}: {chart: ChartState}): ReactElement {
  return (
    <StyleField
      chart={chart}
      id="kagi-reversal"
      label="Kagi reversal"
      min="0"
      placeholder="auto"
      title="Reversal threshold in price units; empty derives one from the ATR of the last 14 bars. Kagi strokes are display only — studies, scripts and orders still use the raw bars."
      stored={chart.settings?.kagi?.reversal ?? null}
      parse={text => {
        const reversal = Number(text);
        return isValidStyleBoxSize(reversal) ? reversal : null;
      }}
      patch={reversal => ({kagi: {reversal}})}
    />
  );
}

/**
 * Renders the Line Break count field for one chart. An empty field keeps
 * the factory default (3 lines).
 * @param props Chart whose Line Break count the field edits.
 * @return Input element with a "3" placeholder.
 */
export function LineBreakLinesField({
  chart,
}: {
  chart: ChartState;
}): ReactElement {
  return (
    <StyleField
      chart={chart}
      id="line-break-lines"
      label="Line break lines"
      min="1"
      placeholder="3"
      title="Number of recent lines a reversal must break; empty keeps the default of 3. Line Break lines are display only — studies, scripts and orders still use the raw bars."
      stored={chart.settings?.line_break?.lines ?? null}
      parse={text => {
        const lines = Number(text);
        return isValidStyleCount(lines) ? lines : null;
      }}
      patch={lines => ({line_break: {lines}})}
    />
  );
}

/**
 * Renders the Point & Figure fields for one chart: the box size (an empty
 * field leaves it on automatic, the ATR of the last 14 bars) and the
 * reversal amount in boxes (an empty field keeps the default of 3).
 * @param props Chart whose Point & Figure settings the fields edit.
 * @return The two input elements.
 */
export function PointFigureFields({chart}: {chart: ChartState}): ReactElement {
  return (
    <>
      <StyleField
        chart={chart}
        id="point-figure-box-size"
        label="Point & Figure box size"
        min="0"
        placeholder="auto"
        title="Box size in price units; empty derives one from the ATR of the last 14 bars. Point & Figure columns are display only — studies, scripts and orders still use the raw bars."
        stored={chart.settings?.point_figure?.box_size ?? null}
        parse={text => {
          const size = Number(text);
          return isValidStyleBoxSize(size) ? size : null;
        }}
        patch={size => ({point_figure: {box_size: size}})}
      />
      <StyleField
        chart={chart}
        id="point-figure-reversal"
        label="Point & Figure reversal"
        min="1"
        placeholder="3"
        title="Boxes a column reversal needs; empty keeps the default of 3."
        stored={chart.settings?.point_figure?.reversal ?? null}
        parse={text => {
          const reversal = Number(text);
          return isValidStyleCount(reversal) ? reversal : null;
        }}
        patch={reversal => ({point_figure: {reversal}})}
      />
    </>
  );
}
