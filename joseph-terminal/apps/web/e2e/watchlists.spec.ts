/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser coverage of named watchlists and the symbol search
 * (DEMO mode): create a list, star instruments into it from the search,
 * reorder rows by dragging, add a section and move a row into it, open the
 * search by typing a letter on the chart, flag rows per symbol (left-edge
 * glyph or the row menu, shared across lists), star from the panel's own
 * search with Shift+Enter, and the US extended-hours badge's silent
 * hiding when no session feed exists.
 */

import {expect, test, type Page} from '@playwright/test';
import {firstCanvas, openTerminal} from './support';
import {openPanel} from './trading-helpers';

/**
 * Returns the instrument ids of the watchlist rows in display order. The
 * `tr` prefix keeps the rows' own controls (the flag glyph and the row
 * menu buttons, whose ids also start with `watch-row-`) out of the list.
 * @param page Page.
 * @return Instrument ids.
 */
async function rowOrder(page: Page): Promise<string[]> {
  const ids = await page
    .locator('tr[data-testid^="watch-row-"]')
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

test('flags rows per symbol, shares them across lists and persists them', async ({
  page,
}) => {
  await openTerminal(page);
  await openPanel(page, 'Watchlist');
  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-new').click();
  await page.getByTestId('watchlist-name-input').fill('Flags');
  await page.getByTestId('watchlist-name-save').click();

  await star(page, 'eth', 'mock:perp:ETHUSD');
  await star(page, 'sol', 'mock:perp:SOLUSD');
  await expect(page.getByTestId('watch-row-mock:perp:ETHUSD')).toBeVisible();
  await expect(page.getByTestId('watch-row-mock:perp:SOLUSD')).toBeVisible();

  // The left-edge glyph opens the colour menu; Red sets the flag.
  const ethFlag = page.getByTestId('watch-row-flag-mock:perp:ETHUSD');
  await expect(ethFlag).toHaveAttribute('data-flagged', 'false');
  await ethFlag.click();
  await page.getByTestId('watch-flag-color-red').click();
  await expect(ethFlag).toHaveAttribute('data-flagged', 'true');
  await expect(ethFlag).toHaveAttribute(
    'aria-label',
    'Remove the Red flag from mock:perp:ETHUSD'
  );

  // The row menu flags another row in another colour.
  await page.getByTestId('watch-row-menu-mock:perp:SOLUSD').click();
  await page.getByTestId('watch-row-flag-item-mock:perp:SOLUSD').click();
  await page.getByTestId('watch-flag-color-yellow').click();
  const solFlag = page.getByTestId('watch-row-flag-mock:perp:SOLUSD');
  await expect(solFlag).toHaveAttribute(
    'aria-label',
    'Remove the Yellow flag from mock:perp:SOLUSD'
  );

  // The flags ride with the feature settings: a reload keeps them.
  await page.waitForTimeout(700);
  await page.reload();
  await expect(page.locator('.terminal[data-ready="true"]')).toBeVisible();
  await openPanel(page, 'Watchlist');
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:ETHUSD')
  ).toHaveAttribute('aria-label', 'Remove the Red flag from mock:perp:ETHUSD');
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:SOLUSD')
  ).toHaveAttribute(
    'aria-label',
    'Remove the Yellow flag from mock:perp:SOLUSD'
  );

  // One flag per symbol, shown in every list: ETHUSD joins a second list
  // carrying its Red flag.
  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-new').click();
  await page.getByTestId('watchlist-name-input').fill('Second');
  await page.getByTestId('watchlist-name-save').click();
  await star(page, 'eth', 'mock:perp:ETHUSD');
  await expect(page.getByTestId('watch-row-mock:perp:ETHUSD')).toBeVisible();
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:ETHUSD')
  ).toHaveAttribute('aria-label', 'Remove the Red flag from mock:perp:ETHUSD');

  // Clicking the set flag removes it — in every list of the symbol.
  await page.getByTestId('watch-row-flag-mock:perp:ETHUSD').click();
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:ETHUSD')
  ).toHaveAttribute('data-flagged', 'false');
  await page.getByTestId('watchlist-tab-Flags').click();
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:ETHUSD')
  ).toHaveAttribute('data-flagged', 'false');
  await expect(
    page.getByTestId('watch-row-flag-mock:perp:SOLUSD')
  ).toHaveAttribute('data-flagged', 'true');
});

test('the panel search stars results and Shift+Enter stars the first', async ({
  page,
}) => {
  await openTerminal(page);
  await openPanel(page, 'Watchlist');
  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-new').click();
  await page.getByTestId('watchlist-name-input').fill('Search');
  await page.getByTestId('watchlist-name-save').click();

  // The panel's own search input (id, no test id): the star toggles the
  // result into the open list.
  const search = page.locator('#watchlist-search');
  await search.fill('acme');
  const acmeStar = page.getByTestId('watch-star-mock:stock:ACME');
  await expect(acmeStar).toHaveAttribute('data-starred', 'false');
  await acmeStar.click();
  await expect(acmeStar).toHaveAttribute('data-starred', 'true');
  await expect(page.getByTestId('watch-row-mock:stock:ACME')).toBeVisible();
  // Starring again removes the row.
  await acmeStar.click();
  await expect(page.getByTestId('watch-row-mock:stock:ACME')).toHaveCount(0);
  await expect(acmeStar).toHaveAttribute('data-starred', 'false');

  // Shift+Enter stars the first result, like the symbol search.
  await search.fill('tltd');
  await expect(page.getByTestId('watch-star-mock:etf:TLTD')).toHaveAttribute(
    'data-starred',
    'false'
  );
  await search.press('Shift+Enter');
  await expect(page.getByTestId('watch-star-mock:etf:TLTD')).toHaveAttribute(
    'data-starred',
    'true'
  );
  await expect(page.getByTestId('watch-row-mock:etf:TLTD')).toBeVisible();
  // Plain Enter adds the first result to the list; wait for the results
  // to refresh (the search debounces 200 ms) before the keystroke.
  await search.fill('sol');
  await expect(page.getByTestId('watch-star-mock:perp:SOLUSD')).toBeVisible();
  await search.press('Enter');
  await expect(page.getByTestId('watch-row-mock:perp:SOLUSD')).toBeVisible();
});

test('US session badges stay hidden without a session feed', async ({page}) => {
  await openTerminal(page);
  await openPanel(page, 'Watchlist');
  await page.getByTestId('watchlist-menu').click();
  await page.getByTestId('watchlist-new').click();
  await page.getByTestId('watchlist-name-input').fill('US');
  await page.getByTestId('watchlist-name-save').click();
  await star(page, 'acme', 'mock:stock:ACME');
  await expect(page.getByTestId('watch-row-mock:stock:ACME')).toBeVisible();
  // The DEMO client serves no extended-hours route, so the badge hides
  // silently: no session glyph, no error notice, the row renders.
  await expect(page.locator('[data-testid^="watch-ext-"]')).toHaveCount(0);
  await expect(page.getByText(/Prices could not be refreshed/)).toHaveCount(0);
  await expect(
    page.getByTestId('watch-row-flag-mock:stock:ACME')
  ).toBeVisible();
});
