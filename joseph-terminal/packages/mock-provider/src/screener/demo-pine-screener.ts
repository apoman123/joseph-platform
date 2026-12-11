/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview A DEMO Pine study for the Pine Screener: a generic,
 * built-in-style RSI study (RSI, its moving average and a cross-of-50
 * alert condition). DEMO has no Pine engine, so its outputs are DEMO data
 * generation: the RSI comes from the DEMO evaluator of the built-in RSI
 * (`market/demo-scripts.ts`) and the average and the condition are
 * computed from it as the source says. A connected market engine compiles
 * and runs the source itself.
 */

import type {ScreenSourceOutputs, ScriptVersion} from '@joseph/contracts';

/** Script id of the DEMO Pine study. */
export const DEMO_PINE_SCREENER_ID = 'demo-rsi-screen';

/** Length of the RSI moving average. */
const MA_LENGTH = 9;

/** Title of the study's alert condition. */
export const DEMO_PINE_CROSS = 'RSI crosses above 50';

/** Pine source of the DEMO study. */
export const DEMO_PINE_SCREENER_SOURCE = `//@version=6
indicator("RSI screen")
length = input.int(14, "Length", minval=1)
r = ta.rsi(close, length)
plot(r, "RSI")
plot(ta.sma(r, ${MA_LENGTH}), "RSI MA")
plot(close, "Close", display = display.all - display.pine_screener)
alertcondition(ta.crossover(r, 50), "${DEMO_PINE_CROSS}", "RSI crossed above 50")
`;

/** The DEMO study as a saved Pine version. */
export const DEMO_PINE_SCREENER_SCRIPT: ScriptVersion = {
  script_id: DEMO_PINE_SCREENER_ID,
  version: 1,
  kind: 'indicator',
  language: 'pine',
  name: 'RSI screen',
  source: DEMO_PINE_SCREENER_SOURCE,
  source_hash: 'demo',
  created_at_ms: 0,
  overlay: false,
  inputs: {
    length: {
      default: 14,
      title: 'Length',
      minimum: 1,
      maximum: null,
      options: null,
      step: 1,
      group: '',
      tooltip: '',
      type: 'int',
    },
  },
  defaults: {length: 14},
};

/** What the DEMO study offers a value column. */
export const DEMO_PINE_SCREENER_OUTPUTS: ScreenSourceOutputs = {
  script_id: DEMO_PINE_SCREENER_ID,
  version: 1,
  title: 'RSI screen',
  kind: 'indicator',
  language: 'pine',
  inputs: {
    length: {
      default: 14,
      title: 'Length',
      minimum: 1,
      maximum: null,
      options: null,
      step: 1,
      group: '',
      tooltip: '',
      type: 'int',
    },
  },
  defaults: {length: 14},
  plots: ['RSI', 'RSI MA', 'Close'],
  screener_plots: ['RSI', 'RSI MA'],
  alertconditions: [DEMO_PINE_CROSS],
};

/** The DEMO study's outputs on one bar series. */
export interface DemoPineOutputs {
  /** Plot values by plot name, one per bar. */
  plots: Record<string, Array<number | null>>;
  /** Indexes of the bars where the alert condition fired. */
  crossed: number[];
}

/**
 * Computes the DEMO study's plots and alert bars from its RSI values,
 * as the Pine source defines them (`ta.sma` is na until it has a full
 * window of values; `ta.crossover` needs the previous value).
 * @param rsi RSI per bar (null during warm-up).
 * @param closes Close per bar.
 * @return Plots and alert bars.
 */
export function demoPineOutputs(
  rsi: ReadonlyArray<number | null>,
  closes: readonly number[]
): DemoPineOutputs {
  const average = rsi.map((_, index) => {
    if (index + 1 < MA_LENGTH) return null;
    const window = rsi.slice(index + 1 - MA_LENGTH, index + 1);
    if (window.some(value => value === null)) return null;
    return (
      window.reduce<number>((sum, value) => sum + (value ?? 0), 0) / MA_LENGTH
    );
  });
  const crossed: number[] = [];
  rsi.forEach((value, index) => {
    const previous = index > 0 ? rsi[index - 1] : null;
    if (value != null && previous != null && value > 50 && previous <= 50) {
      crossed.push(index);
    }
  });
  return {
    plots: {'RSI': [...rsi], 'RSI MA': average, 'Close': [...closes]},
    crossed,
  };
}
