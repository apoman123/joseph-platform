/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The multi-backtest launch control: the script bar
 * (script, timeframe, closed bars), the reused Strategy Properties
 * dialog for capital, costs and the UTC backtest range, and the run
 * button that launches the selection through `MultiClient.launchMultiRun`
 * and shows the engine's refusals (the 409 running cap, the 422 empty
 * selection) as user-facing errors.
 */

'use client';
import {TIMEFRAMES, type Timeframe} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {StrategyPropertiesDialog} from '../strategy/strategy-properties-dialog';
import type {MultiStore} from './multi-store';
import styles from './multi.module.css';

/** Script origins in the select's optgroup order, like the strategy panel. */
const ORIGINS = [
  ['builtin', 'Built-in'],
  ['plugin', 'Plugins'],
  ['tenant', 'My scripts'],
] as const;

/** Props of the launch control. */
export interface MultiLaunchProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Feature store. */
  store: MultiStore;
}

/**
 * Formats a UTC epoch millisecond as a `YYYY-MM-DD` day.
 * @param ms UTC epoch milliseconds.
 * @return Day text.
 */
function dayText(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

/**
 * Renders the script bar and the launch control.
 * @param props Context and store.
 * @return Element.
 */
export function MultiLaunch({store}: MultiLaunchProps): ReactNode {
  const state = useStore(store.state);
  useEffect(() => {
    void store.loadScripts();
  }, [store]);
  const script =
    state.scripts.find(row => row.script_id === state.scriptId) ?? null;
  const ready = state.scriptId !== null && state.selection.length > 0;
  const from = state.settings?.from_ms ?? null;
  const to = state.settings?.to_ms ?? null;
  return (
    <section
      className={styles.section}
      aria-label={translate('Launch control', 'features-other')}
      data-testid="multi-launch"
    >
      <label className="j-field">
        <span className="j-label">
          {translate('Strategy script', 'features-other')}
        </span>
        <select
          className="j-select"
          aria-label={translate('Strategy script', 'features-other')}
          data-testid="multi-script-select"
          value={state.scriptId ?? ''}
          onChange={event => void store.selectScript(event.target.value)}
        >
          {ORIGINS.map(([origin, label]) => {
            const rows = state.scripts.filter(row => row.origin === origin);
            return rows.length > 0 ? (
              <optgroup key={origin} label={translate(label, 'features-other')}>
                {rows.map(row => (
                  <option
                    key={row.script_id}
                    value={row.script_id}
                    disabled={!row.enabled}
                  >
                    {row.title}
                    {row.version ? ` (v${row.version})` : ''}
                  </option>
                ))}
              </optgroup>
            ) : null;
          })}
        </select>
      </label>
      <div className={styles.row}>
        <label className="j-field">
          <span className="j-label">
            {translate('Timeframe', 'features-other')}
          </span>
          <select
            className="j-select"
            aria-label={translate('Timeframe', 'features-other')}
            data-testid="multi-tf-select"
            value={state.tf}
            onChange={event =>
              void store.setTimeframe(event.target.value as Timeframe)
            }
          >
            {TIMEFRAMES.map(value => (
              <option key={value} value={value}>
                {value}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">
            {translate('Closed bars', 'features-other')}
          </span>
          <input
            className="j-input j-tabular"
            type="number"
            min={50}
            max={2000}
            aria-label={translate('Closed bars', 'features-other')}
            data-testid="multi-bars"
            value={state.bars}
            onChange={event => void store.setBars(Number(event.target.value))}
          />
        </label>
      </div>
      <div className={styles.row}>
        <button
          type="button"
          className="j-btn j-btn--sm"
          data-testid="multi-properties"
          onClick={store.openDialog}
        >
          {translate('Properties…', 'features-other')}
        </button>
        {state.settings !== null && (
          <span className="j-muted" data-testid="multi-settings-summary">
            {translate('Properties applied', 'features-other')}
            {from !== null || to !== null
              ? translate(' · range {{from}} → {{to}} UTC', 'features-other', {
                  from: from !== null ? dayText(from) : '…',
                  to: to !== null ? dayText(to) : '…',
                })
              : ''}
          </span>
        )}
      </div>
      <div className={styles.row}>
        <button
          type="button"
          className="j-btn j-btn--primary j-btn--sm"
          data-testid="multi-run"
          disabled={!ready || state.launching}
          onClick={() => void store.launch()}
        >
          {state.launching
            ? translate('Launching…', 'features-other')
            : translate('Run multi-backtest', 'features-other')}
        </button>
        {!ready && (
          <span className="j-muted">
            {state.scriptId === null
              ? translate('Load a strategy script first.', 'features-other')
              : translate('Select at least one instrument.', 'features-other')}
          </span>
        )}
      </div>
      {state.launchError !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="multi-launch-error"
        >
          {state.launchError}
        </p>
      )}
      {state.scriptsError !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="multi-scripts-error"
        >
          {state.scriptsError}
        </p>
      )}
      {state.dialogOpen && script !== null && (
        <StrategyPropertiesDialog
          name={script.title}
          settings={state.settings ?? undefined}
          used={null}
          onApply={settings => void store.applySettings(settings)}
          onClose={store.closeDialog}
        />
      )}
    </section>
  );
}
