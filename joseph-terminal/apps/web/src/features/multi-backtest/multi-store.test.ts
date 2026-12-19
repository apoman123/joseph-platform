/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the multi-backtest side-panel store: the
 * selection mutators, the clamped closed-bars limit, the script, group,
 * chip and watchlist failure messages, the dialog toggles and the
 * launch guards, in-flight cap, error wording and the launch
 * request the dialog's properties shape, plus the cancel guards.
 */

import type {MultiRun, MultiRunLaunch} from '@joseph/contracts';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {DEFAULT_MARKS} from '../strategy/strategy-properties';
import {
  createFakeContext,
  type FakeContext,
} from '../trading/testing/fake-context';
import {createMultiStore, type MultiStore} from './multi-store';

afterEach(() => {
  vi.restoreAllMocks();
});

/**
 * Builds a fresh fake context and the multi store over its clients.
 * @return The context and the store.
 */
function buildStore(): {ctx: FakeContext; store: MultiStore} {
  const ctx = createFakeContext();
  return {ctx, store: createMultiStore(ctx.clients)};
}

/**
 * Builds one stored multi-run.
 * @param runId The run id.
 * @param status The run status.
 * @return The stored run.
 */
function storedRun(runId: string, status: MultiRun['status']): MultiRun {
  return {
    run_id: runId,
    script_id: 'builtin:ema-trend-long',
    version: 0,
    language: 'pine',
    timeframe: '1h',
    from_ms: null,
    to_ms: null,
    status,
    created_at_ms: 1,
    updated_at_ms: 1,
    error: null,
    settings: {},
    inputs: {},
    selection: {
      instrument_ids: [],
      group_ids: [],
      group_top_n: null,
      watchlist_ids: [],
    },
    resolution: null,
    periods_per_year: null,
    outcomes: [],
    aggregate: null,
    warnings: [],
  };
}

/**
 * Launches and tracks one multi-run in the store.
 * @param ctx The fake context.
 * @param store The store.
 * @return Nothing once the run is tracked.
 */
async function trackRun(ctx: FakeContext, store: MultiStore): Promise<void> {
  vi.spyOn(ctx.multi, 'launchMultiRun').mockResolvedValue({
    run_id: 'mrun_00000000000000dd',
    script_id: 'builtin:ema-trend-long',
    version: 0,
    status: 'pending',
    created_at_ms: 1,
  });
  store.selectScript('builtin:ema-trend-long');
  store.toggleInstrument('mock:perp:BTCUSD');
  await store.launch();
}

