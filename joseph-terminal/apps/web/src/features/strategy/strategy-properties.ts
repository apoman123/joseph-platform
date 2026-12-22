/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Strategy Properties: the dialog's form, the `strategy()`
 * arguments a run's report says it used (the inverse of the engine's
 * `Props::from_json`), the overrides a run sends as
 * `ScriptRun.strategy_properties`, the backtest date range and the
 * execution-mark style, all saved per study in the workspace
 * (`StudyState.strategy`).
 */

import type {
  BacktestProps,
  StrategyMarksStyle,
  StudyStrategySettings,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/** A `strategy()` argument value. */
export type PropertyValue = string | number | boolean;

/** `strategy()` arguments by name. */
export type StrategyArgs = Record<string, PropertyValue>;

/** TradingView's execution-mark colours and the marks it shows by default. */
export const DEFAULT_MARKS: StrategyMarksStyle = {
  trades: true,
  signal_labels: true,
  quantities: true,
  long_color: '#2962ff',
  short_color: '#f23645',
  exit_color: '#e040fb',
};

/** A study without saved settings: the script's values, default marks. */
export const DEFAULT_SETTINGS: StudyStrategySettings = {
  properties: {},
  from_ms: null,
  to_ms: null,
  marks: DEFAULT_MARKS,
};

/** Account currencies the dialog offers (empty: the symbol's own). */
export const CURRENCIES: readonly string[] = [
  '',
  'USD',
  'EUR',
  'GBP',
  'JPY',
  'CHF',
  'AUD',
  'CAD',
  'NZD',
  'HKD',
  'SGD',
  'TWD',
  'CNY',
  'KRW',
  'INR',
  'USDT',
  'USDC',
  'BTC',
  'ETH',
];

/** TradingView's defaults for a Pine v6 strategy (`Props::default`). */
export const TRADINGVIEW_DEFAULTS: StrategyArgs = {
  initial_capital: 1_000_000,
  default_qty_type: 'fixed',
  default_qty_value: 1,
  pyramiding: 0,
  commission_type: 'percent',
  commission_value: 0,
  slippage: 0,
  process_orders_on_close: false,
  calc_on_order_fills: false,
  calc_on_every_tick: false,
  margin_long: 100,
  margin_short: 100,
  use_bar_magnifier: false,
  currency: '',
};

/**
 * Returns the `strategy()` arguments a run's properties come from, as the
 * dialog edits them (the inverse of `Props::from_json`, as `to_json`).
 * @param props Properties from a report's Properties tab.
 * @return Arguments by name; `currency` is empty for the symbol's own.
 */
export function argsFromProps(props: BacktestProps): StrategyArgs {
  return {
    initial_capital: props.initial_capital,
    default_qty_type: props.qty_type,
    default_qty_value: props.qty_value,
    pyramiding: props.pyramiding,
    commission_type: props.commission_type,
    commission_value: props.commission_value,
    slippage: props.slippage,
    process_orders_on_close: props.process_orders_on_close,
    calc_on_order_fills: props.calc_on_order_fills,
    calc_on_every_tick: props.calc_on_every_tick,
    margin_long: props.margin_long,
    margin_short: props.margin_short,
    use_bar_magnifier: props.use_bar_magnifier,
    currency: props.currency ?? '',
  };
}

/** The Strategy Properties form. */
export interface PropertiesForm {
  /** `strategy()` arguments shown in the dialog. */
  args: StrategyArgs;
  /** Inclusive backtest start, UTC ms, or null. */
  fromMs: number | null;
  /** Exclusive backtest end, UTC ms, or null. */
  toMs: number | null;
  /** Mark style. */
  marks: StrategyMarksStyle;
}

/**
 * Returns the form of a study: its saved overrides over the values the
 * script uses (from its last report, else TradingView's defaults).
 * @param settings Saved settings, or undefined.
 * @param used Arguments the last run used, or null before a run.
 * @return Form values.
 */
export function formOf(
  settings: StudyStrategySettings | undefined,
  used: StrategyArgs | null
): PropertiesForm {
  const saved = settings ?? DEFAULT_SETTINGS;
  const overrides = Object.fromEntries(
    Object.entries(saved.properties).flatMap(([key, value]) =>
      value === undefined ? [] : [[key, value]]
    )
  );
  return {
    args: {...TRADINGVIEW_DEFAULTS, ...(used ?? {}), ...overrides},
    fromMs: saved.from_ms,
    toMs: saved.to_ms,
    marks: {...DEFAULT_MARKS, ...saved.marks},
  };
}

/**
 * Returns the arguments of `form` that differ from the values the script
 * uses, plus those saved before: what a run sends as `strategy_properties`.
 * @param form Edited form.
 * @param used Arguments the last run used (the script's values for every
 *     key not overridden), or null before a run.
 * @param saved Overrides saved before.
 * @return Overrides by name.
 */
export function overridesOf(
  form: PropertiesForm,
  used: StrategyArgs | null,
  saved: StudyStrategySettings['properties']
): StrategyArgs {
  const base = {...TRADINGVIEW_DEFAULTS, ...(used ?? {})};
  const out: StrategyArgs = {};
  for (const [key, value] of Object.entries(form.args)) {
    if (key in saved || base[key] !== value) out[key] = value;
  }
  return out;
}

/**
 * Lists what is wrong with a form, in the dialog's words.
 * @param form Form.
 * @return Problems; empty when the form can run.
 */
export function formProblems(form: PropertiesForm): string[] {
  const problems: string[] = [];
  const number = (key: string) => {
    const value = form.args[key];
    return typeof value === 'number' ? value : Number.NaN;
  };
  const capital = number('initial_capital');
  if (!(capital > 0 && capital <= 1e15)) {
    problems.push(
      translate('Initial capital must be above zero.', 'features-other')
    );
  }
  if (!(number('default_qty_value') > 0)) {
    problems.push(
      translate('Order size must be above zero.', 'features-other')
    );
  }
  const pyramiding = number('pyramiding');
  if (!(pyramiding >= 0 && pyramiding <= 1000)) {
    problems.push(
      translate('Pyramiding must be 0 to 1,000 orders.', 'features-other')
    );
  }
  if (!(number('commission_value') >= 0)) {
    problems.push(
      translate('Commission cannot be negative.', 'features-other')
    );
  }
  if (!(number('slippage') >= 0)) {
    problems.push(translate('Slippage cannot be negative.', 'features-other'));
  }
  for (const key of ['margin_long', 'margin_short']) {
    const margin = number(key);
    if (!(margin >= 0 && margin <= 100)) {
      problems.push(translate('Margin must be 0% to 100%.', 'features-other'));
      break;
    }
  }
  if (form.fromMs !== null && form.toMs !== null && form.fromMs >= form.toMs) {
    problems.push(
      translate(
        'The backtest range must end after it starts.',
        'features-other'
      )
    );
  }
  return problems;
}

/**
 * Returns the saved settings of a submitted form.
 * @param form Form.
 * @param used Arguments the last run used, or null.
 * @param saved Settings saved before, or undefined.
 * @return Settings for `StudyState.strategy`.
 */
export function settingsOf(
  form: PropertiesForm,
  used: StrategyArgs | null,
  saved: StudyStrategySettings | undefined
): StudyStrategySettings {
  const properties = overridesOf(
    form,
    used,
    saved?.properties ?? DEFAULT_SETTINGS.properties
  );
  // Integers where the engine reads counts.
  for (const key of ['pyramiding', 'slippage']) {
    const value = properties[key];
    if (typeof value === 'number') properties[key] = Math.round(value);
  }
  return {
    properties,
    from_ms: form.fromMs,
    to_ms: form.toMs,
    marks: {...form.marks},
  };
}

/** What a run of a strategy study sends besides its inputs. */
export interface StrategyRunFields {
  /** `strategy()` properties replacing the script's. */
  strategy_properties?: StrategyArgs;
  /** Inclusive backtest start. */
  from_ms?: number;
  /** Exclusive backtest end. */
  to_ms?: number;
}

/**
 * Returns the run fields of a study's settings: its overrides (left out
 * when there are none; an empty currency is the symbol's own and is not
 * sent) and its date range.
 * @param settings Saved settings, or undefined.
 * @return Fields to spread into a run request.
 */
export function runFieldsOf(
  settings: StudyStrategySettings | undefined
): StrategyRunFields {
  if (!settings) return {};
  const properties: StrategyArgs = {};
  for (const [key, value] of Object.entries(settings.properties)) {
    if (value === undefined || (key === 'currency' && value === '')) continue;
    properties[key] = value;
  }
  return {
    ...(Object.keys(properties).length
      ? {strategy_properties: properties}
      : {}),
    ...(settings.from_ms !== null ? {from_ms: settings.from_ms} : {}),
    ...(settings.to_ms !== null ? {to_ms: settings.to_ms} : {}),
  };
}

/**
 * Formats a UTC time for a `datetime-local` input.
 * @param ms UTC epoch ms, or null.
 * @return `YYYY-MM-DDTHH:mm`, or an empty string.
 */
export function toDateInput(ms: number | null): string {
  return ms === null ? '' : new Date(ms).toISOString().slice(0, 16);
}

/**
 * Reads a `datetime-local` input as UTC.
 * @param text Input value.
 * @return UTC epoch ms, or null when empty or invalid.
 */
export function fromDateInput(text: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(text)) return null;
  const ms = Date.parse(`${text}:00Z`);
  return Number.isFinite(ms) ? ms : null;
}
