/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The settings dialog's input mapping: every Pine input type
 * to its control, inline rows and groups, colours with opacity, UTC times,
 * sessions and the checks of edited values.
 */

import type {InputSpec} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  checkValue,
  collectInputs,
  declaredInputs,
  inputControl,
  inputGroups,
  inputRows,
  joinColor,
  splitColor,
  timeText,
  timeValue,
  type FieldSpec,
  type StudyField,
} from './study-inputs';

/** Every Pine input type as the Market service declares it. */
const PINE_INPUTS: Record<string, InputSpec> = {
  length: {
    default: 20,
    title: 'Length',
    minimum: 1,
    maximum: 500,
    step: 1,
    type: 'int',
    group: 'Average',
    inline: 'len',
    tooltip: 'Bars in the average.',
  },
  mult: {
    default: 2,
    title: 'Multiplier',
    minimum: 0.5,
    step: 0.5,
    type: 'float',
    group: 'Average',
    inline: 'len',
  },
  ma: {
    default: 'SMA',
    title: 'Average',
    options: ['SMA', 'EMA'],
    type: 'string',
    group: 'Average',
  },
  show: {default: true, title: 'Show', type: 'bool'},
  line: {default: '#2196F3FF', title: 'Line', type: 'color'},
  src: {
    default: 'close',
    title: 'Source',
    type: 'source',
    options: ['open', 'high', 'low', 'close', 'hl2', 'hlc3', 'ohlc4', 'hlcc4'],
  },
  other: {default: 'BINANCE:ETHUSDT', title: 'Other', type: 'symbol'},
  tf: {default: '', title: 'Timeframe', type: 'timeframe'},
  tf_fixed: {
    default: '60',
    title: 'Fixed timeframe',
    type: 'timeframe',
    options: ['15', '60', '1D'],
  },
  session: {default: '0930-1600', title: 'Session', type: 'session'},
  start: {default: 1_767_225_600_000, title: 'Start', type: 'time'},
  level: {default: 100.5, title: 'Level', step: 0.1, type: 'price'},
  notes: {default: 'a\nb', title: 'Notes', type: 'text_area'},
  mode: {
    default: 'Fast',
    title: 'Mode',
    type: 'enum',
    options: ['Fast', 'Slow'],
    confirm: true,
  },
};

/**
 * Returns the dialog fields of the Pine inputs.
 * @return Fields in declaration order.
 */
function fields(): StudyField[] {
  return Object.entries(declaredInputs(PINE_INPUTS) ?? {}).map(
    ([name, spec]) => ({name, spec})
  );
}

