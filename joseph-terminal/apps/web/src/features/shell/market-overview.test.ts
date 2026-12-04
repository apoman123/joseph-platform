/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The market overview feature: its toggle command and hotkey,
 * closing on navigation, staying out of pop-outs and gating on its status.
 */

import {describe, expect, it} from 'vitest';
import {createRuntime, type TerminalRuntime} from '../../composition/runtime';
import {
  MARKET_OVERVIEW_FEATURE,
  TOGGLE_MARKET_OVERVIEW,
  marketOverviewAvailable,
  marketOverviewFeature,
  marketOverviewOpen,
  setMarketOverview,
} from './market-overview';

/** DEMO configuration without engines. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Alt+M pressed outside any text field. */
const ALT_M = {
  key: 'm',
  shiftKey: false,
  altKey: true,
  ctrlKey: false,
  metaKey: false,
  target: null,
};

/**
 * Creates a runtime with only the overview feature and activates it.
 * @param role Window role.
 * @return Activated runtime.
 */
async function overviewRuntime(
  role: 'main' | 'popout' = 'main'
): Promise<TerminalRuntime> {
  const runtime = createRuntime(rt => [marketOverviewFeature(rt)], DEMO, {
    role,
  });
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Waits for queued microtasks (the overview closes in one).
 * @return Promise resolved after the queue drains.
 */
function microtasks(): Promise<void> {
  return new Promise(resolve => void queueMicrotask(resolve));
}

describe('market overview feature', () => {
  it('toggles the saved state with its command and Alt+M', async () => {
    const runtime = await overviewRuntime();
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(false);
    await runtime.commands.execute(TOGGLE_MARKET_OVERVIEW);
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(true);
    const handled = runtime.hotkeys.handle(ALT_M);
    expect(handled).toBe(true);
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(false);
    runtime.registry.deactivateAll();
  });

  it('closes when the user navigates to another chart or instrument', async () => {
    const runtime = await overviewRuntime();
    setMarketOverview(runtime, true);
    runtime.dispatch({
      type: 'addChart',
      chartId: 'chart-next',
      instrumentId: 'mock:stock:ACME',
      viewType: 'candles',
    });
    // Still open until the selection subscribers have finished.
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(true);
    await microtasks();
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(false);
    runtime.registry.deactivateAll();
  });

  it('stays open on workspace changes that do not navigate', async () => {
    const runtime = await overviewRuntime();
    setMarketOverview(runtime, true);
    runtime.dispatch({type: 'setLayout', layout: '4'});
    await microtasks();
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(true);
    runtime.registry.deactivateAll();
  });

  it('stops closing the overview once deactivated', async () => {
    const runtime = await overviewRuntime();
    setMarketOverview(runtime, true);
    runtime.registry.deactivateAll();
    runtime.dispatch({
      type: 'addChart',
      chartId: 'chart-next',
      instrumentId: 'mock:stock:ACME',
      viewType: 'candles',
    });
    await microtasks();
    expect(marketOverviewOpen(runtime.workspace.get())).toBe(true);
  });

  it('registers neither command nor hotkey in a pop-out window', async () => {
    const runtime = await overviewRuntime('popout');
    expect(
      runtime.commands.list().some(c => c.id === TOGGLE_MARKET_OVERVIEW)
    ).toBe(false);
    expect(runtime.hotkeys.handle(ALT_M)).toBe(false);
    runtime.registry.deactivateAll();
  });

  it('is available only while the feature is enabled', async () => {
    const runtime = await overviewRuntime();
    expect(marketOverviewAvailable(runtime.registry.status.get())).toBe(true);
    runtime.registry.deactivateAll();
    expect(marketOverviewAvailable(runtime.registry.status.get())).toBe(false);
    expect(marketOverviewAvailable([])).toBe(false);
    expect(
      marketOverviewAvailable([
        {id: MARKET_OVERVIEW_FEATURE, lifecycle: 'DEPRECATED', reason: null},
      ])
    ).toBe(true);
  });
});
