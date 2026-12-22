/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent execution session: the feature-level state
 * that keeps the execution thread alive while the panel is not open,
 * follows the ACP events (turn streams, approval cards, their
 * resolutions, info updates, session snapshots and the server
 * lifecycle), runs the lifecycle and mode commands through the wired
 * client, and carries the honest error sentences. It also counts the
 * approval cards that still wait while the panel is closed — the rail
 * badge's execution-side count, which the feature's rail badge
 * combines with the conversation's unread turns. A card still waiting
 * when the session closes, the
 * turn stops or the server goes away is cleared locally with an
 * honest note — clearing is not answering. An approval decision
 * travels to the host only through the wired client: without one, no
 * card is ever rendered.
 */

import {createStore, type ReadableStore} from '@joseph/feature-registry';
import type {
  AgentAcpChatState,
  AgentAcpClient,
  AgentAcpMessage,
  AgentAcpPolicy,
  AgentAcpServerEvent,
  AgentAcpSessionMode,
  AgentAcpStatus,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {messageOf} from './agent-model';
import {
  AGENT_EXECUTION_CHAT_ID,
  closeErrorSentence,
  closeNothingNotice,
  closedNotice,
  executionThreadReducer,
  modeErrorSentence,
  nothingToStopSentence,
  policyErrorSentence,
  startErrorSentence,
  stateErrorSentence,
  stopErrorSentence,
  unreadApprovalCount,
  EMPTY_EXECUTION_THREAD,
  type CardsClearedReason,
  type ExecutionThreadAction,
  type ExecutionThreadState,
} from './agent-execution';

/**
 * The session mode the switcher shows: the mode in effect and the
 * modes the agent reported, when it listed them.
 */
export interface AgentAcpModeView {
  /** The mode id in effect, or null when unreported. */
  current: string | null;
  /** The modes the agent reported, when it listed them. */
  available: readonly AgentAcpSessionMode[];
}

/** The execution state the panel renders. */
export interface AgentExecutionSessionState {
  /** The execution thread. */
  thread: ExecutionThreadState;
  /** The chat's ACP state snapshot, or null before it starts. */
  session: AgentAcpChatState | null;
  /** The last state read's error sentence, or null. */
  sessionError: string | null;
  /** The read-only ACP status, or null. */
  status: AgentAcpStatus | null;
  /** The profile's approvals policy, or null. */
  policy: AgentAcpPolicy | null;
  /** The policy read's error sentence, or null. */
  policyError: string | null;
  /** The session mode view, or null until a mode fact arrives. */
  mode: AgentAcpModeView | null;
  /** The server lifecycle event that ended the server, or null. */
  serverGone: AgentAcpServerEvent | null;
  /**
   * The rail badge's count for the execution side: approval cards
   * that still wait while the panel is closed; zero while the panel
   * is on screen.
   */
  unreadApprovals: number;
  /** Whether the execution panel is on screen. */
  viewActive: boolean;
}

/** What the session needs from its caller. */
export interface AgentExecutionSessionInput {
  /** The wired ACP client, when composition provided one. */
  agentAcp?: AgentAcpClient;
  /** Reports results the thread cannot carry. */
  notify?: (
    message: string,
    tone?: 'info' | 'success' | 'warning' | 'error'
  ) => void;
}

/** The feature-level execution session. */
export interface AgentExecutionSession {
  /** The state store the panel renders. */
  readonly store: ReadableStore<AgentExecutionSessionState>;
  /**
   * Starts the chat in the ACP transport; the shell derives the
   * working folder and the session.
   */
  start(): Promise<void>;
  /**
   * Sends a prompt: starts the session when needed, then sends and
   * waits for the turn. The thread carries every failure honestly.
   * @param prompt The prompt text.
   */
  send(prompt: string): Promise<void>;
  /**
   * Stops the chat's running turn, best effort. A card still waiting
   * when the turn stops is closed locally with an honest note — the
   * cancelled turn can never be answered, and closing is not
   * answering.
   */
  stop(): Promise<void>;
  /**
   * Closes the chat's ACP session and forgets it. A card still
   * waiting is closed locally with an honest note: the host denies
   * the open asks on the wire but emits no resolution event for them.
   */
  close(): Promise<void>;
  /**
   * Answers one pending approval card with one of the options the
   * request offered. The decision travels to the host only through
   * the wired client; a refusal lands on the card.
   * @param requestId The request id the card carries.
   * @param optionId One of the request's offered option ids.
   */
  respond(requestId: number, optionId: string): Promise<void>;
  /**
   * Switches the session mode — the panel's explicit user action.
   * @param modeId The mode id.
   */
  setMode(modeId: string): Promise<void>;
  /**
   * Re-reads the chat's state snapshot, the read-only status and the
   * approvals policy into the session state.
   */
  refresh(): Promise<void>;
  /**
   * Reports whether the execution panel is on screen; opening the
   * panel reads the approval count away and closing re-derives it
   * from the cards that still wait — the cards themselves stay in the
   * thread, because clearing the badge is not answering and no
   * decision travels to the host.
   * @param active True while the panel is mounted and visible.
   */
  markViewActive(active: boolean): void;
  /**
   * Tears the session down: unsubscribes and drops every pending
   * write.
   */
  dispose(): void;
}

/**
 * Creates the feature-level execution session over the wired ACP
 * client. Without a client the session stays honest and inert: the
 * panel shows the availability states instead of a fabricated
 * execution surface, and an approval card that does nothing is never
 * rendered.
 * @param input The client and the notifier.
 * @return The session.
 */
export function createAgentExecutionSession(
  input: AgentExecutionSessionInput
): AgentExecutionSession {
  const store = createStore<AgentExecutionSessionState>({
    thread: EMPTY_EXECUTION_THREAD,
    session: null,
    sessionError: null,
    status: null,
    policy: null,
    policyError: null,
    mode: null,
    serverGone: null,
    viewActive: false,
    unreadApprovals: 0,
  });
  let disposed = false;
  let unsubscribe: (() => void) | null = null;

  // Folding a thread action also folds the rail badge's count: every
  // card that still waits counts while the panel is closed, cards that
  // resolve or are cleared stop counting, and while the panel is on
  // screen nothing counts — the cards are right there. Nothing here
  // writes to the host: the badge only counts.
  const foldThread = (
    current: AgentExecutionSessionState,
    action: ExecutionThreadAction
  ): AgentExecutionSessionState => {
    const thread = executionThreadReducer(current.thread, action);
    const unreadApprovals = current.viewActive
      ? 0
      : unreadApprovalCount(thread);
    if (
      thread === current.thread &&
      unreadApprovals === current.unreadApprovals
    ) {
      return current;
    }
    return {...current, thread, unreadApprovals};
  };

  // Clearing is not answering: when the session closes, the turn
  // stops or the server goes away, every card still waiting stops
  // pending with an honest note. The host denies the open asks on
  // the wire, but the contract has no "closed" resolution variant.
  const clearWaitingCards = (reason: CardsClearedReason): void => {
    store.update(current =>
      foldThread(current, {type: 'cards-cleared', reason})
    );
  };

  const refreshState = async (): Promise<void> => {
    const client = input.agentAcp;
    if (disposed || client?.readAcpState === undefined) return;
    try {
      const session = await client.readAcpState(AGENT_EXECUTION_CHAT_ID);
      if (disposed) return;
      store.update(current => ({
        ...current,
        session,
        sessionError: null,
        mode:
          session !== null && session.mode !== null
            ? {current: session.mode, available: current.mode?.available ?? []}
            : current.mode,
      }));
      // A null state read means the chat is gone: a card still
      // waiting can never be answered, so it stops pending with the
      // honest note of why.
      if (session === null) clearWaitingCards('closed');
    } catch (error: unknown) {
      if (disposed) return;
      store.update(current => ({
        ...current,
        sessionError: stateErrorSentence(messageOf(error)),
      }));
    }
  };

  const refreshStatus = async (): Promise<void> => {
    const client = input.agentAcp;
    if (disposed || client?.readAcpStatus === undefined) return;
    try {
      const status = await client.readAcpStatus();
      if (disposed) return;
      store.update(current => ({...current, status}));
    } catch {
      // The status line is supplementary; a failed read stays silent
      // rather than replacing an honest surface with another error.
    }
  };

  const refreshPolicy = async (): Promise<void> => {
    const client = input.agentAcp;
    if (disposed || client?.readAcpPolicy === undefined) return;
    try {
      const policy = await client.readAcpPolicy();
      if (disposed) return;
      store.update(current => ({...current, policy, policyError: null}));
    } catch (error: unknown) {
      if (disposed) return;
      store.update(current => ({
        ...current,
        policyError: policyErrorSentence(messageOf(error)),
      }));
    }
  };

  const refresh = async (): Promise<void> => {
    await refreshState();
    await refreshStatus();
    await refreshPolicy();
  };

  const onMessage = (message: AgentAcpMessage): void => {
    if (disposed) return;
    if (message.kind === 'event') {
      store.update(current =>
        foldThread(current, {type: 'event', event: message.event})
      );
      return;
    }
    if (message.kind === 'permission-request') {
      store.update(current =>
        foldThread(current, {
          type: 'permission-request',
          request: message.request,
        })
      );
      return;
    }
    if (message.kind === 'permission-resolved') {
      store.update(current =>
        foldThread(current, {
          type: 'permission-resolved',
          requestId: message.requestId,
          resolution: message.resolution,
        })
      );
      return;
    }
    if (message.kind === 'info') {
      if (message.update.kind === 'mode') {
        // The narrowing must survive the closure: read the update
        // through a local const.
        const modeUpdate = message.update;
        store.update(current => ({
          ...current,
          mode: {
            current: modeUpdate.current_mode_id,
            available: modeUpdate.available_modes,
          },
        }));
        return;
      }
      store.update(current =>
        foldThread(current, {type: 'info', update: message.update})
      );
      return;
    }
    if (message.kind === 'session') {
      store.update(current => ({
        ...current,
        session: message.state,
        // The state snapshot carries the mode in effect; a reported
        // mode refines the switcher's current marker.
        mode:
          message.state.mode !== null
            ? {
                current: message.state.mode,
                available: current.mode?.available ?? [],
              }
            : current.mode,
      }));
      return;
    }
    // Server lifecycle: the payload carries no chat id. A gone server
    // lands as the honest notice; a started server clears it and
    // refreshes the read-only facts. The host usually resolves every
    // card with a ServerGone event before this one; clearing here is
    // the safety net for any card whose resolution never arrived.
    if (message.event.event === 'gone') {
      store.update(current => ({...current, serverGone: message.event}));
      clearWaitingCards('server-gone');
      return;
    }
    store.update(current => ({...current, serverGone: null}));
    void refresh();
  };

  if (input.agentAcp?.subscribeAcp !== undefined) {
    void input.agentAcp.subscribeAcp(AGENT_EXECUTION_CHAT_ID, onMessage).then(
      dispose => {
        if (disposed) {
          dispose();
          return;
        }
        unsubscribe = dispose;
      },
      () => {
        // Without the event channels the lifecycle commands still
        // work, but no card, info update or snapshot can arrive; the
        // thread stays honest about what it never saw.
      }
    );
  }

  return {
    store,
    async start(): Promise<void> {
      const client = input.agentAcp;
      if (disposed || client?.startAcp === undefined) return;
      try {
        const session = await client.startAcp(AGENT_EXECUTION_CHAT_ID);
        if (disposed) return;
        store.update(current => ({
          ...current,
          session,
          sessionError: null,
          mode:
            session.mode !== null
              ? {
                  current: session.mode,
                  available: current.mode?.available ?? [],
                }
              : current.mode,
        }));
      } catch (error: unknown) {
        if (disposed) return;
        store.update(current => ({
          ...current,
          sessionError: startErrorSentence(messageOf(error)),
        }));
      }
    },
    async send(prompt: string): Promise<void> {
      const client = input.agentAcp;
      const text = prompt.trim();
      if (disposed || client === undefined || text === '') return;
      const responseId = store.get().thread.nextId + 1;
      store.update(current =>
        foldThread(current, {
          type: 'prompt',
          text,
          userId: current.thread.nextId,
          responseId: current.thread.nextId + 1,
        })
      );
      try {
        if (store.get().session === null && client.startAcp !== undefined) {
          const session = await client.startAcp(AGENT_EXECUTION_CHAT_ID);
          if (disposed) return;
          store.update(current => ({...current, session}));
        }
        if (client.sendAcp === undefined) {
          throw new Error(
            translate('This build cannot send agent prompts.', 'agent')
          );
        }
        const receipt = await client.sendAcp(AGENT_EXECUTION_CHAT_ID, text);
        if (disposed) return;
        store.update(current =>
          foldThread(current, {type: 'receipt', responseId, receipt})
        );
      } catch (error: unknown) {
        if (disposed) return;
        store.update(current =>
          foldThread(current, {
            type: 'send-failed',
            responseId,
            error: messageOf(error),
          })
        );
      } finally {
        if (!disposed) await refreshState();
      }
    },
    async stop(): Promise<void> {
      const client = input.agentAcp;
      if (disposed || client?.stopAcp === undefined) return;
      try {
        const stopped = await client.stopAcp(AGENT_EXECUTION_CHAT_ID);
        if (disposed) return;
        // The cancelled turn's cards can never be meaningfully
        // answered again: the host's cancel ends the turn, and the
        // cards stop waiting locally with the honest note. Clearing
        // is not answering — the request was never answered.
        clearWaitingCards('stopped');
        if (!stopped) {
          input.notify?.(nothingToStopSentence(), 'info');
        }
      } catch (error: unknown) {
        if (!disposed) {
          input.notify?.(stopErrorSentence(messageOf(error)), 'error');
        }
      } finally {
        if (!disposed) await refreshState();
      }
    },
    async close(): Promise<void> {
      const client = input.agentAcp;
      if (disposed || client?.closeAcp === undefined) return;
      try {
        const closed = await client.closeAcp(AGENT_EXECUTION_CHAT_ID);
        if (disposed) return;
        // The host denies the chat's open asks on the wire when it
        // closes, but emits no resolution event for them: the cards
        // stop waiting locally with the honest note. Clearing is not
        // answering — the contract has no "closed" resolution variant.
        clearWaitingCards('closed');
        input.notify?.(
          closed ? closedNotice() : closeNothingNotice(),
          closed ? 'success' : 'info'
        );
      } catch (error: unknown) {
        if (!disposed) {
          input.notify?.(closeErrorSentence(messageOf(error)), 'error');
        }
      } finally {
        if (!disposed) await refreshState();
      }
    },
    async respond(requestId: number, optionId: string): Promise<void> {
      const client = input.agentAcp;
      if (disposed || client?.respondAcp === undefined) return;
      store.update(current =>
        foldThread(current, {type: 'respond-start', requestId})
      );
      try {
        await client.respondAcp(AGENT_EXECUTION_CHAT_ID, requestId, optionId);
        if (disposed) return;
        // The host took the card and wrote the decision; the user
        // resolution lands on the card now and the host's echo (when
        // it arrives) describes the same outcome.
        store.update(current =>
          foldThread(current, {
            type: 'permission-resolved',
            requestId,
            resolution: {by: 'user', option_id: optionId},
          })
        );
      } catch (error: unknown) {
        if (disposed) return;
        store.update(current =>
          foldThread(current, {
            type: 'respond-failed',
            requestId,
            error: messageOf(error),
          })
        );
      }
    },
    async setMode(modeId: string): Promise<void> {
      const client = input.agentAcp;
      if (disposed || client?.setAcpMode === undefined) return;
      try {
        const session = await client.setAcpMode(
          AGENT_EXECUTION_CHAT_ID,
          modeId
        );
        if (disposed) return;
        store.update(current => ({
          ...current,
          session,
          sessionError: null,
          mode: {current: modeId, available: current.mode?.available ?? []},
        }));
      } catch (error: unknown) {
        if (!disposed) {
          input.notify?.(modeErrorSentence(messageOf(error)), 'error');
        }
      }
    },
    refresh,
    markViewActive(active: boolean): void {
      if (disposed) return;
      // Opening the panel reads the count away; closing re-derives it
      // from the cards that still wait. The cards stay in the thread
      // either way — clearing the badge is not answering, and no
      // decision travels to the host.
      store.update(current => ({
        ...current,
        viewActive: active,
        unreadApprovals: active ? 0 : unreadApprovalCount(current.thread),
      }));
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      unsubscribe?.();
    },
  };
}
