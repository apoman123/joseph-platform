/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the baseline, Kagi, Line Break and Point &
 * Figure sections of the chart settings: the factory defaults, sanitizing
 * of stored values, resolution, patching, comparison and workspace-
 * contract validity.
 */

import {isWorkspaceContract as workspaceValid} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  DEFAULT_CHART_SETTINGS,
  patchChartSettings,
  resolveChartSettings,
  sanitizeChartSettings,
  sameChartSettings,
} from './chart-settings';
import {
  activeChart,
  createDefaultWorkspace,
  workspaceReducer,
} from './workspace';

/**
 * Creates a one-chart workspace.
 * @param id Workspace id.
 * @return Workspace document.
 */
function workspace(id = 'ws') {
  return createDefaultWorkspace({
    workspaceId: id,
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: '5m',
    nowMs: 1,
  });
}

describe('chart-style settings', () => {
  it('defaults the baseline level, the counts and the automatic sizes', () => {
    expect(DEFAULT_CHART_SETTINGS.baseline.level_percent).toBe(50);
    expect(DEFAULT_CHART_SETTINGS.kagi.reversal).toBeNull();
    expect(DEFAULT_CHART_SETTINGS.line_break.lines).toBe(3);
    expect(DEFAULT_CHART_SETTINGS.point_figure.box_size).toBeNull();
    expect(DEFAULT_CHART_SETTINGS.point_figure.reversal).toBe(3);
    const defaults = resolveChartSettings(undefined);
    expect(defaults.baseline.level_percent).toBe(50);
    expect(defaults.kagi.reversal).toBeNull();
    expect(defaults.line_break.lines).toBe(3);
    expect(defaults.point_figure.box_size).toBeNull();
    expect(defaults.point_figure.reversal).toBe(3);
  });

  it('keeps valid style values and drops invalid ones when sanitizing', () => {
    expect(
      sanitizeChartSettings({
        baseline: {level_percent: 62.5},
        kagi: {reversal: 2},
        line_break: {lines: 5},
        point_figure: {box_size: 1.5, reversal: 4},
      })
    ).toEqual({
      baseline: {level_percent: 62.5},
      kagi: {reversal: 2},
      line_break: {lines: 5},
      point_figure: {box_size: 1.5, reversal: 4},
    });
    // null is the automatic size for the box settings.
    expect(sanitizeChartSettings({kagi: {reversal: null}})).toEqual({
      kagi: {reversal: null},
    });
    expect(sanitizeChartSettings({point_figure: {box_size: null}})).toEqual({
      point_figure: {box_size: null},
    });
    // The baseline level and the counts have no automatic value: an
    // invalid one never survives.
    for (const bad of [-1, 101, '50', {}, Number.NaN]) {
      expect(
        sanitizeChartSettings({baseline: {level_percent: bad}})
      ).toBeUndefined();
    }
    for (const bad of [0, 2.5, 101, '3', Number.NaN]) {
      expect(sanitizeChartSettings({line_break: {lines: bad}})).toBeUndefined();
      expect(
        sanitizeChartSettings({point_figure: {reversal: bad}})
      ).toBeUndefined();
    }
    for (const bad of [0, -1, 1_000_000_001, '2', Number.NaN]) {
      expect(sanitizeChartSettings({kagi: {reversal: bad}})).toBeUndefined();
      expect(
        sanitizeChartSettings({point_figure: {box_size: bad}})
      ).toBeUndefined();
    }
    // Unknown keys never survive.
    expect(sanitizeChartSettings({kagi: {factor: 2}})).toBeUndefined();
  });

  it('resolves stored style values over the defaults and falls back when invalid', () => {
    expect(
      resolveChartSettings({baseline: {level_percent: 30}}).baseline
        .level_percent
    ).toBe(30);
    expect(
      resolveChartSettings({baseline: {level_percent: -5}}).baseline
        .level_percent
    ).toBe(50);
    expect(resolveChartSettings({kagi: {reversal: 4}}).kagi.reversal).toBe(4);
    expect(
      resolveChartSettings({kagi: {reversal: null}}).kagi.reversal
    ).toBeNull();
    expect(
      resolveChartSettings({line_break: {lines: 0}}).line_break.lines
    ).toBe(3);
    expect(
      resolveChartSettings({point_figure: {reversal: 5}}).point_figure.reversal
    ).toBe(5);
    expect(
      resolveChartSettings({point_figure: {box_size: -1}}).point_figure.box_size
    ).toBeNull();
  });

  it('patches the style sections without losing other sections', () => {
    const patched = patchChartSettings(
      {events: {executions: false}},
      {baseline: {level_percent: 40}, kagi: {reversal: 2.5}}
    );
    expect(patched?.baseline?.level_percent).toBe(40);
    expect(patched?.kagi?.reversal).toBe(2.5);
    expect(patched?.events?.executions).toBe(false);
    // A null count returns the field to its default; a null box size
    // returns to automatic; the other values survive.
    const cleared = patchChartSettings(patched, {
      line_break: {lines: null},
      point_figure: {box_size: null},
    });
    expect(cleared?.line_break?.lines).toBeUndefined();
    expect(cleared?.point_figure?.box_size).toBeNull();
    expect(cleared?.baseline?.level_percent).toBe(40);
    expect(cleared?.kagi?.reversal).toBe(2.5);
    expect(resolveChartSettings(cleared).line_break.lines).toBe(3);
    expect(resolveChartSettings(cleared).point_figure.box_size).toBeNull();
  });

  it('distinguishes style values when comparing settings', () => {
    expect(
      sameChartSettings(
        {baseline: {level_percent: 40}},
        {baseline: {level_percent: 60}}
      )
    ).toBe(false);
    expect(
      sameChartSettings({kagi: {reversal: 2}}, {kagi: {reversal: 2}})
    ).toBe(true);
    // An unset count compares equal to its default.
    expect(sameChartSettings({line_break: {lines: 3}}, undefined)).toBe(true);
    // An invalid value resolves like an unset one.
    expect(sameChartSettings({baseline: {level_percent: -1}}, undefined)).toBe(
      true
    );
  });

  it('keeps the workspace contract valid through style actions', () => {
    let doc = workspace();
    doc = workspaceReducer(
      doc,
      {type: 'setChartType', chartId: 'chart-1', chartType: 'point_figure'},
      2
    );
    doc = workspaceReducer(
      doc,
      {
        type: 'patchChartSettings',
        chartId: 'chart-1',
        patch: {
          baseline: {level_percent: 45},
          kagi: {reversal: 3},
          line_break: {lines: 4},
          point_figure: {box_size: 2, reversal: 5},
        },
      },
      3
    );
    const chart = activeChart(doc);
    expect(chart.settings?.baseline?.level_percent).toBe(45);
    expect(chart.settings?.kagi?.reversal).toBe(3);
    expect(chart.settings?.line_break?.lines).toBe(4);
    expect(chart.settings?.point_figure?.box_size).toBe(2);
    expect(chart.settings?.point_figure?.reversal).toBe(5);
    expect(workspaceValid(doc)).toBe(true);
  });
});
