/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The order-flow widget: the depth ladder of the selected
 * instrument's venue book — ask and bid rows with sizes and running
 * totals, the spread and mid readout and a Live/Stale status. It
 * follows the chart's symbol like the news widget, merges the Rust
 * engine's `orderbook` stream with a paced REST refresh (the Python
 * engine refuses the book channel and DEMO serves the made-up ladder
 * over REST), batches redraws through one animation frame, and answers
 * a market without a book with the OpenTern DOM's own sentence.
 */

'use client';
import {type OrderBook, type StreamStatus} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {type ReactElement, useEffect, useRef, useState} from 'react';
import {formatAge} from '../../shell/format';
import {useStore, type WebSlotProps} from '../../shell/react-bindings';
import {
  buildLadder,
  feedStatus,
  mergeBook,
  refusalText,
  spreadAndMid,
  statusBadge,
  statusLabel,
  symbolLabel,
  venueLabel,
  type LadderRow,
} from './order-flow-model';
import styles from './order-flow.module.css';

/** REST refresh cadence in milliseconds; the market panel's cadence. */
const REFRESH_MS = 5_000;

/**
 * Schedules one redraw frame, with a timer fallback where rAF is absent.
 * The handle is never cancelled: the effect's alive guard drops late
 * frames, so a pending one is harmless.
 * @param callback The frame's work.
 */
function scheduleFrame(callback: () => void): void {
  if (typeof requestAnimationFrame === 'function') {
    requestAnimationFrame(callback);
    return;
  }
  setTimeout(callback, 16);
}

/** The widget's loaded state. */
interface OrderFlowState {
  /** Instrument the loaded data belongs to, or null. */
  instrumentId: string | null;
  /** Whether a request is in flight. */
  loading: boolean;
  /** The displayed book, or null. */
  book: OrderBook | null;
  /** Message of the last failed request, or null. */
  error: string | null;
  /** The no-book refusal text, or null. */
  noBook: string | null;
  /** Why this engine serves no book route here, or null. */
  unavailable: string | null;
  /** The stream's last refusal, or null while the stream serves books. */
  streamNote: string | null;
  /** The stream connection status, or null before it reports one. */
  streamStatus: StreamStatus | null;
}

/** The initial state: loading the selected instrument's book. */
const INITIAL: OrderFlowState = {
  instrumentId: null,
  loading: true,
  book: null,
  error: null,
  noBook: null,
  unavailable: null,
  streamNote: null,
  streamStatus: null,
};

/**
 * Renders one price row of the ladder: the depth bar behind, then the
 * price, the size and the side's running total.
 * @param props The row to render.
 * @return List item.
 */
function LadderRowView({row}: {row: LadderRow}): ReactElement {
  return (
    <li
      className={styles.row}
      data-side={row.side}
      data-testid="order-flow-row"
    >
      <span
        className={styles.bar}
        style={{width: `${row.barPercent}%`}}
        aria-hidden="true"
      />
      <span className={styles.price} data-side={row.side}>
        {row.price}
      </span>
      <span className={`j-tabular ${styles.size}`}>{row.size}</span>
      <span className={`j-tabular ${styles.total}`}>{row.cumulative}</span>
    </li>
  );
}

/**
 * Renders the order-flow depth ladder of the active instrument. The
 * widget runs only while its tab is open: mounting subscribes to the
 * book, unmounting releases it (the OpenTern DOM ran only while open).
 * @param props Slot props carrying the feature context.
 * @return Panel.
 */
