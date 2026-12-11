/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pine values outside the canvas: the status line and the
 * data window follow display flags, offsets and declared formats; the
 * Style tab lists Pine series (shapes and candles included) and their
 * overrides recolor or hide per-bar shapes; the Pine Logs panel lists and
 * filters `log.*` entries and runtime errors.
 */

import type {ChartState, PlotStyleSpec, ScriptResult} from '@joseph/contracts';
import {defaultStudyStyle, type StudyState} from '@joseph/terminal-shell';
import {fireEvent, render, screen} from '@testing-library/react';
import {FakeChartPort} from '@joseph/chart-core';
import {describe, expect, it, vi} from 'vitest';
import {createRuntime} from '../composition/runtime';
import {studyDataRows} from './data-window';
import {PineLogsPanel, filterLogs, logRows, LOG_LEVELS} from './pine-logs';
import {pythonState} from './python-state';
import {renderStudy, retire} from './python-studies';
import {studyIssues} from './study-issues';
import {
  formatPlotValue,
  statusValues,
  stylePlots,
  styledResult,
} from './study-look';

/** Explicit synthetic provider. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

const ALL: NonNullable<PlotStyleSpec['display_flags']> = [
  'pane',
  'status_line',
  'data_window',
  'price_scale',
];

/** A Pine result with a line, an offset plot, a status-only plot, a shape and a candle. */
const RESULT: ScriptResult = {
  script_id: 'pine',
  version: 1,
  kind: 'indicator',
  source_hash: 'h',
  instrument_id: 'mock:perp:BTCUSD',
  tf: '1m',
  bars_count: 3,
  feed_state: 'DEMO',
  data_source: 'mock',
  complete: true,
  overlay: true,
  plots: [
    {
      name: 'Fast',
      points: [
        {time_ms: 1, value: 10, color: null},
        {time_ms: 2, value: 11, color: '#f23645'},
        {time_ms: 3, value: 12.3456, color: null},
      ],
    },
    {
      name: 'Shifted',
      points: [
        {time_ms: 1, value: 1},
        {time_ms: 2, value: 2},
        {time_ms: 3, value: 3},
      ],
    },
    {name: 'Pct', points: [{time_ms: 3, value: 0.256}]},
    {name: 'Vol', points: [{time_ms: 3, value: 1_250_000}]},
    {name: 'Cross', points: [{time_ms: 3, value: 1}]},
    {name: 'Candle', points: [{time_ms: 3, value: 5}]},
    {name: 'Candle high', points: [{time_ms: 3, value: 6}]},
    {name: 'Quiet', points: [{time_ms: 3, value: 9}]},
  ],
  plot_styles: {
    'Fast': {
      color: '#089981',
      pine_style: 'line',
      display_flags: ALL,
      precision: 2,
    },
    'Shifted': {
      color: '#2962ff',
      pine_style: 'line',
      display_flags: ALL,
      offset: 1,
    },
    'Pct': {
      pine_style: 'line',
      display_flags: ['status_line'] as typeof ALL,
      hidden: true,
      format: 'percent',
      precision: 1,
    },
    'Vol': {
      pine_style: 'line',
      display_flags: ['data_window'] as typeof ALL,
      format: 'volume',
    },
    'Cross': {
      pine_style: 'shape',
      display: 'data_window',
      display_flags: ALL,
      color: '#089981',
    },
    'Candle': {pine_style: 'candle', role: 'open', display_flags: ALL},
    'Candle high': {pine_style: 'hidden', role: 'high', display_flags: ALL},
    'Quiet': {pine_style: 'line', display_flags: ALL, editable: false},
  },
  bar_visuals: [
    {
      id: 'Cross:3',
      kind: 'shape',
      data: {time_ms: 3, plot: 'Cross', color: '#089981', shape: 'circle'},
    },
    {
      id: 'Candle:3',
      kind: 'candle',
      data: {
        time_ms: 3,
        name: 'Candle',
        color: '#ffffff',
        open: 1,
        high: 2,
        low: 0,
        close: 1,
      },
    },
  ],
  fills: [],
  equity_curve: [],
  metrics: {},
  pine: {
    version: 6,
    format: 'price',
    logs: [
      {
        time_ms: 1,
        bar_index: 0,
        level: 'warning',
        line: 4,
        message: 'first',
        provisional: false,
      },
      {
        time_ms: 3,
        bar_index: 2,
        level: 'info',
        line: 9,
        message: 'last close',
        provisional: true,
      },
    ],
  },
};

