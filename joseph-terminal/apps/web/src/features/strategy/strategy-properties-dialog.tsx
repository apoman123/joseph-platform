/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Properties dialog (TradingView's strategy
 * Properties and Style tabs): initial capital, base currency, order size,
 * pyramiding, commission, slippage, margin, recalculation, fill options,
 * the backtest date range and the execution-mark style. Every field starts
 * at the value the strategy runs with (its `strategy()` declaration unless
 * changed); OK reruns the strategy with the changes, and "Reset to script
 * values" drops them.
 */

'use client';
import type {
  StrategyMarksStyle,
  StudyStrategySettings,
} from '@joseph/contracts';
import {useState, type ReactNode} from 'react';
import {ScriptDialog} from '../../shell/script-dialog';
import {
  CURRENCIES,
  formOf,
  formProblems,
  fromDateInput,
  settingsOf,
  toDateInput,
  type PropertiesForm,
  type PropertyValue,
  type StrategyArgs,
} from './strategy-properties';
import styles from './report.module.css';

/** Props of the dialog. */
export interface StrategyPropertiesDialogProps {
  /** Strategy name for the title. */
  name: string;
  /** Saved settings, or undefined for the script's values. */
  settings: StudyStrategySettings | undefined;
  /** Arguments the last run used, or null before a run. */
  used: StrategyArgs | null;
  /**
   * Applies new settings (null resets to the script's values).
   * @param settings Settings to save and run with.
   */
  onApply(settings: StudyStrategySettings | null): void;
  /** Closes without changes. */
  onClose(): void;
}

/**
 * Renders the Strategy Properties dialog.
 * @param props Strategy, settings and callbacks.
 * @return Dialog element.
 */
