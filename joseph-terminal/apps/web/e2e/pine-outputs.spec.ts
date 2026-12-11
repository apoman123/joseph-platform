/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests of Pine outputs on the DEMO provider: the
 * generic DEMO Pine studies (an MA ribbon with a fill, shapes, a label, a
 * box, a line and a table on the price pane; an oscillator with columns,
 * levels and a level fill in its own pane) are painted on the chart
 * canvas, their values show in the legend and the data window, a table
 * cell's tooltip shows on hover, `log.*` entries list in the Pine Logs
 * panel and a runtime error shows on the study's legend.
 */

import {expect, test, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';
import {openPanel} from './trading-helpers';

/** The DEMO overlay sample. */
const RIBBON = 'demo:pine-ribbon';

/** The DEMO pane sample. */
const OSCILLATOR = 'demo:pine-oscillator';

/** Where pixels of one color are on the chart, in page CSS pixels. */
interface ColorArea {
  /** Matching pixels across the chart's canvases. */
  count: number;
  /** Left edge. */
  minX: number;
  /** Right edge. */
  maxX: number;
  /** Top edge. */
  minY: number;
  /** Bottom edge. */
  maxY: number;
}

/**
 * Finds the pixels of one opaque color on the first chart's canvases.
 * @param page Page.
 * @param hex `#rrggbb`.
 * @return Count and bounds of the matching pixels.
 */
async function colorArea(page: Page, hex: string): Promise<ColorArea> {
  return firstCanvas(page).evaluate((host, color) => {
    const want = [1, 3, 5].map(i => Number.parseInt(color.slice(i, i + 2), 16));
    const area = {
      count: 0,
      minX: Infinity,
      maxX: -Infinity,
      minY: Infinity,
      maxY: -Infinity,
    };
    for (const canvas of host.querySelectorAll('canvas')) {
      const ctx = canvas.getContext('2d');
      if (!ctx || canvas.width === 0 || canvas.height === 0) continue;
      const rect = canvas.getBoundingClientRect();
      const scale = canvas.width / rect.width;
      const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      for (let i = 0; i < data.length; i += 4) {
        if (
          Math.abs((data[i] ?? 0) - (want[0] ?? 0)) <= 6 &&
          Math.abs((data[i + 1] ?? 0) - (want[1] ?? 0)) <= 6 &&
          Math.abs((data[i + 2] ?? 0) - (want[2] ?? 0)) <= 6
        ) {
          const pixel = i / 4;
          const x = rect.left + (pixel % canvas.width) / scale;
          const y = rect.top + Math.floor(pixel / canvas.width) / scale;
          area.count += 1;
          area.minX = Math.min(area.minX, x);
          area.maxX = Math.max(area.maxX, x);
          area.minY = Math.min(area.minY, y);
          area.maxY = Math.max(area.maxY, y);
        }
      }
    }
    return area;
  }, hex);
}

/**
 * Adds a study from the indicator library and waits for a legend value.
 * @param page Page.
 * @param id Script id.
 * @param plot A plot whose value the legend shows.
 */
async function addStudy(page: Page, id: string, plot: string): Promise<void> {
  await page.getByTestId('indicators-menu').click();
  await page.getByTestId(`add-study-${id}`).click();
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  await expect(page.getByTestId(`legend-value-${id}-${plot}`)).toBeVisible({
    timeout: 30_000,
  });
}

test('paints the Pine ribbon and shows its values, tooltips and logs', async ({
  page,
}) => {
  await openTerminal(page);
  await addStudy(page, RIBBON, 'Fast');
  // Values follow the script's precision (2) and display flags: the shape
  // series list only in the data window.
  await expect(page.getByTestId(`legend-value-${RIBBON}-Fast`)).toHaveText(
    /^\s*[\d,]+\.\d{2}$/
  );
  await expect(page.getByTestId(`legend-value-${RIBBON}-Trend`)).toBeVisible();
  // The table header (purple), the Slow line (orange) and the label and
  // Fast line (teal) are on the canvas.
  await expect
    .poll(async () => (await colorArea(page, '#9c27b0')).count, {
      timeout: 15_000,
    })
    .toBeGreaterThan(200);
  expect((await colorArea(page, '#ff9800')).count).toBeGreaterThan(100);
  expect((await colorArea(page, '#089981')).count).toBeGreaterThan(100);
  // The header is anchored at the top right of the price pane.
  const header = await colorArea(page, '#9c27b0');
  const box = await firstCanvas(page).boundingBox();
  if (!box) throw new Error('no chart');
  expect(header.minX).toBeGreaterThan(box.x + box.width / 2);
  expect(header.minY).toBeLessThan(box.y + box.height / 3);
  // The cell under the merged header holds the fast value; its tooltip
  // shows on hover.
  await page.mouse.move(header.maxX - 8, header.maxY + 10);
  await expect(page.getByTestId('script-tooltip')).toHaveText('EMA 8');
  // The data window lists the series, the shapes' included.
  await page.getByTestId('indicators-menu').click();
  await page.getByTestId('data-window-toggle').check();
  await page.keyboard.press('Escape');
  await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
  const data = page.getByTestId('data-window');
  await expect(data).toContainText('Ribbon Fast');
  await expect(data).toContainText('Ribbon Cross up');
  // log.info of the last bar is in the Pine Logs panel.
  await openPanel(page, 'Pine Logs');
  const logs = page.getByTestId('pine-logs');
  await expect(logs.getByTestId('pine-log-row').first()).toContainText(
    /fast [\d.]+ slow [\d.]+/
  );
  // Crossings logged warnings; hiding them leaves the last bar's info.
  await logs.getByLabel('Filter messages').fill('crossed');
  await expect(logs.getByTestId('pine-log-row').first()).toHaveAttribute(
    'data-level',
    'warning'
  );
  await logs.getByLabel('Show warning').uncheck();
  await expect(logs.getByTestId('pine-log-row')).toHaveCount(0);
  await logs.getByLabel('Filter messages').fill('');
  await expect(logs.getByTestId('pine-log-row')).toHaveCount(1);
});

test('paints the Pine oscillator pane and shows its runtime error', async ({
  page,
}) => {
  await openTerminal(page);
  const panes = await firstCanvas(page).locator('canvas').count();
  await addStudy(page, OSCILLATOR, 'RSI');
  await expect
    .poll(() => firstCanvas(page).locator('canvas').count())
    .toBeGreaterThan(panes);
  await expect(page.getByTestId(`legend-value-${OSCILLATOR}-RSI`)).toHaveText(
    /^\s*\d+\.\d$/
  );
  // The RSI line (purple) and the dashed levels (red, teal) are painted in
  // the oscillator's pane.
  await expect
    .poll(async () => (await colorArea(page, '#9c27b0')).count, {
      timeout: 15_000,
    })
    .toBeGreaterThan(100);
  expect((await colorArea(page, '#f23645')).count).toBeGreaterThan(20);
  // Turning on the sample's runtime error marks the legend.
  await page.getByRole('button', {name: 'Osc settings', exact: true}).click();
  const dialog = page.getByTestId('indicator-settings');
  await dialog.getByLabel('Fail on the last bar').check();
  await dialog.getByTestId('indicator-settings-save').click();
  const error = page.getByTestId(`legend-error-${OSCILLATOR}`);
  await expect(error).toBeVisible({timeout: 30_000});
  await expect(error).toHaveAttribute('data-runtime-error', 'true');
  await expect(error).toContainText(
    'runtime error at line 15: stopped on the last bar'
  );
  await error.getByRole('button', {name: 'Logs'}).click();
  const row = page.getByTestId('pine-logs').getByTestId('pine-log-row').first();
  await expect(row).toHaveAttribute('data-level', 'error');
  await expect(row).toContainText('stopped on the last bar');
});
