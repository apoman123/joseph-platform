/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drives the Rust/Wasm Terminal that the fixture Rust server
 * serves at `/terminal/` (`JOSEPH_RUST_TERMINAL_DIR`): chart rendering,
 * panning and history paging, intervals, drawings with undo, indicators and
 * the market overview.
 */

import {expect, test, type Locator, type Page} from '@playwright/test';

/**
 * Opens the Terminal and waits for the default chart's history.
 * @param page Browser page.
 * @return The chart canvas.
 */
async function openTerminal(page: Page): Promise<Locator> {
  await page.goto('/terminal/');
  await expect(
    page.getByRole('img', {name: /^BTCUSDT 1H candlestick chart/})
  ).toHaveAttribute('aria-label', /[1-9]\d* bars loaded/);
  // The accessible name follows the chart, so later steps use the element.
  return page.locator('canvas[data-focus="chart"]');
}

/**
 * Reads a numeric data attribute of the chart canvas.
 * @param canvas Chart canvas.
 * @param name Attribute name.
 * @return Its value.
 */
async function numberAttribute(canvas: Locator, name: string): Promise<number> {
  return Number(await canvas.getAttribute(name));
}

/**
 * Drags the pointer across the canvas horizontally.
 * @param page Browser page.
 * @param canvas Chart canvas.
 * @param dx Horizontal distance in CSS pixels.
 */
async function drag(page: Page, canvas: Locator, dx: number): Promise<void> {
  const box = await canvas.boundingBox();
  if (box === null) throw new Error('the chart has no box');
  const y = box.y + box.height * 0.4;
  const x = box.x + box.width * 0.5;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx / 2, y, {steps: 4});
  await page.mouse.move(x + dx, y, {steps: 4});
  await page.mouse.up();
}

test('renders candles at the device pixel ratio and pans into older history', async ({
  page,
}) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const canvas = await openTerminal(page);
  const pixels = await canvas.evaluate((element: HTMLCanvasElement) => {
    const context = element.getContext('2d');
    const data = context?.getImageData(
      0,
      0,
      element.width,
      element.height
    ).data;
    const colors = new Set<number>();
    for (let i = 0; data && i < data.length; i += 4 * 97) {
      const [red = 0, green = 0, blue = 0] = data.subarray(i, i + 3);
      colors.add((red << 16) | (green << 8) | blue);
    }
    return {
      colors: colors.size,
      ratio: element.width / element.clientWidth,
      dpr: window.devicePixelRatio,
    };
  });
  expect(pixels.colors).toBeGreaterThan(4);
  expect(pixels.ratio).toBeCloseTo(pixels.dpr, 1);

  const end = await numberAttribute(canvas, 'data-end-ms');
  await drag(page, canvas, 300);
  await expect
    .poll(() => numberAttribute(canvas, 'data-end-ms'))
    .toBeLessThan(end);
  const firstBar = await numberAttribute(canvas, 'data-first-ms');
  // 500 bars load first; dragging about 600 bars reaches the paging edge.
  for (let i = 0; i < 8; i++) {
    await drag(page, canvas, 600);
  }
  await expect
    .poll(() => numberAttribute(canvas, 'data-first-ms'))
    .toBeLessThan(firstBar);

  const spacing = await numberAttribute(canvas, 'data-spacing');
  await canvas.hover();
  await page.mouse.wheel(0, -300);
  await expect
    .poll(() => numberAttribute(canvas, 'data-spacing'))
    .toBeGreaterThan(spacing);
  await page.keyboard.press('Alt+r');
  await expect(canvas).toHaveAttribute('data-spacing', '8.000');
  expect(errors).toEqual([]);
});

test('switches intervals and workspaces', async ({page}) => {
  const canvas = await openTerminal(page);
  await page
    .getByRole('group', {name: 'Interval'})
    .getByRole('button', {name: '5m', exact: true})
    .click();
  await expect(canvas).toHaveAttribute('aria-label', /^BTCUSDT 5m candlestick/);
  await expect(canvas).toHaveAttribute('aria-label', /[1-9]\d* bars loaded/);
  await page.getByLabel('Chart style').selectOption('heikin-ashi');
  await expect(canvas).toHaveAttribute('aria-label', /5m Heikin-Ashi chart/);

  await canvas.focus();
  await page.keyboard.press('1');
  const prompt = page.getByRole('dialog', {name: 'Interval'});
  await expect(prompt.getByRole('textbox')).toBeFocused();
  await page.keyboard.type('5');
  await page.keyboard.press('Enter');
  await expect(prompt).toBeHidden();
  await expect(canvas).toHaveAttribute('aria-label', /^BTCUSDT 15m/);

  await page.getByRole('button', {name: 'New workspace'}).click();
  const tabs = page
    .getByRole('navigation', {name: 'Workspaces'})
    .getByRole('tab');
  await expect(tabs).toHaveCount(2);
  await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
  await page.getByRole('button', {name: 'Open ETHUSDT Binance perp'}).click();
  await expect(canvas).toHaveAttribute('aria-label', /^ETHUSDT 15m/);
  await page.keyboard.press('Alt+1');
  await expect(canvas).toHaveAttribute('aria-label', /^BTCUSDT 15m/);
});

