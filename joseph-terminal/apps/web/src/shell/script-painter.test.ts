/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Painting of Pine results: every plot style with per-bar
 * colors, `na` gaps, offset, `show_last`, `trackprice` and display flags;
 * fills (per-bar colors, gradients, levels); `bgcolor`, `barcolor`,
 * candles, shapes, arrows and levels; the drawing objects with their
 * styles and tooltips; and the layer split of `force_overlay` outputs.
 */

import {
  createRecordingContext,
  type CanvasCall,
  type CoordinateTransform,
} from '@joseph/chart-core';
import type {
  PlotStyleSpec,
  ScriptResult,
  ScriptVisual,
} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  hasBackground,
  hasForcedOutputs,
  pythonCanvas,
  type ScriptHit,
} from './python-painter';
import {barGrid} from './script-bars';
import {drawsPlot, plotLook} from './script-plots';

/** One bar is 10 px wide; prices map to `500 - price`. */
const TRANSFORM: CoordinateTransform = {
  width: 400,
  height: 500,
  timeToX: value => value / 6000,
  priceToY: value => 500 - value,
  xToTime: value => value * 6000,
  yToPrice: value => 500 - value,
};

/** Five one-minute bars at x = 10, 20, ... 50. */
const TIMES = [60_000, 120_000, 180_000, 240_000, 300_000] as const;

/**
 * Builds a Pine result around some series and visuals.
 * @param plots Series values by name.
 * @param styles Style of each series.
 * @param visuals Drawings.
 * @param barVisuals Per-bar visuals.
 * @return Result.
 */
function pine(
  plots: Record<string, Array<number | null>>,
  styles: Record<string, PlotStyleSpec> = {},
  visuals: ScriptVisual[] = [],
  barVisuals: ScriptVisual[] = []
): ScriptResult {
  return {
    script_id: 'pine-test',
    version: 1,
    kind: 'indicator',
    source_hash: 'h',
    instrument_id: 'mock:perp:BTCUSD',
    tf: '1m',
    bars_count: TIMES.length,
    feed_state: 'DEMO',
    data_source: 'mock',
    complete: true,
    overlay: true,
    plots: Object.entries(plots).map(([name, values]) => ({
      name,
      points: TIMES.map((time, i) => ({
        time_ms: time,
        value: values[i] ?? null,
      })),
    })),
    plot_styles: Object.fromEntries(
      Object.keys(plots).map(name => [
        name,
        {
          color: '#2962ff',
          width: 1,
          pine_style: 'line',
          display_flags: ['pane', 'status_line', 'data_window', 'price_scale'],
          ...styles[name],
        },
      ])
    ),
    visuals,
    bar_visuals: barVisuals,
    fills: [],
    equity_curve: [],
    metrics: {},
  };
}

/**
 * Paints a result and returns the canvas calls.
 * @param result Result.
 * @param options Layer options.
 * @return Calls and tooltip areas.
 */
function paint(
  result: ScriptResult,
  options: Parameters<typeof pythonCanvas>[5] = {}
): {calls: CanvasCall[]; hits: readonly ScriptHit[]} {
  const recording = createRecordingContext();
  const calls = recording.calls;
  // The recording context returns nothing; gradients need an object.
  const ctx = new Proxy(recording.ctx, {
    get(target, prop: string) {
      if (prop !== 'createLinearGradient') {
        return Reflect.get(target, prop) as unknown;
      }
      return (...given: unknown[]) => {
        calls.push({op: prop, args: given});
        return {addColorStop: () => undefined};
      };
    },
  });
  let hits: readonly ScriptHit[] = [];
  pythonCanvas(
    't',
    result,
    {},
    null,
    {show: false, precision: null},
    {
      ...options,
      onHits: found => {
        hits = found;
      },
    }
  ).draw(ctx, TRANSFORM);
  return {calls, hits};
}

