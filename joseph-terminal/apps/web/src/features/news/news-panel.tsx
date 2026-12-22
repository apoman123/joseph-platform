/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The news widget: the licensed news feed and the
 * news-driven sentiment verdict of the active chart's ticker. The feed
 * follows the selection, refreshes every five minutes and on demand,
 * drops repeated articles, and links open in the browser. A spent
 * Marketaux budget degrades to the engine's freshness note; DEMO mode
 * refuses honestly instead of fabricating headlines.
 */

'use client';
import {type NewsSummary, type SentimentReport} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {type ReactElement, useEffect, useRef, useState} from 'react';
import {useStore, type WebSlotProps} from '../../shell/react-bindings';
import {
  dedupeRepeats,
  formatScore,
  symbolOf,
  tickerLabel,
  verdictBadge,
} from './news-model';
import styles from './news.module.css';

/** News refresh cadence in milliseconds (every 5 minutes). */
const REFRESH_MS = 5 * 60_000;

/** The widget's loaded state. */
interface NewsState {
  /** Ticker the loaded data belongs to, or null. */
  symbol: string | null;
  /** Whether a request is in flight. */
  loading: boolean;
  /** The loaded feed, or null. */
  news: NewsSummary | null;
  /** The loaded verdict, or null. */
  sentiment: SentimentReport | null;
  /** Message of the last failed request, or null. */
  error: string | null;
  /** Why neither route can run here, or null. */
  unavailable: string | null;
}

/** The initial state: loading the selected instrument's news. */
const INITIAL: NewsState = {
  symbol: null,
  loading: true,
  news: null,
  sentiment: null,
  error: null,
  unavailable: null,
};

/**
 * Renders the news widget of the active instrument.
 * @param props Slot props carrying the feature context.
 * @return Panel.
 */
