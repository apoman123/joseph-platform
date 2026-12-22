/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Multi Report bottom panel: the pooled aggregate
 * report of one multi-run. It fetches the run the shell deep-linked
 * (`multi-backtest.openReport`), validates its aggregate bundle and
 * renders two tabs — the Summary (headline tiles, the pooled-equity
 * chart, the leaderboard, contribution and breakdown tables, the
 * correlation heatmap, tag statistics, exposure, open trades and
 * drawdowns) and the per-symbol table whose completed rows deep-link
 * into each instrument's stored Strategy Report.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import {
  isMultiBundle,
  type MultiBundle,
  type MultiClient,
  type MultiRun,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {EmptyState, Notice} from '../trading/ui/primitives';
import {errorMessage} from '../trading/ui/hooks';
import {CorrelationHeatmap} from './charts/correlation-heatmap';
import {PooledEquityChart} from './charts/pooled-equity-chart';
import {
  barWidth,
  fixed,
  fraction,
  metricLabel,
  metricValue,
  MISSING_TEXT,
  percent,
  pnlTone,
  pooledEquitySeries,
  sortPerSymbol,
  type PerSymbolSortKey,
  type SortDirection,
} from './multi-report-model';
import type {MultiStore} from './multi-store';
import styles from './multi.module.css';

/** Props of the Multi Report panel. */
export interface MultiReportPanelProps {
  /** Feature context; its multi client answers the run fetch. */
  ctx: WebFeatureContext;
  /** Feature store; it carries the deep-linked run id. */
  store: MultiStore;
}

/** The report's two tabs. */
type ReportTab = 'summary' | 'per-symbol';

/** One headline tile: label plus formatted value. */
interface HeadlineTile {
  /** Tile label. */
  label: string;
  /** Formatted value text. */
  value: string;
  /** Colour class for P&L-style values. */
  tone?: string;
}

/** One time-breakdown row: a bucket key and its P&L. */
interface TimeRow {
  /** The bucket key. */
  key: string;
  /** The bucket's P&L, null when undefined. */
  pnl: number | null;
}

/**
 * Builds the headline tiles from the bundle's headline section.
 * @param bundle The validated aggregate bundle.
 * @return Tiles in the contract's headline order.
 */
function headlineTiles(bundle: MultiBundle): HeadlineTile[] {
  const headline = bundle.headline;
  return [
    {label: 'Instruments', value: String(headline.instruments)},
    {
      label: 'Net P&L',
      value: fixed(headline.net_pnl, 2),
      tone: pnlTone(headline.net_pnl),
    },
    {label: 'Trades', value: String(headline.trades)},
    {label: 'Wins', value: String(headline.wins)},
    {label: 'Losses', value: String(headline.losses)},
    {label: 'Win rate', value: fraction(headline.win_rate)},
    {label: 'Profit factor', value: fixed(headline.profit_factor, 2)},
    {label: 'Avg win', value: fixed(headline.avg_win, 2)},
    {label: 'Avg loss', value: fixed(headline.avg_loss, 2)},
    {label: 'Best trade', value: fixed(headline.best_trade, 2)},
    {label: 'Worst trade', value: fixed(headline.worst_trade, 2)},
    {
      label: 'Max drawdown',
      value: fraction(headline.max_drawdown),
      tone: pnlTone(headline.max_drawdown),
    },
    {label: 'Sharpe', value: fixed(headline.sharpe, 2)},
    {label: 'Sortino', value: fixed(headline.sortino, 2)},
    {label: 'Volatility', value: fraction(headline.volatility)},
    {label: 'CAGR', value: fraction(headline.cagr)},
  ];
}

/** Props of the shared small key/value table. */
interface DataTableProps {
  /** Table title. */
  title: string;
  /** Test identifier. */
  testId: string;
  /** Column headers, first one is the row key. */
  headers: string[];
  /** Cell text rows. */
  rows: string[][];
}

