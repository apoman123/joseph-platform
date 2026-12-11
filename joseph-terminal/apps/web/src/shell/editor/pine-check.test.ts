/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO stand-in for the Pine compile step: the errors it
 * can tell from the signature table, the declaration and every input kind
 * read into the contracts the Market service returns.
 */

import {describe, expect, it} from 'vitest';
import {
  bindArguments,
  checkPine,
  findCalls,
  inputId,
  literal,
} from './pine-check';

/** A generic study with every input kind. */
const STUDY = `//@version=6
indicator("Inputs demo", shorttitle = "ID", overlay = true, precision = 2)
enum Mode
    fast = "Fast"
    slow = "Slow"
length = input.int(20, "Length", minval = 1, maxval = 500, group = "Average", inline = "a", tooltip = "Bars")
mult = input.float(2.0, "Multiplier", step = 0.5, group = "Average", inline = "a")
kind = input.string("SMA", "Average", options = ["SMA", "EMA"])
show = input.bool(true, "Show")
lineColor = input.color(color.blue, "Line")
src = input.source(close, "Source")
other = input.symbol("BINANCE:ETHUSDT", "Other")
tf = input.timeframe("", "Timeframe")
sess = input.session("0930-1600", "Session")
start = input.time(timestamp("2026-01-01T00:00:00Z"), "Start")
level = input.price(100.5, "Level")
notes = input.text_area("a", "Notes")
mode = input.enum(Mode.fast, "Mode", confirm = true)
untitled = input.int(3)
twin = input.int(4, "Length")
plot(ta.sma(src, length) * mult, "Average", color = lineColor)
`;

describe('Pine DEMO check', () => {
  it('reads literals and binds arguments as the signature table orders them', () => {
    expect(literal('20')).toBe(20);
    expect(literal('"a\\"b"')).toBe('a"b');
    expect(literal('color.red')).toBe('#FF5252FF');
    expect(literal('#2196f380')).toBe('#2196F380');
    expect(literal('[1, 2]')).toEqual([1, 2]);
    expect(literal('close')).toBeUndefined();
    expect(bindArguments('input.int', ['3', '"Len"', '1'])).toEqual(
      new Map([
        ['defval', '3'],
        ['title', '"Len"'],
        ['minval', '1'],
      ])
    );
    expect(
      bindArguments('input.int', ['3', '"Len"', '[1, 2]'])?.get('options')
    ).toBe('[1, 2]');
    expect(bindArguments('plot', ['close', 'colour = color.red'])).toBeNull();
    expect(inputId('RSI Length')).toBe('rsi_length');
    expect(inputId('  %K smoothing ')).toBe('k_smoothing');
    expect(inputId('…')).toBe('input');
  });

  it('finds calls outside comments and strings', () => {
    const calls = findCalls('x = f(1, g(2)) // h(3)\ns = "k(4)"\n');
    expect(calls.map(call => [call.name, call.line, call.column])).toEqual([
      ['f', 1, 5],
      ['g', 1, 10],
    ]);
  });

  it('reads the declaration and every input kind', () => {
    const report = checkPine(STUDY, 'indicator');
    expect(report.errors).toEqual([]);
    expect(report.declaration).toEqual({
      kind: 'indicator',
      version: 6,
      title: 'Inputs demo',
      short_title: 'ID',
      overlay: true,
      format: 'price',
      precision: 2,
      plots: ['Average'],
    });
    expect(Object.keys(report.inputs)).toEqual([
      'length',
      'multiplier',
      'average',
      'show',
      'line',
      'source',
      'other',
      'timeframe',
      'session',
      'start',
      'level',
      'notes',
      'mode',
      'input_14',
      'length_2',
    ]);
    expect(report.inputs.length).toEqual({
      default: 20,
      title: 'Length',
      minimum: 1,
      maximum: 500,
      step: 1,
      group: 'Average',
      tooltip: 'Bars',
      type: 'int',
      inline: 'a',
      confirm: false,
      display: ['status_line', 'data_window'],
      active_rule: false,
    });
    expect(report.inputs.multiplier).toMatchObject({default: 2, step: 0.5});
    expect(report.inputs.average).toMatchObject({
      type: 'string',
      options: ['SMA', 'EMA'],
    });
    expect(report.inputs.show).toMatchObject({type: 'bool', display: []});
    expect(report.inputs.line).toMatchObject({
      type: 'color',
      default: '#2196F3FF',
    });
    expect(report.inputs.source).toMatchObject({
      type: 'source',
      default: 'close',
    });
    expect(report.inputs.source?.options).toHaveLength(8);
    expect(report.inputs.start).toMatchObject({
      type: 'time',
      default: 1_767_225_600_000,
    });
    expect(report.inputs.level).toMatchObject({type: 'price', step: 0.1});
    expect(report.inputs.mode).toMatchObject({
      type: 'enum',
      default: 'Fast',
      options: ['Fast', 'Slow'],
      confirm: true,
    });
    expect(report.inputs.input_14?.title).toBe('Input 14');
  });

  it('reports unknown functions, arguments, roles and declarations', () => {
    const typo = checkPine(
      '//@version=6\nindicator("X")\nx = ta.smaa(close, 3)\nplot(x, colour = color.red)\n',
      'indicator'
    );
    expect(typo.errors).toEqual([
      {
        severity: 'error',
        message: 'Unknown function "ta.smaa".',
        line: 3,
        column: 5,
        code: 'PineCompileError',
      },
      {
        severity: 'error',
        message:
          'The "plot" function does not have an argument with the name "colour".',
        line: 4,
        column: 1,
        code: 'PineCompileError',
      },
    ]);
    expect(
      checkPine('//@version=6\nindicator("X")\n', 'strategy').errors[0]
    ).toMatchObject({
      code: 'PineDeclaration',
      line: 2,
      message:
        'this Pine script declares indicator(), which Joseph saves as indicator, filter, alert; it cannot be a strategy',
    });
    expect(checkPine('plot(close)\n', 'indicator').errors[0]).toMatchObject({
      code: 'PineDeclaration',
      line: 1,
    });
    // The script's own functions, types and methods are not unknown.
    const own = checkPine(
      [
        '//@version=6',
        'indicator("X")',
        'type P',
        '    float v',
        'method twice(P p) => p.v * 2',
        'half(x) => x / 2',
        'p = P.new(1)',
        'a = array.new<float>()',
        'a.push(half(p.twice()))',
        'if (close > open)',
        '    plot(close)',
      ].join('\n'),
      'indicator'
    );
    expect(own.errors).toEqual([]);
  });
});