test('draws, moves, undoes and deletes a trend line', async ({page}) => {
  const canvas = await openTerminal(page);
  await page.getByRole('button', {name: 'Object tree'}).click();
  const tree = page.getByRole('region', {name: 'Object tree'});
  await expect(tree.getByText('No drawings')).toBeVisible();

  await canvas.focus();
  await page.keyboard.press('Alt+t');
  await expect(
    page.getByRole('button', {name: 'Lines', exact: true})
  ).toHaveAttribute('aria-pressed', 'true');
  const box = await canvas.boundingBox();
  if (box === null) throw new Error('the chart has no box');
  await page.mouse.click(box.x + box.width * 0.3, box.y + box.height * 0.5);
  await page.mouse.click(box.x + box.width * 0.6, box.y + box.height * 0.3);
  await expect(tree.getByText('Trend line')).toBeVisible();
  await expect(page.getByRole('button', {name: 'Cursor'})).toHaveAttribute(
    'aria-pressed',
    'true'
  );

  await page.keyboard.press('ControlOrMeta+z');
  await expect(tree.getByText('No drawings')).toBeVisible();
  await page.keyboard.press('ControlOrMeta+y');
  await expect(tree.getByText('Trend line')).toBeVisible();

  await page.mouse.click(box.x + box.width * 0.45, box.y + box.height * 0.4);
  await page.keyboard.press('Delete');
  await expect(tree.getByText('No drawings')).toBeVisible();
  await page.getByRole('button', {name: 'Undo'}).click();
  await expect(tree.getByText('Trend line')).toBeVisible();
});

test('adds overlay and pane indicators from the registry', async ({page}) => {
  const canvas = await openTerminal(page);
  await canvas.focus();
  await page.keyboard.press('/');
  const dialog = page.getByRole('dialog', {name: 'Indicators'});
  await expect(dialog).toBeVisible();
  await page.keyboard.type('exponential moving');
  await expect(dialog.getByRole('option').first()).toHaveAttribute(
    'data-id',
    'ema'
  );
  await page.keyboard.press('Enter');
  await expect(dialog).toBeHidden();
  await expect(canvas).toHaveAttribute('data-studies', 'ema');

  await page.getByRole('button', {name: 'Indicators', exact: true}).click();
  await dialog.getByLabel('Indicators query').fill('relative strength');
  await dialog
    .getByRole('option', {name: /Relative Strength Index/})
    .first()
    .click();
  await expect(canvas).toHaveAttribute('data-studies', 'ema rsi');
  const legend = page.getByRole('list', {name: 'Indicators on the chart'});
  await legend.getByRole('button', {name: /^Remove EMA/}).click();
  await expect(canvas).toHaveAttribute('data-studies', 'rsi');
});

test('opens the market overview with Alt+M and charts a crypto tile', async ({
  page,
}) => {
  const canvas = await openTerminal(page);
  await canvas.focus();
  await page.keyboard.press('Alt+m');
  const overview = page.getByRole('region', {name: 'Market overview'});
  await expect(overview).toBeVisible();
  await expect(canvas).toBeHidden();
  await expect(
    overview.getByText('S&P 500 sample', {exact: false})
  ).toBeVisible();
  await overview.getByRole('combobox', {name: 'Market'}).selectOption('crypto');
  await overview.getByRole('button', {name: /^Smart Contracts sector/}).click();
  await expect(overview.getByRole('button', {name: /^BTC /})).toHaveCount(0);
  await page.keyboard.press('Escape');
  const tile = overview.getByRole('button', {name: /^ETH .*Open chart/});
  await expect(tile).toBeVisible();
  await tile.click();
  await expect(overview).toBeHidden();
  await expect(page.getByRole('img', {name: /^ETHUSDT 1H/})).toBeVisible();
  await page.keyboard.press('Alt+m');
  await expect(overview).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(overview).toBeHidden();
});