/**
 * Builds a study of the result.
 * @param patch Overrides.
 * @return Study.
 */
function study(patch: Partial<StudyState> = {}): StudyState {
  const made: StudyState = {
    study_id: 'pine',
    script_id: 'pine',
    version: 1,
    kind: 'indicator',
    name: 'Ribbon',
    inputs: {},
    colors: {},
    visible: true,
    style: defaultStudyStyle(),
    ...patch,
  };
  return made;
}

describe('Pine status line and data window', () => {
  it('shows status-line values by flags, offset and format', () => {
    const values = statusValues(RESULT, study(), null);
    expect(values.map(value => value.name)).toEqual([
      'Fast',
      'Shifted',
      'Pct',
      'Cross',
      'Candle',
      'Candle high',
      'Quiet',
    ]);
    expect(values[0]).toEqual({name: 'Fast', text: '12.35', color: '#089981'});
    // An offset of one bar shows the previous bar's value.
    expect(values[1]?.text).toBe('2');
    expect(values[2]?.text).toBe('0.3%');
    const hovered = statusValues(RESULT, study(), 2);
    expect(hovered[0]).toEqual({name: 'Fast', text: '11.00', color: '#f23645'});
    expect(hovered[1]?.text).toBe('1');
  });

  it('formats percent, volume and declared precision', () => {
    expect(formatPlotValue(0.256, {format: 'percent'}, null)).toBe('0.26%');
    expect(formatPlotValue(1_250_000, {format: 'volume'}, null)).toBe('1.3M');
    expect(formatPlotValue(3.14159, {precision: 3}, null)).toBe('3.142');
    expect(formatPlotValue(3.14159, {precision: 3}, 1)).toBe('3.1');
    expect(formatPlotValue(null, {}, null)).toBe('—');
  });

  it('lists data-window values by flags and leaves user-hidden ones out', () => {
    const chart = {
      chart_id: 'c',
      studies: [
        study({
          style: {...defaultStudyStyle(), plots: {Quiet: {visible: false}}},
        }),
      ],
    } as unknown as ChartState;
    const rows = studyDataRows(
      chart,
      {'c:pine': RESULT},
      3,
      () => 'Ribbon',
      null
    );
    expect(rows.map(row => row.label)).toEqual([
      'Ribbon Fast',
      'Ribbon Shifted',
      'Ribbon Vol',
      'Ribbon Cross',
      'Ribbon Candle',
      'Ribbon Candle high',
    ]);
    expect(rows.find(row => row.label === 'Ribbon Vol')?.value).toBe('1.3M');
  });
});

describe('Pine style settings', () => {
  it('offers drawn plots, shapes and candles but not parts or locked ones', () => {
    expect(stylePlots(RESULT).map(plot => plot.name)).toEqual([
      'Fast',
      'Shifted',
      'Cross',
      'Candle',
    ]);
  });

  it('recolors and hides per-bar shapes and candles through their series', () => {
    const recolored = styledResult(RESULT, {
      colors: {Cross: '#ff0000', Candle: '#00ff00'},
      style: defaultStudyStyle(),
    });
    expect(recolored.bar_visuals?.[0]?.data.color).toBe('#ff0000');
    expect(recolored.bar_visuals?.[1]?.data.wickcolor).toBe('#00ff00');
    const hidden = styledResult(RESULT, {
      colors: {},
      style: {...defaultStudyStyle(), plots: {Cross: {visible: false}}},
    });
    expect(hidden.bar_visuals?.map(visual => visual.id)).toEqual(['Candle:3']);
    const typed = styledResult(RESULT, {
      colors: {},
      style: {...defaultStudyStyle(), plots: {Fast: {plot_type: 'histogram'}}},
    });
    expect(typed.plot_styles?.['Fast']?.pine_style).toBeUndefined();
    expect(typed.plot_styles?.['Fast']?.style).toBe('histogram');
  });
});

