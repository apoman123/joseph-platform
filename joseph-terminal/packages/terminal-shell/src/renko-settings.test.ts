/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the Renko section of the chart settings: the
 * automatic brick size default, sanitizing of stored sizes, resolution,
 * patching, comparison and workspace-contract validity.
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

describe('renko chart settings', () => {
  it('defaults the brick size to automatic', () => {
    expect(DEFAULT_CHART_SETTINGS.renko.brick_size).toBeNull();
    expect(resolveChartSettings(undefined).renko.brick_size).toBeNull();
  });

  it('keeps valid sizes and drops invalid ones when sanitizing', () => {
    expect(sanitizeChartSettings({renko: {brick_size: 2.5}})).toEqual({
      renko: {brick_size: 2.5},
    });
    expect(sanitizeChartSettings({renko: {brick_size: null}})).toEqual({
      renko: {brick_size: null},
    });
    for (const bad of [
      0,
      -1,
      '2.5',
      {},
      [],
      1_000_000_001,
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ]) {
      expect(sanitizeChartSettings({renko: {brick_size: bad}})).toBeUndefined();
    }
    // Unknown keys never survive.
    expect(sanitizeChartSettings({renko: {factor: 2}})).toBeUndefined();
  });

  it('resolves a stored size over the default and falls back when invalid', () => {
    expect(
      resolveChartSettings({renko: {brick_size: 3}}).renko.brick_size
    ).toBe(3);
    expect(
      resolveChartSettings({renko: {brick_size: -2}}).renko.brick_size
    ).toBeNull();
  });

  it('patches the renko section without losing other sections', () => {
    const patched = patchChartSettings(
      {events: {executions: false}},
      {
        renko: {brick_size: 1.5},
      }
    );
    expect(patched?.renko?.brick_size).toBe(1.5);
    expect(patched?.events?.executions).toBe(false);
    const cleared = patchChartSettings(patched, {renko: {brick_size: null}});
    expect(cleared?.renko?.brick_size).toBeNull();
    expect(cleared?.events?.executions).toBe(false);
  });

  it('distinguishes sizes when comparing settings', () => {
    expect(
      sameChartSettings({renko: {brick_size: 2}}, {renko: {brick_size: 3}})
    ).toBe(false);
    expect(
      sameChartSettings({renko: {brick_size: 2}}, {renko: {brick_size: 2}})
    ).toBe(true);
    expect(sameChartSettings({renko: {brick_size: null}}, undefined)).toBe(
      true
    );
  });

  it('keeps the workspace contract valid through renko actions', () => {
    let doc = workspace();
    doc = workspaceReducer(
      doc,
      {type: 'setChartType', chartId: 'chart-1', chartType: 'renko'},
      2
    );
    expect(activeChart(doc).chart_type).toBe('renko');
    expect(workspaceValid(doc)).toBe(true);
    doc = workspaceReducer(
      doc,
      {
        type: 'patchChartSettings',
        chartId: 'chart-1',
        patch: {renko: {brick_size: 2.5}},
      },
      3
    );
    expect(activeChart(doc).settings?.renko?.brick_size).toBe(2.5);
    expect(workspaceValid(doc)).toBe(true);
  });
});
