/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests in DEMO mode for the price-scale suite (modes,
 * auto, invert, placement, labels), the chart settings dialog (change,
 * apply to all, reload, reset), the time zone picker and the chart, scale
 * and legend menus. The chart canvas reports the price scale the chart
 * library really uses through its `data-scale-*` attributes.
 */

import {expect, test, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';

/**
 * Right-clicks the first chart's price scale (its right edge).
 * @param page Page.
 * @throws `Error` when the chart canvas is not visible.
 */
async function openScaleMenu(page: Page): Promise<void> {
  const box = await firstCanvas(page).boundingBox();
  if (!box) throw new Error('no chart');
  await page.mouse.click(box.x + box.width - 20, box.y + box.height * 0.4, {
    button: 'right',
  });
  await expect(page.getByTestId('scale-menu')).toBeVisible();
}

/**
 * Right-clicks the middle of the first chart.
 * @param page Page.
 * @throws `Error` when the chart canvas is not visible.
 */
async function openChartMenu(page: Page): Promise<void> {
  const box = await firstCanvas(page).boundingBox();
  if (!box) throw new Error('no chart');
  await page.mouse.click(box.x + box.width * 0.4, box.y + box.height * 0.4, {
    button: 'right',
  });
  await expect(page.getByTestId('chart-menu')).toBeVisible();
}

/**
 * Reloads the terminal without clearing its storage.
 * @param page Page.
 */
async function reload(page: Page): Promise<void> {
  // Workspace writes are debounced by 400 ms.
  await page.waitForTimeout(700);
  await page.reload();
  await openTerminal(page, {clear: false});
}

test('price scale modes, auto, invert and placement persist', async ({
  page,
}) => {
  await openTerminal(page);
  const canvas = firstCanvas(page);
  await expect(canvas).toHaveAttribute('data-scale-mode', 'linear');
  await expect(canvas).toHaveAttribute('data-scale-auto', 'true');

  await page.getByTestId('scale-btn-percent').click();
  await expect(canvas).toHaveAttribute('data-scale-mode', 'percent');
  // Percent and indexed scales always fit the data.
  await expect(page.getByTestId('scale-btn-auto')).toBeDisabled();
  await page.locator('#price-scale').selectOption('indexed');
  await expect(canvas).toHaveAttribute('data-scale-mode', 'indexed');
  await page.getByTestId('scale-btn-log').click();
  await expect(canvas).toHaveAttribute('data-scale-mode', 'log');

  await page.getByTestId('scale-btn-auto').click();
  await expect(page.getByTestId('scale-btn-auto')).toHaveAttribute(
    'aria-pressed',
    'false'
  );
  await expect(canvas).toHaveAttribute('data-scale-auto', 'false');

  await openScaleMenu(page);
  await page.getByTestId('scale-menu-invert').click();
  await expect(canvas).toHaveAttribute('data-scale-invert', 'true');
  await openScaleMenu(page);
  await page.getByTestId('scale-menu-label-high_low').click();
  await openScaleMenu(page);
  await expect(page.getByTestId('scale-menu-label-high_low')).toHaveAttribute(
    'aria-checked',
    'true'
  );
  await page.getByTestId('scale-menu-move').click();
  await expect(canvas).toHaveAttribute('data-scale-side', 'left');

  await reload(page);
  const after = firstCanvas(page);
  await expect(after).toHaveAttribute('data-scale-mode', 'log');
  await expect(after).toHaveAttribute('data-scale-invert', 'true');
  await expect(after).toHaveAttribute('data-scale-auto', 'false');
  await expect(after).toHaveAttribute('data-scale-side', 'left');

  // Alt U turns auto scale back on and saves it.
  await firstCanvas(page).click();
  await page.keyboard.press('Alt+u');
  await expect(after).toHaveAttribute('data-scale-auto', 'true');
  await page.screenshot({path: 'test-results/price-scale-suite.png'});
});

test('chart settings dialog changes, applies to all, reloads and resets', async ({
  page,
}) => {
  await openTerminal(page);
  const pane = page.getByTestId('chart-pane-chart-1');
  await expect(pane.getByTestId('bar-volume')).toBeVisible();

  await page.getByTestId('chart-settings-open').click();
  const dialog = page.getByTestId('chart-settings');
  await expect(dialog).toBeVisible();
  await dialog.getByTestId('chart-settings-tab-status').click();
  await dialog.getByTestId('chart-setting-status-volume').uncheck();
  // The chart previews the change at once.
  await expect(pane.getByTestId('bar-volume')).toHaveCount(0);
  await dialog.getByTestId('chart-settings-tab-scales').click();
  await dialog.getByTestId('chart-setting-invert').check();
  await expect(firstCanvas(page)).toHaveAttribute('data-scale-invert', 'true');
  await dialog.getByTestId('chart-settings-tab-canvas').click();
  await dialog.getByTestId('chart-setting-background').selectOption('gradient');
  await dialog.getByTestId('chart-settings-tab-symbol').click();
  await dialog.getByTestId('chart-setting-precision').selectOption('4');
  await page.screenshot({path: 'test-results/chart-settings-dialog.png'});
  await dialog.getByTestId('chart-settings-ok').click();
  await expect(dialog).toHaveCount(0);

  // Cancel restores what the dialog opened with.
  await page.getByTestId('chart-settings-open').click();
  await dialog.getByTestId('chart-settings-tab-status').click();
  await dialog.getByTestId('chart-setting-status-ohlc').uncheck();
  await expect(pane.getByTestId('status-line')).not.toContainText('O');
  await dialog.getByTestId('chart-settings-cancel').click();
  await expect(pane.getByTestId('status-line')).toContainText('O');

  // Apply to all charts: a second chart gets the same settings.
  await page.getByTestId('layout-menu').click();
  await page.getByTestId('layout-2h').click();
  const second = page.getByTestId('chart-pane-chart-2');
  await expect(second.locator('canvas').first()).toBeVisible();
  await page.getByTestId('chart-settings-open').click();
  await dialog.getByTestId('chart-settings-apply-all').click();
  await dialog.getByTestId('chart-settings-ok').click();
  await expect(second.getByTestId('bar-volume')).toHaveCount(0);
  await expect(second.getByTestId('chart-canvas')).toHaveAttribute(
    'data-scale-invert',
    'true'
  );

  await reload(page);
  await expect(
    page.getByTestId('chart-pane-chart-1').getByTestId('bar-volume')
  ).toHaveCount(0);
  await expect(firstCanvas(page)).toHaveAttribute('data-scale-invert', 'true');

  // Reset to the factory defaults brings everything back.
  await page.getByTestId('chart-pane-chart-1').click({position: {x: 5, y: 5}});
  await page.getByTestId('chart-settings-open').click();
  await dialog.getByTestId('chart-settings-template').selectOption('factory');
  await dialog.getByTestId('chart-settings-ok').click();
  // Narrow panes hide the volume with CSS; it is rendered again.
  await expect(
    page.getByTestId('chart-pane-chart-1').getByTestId('bar-volume')
  ).toHaveCount(1);
  await expect(firstCanvas(page)).toHaveAttribute('data-scale-invert', 'false');
});

test('the clock picks the chart time zone', async ({page}) => {
  await openTerminal(page);
  const clock = page.getByTestId('clock');
  await expect(clock).toContainText('UTC');
  await clock.click();
  await page.getByTestId('time-zone-Asia/Tokyo').click();
  await expect(clock).toContainText('Tokyo');
  await expect(firstCanvas(page)).toHaveAttribute(
    'data-label-zone',
    'Asia/Tokyo'
  );
  // Chart settings show the same zone.
  await page.getByTestId('chart-settings-open').click();
  await expect(page.getByTestId('chart-setting-time-zone')).toHaveValue(
    'Asia/Tokyo'
  );
  await page.getByTestId('chart-setting-time-zone').selectOption('UTC');
  await page.getByTestId('chart-settings-ok').click();
  await expect(clock).toContainText('UTC');
  await expect(firstCanvas(page)).toHaveAttribute('data-label-zone', 'UTC');
});

test('chart, legend and object tree menus', async ({page}) => {
  await openTerminal(page);
  const pane = page.getByTestId('chart-pane-chart-1');
  const legend = pane.getByTestId('study-legend');
  await expect(legend.getByTestId('legend-builtin:ema')).toBeVisible();

  // Chart menu → Settings opens the dialog.
  await openChartMenu(page);
  await page.getByTestId('chart-menu-settings').click();
  await expect(page.getByTestId('chart-settings')).toBeVisible();
  await page.getByTestId('chart-settings-cancel').click();

  // The legend folds and unfolds.
  await legend.getByTestId('legend-collapse').click();
  await expect(legend.getByTestId('legend-builtin:ema')).toHaveCount(0);
  await legend.getByTestId('legend-collapse').click();
  await expect(legend.getByTestId('legend-builtin:ema')).toBeVisible();

  // A legend row menu moves the study and opens the object tree.
  await legend.getByTestId('legend-more-builtin:ema').click();
  await page.getByRole('menuitem', {name: 'Move down'}).click();
  await expect(
    legend.locator('[data-testid^="legend-builtin"]').first()
  ).toHaveAttribute('data-testid', 'legend-builtin:volume_delta');
  await legend.getByTestId('legend-more-builtin:ema').click();
  await page.getByRole('menuitem', {name: 'Object tree'}).click();
  const tree = page.getByTestId('object-tree');
  await expect(tree).toBeVisible();
  await expect(tree.getByTestId('tree-study-builtin:ema')).toBeVisible();
  await tree
    .getByRole('button', {name: /^Hide /})
    .first()
    .click();

  // Remove indicators asks once before removing them all.
  await openChartMenu(page);
  const remove = page.getByTestId('chart-menu-remove-indicators');
  await remove.click();
  await expect(remove).toContainText('Press again');
  await remove.click();
  await expect(legend.locator('[data-testid^="legend-builtin"]')).toHaveCount(
    0
  );

  // The price-scale menu opens its settings on the Scales tab.
  await openScaleMenu(page);
  await page.getByTestId('scale-menu-settings').click();
  await expect(page.getByTestId('chart-settings-tab-scales')).toHaveAttribute(
    'aria-selected',
    'true'
  );
  await page.getByTestId('chart-settings-cancel').click();
});

test('a synced crosshair shows its price only on charts of the same symbol', async ({
  page,
}) => {
  await openTerminal(page);
  await page.getByTestId('layout-menu').click();
  await page.getByTestId('layout-2h').click();
  await page.keyboard.press('Escape');
  const second = page.getByTestId('chart-pane-chart-2');
  await expect(second.locator('canvas').first()).toBeVisible();
  const hover = async () => {
    const box = await firstCanvas(page).boundingBox();
    if (!box) throw new Error('no chart');
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.4);
    await page.mouse.move(box.x + box.width * 0.55, box.y + box.height * 0.45);
  };
  // Same symbol: the price line follows.
  await hover();
  await expect(second.getByTestId('chart-canvas')).toHaveAttribute(
    'data-crosshair-price',
    'shown'
  );
  // Another symbol: the time line only (TradingView, OpenTern A-66).
  await second.click({position: {x: 5, y: 5}});
  await page.getByTestId('instrument-selector').click();
  await page.getByRole('option', {name: /ETHUSD/}).click();
  await expect(page.getByText('Loading candles…')).toHaveCount(0);
  await hover();
  await expect(second.getByTestId('chart-canvas')).toHaveAttribute(
    'data-crosshair-price',
    'hidden'
  );
});