/**
 * Lists the arguments of calls of one operation.
 * @param calls Calls.
 * @param op Operation.
 * @return Arguments of each call.
 */
function args(calls: readonly CanvasCall[], op: string): unknown[][] {
  return calls.filter(call => call.op === op).map(call => call.args);
}

/**
 * Lists the values assigned to a context property.
 * @param calls Calls.
 * @param prop Property name.
 * @return Values in order.
 */
function sets(calls: readonly CanvasCall[], prop: string): unknown[] {
  return calls.filter(call => call.op === `set:${prop}`).map(c => c.args[0]);
}

describe('plot styles', () => {
  it('bridges na gaps with style_line and breaks them with linebr', () => {
    const values = [100, null, 120, 130, 140];
    const line = paint(pine({A: values}));
    expect(args(line.calls, 'lineTo')).toContainEqual([30, 380]);
    expect(args(line.calls, 'moveTo')).toContainEqual([10, 400]);
    const br = paint(pine({A: values}, {A: {pine_style: 'linebr'}}));
    expect(args(br.calls, 'moveTo')).toContainEqual([30, 380]);
    expect(args(br.calls, 'moveTo')).not.toContainEqual([10, 400]);
  });

  it('colors each segment by its bar and hides na-colored bars', () => {
    const result = pine({A: [100, 110, 120, 130, 140]});
    const points = result.plots[0]?.points ?? [];
    points[2] = {
      ...points[2],
      time_ms: TIMES[2] ?? 0,
      value: 120,
      color: '#f23645',
    };
    points[3] = {
      ...points[3],
      time_ms: TIMES[3] ?? 0,
      value: 130,
      color: null,
      hidden: true,
    };
    const {calls} = paint(result);
    expect(sets(calls, 'strokeStyle')).toEqual(
      expect.arrayContaining(['#2962ff', '#f23645'])
    );
    // No segment ends on the hidden bar (x = 40).
    expect(args(calls, 'lineTo').some(([x]) => x === 40)).toBe(false);
    expect(args(calls, 'lineTo')).toContainEqual([50, 360]);
  });

  it('draws steps, diamonds at changes and step breaks', () => {
    const {calls} = paint(
      pine(
        {A: [100, 100, 120, null, 120]},
        {A: {pine_style: 'stepline_diamond'}}
      )
    );
    // Horizontal then vertical: (30, 400) then (30, 380).
    expect(args(calls, 'lineTo')).toContainEqual([30, 400]);
    expect(args(calls, 'lineTo')).toContainEqual([30, 380]);
    // Diamonds at the first value and the change.
    expect(args(calls, 'moveTo')).toContainEqual([10, 400 - 3.5]);
    expect(args(calls, 'moveTo')).toContainEqual([30, 380 - 3.5]);
    const br = paint(
      pine({A: [100, 100, 120, null, 120]}, {A: {pine_style: 'steplinebr'}})
    );
    expect(args(br.calls, 'lineTo').some(([x]) => x === 50)).toBe(false);
  });

  it('draws histograms and columns from their base', () => {
    const histogram = paint(
      pine(
        {A: [60, 40]},
        {A: {pine_style: 'histogram', histbase: 50, width: 3}}
      )
    );
    expect(args(histogram.calls, 'fillRect')).toEqual([
      [8.5, 440, 3, 10],
      [18.5, 450, 3, 10],
    ]);
    const columns = paint(pine({A: [60]}, {A: {pine_style: 'columns'}}));
    expect(args(columns.calls, 'fillRect')[0]?.[2]).toBeCloseTo(7);
  });

  it('fills areas to the base and marks circles and crosses', () => {
    const area = paint(pine({A: [100, 110]}, {A: {pine_style: 'area'}}));
    expect(sets(area.calls, 'fillStyle')).toContain('#2962ff40');
    const circles = paint(
      pine({A: [100, 110]}, {A: {pine_style: 'circles', join: true}})
    );
    expect(args(circles.calls, 'arc')).toHaveLength(2);
    expect(args(circles.calls, 'lineTo')).toContainEqual([20, 390]);
    const cross = paint(pine({A: [100]}, {A: {pine_style: 'cross'}}));
    expect(args(cross.calls, 'stroke').length).toBeGreaterThan(0);
  });

  it('shifts by offset, keeps show_last bars and tracks the last price', () => {
    const offset = paint(pine({A: [100, 110]}, {A: {offset: 2}}));
    expect(args(offset.calls, 'moveTo')).toContainEqual([30, 400]);
    expect(args(offset.calls, 'lineTo')).toContainEqual([40, 390]);
    const last = paint(
      pine({A: [100, 110, 120, 130, 140]}, {A: {show_last: 2}})
    );
    expect(args(last.calls, 'moveTo')).toContainEqual([40, 370]);
    expect(args(last.calls, 'lineTo')).toEqual([[50, 360]]);
    const track = paint(pine({A: [100, 110]}, {A: {trackprice: true}}));
    expect(args(track.calls, 'setLineDash')).toContainEqual([[1, 3]]);
    expect(args(track.calls, 'lineTo')).toContainEqual([400, 390]);
  });

  it('follows display flags and extrapolates past the last bar', () => {
    expect(
      drawsPlot({pine_style: 'line', display_flags: ['data_window']})
    ).toBe(false);
    expect(drawsPlot({pine_style: 'shape', display_flags: ['pane']})).toBe(
      false
    );
    expect(drawsPlot({style: 'line'})).toBe(true);
    expect(plotLook({style: 'step'}, undefined).kind).toBe('steplinebr');
    expect(plotLook({pine_style: 'areabr'}, '#ffffff').color).toBe('#ffffff');
    const grid = barGrid(pine({A: [1, 2, 3, 4, 5]}), TRANSFORM);
    expect(grid.spacing).toBe(10);
    expect(grid.xAt(7)).toBe(80);
    expect(grid.xAt(-1)).toBe(0);
    expect(grid.xOfTime(7 * 60_000)).toBe(70);
  });

  it('labels the last value on the scale in the declared format', () => {
    const {ctx, calls} = createRecordingContext();
    pythonCanvas(
      't',
      pine({A: [10, 12.345]}, {A: {format: 'percent', precision: 1}}),
      {},
      null,
      {show: true, precision: null}
    ).draw(ctx, TRANSFORM);
    expect(args(calls, 'fillText').map(([text]) => text)).toContain('12.3%');
  });
});