describe('Pine input mapping', () => {
  it('gives every input type its control', () => {
    const controls = Object.fromEntries(
      fields().map(field => [field.name, inputControl(field.spec)])
    );
    expect(controls).toEqual({
      length: 'number',
      mult: 'number',
      ma: 'choice',
      show: 'bool',
      line: 'color',
      src: 'choice',
      other: 'symbol',
      tf: 'timeframe',
      tf_fixed: 'choice',
      session: 'session',
      start: 'time',
      level: 'number',
      notes: 'textarea',
      mode: 'choice',
    });
  });

  it('keeps types, rows, tooltips and confirmation from the declaration', () => {
    const declared = declaredInputs(PINE_INPUTS);
    expect(declared?.length).toEqual({
      default: 20,
      title: 'Length',
      minimum: 1,
      maximum: 500,
      options: null,
      step: 1,
      group: 'Average',
      tooltip: 'Bars in the average.',
      type: 'int',
      inline: 'len',
    });
    expect(declared?.mode?.confirm).toBe(true);
    const groups = inputGroups(fields());
    expect([...groups.keys()]).toEqual(['Average', 'Inputs']);
    expect(
      inputRows(groups.get('Average') ?? []).map(row =>
        row.map(field => field.name)
      )
    ).toEqual([['length', 'mult'], ['ma']]);
  });

  it('falls back to the default value for catalog inputs', () => {
    const base: FieldSpec = {
      default: 3,
      title: '',
      minimum: null,
      maximum: null,
      options: null,
      step: null,
      group: '',
      tooltip: '',
    };
    expect(inputControl(base)).toBe('number');
    expect(inputControl({...base, default: true})).toBe('bool');
    expect(inputControl({...base, default: '#ff0000'})).toBe('color');
    expect(inputControl({...base, default: 'a', options: ['a']})).toBe(
      'choice'
    );
    expect(inputControl({...base, default: 'text'})).toBe('text');
  });

  it('renders the typed declarations of a Python script', () => {
    // The exact shape `joseph_script.Input.to_json` writes for a typed
    // input: the new keys arrive only when set, and the dialog keeps the
    // control, row and confirmation while ignoring `display` and
    // `active_rule`, which concern the chart and the declaring script.
    const declared = declaredInputs({
      length: {
        default: 20,
        title: 'Length',
        minimum: 1.0,
        maximum: 500.0,
        options: null,
        step: 1.0,
        group: 'Params',
        tooltip: '',
        type: 'int',
        display: ['status_line', 'data_window'],
      },
      use_filter: {
        default: true,
        title: 'Use filter',
        minimum: null,
        maximum: null,
        options: null,
        step: null,
        group: '',
        tooltip: '',
        confirm: true,
        inline: 'filters',
      },
      mode: {
        default: 'Fast',
        title: 'Mode',
        minimum: null,
        maximum: null,
        options: ['Fast', 'Slow'],
        step: null,
        group: '',
        tooltip: '',
        type: 'enum',
      },
      active_length: {
        default: 10,
        title: 'Active length',
        minimum: null,
        maximum: null,
        options: null,
        step: 1.0,
        group: '',
        tooltip: '',
        type: 'int',
        active_rule: true,
      },
    });
    const typed = Object.values(declared ?? {});
    expect(typed.map(field => inputControl(field))).toEqual([
      'number',
      'bool',
      'choice',
      'number',
    ]);
    expect(declared?.length?.type).toBe('int');
    expect(declared?.use_filter?.confirm).toBe(true);
    expect(declared?.mode?.options).toEqual(['Fast', 'Slow']);
    expect(checkValue(declared?.active_length as FieldSpec, '2.5')).toEqual({
      ok: false,
      error: 'Enter a whole number',
    });
  });

  it('splits and joins colours with opacity', () => {
    expect(splitColor('#2196F380')).toEqual({rgb: '#2196f3', opacity: 50});
    expect(splitColor('#2196f3')).toEqual({rgb: '#2196f3', opacity: 100});
    expect(splitColor('nope', '#000000')).toEqual({
      rgb: '#000000',
      opacity: 100,
    });
    expect(joinColor('#ff5252', 100, true)).toBe('#FF5252FF');
    expect(joinColor('#ff5252', 0, true)).toBe('#FF525200');
    expect(joinColor('#ff5252', 50, false)).toBe('#ff5252');
  });

  it('reads and writes times in UTC', () => {
    expect(timeText(1_767_225_600_000)).toBe('2026-01-01T00:00');
    expect(timeValue('2026-01-01T09:30')).toBe(1_767_259_800_000);
    expect(timeValue('')).toBeNaN();
    expect(timeText('x')).toBe('');
  });

  it('checks edited values by type', () => {
    const spec = (name: string) =>
      fields().find(field => field.name === name)?.spec as FieldSpec;
    expect(checkValue(spec('length'), '0')).toEqual({
      ok: false,
      error: 'At least 1',
    });
    expect(checkValue(spec('length'), '2.5')).toEqual({
      ok: false,
      error: 'Enter a whole number',
    });
    expect(checkValue(spec('mult'), '2.5')).toEqual({ok: true, value: 2.5});
    expect(checkValue(spec('session'), '0930-1600:23456')).toEqual({
      ok: true,
      value: '0930-1600:23456',
    });
    expect(checkValue(spec('session'), '9:30-16:00')).toMatchObject({
      ok: false,
    });
    expect(checkValue(spec('start'), 'not a date')).toMatchObject({ok: false});
    expect(checkValue(spec('line'), '#FF5252FF')).toEqual({
      ok: true,
      value: '#FF5252FF',
    });
    expect(checkValue(spec('other'), ' ')).toMatchObject({ok: false});
  });

  it('collects only the values that differ from the defaults', () => {
    const values = Object.fromEntries(
      fields().map(field => [field.name, field.spec.default])
    );
    expect(collectInputs(fields(), values)).toEqual({ok: true, inputs: {}});
    expect(
      collectInputs(fields(), {
        ...values,
        length: '30',
        line: '#FF525280',
        mode: 'Slow',
        start: 1_767_259_800_000,
      })
    ).toEqual({
      ok: true,
      inputs: {
        length: 30,
        line: '#FF525280',
        mode: 'Slow',
        start: 1_767_259_800_000,
      },
    });
  });
});
