/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the render-variant styles: the hollow candle
 * colours per bar, the baseline split at the pane-height level and the
 * high-low bars, painted through a recording context.
 */

import {describe, expect, it} from 'vitest';
import {defaultAppearance} from '../../appearance';
import type {
  ChartAppearance,
  ChartBar,
  CoordinateTransform,
} from '../../chart-port';
import {createRecordingContext} from '../../testing/fake-chart-port';
import {DEFAULT_CHART_THEME} from '../../theme';
import {
  drawBaselineVariant,
  drawHighLowVariant,
  hollowCandleColors,
  splitAtBaseline,
} from './lwc-render-variants';

/**
 * Returns the default appearance with some values changed.
 * @param patch Values to change.
 * @return Appearance.
 */
function look(patch: Partial<ChartAppearance> = {}): ChartAppearance {
  return {...defaultAppearance(DEFAULT_CHART_THEME), ...patch};
}

/**
 * Builds a final bar.
 * @param open Open.
 * @param high High.
 * @param low Low.
 * @param close Close.
 * @param timeMs Start (UTC ms).
 * @return Bar.
 */
function bar(
  open: number,
  high: number,
  low: number,
  close: number,
  timeMs = 0
): ChartBar {
  return {timeMs, open, high, low, close, volume: 1, final: true};
}

/**
 * Builds a linear transform: bars are 10 px apart, price 200 at the top and
 * 100 at the bottom of a 500 px pane.
 * @param height Pane height.
 * @param width Plot width.
 * @return Transform.
 */
function transform(height = 500, width = 1000): CoordinateTransform {
  return {
    timeToX: timeMs => (timeMs / 60_000) * 10,
    priceToY: price => ((200 - price) / 100) * height,
    xToTime: () => null,
    yToPrice: () => null,
    width,
    height,
  };
}

describe('hollowCandleColors', () => {
  it('hollows strictly rising bars and keeps a border on them', () => {
    const colors = hollowCandleColors(bar(10, 12, 10, 12), null, look());
    expect(colors.color).toBe('rgba(0, 0, 0, 0)');
    expect(colors.borderColor).toBe(look().colors.borderUp);
    expect(colors.wickColor).toBe(look().colors.wickUp);
  });

  it('fills falling bars and doji, bordering only when asked', () => {
    const falling = bar(12, 12, 10, 10);
    const plain = hollowCandleColors(falling, null, look());
    expect(plain.color).toBe(look().colors.down);
    // A border the same colour as the fill stays invisible.
    expect(plain.borderColor).toBe(look().colors.down);
    const bordered = hollowCandleColors(
      falling,
      null,
      look({bordersVisible: true})
    );
    expect(bordered.borderColor).toBe(look().colors.borderDown);
    // A doji is not hollow: the rule is strictly above the open.
    const doji = hollowCandleColors(bar(10, 11, 9, 10), null, look());
    expect(doji.color).toBe(look().colors.up);
  });

  it('follows the previous close for the colours when asked', () => {
    const previous = bar(14, 16, 13, 15);
    const colors = hollowCandleColors(
      bar(10, 12, 10, 12),
      previous,
      look({colorOnPreviousClose: true})
    );
    // Hollow against its own open, coloured against the previous close.
    expect(colors.color).toBe('rgba(0, 0, 0, 0)');
    expect(colors.borderColor).toBe(look().colors.borderDown);
  });
});

describe('splitAtBaseline', () => {
  it('keeps a segment whole while both points share a side', () => {
    expect(splitAtBaseline({x: 0, y: 10}, {x: 10, y: 20}, 100)).toEqual([
      [
        {x: 0, y: 10},
        {x: 10, y: 20},
      ],
    ]);
  });

  it('splits a crossing segment at the level', () => {
    expect(splitAtBaseline({x: 0, y: 0}, {x: 100, y: 200}, 100)).toEqual([
      [
        {x: 0, y: 0},
        {x: 50, y: 100},
      ],
      [
        {x: 50, y: 100},
        {x: 100, y: 200},
      ],
    ]);
  });

  it('does not split a near-flat crossing', () => {
    // OpenTern keeps a crossing whole within its 1e-3 epsilon.
    expect(
      splitAtBaseline({x: 0, y: 100}, {x: 10, y: 100.0005}, 100)
    ).toHaveLength(1);
  });
});

