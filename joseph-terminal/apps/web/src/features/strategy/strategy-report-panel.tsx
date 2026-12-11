/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report (TradingView's Strategy Tester) in the
 * bottom dock: for a strategy on the active chart, or the Strategy panel's
 * backtest, the Overview with the equity chart, Performance, Trades
 * analysis and Risk/performance ratios with All, Long and Short columns,
 * the List of trades (sortable; a row shows its bar on the chart) and the
 * Properties the run used. The money metrics show the account currency,
 * the percentage or both; the trades and the metrics export as CSV, and
 * the Strategy Properties dialog reruns the strategy with changed
 * properties, saved per study in the workspace.
 */

'use client';
import type {
  BacktestReport,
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
import {EmptyState, Notice} from '../trading/ui/primitives';
import {EquityChart} from './equity-chart';
import {
  exportName,
  formatCell,
  formatMoney,
  formatPercent,
  formatPlain,
  formatQty,
  metricsCsv,
  overviewRows,
  performanceRows,
  ratioRows,
  reportCurrency,
  tradeListRows,
  tradesAnalysisRows,
  tradesCsv,
  type MetricDisplay,
  type MetricRow,
  type TradeListRow,
  type TradeSort,
  type TradeSortKey,
} from './report-model';
import {reportSources, strategyView, type ReportSource} from './report-sources';
import type {StrategyController} from './strategy-store';
import {StrategyPropertiesDialog} from './strategy-properties-dialog';
import {
  DEFAULT_MARKS,
  DEFAULT_SETTINGS,
  argsFromProps,
} from './strategy-properties';
import styles from './report.module.css';

/** Props of the report panel. */
export interface StrategyReportPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Strategy panel controller (its backtest is one source). */
  controller: StrategyController;
}

/** Report tabs. */
type ReportTab =
  'overview' | 'performance' | 'trades' | 'ratios' | 'list' | 'properties';

/** Tab ids and labels in TradingView's order. */
const TABS: ReadonlyArray<readonly [ReportTab, string]> = [
  ['overview', 'Overview'],
  ['performance', 'Performance'],
  ['trades', 'Trades analysis'],
  ['ratios', 'Risk/performance ratios'],
  ['list', 'List of trades'],
  ['properties', 'Properties'],
];

/** Trades rendered per page of the List of trades. */
const PAGE = 100;

/** Longest wait (ms) for a rerun's result before the status clears. */
const RERUN_WAIT_MS = 30_000;

/**
 * Formats a UTC date-time for the report.
 * @param ms UTC epoch ms, or null.
 * @return `YYYY-MM-DD HH:mm UTC`, or an em dash.
 */
function dateTime(ms: number | null | undefined): string {
  return ms === null || ms === undefined
    ? '—'
    : `${new Date(ms).toISOString().slice(0, 16).replace('T', ' ')} UTC`;
}

/**
 * Saves text as a file through the browser.
 * @param name File name.
 * @param text CSV text.
 */
function download(name: string, text: string): void {
  const url = URL.createObjectURL(new Blob([text], {type: 'text/csv'}));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  // The click starts the download synchronously; the URL can go next tick.
  setTimeout(() => void URL.revokeObjectURL(url), 0);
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
  const sources = reportSources(
    chart,
    results,
    state.backtest && script
      ? {result: state.backtest, title: script.title}
      : null
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const source = sources.find(row => row.id === selectedId) ?? sources[0];
  const [tab, setTab] = useState<ReportTab>('overview');
  const [display, setDisplay] = useState<MetricDisplay>({
    currency: true,
    percent: true,
  });
  const [dialog, setDialog] = useState(false);
  const [status, setStatus] = useState('');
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
  const settings =
    source?.origin === 'panel' ? panelSettings : source?.settings;
  const name = source?.label ?? 'Strategy';
  return (
    <section
      className={`j-panel ${styles.panel}`}
      aria-label="Strategy Report"
      data-testid="strategy-report"
    >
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
          disabled={!source?.output}
          title={
            source?.output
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
      </div>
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
            onJump={jump}
          />
        )}
      </div>
      {dialog && source && (
        <StrategyPropertiesDialog
          name={name}
          settings={settings}
          used={report ? argsFromProps(report.properties.props) : null}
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
 * @param props Tab, report, source, units, currency and jump callback.
 * @return Tab content.
 */
function ReportTabBody({
  tab,
  report,
  source,
  display,
  currency,
  onJump,
}: {
  tab: ReportTab;
  report: BacktestReport;
  source: ReportSource;
  display: MetricDisplay;
  currency: string;
  onJump: (timeMs: number) => void;
}): ReactNode {
  switch (tab) {
    case 'performance':
      return (
        <MetricTable
          label="Performance"
          rows={performanceRows(report)}
          display={display}
          currency={currency}
        />
      );
    case 'trades':
      return (
        <MetricTable
          label="Trades analysis"
          rows={tradesAnalysisRows(report)}
          display={display}
          currency={currency}
        />
      );
    case 'ratios':
      return (
        <MetricTable
          label="Risk/performance ratios"
          rows={ratioRows(report)}
          display={display}
          currency={currency}
        />
      );
    case 'list':
      return (
        <TradeList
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
        <>
          <div className={styles.headline} data-testid="report-overview">
            {overviewRows(report).map(row => (
              <div key={row.id} className={styles.tile}>
                <span className="j-label">{row.label}</span>
                {formatCell(
                  row.cells[0] ?? {value: null},
                  row.kind,
                  display,
                  currency
                ).map((line, i) => (
                  <strong
                    key={line}
                    className={`j-tabular ${i ? styles.sub : ''} ${tone(row, row.cells[0]?.value)}`}
                  >
                    {line}
                  </strong>
                ))}
              </div>
            ))}
          </div>
          <EquityChart report={report} currency={currency} onJump={onJump} />
        </>
      );
  }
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
 * Renders a metric table with All, Long and Short columns.
 * @param props Caption, rows, units and currency.
 * @return Table.
 */
function MetricTable({
  label,
  rows,
  display,
  currency,
}: {
  label: string;
  rows: MetricRow[];
  display: MetricDisplay;
  currency: string;
}): ReactNode {
  return (
    <table className={`j-table ${styles.metrics}`} aria-label={label}>
      <thead>
        <tr>
          <th>Metric</th>
          <th className="j-num">All</th>
          <th className="j-num">Long</th>
          <th className="j-num">Short</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(row => (
          <tr key={row.id} data-metric={row.id}>
            <th scope="row">{row.label}</th>
            {[0, 1, 2].map(i => {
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

/** Sortable columns of the List of trades. */
const SORTABLE: ReadonlyArray<readonly [TradeSortKey, string]> = [
  ['number', 'Trade #'],
  ['time', 'Date/Time'],
  ['qty', 'Contracts'],
  ['profit', 'Profit'],
  ['cum_profit', 'Cum. profit'],
  ['runup', 'Run-up'],
  ['drawdown', 'Drawdown'],
];

/**
 * Renders the List of trades: two rows per trade, sortable, each row a
 * button that shows its bar on the chart.
 * @param props Trades, last bar, units, currency and jump callback.
 * @return Table.
 */
function TradeList({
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
  const [shown, setShown] = useState(PAGE);
  if (!trades.length) {
    return (
      <EmptyState title="No trades">The strategy made no trades.</EmptyState>
    );
  }
  const rows = tradeListRows(trades, sort).slice(0, shown * 2);
  const header = (key: TradeSortKey, label: string) => (
    <th
      className={key === 'number' || key === 'time' ? '' : 'j-num'}
      aria-sort={
        sort.key === key ? (sort.desc ? 'descending' : 'ascending') : 'none'
      }
    >
      <button
        type="button"
        className={styles.sort}
        onClick={() =>
          void setSort(s => ({key, desc: s.key === key ? !s.desc : true}))
        }
      >
        {label}
      </button>
    </th>
  );
  const pair = (value: number, pct: number) => [
    ...(display.currency ? [formatMoney(value, currency)] : []),
    ...(display.percent ? [formatPercent(pct)] : []),
  ];
  const label = (key: TradeSortKey) =>
    SORTABLE.find(([id]) => id === key)?.[1] ?? key;
  return (
    <>
      <table className={`j-table ${styles.trades}`} aria-label="List of trades">
        <thead>
          <tr>
            {header('number', label('number'))}
            <th>Type</th>
            <th>Signal</th>
            {header('time', label('time'))}
            <th className="j-num">Price</th>
            {header('qty', label('qty'))}
            {header('profit', label('profit'))}
            {header('cum_profit', label('cum_profit'))}
            {header('runup', label('runup'))}
            {header('drawdown', label('drawdown'))}
          </tr>
        </thead>
        <tbody>
          {rows.map(row => (
            <TradeRowView
              key={row.key}
              row={row}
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
 * Renders one row of the List of trades.
 * @param props Row, the money/percent formatter and the jump callback.
 * @return Table row.
 */
function TradeRowView({
  row,
  pair,
  onJump,
}: {
  row: TradeListRow;
  pair: (value: number, pct: number) => string[];
  onJump: () => void;
}): ReactNode {
  const trade = row.trade;
  const first = row.kind !== 'entry';
  const cell = (value: number, pct: number) => (
    <td className={`j-num ${value > 0 ? 'j-pos' : value < 0 ? 'j-neg' : ''}`}>
      {first &&
        pair(value, pct).map(line => (
          <span key={line} className={styles.line}>
            {line}
          </span>
        ))}
    </td>
  );
  return (
    <tr
      className={`${styles.tradeRow} ${first ? styles.tradeFirst : ''}`}
      data-testid={`trade-${row.key}`}
    >
      <td>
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
      <td className={trade.long ? 'j-pos' : 'j-neg'}>{row.type}</td>
      <td>{row.signal}</td>
      <td>{dateTime(row.timeMs)}</td>
      <td className="j-num">{formatPlain(row.price, 2)}</td>
      <td className="j-num">{first ? formatQty(trade.qty) : ''}</td>
      {cell(trade.profit, trade.profit_pct)}
      {cell(trade.cum_profit, trade.cum_profit_pct)}
      {cell(trade.runup, trade.runup_pct)}
      {cell(trade.drawdown, trade.drawdown_pct)}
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
  const p = report.properties;
  const props = p.props;
  const size =
    props.qty_type === 'percent_of_equity'
      ? `${formatQty(props.qty_value)}% of equity`
      : props.qty_type === 'cash'
        ? formatMoney(props.qty_value, currency)
        : `${formatQty(props.qty_value)} contracts`;
  const commission =
    props.commission_type === 'percent'
      ? `${formatPlain(props.commission_value, 4)}%`
      : `${formatMoney(props.commission_value, currency)} per ${props.commission_type === 'cash_per_contract' ? 'contract' : 'order'}`;
  const sections: Array<[string, Array<[string, string]>]> = [
    [
      'Date range',
      [
        [
          'Trading range',
          `${dateTime(p.first_trade_time_ms)} — ${dateTime(p.last_trade_time_ms)}`,
        ],
        [
          'Backtesting range',
          `${dateTime(p.first_bar_time_ms)} — ${dateTime(p.last_bar_time_ms)}`,
        ],
        ['Bars', formatPlain(p.bars, 0)],
      ],
    ],
    [
      'Symbol info',
      [
        ['Symbol', p.symbol ?? source.result?.instrument_id ?? '—'],
        ['Timeframe', p.timeframe ?? source.result?.tf ?? '—'],
        ['Tick size', String(props.mintick)],
      ],
    ],
    ['Strategy inputs', p.inputs.map(input => [input.name, input.value])],
    [
      'Strategy properties',
      [
        ['Initial capital', formatMoney(props.initial_capital, currency)],
        ['Base currency', props.currency ?? 'Default'],
        ['Order size', size],
        ['Pyramiding', `${props.pyramiding} orders`],
        ['Commission', commission],
        ['Slippage', `${props.slippage} ticks`],
        ['Margin for long positions', `${formatPlain(props.margin_long, 2)}%`],
        [
          'Margin for short positions',
          `${formatPlain(props.margin_short, 2)}%`,
        ],
        [
          'Recalculate',
          [
            props.calc_on_order_fills ? 'After order is filled' : '',
            props.calc_on_every_tick ? 'On every tick' : '',
          ]
            .filter(Boolean)
            .join(', ') || 'On bar close only',
        ],
        [
          'Fill orders',
          [
            props.use_bar_magnifier ? 'Bar magnifier' : '',
            props.process_orders_on_close ? 'On bar close' : '',
            'Standard OHLC',
          ]
            .filter(Boolean)
            .join(', '),
        ],
        ['Risk-free rate', `${formatPlain(props.risk_free_rate, 2)}%`],
      ],
    ],
  ];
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
