/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests in DEMO mode for the news and sentiment
 * widget. The e2e environment has no Marketaux key and DEMO has no engine
 * to read licensed headlines from, so the widget must refuse honestly:
 * an actionable error naming the engine and the key, and never a single
 * fabricated headline, note or sentiment score. The engine-backed
 * degradation is covered by the fullstack suite.
 */

import {expect, test} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

test('the news widget refuses DEMO headlines honestly', async ({page}) => {
  await loadTerminal(page);
  await openPanel(page, 'News');
  const panel = page.getByTestId('news-panel');
  await expect(panel).toBeVisible();
  // The widget follows the chart's symbol.
  await expect(page.getByTestId('news-symbol')).toHaveText('BTCUSD');

  // The refusal: the engine and its key, named.
  const error = page.getByTestId('news-error');
  await expect(error).toBeVisible();
  await expect(error).toContainText(/load news/);
  await expect(error).toContainText(
    /Licensed news for BTCUSD comes from the market engine's Marketaux feed/
  );
  await expect(error).toContainText(/JOSEPH_MARKETAUX_API_KEY/);
  await expect(error).toContainText(/DEMO mode does not fabricate headlines/);

  // Nothing fabricated: no headlines, no sentiment verdict, no note.
  await expect(page.getByTestId('news-list')).toHaveCount(0);
  await expect(page.getByTestId('news-sentiment')).toHaveCount(0);
  await expect(page.getByTestId('news-note')).toHaveCount(0);
  await expect(page.getByTestId('news-empty')).toHaveCount(0);
  await page.screenshot({path: 'test-results/news-demo-refusal.png'});

  // A refresh runs again and refuses again — the state stays honest.
  await page.getByTestId('news-refresh').click();
  await expect(error).toBeVisible();
  await expect(page.getByTestId('news-list')).toHaveCount(0);
});
