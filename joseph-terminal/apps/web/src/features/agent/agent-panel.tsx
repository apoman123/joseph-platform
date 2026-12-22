/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent panel: the read-only status of the local
 * agent bridge beside the chart, a status board over the market feeds,
 * positions and alert jobs the terminal's existing clients already
 * serve, and the Tier-2 conversation below them. The status is read
 * through a wired client when composition provides one; DEMO refuses
 * honestly, a hosted web terminal shows the desktop-required state,
 * and the panel refreshes every minute and on demand. The conversation
 * renders from the feature-level session passed in by the feature, so
 * the thread survives tab switches.
 */

'use client';
import {type AgentStatus} from '@joseph/contracts';
import {type ReactElement, useEffect, useRef, useState} from 'react';
import {useOptionalRuntime} from '../../shell/runtime-context';
import {
  useStore,
  type WebSlotProps,
  type WebView,
} from '../../shell/react-bindings';
import {
  alertSentence,
  boardRow,
  feedSentence,
  positionSentence,
  resolveAgentStatus,
  selectionSentence,
  statusBadge,
  statusLabel,
  statusSentence,
  statusView,
  type BoardRow,
} from './agent-model';
import type {AgentChatSession} from './agent-chat-session';
import {AgentConversation} from './agent-conversation';
import styles from './agent.module.css';

/** The panel's refresh cadence in milliseconds (every minute). */
const REFRESH_MS = 60_000;

/** The panel's loaded state. */
interface AgentPanelState {
  /** Whether a status read is in flight. */
  loading: boolean;
  /** The last resolved agent status, or null. */
  status: AgentStatus | null;
  /** The last read's error message, or null. */
  error: string | null;
  /** The feeds row's settled read, or null before it lands. */
  feeds: BoardRow | null;
  /** The positions row's settled read, or null before it lands. */
  positions: BoardRow | null;
  /** The alerts row's settled read, or null before it lands. */
  alerts: BoardRow | null;
}

/** The initial state: loading the agent status and the board. */
const INITIAL: AgentPanelState = {
  loading: true,
  status: null,
  error: null,
  feeds: null,
  positions: null,
  alerts: null,
};

/**
 * Returns a board row's answer text: the settled sentence, or the
 * loading placeholder before the first read lands.
 * @param row The settled row, or null.
 * @return The text to render.
 */
function answerText(row: BoardRow | null): string {
  if (row === null) return 'Loading…';
  return row.error ?? row.answer ?? '';
}

/**
 * Renders the agent panel of the terminal.
 * @param props Slot props carrying the feature context and the
 *     feature-level conversation session.
 * @return Panel.
 */
export function AgentPanel({
  ctx,
  session,
}: WebSlotProps & {session: AgentChatSession}): ReactElement {
  const selection = useStore(ctx.selection);
  const runtime = useOptionalRuntime();
  const [state, setState] = useState<AgentPanelState>(INITIAL);
  // The interval and the refresh button call the latest load through
  // this ref; the effect only restarts on account changes.
  const loadRef = useRef<() => void>(() => undefined);

  useEffect(() => {
    let alive = true;
    const desktop = runtime?.desktop ?? null;
    const load = () => {
      setState(current => ({...current, loading: true, error: null}));
      void resolveAgentStatus({
        client: ctx.clients.agentStatus,
        demo: ctx.clients.demo,
        desktop,
        now: Date.now,
      })
        .then(status => {
          if (!alive) return;
          setState(current => ({
            ...current,
            loading: false,
            status,
            error: null,
          }));
        })
        .catch((error: unknown) => {
          if (!alive) return;
          setState(current => ({
            ...current,
            loading: false,
            error: error instanceof Error ? error.message : String(error),
          }));
        });
      void Promise.allSettled([
        ctx.clients.market.listVenues(),
        ctx.clients.execution.listPositions(selection.accountId ?? undefined),
        ctx.clients.scripts.alerts(),
      ]).then(([feeds, positions, alerts]) => {
        if (!alive) return;
        setState(current => ({
          ...current,
          feeds: boardRow(feeds, 'feed status', value =>
            feedSentence(value.venues.map(venue => venue.health))
          ),
          positions: boardRow(positions, 'positions', value =>
            positionSentence(value.positions)
          ),
          alerts: boardRow(alerts, 'alert jobs', alertSentence),
        }));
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
  }, [ctx, runtime, selection.accountId]);

  const view = statusView(state.status, state.error, Date.now());
  const attention = view === 'unavailable' || view === 'error';
  return (
    <div className={styles.panel} data-testid="agent-panel">
      <header className={styles.head}>
        <div>
          <h2 data-testid="agent-title">
            Agent
            {attention && (
              <span
                className={styles.dot}
                data-testid="agent-attention"
                aria-hidden="true"
              />
            )}
          </h2>
          <p className="j-muted">
            Status and conversation of the local agent bridge.
          </p>
        </div>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          data-testid="agent-refresh"
          aria-label="Refresh agent status"
          title="Refresh the agent status; it also refreshes every minute"
          disabled={state.loading}
          onClick={() => void loadRef.current()}
        >
          {state.loading ? (
            <span className={styles.spinner} aria-hidden="true" />
          ) : (
            'Refresh'
          )}
        </button>
      </header>
      {state.error !== null && (
        <div
          className="j-notice j-notice--danger"
          role="alert"
          data-testid="agent-error"
        >
          Couldn’t read the agent status: {state.error}
        </div>
      )}
      {state.status === null ? (
        state.error === null && (
          <p className="j-muted" data-testid="agent-loading">
            Loading the agent status…
          </p>
        )
      ) : (
        <div className={styles.statusRow} data-testid="agent-status">
          <span className={`j-badge ${statusBadge(view)}`}>
            {statusLabel(view)}
          </span>
          <span className="j-muted">{statusSentence(state.status)}</span>
        </div>
      )}
      <section
        className={styles.board}
        aria-label="Terminal status"
        data-testid="agent-board"
      >
        <div className={styles.row} data-testid="agent-row-feeds">
          <p className={styles.question}>How are the market feeds?</p>
          <p className="j-muted">{answerText(state.feeds)}</p>
        </div>
        <div className={styles.row} data-testid="agent-row-positions">
          <p className={styles.question}>What positions are open?</p>
          <p className="j-muted">{answerText(state.positions)}</p>
        </div>
        <div className={styles.row} data-testid="agent-row-alerts">
          <p className={styles.question}>Are any alert jobs armed?</p>
          <p className="j-muted">{answerText(state.alerts)}</p>
        </div>
        <div className={styles.row} data-testid="agent-row-screen">
          <p className={styles.question}>What is on screen?</p>
          <p className="j-muted">
            {selectionSentence(selection.instrumentId, selection.timeframe)}
          </p>
        </div>
      </section>
      <AgentConversation ctx={ctx} session={session} status={state.status} />
    </div>
  );
}

/**
 * Builds the feature's view for one conversation session: the panel
 * closes over the session, which the feature creates at activation, so
 * the thread survives tab switches (the dock renders only the selected
 * tab's view).
 * @param session The feature-level conversation session.
 * @return View component for the side panel.
 */
export function agentFeatureView(session: AgentChatSession): WebView {
  return (props): ReactElement => <AgentPanel {...props} session={session} />;
}
