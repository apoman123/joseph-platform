/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Crosshair sync between symbols and session break zones. */

import {describe, expect, it} from 'vitest';
import {
  sessionBreakLabel,
  sessionBreakTimeZone,
  syncedCrosshair,
} from './chart-pane-hooks';

describe('syncedCrosshair', () => {
  const source = {
    sourceChartId: 'chart-1',
    instrumentId: 'mock:perp:BTCUSD',
    point: {timeMs: 60_000, price: 95_000},
  };

  it('keeps the price on charts of the same instrument', () => {
    expect(syncedCrosshair(source, 'mock:perp:BTCUSD')).toEqual({
      timeMs: 60_000,
      price: 95_000,
    });
  });

  it('shows only the time on charts of other instruments', () => {
    expect(syncedCrosshair(source, 'mock:perp:ETHUSD')).toEqual({
      timeMs: 60_000,
      price: null,
    });
  });

  it('hides the crosshair when the pointer leaves', () => {
    expect(syncedCrosshair({...source, point: null}, 'mock:perp:BTCUSD')).toBe(
      null
    );
  });
});

describe('session breaks', () => {
  it('names the zone the breaks are drawn in', () => {
    expect(sessionBreakTimeZone('24x7')).toBe('UTC');
    expect(sessionBreakLabel('24x7')).toBe('Session breaks (UTC)');
    expect(sessionBreakTimeZone('XTAI')).toBe('Asia/Taipei');
    expect(sessionBreakLabel('XTAI')).toBe(
      'Session breaks (exchange time, Asia/Taipei)'
    );
    expect(sessionBreakLabel('XNYS')).toBe(
      'Session breaks (exchange time, America/New_York)'
    );
  });
});
