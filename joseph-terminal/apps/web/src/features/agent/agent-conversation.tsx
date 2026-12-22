/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent conversation section: the thread of user
 * prompts and agent answers (streamed TextDelta chunks, paired tool
 * calls and results, honest error rows), the session state line, and
 * the composer with its send and stop controls. Availability comes
 * from the wired client, the DEMO refusal and the desktop states; the
 * thread itself is rendered from the feature-level session store, so
 * it survives tab switches.
 */

'use client';
import type {AgentStatus} from '@joseph/contracts';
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
import {
  chatUnavailableSentence,
  resolveAgentChatAvailability,
  sessionStateSentence,
  turnNotes,
  type AgentChatAvailability,
  type AgentThreadEntry,
  type ChatSegment,
} from './agent-chat';
import type {AgentChatSession} from './agent-chat-session';
import styles from './agent.module.css';

/** What the conversation section needs from its caller. */
export interface AgentConversationProps {
  /** Feature context carrying the injected clients. */
  ctx: WebFeatureContext;
  /** The feature-level conversation session. */
  session: AgentChatSession;
  /** The resolved agent status, for the backend phrase; null while loading. */
  status: AgentStatus | null;
}

/**
 * Renders one streamed segment: a run of answer text or a tool call
 * with its result. Exported for the execution surface, whose thread
 * folds the same event shapes the ACP host re-emits.
 * @param props Segment.
 * @return Segment element.
 */
export function ChatSegmentView({
  segment,
}: {
  segment: ChatSegment;
}): ReactElement {
  if (segment.kind === 'text') {
    return (
      <div className={styles.text} data-testid="agent-msg-text">
        {segment.text}
      </div>
    );
  }
  const {name, input, result} = segment;
  return (
    <div
      className={
        result?.isError === true
          ? `${styles.tool} ${styles.toolFailed}`
          : styles.tool
      }
      data-testid="agent-msg-tool"
    >
      <p className={styles.toolName}>
        {translate('Used {{tool}}.', 'agent', {
          tool: name ?? translate('a tool', 'agent'),
        })}
      </p>
      {input !== null && (
        <pre className={styles.toolDetail}>
          {JSON.stringify(input, null, 2)}
        </pre>
      )}
      {result === null && (
        <p className="j-muted" data-testid="agent-tool-pending">
          {translate('The call has not returned yet.', 'agent')}
        </p>
      )}
      {result !== null && (
        <>
          {result.output !== null && (
            <pre className={styles.toolDetail} data-testid="agent-tool-output">
              {result.output}
            </pre>
          )}
          {result.isError && (
            <p className="j-muted">
              {translate('The tool call failed.', 'agent')}
            </p>
          )}
        </>
      )}
    </div>
  );
}

/**
 * Renders one agent response: its segments (or the replay-gap whole
 * reply), the waiting placeholder, its honest notes and the CLI's
 * diagnostics.
 * @param props Entry.
 * @return Response element.
 */
function AgentResponseView({entry}: {entry: AgentThreadEntry}): ReactElement {
  const notes = turnNotes(entry);
  const override = entry.answerOverride;
  return (
    <div
      className={styles.agentMessage}
      data-status={entry.status}
      data-testid="agent-msg-agent"
    >
      {override === null
        ? entry.segments.map((segment, index) => (
            <ChatSegmentView key={index} segment={segment} />
          ))
        : [
            ...entry.segments
              .filter(segment => segment.kind === 'tool')
              .map((segment, index) => (
                <ChatSegmentView key={index} segment={segment} />
              )),
            // A replay gap cut the deltas: the result's text is the
            // whole reply and replaces the partial text.
            <div className={styles.text} data-testid="agent-msg-text" key="gap">
              {override}
            </div>,
          ]}
      {entry.status === 'sending' &&
        entry.segments.length === 0 &&
        entry.error === null && (
          <p className="j-muted" data-testid="agent-waiting">
            {translate('The agent is working on the answer…', 'agent')}
          </p>
        )}
      {notes.map((note, index) => (
        <p
          className={
            note.tone === 'error' ? 'j-notice j-notice--danger' : 'j-muted'
          }
          data-testid="agent-turn-note"
          key={index}
        >
          {note.text}
        </p>
      ))}
      {entry.outcome !== null && entry.outcome.stderr !== '' && (
        <details className={styles.diagnostics} data-testid="agent-turn-stderr">
          <summary>{translate('CLI diagnostics', 'agent')}</summary>
          <pre>{entry.outcome.stderr}</pre>
        </details>
      )}
    </div>
  );
}

