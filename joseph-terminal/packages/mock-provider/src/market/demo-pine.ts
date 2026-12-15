/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO Pine samples: two generic Pine studies the DEMO
 * provider lists in its indicator library so the chart's Pine painting,
 * legend, data window and Pine Logs can be tried without a market engine.
 *
 * The browser has no Pine engine. Each sample's outputs are computed here
 * in TypeScript from its Pine source's arithmetic and shaped exactly as the
 * engine's `ScriptResult` (`crates/pine-host/src/result.rs`): plot series
 * with per-bar colors, `plot_styles` with the Pine keys, `bar_visuals`
 * shapes and `bgcolor`, `hline`, `fill` and drawing visuals, and `pine`
 * with the logs. Inputs use the engine's ids (slugged titles).
 */

import type {CatalogScript, ScriptResult} from '@joseph/contracts';
import type {StudyBar} from './demo-scripts';

/** Script id of the overlay sample. */
export const DEMO_PINE_RIBBON = 'demo:pine-ribbon';

/** Script id of the pane sample. */
export const DEMO_PINE_OSCILLATOR = 'demo:pine-oscillator';

/** Pine v6 colors the samples use, as the engine writes them. */
const C = {
  teal: '#089981',
  red: '#f23645',
  orange: '#ff9800',
  gray: '#787b86',
  purple: '#9c27b0',
  white: '#ffffff',
  black: '#363a45',
};

/**
 * Returns Pine's `color.new(color, transp)` as the engine writes it.
 * @param hex `#rrggbb`.
 * @param transparency 0 (opaque) to 100.
 * @return `#rrggbbaa`, or `#rrggbb` when opaque.
 */
function transp(hex: string, transparency: number): string {
  const alpha = Math.round(((100 - transparency) * 255) / 100);
  return alpha === 255 ? hex : `${hex}${alpha.toString(16).padStart(2, '0')}`;
}

/** Source of the overlay sample. */
const RIBBON_SOURCE = `//@version=6
indicator("Pine MA Ribbon", "Ribbon", overlay=true, precision=2)
fastLength = input.int(8, "Fast length", minval=1, maxval=200)
slowLength = input.int(21, "Slow length", minval=1, maxval=200)
fast = ta.ema(close, fastLength)
slow = ta.ema(close, slowLength)
up = fast >= slow
pf = plot(fast, "Fast", color=up ? color.teal : color.red, linewidth=2)
ps = plot(slow, "Slow", color=color.orange, linewidth=2)
fill(pf, ps, color=up ? color.new(color.teal, 80) : color.new(color.red, 80), title="Ribbon")
plot(ta.sma(close, 50), "Trend", color=color.gray, style=plot.style_stepline, offset=2)
plotshape(ta.crossover(fast, slow), "Cross up", shape.triangleup, location.belowbar, color.teal, text="Up")
plotshape(ta.crossunder(fast, slow), "Cross down", shape.triangledown, location.abovebar, color.red, text="Down")
bgcolor(up ? na : color.new(color.red, 92), title="Down trend")
if ta.crossover(fast, slow)
    log.warning("fast crossed above slow at " + str.tostring(close, "#.##"))
if barstate.islast
    label.new(bar_index, high, "Fast " + str.tostring(fast, "#.##"), style=label.style_label_down, color=color.teal, textcolor=color.white, tooltip="Spread " + str.tostring(fast - slow, "#.##"))
    line.new(bar_index - 30, slow[30], bar_index, slow, color=color.orange, style=line.style_dashed, extend=extend.right)
    box.new(bar_index - 20, ta.highest(high, 20), bar_index, ta.lowest(low, 20), border_color=color.gray, bgcolor=color.new(color.gray, 90), text="20-bar range", text_color=color.gray)
    t = table.new(position.top_right, 2, 3, bgcolor=color.new(color.black, 20), frame_color=color.gray, frame_width=1, border_color=color.gray, border_width=1)
    table.cell(t, 0, 0, "MA Ribbon", text_color=color.white, bgcolor=color.purple)
    table.merge_cells(t, 0, 0, 1, 0)
    table.cell(t, 0, 1, "Fast", text_color=color.white)
    table.cell(t, 1, 1, str.tostring(fast, "#.##"), text_color=color.teal, tooltip="EMA " + str.tostring(fastLength))
    table.cell(t, 0, 2, "Slow", text_color=color.white)
    table.cell(t, 1, 2, str.tostring(slow, "#.##"), text_color=color.orange, tooltip="EMA " + str.tostring(slowLength))
    log.info("fast " + str.tostring(fast, "#.##") + " slow " + str.tostring(slow, "#.##"))
`;

