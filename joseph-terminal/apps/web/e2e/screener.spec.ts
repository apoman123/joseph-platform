/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview End-to-end: the screener on the DEMO provider. A screen
 * with a performance column, an RSI column with a crossed-above filter
 * and a Pine Screener column is run, sorted, filtered, saved, reloaded
 * and loaded again; the Pine Screener mode turns a saved Pine indicator's
 * plots and conditions into columns.
 */

import {expect, test, type Page} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

/**
 * Runs the screen and waits for it to finish.
 * @param page Playwright page.
 * @return Resolves once the progress line says complete.
 */
async function scan(page: Page): Promise<void> {
  await page.getByTestId('screener-run').click();
  await expect(page.getByTestId('screener-progress')).toContainText(
    'complete',
    {timeout: 30_000}
  );
}

/**
 * Adds a value column through the search picker.
 * @param page Playwright page.
 * @param query Search text.
 * @param scriptId Script to pick.
 * @return Resolves once the column is added.
 */
async function addColumn(
  page: Page,
  query: string,
  scriptId: string
): Promise<void> {
  await page.getByTestId('screener-add-column').click();
  await page.getByTestId('screener-column-search').fill(query);
  await page.getByTestId(`screener-source-${scriptId}`).click();
}

/**
 * Reads the numbers of one column, top to bottom.
 * @param page Playwright page.
 * @param column Column id.
 * @return Values; NaN where a cell is empty.
 */
async function columnValues(page: Page, column: string): Promise<number[]> {
  const texts = await page
    .getByRole('table', {name: 'Screener results'})
    .locator(`tbody td[data-column="${column}"]`)
    .allTextContents();
  return texts.map(text => Number(text.replace(/[+%,]/g, '')));
}

test('builds, sorts, filters, saves and reloads a screen', async ({page}) => {
  await loadTerminal(page);
  await openPanel(page, 'Screener');
  await addColumn(page, 'relative strength', 'builtin:rsi');
  await page.getByLabel('Column 1 timeframe').selectOption('1h');
  await addColumn(page, 'rsi screen', 'demo-rsi-screen');
  await page.getByLabel('Column 2 timeframe').selectOption('1h');
  await page.getByLabel('Column 2 output').selectOption('plot:RSI MA');
  await page.getByTestId('screener-add-filter').click();
  await page
    .getByLabel('Filter 1 column')
    .selectOption('relative_strength_index');
  await page.getByLabel('Filter 1 operator').selectOption('crossed_above');
  await page.getByLabel('Filter 1 value').fill('50');
  await page.getByLabel('Filter 1 within bars').fill('20');
  await scan(page);
  // Every scanned instrument is a row or filtered out by the cross.
  const progress = await page.getByTestId('screener-progress').textContent();
  const [, scanned, rows, out] =
    /(\d+)\/\d+ scanned.* (\d+) rows · (\d+) filtered out/.exec(
      progress ?? ''
    ) ?? [];
  expect(Number(rows) + Number(out)).toBe(Number(scanned));
  expect(Number(scanned)).toBeGreaterThan(3);

  // RSI above zero keeps the instruments with an RSI; sort by performance.
  await page.getByLabel('Filter 1 operator').selectOption('above');
  await page.getByLabel('Filter 1 value').fill('0');
  await scan(page);
  const listed = page
    .getByRole('table', {name: 'Screener results'})
    .locator('tbody tr[data-testid^="screener-row-"]');
  await expect(listed.first()).toBeVisible();
  expect(await listed.count()).toBeGreaterThan(1);
  await page.getByTestId('screener-sort-perf_1m').click();
  await expect(
    page.getByTestId('screener-sort-perf_1m').locator('xpath=..')
  ).toHaveAttribute('aria-sort', 'descending');
  const perf = await columnValues(page, 'perf_1m');
  expect(perf).toEqual([...perf].sort((a, b) => b - a));
  await expect(page.getByTestId('screener-sort-rsi_screen')).toContainText(
    'RSI MA'
  );
  // Hide the volume column.
  await page.getByTestId('screener-columns-menu').click();
  await page.getByTestId('screener-show-volume').uncheck();
  await expect(page.getByTestId('screener-sort-volume')).toHaveCount(0);

  await page.getByTestId('screener-setup-name').fill('RSI momentum');
  await page.getByTestId('screener-setup-save-as').click();
  await expect(page.getByText('Saved “RSI momentum”')).toBeVisible();

  await page.reload();
  await openPanel(page, 'Screener');
  const saved = page.getByTestId('screener-setup');
  await expect(saved.locator('option', {hasText: 'RSI momentum'})).toHaveCount(
    1
  );
  await saved.selectOption({label: 'RSI momentum'});
  await expect(
    page.getByTestId('screener-column-relative_strength_index')
  ).toBeVisible();
  await expect(page.getByLabel('Column 2 output')).toHaveValue('plot:RSI MA');
  await expect(page.getByLabel('Filter 1 operator')).toHaveValue('above');
  await scan(page);
  await expect(
    page.getByTestId('screener-sort-perf_1m').locator('xpath=..')
  ).toHaveAttribute('aria-sort', 'descending');
  await expect(page.getByTestId('screener-sort-volume')).toHaveCount(0);
});

test('the Pine Screener turns plots and conditions into columns', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Screener');
  await page.getByTestId('screener-mode-pine').click();
  await page
    .getByTestId('screener-pine-script')
    .selectOption('demo-rsi-screen');
  await expect(page.getByTestId('screener-pine-columns')).toContainText(
    'RSI, RSI MA, RSI crosses above 50'
  );
  await page.getByLabel('Pine timeframe').selectOption('1h');
  await page.getByTestId('screener-add-filter').click();
  await page.getByLabel('Filter 1 column').selectOption('rsi');
  await page.getByLabel('Filter 1 operator').selectOption('between');
  await page.getByLabel('Filter 1 value').fill('0');
  await page.getByLabel('Filter 1 upper value').fill('100');
  await scan(page);
  for (const id of ['rsi', 'rsi_ma', 'rsi_crosses_above_50']) {
    await expect(page.getByTestId(`screener-sort-${id}`)).toBeVisible();
  }
  const fired = await columnValues(page, 'rsi_crosses_above_50');
  expect(fired.every(value => value === 0 || value === 1)).toBe(true);
});
