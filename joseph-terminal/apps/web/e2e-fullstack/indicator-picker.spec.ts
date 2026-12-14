/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The engine's built-in indicator catalogue in the browser:
 * the picker lists the Rust built-ins by section with search, an added
 * built-in runs on the Python Market engine and draws on the chart, and a
 * study saved under a retired id moves onto the built-in that replaced it.
 * The Market engine needs its `rust` extension (`uv sync --extra rust`).
 */

import {expect, type Page} from '@playwright/test';
import {test} from './fixtures';

/** Display symbol of the DEMO venue's BTC perpetual. */
const DEMO_BTC = /^(BTCUSD|BTC-USD DEMO)$/;

/**
 * Opens the terminal on a fresh workspace and moves the chart to the DEMO
 * venue's BTC perpetual, the only venue the test engine enables.
 * @param page Browser page.
 */
async function openFresh(page: Page): Promise<void> {
  await page.addInitScript(() => {
    if (!sessionStorage.getItem('e2e-cleared')) {
      localStorage.clear();
      sessionStorage.setItem('e2e-cleared', 'yes');
    }
  });
  await page.goto('/');
  await page.locator('.terminal[data-ready="true"]').waitFor();
  const symbol = page
    .getByTestId('chart-pane-chart-1')
    .locator('.pane__symbol');
  // Search results can re-render while they load: retry the pick until the
  // chart switches.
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

/**
 * Lists the script ids of the first chart's studies in the autosaved
 * workspace.
 * @param page Browser page.
 * @return Study id to script id.
 */
async function savedScripts(page: Page): Promise<Record<string, string>> {
  return page.evaluate(() => {
    const raw = localStorage.getItem('joseph.workspace.v1.default');
    if (!raw) return {};
    const doc = JSON.parse(raw) as {
      charts: Array<{studies: Array<{study_id: string; script_id: string}>}>;
    };
    return Object.fromEntries(
      (doc.charts[0]?.studies ?? []).map(study => [
        study.study_id,
        study.script_id,
      ])
    );
  });
}

test('finds a Rust built-in by search, adds it and draws it', async ({
  page,
}) => {
  await openFresh(page);
  await page.getByTestId('indicators-menu').click();
  const library = page.getByRole('dialog', {name: 'Indicators'});
  await expect(library).toBeVisible();
  // The catalogue lists the built-ins by OpenTern's sections.
  const sections = library.getByLabel('Indicator category');
  await expect(sections.locator('option')).toHaveText([
    'All categories',
    'Moving averages',
    'Bands and channels',
    'Trend',
    'Oscillators',
    'Volatility',
    'Volume',
  ]);
  await expect(
    library.locator('[data-testid^="add-study-builtin:"]')
  ).not.toHaveCount(0);
  expect(
    await library.locator('[data-testid^="add-study-builtin:"]').count()
  ).toBeGreaterThanOrEqual(100);
  await library.getByPlaceholder(/Search indicators/).fill('supertrend');
  await expect(
    library.getByRole('heading', {name: 'Trend', exact: true})
  ).toBeVisible();
  const add = library.getByTestId('add-study-builtin:supertrend');
  await expect(add).toBeVisible();
  await expect(library.getByTestId('add-study-builtin:sma')).toHaveCount(0);
  await add.click();
  await library
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  const row = page.getByTestId('legend-builtin:supertrend');
  await expect(row).toBeVisible();
  // The engine ran it: the status line shows its values, and no error.
  await expect(
    row.locator('[data-testid^="legend-value-builtin:supertrend-"]', {
      hasText: /\d/,
    })
  ).not.toHaveCount(0, {timeout: 30_000});
  await expect(
    page.getByRole('alert').filter({hasText: 'Supertrend'})
  ).toHaveCount(0);
  await expect
    .poll(() => savedScripts(page))
    .toMatchObject({
      'builtin:supertrend': 'builtin:supertrend',
    });
});

test('moves a study saved under a retired id onto its replacement', async ({
  page,
}) => {
  await openFresh(page);
  // The default chart carries builtin:pivot_points, which the engine
  // aliases to the OpenTern built-in builtin:pivots_std.
  await expect
    .poll(() => savedScripts(page))
    .toMatchObject({
      'builtin:pivot_points': 'builtin:pivots_std',
    });
  await expect(page.getByTestId('legend-builtin:pivot_points')).toContainText(
    'Pivots'
  );
});
