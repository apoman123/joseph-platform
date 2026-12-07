/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests of the indicator settings dialog in DEMO
 * mode: the Inputs, Style and Visibility tabs, the live preview of every
 * edit on the chart and Cancel restoring the settings the dialog opened
 * with. The chart's legend (status line) and the autosaved workspace show
 * what the chart applies.
 */

import {expect, test, type Locator, type Page} from '@playwright/test';
import {openTerminal} from './support';

/** Folder of the documentation screenshots, relative to `apps/web`. */
const SHOTS = 'e2e/screenshots';

/** The DEMO built-in the tests style: a pane study with levels and a fill. */
const RSI = 'builtin:rsi';

/**
 * Adds the RSI study and waits for its first value in the legend.
 * @param page Page.
 */
async function addRsi(page: Page): Promise<void> {
  await page.getByTestId('indicators-menu').click();
  await page.getByTestId(`add-study-${RSI}`).click();
  await page
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toBeVisible({
    timeout: 30_000,
  });
}

/**
 * Opens the settings dialog of the RSI study.
 * @param page Page.
 * @return The dialog.
 */
async function openSettings(page: Page): Promise<Locator> {
  await page.getByRole('button', {name: 'RSI settings', exact: true}).click();
  const dialog = page.getByTestId('indicator-settings');
  await expect(dialog).toBeVisible();
  return dialog;
}

/**
 * Reads the RSI study from the autosaved workspace.
 * @param page Page.
 * @return The study as stored, or null before the first save.
 */
async function savedRsi(page: Page): Promise<Record<string, unknown> | null> {
  return page.evaluate(id => {
    const raw = localStorage.getItem('joseph.workspace.v1.default');
    if (!raw) return null;
    const doc = JSON.parse(raw) as {
      charts: Array<{studies: Array<Record<string, unknown>>}>;
    };
    for (const chart of doc.charts) {
      const found = chart.studies.find(study => study.study_id === id);
      if (found) return found;
    }
    return null;
  }, RSI);
}

/**
 * Returns the legend row of the RSI study.
 * @param page Page.
 * @return Legend row.
 */
function legend(page: Page): Locator {
  return page.getByTestId(`legend-${RSI}`);
}

test('Inputs tab previews input changes and saves them', async ({page}) => {
  await openTerminal(page);
  await addRsi(page);
  await expect(legend(page)).toContainText('14 close');
  const dialog = await openSettings(page);
  await expect(dialog.getByTestId('indicator-tab-inputs')).toHaveAttribute(
    'aria-selected',
    'true'
  );
  await dialog.getByLabel('Length', {exact: true}).fill('21');
  // Previewed on the chart before saving.
  await expect(legend(page)).toContainText('21 close');
  await dialog.getByTestId('indicator-settings-save').click();
  await expect(dialog).toHaveCount(0);
  await expect
    .poll(async () => (await savedRsi(page))?.inputs)
    .toMatchObject({length: 21});
});

test('Style tab edits plots, levels, fills and outputs', async ({page}) => {
  await openTerminal(page);
  await addRsi(page);
  const dialog = await openSettings(page);
  await dialog.getByTestId('indicator-tab-style').click();
  const plot = dialog.getByTestId('style-plot-RSI');
  await expect(plot).toBeVisible();
  await plot.getByLabel('Width of RSI').selectOption('3');
  await plot.getByLabel('Plot type of RSI').selectOption('step');
  await plot.getByLabel('Line style of RSI').selectOption('dashed');
  const level = dialog.getByTestId('style-level-Upper band');
  await level.getByLabel('Value of Upper band').fill('80');
  await level.getByLabel('Line style of Upper band').selectOption('solid');
  await dialog.getByLabel('Show Middle band').uncheck();
  const fill = dialog.locator('[data-testid^="style-fill-"]').first();
  await expect(fill).toBeVisible();
  await fill.getByRole('checkbox').uncheck();
  await dialog.getByLabel('Precision').selectOption('1');
  await dialog.getByLabel('Inputs in status line').uncheck();
  // The legend follows at once: one decimal, no inputs.
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toHaveText(
    /^\s*\d+\.\d$/
  );
  await expect(legend(page)).not.toContainText('close');
  await page.screenshot({path: `${SHOTS}/indicator-settings-style.png`});
  await dialog.getByLabel('Show RSI').uncheck();
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toHaveCount(0);
  await dialog.getByLabel('Show RSI').check();
  await dialog.getByTestId('indicator-settings-save').click();
  await expect(dialog).toHaveCount(0);
  await expect
    .poll(async () => (await savedRsi(page))?.style)
    .toMatchObject({
      plots: {RSI: {width: 3, plot_type: 'step', line_style: 'dashed'}},
      levels: {
        'Upper band': {value: 80, line_style: 'solid'},
        'Middle band': {visible: false},
      },
      precision: 1,
      status_inputs: false,
    });
  const style = (await savedRsi(page))?.style as {
    fills: Record<string, {visible?: boolean}>;
  };
  expect(Object.values(style.fills)).toEqual([{visible: false}]);
});

test('Visibility tab hides the study on intervals', async ({page}) => {
  await openTerminal(page);
  await addRsi(page);
  const dialog = await openSettings(page);
  await dialog.getByTestId('indicator-tab-visibility').click();
  for (const unit of [
    'Seconds',
    'Minutes',
    'Hours',
    'Days',
    'Weeks',
    'Months',
  ]) {
    await dialog.getByLabel(`Show on ${unit}`).uncheck();
  }
  // Hidden on this chart's interval: no values, dimmed row.
  await expect(legend(page)).toHaveAttribute(
    'title',
    'Hidden on this interval'
  );
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toHaveCount(0);
  await dialog.getByLabel('Show on Hours').check();
  await dialog.getByLabel('Hours from').fill('2');
  await dialog.getByLabel('Hours to').fill('6');
  await dialog.getByTestId('indicator-settings-save').click();
  await expect
    .poll(async () => (await savedRsi(page))?.style)
    .toMatchObject({
      intervals: {
        hours: {enabled: true, from: 2, to: 6},
        minutes: {enabled: false},
      },
    });
});

test('Cancel restores the settings the dialog opened with', async ({page}) => {
  await openTerminal(page);
  await addRsi(page);
  await expect.poll(() => savedRsi(page)).not.toBeNull();
  const before = await savedRsi(page);
  const dialog = await openSettings(page);
  await dialog.getByLabel('Length', {exact: true}).fill('30');
  await dialog.getByTestId('indicator-tab-style').click();
  await dialog.getByLabel('Precision').selectOption('0');
  await dialog.getByLabel('Inputs in status line').uncheck();
  // The preview reaches the chart and the autosaved workspace.
  await expect(legend(page)).not.toContainText('close');
  await expect
    .poll(async () => (await savedRsi(page))?.inputs)
    .toMatchObject({length: 30});
  await dialog.getByTestId('indicator-settings-cancel').click();
  await expect(dialog).toHaveCount(0);
  await expect(legend(page)).toContainText('14 close');
  await expect.poll(() => savedRsi(page)).toEqual(before);
  // Escape cancels too.
  const again = await openSettings(page);
  await again.getByTestId('indicator-tab-style').click();
  await again.getByLabel('Values in status line').uncheck();
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(again).toHaveCount(0);
  await expect(page.getByTestId(`legend-value-${RSI}-RSI`)).toBeVisible();
  await expect.poll(() => savedRsi(page)).toEqual(before);
});
