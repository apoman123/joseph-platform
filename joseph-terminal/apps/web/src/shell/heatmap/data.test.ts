/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Heatmap poll intervals per board and recovery state. */

import {demoHeatmapSnapshot} from '@joseph/mock-provider';
import {describe, expect, it} from 'vitest';
import {PENDING_MS, REFRESH_MS, heatmapRefreshMs} from './data';

const NOW = Date.UTC(2026, 10, 27, 15);

describe('heatmapRefreshMs', () => {
  const stocks = {
    ...demoHeatmapSnapshot({type: 'stocks'}, NOW),
    pending: false,
    source_errors: {},
  };

  it('refreshes ordinary boards every minute', () => {
    expect(heatmapRefreshMs({...stocks, dataset: 'us_all'})).toBe(REFRESH_MS);
  });

  it('refreshes the licensed quote boards every 30 seconds', () => {
    for (const dataset of ['crypto_binance_usdt', 'in_nifty500']) {
      expect(heatmapRefreshMs({...stocks, dataset})).toBe(30_000);
    }
  });

  it('polls quickly while a source is still loading', () => {
    expect(heatmapRefreshMs({...stocks, pending: true})).toBe(PENDING_MS);
    expect(
      heatmapRefreshMs({...stocks, dataset: 'in_nifty500', pending: true})
    ).toBe(PENDING_MS);
  });

  it('retries after 30 seconds on a failed request or a source error', () => {
    expect(heatmapRefreshMs(null)).toBe(30_000);
    expect(
      heatmapRefreshMs({...stocks, source_errors: {quotes: 'timed out'}})
    ).toBe(30_000);
  });
});
