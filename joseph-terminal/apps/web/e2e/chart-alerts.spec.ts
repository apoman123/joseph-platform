/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview End-to-end: alerts and trading on the chart (DEMO mode).
 * Alt+A creates a price alert at the pointer, its line drags to move the
 * alert and Ctrl+Z undoes the move, a fired alert pops up and rings, an
 * alert is created from an indicator's plot, and the × on order and
 * position tags cancels the order and closes the position.
 */

import {expect, test, type Locator, type Page} from '@playwright/test';
import {firstCanvas, hoverChart, openTerminal} from './support';
import {openPanel, previewOrder, ticket} from './trading-helpers';

/**
 * Returns the tag of the first alert line.
 * @param page Page.
 * @return Locator.
 */
function alertTag(page: Page): Locator {
  return page.locator(
    '[data-testid="chart-price-tag"][data-layer-id="alerts:price"]'
  );
}

/**
 * Creates a price alert with Alt+A at a point of the chart.
 * @param page Page.
 * @return The alert's level as the dialog prefilled it.
 */
async function createWithAltA(page: Page): Promise<string> {
  await hoverChart(page, 0.45, 0.45);
  await page.keyboard.press('Alt+A');
  const dialog = page.getByRole('dialog', {name: 'Create alert'});
  await expect(dialog).toBeVisible();
  await expect(dialog.getByTestId('alert-type')).toHaveValue('price');
  const level = await dialog.getByTestId('alert-price-value').inputValue();
  expect(level).toMatch(/^\d+(\.\d+)?$/);
  await dialog.getByTestId('alert-save').click();
  await expect(dialog).toBeHidden();
  await expect(alertTag(page)).toBeVisible();
  return level;
}

/**
 * Reads the last price as a new alert's dialog prefills it (the top-bar
 * button with the pointer off the chart), then cancels the dialog.
 * @param page Page.
 * @return Last price.
 */
async function lastPrice(page: Page): Promise<number> {
  await page.mouse.move(5, 5);
  await page.getByTestId('topbar-alert').click();
  const dialog = page.getByRole('dialog', {name: 'Create alert'});
  const value = Number(
    await dialog.getByTestId('alert-price-value').inputValue()
  );
  await dialog.getByRole('button', {name: 'Cancel'}).click();
  return value;
}

test('Alt+A creates a price alert with a line and a tag', async ({page}) => {
  await openTerminal(page);
  const level = await createWithAltA(page);
  await expect(alertTag(page)).toContainText('Alert: Price crossing');
  await openPanel(page, 'Alerts');
  await page.getByRole('tab', {name: 'Alert manager', exact: true}).click();
  await expect(
    page.getByRole('table', {name: 'Alert jobs'}).locator('tbody tr')
  ).toContainText(`Price crossing ${level}`);
});

test('the "+" beside the price scale creates an alert at its price', async ({
  page,
}) => {
  await openTerminal(page);
  await hoverChart(page, 0.5, 0.3);
  const plus = page.getByTestId('price-scale-plus');
  await expect(plus).toBeVisible();
  await expect(plus).toHaveAccessibleName(/^Add alert at [\d,.]+$/);
  await plus.click();
  const dialog = page.getByRole('dialog', {name: 'Create alert'});
  await expect(dialog.getByTestId('alert-price-value')).toHaveValue(
    /^\d+(\.\d+)?$/
  );
  await dialog.getByTestId('alert-save').click();
  await expect(alertTag(page)).toBeVisible();
});

test('dragging an alert line moves the alert, and Ctrl+Z undoes it', async ({
  page,
}) => {
  await openTerminal(page);
  const level = await createWithAltA(page);
  const tag = alertTag(page);
  const before = await tag.boundingBox();
  if (!before) throw new Error('alert tag not visible');
  await page.mouse.move(before.x + 10, before.y + before.height / 2);
  await page.mouse.down();
  await page.mouse.move(before.x + 10, before.y + 40, {steps: 4});
  await page.mouse.move(before.x + 10, before.y + 80, {steps: 4});
  await page.mouse.up();
  const notice = page.getByTestId('alert-move-notice');
  await expect(notice).toContainText('Alert moved to');
  const moved = (await notice.textContent())?.match(/to ([\d.]+)/)?.[1];
  expect(Number(moved)).toBeLessThan(Number(level));
  await expect
    .poll(async () => (await tag.boundingBox())?.y ?? 0)
    .toBeGreaterThan(before.y + 40);
  await page.keyboard.press('Control+z');
  await expect(notice).toContainText(`Undid alert move: ${level}`);
  await expect
    .poll(async () => Math.abs(((await tag.boundingBox())?.y ?? 0) - before.y))
    .toBeLessThan(3);
  await openPanel(page, 'Alerts');
  await page.getByRole('tab', {name: 'Alert manager', exact: true}).click();
  await expect(
    page.getByRole('table', {name: 'Alert jobs'}).locator('tbody tr')
  ).toContainText(`Price crossing ${level}`);
});

