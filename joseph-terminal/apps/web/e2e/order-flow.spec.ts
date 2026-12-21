/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests in DEMO mode for the order-flow depth
 * ladder. The DEMO venue serves a made-up ladder over REST (the stream
 * ignores the book channel), so the widget must render the ladder with
 * its running totals, the spread and mid readout and an honest status —
 * and never an error or a no-book sentence for a market it serves.
 */

import {expect, test, type Page} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

/**
 * Returns the price texts of one side's ladder rows, top to bottom. The
 * price span carries the row's `data-side`.
 * @param page Page.
 * @param side Book side.
 * @return Price texts in display order.
 */
async function sidePrices(page: Page, side: 'ask' | 'bid'): Promise<string[]> {
  return page
    .locator(
      `[data-testid="order-flow-row"][data-side="${side}"] span[data-side="${side}"]`
    )
    .evaluateAll(nodes => nodes.map(node => (node.textContent ?? '').trim()));
}

/**
 * Parses ladder price texts into numbers.
 * @param prices Price texts.
 * @return The prices as numbers.
 */
function toNumbers(prices: readonly string[]): number[] {
  return prices.map(price => Number(price));
}

/**
 * Returns whether every number falls strictly below its predecessor —
 * the ladder's best-price-first display order.
 * @param values Prices in display order.
 * @return True when the series strictly decreases.
 */
function falls(values: readonly number[]): boolean {
  for (let index = 1; index < values.length; index += 1) {
    const previous = values[index - 1];
    const current = values[index];
    if (previous === undefined || current === undefined) return false;
    if (current >= previous) return false;
  }
  return true;
}

test('the DEMO depth ladder renders with spread, totals and status', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Order flow');
  const panel = page.getByTestId('order-flow-panel');
  await expect(panel).toBeVisible();
  // The widget follows the chart's symbol and names its venue source.
  await expect(page.getByTestId('order-flow-symbol')).toHaveText('BTCUSD');
  await expect(page.getByTestId('order-flow-venue')).toHaveText(
    'Demo venue · mock'
  );

  // The ladder: header, both sides, and no error or refusal for a market
  // the venue serves.
  const ladder = page.getByTestId('order-flow-ladder');
  await expect(ladder).toBeVisible();
  await expect(page.getByTestId('order-flow-head')).toContainText('Price');
  await expect(page.getByTestId('order-flow-head')).toContainText('Total');
  await expect(page.getByTestId('order-flow-error')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-no-book')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-unavailable')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-empty')).toHaveCount(0);

  const asks = await sidePrices(page, 'ask');
  const bids = await sidePrices(page, 'bid');
  expect(asks.length).toBeGreaterThan(0);
  expect(bids.length).toBeGreaterThan(0);
  // Both sides list best-price first: prices fall from top to bottom.
  expect(falls(toNumbers(asks))).toBeTruthy();
  expect(falls(toNumbers(bids))).toBeTruthy();
  // Asks sit above bids.
  expect(Math.min(...toNumbers(asks))).toBeGreaterThan(
    Math.max(...toNumbers(bids))
  );

  // The spread and mid readout between the sides.
  const mid = page.getByTestId('order-flow-mid');
  const spread = page.getByTestId('order-flow-spread');
  await expect(mid).toBeVisible();
  await expect(mid).not.toHaveText('');
  await expect(spread).toBeVisible();
  await expect(spread).toHaveText(/\d/);
  // Every row carries its depth bar behind the price.
  const bars = ladder.locator(
    '[data-testid="order-flow-row"] span:first-child'
  );
  await expect(bars.first()).toHaveAttribute('style', /width:\s*\d/);

  // The status line reports the book honestly: live while fresh, stale
  // once the five-second refresh gap opens.
  await expect(page.getByTestId('order-flow-status')).toContainText(
    /^(Live|Stale)/
  );

  // A refresh redraws the same ladder.
  await page.getByTestId('order-flow-refresh').click();
  await expect(ladder).toBeVisible();
  await expect(page.getByTestId('order-flow-error')).toHaveCount(0);
  await page.screenshot({path: 'test-results/order-flow-demo.png'});
});

test('the ladder follows the chart to another DEMO symbol', async ({page}) => {
  await loadTerminal(page);
  await openPanel(page, 'Order flow');
  await expect(page.getByTestId('order-flow-symbol')).toHaveText('BTCUSD');
  // Switching the chart's instrument re-reads the book of the new symbol.
  await page.getByTestId('instrument-selector').click();
  await page.getByLabel('Search instruments').fill('ETH');
  await page
    .getByRole('option', {name: /ETHUSD/})
    .first()
    .click();
  await expect(page.locator('.pane__symbol')).toHaveText('ETHUSD');
  await expect(page.getByTestId('order-flow-symbol')).toHaveText('ETHUSD');
  await expect(page.getByTestId('order-flow-ladder')).toBeVisible();
  await expect(page.getByTestId('order-flow-error')).toHaveCount(0);
});
