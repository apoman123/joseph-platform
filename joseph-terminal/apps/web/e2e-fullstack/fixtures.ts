/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shared fullstack test object. The Market engine stores the
 * workspace set per user and every test signs in with the same development
 * token, so one test's charts (tabs, timeframes, instruments) would
 * otherwise leak into the next test's terminal through the engine-side sync.
 * Reset the engine's set to the Terminal's default workspace before each
 * test; a fresh page adopts it on load, exactly like a first-ever launch.
 */

import {type Page, test as base, expect} from '@playwright/test';
import {API, TOKEN} from '../playwright.fullstack.config';
import {loadTerminal} from '../e2e/trading-helpers';

/**
 * The workspace set the Terminal creates when storage is empty: the default
 * workspace with one BTCUSDT 5m chart. Captured from
 * createWorkspaceSet(createDefaultWorkspace(...)) in packages/terminal-shell;
 * regenerate it if the product defaults change.
 */
const DEFAULT_WORKSPACE_SET: unknown = JSON.parse(
  `{
  "schema_version": 1,
  "active_workspace_id": "default",
  "workspaces": [
    {
      "schema_version": 3,
      "workspace_id": "default",
      "name": "My workspace",
      "layout": "1",
      "sync": {
        "crosshair": true,
        "instrument": false,
        "timeframe": false,
        "viewport": false
      },
      "active_chart_id": "chart-1",
      "charts": [
        {
          "chart_id": "chart-1",
          "instrument_id": "binance:perp:BTCUSDT",
          "timeframe": "5m",
          "chart_type": "candles",
          "price_scale": "linear",
          "show_volume": true,
          "studies": [
            {
              "study_id": "builtin:ema",
              "script_id": "builtin:ema",
              "version": 0,
              "kind": "indicator",
              "name": "EMA",
              "visible": true,
              "inputs": {},
              "colors": {},
              "style": {
                "plots": {},
                "levels": {},
                "fills": {},
                "precision": null,
                "scale_labels": true,
                "status_values": true,
                "status_inputs": true,
                "intervals": null
              }
            },
            {
              "study_id": "builtin:volume_delta",
              "script_id": "builtin:volume_delta",
              "version": 0,
              "kind": "indicator",
              "name": "Delta %",
              "visible": true,
              "inputs": {},
              "colors": {},
              "style": {
                "plots": {},
                "levels": {},
                "fills": {},
                "precision": null,
                "scale_labels": true,
                "status_values": true,
                "status_inputs": true,
                "intervals": null
              }
            },
            {
              "study_id": "builtin:pivot_points",
              "script_id": "builtin:pivot_points",
              "version": 0,
              "kind": "indicator",
              "name": "Pivots",
              "visible": true,
              "inputs": {},
              "colors": {},
              "style": {
                "plots": {},
                "levels": {},
                "fills": {},
                "precision": null,
                "scale_labels": true,
                "status_values": true,
                "status_inputs": true,
                "intervals": null
              }
            }
          ],
          "link_group": null,
          "feed_mode": "AUTO",
          "visible_range": null
        }
      ],
      "favorites": {
        "timeframes": [
          "5m",
          "15m",
          "1h",
          "4h",
          "1d"
        ],
        "instruments": []
      },
      "panels": {},
      "updated_at_ms": 1797239326852
    }
  ],
  "updated_at_ms": 1797239326852
}`
);

/** The fullstack test object: resets the engine workspace set per test. */
export const test = base.extend<{cleanWorkspace: undefined}>({
  cleanWorkspace: [
    async ({request}, use) => {
      const response = await request.put(
        `${API.NEXT_PUBLIC_MARKET_API_URL}/v1/terminal/workspaces`,
        {
          headers: {Authorization: `Bearer ${TOKEN}`},
          data: {workspace_set: DEFAULT_WORKSPACE_SET},
        }
      );
      if (!response.ok()) {
        throw new Error(
          `workspace reset failed: ${response.status()} ${(await response.text()).slice(0, 200)}`
        );
      }
      await use(undefined);
    },
    {auto: true},
  ],
});

/**
 * Pane title of the DEMO venue BTC contract: its id until the instrument
 * metadata arrives, then the engine's display symbol.
 */
const DEMO_BTC = /^(BTCUSD|BTC-USD DEMO)$/;

/**
 * Loads the terminal and switches the active chart to the DEMO venue BTC
 * instrument served by the backend (the test backend enables only `mock`).
 * @param page Playwright page.
 */
export async function loadOnDemoVenue(page: Page): Promise<void> {
  await loadTerminal(page);
  const symbol = page
    .getByTestId('chart-pane-chart-1')
    .locator('.pane__symbol');
  // Search results can re-render while they load, so a click may land on a
  // list that is being replaced: retry the pick until the chart switches.
  await expect(async () => {
    if (DEMO_BTC.test((await symbol.textContent()) ?? '')) return;
    if (!(await page.getByLabel('Search instruments').isVisible())) {
      await page.getByTestId('instrument-selector').click();
    }
    await page.getByLabel('Search instruments').fill('BTC');
    await page
      .getByRole('option', {name: /BTCUSD/})
      .first()
      .click({timeout: 5_000});
    await expect(symbol).toHaveText(DEMO_BTC, {timeout: 5_000});
  }).toPass({timeout: 45_000});
  await expect(page.getByText('Loading candles…')).toHaveCount(0);
}

export {expect};
