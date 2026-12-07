/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Study styles applied to run results (plots, levels, fills)
 * and the status-line values with their precision.
 */

import type {ScriptResult} from '@joseph/contracts';
import {defaultStudyStyle} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {formatStudyValue, statusValues, styledResult} from './study-look';

/** A pane study result with two plots, two levels and a fill. */
const RESULT: ScriptResult = {
  script_id: 'builtin:rsi',
  version: 0,
  kind: 'indicator',
  instrument_id: 'mock:perp:BTCUSD',
  tf: '5m',
  overlay: false,
  source_hash: 'h',
  bars_count: 2,
  data_source: 'DEMO',
  plots: [
    {
      name: 'RSI',
      points: [
        {time_ms: 1, value: 40.123456},
        {time_ms: 2, value: 55.5},
      ],
    },
    {name: 'Debug', points: [{time_ms: 2, value: 1}]},
  ],
  plot_styles: {
    RSI: {color: '#7e57c2', style: 'line', width: 1},
    Debug: {color: '#ffffff', display: 'data_window'},
  },
  visuals: [
    {id: 'Upper', kind: 'hline', data: {price: 70, color: '#787b86'}},
    {id: 'Lower', kind: 'hline', data: {price: 30, color: '#787b86'}},
    {
      id: 'fill:Upper:Lower',
      kind: 'fill',
      data: {first: 'Upper', second: 'Lower', color: '#7e57c2', opacity: 0.1},
    },
  ],
  fills: [],
  trades: [],
  orders: [],
  equity_curve: [],
  metrics: {},
  position_size: 0,
  complete: true,
  feed_state: 'LIVE',
};

describe('styledResult', () => {
  it('applies plot, level and fill overrides without changing the result', () => {
    const style = {
      ...defaultStudyStyle(),
      plots: {
        RSI: {
          width: 3,
          plot_type: 'step' as const,
          line_style: 'dashed' as const,
        },
      },
      levels: {Upper: {value: 80, color: '#ff0000'}, Lower: {visible: false}},
      fills: {'fill:Upper:Lower': {opacity: 0.4}},
    };
    const styled = styledResult(RESULT, {colors: {RSI: '#00ff00'}, style});
    expect(styled.plot_styles?.RSI).toMatchObject({
      color: '#00ff00',
      width: 3,
      style: 'step',
      line_style: 'dashed',
    });
    const [upper, lower, fill] = styled.visuals ?? [];
    expect(upper?.data).toMatchObject({price: 80, color: '#ff0000'});
    expect(lower?.data.hidden).toBe(true);
    expect(fill?.data.opacity).toBe(0.4);
    expect(RESULT.visuals?.[0]?.data.price).toBe(70);
  });

  it('removes hidden fills and marks hidden plots', () => {
    const style = {
      ...defaultStudyStyle(),
      plots: {RSI: {visible: false}},
      fills: {'fill:Upper:Lower': {visible: false}},
    };
    const styled = styledResult(RESULT, {colors: {}, style});
    expect(styled.plot_styles?.RSI?.hidden).toBe(true);
    expect(styled.visuals?.map(visual => visual.id)).toEqual([
      'Upper',
      'Lower',
    ]);
  });
});

describe('status line', () => {
  it('lists drawn plot values at the latest or the crosshair bar', () => {
    const style = defaultStudyStyle();
    expect(statusValues(RESULT, {colors: {}, style}, null)).toEqual([
      {name: 'RSI', text: '55.5000', color: '#7e57c2'},
    ]);
    expect(
      statusValues(RESULT, {colors: {}, style: {...style, precision: 2}}, 1)
    ).toEqual([{name: 'RSI', text: '40.12', color: '#7e57c2'}]);
    expect(
      statusValues(
        RESULT,
        {colors: {}, style: {...style, status_values: false}},
        null
      )
    ).toEqual([]);
    expect(statusValues(undefined, {colors: {}, style}, null)).toEqual([]);
  });

  it('formats values with the chosen precision', () => {
    expect(formatStudyValue(1234.5678, null)).toBe('1,234.57');
    expect(formatStudyValue(12, null)).toBe('12');
    expect(formatStudyValue(0.5, 0)).toBe('1');
    expect(formatStudyValue(null, 2)).toBe('—');
  });
});