describe('fills, levels and per-bar visuals', () => {
  it('fills between plots with per-bar colors and gradients', () => {
    const result = pine({A: [110, 120, 130], B: [100, 100, 100]}, {}, [
      {
        id: 'fill:0',
        kind: 'fill',
        data: {
          first: 'A',
          second: 'B',
          color: '#08998133',
          opacity: 1,
          colors: [
            {time_ms: TIMES[0], color: '#08998133'},
            {time_ms: TIMES[1], color: '#08998133'},
            {time_ms: TIMES[2], color: '#f2364533'},
          ],
        },
      },
    ]);
    const {calls} = paint(result);
    expect(sets(calls, 'fillStyle')).toEqual(
      expect.arrayContaining(['#08998133', '#f2364533'])
    );
    const gradient = pine(
      {A: [110, 120], B: [100, 100], T: [130, 130], L: [90, 90]},
      {},
      [
        {
          id: 'fill:1',
          kind: 'fill',
          data: {first: 'A', second: 'B', gradient: {top: 'T', bottom: 'L'}},
        },
      ]
    );
    expect(args(paint(gradient).calls, 'createLinearGradient')).toContainEqual([
      0, 370, 0, 410,
    ]);
  });

  it('fills between levels across the pane and draws dashed levels', () => {
    const result = pine({}, {}, [
      {
        id: 'hline:0',
        kind: 'hline',
        data: {price: 70, color: '#f23645', style: 'dashed'},
      },
      {
        id: 'hline:1',
        kind: 'hline',
        data: {price: 30, color: '#089981', style: 'dotted'},
      },
      {
        id: 'fill:0',
        kind: 'fill',
        data: {
          first: 'hline:0',
          second: 'hline:1',
          color: '#9c27b01a',
          opacity: 1,
        },
      },
    ]);
    const {calls} = paint(result);
    expect(args(calls, 'fillRect')).toContainEqual([0, 430, 400, 40]);
    expect(args(calls, 'setLineDash')).toContainEqual([[4, 3]]);
    expect(args(calls, 'setLineDash')).toContainEqual([[1, 2]]);
  });

  it('paints bgcolor bands only in the background layer', () => {
    const band: ScriptVisual = {
      id: 'bg',
      kind: 'bgcolor',
      data: {time_ms: TIMES[1], color: '#f2364514', opacity: 1, offset: 1},
    };
    const result = pine({A: [1, 2, 3, 4, 5]}, {}, [], [band]);
    expect(hasBackground(result)).toBe(true);
    expect(args(paint(result, {background: false}).calls, 'fillRect')).toEqual(
      []
    );
    // A single layer (strategy previews) paints the bands too.
    expect(args(paint(result).calls, 'fillRect')).toHaveLength(1);
    const back = paint(result, {background: true});
    expect(args(back.calls, 'fillRect')).toEqual([[25, 0, 10.5, 500]]);
    expect(
      pythonCanvas('b', result, {}, null, undefined, {background: true}).behind
    ).toBe(true);
  });

  it('draws candles, bars and recolored chart bars', () => {
    const ohlc = {open: 100, high: 120, low: 90, close: 110};
    const result = pine(
      {A: [1, 2, 3, 4, 5]},
      {A: {display_flags: []}},
      [],
      [
        {
          id: 'c',
          kind: 'candle',
          data: {
            time_ms: TIMES[0],
            ...ohlc,
            color: '#089981',
            wickcolor: '#ffffff',
            bordercolor: '#000000',
          },
        },
        {
          id: 'b',
          kind: 'bar',
          data: {time_ms: TIMES[1], ...ohlc, color: '#f23645'},
        },
        {
          id: 'r',
          kind: 'barcolor',
          data: {time_ms: TIMES[2], ...ohlc, color: '#ff9800'},
        },
      ]
    );
    const {calls} = paint(result);
    expect(sets(calls, 'strokeStyle')).toContain('#ffffff');
    expect(args(calls, 'strokeRect')).toHaveLength(1);
    expect(sets(calls, 'fillStyle')).toContain('#ff9800');
    expect(args(calls, 'lineTo')).toContainEqual([23.5, 390]);
  });

  it('places shapes above and below bars, at the top and as characters', () => {
    const shape = (
      location: string,
      extra: Record<string, unknown> = {}
    ): ScriptVisual => ({
      id: location,
      kind: 'shape',
      data: {
        time_ms: TIMES[0],
        high: 120,
        low: 90,
        price: 100,
        color: '#089981',
        shape: 'triangle_up',
        location,
        size: 10,
        ...extra,
      },
    });
    const above = paint(pine({}, {}, [], [shape('abovebar', {text: 'Up'})]));
    // Centered 4 px + 5 px above the high (y 380).
    expect(args(above.calls, 'moveTo')[0]).toEqual([10, 380 - 4 - 5 - 5]);
    expect(args(above.calls, 'fillText').map(([t]) => t)).toContain('Up');
    const below = paint(pine({}, {}, [], [shape('belowbar')]));
    expect(args(below.calls, 'moveTo')[0]).toEqual([10, 410 + 4 + 5 - 5]);
    const top = paint(pine({}, {}, [], [shape('top')]));
    expect(args(top.calls, 'moveTo')[0]).toEqual([10, 4]);
    const char = paint(
      pine(
        {},
        {},
        [],
        [shape('absolute', {shape: 'character', char: '•', price: 100})]
      )
    );
    expect(args(char.calls, 'fillText')[0]?.[0]).toBe('•');
  });

  it('scales plotarrow arrows by their value', () => {
    const arrow = (time: number, value: number): ScriptVisual => ({
      id: `a${time}`,
      kind: 'shape',
      data: {
        time_ms: time,
        high: 120,
        low: 90,
        value,
        plot: 'Arrow',
        color: '#089981',
        shape: 'arrow_up',
        arrow_min_height: 5,
        arrow_max_height: 45,
      },
    });
    const {calls} = paint(
      pine({}, {}, [], [arrow(TIMES[0] ?? 0, 2), arrow(TIMES[1] ?? 0, -1)])
    );
    const tails = args(calls, 'moveTo').filter(
      ([, y]) => y === 414 + 45 || y === 376 - 25
    );
    expect(tails).toHaveLength(2);
  });
});

