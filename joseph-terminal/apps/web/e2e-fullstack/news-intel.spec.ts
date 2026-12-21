/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Full stack: the news and sentiment widget and the
 * extended-hours quote against the real engine without provider keys.
 * The e2e environment has no Marketaux key and no Alpaca keys, so the
 * engine must degrade honestly: the news routes answer 503
 * `VENUE_UNAVAILABLE` naming the environment variables to set, the
 * widget surfaces that error and renders no headline, note or sentiment
 * score, and the extended-hours route refuses the same way. DEMO mode's
 * refusal is covered by the main suite.
 */

import {expect} from '@playwright/test';
import {test} from './fixtures';
import {API, TOKEN} from '../playwright.fullstack.config';
import {loadTerminal, openPanel} from '../e2e/trading-helpers';

/** Authorization header for calling the engine directly. */
const AUTH = {Authorization: `Bearer ${TOKEN}`};

test('the news widget surfaces the unconfigured-feed refusal', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'News');
  const panel = page.getByTestId('news-panel');
  await expect(panel).toBeVisible();

  // The engine's 503 reaches the widget as an honest error naming the key.
  const error = page.getByTestId('news-error');
  await expect(error).toBeVisible();
  await expect(error).toContainText(/VENUE_UNAVAILABLE/);
  await expect(error).toContainText(/JOSEPH_MARKETAUX_API_KEY/);

  // Nothing is fabricated: no headlines, no verdict, no freshness note.
  await expect(page.getByTestId('news-list')).toHaveCount(0);
  await expect(page.getByTestId('news-sentiment')).toHaveCount(0);
  await expect(page.getByTestId('news-note')).toHaveCount(0);
  await expect(page.getByTestId('news-empty')).toHaveCount(0);
});

test('the market-intel routes refuse without provider keys', async ({
  request,
}) => {
  const market = API.NEXT_PUBLIC_MARKET_API_URL;

  // The licensed news feed and its sentiment verdict: 503
  // VENUE_UNAVAILABLE naming the Marketaux key.
  const news = await request.get(`${market}/v1/news`, {
    headers: AUTH,
    params: {symbol: 'BTC'},
  });
  expect(news.status()).toBe(503);
  const newsBody = (await news.json()) as {code: string; message: string};
  expect(newsBody.code).toBe('VENUE_UNAVAILABLE');
  expect(newsBody.message).toMatch(/JOSEPH_MARKETAUX_API_KEY/);

  const sentiment = await request.get(`${market}/v1/news/sentiment`, {
    headers: AUTH,
    params: {symbol: 'BTC'},
  });
  expect(sentiment.status()).toBe(503);
  const sentimentBody = (await sentiment.json()) as {
    code: string;
    message: string;
  };
  expect(sentimentBody.code).toBe('VENUE_UNAVAILABLE');
  expect(sentimentBody.message).toMatch(/JOSEPH_MARKETAUX_API_KEY/);

  // The extended-hours quote: the same honest refusal, naming the Alpaca
  // keys and the US venues.
  const extended = await request.get(`${market}/v1/quotes/extended-hours`, {
    headers: AUTH,
    params: {symbol: 'AAPL'},
  });
  expect(extended.status()).toBe(503);
  const extendedBody = (await extended.json()) as {
    code: string;
    message: string;
  };
  expect(extendedBody.code).toBe('VENUE_UNAVAILABLE');
  expect(extendedBody.message).toMatch(/JOSEPH_ALPACA_KEY_ID/);
  expect(extendedBody.message).toMatch(/nasdaq, nyse or cboe/);
});
