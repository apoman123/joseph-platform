/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent execution section (Tier-3 execution with
 * approvals): the session state line and the server lifecycle, the
 * start and close controls, the session mode switcher, the read-only
 * approvals policy, and the thread of user prompts, agent turns and
 * approval cards. A pending card shows the FULL command, the agent's
 * description and exactly the option set the request offered; its
 * decision travels to the host through the wired client, the
 * resolution renders back on the card, a card cleared while still
 * waiting carries the honest note of why, and the turn deadline's
 * pause while the card waits is surfaced honestly. Availability comes
 * from the wired client, the DEMO refusal and the desktop states.
 */

'use client';
import {translate} from '@joseph/i18n';
import {
  type FormEvent,
  type ReactElement,
  useEffect,
  useRef,
  useState,
} from 'react';
import {useOptionalRuntime} from '../../shell/runtime-context';
import {type WebFeatureContext, useStore} from '../../shell/react-bindings';
import type {AgentChatAvailability} from './agent-chat';
import {
  availableModeIds,
  closeLabel,
  executionStateSentence,
  executionTitle,
  executionUnavailableSentence,
  modeLabel,
  modeNote,
  offersDenyOption,
  pendingCardNotes,
  planEntrySentence,
  policyNotes,
  policyReadOnlyNote,
  resolutionSentence,
  resolveAgentExecutionAvailability,
  serverGoneSentence,
  serverSentence,
  startLabel,
  turnNotes,
  type ExecutionAgentEntry,
  type ExecutionApprovalEntry,
  type ExecutionNote,
} from './agent-execution';
import type {AgentExecutionSession} from './agent-execution-session';
import {ChatSegmentView} from './agent-conversation';
import styles from './agent.module.css';

/** What the execution section needs from its caller. */
export interface AgentExecutionViewProps {
  /** Feature context carrying the injected clients. */
  ctx: WebFeatureContext;
  /** The feature-level execution session. */
  session: AgentExecutionSession;
}

/**
 * Returns the class for a note's tone.
 * @param note The note.
 * @return The class name.
 */
function noteClass(note: ExecutionNote): string {
  if (note.tone === 'error') return 'j-notice j-notice--danger';
  if (note.tone === 'warning') return 'j-notice j-notice--warning';
  return 'j-muted';
}

/**
 * Renders one approval card: the agent's ask with the FULL command,
 * its description and exactly the options the request offered; the
 * pending notes (the deadline pauses, no answer is a deny); the
 * resolution once the card stopped pending; the honest note when the
 * card was cleared while still waiting; and the refusal when the host
 * rejected an answer. There is no auto-approve path: every decision
 * is an explicit click on an offered option, and clearing a card is
 * never an answer.
 * @param props Entry and the decision callback.
 * @return Card element.
 */
