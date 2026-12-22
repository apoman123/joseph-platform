/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Price-scale controls: the `auto`, `log` and `%` toggles in
 * the corner of the price scale, and the price-scale menu (right-click on
 * the scale) with the scale modes, auto scale, ratio lock, price-only
 * scaling, inversion, placement, merging compared symbols and the price
 * labels. Every toggle is saved in the chart's settings.
 */

'use client';
import type {ChartState, PriceScaleMode} from '@joseph/contracts';
import type {
  ChartSettingsPatch,
  ResolvedChartSettings,
  ScaleLabels,
} from '@joseph/terminal-shell';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {useRuntime} from './runtime-context';

/** Scale modes in menu order. */
export const SCALE_MODES: ReadonlyArray<[PriceScaleMode, string]> = [
  ['linear', 'Regular'],
  ['percent', 'Percent'],
  ['indexed', 'Indexed to 100'],
  ['log', 'Logarithmic'],
];

/** Price labels in menu order. */
export const SCALE_LABELS: ReadonlyArray<[keyof ScaleLabels, string]> = [
  ['symbol_last', 'Symbol last price label'],
  ['symbol_last_line', 'Symbol last price line'],
  ['previous_close', 'Previous close price'],
  ['high_low', 'High and low price labels'],
  ['bid_ask', 'Bid and ask'],
  ['countdown', 'Countdown to bar close'],
  ['indicator_values', 'Indicator value labels'],
];

/**
 * Changes a chart's settings.
 * @param runtime Runtime.
 * @param chartId Chart.
 * @param patch Values to change.
 */
export function patchSettings(
  runtime: TerminalRuntime,
  chartId: string,
  patch: ChartSettingsPatch
): void {
  runtime.dispatch({type: 'patchChartSettings', chartId, patch});
}

/**
 * Sets a chart's scale mode; choosing the mode in force returns to the
 * regular scale.
 * @param runtime Runtime.
 * @param chart Chart.
 * @param mode Mode chosen.
 */
export function toggleScaleMode(
  runtime: TerminalRuntime,
  chart: ChartState,
  mode: PriceScaleMode
): void {
  runtime.dispatch({
    type: 'setPriceScale',
    chartId: chart.chart_id,
    priceScale: chart.price_scale === mode ? 'linear' : mode,
  });
}

/**
 * Returns whether a scale mode always fits the data: percent and indexed
 * scales are relative to the first bar in view, so the chart library keeps
 * them on auto.
 * @param mode Scale mode.
 * @return True for percent and indexed to 100.
 */
export function autoForced(mode: PriceScaleMode): boolean {
  return mode === 'percent' || mode === 'indexed';
}

/**
 * Turns automatic price scaling on or off. Turning it on also unlocks the
 * price-to-bar ratio, which would fix the scale again.
 * @param runtime Runtime.
 * @param chartId Chart.
 * @param settings Resolved settings of the chart.
 */
export function toggleAutoScale(
  runtime: TerminalRuntime,
  chartId: string,
  settings: ResolvedChartSettings
): void {
  const auto = !settings.scales.auto;
  patchSettings(runtime, chartId, {
    scales: auto ? {auto, lock_ratio: false} : {auto},
  });
}

/**
 * Renders the `auto`, `log` and `%` toggles at the bottom of the price
 * scale.
 * @param props Chart and its resolved settings.
 * @return Toggle group.
 */
export function ScaleButtons({
  chart,
  settings,
}: {
  chart: ChartState;
  settings: ResolvedChartSettings;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const side = settings.scales.placement;
  return (
    <div
      className={`scale-buttons scale-buttons--${side}`}
      role="group"
      aria-label={t('Price scale mode')}
      data-testid="scale-buttons"
    >
      <button
        type="button"
        className="scale-buttons__btn"
        aria-pressed={settings.scales.auto || autoForced(chart.price_scale)}
        disabled={autoForced(chart.price_scale)}
        title={
          autoForced(chart.price_scale)
            ? t('Percent and indexed scales always fit the data')
            : t('Auto (fits data to screen)')
        }
        data-testid="scale-btn-auto"
        onClick={() => void toggleAutoScale(runtime, chart.chart_id, settings)}
      >
        {t('auto')}
      </button>
      <button
        type="button"
        className="scale-buttons__btn"
        aria-pressed={chart.price_scale === 'log'}
        title={t('Logarithmic scale')}
        data-testid="scale-btn-log"
        onClick={() => void toggleScaleMode(runtime, chart, 'log')}
      >
        log
      </button>
      <button
        type="button"
        className="scale-buttons__btn"
        aria-pressed={chart.price_scale === 'percent'}
        title={t('Percent scale')}
        data-testid="scale-btn-percent"
        onClick={() => void toggleScaleMode(runtime, chart, 'percent')}
      >
        %
      </button>
    </div>
  );
}

/**
 * Renders one checkable item of the scale menu.
 * @param props Label, state, test id and action.
 * @return Menu item.
 */
function CheckItem({
  label,
  checked,
  testId,
  onToggle,
  disabled = false,
}: {
  label: string;
  checked: boolean;
  testId: string;
  onToggle: () => void;
  disabled?: boolean;
}): ReactElement {
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={checked}
      className="j-menu__item scale-menu__item"
      data-testid={testId}
      disabled={disabled}
      onClick={onToggle}
    >
      <span className="scale-menu__check" aria-hidden="true">
        {checked ? '✓' : ''}
      </span>
      {label}
    </button>
  );
}

