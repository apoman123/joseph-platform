/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Full stack: the screener on the Python market engine's
 * DEMO venue. A generic Pine RSI study is saved through the API; the
 * screen adds the built-in RSI with a crossed-above filter, sorts by a
 * performance column, saves the setup on the engine and loads it after a
 * reload; the Pine Screener mode runs the study's Pine Screener plots and
 * alert condition.
 */

import {expect, type Page} from '@playwright/test';
import {test} from './fixtures';
import {API, TOKEN} from '../playwright.fullstack.config';
import {loadTerminal, openPanel} from '../e2e/trading-helpers';

/** Authorization header for calling the engine directly. */
const AUTH = {Authorization: `Bearer ${TOKEN}`};

/** A generic built-in-style Pine study for the Pine Screener. */
const PINE_RSI = `//@version=6
indicator("Screen RSI")
length = input.int(14, "Length", minval=1)
r = ta.rsi(close, length)
plot(r, "RSI")
plot(ta.sma(r, 9), "RSI MA")
plot(close, "Close", display = display.all - display.pine_screener)
alertcondition(ta.crossover(r, 50), "RSI crosses above 50", "RSI crossed above 50")
`;

/**
 * Runs the screen and waits for it to finish.
 * @param page Playwright page.
 * @return Resolves once the progress line says complete.
 */
async function scan(page: Page): Promise<void> {
  await page.getByTestId('screener-run').click();
  await expect(page.getByTestId('screener-progress')).toContainText(
    'complete',
    {timeout: 60_000}
  );
}

test.beforeAll(async ({request}) => {
  const saved = await request.post(
    `${API.NEXT_PUBLIC_MARKET_API_URL}/v1/scripts`,
    {
      headers: AUTH,
      data: {
        script_id: 'screen-rsi',
        kind: 'indicator',
        name: 'Screen RSI',
        language: 'pine',
        source: PINE_RSI,
      },
    }
  );
  expect([200, 201, 409]).toContain(saved.status());
});

test('a screen with an RSI cross is saved on the engine and reloaded', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Screener');
  await page.getByRole('combobox', {name: 'Venue'}).selectOption('mock');
  await page.getByTestId('screener-add-column').click();
  await page.getByTestId('screener-column-search').fill('relative strength');
  await page.getByTestId('screener-source-builtin:rsi').click();
  await page.getByLabel('Column 1 timeframe').selectOption('1h');
  await page.getByTestId('screener-add-filter').click();
  await page.getByLabel('Filter 1 operator').selectOption('crossed_above');
  await page.getByLabel('Filter 1 value').fill('50');
  await page.getByLabel('Filter 1 within bars').fill('20');
  await scan(page);
  await page.getByLabel('Filter 1 operator').selectOption('above');
  await page.getByLabel('Filter 1 value').fill('0');
  await scan(page);
  await expect(page.getByTestId('screener-row-mock:perp:BTCUSD')).toBeVisible();
  await page.getByTestId('screener-sort-perf_1y').click();
  await page.getByTestId('screener-setup-name').fill('Engine RSI');
  await page.getByTestId('screener-setup-save-as').click();
  await expect(page.getByText('Saved “Engine RSI”')).toBeVisible();

  await page.reload();
  await openPanel(page, 'Screener');
  await page.getByTestId('screener-setup').selectOption({label: 'Engine RSI'});
  await expect(page.getByLabel('Filter 1 operator')).toHaveValue('above');
  await scan(page);
  await expect(
    page.getByTestId('screener-sort-perf_1y').locator('xpath=..')
  ).toHaveAttribute('aria-sort', 'descending');
});

test('the Pine Screener runs a saved Pine study on the engine', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Screener');
  await page.getByRole('combobox', {name: 'Venue'}).selectOption('mock');
  await page.getByTestId('screener-mode-pine').click();
  await page.getByTestId('screener-pine-script').selectOption('screen-rsi');
  await expect(page.getByTestId('screener-pine-columns')).toContainText(
    'RSI, RSI MA, RSI crosses above 50'
  );
  await page.getByLabel('Pine timeframe').selectOption('1h');
  await scan(page);
  await expect(page.getByTestId('screener-sort-rsi_ma')).toBeVisible();
  await expect(page.getByTestId('screener-row-mock:perp:ETHUSD')).toBeVisible();
});