describe('Pine Logs', () => {
  it('lists runtime errors first, then entries newest first, and filters', () => {
    const rows = logRows(
      [study()],
      () => RESULT.pine?.logs,
      () => ({
        chartId: 'c',
        studyId: 'pine',
        message: 'Pine runtime error: Line 5, column 3: boom',
        diagnostics: [
          {
            severity: 'error',
            message: 'boom',
            line: 5,
            column: 3,
            code: 'PineRuntimeError',
          },
        ],
        atMs: 0,
      }),
      () => 'Ribbon'
    );
    expect(rows.map(row => [row.level, row.message])).toEqual([
      ['error', 'boom'],
      ['info', 'last close'],
      ['warning', 'first'],
    ]);
    expect(rows[0]?.line).toBe(5);
    const all = new Set(LOG_LEVELS);
    expect(
      filterLogs(rows, {
        levels: new Set(['warning'] as const),
        studyId: null,
        text: '',
      })
    ).toHaveLength(1);
    expect(
      filterLogs(rows, {levels: all, studyId: null, text: 'CLOSE'})
    ).toHaveLength(1);
    expect(
      filterLogs(rows, {levels: all, studyId: 'other', text: ''})
    ).toHaveLength(0);
  });

  it('renders the active chart logs with bar times and level filters', () => {
    const runtime = createRuntime(() => [], DEMO);
    const chart = runtime.workspace.get().charts[0];
    if (!chart) throw new Error('no chart');
    runtime.dispatch({
      type: 'addStudy',
      chartId: chart.chart_id,
      study: study({study_id: 'pine-a'}),
    });
    pythonState(runtime).results.set({
      [`${chart.chart_id}:pine-a`]: RESULT,
    });
    studyIssues(runtime).set({});
    render(<PineLogsPanel runtime={runtime} />);
    expect(screen.getAllByTestId('pine-log-row')).toHaveLength(2);
    expect(screen.getByText('last close')).toBeInTheDocument();
    expect(screen.getAllByTestId('pine-log-row')[0]).toHaveTextContent(
      'forming bar'
    );
    fireEvent.click(screen.getByLabelText('Show info'));
    expect(screen.getAllByTestId('pine-log-row')).toHaveLength(1);
    expect(screen.getByTestId('pine-logs-count')).toHaveTextContent('1 of 2');
  });
});

describe('repainting a study in place', () => {
  it('replaces a pane study and its layers without removing them', () => {
    const port = new FakeChartPort();
    const removed = vi.spyOn(port, 'removeStudyPane');
    const paneResult: ScriptResult = {
      ...RESULT,
      overlay: false,
      bar_visuals: [
        {
          id: 'bg:3',
          kind: 'bgcolor',
          data: {time_ms: 3, color: '#f2364514', force_overlay: true},
        },
      ],
    };
    const look = {colors: {}, style: defaultStudyStyle()};
    const first = renderStudy(port, 'study:c:osc', 'Osc', paneResult, look);
    expect(port.studyPanes.has('study:c:osc')).toBe(true);
    expect([...first.layers.keys()]).toEqual([
      'study:c:osc:forced',
      'study:c:osc:forced:bg',
    ]);
    expect(port.canvasLayers.get('study:c:osc:forced:bg')?.behind).toBe(true);
    // The forming bar's new value: same pane and layers, new contents.
    const next = renderStudy(
      port,
      'study:c:osc',
      'Osc',
      {...paneResult, bar_visuals: []},
      look
    );
    retire(port, first, next);
    expect(removed).not.toHaveBeenCalled();
    expect(port.studyPanes.has('study:c:osc')).toBe(true);
    // Outputs that are gone take their layers with them.
    expect(port.canvasLayers.has('study:c:osc:forced:bg')).toBe(false);
    retire(port, next, null);
    expect(removed).toHaveBeenCalledWith('study:c:osc');
    expect(port.canvasLayers.size).toBe(0);
  });
});