/**
 * Renders the agent conversation section of the panel.
 * @param props Context, session and resolved status.
 * @return Section.
 */
export function AgentConversation({
  ctx,
  session,
  status,
}: AgentConversationProps): ReactElement {
  const runtime = useOptionalRuntime();
  const state = useStore(session.store);
  const [availability, setAvailability] =
    useState<AgentChatAvailability | null>(null);
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const threadRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let alive = true;
    void resolveAgentChatAvailability({
      client: ctx.clients.agentChat,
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
  // itself visible while mounted: unread turns clear when it opens.
  useEffect(() => {
    session.markViewActive(true);
    return () => void session.markViewActive(false);
  }, [session]);

  useEffect(() => {
    if (availability?.state === 'ready') void session.refreshSession();
  }, [availability, session]);

  // The thread follows new content.
  useEffect(() => {
    const node = threadRef.current;
    if (node !== null) node.scrollTop = node.scrollHeight;
  }, [state.thread.entries]);

  const ready = availability !== null && availability.state === 'ready';
  const canSend = ready && !sending && draft.trim() !== '';
  const canStop =
    ready && !stopping && (sending || state.session?.phase === 'running');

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

  const onSubmit = (event: FormEvent): void => {
    event.preventDefault();
    void send();
  };

  return (
    <section
      aria-label={translate('Agent conversation', 'agent')}
      className={styles.conversation}
      data-testid="agent-conversation"
    >
      <h3 className={styles.conversationTitle}>
        {translate('Conversation', 'agent')}
      </h3>
      <p className="j-muted" data-testid="agent-session-state">
        {sessionStateSentence(state.session, status)}
      </p>
      {state.sessionError !== null && (
        <div
          className="j-notice j-notice--danger"
          data-testid="agent-session-error"
          role="alert"
        >
          {state.sessionError}
        </div>
      )}
      {availability === null && (
        <p className="j-muted" data-testid="agent-chat-loading">
          {translate('Checking the agent bridge…', 'agent')}
        </p>
      )}
      {availability?.state === 'unavailable' && (
        <p className="j-muted" data-testid="agent-chat-unavailable">
          {chatUnavailableSentence(availability.reason, availability.detail)}
        </p>
      )}
      {ready && (
        <>
          <div
            className={styles.thread}
            data-testid="agent-thread"
            ref={threadRef}
            role="log"
          >
            {state.thread.entries.length === 0 && (
              <p className="j-muted" data-testid="agent-thread-empty">
                {translate(
                  'No messages yet. Send a prompt to start the conversation.',
                  'agent'
                )}
              </p>
            )}
            {state.thread.entries.map(entry =>
              entry.kind === 'user' ? (
                <div
                  className={styles.userMessage}
                  data-testid="agent-msg-user"
                  key={entry.id}
                >
                  {entry.text}
                </div>
              ) : (
                <AgentResponseView entry={entry} key={entry.id} />
              )
            )}
          </div>
          <form
            className={styles.composer}
            data-testid="agent-chat-form"
            onSubmit={onSubmit}
          >
            <textarea
              aria-label={translate('Prompt for the agent', 'agent')}
              className={styles.composerInput}
              data-testid="agent-chat-input"
              disabled={!ready}
              onChange={event => void setDraft(event.target.value)}
              placeholder={translate('Send a prompt to the agent', 'agent')}
              rows={2}
              value={draft}
            />
            <div className={styles.composerButtons}>
              <button
                className="j-btn j-btn--sm"
                data-testid="agent-chat-send"
                disabled={!canSend}
                type="submit"
              >
                {translate('Send', 'agent')}
              </button>
              <button
                className="j-btn j-btn--sm j-btn--ghost"
                data-testid="agent-chat-stop"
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
