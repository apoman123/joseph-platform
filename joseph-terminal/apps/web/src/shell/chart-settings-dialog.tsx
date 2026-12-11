/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart settings dialog (TradingView's Chart settings):
 * Symbol, Status line, Scales and lines, Canvas, Trading and Events tabs.
 *
 * Every change shows on the chart at once and is saved in the chart's
 * settings; Cancel, Escape or a press outside restore the settings the
 * dialog opened with, OK keeps them. Colours apply to the theme shown and
 * each theme keeps its own. The footer applies the settings to every chart
 * of every workspace, saves them as the defaults of new charts, applies
 * those defaults, or resets the chart to the factory defaults. Features add
 * their own options (trading overlays, alerts) through the `chart-settings`
 * slot, shown on the Trading tab.
 */

'use client';
import {themeFromCss} from '@joseph/chart-core';
import {
  parseInstrumentId,
  type ChartSettings,
  type ChartState,
} from '@joseph/contracts';
import {
  activeChart,
  resolveChartSettings,
  type ChartColorKey,
  type ChartSettingsPatch,
  type ResolvedChartSettings,
} from '@joseph/terminal-shell';
import {RotateCcw, X} from 'lucide-react';
import {
  useEffect,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
} from 'react';
import type {ChartSettingsTab, TerminalRuntime} from '../composition/runtime';
import {shellManifest} from '../features/shell/manifest';
import {
  appearanceFor,
  largeNumberStyle,
  timeZoneChoices,
  type LargeNumberStyle,
} from './chart-appearance';
import {marketGroupOf, type MarketGroup} from './markets';
import {SCALE_LABELS, autoForced, toggleAutoScale} from './price-scale-menu';
import {useStore, type WebFeature} from './react-bindings';
import {useRuntime} from './runtime-context';
import {SlotInline} from './slot-host';

/** Tabs in order with their titles. */
const TABS: ReadonlyArray<[ChartSettingsTab, string]> = [
  ['symbol', 'Symbol'],
  ['status', 'Status line'],
  ['scales', 'Scales and lines'],
  ['canvas', 'Canvas'],
  ['trading', 'Trading'],
  ['events', 'Events'],
];

/** Status line switches in order. */
const STATUS_ITEMS: ReadonlyArray<
  [keyof ResolvedChartSettings['status_line'], string]
> = [
  ['title', 'Title'],
  ['ohlc', 'Open, high, low, close'],
  ['change', 'Bar change values'],
  ['volume', 'Volume'],
  ['indicator_titles', 'Indicator titles'],
  ['indicator_inputs', 'Indicator inputs'],
  ['indicator_values', 'Indicator values'],
];

/** Market groups by label, for the large-number setting. */
const GROUP_LABELS: Readonly<Record<MarketGroup, string>> = {
  crypto: 'crypto',
  rwa: 'real-world assets',
  tw: 'Taiwan stocks',
  us: 'US stocks',
  in: 'India stocks',
  bonds: 'bonds and rates',
};

/**
 * Reads a CSS custom property from the document root.
 * @param name Property name.
 * @return Value; empty when unset.
 */
function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name);
}

/**
 * Returns a colour as a `#rrggbb` value for a colour input.
 * @param color CSS colour; `#rrggbbaa` loses its alpha, others give black.
 * @return Hex colour.
 */
function inputColor(color: string): string {
  return /^#[0-9a-fA-F]{6}/.test(color) ? color.slice(0, 7) : '#000000';
}

/**
 * Renders a labelled check box.
 * @param props Label, state, test id and change handler.
 * @return Label element.
 */
function Check({
  label,
  checked,
  testId,
  onChange,
  children,
}: {
  label: string;
  checked: boolean;
  testId: string;
  onChange: (checked: boolean) => void;
  children?: ReactNode;
}): ReactElement {
  return (
    <div className="indicator-dialog__row">
      <label className="j-check indicator-dialog__row-name">
        <input
          type="checkbox"
          checked={checked}
          data-testid={testId}
          onChange={event => void onChange(event.target.checked)}
        />
        {label}
      </label>
      {children}
    </div>
  );
}

/**
 * Edits the chart settings of one chart.
 * @param props Chart, the tab shown first and the close callback.
 * @return Dialog.
 */