export function StrategyPropertiesDialog({
  name,
  settings,
  used,
  onApply,
  onClose,
}: StrategyPropertiesDialogProps): ReactNode {
  const [form, setForm] = useState<PropertiesForm>(() =>
    formOf(settings, used)
  );
  const problems = formProblems(form);
  const arg = (key: string) => form.args[key];
  const set = (key: string, value: PropertyValue) =>
    void setForm(current => ({
      ...current,
      args: {...current.args, [key]: value},
    }));
  const setMarks = (patch: Partial<StrategyMarksStyle>) =>
    void setForm(current => ({
      ...current,
      marks: {...current.marks, ...patch},
    }));
  const number = (key: string, label: string, step: string, min = 0) => (
    <label className="j-field">
      <span className="j-label">{label}</span>
      <input
        className="j-input j-tabular"
        type="number"
        aria-label={label}
        min={min}
        step={step}
        value={typeof arg(key) === 'number' ? String(arg(key)) : ''}
        onChange={e => void set(key, e.target.valueAsNumber)}
      />
    </label>
  );
  const check = (key: string, label: string) => (
    <label className="j-check">
      <input
        type="checkbox"
        checked={arg(key) === true}
        onChange={e => void set(key, e.target.checked)}
      />
      {label}
    </label>
  );
  const color = (key: keyof StrategyMarksStyle, label: string) => (
    <label className="j-field">
      <span className="j-label">{label}</span>
      <input
        className={styles.color}
        type="color"
        aria-label={label}
        value={String(form.marks[key])}
        onChange={e => void setMarks({[key]: e.target.value})}
      />
    </label>
  );
  return (
    <ScriptDialog title={`${name} properties`} onClose={onClose}>
      <form
        className={styles.dialogBody}
        aria-label="Strategy properties"
        onSubmit={event => {
          event.preventDefault();
          if (problems.length) return;
          onApply(settingsOf(form, used, settings));
        }}
      >
        <fieldset className={styles.fieldset}>
          <legend>Capital and order size</legend>
          {number('initial_capital', 'Initial capital', 'any', 0)}
          <label className="j-field">
            <span className="j-label">Base currency</span>
            <select
              className="j-select"
              aria-label="Base currency"
              value={String(arg('currency') ?? '')}
              onChange={e => void set('currency', e.target.value)}
            >
              {CURRENCIES.map(code => (
                <option key={code || 'default'} value={code}>
                  {code || 'Default (symbol currency)'}
                </option>
              ))}
            </select>
          </label>
          <div className={styles.pair}>
            {number('default_qty_value', 'Order size', 'any', 0)}
            <label className="j-field">
              <span className="j-label">Order size type</span>
              <select
                className="j-select"
                aria-label="Order size type"
                value={String(arg('default_qty_type'))}
                onChange={e => void set('default_qty_type', e.target.value)}
              >
                <option value="fixed">Contracts</option>
                <option value="cash">Cash</option>
                <option value="percent_of_equity">% of equity</option>
              </select>
            </label>
          </div>
          {number('pyramiding', 'Pyramiding (orders)', '1', 0)}
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Costs</legend>
          <div className={styles.pair}>
            {number('commission_value', 'Commission', 'any', 0)}
            <label className="j-field">
              <span className="j-label">Commission type</span>
              <select
                className="j-select"
                aria-label="Commission type"
                value={String(arg('commission_type'))}
                onChange={e => void set('commission_type', e.target.value)}
              >
                <option value="percent">%</option>
                <option value="cash_per_contract">Per contract</option>
                <option value="cash_per_order">Per order</option>
              </select>
            </label>
          </div>
          {number('slippage', 'Slippage (ticks)', '1', 0)}
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Margin</legend>
          <div className={styles.pair}>
            {number('margin_long', 'Margin for long positions (%)', 'any', 0)}
            {number('margin_short', 'Margin for short positions (%)', 'any', 0)}
          </div>
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Recalculate</legend>
          {check('calc_on_order_fills', 'After order is filled')}
          {check('calc_on_every_tick', 'On every tick')}
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Fill orders</legend>
          {check('use_bar_magnifier', 'Use bar magnifier')}
          {check('process_orders_on_close', 'On bar close')}
          <label
            className="j-check"
            title="Runs always fill on the symbol's standard OHLC bars, whatever the chart type."
          >
            <input type="checkbox" checked disabled readOnly />
            Using standard OHLC
          </label>
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Backtest range (UTC)</legend>
          <div className={styles.pair}>
            <label className="j-field">
              <span className="j-label">From</span>
              <input
                className="j-input"
                type="datetime-local"
                aria-label="Backtest from"
                value={toDateInput(form.fromMs)}
                onChange={e =>
                  void setForm(current => ({
                    ...current,
                    fromMs: fromDateInput(e.target.value),
                  }))
                }
              />
            </label>
            <label className="j-field">
              <span className="j-label">To</span>
              <input
                className="j-input"
                type="datetime-local"
                aria-label="Backtest to"
                value={toDateInput(form.toMs)}
                onChange={e =>
                  void setForm(current => ({
                    ...current,
                    toMs: fromDateInput(e.target.value),
                  }))
                }
              />
            </label>
          </div>
          <p className="j-muted">
            Empty runs over every bar the chart loads. A range runs the strategy
            on the bars inside it only.
          </p>
        </fieldset>
        <fieldset className={styles.fieldset}>
          <legend>Style</legend>
          <label className="j-check">
            <input
              type="checkbox"
              checked={form.marks.trades}
              onChange={e => void setMarks({trades: e.target.checked})}
            />
            Trades on chart
          </label>
          <label className="j-check">
            <input
              type="checkbox"
              checked={form.marks.signal_labels}
              onChange={e => void setMarks({signal_labels: e.target.checked})}
            />
            Signal labels
          </label>
          <label className="j-check">
            <input
              type="checkbox"
              checked={form.marks.quantities}
              onChange={e => void setMarks({quantities: e.target.checked})}
            />
            Quantity
          </label>
          <div className={styles.pair}>
            {color('long_color', 'Long entry colour')}
            {color('short_color', 'Short entry colour')}
            {color('exit_color', 'Exit colour')}
          </div>
        </fieldset>
        {problems.length > 0 && (
          <ul className={styles.problems} role="alert">
            {problems.map(problem => (
              <li key={problem}>{problem}</li>
            ))}
          </ul>
        )}
        <div className={styles.dialogActions}>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--sm"
            onClick={() => void onApply(null)}
          >
            Reset to script values
          </button>
          <span className={styles.grow} />
          <button type="button" className="j-btn j-btn--sm" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="j-btn j-btn--primary j-btn--sm"
            disabled={problems.length > 0}
          >
            OK
          </button>
        </div>
      </form>
    </ScriptDialog>
  );
}
