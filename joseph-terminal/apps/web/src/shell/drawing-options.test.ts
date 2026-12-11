/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests of the structured drawing options. */

import type {DrawingDocument} from '@joseph/contracts';
import {createDrawing} from '@joseph/drawing-core';
import {describe, expect, it} from 'vitest';
import {
  barOpenAt,
  coordinateFields,
  optionsFor,
  readLevels,
  readOptions,
  readPosition,
  stepPrice,
  withLevels,
  withOptions,
  withPosition,
} from './drawing-options';

/**
 * Returns a drawing of a tool.
 * @param toolId Tool id.
 * @param props Props.
 * @param anchors Anchor prices.
 * @return Document.
 */
function doc(
  toolId: string,
  props: Record<string, unknown> = {},
  anchors: string[] = ['100', '110']
): DrawingDocument {
  return createDrawing({
    toolId,
    toolVersion: 1,
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: null,
    anchors: anchors.map((price, i) => ({time_ms: i * 60_000, price})),
    style: {color: '#e66fd2', line_width: 1, line_style: 'solid'},
    props,
    zIndex: 1,
    nowMs: 1,
    newId: () => 'd',
  });
}

describe('drawing options', () => {
  it('offers options by tool', () => {
    expect(optionsFor('reference.trend-line')).toMatchObject({
      extend: true,
      stats: true,
      text: true,
      levels: false,
    });
    expect(optionsFor('reference.fib-retracement')).toMatchObject({
      levels: true,
      priceLabels: true,
    });
    expect(optionsFor('reference.long-position').position).toBe(true);
    expect(optionsFor('horizontal-ray').inlinePrice).toBe(true);
    expect(optionsFor('callout')).toMatchObject({
      text: true,
      secondColor: true,
    });
  });

  it('writes reference options into the reference style', () => {
    const next = withOptions(doc('reference.trend-line'), {
      stats: true,
      bold: true,
      textAlign: 'right',
      extendRight: true,
    });
    expect(next.style.extend_right).toBe(true);
    expect(
      (next.props as {reference_style: Record<string, unknown>}).reference_style
    ).toMatchObject({showStats: true, bold: true, horzLabelsAlign: 'right'});
    expect(readOptions(next)).toMatchObject({
      stats: true,
      bold: true,
      textAlign: 'right',
      extendRight: true,
    });
  });

  it('writes first-party options into style and props', () => {
    const next = withOptions(doc('callout'), {
      textColor: '#112233',
      fontSize: 16,
      italic: true,
      secondColor: '#445566',
      priceLabels: true,
    });
    expect(next.style).toMatchObject({
      text_color: '#112233',
      font_size: 16,
      fill_color: '#44556640',
      show_labels: true,
    });
    expect(next.props).toMatchObject({italic: true});
    expect(readOptions(next).secondColor).toBe('#445566');
    expect(
      readOptions(withOptions(next, {secondColor: null})).secondColor
    ).toBe(null);
  });

  it('edits reference Fibonacci levels, keeping their other settings', () => {
    const fib = doc('reference.fib-retracement', {
      reference_style: {
        levels: [
          {coeff: 0, color: '#787b86', visible: true, width: 2},
          {coeff: 0.618, color: '#089981', visible: true},
        ],
      },
    });
    const levels = readLevels(fib);
    expect(levels).toEqual([
      {value: '0', color: '#787b86', visible: true},
      {value: '0.618', color: '#089981', visible: true},
    ]);
    const next = withLevels(fib, [
      {value: '0', color: '#787b86', visible: false},
      {value: '1.272', color: null, visible: true},
    ]);
    const saved = (next.props as {reference_style: {levels: unknown[]}})
      .reference_style.levels;
    expect(saved).toEqual([
      {coeff: 0, color: '#787b86', visible: false, width: 2},
      {coeff: 1.272, color: '#e66fd2', visible: true},
    ]);
  });

  it('stores first-party levels as decimal strings of the visible ones', () => {
    const fib = doc('fib-retracement', {levels: ['0', '0.5', '1']});
    const next = withLevels(fib, [
      {value: '0', color: null, visible: true},
      {value: '0.5', color: null, visible: false},
      {value: '1.618', color: null, visible: true},
    ]);
    expect(next.props).toEqual({levels: ['0', '1.618']});
  });

  it('types take profit and stop loss as prices for both families', () => {
    const reference = doc(
      'reference.long-position',
      {reference_style: {profitLevel: 200, stopLevel: 100}},
      ['100']
    );
    const plan = readPosition(reference, '0.5');
    expect(plan).toMatchObject({target: '200', stop: '50', entry: '100'});
    const next = withPosition(
      reference,
      {...plan, target: '110', stop: '95', alwaysShowStats: true},
      '0.5'
    );
    expect(
      (next.props as {reference_style: Record<string, unknown>}).reference_style
    ).toMatchObject({profitLevel: 20, stopLevel: 10, showStats: true});
    const first = doc('short-position', {}, ['100', '90', '105']);
    const short = readPosition(first, '0.5');
    expect(short).toMatchObject({side: 'short', target: '90', stop: '105'});
    const moved = withPosition(
      first,
      {...short, target: '80', account: '5000', risk: '2'},
      '0.5'
    );
    expect(moved.anchors.map(a => a.price)).toEqual(['100', '80', '105']);
    expect(moved.props).toMatchObject({
      sizing: {account: '5000', risk: '2', risk_is_percent: true, lot: '0'},
    });
    expect(() => withPosition(first, {...short, stop: '95'}, null)).toThrow(
      'Stop loss must be above'
    );
  });

  it('shows the coordinate fields each tool has', () => {
    expect(coordinateFields('reference.horizontal-line', 0)).toEqual({
      time: false,
      price: true,
    });
    expect(coordinateFields('vertical-line', 0)).toEqual({
      time: true,
      price: false,
    });
    expect(coordinateFields('trendline', 1)).toEqual({time: true, price: true});
  });

  it('moves a typed time to its bar open and steps prices by ticks', () => {
    const bars = [0, 60_000, 120_000];
    expect(barOpenAt(90_000, bars, 60_000)).toBe(60_000);
    expect(barOpenAt(125_000, bars, 60_000)).toBe(120_000);
    expect(barOpenAt(250_000, bars, 60_000)).toBe(240_000);
    expect(barOpenAt(-30_000, bars, 60_000)).toBe(-60_000);
    expect(stepPrice('100.5', 1, '0.5')).toBe('101');
    expect(stepPrice('-1', -2, '0.25')).toBe('-1.5');
    expect(stepPrice('abc', 1, '0.5')).toBe('abc');
  });
});