/** Source of the pane sample. */
const OSCILLATOR_SOURCE = `//@version=6
indicator("Pine Oscillator", "Osc", overlay=false, precision=1)
length = input.int(14, "Length", minval=1, maxval=200)
fail = input.bool(false, "Fail on the last bar")
r = ta.rsi(close, length)
plot(r, "RSI", color=color.purple, linewidth=2)
plot(r, "Histogram", color=r >= 50 ? color.new(color.teal, 40) : color.new(color.red, 40), style=plot.style_columns, histbase=50)
h1 = hline(70, "Upper", color=color.red, linestyle=hline.style_dashed)
h2 = hline(30, "Lower", color=color.teal, linestyle=hline.style_dashed)
fill(h1, h2, color=color.new(color.purple, 90), title="Band")
plotshape(ta.crossover(r, 70), "Overbought", shape.xcross, location.abovebar, color.red, force_overlay=true)
if ta.crossover(r, 70)
    log.warning("RSI above 70: " + str.tostring(r, "#.#"))
if fail and barstate.islast
    runtime.error("stopped on the last bar")
`;

/**
 * Builds a catalog input.
 * @param title Title.
 * @param value Default.
 * @param bounds Minimum and maximum, for numbers.
 * @return Catalog input.
 */
function input(
  title: string,
  value: number | boolean,
  bounds: [number, number] | null = null
): NonNullable<CatalogScript['inputs'][string]> {
  return {
    default: value,
    title,
    minimum: bounds ? bounds[0] : null,
    maximum: bounds ? bounds[1] : null,
    options: null,
    step: bounds ? 1 : null,
    group: '',
    tooltip: '',
  };
}

/**
 * Builds a sample's catalog entry.
 * @param scriptId Id.
 * @param title Title.
 * @param shortTitle Legend name.
 * @param overlay Whether it draws on the price pane.
 * @param inputs Inputs.
 * @param source Pine source.
 * @return Entry.
 */
function entry(
  scriptId: string,
  title: string,
  shortTitle: string,
  overlay: boolean,
  inputs: CatalogScript['inputs'],
  source: string
): CatalogScript {
  return {
    script_id: scriptId,
    kind: 'indicator',
    origin: 'builtin',
    language: 'pine',
    package: null,
    package_version: null,
    title,
    short_title: shortTitle,
    description: `DEMO Pine sample (${title}): its outputs are computed in the browser; connect a market engine to run your own Pine scripts.`,
    category: 'Pine samples',
    overlay,
    inputs,
    requests: {},
    source_available: true,
    source_hash: 'demo-pine',
    enabled: true,
    source,
    metrics: [],
  };
}

/** The DEMO Pine samples as catalog entries. */
export const DEMO_PINE_SCRIPTS: readonly CatalogScript[] = [
  entry(
    DEMO_PINE_RIBBON,
    'Pine MA Ribbon',
    'Ribbon',
    true,
    {
      fast_length: input('Fast length', 8, [1, 200]),
      slow_length: input('Slow length', 21, [1, 200]),
    },
    RIBBON_SOURCE
  ),
  entry(
    DEMO_PINE_OSCILLATOR,
    'Pine Oscillator',
    'Osc',
    false,
    {
      length: input('Length', 14, [1, 200]),
      fail_on_the_last_bar: input('Fail on the last bar', false),
    },
    OSCILLATOR_SOURCE
  ),
];

