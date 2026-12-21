/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests in DEMO mode for the Strategy Lab's
 * walk-forward validation: the fold and train-share controls refuse
 * out-of-range values before any request, and the run itself refuses
 * honestly — DEMO has no engine to split the history into folds, and it
 * never simulates them. The engine-backed run is covered by the
 * fullstack suite.
 */

import {expect, test} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

test('walk-forward checks its bounds and refuses honestly in DEMO', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Strategy');
  await page
    .getByRole('combobox', {name: 'Strategy script'})
    .selectOption('builtin:ema-trend-long');
  await page.getByRole('tab', {name: 'Backtest', exact: true}).click();

  const section = page.getByTestId('walk-forward');
  await expect(section).toBeVisible();
  await expect(section.getByText('Walk-forward validation')).toBeVisible();
  // The controls start on TradingMCP's defaults.
  await expect(page.getByLabel('Walk-forward folds')).toHaveValue('3');
  await expect(page.getByLabel('Walk-forward train share')).toHaveValue('0.7');

  // The fold count must be a whole number between 2 and 10.
  await page.getByLabel('Walk-forward folds').fill('1');
  await section.getByRole('button', {name: 'Run walk-forward'}).click();
  await expect(
    section.getByText(/whole number between 2 and 10/)
  ).toBeVisible();
  await expect(page.getByTestId('walk-forward-report')).toHaveCount(0);

  // The train share must stay between 0.5 and 0.9.
  await page.getByLabel('Walk-forward folds').fill('3');
  await page.getByLabel('Walk-forward train share').fill('0.3');
  await section.getByRole('button', {name: 'Run walk-forward'}).click();
  await expect(
    section.getByText(/train share must be between 0.5 and 0.9/)
  ).toBeVisible();
  await expect(page.getByTestId('walk-forward-report')).toHaveCount(0);

  // Within bounds, the run reaches the client — which refuses honestly:
  // DEMO does not simulate the folds.
  await page.getByLabel('Walk-forward train share').fill('0.7');
  await section.getByRole('button', {name: 'Run walk-forward'}).click();
  await expect(
    section.getByText(
      /Walk-forward validation of builtin:ema-trend-long runs on the market engine/
    )
  ).toBeVisible();
  await expect(
    section.getByText(/DEMO mode does not simulate the folds/)
  ).toBeVisible();
  await expect(page.getByTestId('walk-forward-report')).toHaveCount(0);
  await page.screenshot({path: 'test-results/walk-forward-demo.png'});
});