function ChartSettingsDialogBody({
  chart,
  initialTab,
  onClose,
}: {
  chart: ChartState;
  initialTab: ChartSettingsTab;
  onClose: () => void;
}): ReactElement {
  const runtime = useRuntime();
  const themeName = useStore(runtime.theme);
  const largeNumbers = useStore(runtime.largeNumbers);
  const [tab, setTab] = useState<ChartSettingsTab>(initialTab);
  const [instrumentGroup, setInstrumentGroup] = useState<MarketGroup | null>(
    null
  );
  const chartId = chart.chart_id;
  const original = useRef<ChartSettings | null>(
    chart.settings ? structuredClone(chart.settings) : null
  );
  const originalNumbers = useRef(largeNumbers);
  const dialog = useRef<HTMLDivElement>(null);
  const s = resolveChartSettings(chart.settings);
  const look = appearanceFor(
    chart.settings,
    themeFromCss(cssVar),
    themeName,
    ''
  );
  const patch = (value: ChartSettingsPatch) =>
    void runtime.dispatch({type: 'patchChartSettings', chartId, patch: value});
  const setColor = (key: ChartColorKey, value: string | null) =>
    void patch({colors: {[themeName]: {[key]: value}}});
  const userColors = chart.settings?.colors?.[themeName] ?? {};
  const cancel = () => {
    runtime.dispatch({
      type: 'setChartSettings',
      chartId,
      settings: original.current,
    });
    runtime.largeNumbers.set(originalNumbers.current);
    onClose();
  };
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;
  useEffect(() => {
    dialog.current
      ?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')
      ?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') cancelRef.current();
    };
    window.addEventListener('keydown', onKey);
    return () => void window.removeEventListener('keydown', onKey);
  }, []);
  useEffect(() => {
    let alive = true;
    const {venue, venueMarketId} = parseInstrumentId(chart.instrument_id);
    void runtime.clients.market
      .listInstruments({venue, q: venueMarketId})
      .then(list => {
        const found = list.instruments.find(
          i => i.instrument_id === chart.instrument_id
        );
        if (alive && found) setInstrumentGroup(marketGroupOf(found));
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [chart.instrument_id, runtime]);

  /**
   * Renders a colour input with a reset to the theme's colour.
   * @param key Colour key.
   * @param label Accessible name.
   * @param shown Colour in force.
   * @return Input group.
   */
  const color = (key: ChartColorKey, label: string, shown: string) => (
    <span className="indicator-dialog__color">
      <input
        type="color"
        aria-label={label}
        data-testid={`chart-color-${key}`}
        value={inputColor(shown)}
        onChange={event => void setColor(key, event.target.value)}
      />
      {userColors[key] !== undefined && (
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
          aria-label={`${label}: use the theme colour`}
          onClick={() => void setColor(key, null)}
        >
          <RotateCcw size={12} aria-hidden="true" />
        </button>
      )}
    </span>
  );
  const numberStyle = largeNumberStyle(largeNumbers, instrumentGroup);
  const zoneChoices = timeZoneChoices();
  const zoneKnown = zoneChoices.some(c => c.value === s.symbol.time_zone);

  return (
    <div className="dialog-backdrop" onPointerDown={cancel}>
      <div
        ref={dialog}
        className="dialog chart-settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="chart-settings-title"
        data-testid="chart-settings"
        onPointerDown={event => void event.stopPropagation()}
      >
        <header className="dialog__head">
          <h2 id="chart-settings-title">Chart settings</h2>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
            aria-label="Close chart settings"
            onClick={cancel}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </header>
        <form
          className="dialog__body"
          noValidate
          onSubmit={event => {
            event.preventDefault();
            onClose();
          }}
        >
          <div
            className="indicator-dialog__tabs"
            role="tablist"
            aria-label="Chart settings sections"
          >
            {TABS.map(([id, title]) => (
              <button
                key={id}
                type="button"
                role="tab"
                id={`chart-settings-tab-${id}`}
                aria-controls={`chart-settings-panel-${id}`}
                aria-selected={tab === id}
                tabIndex={tab === id ? 0 : -1}
                data-testid={`chart-settings-tab-${id}`}
                className="indicator-dialog__tab"
                onClick={() => void setTab(id)}
              >
                {title}
              </button>
            ))}
          </div>
          <div
            id={`chart-settings-panel-${tab}`}
            role="tabpanel"
            aria-labelledby={`chart-settings-tab-${tab}`}
            className="indicator-dialog__panel"
          >
            {tab === 'symbol' && (
              <>
                <fieldset className="indicator-dialog__group">
                  <legend>Bars</legend>
                  <Check
                    label="Body"
                    checked={s.symbol.body_visible}
                    testId="chart-setting-body"
                    onChange={on => void patch({symbol: {body_visible: on}})}
                  >
                    {color('up', 'Rising body colour', look.colors.up)}
                    {color('down', 'Falling body colour', look.colors.down)}
                  </Check>
                  <Check
                    label="Borders"
                    checked={s.symbol.borders_visible}
                    testId="chart-setting-borders"
                    onChange={on => void patch({symbol: {borders_visible: on}})}
                  >
                    {color(
                      'border_up',
                      'Rising border colour',
                      look.colors.borderUp
                    )}
                    {color(
                      'border_down',
                      'Falling border colour',
                      look.colors.borderDown
                    )}
                  </Check>
                  <Check
                    label="Wick"
                    checked={s.symbol.wicks_visible}
                    testId="chart-setting-wicks"
                    onChange={on => void patch({symbol: {wicks_visible: on}})}
                  >
                    {color('wick_up', 'Rising wick colour', look.colors.wickUp)}
                    {color(
                      'wick_down',
                      'Falling wick colour',
                      look.colors.wickDown
                    )}
                  </Check>
                  <Check
                    label="Colour bars on the previous close"
                    checked={s.symbol.color_on_previous_close}
                    testId="chart-setting-prev-close-colors"
                    onChange={on =>
                      void patch({symbol: {color_on_previous_close: on}})
                    }
                  />
                  <div className="indicator-dialog__row">
                    <span className="indicator-dialog__row-name">
                      Line and area
                    </span>
                    {color('line', 'Line colour', look.colors.line)}
                    <select
                      className="j-select"
                      aria-label="Line width"
                      value={s.symbol.line_width}
                      onChange={event =>
                        void patch({
                          symbol: {line_width: Number(event.target.value)},
                        })
                      }
                    >
                      {[1, 2, 3, 4].map(width => (
                        <option key={width} value={width}>
                          {width}px
                        </option>
                      ))}
                    </select>
                  </div>
                </fieldset>
                <fieldset className="indicator-dialog__group">
                  <legend>Data</legend>
                  <div className="indicator-dialog__row">
                    <label
                      className="indicator-dialog__row-name"
                      htmlFor="chart-precision"
                    >
                      Precision
                    </label>
                    <select
                      id="chart-precision"
                      className="j-select"
                      data-testid="chart-setting-precision"
                      value={s.symbol.precision ?? 'default'}
                      onChange={event =>
                        void patch({
                          symbol: {
                            precision:
                              event.target.value === 'default'
                                ? null
                                : Number(event.target.value),
                          },
                        })
                      }
                    >
                      <option value="default">Default (tick size)</option>
                      {Array.from({length: 11}, (_, d) => (
                        <option key={d} value={d}>
                          {d === 0 ? '1' : `1/${10 ** d}`} ({d} decimals)
                        </option>
                      ))}
                    </select>
                  </div>
                  <div className="indicator-dialog__row">
                    <label
                      className="indicator-dialog__row-name"
                      htmlFor="chart-time-zone"
                    >
                      Time zone
                    </label>
                    <select
                      id="chart-time-zone"
                      className="j-select"
                      data-testid="chart-setting-time-zone"
                      value={s.symbol.time_zone}
                      onChange={event =>
                        void patch({symbol: {time_zone: event.target.value}})
                      }
                    >
                      {!zoneKnown && (
                        <option value={s.symbol.time_zone}>
                          {s.symbol.time_zone}
                        </option>
                      )}
                      {zoneChoices.map(choice => (
                        <option key={choice.value} value={choice.value}>
                          {choice.label}
                        </option>
                      ))}
                    </select>
                  </div>
                  {instrumentGroup && (
                    <div className="indicator-dialog__row">
                      <label
                        className="indicator-dialog__row-name"
                        htmlFor="chart-large-numbers"
                      >
                        Large numbers ({GROUP_LABELS[instrumentGroup]})
                      </label>
                      <select
                        id="chart-large-numbers"
                        className="j-select"
                        data-testid="chart-setting-large-numbers"
                        value={numberStyle}
                        onChange={event =>
                          void runtime.largeNumbers.update(styles => ({
                            ...styles,
                            [instrumentGroup]: event.target
                              .value as LargeNumberStyle,
                          }))
                        }
                      >
                        <option value="western">Thousands, millions</option>
                        <option value="indian">Lakhs, crores</option>
                      </select>
                    </div>
                  )}
                </fieldset>
              </>
            )}
            {tab === 'status' && (
              <fieldset className="indicator-dialog__group">
                <legend>Status line</legend>
                {STATUS_ITEMS.map(([key, label]) => (
                  <Check
                    key={key}
                    label={label}
                    checked={s.status_line[key]}
                    testId={`chart-setting-status-${key}`}
                    onChange={on => void patch({status_line: {[key]: on}})}
                  />
                ))}
              </fieldset>
            )}
            {tab === 'scales' && (
              <>
                <fieldset className="indicator-dialog__group">
                  <legend>Price scale</legend>
                  <Check
                    label="Auto (fits data to screen)"
                    checked={s.scales.auto || autoForced(chart.price_scale)}
                    testId="chart-setting-auto"
                    onChange={() => void toggleAutoScale(runtime, chartId, s)}
                  />
                  <Check
                    label="Lock price to bar ratio"
                    checked={s.scales.lock_ratio}
                    testId="chart-setting-lock"
                    onChange={on =>
                      void patch({
                        scales: on
                          ? {lock_ratio: true, auto: false}
                          : {lock_ratio: false},
                      })
                    }
                  />
                  <Check
                    label="Scale price chart only"
                    checked={s.scales.price_only}
                    testId="chart-setting-price-only"
                    onChange={on => void patch({scales: {price_only: on}})}
                  />
                  <Check
                    label="Invert scale"
                    checked={s.scales.invert}
                    testId="chart-setting-invert"
                    onChange={on => void patch({scales: {invert: on}})}
                  />
                  <div className="indicator-dialog__row">
                    <label
                      className="indicator-dialog__row-name"
                      htmlFor="chart-scale-placement"
                    >
                      Scale placement
                    </label>
                    <select
                      id="chart-scale-placement"
                      className="j-select"
                      data-testid="chart-setting-placement"
                      value={s.scales.placement}
                      onChange={event =>
                        void patch({
                          scales: {
                            placement:
                              event.target.value === 'left' ? 'left' : 'right',
                          },
                        })
                      }
                    >
                      <option value="right">Right</option>
                      <option value="left">Left</option>
                    </select>
                  </div>
                </fieldset>
                <fieldset className="indicator-dialog__group">
                  <legend>Labels on the price scale</legend>
                  {SCALE_LABELS.map(([key, label]) => (
                    <Check
                      key={key}
                      label={label}
                      checked={s.scales.labels[key]}
                      testId={`chart-setting-label-${key}`}
                      onChange={on =>
                        void patch({scales: {labels: {[key]: on}}})
                      }
                    />
                  ))}
                </fieldset>
                <fieldset className="indicator-dialog__group">
                  <legend>Lines</legend>
                  <Check
                    label="Vertical grid lines"
                    checked={s.lines.grid_vert}
                    testId="chart-setting-grid-vert"
                    onChange={on => void patch({lines: {grid_vert: on}})}
                  >
                    {color(
                      'grid_vert',
                      'Vertical grid colour',
                      look.colors.gridVert
                    )}
                  </Check>
                  <Check
                    label="Horizontal grid lines"
                    checked={s.lines.grid_horz}
                    testId="chart-setting-grid-horz"
                    onChange={on => void patch({lines: {grid_horz: on}})}
                  >
                    {color(
                      'grid_horz',
                      'Horizontal grid colour',
                      look.colors.gridHorz
                    )}
                  </Check>
                  <div className="indicator-dialog__row">
                    <span className="indicator-dialog__row-name">
                      Crosshair
                    </span>
                    {color(
                      'crosshair',
                      'Crosshair colour',
                      look.colors.crosshair
                    )}
                    <select
                      className="j-select"
                      aria-label="Crosshair style"
                      data-testid="chart-setting-crosshair-style"
                      value={s.lines.crosshair_style}
                      onChange={event =>
                        void patch({
                          lines: {
                            crosshair_style: event.target.value as
                              'solid' | 'dashed' | 'dotted',
                          },
                        })
                      }
                    >
                      <option value="solid">Solid</option>
                      <option value="dashed">Dashed</option>
                      <option value="dotted">Dotted</option>
                    </select>
                  </div>
                  <Check
                    label="Watermark (symbol and interval)"
                    checked={s.lines.watermark}
                    testId="chart-setting-watermark"
                    onChange={on => void patch({lines: {watermark: on}})}
                  >
                    {color(
                      'watermark',
                      'Watermark colour',
                      look.colors.watermark
                    )}
                  </Check>
                  <div className="indicator-dialog__row">
                    <span className="indicator-dialog__row-name">
                      Scale text and lines
                    </span>
                    {color('scale_text', 'Scale text colour', look.colors.text)}
                    {color(
                      'scale_lines',
                      'Scale lines colour',
                      look.colors.border
                    )}
                    <select
                      className="j-select"
                      aria-label="Scale text size"
                      data-testid="chart-setting-text-size"
                      value={s.lines.text_size}
                      onChange={event =>
                        void patch({
                          lines: {text_size: Number(event.target.value)},
                        })
                      }
                    >
                      {[9, 10, 11, 12, 13, 14, 16].map(size => (
                        <option key={size} value={size}>
                          {size}px
                        </option>
                      ))}
                    </select>
                  </div>
                </fieldset>
              </>
            )}
            {tab === 'canvas' && (
              <>
                <fieldset className="indicator-dialog__group">
                  <legend>Background</legend>
                  <div className="indicator-dialog__row">
                    <select
                      className="j-select"
                      aria-label="Background fill"
                      data-testid="chart-setting-background"
                      value={s.canvas.background}
                      onChange={event =>
                        void patch({
                          canvas: {
                            background:
                              event.target.value === 'gradient'
                                ? 'gradient'
                                : 'solid',
                          },
                        })
                      }
                    >
                      <option value="solid">Solid</option>
                      <option value="gradient">Gradient</option>
                    </select>
                    {color(
                      'background',
                      s.canvas.background === 'gradient'
                        ? 'Background top colour'
                        : 'Background colour',
                      look.colors.background
                    )}
                    {s.canvas.background === 'gradient' &&
                      color(
                        'background_bottom',
                        'Background bottom colour',
                        look.colors.backgroundBottom ?? look.colors.background
                      )}
                  </div>
                </fieldset>
                <fieldset className="indicator-dialog__group">
                  <legend>Margins</legend>
                  {(
                    [
                      ['margin_top', 'Top (% of the pane)', 40],
                      ['margin_bottom', 'Bottom (% of the pane)', 40],
                      ['margin_right', 'Right (bars)', 100],
                    ] as const
                  ).map(([key, label, max]) => (
                    <div key={key} className="indicator-dialog__row">
                      <label
                        className="indicator-dialog__row-name"
                        htmlFor={`chart-${key}`}
                      >
                        {label}
                      </label>
                      <input
                        id={`chart-${key}`}
                        className="j-input indicator-dialog__number"
                        type="number"
                        min={0}
                        max={max}
                        step={1}
                        data-testid={`chart-setting-${key}`}
                        value={s.canvas[key]}
                        onChange={event => {
                          const value = Math.round(Number(event.target.value));
                          if (Number.isFinite(value)) {
                            patch({
                              canvas: {
                                [key]: Math.max(0, Math.min(max, value)),
                              },
                            });
                          }
                        }}
                      />
                    </div>
                  ))}
                </fieldset>
                <p className="indicator-dialog__help">
                  Colours apply to the{' '}
                  {themeName === 'dark' ? 'night' : 'daylight'} theme; the other
                  theme keeps its own.
                </p>
              </>
            )}
            {tab === 'trading' && (
              <fieldset className="indicator-dialog__group">
                <legend>Trading on the chart</legend>
                <Check
                  label="Positions"
                  checked={s.trading.positions}
                  testId="chart-setting-positions"
                  onChange={on => void patch({trading: {positions: on}})}
                />
                <Check
                  label="Orders"
                  checked={s.trading.orders}
                  testId="chart-setting-orders"
                  onChange={on => void patch({trading: {orders: on}})}
                />
                <SlotInline slot="chart-settings" />
              </fieldset>
            )}
            {tab === 'events' && (
              <fieldset className="indicator-dialog__group">
                <legend>Events</legend>
                <Check
                  label="Session breaks"
                  checked={chart.session_separators === true}
                  testId="chart-setting-session-breaks"
                  onChange={() =>
                    void runtime.dispatch({
                      type: 'toggleSessionSeparators',
                      chartId,
                    })
                  }
                />
                <Check
                  label="Strategy executions"
                  checked={s.events.executions}
                  testId="chart-setting-executions"
                  onChange={on => void patch({events: {executions: on}})}
                />
              </fieldset>
            )}
          </div>
          <footer className="dialog__foot chart-settings-dialog__foot">
            <select
              className="j-select"
              aria-label="Template"
              data-testid="chart-settings-template"
              value=""
              onChange={event => {
                const choice = event.target.value;
                if (choice === 'save-default') {
                  runtime.chartDefaults.save(chart.settings);
                  runtime.notifier.notify(
                    'New charts will open with these settings',
                    'success'
                  );
                } else if (choice === 'apply-default') {
                  runtime.dispatch({
                    type: 'setChartSettings',
                    chartId,
                    settings: runtime.chartDefaults.load() ?? null,
                  });
                } else if (choice === 'factory') {
                  runtime.dispatch({
                    type: 'setChartSettings',
                    chartId,
                    settings: null,
                  });
                }
              }}
            >
              <option value="" disabled>
                Template…
              </option>
              <option value="apply-default">Apply my defaults</option>
              <option value="save-default">Save as my defaults</option>
              <option value="factory">Reset to factory defaults</option>
            </select>
            <button
              type="button"
              className="j-btn"
              data-testid="chart-settings-apply-all"
              title="Give every chart of every workspace these settings"
              onClick={() => {
                runtime.dispatchWorkspaces({
                  type: 'applyChartSettings',
                  settings: chart.settings ?? null,
                });
                runtime.notifier.notify(
                  'Applied these settings to every chart',
                  'success'
                );
              }}
            >
              Apply to all charts
            </button>
            <span className="dialog__spacer" />
            <button
              type="button"
              className="j-btn"
              data-testid="chart-settings-cancel"
              onClick={cancel}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="j-btn j-btn--primary"
              data-testid="chart-settings-ok"
            >
              OK
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}

/**
 * Renders the chart settings dialog while one is requested.
 * @return Dialog, or null.
 */
export function ChartSettingsDialog(): ReactElement | null {
  const runtime = useRuntime();
  const request = useStore(runtime.chartSettingsDialog);
  const workspace = useStore(runtime.workspace);
  if (!request) return null;
  const chart = workspace.charts.find(c => c.chart_id === request.chartId);
  if (!chart) return null;
  return (
    <ChartSettingsDialogBody
      key={chart.chart_id}
      chart={chart}
      initialTab={request.tab}
      onClose={() => void runtime.chartSettingsDialog.set(null)}
    />
  );
}

/**
 * Opens the chart settings of the active chart.
 * @param runtime Runtime.
 * @param tab Tab shown first.
 */
export function openChartSettings(
  runtime: TerminalRuntime,
  tab: ChartSettingsTab = 'symbol'
): void {
  const chart = activeChart(runtime.workspace.get());
  if (chart.view_type === 'heatmap') return;
  runtime.chartSettingsDialog.set({chartId: chart.chart_id, tab});
}

/**
 * Creates the chart settings feature: the commands that open the dialog
 * and toggle the price scale's inversion, ratio lock and indexed mode.
 * @param runtime Runtime.
 * @return Feature.
 */
export function chartSettingsFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.chart-settings',
      'Chart settings',
      'Chart settings dialog and price-scale commands.',
      {uiSlots: []}
    ),
    activate(ctx) {
      const active = () => activeChart(runtime.workspace.get());
      const patch = (
        change: (s: ResolvedChartSettings) => ChartSettingsPatch
      ) => {
        const chart = active();
        runtime.dispatch({
          type: 'patchChartSettings',
          chartId: chart.chart_id,
          patch: change(resolveChartSettings(chart.settings)),
        });
      };
      const commands = [
        {
          id: 'chart.settings.open',
          title: 'Chart settings',
          run: () => void openChartSettings(runtime),
        },
        {
          id: 'chart.scale.invert',
          title: 'Invert the price scale',
          run: () => void patch(s => ({scales: {invert: !s.scales.invert}})),
        },
        {
          id: 'chart.scale.lock',
          title: 'Lock the price to bar ratio',
          run: () =>
            void patch(s => ({
              scales: s.scales.lock_ratio
                ? {lock_ratio: false}
                : {lock_ratio: true, auto: false},
            })),
        },
        {
          id: 'chart.scale.indexed',
          title: 'Toggle the indexed-to-100 price scale',
          run: () => {
            const chart = active();
            runtime.dispatch({
              type: 'setPriceScale',
              chartId: chart.chart_id,
              priceScale:
                chart.price_scale === 'indexed' ? 'linear' : 'indexed',
            });
          },
        },
      ];
      const disposers = commands.map(command => ctx.commands.register(command));
      return () => {
        for (const dispose of disposers) {
          dispose();
        }
      };
    },
  };
}