/** A Pine runtime error of a sample, as the engine reports it. */
export class DemoPineError extends Error {
  /**
   * Creates the error.
   * @param message Pine message.
   * @param line Source line.
   * @param column Source column.
   */
  constructor(
    message: string,
    readonly line: number,
    readonly column: number
  ) {
    super(`Pine runtime error: Line ${line}, column ${column}: ${message}`);
    this.name = 'DemoPineError';
  }
}

/**
 * Returns Pine's `ta.ema` (seeded with the SMA of the first `length` bars).
 * @param values Source.
 * @param length Length.
 * @return Values, NaN while warming up.
 */
function ema(values: readonly number[], length: number): number[] {
  const alpha = 2 / (length + 1);
  const out: number[] = [];
  let sum = 0;
  let previous = NaN;
  values.forEach((value, i) => {
    sum += value;
    if (i < length - 1) {
      out.push(NaN);
      return;
    }
    previous =
      i === length - 1 ? sum / length : alpha * value + (1 - alpha) * previous;
    out.push(previous);
  });
  return out;
}

/**
 * Returns Pine's `ta.sma`.
 * @param values Source.
 * @param length Length.
 * @return Values, NaN while warming up.
 */
function sma(values: readonly number[], length: number): number[] {
  let sum = 0;
  return values.map((value, i) => {
    sum += value;
    if (i >= length) sum -= values[i - length] ?? 0;
    return i >= length - 1 ? sum / length : NaN;
  });
}

/**
 * Returns Pine's `ta.rsi` (Wilder's smoothing via `ta.rma`).
 * @param values Source.
 * @param length Length.
 * @return Values, NaN while warming up.
 */
function rsi(values: readonly number[], length: number): number[] {
  let up = NaN;
  let down = NaN;
  let sumUp = 0;
  let sumDown = 0;
  return values.map((value, i) => {
    if (i === 0) return NaN;
    const change = value - (values[i - 1] ?? value);
    const gain = Math.max(change, 0);
    const loss = Math.max(-change, 0);
    if (i <= length) {
      sumUp += gain;
      sumDown += loss;
      if (i < length) return NaN;
      up = sumUp / length;
      down = sumDown / length;
    } else {
      up = (up * (length - 1) + gain) / length;
      down = (down * (length - 1) + loss) / length;
    }
    return down === 0 ? 100 : up === 0 ? 0 : 100 - 100 / (1 + up / down);
  });
}

/**
 * Formats like Pine's `str.tostring(x, "#.##")`.
 * @param value Value.
 * @param digits Most decimals.
 * @return Text without trailing zeros.
 */
function hash(value: number, digits: number): string {
  return String(Number(value.toFixed(digits)));
}

/**
 * Returns a finite value as JSON, else null (the engine's `na`).
 * @param value Value.
 * @return Value or null.
 */
function finite(value: number | undefined): number | null {
  return value !== undefined && Number.isFinite(value) ? value : null;
}

/** Display flags of a plot shown everywhere. */
const ALL_FLAGS = ['pane', 'status_line', 'data_window', 'price_scale'];

/**
 * Builds a plot series and its style like the engine.
 * @param bars Chart bars.
 * @param name Series name.
 * @param values Values.
 * @param colorAt Bar color (null for `na`).
 * @param palette Palette (the first is the main color).
 * @param style Extra style keys.
 * @param precision Study precision.
 * @return Series and style.
 */
