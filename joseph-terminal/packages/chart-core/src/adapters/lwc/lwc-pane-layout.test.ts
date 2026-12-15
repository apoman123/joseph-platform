/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests of the Lightweight Charts adapter's pane
 * layout math: stretch factors for volume and study panes and the share
 * normalisation behind the pane size labels.
 */

import {describe, expect, it} from 'vitest';
import {normalizeShares, paneStretchFactors} from './lwc-pane-layout';

describe('paneStretchFactors', () => {
  it('gives one study pane its share without rescaling', () => {
    expect(paneStretchFactors(1, false)).toEqual([0.84, 0.16]);
  });

  it('keeps the volume share when the volume pane is first', () => {
    expect(paneStretchFactors(1, true)).toEqual([0.86, 0.14]);
  });

  it('rescales study panes once the price pane would drop below 45%', () => {
    // Four study panes want 0.64 of the height; the price pane keeps 0.45
    // and every study pane shrinks by the same factor.
    const factors = paneStretchFactors(4, false);
    expect(factors).toHaveLength(5);
    expect(factors[0]).toBeCloseTo(0.45, 10);
    const scale = (1 - 0.45) / (4 * 0.16);
    for (const factor of factors.slice(1)) {
      expect(factor).toBeCloseTo(0.16 * scale, 10);
    }
    expect(factors.reduce((sum, value) => sum + value, 0)).toBeCloseTo(1, 10);
  });

  it('never squeezes the volume pane when studies accumulate', () => {
    // auxPaneCount 4 = one volume pane plus three study panes.
    const factors = paneStretchFactors(4, true);
    expect(factors).toHaveLength(5);
    expect(factors[0]).toBeCloseTo(0.45, 10);
    expect(factors[1]).toBeCloseTo(0.14, 10);
    for (const factor of factors.slice(2)) {
      expect(factor).toBeLessThan(0.16);
    }
    expect(factors.reduce((sum, value) => sum + value, 0)).toBeCloseTo(1, 10);
  });
});

describe('normalizeShares', () => {
  it('normalises factors to shares rounded to three decimals', () => {
    expect(normalizeShares([1, 1, 2])).toEqual([0.25, 0.25, 0.5]);
    expect(normalizeShares([1, 1, 1])).toEqual([0.333, 0.333, 0.333]);
  });

  it('returns null when the factors have no positive total', () => {
    expect(normalizeShares([0, 0])).toBeNull();
    expect(normalizeShares([-1, -1])).toBeNull();
    expect(normalizeShares([])).toBeNull();
  });
});