export function NewsPanel({ctx}: WebSlotProps): ReactElement {
  const selection = useStore(ctx.selection);
  const [state, setState] = useState<NewsState>(INITIAL);
  // The interval and the refresh button call the latest load through
  // this ref; the effect only restarts on selection changes.
  const loadRef = useRef<() => void>(() => undefined);

  useEffect(() => {
    let alive = true;
    const market = ctx.clients.market;
    const readNews = market.getNews;
    const readSentiment = market.getSentiment;
    const symbol = symbolOf(selection.instrumentId);
    if (!symbol || !readNews || !readSentiment) {
      loadRef.current = () => undefined;
      setState({
        symbol: symbol ?? null,
        loading: false,
        news: null,
        sentiment: null,
        error: null,
        unavailable: !symbol
          ? translate(
              'News is not available for this instrument.',
              'features-other'
            )
          : translate(
              'This engine does not serve licensed news.',
              'features-other'
            ),
      });
      return;
    }
    const load = () => {
      setState(current => ({...current, loading: true, error: null}));
      void Promise.allSettled([
        readNews.call(market, {symbol}),
        readSentiment.call(market, symbol),
      ]).then(([feed, verdict]) => {
        if (!alive) return;
        const reason =
          feed.status === 'rejected'
            ? feed.reason
            : verdict.status === 'rejected'
              ? verdict.reason
              : null;
        setState({
          symbol,
          loading: false,
          news: feed.status === 'fulfilled' ? feed.value : null,
          sentiment: verdict.status === 'fulfilled' ? verdict.value : null,
          error:
            reason === null
              ? null
              : reason instanceof Error
                ? reason.message
                : translate('Request failed', 'features-other'),
          unavailable: null,
        });
      });
    };
    loadRef.current = load;
    load();
    const timer = setInterval(load, REFRESH_MS);
    return () => {
      alive = false;
      clearInterval(timer);
      loadRef.current = () => undefined;
    };
  }, [ctx, selection.instrumentId]);

  const items = state.news ? dedupeRepeats(state.news.items) : [];
  const sentiment = state.sentiment;
  return (
    <div className={styles.panel} data-testid="news-panel">
      <header className={styles.head}>
        <div>
          <h2 data-testid="news-symbol">
            {tickerLabel(selection.instrumentId)}
          </h2>
          <p className="j-muted">
            {translate('Licensed news · Marketaux', 'features-other')}
          </p>
        </div>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          data-testid="news-refresh"
          aria-label={translate('Refresh news', 'features-other')}
          title={translate(
            'Refresh news; the feed also refreshes every 5 minutes',
            'features-other'
          )}
          disabled={state.loading}
          onClick={() => void loadRef.current()}
        >
          {state.loading ? (
            <span className={styles.spinner} aria-hidden="true" />
          ) : (
            translate('Refresh', 'features-other')
          )}
        </button>
      </header>
      {state.error && (
        <div
          className="j-notice j-notice--danger"
          role="alert"
          data-testid="news-error"
        >
          {translate('Couldn’t load news: {{error}}', 'features-other', {
            error: state.error,
          })}
        </div>
      )}
      {state.unavailable && (
        <p className="j-muted" data-testid="news-unavailable">
          {state.unavailable}
        </p>
      )}
      {state.news?.note && (
        <div
          className="j-notice j-notice--warning"
          role="status"
          data-testid="news-note"
        >
          {state.news.note}
        </div>
      )}
      {sentiment && (
        <section
          className={styles.verdict}
          aria-label={translate('News sentiment', 'features-other')}
          data-testid="news-sentiment"
        >
          <div className={styles.verdictRow}>
            <span
              className={`j-badge ${verdictBadge(sentiment.sentiment_label)}`}
            >
              {sentiment.sentiment_label}
            </span>
            <span
              className={`j-tabular ${sentiment.sentiment_score < 0 ? 'j-neg' : 'j-pos'}`}
            >
              {formatScore(sentiment.sentiment_score)}
            </span>
          </div>
          <p className="j-muted" data-testid="news-sentiment-counts">
            {translate(
              '{{bullish}} bullish · {{bearish}} bearish · {{neutral}} neutral · {{articles}} articles',
              'features-other',
              {
                bullish: sentiment.bullish_count,
                bearish: sentiment.bearish_count,
                neutral: sentiment.neutral_count,
                articles: sentiment.posts_analyzed,
              }
            )}
          </p>
          {sentiment.note && (
            <div
              className="j-notice j-notice--warning"
              role="status"
              data-testid="news-sentiment-note"
            >
              {sentiment.note}
            </div>
          )}
          {sentiment.top_posts.length > 0 && (
            <ul className={styles.posts}>
              {sentiment.top_posts.map(post => (
                <li key={`${post.url}|${post.title}`} className={styles.post}>
                  <span
                    className={styles.dot}
                    data-tone={post.sentiment}
                    aria-hidden="true"
                  />
                  <a href={post.url} target="_blank" rel="noopener noreferrer">
                    {post.title}
                  </a>
                  <span className="j-muted"> — {post.source}</span>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
      {state.loading && !state.news && !state.error && (
        <p className="j-muted" data-testid="news-loading">
          {translate('Loading news…', 'features-other')}
        </p>
      )}
      {state.news && (
        <section aria-label={translate('News feed', 'features-other')}>
          {items.length > 0 ? (
            <ul className={styles.list} data-testid="news-list">
              {items.map(item => (
                <li key={item.url || item.title} className={styles.item}>
                  <a
                    className={styles.title}
                    href={item.url}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    {item.title}
                  </a>
                  <p className={`j-muted ${styles.meta}`}>
                    {item.source}
                    {item.published ? ` · ${item.published}` : ''}
                  </p>
                  {item.summary && (
                    <p className={styles.summary}>{item.summary}</p>
                  )}
                </li>
              ))}
            </ul>
          ) : (
            !state.error && (
              <p className="j-muted" data-testid="news-empty">
                {translate('No news for {{symbol}}.', 'features-other', {
                  symbol: state.symbol,
                })}
              </p>
            )
          )}
        </section>
      )}
    </div>
  );
}