describe('createMultiStore', () => {
  it('clamps the closed-bars limit like the strategy panel', () => {
    const {store} = buildStore();
    store.setBars(10);
    expect(store.state.get().bars).toBe(50);
    store.setBars(5000);
    expect(store.state.get().bars).toBe(2000);
    // A non-positive or non-numeric value falls back to the default.
    store.setBars(0);
    expect(store.state.get().bars).toBe(500);
    store.setBars(Number.NaN);
    expect(store.state.get().bars).toBe(500);
  });

  it('selects the script and the timeframe', () => {
    const {store} = buildStore();
    store.selectScript('builtin:rsi-reversion-short');
    expect(store.state.get().scriptId).toBe('builtin:rsi-reversion-short');
    store.setTimeframe('4h');
    expect(store.state.get().tf).toBe('4h');
  });

  it('toggles an instrument in and out of the selection', () => {
    const {store} = buildStore();
    store.toggleInstrument('mock:perp:BTCUSD');
    expect(store.state.get().selection).toEqual(['mock:perp:BTCUSD']);
    store.toggleInstrument('mock:perp:BTCUSD');
    expect(store.state.get().selection).toEqual([]);
  });

  it('records a failed script catalogue load', async () => {
    const {ctx, store} = buildStore();
    vi.spyOn(ctx.strategy, 'listStrategyScripts').mockRejectedValue(
      new Error('catalogue down')
    );
    await store.loadScripts();
    expect(store.state.get().scriptsError).toBe('catalogue down');
    expect(store.state.get().scripts).toEqual([]);
  });

  it('records a failed group catalogue load', async () => {
    const {ctx, store} = buildStore();
    vi.spyOn(ctx.multi, 'listInstrumentGroups').mockRejectedValue(
      new Error('groups down')
    );
    await store.loadGroups();
    expect(store.state.get().pickerError).toBe('groups down');
  });

  it('resolves a chip with the top-N cap and records a failure', async () => {
    const {ctx, store} = buildStore();
    store.setTopN(2);
    const resolve = vi.spyOn(ctx.multi, 'resolveGroup').mockResolvedValue({
      group_id: 'crypto-majors',
      members: ['binance:spot:BTCUSDT', 'binance:spot:ETHUSDT'],
      resolved_at_ms: 7,
      rule: {},
    });
    await store.resolveChip('crypto-majors');
    expect(resolve).toHaveBeenCalledWith('crypto-majors', 2);
    expect(store.state.get().selection).toEqual([
      'binance:spot:BTCUSDT',
      'binance:spot:ETHUSDT',
    ]);
    expect(store.state.get().resolutions['crypto-majors']).toEqual({
      count: 2,
      resolvedAtMs: 7,
    });
    resolve.mockRejectedValue(new Error('resolver down'));
    await store.resolveChip('crypto-top-n');
    expect(store.state.get().pickerError).toBe('resolver down');
  });

  it('refuses an unknown watchlist import', async () => {
    const {store} = buildStore();
    await store.importWatchlist('no-such-list');
    expect(store.state.get().pickerError).toBe(
      'unknown watchlist no-such-list'
    );
    expect(store.state.get().selection).toEqual([]);
  });

  it('records a failed watchlist load', async () => {
    const {ctx, store} = buildStore();
    vi.spyOn(ctx.clients.watchlists, 'list').mockRejectedValue(
      new Error('lists down')
    );
    await store.importWatchlist('wl_any');
    expect(store.state.get().pickerError).toBe('lists down');
  });

  it('opens and closes the properties dialog', () => {
    const {store} = buildStore();
    store.openDialog();
    expect(store.state.get().dialogOpen).toBe(true);
    store.closeDialog();
    expect(store.state.get().dialogOpen).toBe(false);
  });

  it('launches nothing without a script or a selection', async () => {
    const {ctx, store} = buildStore();
    const launch = vi.spyOn(ctx.multi, 'launchMultiRun');
    await store.launch();
    expect(launch).not.toHaveBeenCalled();
    store.selectScript('builtin:ema-trend-long');
    await store.launch();
    expect(launch).not.toHaveBeenCalled();
  });

  it('ignores a second launch while one is in flight', async () => {
    const {ctx, store} = buildStore();
    let settleLaunch: (launch: MultiRunLaunch) => void = () => undefined;
    vi.spyOn(ctx.multi, 'launchMultiRun').mockImplementation(
      () =>
        new Promise<MultiRunLaunch>(resolve => {
          settleLaunch = resolve;
        })
    );
    store.selectScript('builtin:ema-trend-long');
    store.toggleInstrument('mock:perp:BTCUSD');
    const first = store.launch();
    expect(store.state.get().launching).toBe(true);
    void store.launch();
    settleLaunch({
      run_id: 'mrun_00000000000000bb',
      script_id: 'builtin:ema-trend-long',
      version: 0,
      status: 'pending',
      created_at_ms: 1,
    });
    await first;
    expect(store.state.get().launching).toBe(false);
    expect(store.state.get().activeRunId).toBe('mrun_00000000000000bb');
  });

  it('carries the dialog property overrides into the launch request', async () => {
    const {ctx, store} = buildStore();
    const launch = vi.spyOn(ctx.multi, 'launchMultiRun').mockResolvedValue({
      run_id: 'mrun_00000000000000cc',
      script_id: 'builtin:ema-trend-long',
      version: 0,
      status: 'pending',
      created_at_ms: 1,
    });
    store.selectScript('builtin:ema-trend-long');
    store.toggleInstrument('mock:perp:BTCUSD');
    store.applySettings({
      properties: {
        default_qty_value: 5,
        pyramiding: 2,
        commission_type: 'cash_per_order',
        commission_value: 2,
        currency: 'USD',
      },
      from_ms: null,
      to_ms: null,
      marks: DEFAULT_MARKS,
    });
    await store.launch();
    // The overrides ride as strategy_properties; the base currency pools
    // as account_currency instead of overriding the strategy currency.
    expect(launch).toHaveBeenCalledWith({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      limit: 500,
      instrument_ids: ['mock:perp:BTCUSD'],
      strategy_properties: {
        default_qty_value: 5,
        pyramiding: 2,
        commission_type: 'cash_per_order',
        commission_value: 2,
      },
      account_currency: 'USD',
    });
  });

  it('surfaces a bare launch failure without the engine wording', async () => {
    const {ctx, store} = buildStore();
    store.selectScript('builtin:ema-trend-long');
    store.toggleInstrument('mock:perp:BTCUSD');
    vi.spyOn(ctx.multi, 'launchMultiRun').mockRejectedValue(
      new Error('engine exploded')
    );
    await store.launch();
    expect(store.state.get().launchError).toBe('engine exploded');
    expect(store.state.get().launching).toBe(false);
  });

  it('cancels the tracked run', async () => {
    const {ctx, store} = buildStore();
    const cancel = vi
      .spyOn(ctx.multi, 'cancelMultiRun')
      .mockResolvedValue(storedRun('mrun_00000000000000dd', 'cancelled'));
    // No run is tracked yet: there is nothing to cancel.
    await store.cancelRun();
    expect(cancel).not.toHaveBeenCalled();
    await trackRun(ctx, store);
    await store.cancelRun();
    expect(cancel).toHaveBeenCalledWith('mrun_00000000000000dd');
    expect(store.state.get().cancelling).toBe(false);
    expect(store.state.get().cancelError).toBeNull();
  });

  it('ignores a second cancel while one is in flight', async () => {
    const {ctx, store} = buildStore();
    await trackRun(ctx, store);
    let settle: (run: MultiRun) => void = () => undefined;
    vi.spyOn(ctx.multi, 'cancelMultiRun').mockImplementation(
      () =>
        new Promise<MultiRun>(resolve => {
          settle = resolve;
        })
    );
    const first = store.cancelRun();
    expect(store.state.get().cancelling).toBe(true);
    void store.cancelRun();
    settle(storedRun('mrun_00000000000000dd', 'cancelled'));
    await first;
    expect(store.state.get().cancelling).toBe(false);
    expect(store.state.get().cancelError).toBeNull();
  });

  it('surfaces a failed cancel', async () => {
    const {ctx, store} = buildStore();
    await trackRun(ctx, store);
    vi.spyOn(ctx.multi, 'cancelMultiRun').mockRejectedValue(
      new Error('cancel refused')
    );
    await store.cancelRun();
    expect(store.state.get().cancelError).toBe('cancel refused');
    expect(store.state.get().cancelling).toBe(false);
  });
});
