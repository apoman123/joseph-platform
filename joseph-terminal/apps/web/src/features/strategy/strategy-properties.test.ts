/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the Strategy Properties mapping: report
 * properties to `strategy()` arguments, the form, the overrides a run
 * sends, validation and the date range.
 */

import type {BacktestProps, StudyStrategySettings} from '@joseph/contracts';
import {demoProps} from '@joseph/mock-provider';
import {describe, expect, it} from 'vitest';
import {
  DEFAULT_MARKS,
  DEFAULT_SETTINGS,
  TRADINGVIEW_DEFAULTS,
  argsFromProps,
  formOf,
  formProblems,
  fromDateInput,
  overridesOf,
  runFieldsOf,
  settingsOf,
  toDateInput,
} from './strategy-properties';

/** Properties of a declared strategy, as a report returns them. */
const PROPS: BacktestProps = demoProps(
  {
    initial_capital: 10_000,
    default_qty_type: 'strategy.percent_of_equity',
    default_qty_value: 10,
    commission_type: 'strategy.commission.cash_per_order',
    commission_value: 1,
    pyramiding: 2,
    margin_long: 50,
  },
  0.5
);

describe('argsFromProps', () => {
  it('inverts the engine reading of strategy() arguments', () => {
    const args = argsFromProps(PROPS);
    expect(args).toMatchObject({
      initial_capital: 10_000,
      default_qty_type: 'percent_of_equity',
      default_qty_value: 10,
      commission_type: 'cash_per_order',
      commission_value: 1,
      pyramiding: 2,
      margin_long: 50,
      margin_short: 100,
      currency: '',
    });
    // Reading the arguments back gives the same properties.
    expect(demoProps(args, 0.5)).toEqual(PROPS);
    expect(argsFromProps({...PROPS, currency: 'EUR'}).currency).toBe('EUR');
  });
});

describe('form and overrides', () => {
  it('starts from TradingView defaults, the run, then saved changes', () => {
    expect(formOf(undefined, null).args).toEqual(TRADINGVIEW_DEFAULTS);
    const used = argsFromProps(PROPS);
    const saved: StudyStrategySettings = {
      ...DEFAULT_SETTINGS,
      properties: {slippage: 3},
      from_ms: 1000,
    };
    const form = formOf(saved, used);
    expect(form.args.initial_capital).toBe(10_000);
    expect(form.args.slippage).toBe(3);
    expect(form.fromMs).toBe(1000);
    expect(form.marks).toEqual(DEFAULT_MARKS);
  });

  it('sends only what differs from the script, plus earlier changes', () => {
    const used = argsFromProps(PROPS);
    const form = formOf(undefined, used);
    form.args = {...form.args, initial_capital: 5000};
    expect(overridesOf(form, used, {})).toEqual({initial_capital: 5000});
    expect(overridesOf(form, used, {pyramiding: 2})).toEqual({
      initial_capital: 5000,
      pyramiding: 2,
    });
  });

  it('saves settings with whole tick and order counts', () => {
    const used = argsFromProps(PROPS);
    const form = formOf(undefined, used);
    form.args = {...form.args, slippage: 2.6, pyramiding: 1.2};
    form.marks = {...form.marks, quantities: false};
    form.toMs = 5000;
    const settings = settingsOf(form, used, undefined);
    expect(settings).toEqual({
      properties: {slippage: 3, pyramiding: 1},
      from_ms: null,
      to_ms: 5000,
      marks: {...DEFAULT_MARKS, quantities: false},
    });
  });

  it('turns settings into run fields', () => {
    expect(runFieldsOf(undefined)).toEqual({});
    expect(runFieldsOf(DEFAULT_SETTINGS)).toEqual({});
    expect(
      runFieldsOf({
        properties: {initial_capital: 5000, currency: ''},
        from_ms: 10,
        to_ms: null,
        marks: DEFAULT_MARKS,
      })
    ).toEqual({strategy_properties: {initial_capital: 5000}, from_ms: 10});
    expect(
      runFieldsOf({...DEFAULT_SETTINGS, properties: {currency: 'EUR'}})
    ).toEqual({strategy_properties: {currency: 'EUR'}});
  });
});

describe('validation and dates', () => {
  it('lists problems in the dialog words', () => {
    const form = formOf(undefined, null);
    expect(formProblems(form)).toEqual([]);
    form.args = {
      ...form.args,
      initial_capital: 0,
      default_qty_value: Number.NaN,
      margin_long: 150,
      slippage: -1,
    };
    form.fromMs = 10;
    form.toMs = 5;
    expect(formProblems(form)).toEqual([
      'Initial capital must be above zero.',
      'Order size must be above zero.',
      'Slippage cannot be negative.',
      'Margin must be 0% to 100%.',
      'The backtest range must end after it starts.',
    ]);
  });

  it('reads and writes datetime-local values in UTC', () => {
    const ms = Date.UTC(2026, 0, 2, 3, 4);
    expect(toDateInput(ms)).toBe('2026-01-02T03:04');
    expect(fromDateInput('2026-01-02T03:04')).toBe(ms);
    expect(fromDateInput('')).toBeNull();
    expect(fromDateInput('nonsense')).toBeNull();
    expect(toDateInput(null)).toBe('');
  });
});
