/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report (TradingView's Strategy Tester) in the
 * bottom dock, laid out like TradingView: the Metrics tab with the key
 * stats, the return details (overview with the equity chart, returns,
 * benchmarking and risk-adjusted performance), the trades analysis
 * (profit distribution, outcomes, streaks and time patterns), the equity
 * run-ups and drawdowns, the capital efficiency, the Monte Carlo fan
 * chart, the rolling windows, the seasonality and the trade outcomes,
 * with an All/Long/Short switch; the Trades tab with TradingView's
 * columns, a column setup, sorting and the CSV export; and the Properties
 * the run used.
 * The header carries the run controls — testing period, initial capital,
 * account currency, deep backtest and the buy-and-hold overlay — and the
 * Strategy Properties dialog reruns the strategy with changed properties,
 * saved per study in the workspace.
 */

'use client';
import type {
  BacktestReport,
  BacktestSideStats,
  BacktestTradeRow,
  StudyStrategySettings,
  Timeframe,
  WorkspaceDocument,
} from '@joseph/contracts';
import {createStore} from '@joseph/feature-registry';
import {activeChart} from '@joseph/terminal-shell';
import {Download, Settings2} from 'lucide-react';
import {useEffect, useMemo, useState, type ReactNode} from 'react';
import {pythonState} from '../../shell/python-state';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {useOptionalRuntime} from '../../shell/runtime-context';
import type {TerminalRuntime} from '../../composition/runtime';
import {BacktestAnalyticsView} from '../backtest-analytics/analytics-view';
import {EmptyState, Notice} from '../trading/ui/primitives';
import {BenchmarkChart} from './benchmark';
import {EquityChart} from './equity-chart';
import {MonteCarloChart} from './monte-carlo';
import {OutcomesChart} from './outcomes';
import {RollingChart} from './rolling-chart';
import {SeasonalityChart} from './seasonality';
import {
  SIDE_LABELS,
  TRADE_COLUMNS,
  bestTimeBucket,
  benchmarkingRows,
  capitalEfficiencyRows,
  dateTime,
  excursionRows,
  exportName,
  formatCell,
  formatMoney,
  formatPercent,
  formatPlain,
  formatQty,
  marginRows,
  metricsCsv,
  outcomeCounts,
  periodRows,
  profitHistogram,
  profitStructure,
  propertiesRows,
  returnsRows,
  reportCurrency,
  reportWorkbook,
  riskAdjustedRows,
  sideColumns,
  streakSummary,
  timeBuckets,
  timeBucketLabel,
  tradeDuration,
  tradeListRows,
  tradesCsv,
  visibleColumns,
  type ColumnSetup,
  type MetricDisplay,
  type MetricRow,
  type MetricSide,
  type TimeDimension,
  type TradeColumn,
  type TradeColumnId,
  type TradeListRow,
  type TradeSort,
  type TradeSortKey,
} from './report-model';
import {reportSources, strategyView, type ReportSource} from './report-sources';
import type {StrategyController} from './strategy-store';
import {StrategyPropertiesDialog} from './strategy-properties-dialog';
import {
  CURRENCIES,
  DEFAULT_MARKS,
  DEFAULT_SETTINGS,
  argsFromProps,
  fromDateInput,
  toDateInput,
  type StrategyArgs,
} from './strategy-properties';
import {xlsxWorkbook} from './xlsx';
import styles from './report.module.css';

/** Props of the report panel. */
export interface StrategyReportPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Strategy panel controller (its backtest is one source). */
  controller: StrategyController;
}

/** Report tabs, TradingView's three. */
type ReportTab = 'metrics' | 'trades' | 'properties' | 'analytics';

/** Tab ids and labels in TradingView's order. */
const TABS: ReadonlyArray<readonly [ReportTab, string]> = [
  ['metrics', 'Metrics'],
  ['trades', 'Trades'],
  ['properties', 'Properties'],
  ['analytics', 'Analytics'],
];

/** Sub-tabs of the Return details section. */
type DetailTab = 'overview' | 'returns' | 'benchmark' | 'risk';

/** Sub-tab ids and labels. */
const DETAIL_TABS: ReadonlyArray<readonly [DetailTab, string]> = [
  ['overview', 'Overview'],
  ['returns', 'Returns'],
  ['benchmark', 'Benchmarking'],
  ['risk', 'Risk-adjusted'],
];

/** Time-pattern dimensions offered by the Trades analysis section. */
const TIME_DIMENSIONS: ReadonlyArray<readonly [TimeDimension, string]> = [
  ['hour', 'Hour'],
  ['weekday', 'Weekday'],
  ['month', 'Month'],
];

/** Trades rendered per page of the Trades tab. */
const PAGE = 100;

/** Longest wait (ms) for a rerun's result before the status clears. */
const RERUN_WAIT_MS = 30_000;

/**
 * Saves a file through the browser.
 * @param name File name.
 * @param data Text or bytes.
 * @param mime Content type; CSV unless the caller says otherwise.
 */
function download(
  name: string,
  data: string | Uint8Array,
  mime = 'text/csv'
): void {
  const url = URL.createObjectURL(new Blob([data as BlobPart], {type: mime}));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  // The click starts the download synchronously; the URL can go next tick.
  setTimeout(() => void URL.revokeObjectURL(url), 0);
}

/**
 * Returns the colour class of a money value.
 * @param value Value.
 * @return `j-pos`, `j-neg` or an empty string.
 */
function moneyTone(value: number): string {
  return value > 0 ? 'j-pos' : value < 0 ? 'j-neg' : '';
}

/**
 * Keeps the Strategy panel backtest's mark style in the shared view state.
 * @param runtime Terminal runtime, or null outside one.
 * @param settings Saved settings of the selected panel strategy.
 */