describe('drawing objects', () => {
  it('extends lines and draws arrow styles', () => {
    const {calls} = paint(
      pine({}, {}, [
        {
          id: 'line:1',
          kind: 'line',
          data: {
            from_ms: TIMES[0],
            from_price: 100,
            to_ms: TIMES[1],
            to_price: 110,
            extend: 'right',
            style: 'arrow_right',
            width: 2,
            color: '#ff9800',
          },
        },
      ])
    );
    const end = args(calls, 'lineTo')[0] ?? [];
    expect(Number(end[0])).toBeGreaterThan(400);
    expect(args(calls, 'fill').length).toBeGreaterThan(0);
  });

  it('paints label bubbles and reports their tooltips', () => {
    const {calls, hits} = paint(
      pine({}, {}, [
        {
          id: 'label:0',
          kind: 'label',
          data: {
            text: 'Fast 1',
            time_ms: TIMES[2],
            price: 100,
            style: 'label_down',
            color: '#089981',
            textcolor: '#ffffff',
            size: 'normal',
            textalign: 'center',
            tooltip: 'Spread 2',
          },
        },
      ])
    );
    expect(args(calls, 'fillText')).toContainEqual([
      'Fast 1',
      30,
      expect.any(Number),
    ]);
    expect(hits).toHaveLength(1);
    expect(hits[0]?.text).toBe('Spread 2');
    expect((hits[0]?.rect.y ?? 0) + (hits[0]?.rect.height ?? 0)).toBe(400);
  });

  it('paints boxes with borders, extension and aligned text', () => {
    const {calls} = paint(
      pine({}, {}, [
        {
          id: 'box:0',
          kind: 'box',
          data: {
            from_ms: TIMES[0],
            to_ms: TIMES[2],
            upper: 120,
            lower: 100,
            color: '#787b861a',
            opacity: 1,
            border_color: '#787b86',
            border_width: 2,
            border_style: 'dashed',
            extend: 'left',
            text: 'Range',
            text_size: 'small',
            text_color: '#787b86',
            text_halign: 'left',
            text_valign: 'top',
          },
        },
      ])
    );
    expect(args(calls, 'fillRect')[0]).toEqual([-1, 380, 31, 20]);
    expect(args(calls, 'setLineDash')).toContainEqual([[8, 6]]);
    expect(args(calls, 'fillText')).toContainEqual([
      'Range',
      3,
      expect.any(Number),
    ]);
  });

  it('paints Pine tables with merged cells and cell tooltips', () => {
    const cell = (row: number, column: number, text: string, tooltip = '') => ({
      row,
      column,
      text,
      width: 0,
      height: 0,
      text_color: '#ffffff',
      text_halign: 'center',
      text_valign: 'center',
      text_size: 'normal',
      bgcolor: '#00000000',
      tooltip,
      text_font_family: 'default',
      text_formatting: 'none',
    });
    const {calls, hits} = paint(
      pine({}, {}, [
        {
          id: 'table:0',
          kind: 'table',
          data: {
            position: 'bottom_left',
            columns: 2,
            row_count: 2,
            background: '#363a45cc',
            cells: [
              cell(0, 0, 'Title'),
              cell(1, 0, 'Fast'),
              cell(1, 1, '1.5', 'EMA 8'),
            ],
            merges: [[0, 0, 1, 0]],
            frame_color: '#787b86',
            frame_width: 1,
            border_color: '#787b86',
            border_width: 1,
          },
        },
      ])
    );
    expect(args(calls, 'fillText').map(([t]) => t)).toEqual([
      'Title',
      'Fast',
      '1.5',
    ]);
    expect(hits.map(hit => hit.text)).toEqual(['EMA 8']);
    const [rect] = args(calls, 'fillRect');
    expect(rect?.[0]).toBe(8);
  });

  it('paints curved, closed and filled polylines and linefills', () => {
    const line = (price: number) => ({
      from_ms: TIMES[0],
      from_price: price,
      to_ms: TIMES[2],
      to_price: price,
      extend: 'none',
    });
    const {calls} = paint(
      pine({}, {}, [
        {
          id: 'polyline:0',
          kind: 'polyline',
          data: {
            points: [
              [TIMES[0], 100],
              [TIMES[1], 120],
              [TIMES[2], 100],
            ],
            curved: true,
            closed: true,
            color: '#2962ff',
            fill: '#2962ff33',
            line_style: 'dotted',
            line_width: 2,
          },
        },
        {
          id: 'linefill:0',
          kind: 'linefill',
          data: {
            color: '#08998133',
            opacity: 1,
            first_line: line(100),
            second_line: line(110),
          },
        },
      ])
    );
    expect(args(calls, 'bezierCurveTo')).toHaveLength(3);
    expect(sets(calls, 'fillStyle')).toEqual(
      expect.arrayContaining(['#08998133', '#2962ff33'])
    );
  });
});