/**
 * Renders the price-scale menu at the pointer.
 * @param props Menu request, chart, its settings, runtime and close
 *     callback.
 * @return Menu element.
 */
export function ScaleContextMenu({
  menu,
  chart,
  settings,
  runtime,
  onClose,
}: {
  menu: {x: number; y: number};
  chart: ChartState;
  settings: ResolvedChartSettings;
  runtime: TerminalRuntime;
  onClose: () => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const chartId = chart.chart_id;
  const scales = settings.scales;
  const patch = (value: ChartSettingsPatch) => {
    patchSettings(runtime, chartId, value);
    onClose();
  };
  const compares = (chart.compare ?? []).length > 0;
  return (
    <div
      className="j-menu chart-menu scale-menu"
      role="menu"
      aria-label={t('Price scale')}
      data-testid="scale-menu"
      // The menu point is relative to the plot; the menu opens left of the
      // pointer when the scale is on the right.
      style={{
        left: scales.placement === 'right' ? undefined : Math.max(0, menu.x),
        right: scales.placement === 'right' ? 8 : undefined,
        top: menu.y + 40,
      }}
      onPointerDown={event => void event.stopPropagation()}
    >
      <CheckItem
        label={t('Auto (fits data to screen)')}
        checked={scales.auto || autoForced(chart.price_scale)}
        disabled={autoForced(chart.price_scale)}
        testId="scale-menu-auto"
        onToggle={() => {
          toggleAutoScale(runtime, chartId, settings);
          onClose();
        }}
      />
      <CheckItem
        label={t('Lock price to bar ratio')}
        checked={scales.lock_ratio}
        testId="scale-menu-lock"
        onToggle={() =>
          void patch({
            scales: scales.lock_ratio
              ? {lock_ratio: false}
              : {lock_ratio: true, auto: false},
          })
        }
      />
      <CheckItem
        label={t('Scale price chart only')}
        checked={scales.price_only}
        testId="scale-menu-price-only"
        onToggle={() => void patch({scales: {price_only: !scales.price_only}})}
      />
      <CheckItem
        label={t('Invert scale')}
        checked={scales.invert}
        testId="scale-menu-invert"
        onToggle={() => void patch({scales: {invert: !scales.invert}})}
      />
      <div className="j-menu__sep" role="separator" />
      {SCALE_MODES.map(([mode, label]) => (
        <button
          key={mode}
          type="button"
          role="menuitemradio"
          aria-checked={chart.price_scale === mode}
          className="j-menu__item scale-menu__item"
          data-testid={`scale-menu-mode-${mode}`}
          onClick={() => {
            runtime.dispatch({
              type: 'setPriceScale',
              chartId,
              priceScale: mode,
            });
            onClose();
          }}
        >
          <span className="scale-menu__check" aria-hidden="true">
            {chart.price_scale === mode ? '•' : ''}
          </span>
          {t(label)}
        </button>
      ))}
      <div className="j-menu__sep" role="separator" />
      <button
        type="button"
        role="menuitem"
        className="j-menu__item scale-menu__item"
        data-testid="scale-menu-move"
        onClick={() =>
          void patch({
            scales: {
              placement: scales.placement === 'right' ? 'left' : 'right',
            },
          })
        }
      >
        <span className="scale-menu__check" aria-hidden="true" />
        {scales.placement === 'right'
          ? t('Move scale to left')
          : t('Move scale to right')}
      </button>
      {compares && (
        <button
          type="button"
          role="menuitem"
          className="j-menu__item scale-menu__item"
          data-testid="scale-menu-merge"
          onClick={() =>
            void patch({scales: {merge_compare: !scales.merge_compare}})
          }
        >
          <span className="scale-menu__check" aria-hidden="true" />
          {scales.merge_compare
            ? t('Unmerge compared symbols')
            : t('Merge all scales into one')}
        </button>
      )}
      <div className="j-menu__sep" role="separator" />
      <p className="chart-menu__price">{t('Labels')}</p>
      {SCALE_LABELS.map(([key, label]) => (
        <CheckItem
          key={key}
          label={t(label)}
          checked={scales.labels[key]}
          testId={`scale-menu-label-${key}`}
          onToggle={() =>
            void patch({scales: {labels: {[key]: !scales.labels[key]}}})
          }
        />
      ))}
      <div className="j-menu__sep" role="separator" />
      <button
        type="button"
        role="menuitem"
        className="j-menu__item scale-menu__item"
        data-testid="scale-menu-settings"
        onClick={() => {
          runtime.chartSettingsDialog.set({chartId, tab: 'scales'});
          onClose();
        }}
      >
        <span className="scale-menu__check" aria-hidden="true" />
        {t('Scale settings…')}
      </button>
    </div>
  );
}
