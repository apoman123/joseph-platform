/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview System-readiness test for the backtest analytics feature:
 * activating `backtestAnalyticsFeature()` contributes one bottom-panel
 * slot and the rendered view mounts the analytics panel against the mock
 * source seam — the exact wiring Phase Q6 keeps when Agent B's real API
 * replaces the mock.
 */

import {screen} from '@testing-library/react';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {backtestAnalyticsFeature} from './backtest-analytics-feature';
import {renderFeature} from '../trading/testing/fake-context';
import fixture from './fixtures/mock-bundle.json';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

describe('backtest analytics feature', () => {
  it('contributes one bottom-panel slot', async () => {
    const {ctx, unmount, dispose} = await renderFeature(
      backtestAnalyticsFeature(),
      'bottom-panel'
    );
    const contributions = ctx.contributions('bottom-panel');
    expect(contributions).toHaveLength(1);
    expect(contributions[0]?.id).toBe('backtest-analytics');
    // Let the mock source seam settle inside act() before tearing down.
    expect(await screen.findByTestId('metrics-table')).toBeInTheDocument();
    unmount();
    dispose();
  });

  it('declares the analytics manifest contract', () => {
    const feature = backtestAnalyticsFeature();
    expect(feature.manifest.id).toBe('backtest-analytics');
    expect(feature.manifest.uiSlots).toEqual(['bottom-panel']);
    expect(feature.manifest.permissions).toContain('strategy:read');
    expect(feature.manifest.settingsSchemaVersion).toBe(1);
  });

  it('renders the metrics panel through the slot view', async () => {
    const {unmount, dispose} = await renderFeature(
      backtestAnalyticsFeature(),
      'bottom-panel'
    );
    // The fake-context view rendered on activation; wait for the mock
    // source seam to deliver the bundle into the table.
    expect(await screen.findByTestId('metrics-table')).toBeInTheDocument();
    expect(screen.getByTestId('equity-chart')).toBeInTheDocument();
    unmount();
    dispose();
  });
});

describe('engine wiring (Phase Q6)', () => {
  it('fetches through the engine API when one is configured', async () => {
    vi.stubEnv('NEXT_PUBLIC_MARKET_API_URL', 'http://engine.test');
    vi.stubEnv('NEXT_PUBLIC_DEV_TOKEN', 'tok-1');
    const fetchMock = vi.fn((input: unknown) => {
      const url = String(input);
      const payload = url.includes('/v1/backtests/compare')
        ? {ranking: [{analytics: fixture}]}
        : {
            runs: [
              {
                script_id: 'cross',
                instrument_id: 'mock:perp:BTCUSD',
                timeframe: '5m',
                settings: {limit: 120},
              },
            ],
          };
      return Promise.resolve({
        ok: true,
        status: 200,
        json: () => Promise.resolve(payload),
        blob: () => Promise.resolve(new Blob([''])),
      });
    });
    vi.stubGlobal('fetch', fetchMock);
    const {unmount, dispose} = await renderFeature(
      backtestAnalyticsFeature(),
      'bottom-panel'
    );
    expect(await screen.findByTestId('metrics-table')).toBeInTheDocument();
    const urls = fetchMock.mock.calls.map(call => String(call[0]));
    expect(urls.some(url => url.includes('/v1/backtests'))).toBe(true);
    expect(urls.some(url => url.includes('/v1/backtests/compare'))).toBe(true);
    unmount();
    dispose();
  });
});