describe('drawHighLowVariant', () => {
  it('draws one rect per bar, 70% of the slot wide', () => {
    const {ctx, calls} = createRecordingContext();
    drawHighLowVariant(ctx, {
      bars: [bar(100, 150, 90, 120), bar(120, 120, 120, 120, 60_000)],
      transform: transform(),
      color: '#ff0000',
      spacingPx: 10,
    });
    const rects = calls.filter(call => call.op === 'fillRect');
    expect(rects).toHaveLength(2);
    // Slot 10 px wide: 7 px bars centred on x 0 and x 10.
    expect(rects[0]?.args).toEqual([-3.5, 250, 7, 300]);
    // A flat bar still shows as a pixel.
    expect(rects[1]?.args).toEqual([6.5, 400, 7, 1]);
    expect(
      calls.some(
        call => call.op === 'set:fillStyle' && call.args[0] === '#ff0000'
      )
    ).toBe(true);
  });

  it('narrows with sub-3 px slots', () => {
    const {ctx, calls} = createRecordingContext();
    drawHighLowVariant(ctx, {
      bars: [bar(100, 150, 90, 120)],
      transform: transform(),
      color: '#ff0000',
      spacingPx: 2,
    });
    expect(calls.filter(call => call.op === 'fillRect')[0]?.args).toEqual([
      -1, 250, 2, 300,
    ]);
  });
});

describe('drawBaselineVariant', () => {
  it('fills and colours each side of the level and dots the level', () => {
    const {ctx, calls} = createRecordingContext();
    const appearance = look();
    drawBaselineVariant(ctx, {
      bars: [bar(0, 0, 0, 180), bar(0, 0, 0, 120, 60_000)],
      transform: transform(),
      colors: appearance.colors,
      lineWidth: 2,
      levelPercent: appearance.baselineLevelPercent,
    });
    // Height 500 with the default 50% level: the dotted level sits at 250.
    expect(
      calls.some(call => call.op === 'moveTo' && call.args[1] === 250)
    ).toBe(true);
    expect(calls.filter(call => call.op === 'setLineDash')).toHaveLength(1);
    // The crossing splits the line into an up run and a down run, plus the
    // level itself.
    expect(calls.filter(call => call.op === 'stroke')).toHaveLength(3);
    // One band fill per piece of the split segment.
    expect(calls.filter(call => call.op === 'fill')).toHaveLength(2);
  });

  it('splits at the configured level instead of the default', () => {
    const {ctx, calls} = createRecordingContext();
    drawBaselineVariant(ctx, {
      bars: [bar(0, 0, 0, 140), bar(0, 0, 0, 105, 60_000)],
      transform: transform(),
      colors: look().colors,
      lineWidth: 2,
      levelPercent: 20,
    });
    // Height 500 with a 20% level: the dotted level sits at 400.
    expect(
      calls.some(call => call.op === 'moveTo' && call.args[1] === 400)
    ).toBe(true);
    // The crossing splits the line into an up run and a down run, plus the
    // level itself.
    expect(calls.filter(call => call.op === 'stroke')).toHaveLength(3);
    expect(calls.filter(call => call.op === 'fill')).toHaveLength(2);
  });

  it('keeps one run whole while the line stays on one side', () => {
    const {ctx, calls} = createRecordingContext();
    drawBaselineVariant(ctx, {
      bars: [
        bar(0, 0, 0, 180),
        bar(0, 0, 0, 170, 60_000),
        bar(0, 0, 0, 160, 120_000),
      ],
      transform: transform(),
      colors: look().colors,
      lineWidth: 2,
      levelPercent: look().baselineLevelPercent,
    });
    // One up run plus the level; no band splits.
    expect(calls.filter(call => call.op === 'stroke')).toHaveLength(2);
    expect(calls.filter(call => call.op === 'fill')).toHaveLength(2);
  });
});
