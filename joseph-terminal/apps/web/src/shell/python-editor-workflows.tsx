/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's role workflows: the market filter's
 * scan controls and progress, and the live alert subscriptions and jobs
 * of the active script.
 */

'use client';
import {type Dispatch, type ReactElement, type SetStateAction} from 'react';
import {
  type AlertJob,
  type AlertSubscription,
  type ChartState,
  type MarketType,
  type ScanJob,
  type ScriptVersion,
  type Venue,
} from '@joseph/contracts';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {type PythonState} from './python-state';
import {object} from './python-editor-model';
import styles from './script-ui.module.css';

/** Props of the market filter panel. */
export interface ScriptMarketFilterPanelProps {
  /** Whether an editor action is running. */
  busy: boolean;
  /** The active chart the scan runs on. */
  chart: ChartState;
  /** Default inputs as JSON text (sent with the scan). */
  defaults: string;
  /** Returns the saved version, throwing when the tab is dirty. */
  ensureSaved: () => ScriptVersion;
  /** History bars of the scan (0 = snapshots). */
  history: number;
  /** Selected market. */
  market: Venue;
  /** Selected market category. */
  marketType: MarketType;
  /** Maximum symbols of the scan. */
  maximum: number;
  /** Runtime dispatching the picked instrument. */
  runtime: TerminalRuntime;
  /** Whether the isolated Python runtime is enabled. */
  runtimeEnabled: boolean;
  /** The scan job, or null before one starts. */
  scan: ScanJob | null;
  /** Runs one editor action, reporting failures. */
  run: (work: () => Promise<void>) => Promise<void>;
  /** Sets the history bars. */
  setHistory: Dispatch<SetStateAction<number>>;
  /** Sets the market. */
  setMarket: Dispatch<SetStateAction<Venue>>;
  /** Sets the market category. */
  setMarketType: Dispatch<SetStateAction<MarketType>>;
  /** Sets the maximum symbols. */
  setMaximum: Dispatch<SetStateAction<number>>;
  /** Sets the scan job. */
  setScan: Dispatch<SetStateAction<ScanJob | null>>;
  /** Runtime-local script state (client and catalog). */
  state: PythonState;
}

/**
 * Renders the market filter panel: the scan controls, its progress and
 * the matching instruments.
 * @param props Scan values and handlers.
 * @return The fieldset element.
 */
