/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser coverage of named watchlists and the symbol search
 * (DEMO mode): create a list, star instruments into it from the search,
 * reorder rows by dragging, add a section and move a row into it, and
 * open the search by typing a letter on the chart.
 */

import {expect, test, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';
import {openPanel} from './trading-helpers';

/**
 * Returns the instrument ids of the watchlist rows in display order.
 * @param page Page.
 * @return Instrument ids.
 */
async function rowOrder(page: Page): Promise<string[]> {
  const ids = await page
    .locator(
      '[data-testid^="watch-row-"]:not([data-testid^="watch-row-menu-"])'
    )
    .evaluateAll(rows =>
      rows.map(row =>
        (row.getAttribute('data-testid') ?? '').replace('watch-row-', '')
      )
    );
  return ids;
}

/**
 * Stars instruments into the open watchlist from the symbol search.
 * @param page Page.
 * @param query Search text.
 * @param instrumentId Instrument to star.
 */
async function star(
  page: Page,
  query: string,
  instrumentId: string
): Promise<void> {
  await page.getByTestId('instrument-selector').click();
  await page.getByRole('textbox', {name: 'Search instruments'}).fill(query);
  const button = page.getByTestId(`instrument-star-${instrumentId}`);
  await expect(button).toHaveAttribute('data-starred', 'false');
  await button.click();
  await expect(button).toHaveAttribute('data-starred', 'true');
  await page.keyboard.press('Escape');
}

test('creates a list, stars from search, reorders and sections rows', async ({
  page,
}) => {
  await openTerminal(page);
  await openPanel(page, 'Watchlist');
  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-new').click();
  await page.getByTestId('watchlist-name-input').fill('Swing');
  await page.getByTestId('watchlist-name-save').click();
  await expect(page.getByTestId('watchlist-menu')).toContainText('Swing');

  await star(page, 'eth', 'mock:perp:ETHUSD');
  await star(page, 'sol', 'mock:perp:SOLUSD');
  await star(page, 'acme', 'mock:stock:ACME');
  await expect
    .poll(() => rowOrder(page))
    .toEqual(['mock:perp:ETHUSD', 'mock:perp:SOLUSD', 'mock:stock:ACME']);

  await page
    .getByTestId('watch-row-mock:stock:ACME')
    .dragTo(page.getByTestId('watch-row-mock:perp:ETHUSD'));
  await expect
    .poll(() => rowOrder(page))
    .toEqual(['mock:stock:ACME', 'mock:perp:ETHUSD', 'mock:perp:SOLUSD']);

  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-add-section').click();
  await page.getByTestId('watchlist-name-input').fill('Alts');
  await page.getByTestId('watchlist-name-save').click();
  await expect(page.getByTestId('watch-heading-Alts')).toBeVisible();
  await page.getByTestId('watch-row-menu-mock:perp:SOLUSD').click();
  await page.getByRole('menuitem', {name: 'Move to Alts'}).click();
  const afterHeading = page.locator(
    '[data-testid="watch-heading-Alts"] ~ [data-testid="watch-row-mock:perp:SOLUSD"]'
  );
  await expect(afterHeading).toHaveCount(1);

  // The lists are saved: a reload shows the same rows and section.
  await page.reload();
  await expect(page.locator('.terminal[data-ready="true"]')).toBeVisible();
  await openPanel(page, 'Watchlist');
  await expect(page.getByTestId('watchlist-menu')).toContainText('Swing');
  await expect(page.getByTestId('watch-heading-Alts')).toBeVisible();
  await expect
    .poll(() => rowOrder(page))
    .toEqual(['mock:stock:ACME', 'mock:perp:ETHUSD', 'mock:perp:SOLUSD']);
});

test('typing a letter on the chart opens the symbol search', async ({page}) => {
  await openTerminal(page);
  await firstCanvas(page).click({position: {x: 200, y: 150}});
  await page.keyboard.press('e');
  const box = page.getByRole('textbox', {name: 'Search instruments'});
  await expect(box).toBeVisible();
  await expect(box).toHaveValue('e');
  await expect(box).toBeFocused();
  await page.keyboard.type('th');
  await expect(
    page.getByTestId('instrument-option-mock:perp:ETHUSD')
  ).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.locator('.pane__symbol')).toHaveText('ETHUSD');
});