function series(
  bars: readonly StudyBar[],
  name: string,
  values: readonly number[],
  colorAt: (i: number) => string | null,
  palette: readonly string[],
  style: Record<string, unknown>,
  precision: number
): {
  plot: ScriptResult['plots'][number];
  style: Record<string, unknown>;
} {
  const main = palette[0] ?? C.teal;
  return {
    plot: {
      name,
      points: bars.map((bar, i) => {
        const color = colorAt(i);
        return {
          time_ms: bar.time_ms,
          value: finite(values[i]),
          ...(color === null
            ? {color: null, hidden: true}
            : {color: color === main ? null : color}),
        };
      }),
    },
    style: {
      color: main,
      offset: 0,
      title: name,
      display_flags: ALL_FLAGS,
      palette,
      editable: true,
      format: 'price',
      precision,
      trackprice: false,
      join: false,
      force_overlay: false,
      ...style,
    },
  };
}

/**
 * Returns whether `a` crosses over `b` on bar `i`.
 * @param a First series.
 * @param b Second series.
 * @param i Bar.
 * @return True on a crossover.
 */
function crossover(
  a: readonly number[],
  b: readonly number[],
  i: number
): boolean {
  const [a0, a1, b0, b1] = [a[i], a[i - 1], b[i], b[i - 1]];
  return (
    a0 !== undefined &&
    a1 !== undefined &&
    b0 !== undefined &&
    b1 !== undefined &&
    a0 > b0 &&
    a1 <= b1
  );
}

/**
 * Builds a shape series' per-bar visuals like the engine.
 * @param bars Chart bars.
 * @param name Series name.
 * @param when Whether the shape shows on a bar.
 * @param shape Shape names.
 * @param color Color.
 * @param text Text.
 * @param forced Whether the shape goes on the price pane.
 * @return Per-bar visuals.
 */
function shapes(
  bars: readonly StudyBar[],
  name: string,
  when: (i: number) => boolean,
  shape: {legacy: string; pine: string; location: string; position: string},
  color: string,
  text: string,
  forced = false
): NonNullable<ScriptResult['bar_visuals']> {
  return bars.flatMap((bar, i) =>
    when(i)
      ? [
          {
            id: `${name}:${bar.time_ms}`,
            kind: 'shape' as const,
            data: {
              shape: shape.legacy,
              text,
              position: shape.position,
              color,
              time_ms: bar.time_ms,
              price: bar.close,
              high: bar.high,
              low: bar.low,
              pine_shape: shape.pine,
              location: shape.location,
              size: 8,
              value: 1,
              plot: name,
              offset: 0,
              force_overlay: forced,
            },
          },
        ]
      : []
  );
}

/** What a sample computes. */
type SampleOutput = Pick<
  ScriptResult,
  'plots' | 'plot_styles' | 'visuals' | 'bar_visuals' | 'pine'
>;

/**
 * Computes the ribbon sample.
 * @param bars Chart bars (the last may be forming).
 * @param inputs Effective inputs.
 * @param barMs Bar length.
 * @return Outputs.
 */
