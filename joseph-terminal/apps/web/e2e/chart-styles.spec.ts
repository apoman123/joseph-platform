/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests in DEMO mode for the nine chart styles that
 * joined the style menu after the last e2e refresh (hollow candles, line
 * with markers, step line, baseline, columns, high-low, Kagi, Line Break
 * and Point & Figure) and for the chart-style settings surface: the
 * baseline level, the Kagi reversal, the Line Break count and the Point &
 * Figure box size and reversal fields in the top bar, beside the Renko
 * brick size. Every style must render on the real chart library, and each
 * field must commit, refuse invalid values, clear back to its default and
 * persist with the workspace.
 */

import {expect, test, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';

/**
 * The nine new styles in menu order, with their option values and labels.
 */
const NEW_STYLES: ReadonlyArray<[string, string]> = [
  ['hollow_candles', 'Hollow Candles'],
  ['columns', 'Columns'],
  ['line_markers', 'Line with Markers'],
  ['step_line', 'Step Line'],
  ['baseline', 'Baseline'],
  ['high_low', 'High-Low'],
  ['kagi', 'Kagi'],
  ['line_break', 'Line Break'],
  ['point_figure', 'Point & Figure'],
];

/**
 * Reloads the terminal without clearing its storage, after the workspace
 * write debounce.
 * @param page Page.
 */
async function reload(page: Page): Promise<void> {
  // Workspace writes are debounced by 400 ms.
  await page.waitForTimeout(700);
  await page.reload();
  await openTerminal(page, {clear: false});
}

test('the style menu offers the nine new styles and each renders', async ({
  page,
}) => {
  await openTerminal(page);
  const select = page.locator('#chart-type');
  // The menu lists every style, the new nine among the originals.
  await expect(select).toHaveValue('candles');
  for (const [value, label] of NEW_STYLES) {
    await expect(
      select.getByRole('option', {name: label, exact: true})
    ).toHaveCount(1);
    await expect(select.locator(`option[value="${value}"]`)).toHaveText(label);
  }
  // Each style renders: the choice sticks, the canvas keeps drawing and no
  // load error appears.
  for (const [value] of NEW_STYLES) {
    await select.selectOption(value);
    await expect(select).toHaveValue(value);
    await expect(firstCanvas(page)).toBeVisible();
    await expect(page.getByText(/Candles didn.t load/)).toHaveCount(0);
  }
  await page.screenshot({path: 'test-results/chart-styles-menu.png'});
});

test('the style settings fields commit, refuse, clear and persist', async ({
  page,
}) => {
  await openTerminal(page);
  const select = page.locator('#chart-type');

  // The fields exist only while the active chart is their style.
  await expect(page.getByTestId('baseline-level')).toHaveCount(0);
  await expect(page.getByTestId('kagi-reversal')).toHaveCount(0);
  await expect(page.getByTestId('line-break-lines')).toHaveCount(0);
  await expect(page.getByTestId('point-figure-box-size')).toHaveCount(0);

  // Baseline: an empty field keeps the factory default of 50.
  await select.selectOption('baseline');
  const baseline = page.getByTestId('baseline-level');
  await expect(baseline).toBeVisible();
  await expect(baseline).toHaveAttribute('placeholder', '50');
  await expect(baseline).toHaveValue('');
  await baseline.fill('62.5');
  await expect(baseline).toHaveValue('62.5');
  // Out of range (0 to 100): the keystroke never commits; leaving the
  // field returns it to the stored value.
  await baseline.fill('150');
  await page.keyboard.press('Tab');
  await expect(baseline).toHaveValue('62.5');
  // Empty clears the setting back to the default.
  await baseline.fill('');
  await page.keyboard.press('Tab');
  await expect(baseline).toHaveValue('');

  // Kagi: an empty reversal leaves the threshold on automatic (ATR-14).
  await select.selectOption('kagi');
  const kagi = page.getByTestId('kagi-reversal');
  await expect(kagi).toBeVisible();
  await expect(kagi).toHaveAttribute('placeholder', 'auto');
  await kagi.fill('120');
  await expect(kagi).toHaveValue('120');
  // A box size must be above zero.
  await kagi.fill('0');
  await page.keyboard.press('Tab');
  await expect(kagi).toHaveValue('120');

  // Line Break: the count is a whole number from 1 up.
  await select.selectOption('line_break');
  const lines = page.getByTestId('line-break-lines');
  await expect(lines).toBeVisible();
  await expect(lines).toHaveAttribute('placeholder', '3');
  await lines.fill('5');
  await expect(lines).toHaveValue('5');
  await lines.fill('0');
  await page.keyboard.press('Tab');
  await expect(lines).toHaveValue('5');

  // Point & Figure: the box size and the reversal amount.
  await select.selectOption('point_figure');
  const box = page.getByTestId('point-figure-box-size');
  const reversal = page.getByTestId('point-figure-reversal');
  await expect(box).toBeVisible();
  await expect(reversal).toBeVisible();
  await expect(box).toHaveAttribute('placeholder', 'auto');
  await expect(reversal).toHaveAttribute('placeholder', '3');
  await box.fill('250');
  await reversal.fill('4');
  await expect(box).toHaveValue('250');
  await expect(reversal).toHaveValue('4');

  // The settings ride with the workspace: a reload keeps the style and its
  // stored values.
  await reload(page);
  await expect(page.locator('#chart-type')).toHaveValue('point_figure');
  await expect(page.getByTestId('point-figure-box-size')).toHaveValue('250');
  await expect(page.getByTestId('point-figure-reversal')).toHaveValue('4');
  await select.selectOption('baseline');
  await expect(page.getByTestId('baseline-level')).toHaveValue('');
  await select.selectOption('kagi');
  await expect(page.getByTestId('kagi-reversal')).toHaveValue('120');
  await select.selectOption('line_break');
  await expect(page.getByTestId('line-break-lines')).toHaveValue('5');
});

test('a transformed style redraws when its settings change', async ({page}) => {
  await openTerminal(page);
  const select = page.locator('#chart-type');
  // Kagi draws strokes with the ATR-derived reversal until a value is set;
  // setting one re-feeds the transformed series without a reload.
  await select.selectOption('kagi');
  await expect(firstCanvas(page)).toBeVisible();
  const kagi = page.getByTestId('kagi-reversal');
  await kagi.fill('90');
  await expect(kagi).toHaveValue('90');
  await expect(firstCanvas(page)).toBeVisible();
  await expect(page.getByText(/Candles didn.t load/)).toHaveCount(0);
  // Point & Figure takes both knobs at once.
  await select.selectOption('point_figure');
  await page.getByTestId('point-figure-box-size').fill('300');
  await page.getByTestId('point-figure-reversal').fill('5');
  await expect(firstCanvas(page)).toBeVisible();
  await expect(page.getByText(/Candles didn.t load/)).toHaveCount(0);
});