/**
 * Renders one small key/value table (contributions, breakdowns, tags or
 * open trades); an empty row set renders nothing.
 * @param props Table props.
 * @return Element.
 */
function DataTable({title, testId, headers, rows}: DataTableProps): ReactNode {
  if (rows.length === 0) return null;
  return (
    <div className={styles.section} data-testid={testId}>
      <h3>{translate(title, 'features-other')}</h3>
      <div className={styles.tableScroll}>
        <table
          className="j-table"
          aria-label={translate(title, 'features-other')}
        >
          <thead>
            <tr>
              {headers.map(header => (
                <th key={header} scope="col">
                  {translate(header, 'features-other')}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map(row => (
              <tr key={row[0] ?? ''}>
                {row.map((cell, index) => (
                  <td
                    key={`${row[0] ?? ''}-${index}`}
                    className={index === 0 ? undefined : 'j-tabular'}
                  >
                    {cell}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

/** Props of one horizontal bar row. */
interface BarRowProps {
  /** Row label. */
  label: string;
  /** The row's value: a P&L or a 0–1 fraction. */
  value: number | null;
  /** The largest absolute value across the sibling rows. */
  maxAbs: number;
  /** Test identifier for the bar. */
  testId: string;
  /** Formats the value text; defaults to fixed-point P&L. */
  format?: (value: number | null) => string;
}

/**
 * Renders one horizontal bar row with its value label.
 * @param props Bar row props.
 * @return Element.
 */
function BarRow({
  label,
  value,
  maxAbs,
  testId,
  format,
}: BarRowProps): ReactNode {
  const width = barWidth(value, maxAbs);
  const text = format === undefined ? fixed(value, 2) : format(value);
  return (
    <div className={styles.barRow} data-testid={testId}>
      <span className={styles.barLabel}>{label}</span>
      <span className={styles.barTrack}>
        <span
          className={`${styles.barFill} ${pnlTone(value)}`}
          style={{width: `${width}%`}}
        />
      </span>
      <span className={`j-tabular ${pnlTone(value)}`}>{text}</span>
    </div>
  );
}

/**
 * Renders one time-breakdown group of P&L bars.
 * @param props Group title, test identifier and the bundle's time rows.
 * @return Element.
 */
function TimeBars({
  title,
  testId,
  rows,
}: {
  /** Group title. */
  title: string;
  /** Test identifier. */
  testId: string;
  /** The bundle's time rows. */
  rows: readonly TimeRow[];
}): ReactNode {
  if (rows.length === 0) return null;
  const maxAbs = rows.reduce(
    (max, row) => Math.max(max, Math.abs(row.pnl ?? 0)),
    0
  );
  return (
    <div className={styles.section} data-testid={testId}>
      <h3>{translate(title, 'features-other')}</h3>
      {rows.map(row => (
        <BarRow
          key={row.key}
          label={row.key}
          value={row.pnl}
          maxAbs={maxAbs}
          testId={`${testId}-${row.key}`}
        />
      ))}
    </div>
  );
}

/** Props of the Summary tab. */
interface SummaryTabProps {
  /** The validated aggregate bundle. */
  bundle: MultiBundle;
}

/**
 * Renders the Summary tab of the aggregate report.
 * @param props Summary props.
 * @return Element.
 */
function SummaryTab({bundle}: SummaryTabProps): ReactNode {
  const breakdown = bundle.breakdown;
  const tags = bundle.tags;
  const exposure = bundle.exposure;
  const drawdown = bundle.drawdown;
  const drawdownMax = drawdown.per_instrument_max_drawdown.reduce(
    (max, row) => Math.max(max, Math.abs(row.max_drawdown ?? 0)),
    0
  );
  return (
    <div className={styles.reportTab} data-testid="report-summary">
      <div className={styles.tiles} data-testid="report-headline">
        {headlineTiles(bundle).map(tile => (
          <div key={tile.label} className={styles.tile}>
            <span className="j-label">
              {translate(tile.label, 'features-other')}
            </span>
            <strong className={`j-tabular ${tile.tone ?? ''}`}>
              {tile.value}
            </strong>
          </div>
        ))}
      </div>
      <PooledEquityChart
        points={pooledEquitySeries(bundle.pooled_equity)}
        truncated={bundle.pooled_equity.truncated}
      />
      <div className={styles.section} data-testid="report-leaderboard">
        <h3>{translate('Leaderboard', 'features-other')}</h3>
        <div className={styles.tableScroll}>
          <table
            className="j-table"
            aria-label={translate('Leaderboard', 'features-other')}
          >
            <thead>
              <tr>
                <th scope="col">{translate('Metric', 'features-other')}</th>
                <th scope="col">{translate('Best', 'features-other')}</th>
                <th scope="col">{translate('Worst', 'features-other')}</th>
              </tr>
            </thead>
            <tbody>
              {bundle.leaderboard.map(entry => (
                <tr
                  key={entry.metric}
                  data-testid={`leaderboard-${entry.metric}`}
                >
                  <td>
                    {translate(metricLabel(entry.metric), 'features-other')}
                  </td>
                  <td>
                    {entry.best === null
                      ? MISSING_TEXT
                      : `${entry.best.instrument_id} (${metricValue(entry.metric, entry.best.value)})`}
                  </td>
                  <td>
                    {entry.worst === null
                      ? MISSING_TEXT
                      : `${entry.worst.instrument_id} (${metricValue(entry.metric, entry.worst.value)})`}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
      <DataTable
        title="Contribution by symbol"
        testId="report-contributions-symbols"
        headers={['Instrument', 'Asset class', 'Venue', 'Net P&L']}
        rows={bundle.contributions.symbols.map(row => [
          row.instrument_id,
          row.asset_class,
          row.venue,
          fixed(row.net_pnl, 2),
        ])}
      />
      <DataTable
        title="Contribution by sector"
        testId="report-contributions-sectors"
        headers={['Sector', 'Instruments', 'Net P&L']}
        rows={bundle.contributions.sectors.map(row => [
          row.key,
          String(row.instruments),
          fixed(row.net_pnl, 2),
        ])}
      />
      <DataTable
        title="Contribution by venue"
        testId="report-contributions-venues"
        headers={['Venue', 'Instruments', 'Net P&L']}
        rows={bundle.contributions.venues.map(row => [
          row.key,
          String(row.instruments),
          fixed(row.net_pnl, 2),
        ])}
      />
      <DataTable
        title="Breakdown by asset class"
        testId="report-breakdown-asset-class"
        headers={[
          'Asset class',
          'Instruments',
          'Net P&L',
          'Trades',
          'Wins',
          'Losses',
        ]}
        rows={breakdown.by_asset_class.map(row => [
          row.key,
          String(row.instruments),
          fixed(row.net_pnl, 2),
          String(row.trades),
          String(row.wins),
          String(row.losses),
        ])}
      />
      <DataTable
        title="Breakdown by venue"
        testId="report-breakdown-venue"
        headers={[
          'Venue',
          'Instruments',
          'Net P&L',
          'Trades',
          'Wins',
          'Losses',
        ]}
        rows={breakdown.by_venue.map(row => [
          row.key,
          String(row.instruments),
          fixed(row.net_pnl, 2),
          String(row.trades),
          String(row.wins),
          String(row.losses),
        ])}
      />
      <DataTable
        title="Breakdown by market type"
        testId="report-breakdown-market-type"
        headers={[
          'Market type',
          'Instruments',
          'Net P&L',
          'Trades',
          'Wins',
          'Losses',
        ]}
        rows={breakdown.by_market_type.map(row => [
          row.key,
          String(row.instruments),
          fixed(row.net_pnl, 2),
          String(row.trades),
          String(row.wins),
          String(row.losses),
        ])}
      />
      <TimeBars
        title="Daily P&L"
        testId="report-pnl-daily"
        rows={breakdown.daily_pnl}
      />
      <TimeBars
        title="Weekly P&L"
        testId="report-pnl-weekly"
        rows={breakdown.weekly_pnl}
      />
      <TimeBars
        title="Monthly P&L"
        testId="report-pnl-monthly"
        rows={breakdown.monthly_pnl}
      />
      <TimeBars
        title="Yearly P&L"
        testId="report-pnl-yearly"
        rows={breakdown.yearly_pnl}
      />
      <CorrelationHeatmap correlation={bundle.correlation} />
      <DataTable
        title="Tags by exit reason"
        testId="report-tags-exit"
        headers={[
          'Tag',
          'Count',
          'Wins',
          'Losses',
          'Total P&L',
          'Avg P&L',
          'Win rate',
        ]}
        rows={tags.by_exit_reason.map(row => [
          row.tag === '' ? translate('(open)', 'features-other') : row.tag,
          String(row.count),
          String(row.wins),
          String(row.losses),
          fixed(row.total_pnl, 2),
          fixed(row.avg_pnl, 2),
          fraction(row.win_rate),
        ])}
      />
      <DataTable
        title="Tags by direction"
        testId="report-tags-direction"
        headers={[
          'Tag',
          'Count',
          'Wins',
          'Losses',
          'Total P&L',
          'Avg P&L',
          'Win rate',
        ]}
        rows={tags.by_direction.map(row => [
          row.tag,
          String(row.count),
          String(row.wins),
          String(row.losses),
          fixed(row.total_pnl, 2),
          fixed(row.avg_pnl, 2),
          fraction(row.win_rate),
        ])}
      />
      <div className={styles.section} data-testid="report-exposure">
        <h3>{translate('Exposure', 'features-other')}</h3>
        {exposure.per_instrument.length === 0 ? (
          <p className="j-muted">
            {translate('No exposure was recorded.', 'features-other')}
          </p>
        ) : (
          exposure.per_instrument.map(row => (
            <BarRow
              key={row.instrument_id}
              label={row.instrument_id}
              value={row.time_in_market_frac}
              maxAbs={1}
              testId={`report-exposure-${row.instrument_id}`}
              format={value => fraction(value, 0)}
            />
          ))
        )}
        <p className="j-muted" data-testid="report-exposure-concurrent">
          {translate(
            'Max concurrent {{max}} · average {{average}} · time with any position {{hours}} h',
            'features-other',
            {
              max: exposure.concurrent.max_concurrent,
              average: fixed(exposure.concurrent.avg_concurrent, 2),
              hours: fixed(
                exposure.concurrent.time_with_any_position_ms / 3_600_000,
                1
              ),
            }
          )}
        </p>
      </div>
      <DataTable
        title="Open trades"
        testId="report-open-trades"
        headers={[
          'Instrument',
          'Direction',
          'Entry (UTC)',
          'Entry price',
          'Quantity',
          'P&L',
          'Exit reason',
        ]}
        rows={bundle.open_trades.map((row, index) => [
          `${row.instrument_id}#${index}`,
          row.direction,
          formatUtcDateTime(row.entry_time_ms),
          fixed(row.entry_price, 2),
          fixed(row.quantity, 4),
          fixed(row.pnl, 2),
          row.exit_reason === ''
            ? translate('(open)', 'features-other')
            : row.exit_reason,
        ])}
      />
      <div className={styles.section} data-testid="report-drawdown">
        <h3>{translate('Drawdowns', 'features-other')}</h3>
        <p data-testid="report-drawdown-pooled">
          {translate('Pooled max drawdown {{value}}', 'features-other', {
            value: fraction(drawdown.pooled_max_drawdown),
          })}
        </p>
        {drawdown.pooled_episodes.length > 0 && (
          <div className={styles.tableScroll}>
            <table
              className="j-table"
              aria-label={translate(
                'Pooled drawdown episodes',
                'features-other'
              )}
            >
              <thead>
                <tr>
                  <th scope="col">{translate('Start', 'features-other')}</th>
                  <th scope="col">{translate('Valley', 'features-other')}</th>
                  <th scope="col">{translate('End', 'features-other')}</th>
                  <th scope="col">{translate('Days', 'features-other')}</th>
                  <th scope="col">{translate('Max DD', 'features-other')}</th>
                  <th scope="col">
                    {translate('Max DD (99%)', 'features-other')}
                  </th>
                </tr>
              </thead>
              <tbody>
                {drawdown.pooled_episodes.map((episode, index) => (
                  <tr
                    key={`${episode.start}-${index}`}
                    data-testid={`drawdown-episode-${index}`}
                  >
                    <td>{episode.start}</td>
                    <td>{episode.valley}</td>
                    <td>{episode.end}</td>
                    <td className="j-tabular">{fixed(episode.days, 0)}</td>
                    <td className="j-tabular">
                      {percent(episode.max_drawdown)}
                    </td>
                    <td className="j-tabular">
                      {percent(episode.max_drawdown_99)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {drawdown.per_instrument_max_drawdown.map(row => (
          <BarRow
            key={row.instrument_id}
            label={row.instrument_id}
            value={row.max_drawdown}
            maxAbs={drawdownMax}
            testId={`report-drawdown-${row.instrument_id}`}
            format={value => fraction(value)}
          />
        ))}
      </div>
    </div>
  );
}

/** Columns of the per-symbol table, in render order. */
const SYMBOL_COLUMNS: ReadonlyArray<{
  /** Sort key, or null for a non-sortable text column. */
  key: PerSymbolSortKey | null;
  /** Column header. */
  label: string;
}> = [
  {key: null, label: 'Instrument'},
  {key: null, label: 'Venue'},
  {key: null, label: 'Asset class'},
  {key: 'net_pnl', label: 'Net P&L'},
  {key: 'trades', label: 'Trades'},
  {key: 'win_rate', label: 'Win rate'},
  {key: 'profit_factor', label: 'Profit factor'},
  {key: 'max_drawdown', label: 'Max drawdown'},
  {key: 'sharpe', label: 'Sharpe'},
];

/** Props of the per-symbol tab. */
interface PerSymbolTabProps {
  /** Feature context; deep links and chart selection reach through it. */
  ctx: WebFeatureContext;
  /** The validated aggregate bundle. */
  bundle: MultiBundle;
  /** The fetched run; its outcomes carry the stored run ids. */
  run: MultiRun;
  /** The column the rows are sorted by, or null for request order. */
  sortKey: PerSymbolSortKey | null;
  /** The current sort direction. */
  sortDirection: SortDirection;
  /** Applies a new sort key (toggling direction on the same key). */
  onSort: (key: PerSymbolSortKey) => void;
}

/**
 * Renders the per-symbol tab: one row per instrument with its metrics and
 * the deep links into the instrument's stored Strategy Report.
 * @param props Per-symbol props.
 * @return Element.
 */
function PerSymbolTab({
  ctx,
  bundle,
  run,
  sortKey,
  sortDirection,
  onSort,
}: PerSymbolTabProps): ReactNode {
  const rows =
    sortKey === null
      ? bundle.per_symbol
      : sortPerSymbol(bundle.per_symbol, sortKey, sortDirection);
  const outcomeOf = (instrumentId: string) =>
    run.outcomes.find(outcome => outcome.instrument_id === instrumentId);
  return (
    <div className={styles.reportTab} data-testid="report-per-symbol">
      <div className={styles.tableScroll}>
        <table
          className="j-table"
          aria-label={translate('Per-symbol results', 'features-other')}
        >
          <thead>
            <tr>
              {SYMBOL_COLUMNS.map(column => (
                <th key={column.label} scope="col">
                  {column.key === null ? (
                    translate(column.label, 'features-other')
                  ) : (
                    <button
                      type="button"
                      className={styles.sortButton}
                      aria-label={translate(
                        'Sort by {{label}}',
                        'features-other',
                        {
                          label: translate(column.label, 'features-other'),
                        }
                      )}
                      data-testid={`sort-${column.key}`}
                      onClick={() =>
                        void onSort(column.key as PerSymbolSortKey)
                      }
                    >
                      {translate(column.label, 'features-other')}
                      {sortKey === column.key
                        ? sortDirection === 'asc'
                          ? ' ▲'
                          : ' ▼'
                        : ''}
                    </button>
                  )}
                </th>
              ))}
              <th scope="col">{translate('Actions', 'features-other')}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(row => {
              const outcome = outcomeOf(row.instrument_id);
              const savedRunId = outcome?.run_id ?? null;
              return (
                <tr
                  key={row.instrument_id}
                  data-testid={`per-symbol-${row.instrument_id}`}
                >
                  <td>{row.instrument_id}</td>
                  <td>{row.venue}</td>
                  <td>{row.asset_class}</td>
                  <td className={`j-tabular ${pnlTone(row.net_pnl)}`}>
                    {fixed(row.net_pnl, 2)}
                  </td>
                  <td className="j-tabular">{String(row.trades)}</td>
                  <td className="j-tabular">{fraction(row.win_rate)}</td>
                  <td className="j-tabular">{fixed(row.profit_factor, 2)}</td>
                  <td className={`j-tabular ${pnlTone(row.max_drawdown)}`}>
                    {fraction(row.max_drawdown)}
                  </td>
                  <td className="j-tabular">{fixed(row.sharpe, 2)}</td>
                  <td>
                    {savedRunId !== null ? (
                      <button
                        type="button"
                        className="j-btn j-btn--sm"
                        data-testid={`open-report-${row.instrument_id}`}
                        onClick={() =>
                          void ctx.events.emit('strategy.openSavedRun', {
                            runId: savedRunId,
                            instrumentId: row.instrument_id,
                          })
                        }
                      >
                        {translate('Open report', 'features-other')}
                      </button>
                    ) : (
                      <span
                        className="j-muted"
                        data-testid={`no-report-${row.instrument_id}`}
                      >
                        {outcome !== undefined && outcome.error !== null
                          ? outcome.error
                          : translate('No stored run', 'features-other')}
                      </span>
                    )}{' '}
                    <button
                      type="button"
                      className="j-btn j-btn--sm j-btn--ghost"
                      data-testid={`show-chart-${row.instrument_id}`}
                      onClick={() =>
                        void ctx.select({instrumentId: row.instrument_id})
                      }
                    >
                      {translate('Show on chart', 'features-other')}
                    </button>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}

/** The fetch state of the deep-linked run. */
interface MultiReportState {
  /** The fetched run, or null before it loads or when it failed. */
  run: MultiRun | null;
  /** Message of the last failed request, or null. */
  error: string | null;
  /** Whether a request is in flight. */
  loading: boolean;
}

/**
 * Fetches the deep-linked multi-run once per run id; a newer id wins and
 * a failed fetch surfaces its message.
 * @param multi The multi client.
 * @param runId The requested run id, or null.
 * @return The fetch state.
 */
function useMultiReportRun(
  multi: MultiClient,
  runId: string | null
): MultiReportState {
  const [state, setState] = useState<MultiReportState>({
    run: null,
    error: null,
    loading: false,
  });
  useEffect(() => {
    if (runId === null) {
      setState({run: null, error: null, loading: false});
      return;
    }
    let alive = true;
    setState({run: null, error: null, loading: true});
    multi.multiRunStatus(runId).then(
      next => {
        if (alive) setState({run: next, error: null, loading: false});
      },
      (err: unknown) => {
        if (alive) {
          setState({run: null, error: errorMessage(err), loading: false});
        }
      }
    );
    return () => {
      alive = false;
    };
  }, [multi, runId]);
  return state;
}

/**
 * Renders the Multi Report bottom panel.
 * @param props Context and store.
 * @return Element.
 */
export function MultiReportPanel({
  ctx,
  store,
}: MultiReportPanelProps): ReactNode {
  const state = useStore(store.state);
  const [tab, setTab] = useState<ReportTab>('summary');
  const [sortKey, setSortKey] = useState<PerSymbolSortKey | null>(null);
  const [sortDirection, setSortDirection] = useState<SortDirection>('desc');
  const {run, error, loading} = useMultiReportRun(
    ctx.clients.multi,
    state.requestedRunId
  );
  const bundle =
    run !== null && run.aggregate !== null && isMultiBundle(run.aggregate)
      ? run.aggregate
      : null;
  const invalidBundle =
    run !== null && run.aggregate !== null && bundle === null;
  const onSort = (key: PerSymbolSortKey): void => {
    if (sortKey === key) {
      setSortDirection(current => (current === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortKey(key);
      setSortDirection('desc');
    }
  };
  return (
    <section
      className={`j-panel ${styles.panel}`}
      aria-label={translate('Multi Report', 'features-other')}
      data-testid="multi-report.panel"
    >
      <header className="j-panel__header">
        <h2>{translate('Multi Report', 'features-other')}</h2>
        <span className={styles.grow} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">
            {translate('Demo', 'features-other')}
          </span>
        )}
      </header>
      <div className="j-panel__body">
        {state.requestedRunId === null ? (
          <EmptyState title={translate('No multi-run open', 'features-other')}>
            {translate(
              'Open a multi-run from the progress view or the history list to read its pooled aggregate report.',
              'features-other'
            )}
          </EmptyState>
        ) : (
          <>
            <p data-testid="multi-report.requested">
              {translate('Aggregate report for {{runId}}.', 'features-other', {
                runId: state.requestedRunId,
              })}
            </p>
            {loading && (
              <p className="j-muted" data-testid="multi-report-loading">
                {translate('Loading the aggregate report…', 'features-other')}
              </p>
            )}
            {error !== null && (
              <div data-testid="multi-report-error">
                <Notice tone="danger">{error}</Notice>
              </div>
            )}
            {invalidBundle && (
              <div data-testid="multi-report-invalid">
                <Notice tone="danger">
                  The run's aggregate bundle failed contract validation.
                </Notice>
              </div>
            )}
            {run !== null && run.status !== 'complete' && (
              <div data-testid="multi-report-incomplete">
                <Notice tone="warning">
                  {translate(
                    'This run is {{status}}; the aggregate report appears once it completes.',
                    'features-other',
                    {status: run.status}
                  )}
                </Notice>
              </div>
            )}
            {run !== null && bundle !== null && (
              <>
                <div
                  className="j-tabs"
                  role="tablist"
                  aria-label={translate('Report sections', 'features-other')}
                >
                  {(
                    [
                      ['summary', 'Summary'],
                      ['per-symbol', 'Per symbol'],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      role="tab"
                      className="j-tab"
                      aria-selected={tab === id}
                      data-testid={`report-tab-${id}`}
                      onClick={() => void setTab(id)}
                    >
                      {translate(label, 'features-other')}
                    </button>
                  ))}
                </div>
                {tab === 'summary' ? (
                  <SummaryTab bundle={bundle} />
                ) : (
                  <PerSymbolTab
                    ctx={ctx}
                    bundle={bundle}
                    run={run}
                    sortKey={sortKey}
                    sortDirection={sortDirection}
                    onSort={onSort}
                  />
                )}
              </>
            )}
          </>
        )}
      </div>
    </section>
  );
}