function ribbon(
  bars: readonly StudyBar[],
  inputs: Readonly<Record<string, unknown>>,
  barMs: number
): SampleOutput {
  const fastLength = Number(inputs.fast_length ?? 8);
  const slowLength = Number(inputs.slow_length ?? 21);
  const close = bars.map(bar => bar.close);
  const fast = ema(close, fastLength);
  const slow = ema(close, slowLength);
  const up = (i: number) => (fast[i] ?? NaN) >= (slow[i] ?? NaN);
  const last = bars.length - 1;
  const forming = bars[last]?.is_final === false;
  const outs = [
    series(
      bars,
      'Fast',
      fast,
      i => (up(i) ? C.teal : C.red),
      [C.teal, C.red],
      {style: 'line', width: 2, pine_style: 'line', histbase: 0},
      2
    ),
    series(
      bars,
      'Slow',
      slow,
      () => C.orange,
      [C.orange],
      {style: 'line', width: 2, pine_style: 'line', histbase: 0},
      2
    ),
    series(
      bars,
      'Trend',
      sma(close, 50),
      () => C.gray,
      [C.gray],
      {style: 'step', width: 1, pine_style: 'stepline', histbase: 0, offset: 2},
      2
    ),
  ];
  const crossUp = (i: number) => crossover(fast, slow, i);
  const crossDown = (i: number) => crossover(slow, fast, i);
  for (const [name, when, color] of [
    ['Cross up', crossUp, C.teal],
    ['Cross down', crossDown, C.red],
  ] as const) {
    outs.push(
      series(
        bars,
        name,
        bars.map((_, i) => (when(i) ? 1 : 0)),
        () => color,
        [color],
        {
          display: 'data_window',
          pine_style: 'shape',
          shape: {
            shape: name === 'Cross up' ? 'triangle_up' : 'triangle_down',
            pine_shape: name === 'Cross up' ? 'triangleup' : 'triangledown',
            location: name === 'Cross up' ? 'belowbar' : 'abovebar',
            text: name === 'Cross up' ? 'Up' : 'Down',
            size: 8,
            char: '',
          },
        },
        2
      )
    );
  }
  const barVisuals = [
    ...shapes(
      bars,
      'Cross up',
      crossUp,
      {
        legacy: 'triangle_up',
        pine: 'triangleup',
        location: 'belowbar',
        position: 'below',
      },
      C.teal,
      'Up'
    ),
    ...shapes(
      bars,
      'Cross down',
      crossDown,
      {
        legacy: 'triangle_down',
        pine: 'triangledown',
        location: 'abovebar',
        position: 'above',
      },
      C.red,
      'Down'
    ),
    ...bars.flatMap((bar, i) =>
      up(i) || !Number.isFinite(slow[i] ?? NaN)
        ? []
        : [
            {
              id: `Down trend:${bar.time_ms}`,
              kind: 'bgcolor' as const,
              data: {
                time_ms: bar.time_ms,
                color: transp(C.red, 92),
                opacity: 1,
                title: 'Down trend',
                offset: 0,
                force_overlay: false,
              },
            },
          ]
    ),
  ];
  const ribbonColors = bars.map((bar, i) => ({
    time_ms: bar.time_ms,
    color: up(i) ? transp(C.teal, 80) : transp(C.red, 80),
  }));
  const visuals: NonNullable<ScriptResult['visuals']> = [
    {
      id: 'fill:0',
      kind: 'fill',
      data: {
        first: 'Fast',
        second: 'Slow',
        color: transp(C.teal, 80),
        opacity: 1,
        title: 'Ribbon',
        fill_gaps: false,
        editable: true,
        hidden: false,
        colors: ribbonColors,
      },
    },
  ];
  const logs: NonNullable<NonNullable<ScriptResult['pine']>['logs']> = [];
  bars.forEach((bar, i) => {
    if (crossUp(i)) {
      logs.push({
        time_ms: bar.time_ms,
        bar_index: i,
        level: 'warning',
        line: 16,
        message: `fast crossed above slow at ${hash(bar.close, 2)}`,
        provisional: forming && i === last,
      });
    }
  });
  const end = bars[last];
  const f = fast[last] ?? NaN;
  const s = slow[last] ?? NaN;
  if (end && Number.isFinite(f) && Number.isFinite(s)) {
    const at = (index: number) =>
      index >= 0
        ? (bars[index]?.time_ms ?? end.time_ms)
        : (bars[0]?.time_ms ?? end.time_ms) + index * barMs;
    const window = bars.slice(Math.max(0, last - 19));
    visuals.push(
      {
        id: 'label:0',
        kind: 'label',
        data: {
          text: `Fast ${hash(f, 2)}`,
          time_ms: end.time_ms,
          price: end.high,
          color: C.teal,
          position: 'at',
          style: 'label_down',
          textcolor: C.white,
          size: 'normal',
          textalign: 'center',
          tooltip: `Spread ${hash(f - s, 2)}`,
          text_font_family: 'default',
          text_formatting: 'none',
          yloc: 'price',
          xloc: 'bar_index',
          bar_index: last,
          force_overlay: false,
        },
      },
      {
        id: 'line:1',
        kind: 'line',
        data: {
          from_ms: at(last - 30),
          from_price: finite(slow[last - 30]),
          to_ms: end.time_ms,
          to_price: s,
          color: C.orange,
          width: 1,
          style: 'dashed',
          extend: 'right',
          xloc: 'bar_index',
          force_overlay: false,
        },
      },
      {
        id: 'box:2',
        kind: 'box',
        data: {
          from_ms: at(last - 20),
          to_ms: end.time_ms,
          upper: Math.max(...window.map(bar => bar.high)),
          lower: Math.min(...window.map(bar => bar.low)),
          color: transp(C.gray, 90),
          opacity: 1,
          text: '20-bar range',
          border_color: C.gray,
          border_width: 1,
          border_style: 'solid',
          extend: 'none',
          text_size: 'auto',
          text_color: C.gray,
          text_halign: 'center',
          text_valign: 'center',
          text_wrap: 'none',
          text_font_family: 'default',
          text_formatting: 'none',
          xloc: 'bar_index',
          force_overlay: false,
        },
      },
      table(f, s, fastLength, slowLength)
    );
    logs.push({
      time_ms: end.time_ms,
      bar_index: last,
      level: 'info',
      line: 28,
      message: `fast ${hash(f, 2)} slow ${hash(s, 2)}`,
      provisional: forming,
    });
  }
  return {
    plots: outs.map(out => out.plot),
    plot_styles: Object.fromEntries(
      outs.map(out => [out.plot.name, out.style])
    ),
    visuals,
    bar_visuals: barVisuals,
    pine: {
      version: 6,
      format: 'price',
      precision: 2,
      alertconditions: [],
      logs,
      requests: [],
      notes: [],
    },
  };
}

