/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent conversation session: the feature-level
 * state that keeps the thread alive while the panel is not open (the
 * dock renders only the selected tab), follows the shell's chat
 * events, sends and stops prompts through the wired client, refreshes
 * the session state, and carries the rail attention badge for turns
 * that finished or failed unread.
 */

import {
  createStore,
  type ReadableStore,
  type SlotBadge,
} from '@joseph/feature-registry';
import type {
  AgentChatClient,
  AgentChatMessage,
  AgentChatState,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {messageOf} from './agent-model';
import {
  AGENT_CHAT_ID,
  chatThreadReducer,
  EMPTY_THREAD,
  unreadBadgeLabel,
  type ChatThreadState,
} from './agent-chat';

/** The conversation state the panel renders. */
export interface AgentChatSessionState {
  /** The conversation thread. */
  thread: ChatThreadState;
  /** The chat's state snapshot, or null before it starts. */
  session: AgentChatState | null;
  /** The last state read's error sentence, or null. */
  sessionError: string | null;
  /** Turns that finished or failed while the panel was closed. */
  unread: number;
  /** Whether the conversation panel is on screen. */
  viewActive: boolean;
}

/** What the session needs from its caller. */
export interface AgentChatSessionInput {
  /** The wired chat client, when composition provided one. */
  agentChat?: AgentChatClient;
  /** Sets the rail attention badge, when the host supports it. */
  setBadge?: (badge: SlotBadge | null) => void;
  /** Reports stop results the thread cannot carry. */
  notify?: (
    message: string,
    tone?: 'info' | 'success' | 'warning' | 'error'
  ) => void;
}

/** The feature-level conversation session. */
export interface AgentChatSession {
  /** The state store the panel renders. */
  readonly store: ReadableStore<AgentChatSessionState>;
  /**
   * Sends a prompt: starts the session when needed, then sends. The
   * thread carries every failure honestly.
   * @param prompt The prompt text.
   */
  send(prompt: string): Promise<void>;
  /**
   * Stops the chat's running turn, best effort; queued prompts stay
   * queued.
   */
  stop(): Promise<void>;
  /**
   * Re-reads the chat's state snapshot into the session state.
   */
  refreshSession(): Promise<void>;
  /**
   * Reports whether the conversation panel is on screen; opening the
   * panel reads the unread turns away.
   * @param active True while the panel is mounted and visible.
   */
  markViewActive(active: boolean): void;
  /**
   * Tears the session down: unsubscribes, stops badge updates and
   * drops every pending write.
   */
  dispose(): void;
}

/**
 * Creates the feature-level conversation session over the wired chat
 * client. Without a client the session stays honest and inert: the
 * panel shows the availability states instead of a fabricated
 * conversation.
 * @param input The client, the badge sink and the notifier.
 * @return The session.
 */
export function createAgentChatSession(
  input: AgentChatSessionInput
): AgentChatSession {
  const store = createStore<AgentChatSessionState>({
    thread: EMPTY_THREAD,
    session: null,
    sessionError: null,
    unread: 0,
    viewActive: false,
  });
  let disposed = false;
  let unsubscribe: (() => void) | null = null;
  let lastBadgeKey: string | null = null;

  const refreshSession = async (): Promise<void> => {
    const client = input.agentChat;
    if (disposed || client?.readChatState === undefined) return;
    try {
      const session = await client.readChatState(AGENT_CHAT_ID);
      if (disposed) return;
      store.update(current => ({...current, session, sessionError: null}));
    } catch (error: unknown) {
      if (disposed) return;
      store.update(current => ({
        ...current,
        sessionError: translate(
          'Couldn’t read the session state: {{error}}',
          'agent',
          {error: messageOf(error)}
        ),
      }));
    }
  };

  // A turn that finished or failed while the panel was closed is
  // unread; the rail badge carries it.
  const noteTurnEnded = (): void => {
    store.update(current =>
      current.viewActive ? current : {...current, unread: current.unread + 1}
    );
  };

  // Badge sync: only a changed badge is pushed, so streaming deltas do
  // not re-render the rail on every event.
  const disposeBadgeSync = store.subscribe(state => {
    const unread = state.unread;
    const key = unread > 0 ? unreadBadgeLabel(unread) : null;
    if (key === lastBadgeKey) return;
    lastBadgeKey = key;
    input.setBadge?.(
      unread > 0 ? {label: unreadBadgeLabel(unread), tone: 'attention'} : null
    );
  });

  const onMessage = (message: AgentChatMessage): void => {
    if (disposed) return;
    if (message.kind === 'event') {
      store.update(current => ({
        ...current,
        thread: chatThreadReducer(current.thread, {
          type: 'event',
          event: message.event,
        }),
      }));
      return;
    }
    store.update(current => ({
      ...current,
      thread: chatThreadReducer(
        current.thread,
        message.kind === 'turn-finished'
          ? {type: 'drained', outcome: message.outcome}
          : {type: 'drain-failed', error: message.error}
      ),
      unread: current.viewActive ? current.unread : current.unread + 1,
    }));
    void refreshSession();
  };

  if (input.agentChat?.subscribeChat !== undefined) {
    void input.agentChat.subscribeChat(AGENT_CHAT_ID, onMessage).then(
      dispose => {
        if (disposed) {
          dispose();
          return;
        }
        unsubscribe = dispose;
      },
      () => {
        // Without the event channels the ran turns still land through
        // their send receipts; drained turns cannot arrive, and the
        // thread stays honest about what it never saw.
      }
    );
  }

  return {
    store,
    async send(prompt: string): Promise<void> {
      const client = input.agentChat;
      const text = prompt.trim();
      if (disposed || client === undefined || text === '') return;
      const responseId = store.get().thread.nextId + 1;
      store.update(current => ({
        ...current,
        thread: chatThreadReducer(current.thread, {
          type: 'prompt',
          text,
          userId: current.thread.nextId,
          responseId: current.thread.nextId + 1,
        }),
      }));
      try {
        if (store.get().session === null && client.startChat !== undefined) {
          const session = await client.startChat(AGENT_CHAT_ID);
          if (disposed) return;
          store.update(current => ({...current, session}));
        }
        if (client.sendChat === undefined) {
          throw new Error(
            translate('This build cannot send agent prompts.', 'agent')
          );
        }
        const receipt = await client.sendChat(AGENT_CHAT_ID, text);
        if (disposed) return;
        if (receipt.receipt === 'queued') {
          store.update(current => ({
            ...current,
            thread: chatThreadReducer(current.thread, {
              type: 'queued',
              responseId,
              position: receipt.position,
            }),
          }));
        } else {
          store.update(current => ({
            ...current,
            thread: chatThreadReducer(current.thread, {
              type: 'ran',
              responseId,
              outcome: receipt.outcome,
            }),
          }));
          noteTurnEnded();
        }
      } catch (error: unknown) {
        if (disposed) return;
        store.update(current => ({
          ...current,
          thread: chatThreadReducer(current.thread, {
            type: 'send-failed',
            responseId,
            error: messageOf(error),
          }),
        }));
        noteTurnEnded();
      } finally {
        if (!disposed) await refreshSession();
      }
    },
    async stop(): Promise<void> {
      const client = input.agentChat;
      if (disposed || client?.stopChat === undefined) return;
      try {
        const stopped = await client.stopChat(AGENT_CHAT_ID);
        if (disposed) return;
        if (!stopped) {
          input.notify?.(
            translate('No turn was running to stop.', 'agent'),
            'info'
          );
        }
      } catch (error: unknown) {
        if (!disposed) {
          input.notify?.(
            translate('Couldn’t stop the turn: {{error}}', 'agent', {
              error: messageOf(error),
            }),
            'error'
          );
        }
      } finally {
        if (!disposed) await refreshSession();
      }
    },
    refreshSession,
    markViewActive(active: boolean): void {
      if (disposed) return;
      store.update(current => ({
        ...current,
        viewActive: active,
        // Opening the panel reads the unread turns away.
        unread: active ? 0 : current.unread,
      }));
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      unsubscribe?.();
      disposeBadgeSync();
    },
  };
}