export function OrderFlowPanel({ctx}: WebSlotProps): ReactElement {
  const selection = useStore(ctx.selection);
  const [state, setState] = useState<OrderFlowState>(INITIAL);
  // The status line ages the book on its own clock: a quiet stream must
  // still turn Live into Stale after 5 s.
  const [nowMs, setNowMs] = useState(() => Date.now());
  // Stream updates batch through one frame; the ref holds the latest.
  const pendingRef = useRef<OrderBook | null>(null);
  // The interval and the refresh button call the latest load through
  // this ref; the effect only restarts on selection changes.
  const loadRef = useRef<() => void>(() => undefined);
  const instrumentId = selection.instrumentId;

  useEffect(() => {
    let alive = true;
    // A market the engine serves no book for is never polled again while
    // it stays selected.
    let halted = false;
    const market = ctx.clients.market;
    const readBook = market.getOrderBook;
    pendingRef.current = null;
    setState({
      ...INITIAL,
      instrumentId,
      unavailable:
        typeof readBook === 'function'
          ? null
          : translate(
              'This engine does not serve order books.',
              'features-other'
            ),
    });
    if (typeof readBook !== 'function') {
      loadRef.current = () => undefined;
      return () => {
        alive = false;
      };
    }
    const publish = (book: OrderBook) => {
      pendingRef.current = book;
      scheduleFrame(() => {
        const next = pendingRef.current;
        pendingRef.current = null;
        if (!alive || next === null) return;
        setState(current =>
          current.instrumentId !== instrumentId
            ? current
            : {
                ...current,
                book: mergeBook(current.book, next),
                loading: false,
                error: null,
                noBook: null,
              }
        );
      });
    };
    const load = () => {
      if (halted) return;
      setState(current => ({...current, loading: true, error: null}));
      readBook
        .call(market, instrumentId)
        .then(book => {
          if (alive) publish(book);
        })
        .catch((error: unknown) => {
          if (!alive) return;
          const refusal = refusalText(error);
          if (refusal !== null) {
            halted = true;
            setState(current => ({
              ...current,
              loading: false,
              book: null,
              error: null,
              noBook: refusal,
            }));
            return;
          }
          setState(current => ({
            ...current,
            loading: false,
            error:
              error instanceof Error
                ? error.message
                : translate('Request failed', 'features-other'),
          }));
        });
    };
    loadRef.current = load;
    load();
    const unsubscribe = ctx.clients.marketStream.subscribe(
      [{channel: 'orderbook', instrument_id: instrumentId}],
      envelope => {
        if (!alive) return;
        if (envelope.type === 'orderbook.updated') {
          // The stream contract types payloads loosely; an
          // `orderbook.updated` payload is an OrderBook, and it is
          // checked against this instrument below.
          const book = envelope.payload as unknown as OrderBook;
          if (book.instrument_id !== instrumentId) return;
          publish(book);
          return;
        }
        if (envelope.type === 'error') {
          // The Python engine refuses the book channel and the Rust
          // engine answers a failed subscription here; the REST refresh
          // keeps the ladder alive either way.
          const note = (envelope.payload as {message?: string}).message;
          setState(current => ({
            ...current,
            streamNote:
              note ??
              translate(
                'The order-book stream refused the subscription.',
                'features-other'
              ),
          }));
          return;
        }
        if (envelope.type === 'snapshot_required') {
          // The resume point cannot replay: refetch, as the chart feed.
          load();
        }
      }
    );
    const offStatus = ctx.clients.marketStream.onStatus(status => {
      if (alive) setState(current => ({...current, streamStatus: status}));
    });
    const timer = setInterval(() => void load(), REFRESH_MS);
    return () => {
      alive = false;
      offStatus();
      unsubscribe();
      clearInterval(timer);
      loadRef.current = () => undefined;
    };
  }, [ctx, instrumentId]);

  useEffect(() => {
    const timer = setInterval(() => void setNowMs(Date.now()), 1_000);
    return () => void clearInterval(timer);
  }, []);

  const ladder = state.book ? buildLadder(state.book) : null;
  const readout = state.book ? spreadAndMid(state.book) : null;
  const status = feedStatus(state.book, state.streamStatus, nowMs);
  const venue = venueLabel(instrumentId);
  const provenance = [venue, state.book?.source].filter(
    (part): part is string => Boolean(part)
  );
  const empty =
    ladder !== null && ladder.asks.length === 0 && ladder.bids.length === 0;
  return (
    <div className={styles.panel} data-testid="order-flow-panel">
      <header className={styles.head}>
        <div>
          <h2 data-testid="order-flow-symbol">{symbolLabel(instrumentId)}</h2>
          {provenance.length > 0 && (
            <p className="j-muted" data-testid="order-flow-venue">
              {provenance.join(' · ')}
            </p>
          )}
        </div>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          data-testid="order-flow-refresh"
          aria-label={translate('Refresh order book', 'features-other')}
          title={translate(
            'Refresh the book; it also refreshes every 5 seconds',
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
      <div className={styles.statusRow} data-testid="order-flow-status">
        <span className={`j-badge ${statusBadge(status)}`}>
          {statusLabel(status)}
        </span>
        {state.book && (
          <span className="j-muted">
            {formatAge(Math.max(0, nowMs - state.book.received_at_ms))}
          </span>
        )}
      </div>
      {state.error && (
        <div
          className="j-notice j-notice--danger"
          role="alert"
          data-testid="order-flow-error"
        >
          {translate('Couldn’t load the book: {{error}}', 'features-other', {
            error: state.error,
          })}
        </div>
      )}
      {state.noBook && (
        <p className="j-muted" data-testid="order-flow-no-book">
          {state.noBook}
        </p>
      )}
      {state.unavailable && (
        <p className="j-muted" data-testid="order-flow-unavailable">
          {state.unavailable}
        </p>
      )}
      {state.streamNote && state.book && (
        <div
          className="j-notice j-notice--warning"
          role="status"
          data-testid="order-flow-stream-note"
        >
          {state.streamNote} —{' '}
          {translate('refreshing over REST every 5 s.', 'features-other')}
        </div>
      )}
      {state.loading &&
        !state.book &&
        !state.error &&
        !state.noBook &&
        !state.unavailable && (
          <p className="j-muted" data-testid="order-flow-loading">
            {translate('Loading order book…', 'features-other')}
          </p>
        )}
      {state.book && empty && (
        <p className="j-muted" data-testid="order-flow-empty">
          {translate('No book levels for {{symbol}}.', 'features-other', {
            symbol: symbolLabel(instrumentId),
          })}
        </p>
      )}
      {ladder && !empty && (
        <div className={styles.ladder} data-testid="order-flow-ladder">
          <div className={styles.headRow} data-testid="order-flow-head">
            <span>{translate('Price', 'features-other')}</span>
            <span className={styles.headEnd}>
              {translate('Size', 'features-other')}
            </span>
            <span className={styles.headEnd}>
              {translate('Total', 'features-other')}
            </span>
          </div>
          <ul className={styles.side} data-side="ask">
            {[...ladder.asks].reverse().map(row => (
              <LadderRowView key={row.price} row={row} />
            ))}
          </ul>
          {readout && (
            <div
              className={styles.spreadRow}
              data-testid="order-flow-spread-row"
            >
              <span className="j-muted">
                {translate('Mid', 'features-other')}
              </span>
              <span className="j-tabular" data-testid="order-flow-mid">
                {readout.mid}
              </span>
              <span className="j-muted">
                {translate('Spread', 'features-other')}
              </span>
              <span className="j-tabular" data-testid="order-flow-spread">
                {readout.spread}
                {readout.spreadPct === null ? '' : ` (${readout.spreadPct}%)`}
              </span>
            </div>
          )}
          <ul className={styles.side} data-side="bid">
            {ladder.bids.map(row => (
              <LadderRowView key={row.price} row={row} />
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
