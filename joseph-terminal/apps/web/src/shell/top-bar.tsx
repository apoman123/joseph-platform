/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Top bar: brand, instrument, timeframes, chart style,
 * indicator layers, layout and sync, provenance, order mode, theme and the
 * command palette.
 *
 * Selects have visually hidden labels; icon-only buttons carry an
 * `aria-label` (overview, replay and screenshot also name their shortcut
 * from the keymap in the tooltip); toggles report their state through `aria-pressed`. Menus open
 * in popovers (see `Popover`).
 */

'use client';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {
  type ChartType,
  type LayoutId,
  type PriceScaleMode,
} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {
  Camera,
  Columns2,
  Command,
  GitCompareArrows,
  Grid2x2,
  Grid3x3,
  History,
  Keyboard,
  LayoutTemplate,
  LayoutGrid,
  Moon,
  Rows2,
  Settings,
  Square,
  Sun,
} from 'lucide-react';
import {
  MARKET_OVERVIEW_TRIGGER,
  marketOverviewAvailable,
  marketOverviewOpen,
  TOGGLE_MARKET_OVERVIEW,
} from '../features/shell/market-overview';
import {KEYBOARD_SETTINGS_COMMAND} from '../features/shell/shell-features';
import {CompareMenu} from './compare-menu';
import {openChartSettings} from './chart-settings-dialog';
import {
  BaselineLevelField,
  KagiReversalField,
  LineBreakLinesField,
  PointFigureFields,
} from './chart-style-fields';
import {ids} from './ids';
import {InstrumentSelector} from './instrument-selector';
import {IndicatorsButton} from './indicator-library';
import {LocalePicker} from './locale-picker';
import {Popover} from './popover';
import type {ChartFeedState} from './feed-status';
import {ProvenanceBadge} from './provenance';
import {useStore} from './react-bindings';
import {RenkoBrickSize} from './renko-brick-size';
import {useRuntime} from './runtime-context';
import {useShortcutLabels, withShortcut} from './shortcuts';
import {SlotInline} from './slot-host';
import {TemplatesMenu} from './templates-menu';
import {TimeframeControl} from './timeframe-menu';

/** Chart types in menu order, with their labels. */
const CHART_TYPES: ReadonlyArray<[ChartType, string]> = [
  ['candles', 'Candles'],
  ['hollow_candles', 'Hollow Candles'],
  ['bars', 'Bars'],
  ['columns', 'Columns'],
  ['line', 'Line'],
  ['line_markers', 'Line with Markers'],
  ['step_line', 'Step Line'],
  ['area', 'Area'],
  ['baseline', 'Baseline'],
  ['high_low', 'High-Low'],
  ['heikin_ashi', 'Heikin Ashi'],
  ['renko', 'Renko'],
  ['kagi', 'Kagi'],
  ['line_break', 'Line Break'],
  ['point_figure', 'Point & Figure'],
];

/** Price scale modes in menu order, with their labels. */
const SCALES: ReadonlyArray<[PriceScaleMode, string]> = [
  ['linear', 'Linear'],
  ['log', 'Logarithmic'],
  ['percent', 'Percent'],
  ['indexed', 'Indexed to 100'],
];

/** Layouts with their accessible names and icons. */
const LAYOUTS: ReadonlyArray<[LayoutId, string, typeof Square]> = [
  ['1', 'One chart', Square],
  ['2h', 'Two charts side by side', Columns2],
  ['2v', 'Two charts stacked', Rows2],
  ['4', 'Four charts', Grid2x2],
  ['8', 'Eight charts', LayoutGrid],
];

/** Feed states from worst to best, to summarize provenance across panes. */
const SEVERITY: readonly ChartFeedState[] = [
  'UNAVAILABLE',
  'STALE',
  'CONNECTING',
  'REPLAY',
  'DELAYED',
  'POLL',
  'DEMO',
  'LIVE',
  'CLOSED',
];

/**
 * Returns the worst provenance across visible panes.
 * @param states Feed state per chart id.
 * @return Worst state; `CONNECTING` when no pane reported one.
 */
export function worstFeedState(
  states: Readonly<Record<string, ChartFeedState>>
): ChartFeedState {
  const values = Object.values(states);
  for (const state of SEVERITY) {
    if (values.includes(state)) return state;
  }
  return 'CONNECTING';
}

/**
 * Renders the top bar for the active chart.
 * @return Header element.
 */
