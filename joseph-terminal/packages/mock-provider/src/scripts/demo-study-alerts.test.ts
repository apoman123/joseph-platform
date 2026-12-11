/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for DEMO study alert conditions and the fake trigger. */

import type {PlotSeries, ScriptAlertEvent} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {DemoMarketDataClient} from '../market';
import {DemoScriptsClient} from './demo-scripts-client';
import {studyEvents, studyProblem, studySummary} from './demo-study-alerts';

/**
 * Builds a plot.
 * @param name Plot name.
 * @param values Values per bar (bar i starts at i).
 * @return Plot series.
 */
function plot(name: string, values: Array<number | null>): PlotSeries {
  return {name, points: values.map((value, i) => ({time_ms: i, value}))};
}

describe('DEMO study alert conditions', () => {
  const rsi = plot('RSI', [60, 65, 72, null, 75, 68, 70, 71]);
  const signal = plot('Signal', [70, 70, 70, 70, 70, 70, 70, 70]);

  it('fires plot crossings like a price alert', () => {
    const times = (operator: string, value = '70') =>
      studyEvents(
        {kind: 'plot', plot: 'RSI', operator: operator as 'crossing', value},
        [rsi],
        []
      ).map(e => e.time_ms);
    expect(times('crossing_up')).toEqual([2, 7]);
    expect(times('crossing_down')).toEqual([5]);
    expect(times('crossing')).toEqual([2, 5, 7]);
    expect(times('greater_than')).toEqual([2, 4, 7]);
    expect(times('less_than')).toEqual([0, 1, 5]);
    expect(
      studyEvents(
        {
          kind: 'plot',
          plot: 'RSI',
          operator: 'crossing_up',
          other_plot: 'Signal',
        },
        [rsi, signal],
        []
      ).map(e => [e.time_ms, e.name, e.message])
    ).toEqual([
      [2, 'crossing_up', 'RSI crossing up Signal'],
      [7, 'crossing_up', 'RSI crossing up Signal'],
    ]);
    expect(() =>
      studyEvents(
        {kind: 'plot', plot: 'MACD', operator: 'crossing', value: '0'},
        [rsi],
        []
      )
    ).toThrow('the script has no plot named "MACD"');
  });

  it('filters alert() and alertcondition() events', () => {
    const events: ScriptAlertEvent[] = [
      {name: 'long', message: 'a', time_ms: 1, source: 'alertcondition'},
      {name: 'alert', message: 'b', time_ms: 2, source: 'alert'},
      {name: 'py', message: 'c', time_ms: 3},
      {name: 'fill', message: 'd', time_ms: 4, source: 'order_fill'},
    ];
    const names = (study: Parameters<typeof studyEvents>[0]) =>
      studyEvents(study, [], events).map(e => e.name);
    expect(names(null)).toEqual(['long', 'alert', 'py', 'fill']);
    expect(names({kind: 'alert'})).toEqual(['alert', 'py']);
    expect(names({kind: 'alertcondition', name: 'long'})).toEqual(['long']);
    expect(names({kind: 'alertcondition', name: 'py'})).toEqual(['py']);
  });

  it('validates and summarizes conditions like the engine', () => {
    expect(
      studyProblem({
        kind: 'plot',
        plot: 'RSI',
        operator: 'crossing',
        value: '1',
      })
    ).toBe(null);
    expect(
      studyProblem({
        kind: 'plot',
        plot: 'RSI',
        operator: 'crossing',
        value: '1',
        other_plot: 'X',
      })
    ).toMatch(/a value or another plot/);
    expect(studyProblem({kind: 'alertcondition'})).toMatch(
      /needs only the condition's name/
    );
    expect(studyProblem({kind: 'alert', name: 'x'})).toMatch(
      /takes no plot, operator, value or name/
    );
    expect(
      studySummary({
        kind: 'plot',
        plot: 'RSI',
        operator: 'crossing_up',
        value: '70.50',
      })
    ).toBe('RSI crossing up 70.5');
    expect(studySummary({kind: 'alert'})).toBe('Any alert() call');
  });
});

describe('DEMO study alert jobs', () => {
  it('saves a plot alert on a built-in indicator and fires it on demand', async () => {
    const client = new DemoScriptsClient({market: new DemoMarketDataClient()});
    const job = await client.saveAlert({
      condition: 'script',
      script_id: 'builtin:rsi',
      version: 0,
      instrument_id: 'mock:perp:BTCUSD',
      tf: '5m',
      inputs: {length: 10},
      subscription_ids: [],
      enabled: true,
      study: {kind: 'plot', plot: 'RSI', operator: 'crossing_up', value: '70'},
      sound: {tone: 'harp', repeat: 2},
    });
    expect(job.title).toBe('Relative Strength Index: RSI crossing up 70');
    expect(job.sound).toEqual({tone: 'harp', repeat: 2});
    await expect(
      client.saveAlert({
        condition: 'price',
        price: {operator: 'crossing', value: '1'},
        instrument_id: 'mock:perp:BTCUSD',
        tf: '5m',
        study: {kind: 'alert'},
      })
    ).rejects.toThrow('a price alert takes no study condition');
    const signal = await client.fireDemoAlert(job.job_id);
    expect(signal.kind).toBe('CUSTOM_ALERT');
    expect(signal.dedupe_key).toContain(`|${job.job_id}|`);
    expect((await client.alertLog()).map(s => s.signal_id)).toContain(
      signal.signal_id
    );
    await expect(client.fireDemoAlert('nope')).rejects.toThrow(
      'alert job not found'
    );
  });
});
