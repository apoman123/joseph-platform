/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview End-to-end (DEMO): the generic SMA cross sample strategy
 * added to the chart drives the Strategy Report. Every TradingView tab
 * opens, the header run controls rerun the strategy, a changed Strategy
 * Property reruns it and survives a reload, the trades export as CSV,
 * the whole report exports as XLSX and a trade shows its bar on the
 * chart.
 */

import {readFile} from 'node:fs/promises';
import {expect, test, type Page} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

/** The DEMO sample strategy. */
const SAMPLE = 'builtin:sma-cross-sample';

/**
 * Adds the sample strategy to the active chart from the Strategy panel and
 * waits for its report.
 * @param page Playwright page.
 * @return Promise resolving when the report's key stats show.
 */
async function addSample(page: Page): Promise<void> {
  await openPanel(page, 'Strategy');
  await page
    .getByRole('combobox', {name: 'Strategy script'})
    .selectOption(SAMPLE);
  await page.getByRole('tab', {name: 'Backtest', exact: true}).click();
  await page.getByRole('button', {name: 'Add to chart'}).click();
  await expect(page.getByTestId(`legend-${SAMPLE}`)).toBeVisible();
  await openPanel(page, 'Strategy Report');
  await expect(page.getByTestId('report-key-stats')).toBeVisible({
    timeout: 20_000,
  });
}

test('the Strategy Report follows a strategy on the chart', async ({page}) => {
  await loadTerminal(page);
  await addSample(page);
  const report = page.getByTestId('strategy-report');
  await expect(report.getByText(/DEMO report/)).toBeVisible();
  await expect(report.getByTestId('report-key-stats')).toBeVisible();
  await expect(report.getByTestId('equity-chart')).toBeVisible();

  // Every tab.
  await report.getByRole('tab', {name: 'Benchmarking', exact: true}).click();
  await expect(
    report.getByRole('table', {name: 'Benchmarking'}).getByText('Net profit')
  ).toBeVisible();
  await report.getByRole('tab', {name: 'Risk-adjusted', exact: true}).click();
  await expect(
    report.getByRole('table', {name: 'Risk-adjusted performance'})
  ).toBeVisible();
  await report.getByRole('tab', {name: 'Trades', exact: true}).click();
  await expect(
    report.getByRole('table', {name: 'List of trades'})
  ).toBeVisible();
  await report.getByRole('tab', {name: 'Properties', exact: true}).click();
  const properties = report.getByTestId('report-properties');
  await expect(properties).toContainText('10,000.00');

  // The header run controls rerun the strategy.
  await report.getByRole('tab', {name: 'Metrics', exact: true}).click();
  await report.getByRole('checkbox', {name: 'Deep backtest'}).check();
  await expect(report.getByTestId('report-status')).toContainText(
    'Recalculating'
  );

  // Export the trades.
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    report.getByRole('button', {name: 'Export trades CSV'}).click(),
  ]);
  expect(download.suggestedFilename()).toMatch(/trades\.csv$/);
  const path = await download.path();
  const csv = await readFile(path, 'utf8');
  expect(csv.split('\n')[0]).toBe(
    'Trade #,Type,Signal,Date/Time,Price,Contracts,Profit,Profit %,Cum. Profit,Cum. Profit %,Run-up,Run-up %,Drawdown,Drawdown %'
  );
  expect(csv).toMatch(/\n1,Entry (long|short),(Long|Short),/);

  // The whole report exports as XLSX (a ZIP of stored parts).
  const [xlsxDownload] = await Promise.all([
    page.waitForEvent('download'),
    report.getByRole('button', {name: 'Export report XLSX'}).click(),
  ]);
  expect(xlsxDownload.suggestedFilename()).toMatch(/report\.xlsx$/);
  const xlsxPath = await xlsxDownload.path();
  const xlsx = await readFile(xlsxPath);
  expect([...xlsx.subarray(0, 4)]).toEqual([0x50, 0x4b, 0x03, 0x04]);

  // A trade shows its bar on the chart. The trade rows and their Show
  // trade buttons live in the Trades tab, which the run controls above
  // left on Metrics.
  await report.getByRole('tab', {name: 'Trades', exact: true}).click();
  await report
    .getByRole('button', {name: 'Show trade 1 entry on the chart'})
    .click();
  await expect(report.getByTestId('report-status')).toContainText(
    'Showing the bar of'
  );

  // Change a property: the strategy reruns with it.
  await report.getByRole('button', {name: /Strategy properties/}).click();
  const dialog = page.getByRole('dialog', {name: /properties/});
  const capital = dialog.getByRole('spinbutton', {name: 'Initial capital'});
  await expect(capital).toHaveValue('10000');
  await capital.fill('5000');
  await dialog
    .getByRole('combobox', {name: 'Commission type'})
    .selectOption('cash_per_order');
  await dialog.getByRole('button', {name: 'OK'}).click();
  await expect(dialog).toBeHidden();
  await report.getByRole('tab', {name: 'Properties', exact: true}).click();
  await expect(properties).toContainText('5,000.00', {timeout: 20_000});
  await expect(properties).toContainText('per order');

  // The properties are saved with the study in the workspace.
  await page.reload();
  const tab = page.getByRole('tab', {name: 'Strategy Report', exact: true});
  await expect(tab).toBeVisible();
  await tab.click();
  await report.getByRole('tab', {name: 'Properties', exact: true}).click();
  await expect(properties).toContainText('5,000.00', {timeout: 20_000});
  await report.getByRole('button', {name: /Strategy properties/}).click();
  await expect(
    page
      .getByRole('dialog', {name: /properties/})
      .getByRole('spinbutton', {name: 'Initial capital'})
  ).toHaveValue('5000');
});

test('the equity chart zooms and shows range statistics', async ({page}) => {
  await loadTerminal(page);
  await addSample(page);
  const chart = page.getByTestId('equity-svg');
  await chart.scrollIntoViewIfNeeded();
  const box = await chart.boundingBox();
  if (!box) throw new Error('the equity chart has no box');
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + box.width * 0.2, y);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.6, y, {steps: 5});
  await page.mouse.up();
  await expect(page.getByTestId('equity-range-stats')).toContainText(
    'Trades closed'
  );
  await page.getByRole('button', {name: 'Reset zoom'}).click();
  await expect(page.getByTestId('equity-range-stats')).toHaveCount(0);
  await page
    .getByRole('group', {name: 'Equity unit'})
    .getByRole('button', {name: 'Percent'})
    .click();
  await page.getByLabel('Log scale').check();
  // A click on the chart shows that bar on the price chart.
  await chart.click({position: {x: box.width / 2, y: box.height / 2}});
  await expect(page.getByTestId('report-status')).toContainText(
    'Showing the bar of'
  );
});