export function TopBar(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const theme = useStore(runtime.theme);
  const orderMode = useStore(runtime.orderMode);
  const feedStates = useStore(runtime.feedStates);
  const replayStates = useStore(runtime.replay);
  const chart = activeChart(workspace);
  const replaying = replayStates[chart.chart_id] !== undefined;
  const chartId = chart.chart_id;
  const heatmap = chart.view_type === 'heatmap';
  // The overview's trigger and state exist only while its feature is on.
  const statuses = useStore(runtime.registry.status);
  const overviewAvailable = marketOverviewAvailable(statuses);
  const overview = overviewAvailable && marketOverviewOpen(workspace);
  const run = (id: string) =>
    void runtime.commands.execute(id).catch(() => undefined);
  const shortcut = useShortcutLabels();
  return (
    <header className="topbar">
      <div className="brand" aria-label="Joseph Terminal">
        <span className="brand__mark" aria-hidden="true">
          J
        </span>
        <span className="brand__word">Joseph</span>
      </div>
      {heatmap && !overview ? (
        <strong>{t('Heatmap')}</strong>
      ) : (
        <InstrumentSelector
          instrumentId={chart.instrument_id}
          searchCommand
          onSelect={instrumentId =>
            // Over the overview the active tab may be a heatmap, so open a
            // chart of the symbol (as a heatmap tile does) instead.
            void runtime.dispatch(
              overview
                ? {
                    type: 'addChart',
                    chartId: `chart-${ids.next()}`,
                    instrumentId,
                    viewType: 'candles',
                  }
                : {type: 'setInstrument', chartId, instrumentId}
            )
          }
        />
      )}
      {!heatmap && !overview && (
        <>
          <TimeframeControl chart={chart} />
          <span className="topbar__divider" aria-hidden="true" />
          <label className="sr-only" htmlFor="chart-type">
            {t('Chart style')}
          </label>
          <select
            id="chart-type"
            className="j-select topbar__select"
            value={chart.chart_type}
            // The options are exactly `CHART_TYPES`.
            onChange={e =>
              void runtime.dispatch({
                type: 'setChartType',
                chartId,
                chartType: e.target.value as ChartType,
              })
            }
          >
            {CHART_TYPES.map(([value, label]) => (
              <option key={value} value={value}>
                {t(label)}
              </option>
            ))}
          </select>
          {chart.chart_type === 'renko' && <RenkoBrickSize chart={chart} />}
          {chart.chart_type === 'baseline' && (
            <BaselineLevelField chart={chart} />
          )}
          {chart.chart_type === 'kagi' && <KagiReversalField chart={chart} />}
          {chart.chart_type === 'line_break' && (
            <LineBreakLinesField chart={chart} />
          )}
          {chart.chart_type === 'point_figure' && (
            <PointFigureFields chart={chart} />
          )}
          <label className="sr-only" htmlFor="price-scale">
            {t('Price scale')}
          </label>
          <select
            id="price-scale"
            className="j-select topbar__select topbar__select--narrow"
            value={chart.price_scale}
            // The options are exactly `SCALES`.
            onChange={e =>
              void runtime.dispatch({
                type: 'setPriceScale',
                chartId,
                priceScale: e.target.value as PriceScaleMode,
              })
            }
          >
            {SCALES.map(([value, label]) => (
              <option key={value} value={value}>
                {t(label)}
              </option>
            ))}
          </select>
          <IndicatorsButton chart={chart} />
        </>
      )}
      {overviewAvailable && (
        <button
          id={MARKET_OVERVIEW_TRIGGER}
          type="button"
          className="j-btn j-btn--ghost j-btn--icon"
          aria-label={t('Market overview')}
          aria-keyshortcuts={shortcut(TOGGLE_MARKET_OVERVIEW)}
          aria-pressed={overview}
          title={withShortcut(
            t('Market overview'),
            shortcut(TOGGLE_MARKET_OVERVIEW)
          )}
          onClick={() => void run(TOGGLE_MARKET_OVERVIEW)}
        >
          <Grid3x3 size={16} aria-hidden="true" />
        </button>
      )}
      <Popover
        ariaLabel={t('Chart layout')}
        testId="layout-menu"
        label={
          <>
            <LayoutGrid size={16} aria-hidden="true" />
            <span>{t('Layout')}</span>
          </>
        }
      >
        {close => (
          <div className="layout-menu">
            <div
              className="layout-menu__grid"
              role="group"
              aria-label={t('Layout')}
            >
              {LAYOUTS.map(([layout, label, layoutIcon]) => {
                const LayoutIcon = layoutIcon;
                return (
                  <button
                    key={layout}
                    type="button"
                    className="j-btn j-btn--icon"
                    aria-label={t(label)}
                    title={t(label)}
                    aria-pressed={workspace.layout === layout}
                    data-testid={`layout-${layout}`}
                    onClick={() => {
                      runtime.dispatch({type: 'setLayout', layout});
                      close();
                    }}
                  >
                    <LayoutIcon size={16} aria-hidden="true" />
                  </button>
                );
              })}
            </div>
            <div className="j-menu__sep" />
            <p className="layers-menu__note">{t('Keep charts in step')}</p>
            {(
              ['crosshair', 'instrument', 'timeframe', 'viewport'] as const
            ).map(key => (
              <label key={key} className="j-check layers-menu__item">
                <input
                  type="checkbox"
                  checked={workspace.sync[key]}
                  data-testid={`sync-${key}`}
                  onChange={() =>
                    void runtime.dispatch({
                      type: 'setSync',
                      key,
                      value: !workspace.sync[key],
                    })
                  }
                />
                {t('Sync {{key}}', {key})}
              </label>
            ))}
          </div>
        )}
      </Popover>
      {!heatmap && !overview && (
        <>
          <Popover
            ariaLabel={t('Compare symbols')}
            triggerLabel={t('Compare symbols')}
            testId="compare-menu"
            className="j-btn j-btn--ghost j-btn--icon"
            label={<GitCompareArrows size={16} aria-hidden="true" />}
          >
            {() => <CompareMenu chart={chart} />}
          </Popover>
          <Popover
            ariaLabel={t('Chart templates')}
            triggerLabel={t('Chart templates')}
            testId="templates-menu"
            label={<LayoutTemplate size={16} aria-hidden="true" />}
            className="j-btn j-btn--ghost j-btn--icon"
          >
            {close => <TemplatesMenu chart={chart} close={close} />}
          </Popover>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon"
            aria-label={t('Bar replay')}
            aria-pressed={replaying}
            title={withShortcut(
              t('Bar replay'),
              shortcut('chart.replay.toggle')
            )}
            data-testid="replay-toggle"
            onClick={() => void run('chart.replay.toggle')}
          >
            <History size={16} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon"
            aria-label={t('Chart settings')}
            title={t('Chart settings')}
            data-testid="chart-settings-open"
            onClick={() => void openChartSettings(runtime)}
          >
            <Settings size={16} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon"
            aria-label={t('Download chart screenshot')}
            title={withShortcut(t('Screenshot'), shortcut('chart.screenshot'))}
            data-testid="screenshot"
            onClick={() => void run('chart.screenshot')}
          >
            <Camera size={16} aria-hidden="true" />
          </button>
        </>
      )}
      <div className="topbar__spacer" />
      {!heatmap && !overview && <SlotInline slot="toolbar" />}
      {/* With every chart detached, provenance shows in the pop-outs. */}
      {Object.keys(feedStates).length > 0 && (
        <ProvenanceBadge state={worstFeedState(feedStates)} />
      )}
      <span
        className={`j-badge ${orderMode === 'LIVE' ? 'j-badge--ask' : ''}`}
        title={t(
          'Order mode. Live trading stays off until the execution engine reports it is available and you consent.'
        )}
        data-testid="order-mode"
      >
        {orderMode === 'PAPER'
          ? t('Paper trading')
          : orderMode === 'SHADOW'
            ? t('Shadow mode')
            : t('Live trading')}
      </span>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon"
        aria-label={
          theme === 'dark'
            ? t('Switch to daylight theme')
            : t('Switch to night theme')
        }
        data-testid="theme-toggle"
        onClick={() => void run('theme.toggle')}
      >
        {theme === 'dark' ? (
          <Sun size={16} aria-hidden="true" />
        ) : (
          <Moon size={16} aria-hidden="true" />
        )}
      </button>
      <LocalePicker />
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon"
        aria-label={t('Keyboard shortcuts')}
        title={t('Keyboard shortcuts')}
        data-testid="keyboard-shortcuts-trigger"
        onClick={() => void run(KEYBOARD_SETTINGS_COMMAND)}
      >
        <Keyboard size={16} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="j-btn j-btn--ghost palette-trigger"
        aria-label={t('Open command palette')}
        data-testid="palette-trigger"
        onClick={() => void run('palette.open')}
      >
        <Command size={14} aria-hidden="true" />
        <kbd>K</kbd>
      </button>
    </header>
  );
}