/**
 * Builds the ribbon's table like the engine.
 * @param fast Fast value.
 * @param slow Slow value.
 * @param fastLength Fast length.
 * @param slowLength Slow length.
 * @return Table visual.
 */
function table(
  fast: number,
  slow: number,
  fastLength: number,
  slowLength: number
): NonNullable<ScriptResult['visuals']>[number] {
  const cell = (
    row: number,
    column: number,
    text: string,
    color: string,
    extra: Record<string, unknown> = {}
  ) => ({
    row,
    column,
    text,
    width: 0,
    height: 0,
    text_color: color,
    text_halign: 'center',
    text_valign: 'center',
    text_size: 'normal',
    bgcolor: '#00000000',
    tooltip: '',
    text_font_family: 'default',
    text_formatting: 'none',
    ...extra,
  });
  const cells = [
    cell(0, 0, 'MA Ribbon', C.white, {bgcolor: C.purple}),
    cell(1, 0, 'Fast', C.white),
    cell(1, 1, hash(fast, 2), C.teal, {tooltip: `EMA ${fastLength}`}),
    cell(2, 0, 'Slow', C.white),
    cell(2, 1, hash(slow, 2), C.orange, {tooltip: `EMA ${slowLength}`}),
  ];
  return {
    id: 'table:3',
    kind: 'table',
    data: {
      rows: [
        ['MA Ribbon', ''],
        ['Fast', hash(fast, 2)],
        ['Slow', hash(slow, 2)],
      ],
      position: 'top_right',
      color: C.white,
      background: transp(C.black, 20),
      columns: 2,
      row_count: 3,
      cells,
      merges: [[0, 0, 1, 0]],
      frame_color: C.gray,
      frame_width: 1,
      border_color: C.gray,
      border_width: 1,
      force_overlay: false,
    },
  };
}

/**
 * Computes the oscillator sample.
 * @param bars Chart bars.
 * @param inputs Effective inputs.
 * @return Outputs.
 * @throws DemoPineError When the "Fail on the last bar" input is on.
 */
