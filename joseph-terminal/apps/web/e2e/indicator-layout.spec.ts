/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Indicator legend scrolling and volume across study changes. */

import {expect, test, type Locator, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';

// Native scrollbar dragging needs Chromium's scrollbars to remain visible.
test.use({
  launchOptions: {
    ignoreDefaultArgs: ['--hide-scrollbars'],
    executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
  },
});

/**
 * Opens the indicator library and adds one catalog study.
 * @param page Browser page.
 * @param id Catalog script identifier.
 */
async function addStudy(page: Page, id: string): Promise<void> {
  await page.getByTestId('indicators-menu').click();
  await page.getByTestId(`add-study-${id}`).click();
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
}

/**
 * Returns the main canvas in the volume pane, below price and its separator.
 * @param page Browser page.
 * @return Volume canvas locator in the first chart.
 */
function volumeCanvas(page: Page): Locator {
  return firstCanvas(page).locator('tr').nth(2).locator('canvas').first();
}

test('scrolls the indicator legend with the wheel and native scrollbar', async ({
  page,
}) => {
  await openTerminal(page);
  await page.getByTestId('indicators-menu').click();
  for (let index = 0; index < 12; index++) {
    await page.getByTestId('add-study-builtin:ema').click();
  }
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  const legend = page.getByRole('region', {name: 'Active indicators'});
  await expect
    .poll(() => legend.evaluate(el => el.scrollHeight - el.clientHeight))
    .toBeGreaterThan(0);
  await legend.hover();
  await page.mouse.wheel(0, 240);
  await expect
    .poll(() => legend.evaluate(el => el.scrollTop))
    .toBeGreaterThan(0);
  await legend.evaluate(el => void (el.scrollTop = 0));
  const box = await legend.boundingBox();
  if (!box) throw new Error('indicator legend has no bounds');
  // Start inside the thumb, below the native scrollbar's up arrow.
  await page.mouse.move(box.x + box.width - 4, box.y + 30);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width - 4, box.y + box.height - 8, {
    steps: 8,
  });
  await page.mouse.up();
  await expect
    .poll(() => legend.evaluate(el => el.scrollTop))
    .toBeGreaterThan(0);
  await page.getByTestId('tool-group-lines').click();
  await page.getByTestId('tool-option-reference.trend-line').click();
  await expect(legend).toHaveCSS('pointer-events', 'none');
});

test('retains volume when adding, refreshing and removing studies on different instruments', async ({
  page,
}) => {
  await openTerminal(page);
  for (const symbol of ['BTCUSD', 'ETHUSD']) {
    if (symbol === 'ETHUSD') {
      await page.getByTestId('instrument-selector').click();
      await page.getByRole('option', {name: /ETHUSD/}).click();
      await expect(page.getByText('Loading candles…')).toHaveCount(0);
    }
    await expect(volumeCanvas(page)).toBeVisible();
    const volume = await volumeCanvas(page).elementHandle();
    if (!volume) throw new Error('volume pane is missing');
    await addStudy(page, 'builtin:rsi');
    await expect
      .poll(() => firstCanvas(page).locator('tr').count())
      .toBeGreaterThanOrEqual(8);
    await expect(volumeCanvas(page)).toBeVisible();
    expect(await volume.evaluate(el => el.isConnected)).toBe(true);
    // Force another study result by changing its input.
    await page.getByRole('button', {name: 'RSI settings', exact: true}).click();
    await page.getByLabel('Length', {exact: true}).fill('21');
    await page.getByTestId('indicator-settings-save').click();
    await expect(volumeCanvas(page)).toBeVisible();
    expect(await volume.evaluate(el => el.isConnected)).toBe(true);
    await page.getByRole('button', {name: 'Remove RSI', exact: true}).click();
    await expect.poll(() => firstCanvas(page).locator('tr').count()).toBe(6);
    expect(await volume.evaluate(el => el.isConnected)).toBe(true);
    const height = await volumeCanvas(page).evaluate(
      el => el.getBoundingClientRect().height
    );
    expect(height).toBeGreaterThan(20);
  }
});

test('reserves volume height when many indicator panes are open', async ({
  page,
}) => {
  await openTerminal(page);
  await page.getByTestId('indicators-menu').click();
  for (let index = 0; index < 5; index++) {
    await page.getByTestId('add-study-builtin:rsi').click();
  }
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  await expect
    .poll(() => firstCanvas(page).locator('tr').count())
    .toBeGreaterThanOrEqual(16);
  await expect
    .poll(async () => {
      const volume = await volumeCanvas(page).boundingBox();
      const chart = await firstCanvas(page).boundingBox();
      return volume && chart ? volume.height / chart.height : 0;
    })
    .toBeGreaterThan(0.11);
});