export function usePanelMarks(
  runtime: TerminalRuntime | null,
  settings: StudyStrategySettings | undefined
): void {
  const marks = settings?.marks ?? DEFAULT_MARKS;
  useEffect(() => {
    if (runtime) strategyView(runtime).panelMarks.set(marks);
  }, [runtime, marks]);
}

/**
 * Renders the Strategy Report panel.
 * @param props Feature context and the Strategy panel controller.
 * @return Panel element.
 */
export function StrategyReportPanel({
  ctx,
  controller,
}: StrategyReportPanelProps): ReactNode {
  const runtime = useOptionalRuntime();
  const state = useStore(controller.state);
  const fallbackDoc = useMemo(
    () => createStore<WorkspaceDocument | null>(null),
    []
  );
  const fallbackResults = useMemo(() => createStore({}), []);
  const workspace = useStore(runtime?.workspace ?? fallbackDoc);
  const results = useStore(
    runtime ? pythonState(runtime).results : fallbackResults
  );
  const chart = workspace ? activeChart(workspace) : undefined;
  const script = state.scripts.find(row => row.script_id === state.selectedId);
  const panelSettings = script
    ? state.strategySettings[script.script_id]
    : undefined;
  usePanelMarks(runtime, panelSettings);
  const savedScript = state.saved
    ? state.scripts.find(row => row.script_id === state.saved?.script_id)
    : undefined;
  const sources = reportSources(
    chart,
    results,
    state.backtest && script
      ? {result: state.backtest, title: script.title}
      : null,
    state.saved
      ? {run: state.saved, title: savedScript?.title ?? state.saved.script_id}
      : null
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // A stored run opened from the history shows its own report.
  const savedId = state.saved ? `saved:${state.saved.run_id}` : null;
  useEffect(() => {
    if (savedId) setSelectedId(savedId);
  }, [savedId]);
  const source = sources.find(row => row.id === selectedId) ?? sources[0];
  const [tab, setTab] = useState<ReportTab>('metrics');
  const [display, setDisplay] = useState<MetricDisplay>({
    currency: true,
    percent: true,
  });
  const [dialog, setDialog] = useState(false);
  const [status, setStatus] = useState('');
  const [overlay, setOverlay] = useState(true);
  const [waiting, setWaiting] = useState<object | null>(null);
  // A rerun is done once its source shows a different result.
  const current = source?.result ?? null;
  useEffect(() => {
    if (!waiting) return;
    if (current !== waiting) {
      setWaiting(null);
      return;
    }
    // A run that fails leaves the old result; stop waiting for it.
    const timer = setTimeout(() => void setWaiting(null), RERUN_WAIT_MS);
    return () => void clearTimeout(timer);
  }, [current, waiting]);
  const report = source?.output?.report ?? null;
  const currency = report ? reportCurrency(report, '') : '';
  const settings =
    source?.origin === 'panel' ? panelSettings : source?.settings;
  const name = source?.label ?? 'Strategy';
  const used = report ? argsFromProps(report.properties.props) : null;
  const jump = (timeMs: number) => {
    const target = source?.chartId ?? chart?.chart_id;
    const result = source?.result;
    if (
      result &&
      chart &&
      (result.instrument_id !== chart.instrument_id ||
        result.tf !== chart.timeframe)
    ) {
      // Results echo the run's instrument id and timeframe.
      ctx.select({
        instrumentId: result.instrument_id,
        timeframe: result.tf as Timeframe,
      });
    }
    const port = target ? runtime?.charts.get(target) : undefined;
    if (port) {
      const range = port.serialize().visibleRange;
      const half = range
        ? Math.max(1, (range.toMs - range.fromMs) / 2)
        : 50 * 60_000;
      port.setVisibleRange({fromMs: timeMs - half, toMs: timeMs + half});
      port.setCrosshair({timeMs, price: null});
      port.invalidate();
    }
    setStatus(`Showing the bar of ${dateTime(timeMs)} on the chart`);
  };
  const apply = (settings: StudyStrategySettings | null) => {
    setDialog(false);
    if (!source) return;
    setWaiting(source.result);
    if (source.origin === 'study' && source.chartId && source.studyId) {
      runtime?.dispatch({
        type: 'updateStudy',
        chartId: source.chartId,
        studyId: source.studyId,
        patch: {strategy: settings ?? DEFAULT_SETTINGS},
      });
    } else if (source.result) {
      controller.setStrategySettings(settings);
      // The engine echoes the request's timeframe, a contract Timeframe.
      void controller.runBacktest(
        source.result.instrument_id,
        source.result.tf as Timeframe
      );
    }
    setStatus('Recalculating with the new properties…');
  };
  const patchSettings = (
    properties: StrategyArgs | null,
    range: {fromMs?: number | null; toMs?: number | null} = {}
  ) => {
    if (!source) return;
    const base = settings ?? DEFAULT_SETTINGS;
    const next: StudyStrategySettings = {
      ...base,
      ...(properties ? {properties: {...base.properties, ...properties}} : {}),
      ...(range.fromMs !== undefined ? {from_ms: range.fromMs} : {}),
      ...(range.toMs !== undefined ? {to_ms: range.toMs} : {}),
    };
    apply(next);
  };
  return (
    <section
      className={`j-panel ${styles.panel}`}
      aria-label="Strategy Report"
      data-testid="strategy-report"
    >
      {tab !== 'analytics' && (
        <div className={styles.toolbar}>
          <label className="j-field">
            <span className="j-label">Strategy</span>
            <select
              className="j-select"
              aria-label="Report strategy"
              value={source?.id ?? ''}
              disabled={!sources.length}
              onChange={e => void setSelectedId(e.target.value)}
            >
              {sources.map(row => (
                <option key={row.id} value={row.id}>
                  {row.label}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            className="j-btn j-btn--sm"
            disabled={!source?.output || source?.origin === 'saved'}
            title={
              source?.origin === 'saved'
                ? 'Stored runs are immutable'
                : source?.output
                  ? undefined
                  : 'Available for strategies that return a Strategy Report'
            }
            onClick={() => void setDialog(true)}
          >
            <Settings2 size={13} aria-hidden="true" /> Strategy properties
          </button>
          <span className={styles.grow} />
          <div role="group" aria-label="Metric units" className="j-segmented">
            <button
              type="button"
              aria-pressed={display.currency}
              onClick={() =>
                void setDisplay(d => ({
                  currency: !d.currency || !d.percent,
                  percent: d.percent || d.currency,
                }))
              }
            >
              {currency || 'Currency'}
            </button>
            <button
              type="button"
              aria-pressed={display.percent}
              onClick={() =>
                void setDisplay(d => ({
                  percent: !d.percent || !d.currency,
                  currency: d.currency || d.percent,
                }))
              }
            >
              %
            </button>
          </div>
          <button
            type="button"
            className="j-btn j-btn--sm"
            disabled={!report}
            onClick={() =>
              report &&
              void download(
                `${exportName(name, source?.result?.instrument_id ?? '', 'trades')}.csv`,
                tradesCsv(report.trades)
              )
            }
          >
            <Download size={13} aria-hidden="true" /> Export trades CSV
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm"
            disabled={!report}
            onClick={() =>
              report &&
              void download(
                `${exportName(name, source?.result?.instrument_id ?? '', 'metrics')}.csv`,
                metricsCsv(report, currency)
              )
            }
          >
            <Download size={13} aria-hidden="true" /> Export metrics CSV
          </button>
          <button
            type="button"
            className="j-btn j-btn--sm"
            disabled={!report}
            onClick={() =>
              report &&
              void download(
                `${exportName(name, source?.result?.instrument_id ?? '', 'report')}.xlsx`,
                xlsxWorkbook(
                  reportWorkbook(report, currency, {
                    symbol: source?.result?.instrument_id,
                    timeframe: source?.result?.tf,
                  })
                ),
                'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
              )
            }
          >
            <Download size={13} aria-hidden="true" /> Export report XLSX
          </button>
        </div>
      )}
      {tab !== 'analytics' && source && (
        <div className={styles.toolbar} data-testid="run-controls">
          <label className="j-field">
            <span className="j-label">Testing period</span>
            <span className={styles.range}>
              <input
                type="datetime-local"
                aria-label="Testing period from"
                value={toDateInput(settings?.from_ms ?? null)}
                onChange={e =>
                  void patchSettings(null, {
                    fromMs: fromDateInput(e.target.value),
                  })
                }
              />
              <span aria-hidden="true">–</span>
              <input
                type="datetime-local"
                aria-label="Testing period to"
                value={toDateInput(settings?.to_ms ?? null)}
                onChange={e =>
                  void patchSettings(null, {
                    toMs: fromDateInput(e.target.value),
                  })
                }
              />
            </span>
          </label>
          <label className="j-field">
            <span className="j-label">Initial capital</span>
            <input
              key={`capital-${source.id}`}
              type="number"
              min={1}
              step="any"
              aria-label="Initial capital"
              defaultValue={String(
                settings?.properties?.initial_capital ??
                  used?.initial_capital ??
                  1_000_000
              )}
              onBlur={e => {
                const value = Number(e.target.value);
                const before = Number(
                  settings?.properties?.initial_capital ??
                    used?.initial_capital ??
                    Number.NaN
                );
                if (Number.isFinite(value) && value > 0 && value !== before) {
                  void patchSettings({initial_capital: value});
                }
              }}
            />
          </label>
          <label className="j-field">
            <span className="j-label">Account currency</span>
            <select
              className="j-select"
              aria-label="Account currency"
              value={String(
                settings?.properties?.currency ?? used?.currency ?? ''
              )}
              onChange={e => void patchSettings({currency: e.target.value})}
            >
              {CURRENCIES.map(code => (
                <option key={code || 'own'} value={code}>
                  {code || "Symbol's own"}
                </option>
              ))}
            </select>
          </label>
          <label
            className="j-check"
            title="Replays lower-timeframe bars inside each bar"
          >
            <input
              type="checkbox"
              aria-label="Deep backtest"
              checked={Boolean(
                settings?.properties?.use_bar_magnifier ??
                used?.use_bar_magnifier ??
                false
              )}
              onChange={e =>
                void patchSettings({use_bar_magnifier: e.target.checked})
              }
            />
            Deep backtest
          </label>
          <label className="j-check">
            <input
              type="checkbox"
              aria-label="Buy and hold overlay"
              checked={overlay}
              onChange={e => void setOverlay(e.target.checked)}
            />
            Buy &amp; hold overlay
          </label>
        </div>
      )}
      <div className="j-tabs" role="tablist" aria-label="Strategy Report tabs">
        {TABS.map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            className="j-tab"
            aria-selected={tab === id}
            onClick={() => void setTab(id)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className={styles.body} role="tabpanel" aria-label={tab}>
        {tab === 'analytics' ? (
          <BacktestAnalyticsView />
        ) : (
          <>
            <p
              className={styles.status}
              role="status"
              aria-live="polite"
              data-testid="report-status"
            >
              {waiting ? 'Recalculating…' : status}
            </p>
            <SourceNotice source={source} />
            {report && source && (
              <ReportTabBody
                tab={tab}
                report={report}
                source={source}
                display={display}
                currency={currency}
                buyHoldOverlay={overlay}
                onJump={jump}
              />
            )}
          </>
        )}
      </div>
      {dialog && source && (
        <StrategyPropertiesDialog
          name={name}
          settings={settings}
          used={used}
          onApply={apply}
          onClose={() => void setDialog(false)}
        />
      )}
    </section>
  );
}

/**
 * Explains why a source shows no report, and labels DEMO reports.
 * @param props Selected source, if any.
 * @return Notice or empty state, or null.
 */
function SourceNotice({source}: {source: ReportSource | undefined}): ReactNode {
  if (!source) {
    return (
      <EmptyState title="No strategy">
        Add a strategy to the chart, or run a backtest in the Strategy panel, to
        see its Strategy Report.
      </EmptyState>
    );
  }
  if (!source.result) {
    return (
      <EmptyState title="Waiting for the run">
        The report appears when the strategy has run on the chart&apos;s bars.
      </EmptyState>
    );
  }
  if (!source.output) {
    return (
      <EmptyState title="No Strategy Report">
        This strategy&apos;s run returns summary metrics only (see the Strategy
        panel). Strategies on the shared broker, such as Pine strategies, return
        the full report.
      </EmptyState>
    );
  }
  return source.result.data_source === 'DEMO' ? (
    <Notice tone="warning">
      DEMO report: a sample strategy run in your browser on synthetic DEMO
      candles.
    </Notice>
  ) : null;
}

/**
 * Renders the selected tab.
 * @param props Tab, report, source, units, currency, overlay and jump.
 * @return Tab content.
 */
function ReportTabBody({
  tab,
  report,
  source,
  display,
  currency,
  buyHoldOverlay,
  onJump,
}: {
  tab: ReportTab;
  report: BacktestReport;
  source: ReportSource;
  display: MetricDisplay;
  currency: string;
  buyHoldOverlay: boolean;
  onJump: (timeMs: number) => void;
}): ReactNode {
  switch (tab) {
    case 'trades':
      return (
        <TradesTab
          trades={report.trades}
          lastMs={report.equity.at(-1)?.time_ms ?? null}
          display={display}
          currency={currency}
          onJump={onJump}
        />
      );
    case 'properties':
      return (
        <PropertiesTab report={report} source={source} currency={currency} />
      );
    default:
      return (
        <MetricsTab
          report={report}
          display={display}
          currency={currency}
          buyHoldOverlay={buyHoldOverlay}
          onJump={onJump}
        />
      );
  }
}

/**
 * Returns the side statistics a side switch points at.
 * @param report Report.
 * @param side Side.
 * @return That side's statistics.
 */
function sideStats(
  report: BacktestReport,
  side: MetricSide
): BacktestSideStats {
  return side === 'all'
    ? report.all
    : side === 'long'
      ? report.long
      : report.short;
}

/**
 * Renders a titled section of the Metrics tab.
 * @param props Title and content.
 * @return Section.
 */
function Section({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}): ReactNode {
  return (
    <section className={styles.section} aria-label={title} data-section={title}>
      <h3 className={styles.sectionTitle}>{title}</h3>
      {children}
    </section>
  );
}

/**
 * Renders the All/Long/Short switch.
 * @param props Side and the change callback.
 * @return Segmented control.
 */
function SideSwitch({
  side,
  onChange,
}: {
  side: MetricSide;
  onChange: (side: MetricSide) => void;
}): ReactNode {
  return (
    <div className="j-segmented" role="group" aria-label="Metric side">
      {(['all', 'long', 'short'] as const).map((id, i) => (
        <button
          key={id}
          type="button"
          aria-pressed={side === id}
          onClick={() => void onChange(id)}
        >
          {SIDE_LABELS[i]}
        </button>
      ))}
    </div>
  );
}

/**
 * Renders the Metrics tab: the key stats, the return details with their
 * sub-tabs, the trades analysis, the equity run-ups and drawdowns and
 * the capital efficiency, with an All/Long/Short switch.
 * @param props Report, units, currency, overlay and jump callback.
 * @return Section stack.
 */
function MetricsTab({
  report,
  display,
  currency,
  buyHoldOverlay,
  onJump,
}: {
  report: BacktestReport;
  display: MetricDisplay;
  currency: string;
  buyHoldOverlay: boolean;
  onJump: (timeMs: number) => void;
}): ReactNode {
  const [side, setSide] = useState<MetricSide>('all');
  const [detail, setDetail] = useState<DetailTab>('overview');
  const counts = outcomeCounts(sideStats(report, side));
  return (
    <>
      <div className={styles.sectionHead}>
        <SideSwitch side={side} onChange={setSide} />
      </div>
      <Section title="Key stats">
        <KeyStats
          report={report}
          side={side}
          display={display}
          currency={currency}
        />
      </Section>
      <Section title="Return details">
        <div className="j-tabs" role="tablist" aria-label="Return details">
          {DETAIL_TABS.map(([id, label]) => (
            <button
              key={id}
              type="button"
              role="tab"
              className="j-tab"
              aria-selected={detail === id}
              onClick={() => void setDetail(id)}
            >
              {label}
            </button>
          ))}
        </div>
        {detail === 'overview' ? (
          <>
            <ProfitStructure report={report} currency={currency} />
            <EquityChart
              report={report}
              currency={currency}
              buyHoldOverlay={buyHoldOverlay}
              onJump={onJump}
            />
          </>
        ) : detail === 'returns' ? (
          <MetricTable
            label="Returns"
            rows={returnsRows(report)}
            display={display}
            currency={currency}
            side={side}
          />
        ) : detail === 'benchmark' ? (
          <MetricTable
            label="Benchmarking"
            rows={benchmarkingRows(report)}
            display={display}
            currency={currency}
            side={side}
          />
        ) : (
          <MetricTable
            label="Risk-adjusted performance"
            rows={riskAdjustedRows(report)}
            display={display}
            currency={currency}
            side={side}
          />
        )}
      </Section>
      <Section title="Trades analysis">
        <div className={styles.analysisGrid}>
          <Histogram trades={report.trades} currency={currency} />
          <OutcomeDonut counts={counts} />
        </div>
        <StreakTiles report={report} currency={currency} />
        <TimePatterns report={report} currency={currency} />
      </Section>
      <Section title="Equity run-ups and drawdowns">
        <MetricTable
          label="Run-ups and drawdowns"
          rows={excursionRows(report)}
          display={display}
          currency={currency}
          side={side}
        />
        <PeriodTable report={report} currency={currency} />
      </Section>
      <Section title="Capital efficiency">
        <MetricTable
          label="Capital efficiency"
          rows={capitalEfficiencyRows(report)}
          display={display}
          currency={currency}
          side={side}
        />
        <MetricTable
          label="Margin usage"
          rows={marginRows(report)}
          display={display}
          currency={currency}
          side={side}
        />
      </Section>
      <Section title="Monte Carlo">
        <MonteCarloChart mc={report.monte_carlo} currency={currency} />
      </Section>
      <Section title="Rolling windows">
        <RollingChart rolling={report.rolling} currency={currency} />
      </Section>
      <Section title="Seasonality">
        <SeasonalityChart
          seasonality={report.seasonality}
          currency={currency}
        />
      </Section>
      <Section title="Trade outcomes">
        <OutcomesChart report={report} currency={currency} />
      </Section>
      <Section title="Benchmark comparison">
        <BenchmarkChart report={report} />
      </Section>
    </>
  );
}

/**
 * Renders the key stats tiles of the selected side.
 * @param props Report, side, units and currency.
 * @return Tile grid.
 */
function KeyStats({
  report,
  side,
  display,
  currency,
}: {
  report: BacktestReport;
  side: MetricSide;
  display: MetricDisplay;
  currency: string;
}): ReactNode {
  const stats = sideStats(report, side);
  const money = (value: number, pct: number | null) => [
    formatMoney(value, currency),
    ...(display.percent && pct !== null ? [formatPercent(pct)] : []),
  ];
  const tiles: Array<[string, string[], string]> = [
    [
      'Net profit',
      money(stats.net_profit, stats.net_profit_pct),
      moneyTone(stats.net_profit),
    ],
    ['Total trades', [String(stats.total_trades)], ''],
    ['Percent profitable', [formatPercent(stats.percent_profitable)], ''],
    ['Profit factor', [formatPlain(stats.profit_factor, 2)], ''],
    [
      'Max drawdown',
      money(report.max_drawdown_intrabar, report.max_drawdown_intrabar_pct),
      'j-neg',
    ],
    [
      'Buy & hold return',
      money(report.buy_hold_pnl, report.buy_hold_pct),
      moneyTone(report.buy_hold_pnl),
    ],
    [
      'Outperformance',
      [formatMoney(report.outperformance, currency)],
      moneyTone(report.outperformance),
    ],
    [
      'Sharpe ratio',
      [report.sharpe === null ? '—' : formatPlain(report.sharpe, 2)],
      '',
    ],
    [
      'Sortino ratio',
      [report.sortino === null ? '—' : formatPlain(report.sortino, 2)],
      '',
    ],
  ];
  return (
    <div className={styles.headline} data-testid="report-key-stats">
      {tiles.map(([label, lines, cls]) => (
        <div key={label} className={styles.tile}>
          <span className="j-label">{label}</span>
          {lines.map((line, i) => (
            <strong
              key={line}
              className={`j-tabular ${i ? styles.sub : ''} ${cls}`}
            >
              {line}
            </strong>
          ))}
        </div>
      ))}
    </div>
  );
}

/**
 * Renders the profit structure tiles of the Return details overview.
 * @param props Report and currency.
 * @return Tile grid.
 */
function ProfitStructure({
  report,
  currency,
}: {
  report: BacktestReport;
  currency: string;
}): ReactNode {
  return (
    <div className={styles.headline} data-testid="profit-structure">
      {profitStructure(report).map(bar => (
        <div key={bar.id} className={styles.tile}>
          <span className="j-label">{bar.label}</span>
          <strong className={`j-tabular ${moneyTone(bar.value)}`}>
            {formatMoney(bar.value, currency)}
          </strong>
          {bar.pct !== null && (
            <span className={`${styles.sub} j-tabular`}>
              {formatPercent(bar.pct)}
            </span>
          )}
        </div>
      ))}
    </div>
  );
}

/**
 * Renders the trades' profit distribution histogram with the average and
 * largest win and loss markers.
 * @param props Trades and currency.
 * @return Chart or a muted note without trades.
 */
function Histogram({
  trades,
  currency,
}: {
  trades: readonly BacktestTradeRow[];
  currency: string;
}): ReactNode {
  const histogram = profitHistogram(trades);
  const {buckets} = histogram;
  if (!buckets.length) {
    return (
      <p className="j-muted" data-testid="profit-histogram-empty">
        No trades to distribute.
      </p>
    );
  }
  const width = 600;
  const height = 140;
  const first = buckets[0];
  const last = buckets.at(-1);
  const min = first?.from ?? 0;
  const span = (last?.to ?? min) - min || 1;
  const max = Math.max(...buckets.map(bucket => bucket.count), 1);
  const xOf = (value: number) => ((value - min) / span) * width;
  const barWidth = width / buckets.length;
  const markers: Array<[string, number | null, string]> = [
    ['Avg win', histogram.avgWin, 'var(--j-good)'],
    ['Avg loss', histogram.avgLoss, 'var(--j-bad)'],
    ['Largest win', histogram.largestWin, 'var(--j-good)'],
    ['Largest loss', histogram.largestLoss, 'var(--j-bad)'],
  ];
  return (
    <div className={styles.histogram} data-testid="profit-histogram">
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className={styles.histogramSvg}
        role="img"
        aria-label="Profit distribution"
        preserveAspectRatio="none"
      >
        {buckets.map((bucket, i) => {
          const h = (bucket.count / max) * height;
          return (
            <rect
              key={i}
              className={bucket.to > 0 ? styles.histWin : styles.histLoss}
              x={i * barWidth + 1}
              y={height - h}
              width={Math.max(1, barWidth - 2)}
              height={h}
            >
              <title>
                {`${formatMoney(bucket.from, currency)} – ${formatMoney(bucket.to, currency)}: ${bucket.count} trades`}
              </title>
            </rect>
          );
        })}
        {markers
          .filter(([, value]) => value !== null)
          .map(([label, value, color]) => (
            <line
              key={label}
              x1={xOf(value ?? 0)}
              x2={xOf(value ?? 0)}
              y1={0}
              y2={height}
              stroke={color}
              strokeDasharray="3 3"
              vectorEffect="non-scaling-stroke"
            />
          ))}
        <line
          x1={xOf(0)}
          x2={xOf(0)}
          y1={0}
          y2={height}
          className={styles.cursor}
          vectorEffect="non-scaling-stroke"
        />
      </svg>
      <div className={styles.histogramAxis} aria-hidden="true">
        <span>{formatMoney(min, currency)}</span>
        <span>{formatMoney(last?.to ?? 0, currency)}</span>
      </div>
    </div>
  );
}

/**
 * Renders the outcomes donut: winners, losers and even trades.
 * @param props Outcome counts.
 * @return Donut with its legend.
 */
function OutcomeDonut({
  counts,
}: {
  counts: {winners: number; losers: number; even: number; total: number};
}): ReactNode {
  const radius = 38;
  const circumference = 2 * Math.PI * radius;
  const share = (n: number) => (counts.total ? n / counts.total : 0);
  const win = share(counts.winners) * circumference;
  const loss = share(counts.losers) * circumference;
  return (
    <div className={styles.donut} data-testid="outcome-donut">
      <svg
        viewBox="0 0 100 100"
        role="img"
        aria-label="Trade outcomes"
        className={styles.donutSvg}
      >
        <circle
          cx={50}
          cy={50}
          r={radius}
          fill="none"
          strokeWidth={14}
          className={styles.donutTrack}
        />
        {counts.total > 0 && (
          <>
            <circle
              cx={50}
              cy={50}
              r={radius}
              fill="none"
              strokeWidth={14}
              className={styles.donutWin}
              strokeDasharray={`${win} ${circumference - win}`}
              strokeDashoffset={0}
              transform="rotate(-90 50 50)"
            />
            <circle
              cx={50}
              cy={50}
              r={radius}
              fill="none"
              strokeWidth={14}
              className={styles.donutLoss}
              strokeDasharray={`${loss} ${circumference - loss}`}
              strokeDashoffset={-win}
              transform="rotate(-90 50 50)"
            />
          </>
        )}
      </svg>
      <dl className={styles.definitions}>
        <div>
          <dt>Winners</dt>
          <dd className="j-tabular j-pos">{counts.winners}</dd>
        </div>
        <div>
          <dt>Losers</dt>
          <dd className="j-tabular j-neg">{counts.losers}</dd>
        </div>
        <div>
          <dt>Even</dt>
          <dd className="j-tabular">{counts.even}</dd>
        </div>
        <div>
          <dt>Total</dt>
          <dd className="j-tabular">{counts.total}</dd>
        </div>
      </dl>
    </div>
  );
}

/**
 * Renders the streaks tiles: the longest winning and losing streaks and
 * the current one.
 * @param props Report and currency.
 * @return Tile grid.
 */
function StreakTiles({
  report,
  currency,
}: {
  report: BacktestReport;
  currency: string;
}): ReactNode {
  const streaks = streakSummary(report);
  const tiles: Array<[string, string]> = [
    [
      'Longest win streak',
      `${streaks.winCount} trades · ${formatMoney(streaks.winAmount, currency)}`,
    ],
    [
      'Longest loss streak',
      `${streaks.lossCount} trades · ${formatMoney(streaks.lossAmount, currency)}`,
    ],
    [
      'Current streak',
      streaks.current > 0
        ? `${streaks.current} win${streaks.current === 1 ? '' : 's'} in a row`
        : streaks.current < 0
          ? `${-streaks.current} loss${streaks.current === -1 ? '' : 'es'} in a row`
          : '—',
    ],
  ];
  return (
    <div className={styles.headline} data-testid="streak-tiles">
      {tiles.map(([label, value]) => (
        <div key={label} className={styles.tile}>
          <span className="j-label">{label}</span>
          <strong className="j-tabular">{value}</strong>
        </div>
      ))}
    </div>
  );
}

/**
 * Renders the time-patterns table with its dimension switch.
 * @param props Report and currency.
 * @return Switch, best-bucket note and table.
 */
function TimePatterns({
  report,
  currency,
}: {
  report: BacktestReport;
  currency: string;
}): ReactNode {
  const [dimension, setDimension] = useState<TimeDimension>('hour');
  const buckets = timeBuckets(report, dimension).filter(
    bucket => bucket.trades > 0
  );
  const best = bestTimeBucket(buckets);
  return (
    <div data-testid="time-patterns">
      <div className="j-segmented" role="group" aria-label="Time dimension">
        {TIME_DIMENSIONS.map(([id, label]) => (
          <button
            key={id}
            type="button"
            aria-pressed={dimension === id}
            onClick={() => void setDimension(id)}
          >
            {label}
          </button>
        ))}
      </div>
      {best && (
        <p className="j-muted">
          Best bucket: {timeBucketLabel(dimension, best.key)} (
          {formatMoney(best.net_profit, currency)})
        </p>
      )}
      {buckets.length ? (
        <table
          className={`j-table ${styles.metrics}`}
          aria-label="Time patterns"
        >
          <thead>
            <tr>
              <th>Bucket</th>
              <th className="j-num">Trades</th>
              <th className="j-num">Win rate</th>
              <th className="j-num">Net profit</th>
              <th className="j-num">Avg bars</th>
            </tr>
          </thead>
          <tbody>
            {buckets.map(bucket => (
              <tr key={bucket.key} data-bucket={bucket.key}>
                <th scope="row">{timeBucketLabel(dimension, bucket.key)}</th>
                <td className="j-num">{bucket.trades}</td>
                <td className="j-num">{formatPercent(bucket.win_rate)}</td>
                <td className={`j-num ${moneyTone(bucket.net_profit)}`}>
                  {formatMoney(bucket.net_profit, currency)}
                </td>
                <td className="j-num">{formatPlain(bucket.avg_bars, 1)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : (
        <p className="j-muted">No trades in this dimension.</p>
      )}
    </div>
  );
}

/**
 * Renders the equity curve's run-up and drawdown periods as a table.
 * @param props Report and currency.
 * @return Table or a muted note without periods.
 */
function PeriodTable({
  report,
  currency,
}: {
  report: BacktestReport;
  currency: string;
}): ReactNode {
  const rows = periodRows(report);
  if (!rows.length) {
    return (
      <p className="j-muted" data-testid="period-table-empty">
        No run-up or drawdown periods.
      </p>
    );
  }
  return (
    <table
      className={`j-table ${styles.metrics}`}
      aria-label="Run-up and drawdown periods"
      data-testid="period-table"
    >
      <thead>
        <tr>
          <th>Direction</th>
          <th className="j-num">Bars</th>
          <th className="j-num">Amount</th>
          <th className="j-num">% of capital</th>
          <th>From</th>
          <th>To</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(row => (
          <tr key={row.id}>
            <td className={row.up ? 'j-pos' : 'j-neg'}>
              {row.up ? 'Run-up' : 'Drawdown'}
            </td>
            <td className="j-num">{row.bars}</td>
            <td className={`j-num ${moneyTone(row.amount)}`}>
              {formatMoney(row.amount, currency)}
            </td>
            <td className="j-num">{formatPercent(row.amountPct)}</td>
            <td>{dateTime(row.startMs)}</td>
            <td>{dateTime(row.endMs)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/**
 * Returns the colour class of a money value.
 * @param row Metric row.
 * @param value Value.
 * @return `j-pos`, `j-neg` or an empty string.
 */
function tone(row: MetricRow, value: number | null | undefined): string {
  if (row.kind !== 'money' || value === null || value === undefined) return '';
  if (row.id.includes('drawdown') || row.id === 'gross_loss') return '';
  return value > 0 ? 'j-pos' : value < 0 ? 'j-neg' : '';
}

/**
 * Renders a metric table with the columns of the selected side.
 * @param props Caption, rows, units, currency and side.
 * @return Table.
 */
function MetricTable({
  label,
  rows,
  display,
  currency,
  side = 'all',
}: {
  label: string;
  rows: MetricRow[];
  display: MetricDisplay;
  currency: string;
  side?: MetricSide;
}): ReactNode {
  const columns = sideColumns(side);
  return (
    <table className={`j-table ${styles.metrics}`} aria-label={label}>
      <thead>
        <tr>
          <th>Metric</th>
          {columns.map(i => (
            <th key={i} className="j-num">
              {SIDE_LABELS[i]}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map(row => (
          <tr key={row.id} data-metric={row.id}>
            <th scope="row">{row.label}</th>
            {columns.map(i => {
              const cell = row.cells[i];
              return (
                <td key={i} className={`j-num ${tone(row, cell?.value)}`}>
                  {cell &&
                    formatCell(cell, row.kind, display, currency).map(line => (
                      <span key={line} className={styles.line}>
                        {line}
                      </span>
                    ))}
                </td>
              );
            })}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/**
 * Renders the Trades tab: TradingView's columns with a column setup,
 * sortable headers, and a row per trade leg that jumps to its bar.
 * @param props Trades, last bar, units, currency and jump callback.
 * @return Column setup, table and paging.
 */
function TradesTab({
  trades,
  lastMs,
  display,
  currency,
  onJump,
}: {
  trades: readonly BacktestTradeRow[];
  lastMs: number | null;
  display: MetricDisplay;
  currency: string;
  onJump: (timeMs: number) => void;
}): ReactNode {
  const [sort, setSort] = useState<TradeSort>({key: 'number', desc: true});
  const [hidden, setHidden] = useState<ColumnSetup>(new Set<TradeColumnId>());
  const [shown, setShown] = useState(PAGE);
  if (!trades.length) {
    return (
      <EmptyState title="No trades">The strategy made no trades.</EmptyState>
    );
  }
  const columns = visibleColumns(hidden);
  const rows = tradeListRows(trades, sort).slice(0, shown * 2);
  const pair = (value: number, pct: number) => [
    ...(display.currency ? [formatMoney(value, currency)] : []),
    ...(display.percent ? [formatPercent(pct)] : []),
  ];
  const toggle = (id: TradeColumnId) =>
    void setHidden(set => {
      const next = new Set(set);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  return (
    <>
      <details className={styles.columnSetup} data-testid="column-setup">
        <summary>Column setup</summary>
        <div className={styles.columnChecks}>
          {TRADE_COLUMNS.map(column => (
            <label key={column.id} className="j-check">
              <input
                type="checkbox"
                checked={!hidden.has(column.id)}
                onChange={() => void toggle(column.id)}
              />
              {column.label}
            </label>
          ))}
        </div>
      </details>
      <table className={`j-table ${styles.trades}`} aria-label="List of trades">
        <thead>
          <tr>
            {columns.map(column => (
              <th
                key={column.id}
                className={column.numeric ? 'j-num' : ''}
                aria-sort={
                  column.sort && sort.key === column.sort
                    ? sort.desc
                      ? 'descending'
                      : 'ascending'
                    : 'none'
                }
              >
                {column.sort ? (
                  <button
                    type="button"
                    className={styles.sort}
                    onClick={() =>
                      void setSort(s => ({
                        key: column.sort as TradeSortKey,
                        desc: s.key === column.sort ? !s.desc : true,
                      }))
                    }
                  >
                    {column.label}
                  </button>
                ) : (
                  column.label
                )}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map(row => (
            <TradeRowView
              key={row.key}
              row={row}
              columns={columns}
              pair={pair}
              onJump={() => void onJump(row.timeMs ?? lastMs ?? 0)}
            />
          ))}
        </tbody>
      </table>
      {shown < trades.length && (
        <button
          type="button"
          className="j-btn j-btn--sm"
          onClick={() => void setShown(n => n + PAGE)}
        >
          Show more trades
        </button>
      )}
    </>
  );
}

/**
 * Renders one row of the Trades tab: one cell per visible column.
 * @param props Row, visible columns, the money/percent formatter and the
 *     jump callback.
 * @return Table row.
 */
function TradeRowView({
  row,
  columns,
  pair,
  onJump,
}: {
  row: TradeListRow;
  columns: TradeColumn[];
  pair: (value: number, pct: number) => string[];
  onJump: () => void;
}): ReactNode {
  const trade = row.trade;
  const first = row.kind !== 'entry';
  const cell = (id: TradeColumnId, value: number, pct: number) => (
    <td
      key={id}
      className={`j-num ${value > 0 ? 'j-pos' : value < 0 ? 'j-neg' : ''}`}
    >
      {first &&
        pair(value, pct).map(line => (
          <span key={line} className={styles.line}>
            {line}
          </span>
        ))}
    </td>
  );
  const duration = tradeDuration(trade);
  return (
    <tr
      className={`${styles.tradeRow} ${first ? styles.tradeFirst : ''}`}
      data-testid={`trade-${row.key}`}
    >
      {columns.map(column => {
        switch (column.id) {
          case 'number':
            return (
              <td key={column.id}>
                {first ? (
                  <button
                    type="button"
                    className={styles.jump}
                    aria-label={`Show trade ${trade.number} ${row.kind} on the chart`}
                    onClick={onJump}
                  >
                    {trade.number}
                  </button>
                ) : (
                  <button
                    type="button"
                    className={styles.jump}
                    aria-label={`Show trade ${trade.number} entry on the chart`}
                    onClick={onJump}
                  >
                    <span className="j-muted">{trade.number}</span>
                  </button>
                )}
              </td>
            );
          case 'type':
            return (
              <td key={column.id} className={trade.long ? 'j-pos' : 'j-neg'}>
                {row.type}
              </td>
            );
          case 'signal':
            return <td key={column.id}>{row.signal}</td>;
          case 'time':
            return <td key={column.id}>{dateTime(row.timeMs)}</td>;
          case 'price':
            return (
              <td key={column.id} className="j-num">
                {formatPlain(row.price, 2)}
              </td>
            );
          case 'size':
            return (
              <td key={column.id} className="j-num">
                {first ? formatQty(trade.qty) : ''}
              </td>
            );
          case 'return':
            return cell(column.id, trade.profit, trade.profit_pct);
          case 'runup':
            return cell(column.id, trade.runup, trade.runup_pct);
          case 'drawdown':
            return cell(column.id, trade.drawdown, trade.drawdown_pct);
          case 'cumulative':
            return cell(column.id, trade.cum_profit, trade.cum_profit_pct);
          case 'duration':
            return (
              <td key={column.id} className="j-num">
                {first && duration !== null
                  ? `${formatPlain(duration, 0)} bars`
                  : ''}
              </td>
            );
          default:
            return <td key={column.id} />;
        }
      })}
    </tr>
  );
}

/**
 * Renders the Properties tab: range, symbol, inputs and properties.
 * @param props Report, source and currency.
 * @return Definition lists.
 */
function PropertiesTab({
  report,
  source,
  currency,
}: {
  report: BacktestReport;
  source: ReportSource;
  currency: string;
}): ReactNode {
  const sections = propertiesRows(report, currency, {
    symbol: source.result?.instrument_id,
    timeframe: source.result?.tf,
  });
  return (
    <div className={styles.properties} data-testid="report-properties">
      {sections.map(([title, rows]) => (
        <section key={title}>
          <h3 className={styles.sectionTitle}>{title}</h3>
          {rows.length ? (
            <dl className={styles.definitions}>
              {rows.map(([term, value]) => (
                <div key={term}>
                  <dt>{term}</dt>
                  <dd className="j-tabular">{value}</dd>
                </div>
              ))}
            </dl>
          ) : (
            <p className="j-muted">None</p>
          )}
        </section>
      ))}
    </div>
  );
}
