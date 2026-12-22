/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Walk-forward validation of the strategy panel: the engine
 * splits the history into folds and runs the selected strategy in-sample
 * and out-of-sample on each (`POST /v1/backtests/walk-forward`), scoring
 * how well the test window held up against the train window. The verdict
 * band, the out-of-sample aggregate and the per-fold table render here.
 */

import {formatFixed, formatUtcDateTime} from '@joseph/chart-trading';
import type {
  StrategyScript,
  Timeframe,
  WalkForwardResponse,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useState, type ReactNode} from 'react';
import {type WebFeatureContext} from '../../shell/react-bindings';
import {Notice} from '../trading/ui/primitives';
import {runFieldsOf} from './strategy-properties';
import {boundProperties, type StrategyController} from './strategy-store';
import styles from './strategy.module.css';

/** Props of the walk-forward section. */
export interface WalkForwardSectionProps {
  /** Feature context with the strategy client. */
  ctx: WebFeatureContext;
  /** Panel controller, for the run's bars, inputs and properties. */
  controller: StrategyController;
  /** The selected strategy to validate. */
  script: StrategyScript;
  /** Validation target instrument. */
  instrumentId: string;
  /** Validation target timeframe. */
  tf: Timeframe;
  /** Why the strategy cannot run here, or null when it can. */
  refusal: string | null;
}

/** TradingMCP's default fold count, which the engine defaults to. */
const DEFAULT_SPLITS = 3;
/** The largest fold count the fold mechanics support. */
const MAX_SPLITS = 10;
/** TradingMCP's default train share of a fold. */
const DEFAULT_TRAIN_RATIO = 0.7;
/** TradingMCP's smallest train share of a fold. */
const MIN_TRAIN_RATIO = 0.5;
/** TradingMCP's largest train share of a fold. */
const MAX_TRAIN_RATIO = 0.9;

/**
 * Formats a number with a fixed number of decimals, as the panel does.
 * @param value Number, or null.
 * @param digits Decimals.
 * @return Text, or an em dash without a value.
 */
function fixed(value: number | null, digits: number): string {
  return value === null || !Number.isFinite(value)
    ? '—'
    : formatFixed(String(value), digits);
}

/**
 * Formats a percentage number with a sign, as the panel does.
 * @param value Percent number, or null.
 * @param digits Decimals.
 * @return Signed percent text, or an em dash without a value.
 */
function pct(value: number | null, digits = 2): string {
  if (value === null || !Number.isFinite(value)) return '—';
  const text = fixed(value, digits);
  return text === '—' ? text : `${value > 0 ? '+' : ''}${text}%`;
}

/**
 * Formats a UTC epoch millisecond as its calendar day.
 * @param ms UTC epoch milliseconds.
 * @return `YYYY-MM-DD` text.
 */