export function ScriptMarketFilterPanel({
  busy,
  chart,
  defaults,
  ensureSaved,
  history,
  market,
  marketType,
  maximum,
  run,
  runtime,
  runtimeEnabled,
  scan,
  setHistory,
  setMarket,
  setMarketType,
  setMaximum,
  setScan,
  state,
}: ScriptMarketFilterPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <fieldset>
      <legend>{t('Market filter')}</legend>
      <div className={styles.toolbar}>
        <label>
          {t('Market')}
          <select
            className="j-select"
            value={market}
            onChange={event => void setMarket(event.target.value as Venue)}
          >
            {[
              'nasdaq',
              'nyse',
              'cboe',
              'twse',
              'tpex',
              'binance',
              'hyperliquid',
              'lighter',
              'bitget',
              'mexc',
              'mock',
            ].map(value => (
              <option key={value} value={value}>
                {value}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t('Category')}
          <select
            className="j-select"
            value={marketType}
            onChange={event =>
              void setMarketType(event.target.value as MarketType)
            }
          >
            {['stock', 'etf', 'spot', 'perp', 'rate'].map(value => (
              <option key={value}>{value}</option>
            ))}
          </select>
        </label>
        <label>
          {t('Maximum symbols')}
          <input
            className="j-input"
            type="number"
            min={1}
            max={10000}
            value={maximum}
            onChange={event => void setMaximum(Number(event.target.value))}
          />
        </label>
        <label>
          {t('History bars (0 = snapshots)')}
          <input
            className="j-input"
            type="number"
            min={0}
            max={500}
            value={history}
            onChange={event => void setHistory(Number(event.target.value))}
          />
        </label>
        <button
          className="j-btn"
          disabled={
            busy ||
            !runtimeEnabled ||
            (!!scan && ['pending', 'running'].includes(scan.status))
          }
          onClick={() =>
            void run(async () => {
              const version = ensureSaved();
              setScan(
                await state.client.scan(version.script_id, {
                  version: version.version,
                  venue: market,
                  market_type: marketType,
                  max_symbols: maximum,
                  history_bars: history,
                  tf: chart.timeframe,
                  inputs: object(defaults),
                })
              );
            })
          }
        >
          {t('Scan market')}
        </button>
        {scan && ['pending', 'running'].includes(scan.status) && (
          <button
            className="j-btn"
            onClick={() =>
              void run(
                async () =>
                  void setScan(await state.client.cancelScan(scan.job_id))
              )
            }
          >
            {t('Cancel scan')}
          </button>
        )}
      </div>
      {scan && (
        <>
          <p role="status">
            {t(
              '{{status}} · {{scanned}}/{{total}} evaluated · {{universe}} eligible · {{matches}} matches · {{errors}} errors {{error}}',
              {
                status: scan.status,
                scanned: scan.scanned,
                total: scan.total,
                universe: scan.universe_count,
                matches: (scan.matches ?? []).length,
                errors: (scan.errors ?? []).length,
                error: scan.error ?? '',
              }
            )}
          </p>
          <div className={styles.toolbar}>
            {(scan.matches ?? []).map((match, index) => (
              <button
                key={index}
                className="j-btn"
                onClick={() => {
                  if (typeof match.instrument_id === 'string') {
                    runtime.dispatch({
                      type: 'setInstrument',
                      chartId: chart.chart_id,
                      instrumentId: match.instrument_id,
                    });
                  }
                }}
              >
                {String(match.instrument_id)}
              </button>
            ))}
          </div>
          <details>
            <summary>{t('Per-symbol errors')}</summary>
            <pre>{JSON.stringify(scan.errors, null, 2)}</pre>
          </details>
        </>
      )}
    </fieldset>
  );
}

/** Props of the live alerts panel. */
export interface ScriptAlertsPanelProps {
  /** Alert jobs of the owned scripts. */
  alerts: AlertJob[];
  /** Whether an editor action is running. */
  busy: boolean;
  /** The active chart the alert evaluates on. */
  chart: ChartState;
  /** Default inputs as JSON text (sent with the alert). */
  defaults: string;
  /** Returns the saved version, throwing when the tab is dirty. */
  ensureSaved: () => ScriptVersion;
  /** Reloads the catalog, alerts and subscriptions. */
  load: () => Promise<void>;
  /** Sets the status message. */
  setMessage: Dispatch<SetStateAction<string | null>>;
  /** Runs one editor action, reporting failures. */
  run: (work: () => Promise<void>) => Promise<void>;
  /** Whether the isolated Python runtime is enabled. */
  runtimeEnabled: boolean;
  /** Sets the selected destinations. */
  setTargets: Dispatch<SetStateAction<string[]>>;
  /** Runtime-local script state (client and catalog). */
  state: PythonState;
  /** Configured alert subscriptions. */
  subscriptions: AlertSubscription[];
  /** Selected destinations of the new alert. */
  targets: string[];
}

/**
 * Renders the live alerts panel: the destination checkboxes, the new-alert
 * button and the alert jobs of this script.
 * @param props Alert values and handlers.
 * @return The fieldset element.
 */
export function ScriptAlertsPanel({
  alerts,
  busy,
  chart,
  defaults,
  ensureSaved,
  load,
  setMessage,
  run,
  runtimeEnabled,
  setTargets,
  state,
  subscriptions,
  targets,
}: ScriptAlertsPanelProps): ReactElement {
  const {t} = useTranslation('shell');
  return (
    <fieldset>
      <legend>{t('Live alerts on this script')}</legend>
      <p className={styles.notice}>
        {t(
          'Enabling pins this saved version and evaluates only future closed bars. Browser/UI is included; select external destinations below. Built-in alert conditions are in the Alert manager.'
        )}
      </p>
      <div className={styles.toolbar}>
        {subscriptions
          .filter(sub => !['UI', 'EXECUTION'].includes(sub.channel))
          .map(sub => (
            <label key={sub.subscription_id} className="j-check">
              <input
                type="checkbox"
                checked={targets.includes(sub.subscription_id)}
                onChange={event =>
                  void setTargets(current =>
                    event.target.checked
                      ? [...current, sub.subscription_id]
                      : current.filter(id => id !== sub.subscription_id)
                  )
                }
              />
              {sub.channel} · {sub.subscription_id}
            </label>
          ))}
        <button
          className="j-btn"
          disabled={busy || !runtimeEnabled}
          onClick={() =>
            void run(async () => {
              const version = ensureSaved();
              await state.client.saveAlert({
                script_id: version.script_id,
                version: version.version,
                instrument_id: chart.instrument_id,
                tf: chart.timeframe,
                inputs: object(defaults),
                subscription_ids: targets,
                enabled: true,
              });
              await load();
              setMessage(t('Future-bar Python alert enabled.'));
            })
          }
        >
          {t('Enable new live alert')}
        </button>
      </div>
      {alerts
        .filter(job => job.script_id && !job.script_id.includes(':'))
        .map(job => (
          <div key={job.job_id} className={styles.row}>
            <span>
              {t(
                '{{script}} v{{version}} · {{instrument}} {{tf}} · {{state}} · {{count}} alerts {{error}}',
                {
                  script: job.script_id,
                  version: job.version,
                  instrument: job.instrument_id,
                  tf: job.tf,
                  state: job.enabled ? t('Enabled') : t('Disabled'),
                  count: job.emitted,
                  error: job.last_error ?? '',
                }
              )}
            </span>
            <button
              className="j-btn"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  const {
                    job_id,
                    created_at_ms,
                    last_processed_ms,
                    last_error,
                    last_checked_ms,
                    emitted,
                    source_hash,
                    title,
                    state: jobState,
                    last_fired_ms,
                    fired_bar_ms,
                    ...body
                  } = job;
                  void source_hash;
                  void title;
                  void jobState;
                  void last_fired_ms;
                  void fired_bar_ms;
                  void created_at_ms;
                  void last_processed_ms;
                  void last_error;
                  void last_checked_ms;
                  void emitted;
                  await state.client.saveAlert(
                    {...body, enabled: !job.enabled},
                    job_id
                  );
                  await load();
                })
              }
            >
              {job.enabled ? t('Disable') : t('Enable')}
            </button>
            <button
              className="j-btn"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await state.client.deleteAlert(job.job_id);
                  await load();
                })
              }
            >
              {t('Delete alert')}
            </button>
          </div>
        ))}
    </fieldset>
  );
}