function ApprovalCardView({
  entry,
  onRespond,
}: {
  entry: ExecutionApprovalEntry;
  onRespond: (requestId: number, optionId: string) => void;
}): ReactElement {
  const {request, resolution, clearedNote, responding, respondError} = entry;
  const title =
    request.title ??
    request.command ??
    translate('The agent asks permission before it continues.', 'agent');
  return (
    <div
      className={styles.approvalCard}
      data-testid="agent-exec-card"
      data-status={
        resolution !== null
          ? 'resolved'
          : clearedNote !== null
            ? 'cleared'
            : 'pending'
      }
    >
      <p className={styles.approvalTitle} data-testid="agent-exec-card-title">
        {translate('Permission request', 'agent')}
      </p>
      <p data-testid="agent-exec-card-summary">{title}</p>
      {request.kind !== null && (
        <p className="j-muted" data-testid="agent-exec-card-kind">
          {translate('Tool kind: {{kind}}.', 'agent', {kind: request.kind})}
        </p>
      )}
      {request.command !== null && (
        <pre className={styles.command} data-testid="agent-exec-card-command">
          {request.command}
        </pre>
      )}
      {request.description !== null && (
        <p data-testid="agent-exec-card-description">{request.description}</p>
      )}
      {request.raw_input !== null && (
        <details data-testid="agent-exec-card-raw">
          <summary>{translate('Raw input', 'agent')}</summary>
          <pre>{JSON.stringify(request.raw_input, null, 2)}</pre>
        </details>
      )}
      {resolution !== null ? (
        <p className="j-muted" data-testid="agent-exec-card-resolution">
          {resolutionSentence(resolution, request)}
        </p>
      ) : clearedNote !== null ? (
        <p className="j-muted" data-testid="agent-exec-card-cleared">
          {clearedNote}
        </p>
      ) : (
        <>
          <div
            className={styles.approvalOptions}
            data-testid="agent-exec-card-options"
          >
            {request.options.map(option => (
              <button
                aria-pressed="false"
                className={
                  option.kind.startsWith('reject')
                    ? 'j-btn j-btn--sm j-btn--ghost'
                    : 'j-btn j-btn--sm'
                }
                data-option-id={option.option_id}
                data-testid="agent-exec-card-option"
                disabled={responding}
                key={option.option_id}
                onClick={() => {
                  onRespond(request.request_id, option.option_id);
                }}
                type="button"
              >
                {option.name}
              </button>
            ))}
          </div>
          {pendingCardNotes().map((note, index) => (
            <p
              className="j-muted"
              data-testid="agent-exec-card-deadline"
              key={index}
            >
              {note}
            </p>
          ))}
          {!offersDenyOption(request) && (
            <p className="j-muted" data-testid="agent-exec-card-no-deny">
              {translate(
                'The agent offered no deny option; not answering lets Hermes’s timeout deny the request.',
                'agent'
              )}
            </p>
          )}
        </>
      )}
      {respondError !== null && (
        <p
          className="j-notice j-notice--danger"
          data-testid="agent-exec-card-error"
          role="alert"
        >
          {respondError}
        </p>
      )}
    </div>
  );
}

/**
 * Renders one agent turn: its segments, the waiting placeholder, the
 * honest notes (the receipt, the usage and plan annotations) and the
 * plan entries.
 * @param props Entry.
 * @return Turn element.
 */