function day(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

/**
 * Renders one walk-forward validation: the verdict band and score, the
 * fold averages, the out-of-sample aggregate against buy-and-hold and the
 * per-fold table with its caveat.
 * @param props The engine's response.
 * @return Element.
 */
function WalkForwardReport({result}: {result: WalkForwardResponse}): ReactNode {
  const [band = result.verdict, ...rest] = result.verdict.split(' -- ');
  const description = rest.join(' -- ');
  const metric = (label: string, value: string) => (
    <div className={styles.metric}>
      <span className="j-label">{translate(label, 'features-other')}</span>
      <strong className="j-tabular">{value}</strong>
    </div>
  );
  const scoreClass =
    result.robustness_score >= 0.8
      ? 'j-pos'
      : result.robustness_score < 0.2
        ? 'j-neg'
        : undefined;
  return (
    <div data-testid="walk-forward-report">
      <div className={styles.rowHead}>
        <span
          className={`j-badge ${result.robustness_score >= 0.8 ? 'j-badge--live' : ''}`}
        >
          {band}
        </span>
        <strong className={`j-tabular ${scoreClass ?? ''}`}>
          {fixed(result.robustness_score, 2)}
        </strong>
        <span className="j-muted">{description}</span>
      </div>
      <div className={styles.metrics}>
        {metric('Avg train return', pct(result.avg_train_return_pct))}
        {metric('Avg test return', pct(result.avg_test_return_pct))}
        {metric(
          'Scored folds',
          `${result.scored_folds} of ${result.folds.length}`
        )}
        {metric('OOS trades', fixed(result.oos_total_trades, 0))}
        {metric('OOS win rate', pct(result.oos_win_rate_pct, 1))}
        {metric('OOS Sharpe', fixed(result.oos_sharpe_ratio, 2))}
        {metric('OOS max drawdown', pct(result.oos_max_drawdown_pct))}
        {metric('OOS return', pct(result.oos_total_return_pct))}
        {metric('Buy & hold', pct(result.buy_and_hold_return_pct))}
      </div>
      <p className="j-muted">
        {translate(
          '{{bars}} bars · {{from}} – {{to}} · capital {{capital}} · commission {{commission}}% · slippage {{slippage}}% per side',
          'features-other',
          {
            bars: result.total_candles,
            from: formatUtcDateTime(result.from_ms),
            to: formatUtcDateTime(result.to_ms),
            capital: fixed(result.initial_capital, 0),
            commission: fixed(result.commission_pct, 2),
            slippage: fixed(result.slippage_pct, 2),
          }
        )}
      </p>
      {result.insufficient_data_folds > 0 && (
        <Notice tone="warning">
          {translate(
            '{{count}} of {{total}} folds could not warm up in their test window and left the average out.',
            'features-other',
            {
              count: result.insufficient_data_folds,
              total: result.folds.length,
            }
          )}
        </Notice>
      )}
      <table
        className="j-table"
        aria-label={translate('Walk-forward folds', 'features-other')}
      >
        <thead>
          <tr>
            <th>{translate('Fold', 'features-other')}</th>
            <th>{translate('Train window', 'features-other')}</th>
            <th className="j-num">
              {translate('Train ret', 'features-other')}
            </th>
            <th>{translate('Test window', 'features-other')}</th>
            <th className="j-num">{translate('Test ret', 'features-other')}</th>
            <th className="j-num">{translate('Score', 'features-other')}</th>
          </tr>
        </thead>
        <tbody>
          {result.folds.map(fold => (
            <tr key={fold.fold} data-testid={`walk-forward-fold-${fold.fold}`}>
              <td>{fold.fold}</td>
              <td
                title={translate(
                  '{{count}} trades · Sharpe {{sharpe}}',
                  'features-other',
                  {
                    count: fold.train_trades,
                    sharpe: fixed(fold.train_sharpe, 2),
                  }
                )}
              >
                {day(fold.train_from_ms)} – {day(fold.train_to_ms)} ·{' '}
                {fold.train_candles} bars
              </td>
              <td
                className={`j-num ${fold.train_return_pct < 0 ? 'j-neg' : 'j-pos'}`}
              >
                {pct(fold.train_return_pct)}
              </td>
              <td
                title={translate(
                  '{{count}} trades · Sharpe {{sharpe}}',
                  'features-other',
                  {
                    count: fold.test_trades,
                    sharpe: fixed(fold.test_sharpe, 2),
                  }
                )}
              >
                {day(fold.test_from_ms)} – {day(fold.test_to_ms)} ·{' '}
                {fold.test_candles} bars
              </td>
              <td
                className={`j-num ${fold.test_return_pct < 0 ? 'j-neg' : 'j-pos'}`}
              >
                {pct(fold.test_return_pct)}
              </td>
              <td
                className="j-num"
                title={
                  fold.insufficient_data
                    ? translate(
                        'insufficient data: the test window could not warm up',
                        'features-other'
                      )
                    : undefined
                }
              >
                {fold.fold_robustness_score === null
                  ? '—'
                  : fixed(fold.fold_robustness_score, 2)}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="j-muted">{result.caveat}</p>
    </div>
  );
}

/**
 * Renders the walk-forward controls and the validation report.
 * @param props Context, controller, script, target and run refusal.
 * @return Element.
 */
export function WalkForwardSection({
  ctx,
  controller,
  script,
  instrumentId,
  tf,
  refusal,
}: WalkForwardSectionProps): ReactNode {
  const [splits, setSplits] = useState(String(DEFAULT_SPLITS));
  const [ratio, setRatio] = useState(String(DEFAULT_TRAIN_RATIO));
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<WalkForwardResponse | null>(null);

  const run = async () => {
    setError(null);
    const nSplits = Number(splits);
    const trainRatio = Number(ratio);
    if (!Number.isInteger(nSplits) || nSplits < 2 || nSplits > MAX_SPLITS) {
      setError(
        translate(
          'Folds must be a whole number between 2 and {{max}}.',
          'features-other',
          {
            max: MAX_SPLITS,
          }
        )
      );
      return;
    }
    if (
      !Number.isFinite(trainRatio) ||
      trainRatio < MIN_TRAIN_RATIO ||
      trainRatio > MAX_TRAIN_RATIO
    ) {
      setError(
        translate(
          'The train share must be between {{min}} and {{max}}.',
          'features-other',
          {
            min: MIN_TRAIN_RATIO,
            max: MAX_TRAIN_RATIO,
          }
        )
      );
      return;
    }
    setRunning(true);
    try {
      const current = controller.state.get();
      const properties = boundProperties(current.properties);
      const range = runFieldsOf(current.strategySettings[script.script_id]);
      setResult(
        await ctx.clients.strategy.walkForward({
          instrument_id: instrumentId,
          timeframe: tf,
          limit: current.bars,
          ...(range.from_ms !== undefined ? {from_ms: range.from_ms} : {}),
          ...(range.to_ms !== undefined ? {to_ms: range.to_ms} : {}),
          script_id: script.script_id,
          n_splits: nSplits,
          train_ratio: trainRatio,
          inputs: current.inputs,
          settings: {
            initial_capital: properties.initialEquity,
            commission_pct: properties.commissionBps / 100,
            slippage_pct: properties.slippageBps / 100,
          },
        })
      );
    } catch (err) {
      setResult(null);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  return (
    <fieldset className={styles.section} data-testid="walk-forward">
      <legend className="j-label">
        {translate('Walk-forward validation', 'features-other')}
      </legend>
      <p className="j-muted">
        {translate(
          "Splits the history into folds and runs {{title}} in-sample and out-of-sample on each, scoring how well the test window held up against the train window. The engine runs every slice with the strategy's warmup history in front of it.",
          'features-other',
          {title: script.title}
        )}
      </p>
      <div className={styles.row2}>
        <label className="j-field">
          <span className="j-label">
            {translate('Folds', 'features-other')}
          </span>
          <input
            className="j-input j-tabular"
            type="number"
            min={2}
            max={MAX_SPLITS}
            step={1}
            aria-label={translate('Walk-forward folds', 'features-other')}
            value={splits}
            onChange={e => {
              setSplits(e.target.value);
              setResult(null);
            }}
          />
        </label>
        <label className="j-field">
          <span className="j-label">
            {translate('Train share', 'features-other')}
          </span>
          <input
            className="j-input j-tabular"
            type="number"
            min={MIN_TRAIN_RATIO}
            max={MAX_TRAIN_RATIO}
            step={0.05}
            aria-label={translate('Walk-forward train share', 'features-other')}
            value={ratio}
            onChange={e => {
              setRatio(e.target.value);
              setResult(null);
            }}
          />
        </label>
      </div>
      <div className={styles.actions}>
        <button
          type="button"
          className="j-btn j-btn--primary j-btn--sm"
          disabled={running || refusal !== null}
          onClick={() => void run()}
        >
          {running
            ? translate('Validating…', 'features-other')
            : translate('Run walk-forward', 'features-other')}
        </button>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {result && <WalkForwardReport result={result} />}
    </fieldset>
  );
}