function oscillator(
  bars: readonly StudyBar[],
  inputs: Readonly<Record<string, unknown>>
): SampleOutput {
  if (inputs.fail_on_the_last_bar === true) {
    throw new DemoPineError('stopped on the last bar', 15, 5);
  }
  const length = Number(inputs.length ?? 14);
  const r = rsi(
    bars.map(bar => bar.close),
    length
  );
  const forming = bars.at(-1)?.is_final === false;
  const bull = transp(C.teal, 40);
  const bear = transp(C.red, 40);
  const level70 = bars.map(() => 70);
  const over = (i: number) => crossover(r, level70, i);
  const outs = [
    series(
      bars,
      'RSI',
      r,
      () => C.purple,
      [C.purple],
      {style: 'line', width: 2, pine_style: 'line', histbase: 0},
      1
    ),
    series(
      bars,
      'Histogram',
      r,
      i => ((r[i] ?? NaN) >= 50 ? bull : bear),
      [bull, bear],
      {style: 'columns', width: 1, pine_style: 'columns', histbase: 50},
      1
    ),
    series(
      bars,
      'Overbought',
      bars.map((_, i) => (over(i) ? 1 : 0)),
      () => C.red,
      [C.red],
      {
        display: 'data_window',
        pine_style: 'shape',
        force_overlay: true,
        shape: {
          shape: 'xcross',
          pine_shape: 'xcross',
          location: 'abovebar',
          text: '',
          size: 8,
          char: '',
        },
      },
      1
    ),
  ];
  const level = (k: number, name: string, price: number, color: string) => ({
    id: `hline:${k}`,
    kind: 'hline' as const,
    data: {
      name,
      price,
      color,
      style: 'dashed',
      width: 1,
      hidden: false,
      editable: true,
    },
  });
  return {
    plots: outs.map(out => out.plot),
    plot_styles: Object.fromEntries(
      outs.map(out => [out.plot.name, out.style])
    ),
    visuals: [
      level(0, 'Upper', 70, C.red),
      level(1, 'Lower', 30, C.teal),
      {
        id: 'fill:0',
        kind: 'fill',
        data: {
          first: 'hline:0',
          second: 'hline:1',
          color: transp(C.purple, 90),
          opacity: 1,
          title: 'Band',
          fill_gaps: false,
          editable: true,
          hidden: false,
        },
      },
    ],
    bar_visuals: shapes(
      bars,
      'Overbought',
      over,
      {
        legacy: 'xcross',
        pine: 'xcross',
        location: 'abovebar',
        position: 'above',
      },
      C.red,
      '',
      true
    ),
    pine: {
      version: 6,
      format: 'price',
      precision: 1,
      alertconditions: [],
      logs: bars.flatMap((bar, i) =>
        over(i)
          ? [
              {
                time_ms: bar.time_ms,
                bar_index: i,
                level: 'warning',
                line: 13,
                message: `RSI above 70: ${hash(r[i] ?? 0, 1)}`,
                provisional: forming && i === bars.length - 1,
              },
            ]
          : []
      ),
      requests: [],
      notes: [],
    },
  };
}

/**
 * Returns whether a script id is a DEMO Pine sample.
 * @param scriptId Script id.
 * @return True for the samples.
 */
export function isDemoPine(scriptId: string): boolean {
  return DEMO_PINE_SCRIPTS.some(script => script.script_id === scriptId);
}

/**
 * Computes a DEMO Pine sample.
 * @param scriptId Sample id.
 * @param bars Chart bars, oldest first.
 * @param inputs Effective inputs.
 * @param barMs Bar length in milliseconds.
 * @return The sample's outputs.
 * @throws DemoPineError For the oscillator's runtime error input.
 */
export function evaluateDemoPine(
  scriptId: string,
  bars: readonly StudyBar[],
  inputs: Readonly<Record<string, unknown>>,
  barMs: number
): SampleOutput {
  return scriptId === DEMO_PINE_RIBBON
    ? ribbon(bars, inputs, barMs)
    : oscillator(bars, inputs);
}