describe('force_overlay', () => {
  it('splits a pane study into pane and price-pane layers', () => {
    const result = {
      ...pine(
        {A: [1, 2], B: [3, 4]},
        {B: {force_overlay: true}},
        [],
        [
          {
            id: 's',
            kind: 'shape',
            data: {
              time_ms: TIMES[0],
              price: 100,
              color: '#f23645',
              shape: 'xcross',
              location: 'absolute',
              force_overlay: true,
            },
          },
        ]
      ),
      overlay: false,
    };
    expect(hasForcedOutputs(result)).toBe(true);
    const pane = paint(result, {part: 'pane'});
    const forced = paint(result, {part: 'forced'});
    expect(args(pane.calls, 'moveTo')).toContainEqual([10, 499]);
    expect(args(pane.calls, 'moveTo')).not.toContainEqual([10, 497]);
    expect(args(forced.calls, 'moveTo')).toContainEqual([10, 497]);
    expect(sets(forced.calls, 'strokeStyle')).toContain('#f23645');
  });
});

describe('shapes in a study pane', () => {
  it('puts shapes above or below the bar at the pane top or bottom', () => {
    const shape = (location: string): ScriptVisual => ({
      id: location,
      kind: 'shape',
      data: {
        time_ms: TIMES[0],
        high: 99_000,
        low: 98_000,
        color: '#089981',
        shape: 'circle',
        location,
        size: 10,
      },
    });
    const result = {
      ...pine({}, {}, [], [shape('abovebar'), shape('belowbar')]),
      overlay: false,
    };
    const {calls} = paint(result, {part: 'pane'});
    expect(args(calls, 'arc').map(([x, y]) => [x, y])).toEqual([
      [10, 9],
      [10, 491],
    ]);
  });
});