function ExecutionTurnView({
  entry,
}: {
  entry: ExecutionAgentEntry;
}): ReactElement {
  const notes = turnNotes(entry);
  return (
    <div
      className={styles.agentMessage}
      data-status={entry.status}
      data-testid="agent-exec-msg-agent"
    >
      {entry.segments.map((segment, index) => (
        <ChatSegmentView key={index} segment={segment} />
      ))}
      {entry.status === 'sending' &&
        entry.segments.length === 0 &&
        entry.error === null && (
          <p className="j-muted" data-testid="agent-exec-waiting">
            {translate('The agent is working on the answer…', 'agent')}
          </p>
        )}
      {notes.map((note, index) => (
        <p
          className={noteClass(note)}
          data-testid="agent-exec-turn-note"
          key={index}
        >
          {note.text}
        </p>
      ))}
      {entry.plan !== null && entry.plan.length > 0 && (
        <ul data-testid="agent-exec-plan">
          {entry.plan.map((item, index) => (
            <li key={index}>{planEntrySentence(item)}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

/**
 * Renders the agent execution section of the panel.
 * @param props Context and session.
 * @return Section.
 */
export function AgentExecutionView({
  ctx,
  session,
}: AgentExecutionViewProps): ReactElement {
  const runtime = useOptionalRuntime();
  const state = useStore(session.store);
  const [availability, setAvailability] =
    useState<AgentChatAvailability | null>(null);
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [starting, setStarting] = useState(false);
  const [closing, setClosing] = useState(false);
  const threadRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let alive = true;
    void resolveAgentExecutionAvailability({
      client: ctx.clients.agentAcp,
      demo: ctx.clients.demo,
      desktop: runtime?.desktop ?? null,
    }).then(result => {
      if (alive) setAvailability(result);
    });
    return () => {
      alive = false;
    };
  }, [ctx.clients, ctx.clients.demo, runtime]);

  // The thread lives in the feature-level session, so the panel marks
  // itself visible while mounted: approval cards that arrive while it
  // is closed dot the rail, and opening the panel reads the count away
  // — the cards stay in the thread, because clearing the badge is not
  // answering.
  useEffect(() => {
    session.markViewActive(true);
    return () => void session.markViewActive(false);
  }, [session]);

  // The thread lives in the feature-level session; opening the panel
  // reads the current state and policy.
  useEffect(() => {
    if (availability?.state === 'ready') void session.refresh();
  }, [availability, session]);

  // The thread follows new content.
  useEffect(() => {
    const node = threadRef.current;
    if (node !== null) node.scrollTop = node.scrollHeight;
  }, [state.thread.entries]);

  const ready = availability !== null && availability.state === 'ready';
  const canSend = ready && !sending && draft.trim() !== '';
  const canStop =
    ready &&
    !stopping &&
    (sending ||
      state.session?.phase === 'running' ||
      state.session?.phase === 'awaiting_approval');
  const canStart = ready && !starting && state.session === null;
  const canClose = ready && !closing && state.session !== null;
  const server = serverSentence(state.status);
  const modeIds = availableModeIds(state.mode?.available ?? []);
  const currentMode = state.session?.mode ?? state.mode?.current ?? null;

  const send = async (): Promise<void> => {
    const text = draft.trim();
    if (!canSend) return;
    setDraft('');
    setSending(true);
    try {
      await session.send(text);
    } finally {
      setSending(false);
    }
  };

  const stop = async (): Promise<void> => {
    if (!canStop) return;
    setStopping(true);
    try {
      await session.stop();
    } finally {
      setStopping(false);
    }
  };

  const start = async (): Promise<void> => {
    if (!canStart) return;
    setStarting(true);
    try {
      await session.start();
    } finally {
      setStarting(false);
    }
  };

  const close = async (): Promise<void> => {
    if (!canClose) return;
    setClosing(true);
    try {
      await session.close();
    } finally {
      setClosing(false);
    }
  };

  const respond = (requestId: number, optionId: string): void => {
    void session.respond(requestId, optionId);
  };

  const onSubmit = (event: FormEvent): void => {
    event.preventDefault();
    void send();
  };

  return (
    <section
      aria-label={translate('Agent execution', 'agent')}
      className={styles.conversation}
      data-testid="agent-execution"
    >
      <h3 className={styles.conversationTitle}>{executionTitle()}</h3>
      <p className="j-muted" data-testid="agent-exec-state">
        {executionStateSentence(state.session)}
      </p>
      {server !== null && (
        <p className="j-muted" data-testid="agent-exec-server">
          {server}
        </p>
      )}
      {state.serverGone !== null && (
        <div
          className="j-notice j-notice--danger"
          data-testid="agent-exec-server-gone"
          role="alert"
        >
          {serverGoneSentence(state.serverGone)}
          {state.serverGone.event === 'gone' &&
            state.serverGone.stderr !== '' && (
              <details data-testid="agent-exec-server-stderr">
                <summary>{translate('Server diagnostics', 'agent')}</summary>
                <pre>{state.serverGone.stderr}</pre>
              </details>
            )}
        </div>
      )}
      {state.sessionError !== null && (
        <div
          className="j-notice j-notice--danger"
          data-testid="agent-exec-session-error"
          role="alert"
        >
          {state.sessionError}
        </div>
      )}
      {availability === null && (
        <p className="j-muted" data-testid="agent-exec-loading">
          {translate('Checking the agent bridge…', 'agent')}
        </p>
      )}
      {availability?.state === 'unavailable' && (
        <p className="j-muted" data-testid="agent-exec-unavailable">
          {executionUnavailableSentence(
            availability.reason,
            availability.detail
          )}
        </p>
      )}
      {ready && (
        <>
          <div
            className={styles.composerButtons}
            data-testid="agent-exec-lifecycle"
          >
            <button
              className="j-btn j-btn--sm"
              data-testid="agent-exec-start"
              disabled={!canStart}
              onClick={() => void start()}
              type="button"
            >
              {startLabel()}
            </button>
            <button
              className="j-btn j-btn--sm j-btn--ghost"
              data-testid="agent-exec-close"
              disabled={!canClose}
              onClick={() => void close()}
              type="button"
            >
              {closeLabel()}
            </button>
          </div>
          {state.session !== null && (
            <div
              className={styles.modeRow}
              data-testid="agent-exec-mode"
              role="group"
              aria-label={translate('Session mode', 'agent')}
            >
              <span className="j-muted">
                {translate('Session mode:', 'agent')}
              </span>
              {modeIds.map(modeId => (
                <button
                  aria-pressed={currentMode === modeId}
                  className={
                    currentMode === modeId
                      ? 'j-btn j-btn--sm'
                      : 'j-btn j-btn--sm j-btn--ghost'
                  }
                  data-testid={`agent-exec-mode-${modeId}`}
                  disabled={sending}
                  key={modeId}
                  onClick={() => void session.setMode(modeId)}
                  type="button"
                >
                  {modeLabel(modeId, state.mode?.available ?? [])}
                </button>
              ))}
              <p className="j-muted" data-testid="agent-exec-mode-note">
                {modeNote()}
              </p>
            </div>
          )}
          <div data-testid="agent-exec-policy">
            {state.policyError !== null ? (
              <p
                className="j-notice j-notice--danger"
                data-testid="agent-exec-policy-error"
                role="alert"
              >
                {state.policyError}
              </p>
            ) : state.policy !== null ? (
              <>
                <p className={styles.question}>
                  {translate('Approvals policy', 'agent')}
                </p>
                {policyNotes(state.policy).map((note, index) => (
                  <p
                    className={noteClass(note)}
                    data-testid="agent-exec-policy-note"
                    key={index}
                  >
                    {note.text}
                  </p>
                ))}
                <p className="j-muted" data-testid="agent-exec-policy-readonly">
                  {policyReadOnlyNote()}
                </p>
              </>
            ) : (
              <p className="j-muted" data-testid="agent-exec-policy-loading">
                {translate('Reading the approvals policy…', 'agent')}
              </p>
            )}
          </div>
          <div
            className={styles.thread}
            data-testid="agent-exec-thread"
            ref={threadRef}
            role="log"
          >
            {state.thread.entries.length === 0 && (
              <p className="j-muted" data-testid="agent-exec-thread-empty">
                {translate(
                  'No execution yet. Send a prompt; the agent’s dangerous commands arrive here as approval cards.',
                  'agent'
                )}
              </p>
            )}
            {state.thread.entries.map(entry => {
              if (entry.kind === 'user') {
                return (
                  <div
                    className={styles.userMessage}
                    data-testid="agent-exec-msg-user"
                    key={entry.id}
                  >
                    {entry.text}
                  </div>
                );
              }
              if (entry.kind === 'approval') {
                return (
                  <ApprovalCardView
                    entry={entry}
                    key={entry.id}
                    onRespond={respond}
                  />
                );
              }
              return <ExecutionTurnView entry={entry} key={entry.id} />;
            })}
          </div>
          <form
            className={styles.composer}
            data-testid="agent-exec-form"
            onSubmit={onSubmit}
          >
            <textarea
              aria-label={translate('Prompt for the agent', 'agent')}
              className={styles.composerInput}
              data-testid="agent-exec-input"
              disabled={!ready}
              onChange={event => void setDraft(event.target.value)}
              placeholder={translate(
                'Send a prompt to the execution session',
                'agent'
              )}
              rows={2}
              value={draft}
            />
            <div className={styles.composerButtons}>
              <button
                className="j-btn j-btn--sm"
                data-testid="agent-exec-send"
                disabled={!canSend}
                type="submit"
              >
                {translate('Send', 'agent')}
              </button>
              <button
                className="j-btn j-btn--sm j-btn--ghost"
                data-testid="agent-exec-stop"
                disabled={!canStop}
                onClick={() => void stop()}
                type="button"
              >
                {translate('Stop', 'agent')}
              </button>
            </div>
          </form>
        </>
      )}
    </section>
  );
}