test('a fired alert pops up at the top right and rings until stopped', async ({
  page,
}) => {
  await openTerminal(page);
  await createWithAltA(page);
  await openPanel(page, 'Alerts');
  await page.getByRole('tab', {name: 'Alert manager', exact: true}).click();
  await page.getByRole('button', {name: 'Fire (demo)'}).click();
  const popup = page.getByTestId('alert-popup');
  await expect(popup).toBeVisible();
  await expect(popup).toContainText('BTCUSD');
  await expect(popup).toHaveAttribute('data-ringing', 'true');
  const box = await popup.boundingBox();
  const viewport = page.viewportSize();
  if (!box || !viewport) throw new Error('pop-up not laid out');
  expect(box.x + box.width).toBeGreaterThan(viewport.width - 40);
  expect(box.y).toBeLessThan(120);
  await popup.getByTestId('alert-popup-mute').click();
  await expect(popup).toHaveAttribute('data-ringing', 'false');
  await popup.getByTestId('alert-popup-close').click();
  await expect(popup).toBeHidden();
});

test('an alert is created from an indicator plot', async ({page}) => {
  await openTerminal(page);
  await page.getByTestId('indicators-menu').click();
  await page.getByTestId('add-study-builtin:rsi').click();
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  await expect(page.getByTestId('legend-value-builtin:rsi-RSI')).toBeVisible({
    timeout: 30_000,
  });
  await page.getByRole('button', {name: 'Add alert on RSI'}).click();
  const dialog = page.getByRole('dialog', {name: 'Create alert'});
  await expect(dialog.getByTestId('alert-type')).toHaveValue('study');
  await expect(dialog.getByTestId('alert-study-condition')).toHaveValue(
    'plot:RSI'
  );
  await dialog.getByTestId('alert-study-operator').selectOption('crossing_up');
  await dialog.getByTestId('alert-study-value').fill('50');
  await dialog.getByTestId('alert-save').click();
  await expect(dialog).toBeHidden();
  await openPanel(page, 'Alerts');
  await page.getByRole('tab', {name: 'Alert manager', exact: true}).click();
  await expect(
    page.getByRole('table', {name: 'Alert jobs'}).locator('tbody tr')
  ).toContainText('Relative Strength Index: RSI crossing up 50');
});

test('the × on an order tag cancels the order', async ({page}) => {
  await openTerminal(page);
  const price = await lastPrice(page);
  await previewOrder(page, {
    type: 'Limit',
    side: 'Buy',
    quantity: '0.01',
    limitPrice: (Math.round(price * 0.998 * 10) / 10).toFixed(1),
  });
  await ticket(page).getByTestId('confirm-order').click();
  const cancel = firstCanvas(page).getByRole('button', {
    name: /^Cancel buy order/,
  });
  await expect(cancel).toBeVisible({timeout: 10_000});
  await cancel.click();
  const panel = page.getByTestId('cancel-panel');
  await expect(panel).toContainText('Cancel buy limit 0.01');
  await panel.getByRole('button', {name: 'Cancel order'}).click();
  await expect(cancel).toBeHidden({timeout: 10_000});
  await openPanel(page, 'Orders');
  await expect(
    page.getByRole('table', {name: 'Open orders'}).getByRole('row', {
      name: /Working/,
    })
  ).toHaveCount(0);
});

test('the × on the position tag closes the position', async ({page}) => {
  await openTerminal(page);
  await previewOrder(page, {type: 'Market', side: 'Buy', quantity: '0.01'});
  await ticket(page).getByTestId('confirm-order').click();
  const tag = page.locator(
    '[data-testid="chart-price-tag"][data-layer-id="chart-trading:positions"]'
  );
  // The DEMO broker fills in two parts: wait for the whole quantity.
  await expect(tag).toContainText(/Long 0\.010 · P&L/, {timeout: 10_000});
  await tag.getByRole('button', {name: /^Close long position/}).click();
  const panel = page.getByTestId('close-panel');
  const close = panel.getByRole('button', {name: 'Close position'});
  await expect(close).toBeEnabled();
  await close.click();
  await expect(tag).toBeHidden({timeout: 10_000});
  await expect(
    page.getByText(/^Sold 0\.0\d* BTCUSD at /).first()
  ).toBeVisible();
});
