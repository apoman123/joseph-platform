/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the news widget: the feed and
 * sentiment load for the selected ticker, the freshness note, the
 * refusal states, repeat removal, the refresh button and the browser
 * links.
 */

import {
  type MarketDataClient,
  type NewsItem,
  type NewsSummary,
  type SentimentReport,
} from '@joseph/contracts';
import {DemoMarketDataClient} from '@joseph/mock-provider';
import {screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  fakeMarketClient,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {NEWS_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Builds a news article.
 * @param title Headline.
 * @param url Canonical link.
 * @return Article.
 */
function item(title: string, url: string): NewsItem {
  return {
    title,
    url,
    published: '2026-12-20 14:00 UTC',
    summary: `${title} summary.`,
    source: 'Test wire',
  };
}

/**
 * Builds a news feed.
 * @param items Articles.
 * @param overrides Fields replacing the defaults.
 * @return Feed summary.
 */
function feed(
  items: NewsItem[],
  overrides: Partial<NewsSummary> = {}
): NewsSummary {
  return {
    symbol: 'BTCUSD',
    category: 'stocks',
    count: items.length,
    items,
    provider: 'marketaux',
    timestamp: '2026-12-20T14:00:00Z',
    note: null,
    ...overrides,
  };
}

/**
 * Builds a sentiment verdict.
 * @param overrides Fields replacing the defaults.
 * @return Sentiment report.
 */
function verdict(overrides: Partial<SentimentReport> = {}): SentimentReport {
  return {
    symbol: 'BTCUSD',
    sentiment_score: 0.45,
    sentiment_label: 'Bullish',
    posts_analyzed: 4,
    bullish_count: 3,
    bearish_count: 1,
    neutral_count: 0,
    top_posts: [
      {
        title: 'Bitcoin rallies past resistance',
        url: 'https://e.test/top',
        sentiment: 'bullish',
        source: 'Test wire',
        published: '2026-12-20 13:00 UTC',
      },
    ],
    sources: ['Marketaux news'],
    provider: 'marketaux',
    timestamp: '2026-12-20T14:00:00Z',
    note: null,
    ...overrides,
  };
}

/**
 * Renders the news widget over a market client.
 * @param market Market data client override.
 * @param instrumentId Initial selection.
 * @return Render result with context and disposer.
 */
async function renderNews(
  market: MarketDataClient,
  instrumentId = 'mock:perp:BTCUSD'
): Promise<RenderedFeature> {
  const result = await renderFeature(
    NEWS_FEATURE,
    'side-panel',
    undefined,
    createFakeContext({
      clients: {market},
      selection: {instrumentId},
    })
  );
  rendered = result;
  return result;
}

describe('news widget', () => {
  it('loads the feed and verdict of the selected ticker', async () => {
    const getNews = vi.fn(async () =>
      feed([item('Markets rally', 'https://e.test/a')])
    );
    const getSentiment = vi.fn(async () => verdict());
    await renderNews({...fakeMarketClient(), getNews, getSentiment});
    await screen.findByText('Markets rally');
    expect(getNews).toHaveBeenCalledWith({symbol: 'BTCUSD'});
    expect(getSentiment).toHaveBeenCalledWith('BTCUSD');
    expect(screen.getByTestId('news-symbol')).toHaveTextContent('BTCUSD');
    const sentiment = screen.getByTestId('news-sentiment');
    expect(within(sentiment).getByText('Bullish')).toBeInTheDocument();
    expect(within(sentiment).getByText('+0.45')).toBeInTheDocument();
    expect(screen.getByTestId('news-sentiment-counts')).toHaveTextContent(
      '3 bullish · 1 bearish · 0 neutral · 4 articles'
    );
    expect(
      within(sentiment).getByRole('link', {
        name: 'Bitcoin rallies past resistance',
      })
    ).toHaveAttribute('href', 'https://e.test/top');
  });

  it('opens article links in the browser, never in the terminal', async () => {
    await renderNews({
      ...fakeMarketClient(),
      getNews: async () => feed([item('Markets rally', 'https://e.test/a')]),
      getSentiment: async () => verdict(),
    });
    const link = await screen.findByRole('link', {name: 'Markets rally'});
    expect(link).toHaveAttribute('target', '_blank');
    expect(link).toHaveAttribute('rel', 'noopener noreferrer');
  });

  it('drops repeated articles', async () => {
    const repeat = item('Markets rally', 'https://e.test/a');
    const first = item('Markets rally', 'https://e.test/a');
    await renderNews({
      ...fakeMarketClient(),
      getNews: async () =>
        feed([first, repeat, item('Oil falls', 'https://e.test/b')]),
      getSentiment: async () => verdict(),
    });
    const list = await screen.findByTestId('news-list');
    expect(within(list).getAllByText('Markets rally')).toHaveLength(1);
    expect(within(list).getByText('Oil falls')).toBeInTheDocument();
  });

  it('shows the freshness note of a degraded feed', async () => {
    await renderNews({
      ...fakeMarketClient(),
      getNews: async () =>
        feed([], {
          count: 0,
          note: 'news stale: daily news budget exhausted or provider unreachable',
        }),
      getSentiment: async () => verdict({posts_analyzed: 0, top_posts: []}),
    });
    expect(await screen.findByTestId('news-note')).toHaveTextContent(
      /budget exhausted/
    );
    expect(screen.getByTestId('news-empty')).toHaveTextContent(
      'No news for BTCUSD.'
    );
  });

  it('shows the verdict note of a degraded sentiment report', async () => {
    await renderNews({
      ...fakeMarketClient(),
      getNews: async () => feed([item('Markets rally', 'https://e.test/a')]),
      getSentiment: async () =>
        verdict({note: 'sentiment unavailable: provider unreachable'}),
    });
    expect(await screen.findByTestId('news-sentiment-note')).toHaveTextContent(
      /provider unreachable/
    );
  });

  it('reports a failed request with the engine message', async () => {
    await renderNews({
      ...fakeMarketClient(),
      getNews: async () => {
        throw new Error('VENUE_UNAVAILABLE: Marketaux news is not configured');
      },
      getSentiment: async () => verdict(),
    });
    const error = await screen.findByTestId('news-error');
    expect(error).toHaveTextContent(/Marketaux news is not configured/);
    // The verdict that still arrived keeps showing.
    expect(screen.getByTestId('news-sentiment')).toBeInTheDocument();
  });

  it('refuses honestly in DEMO mode instead of fabricating headlines', async () => {
    await renderNews(new DemoMarketDataClient());
    const error = await screen.findByTestId('news-error');
    expect(error).toHaveTextContent(/connect the market engine/i);
    expect(screen.queryByTestId('news-list')).not.toBeInTheDocument();
  });

  it('explains when the engine serves no news routes', async () => {
    await renderNews(fakeMarketClient());
    expect(await screen.findByTestId('news-unavailable')).toHaveTextContent(
      'This engine does not serve licensed news.'
    );
  });

  it('explains when the selected instrument has no queryable ticker', async () => {
    await renderNews(fakeMarketClient(), 'nasdaq:stock:AA/PL');
    expect(await screen.findByTestId('news-unavailable')).toHaveTextContent(
      'News is not available for this instrument.'
    );
  });

  it('refetches on demand and when the selection changes', async () => {
    const getNews = vi.fn(async () =>
      feed([item('Markets rally', 'https://e.test/a')])
    );
    const getSentiment = vi.fn(async () => verdict());
    const result = await renderNews({
      ...fakeMarketClient(),
      getNews,
      getSentiment,
    });
    await screen.findByText('Markets rally');
    expect(getNews).toHaveBeenCalledTimes(1);
    await userEvent.setup().click(screen.getByTestId('news-refresh'));
    await waitFor(() => void expect(getNews).toHaveBeenCalledTimes(2));
    result.ctx.select({instrumentId: 'nasdaq:stock:AAPL'});
    await waitFor(
      () => void expect(getNews).toHaveBeenCalledWith({symbol: 'AAPL'})
    );
    await screen.findByText('AAPL', {}, {timeout: 2000});
    expect(getSentiment).toHaveBeenLastCalledWith('AAPL');
  });
});
