/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the agent rail badge: the feature-level
 * combiner that dots the agent tab while turns are unread or approval
 * cards wait — the approval-over-unread priority, the accrual while
 * the panel is closed, the clear when it opens, the exact accessible
 * labels, the churn-free pushes and the discipline that the badge
 * never answers a request.
 */

import type {
  AgentAcpClient,
  AgentAcpMessage,
  AgentChatClient,
  AgentChatMessage,
  AgentTurnOutcome,
} from '@joseph/contracts';
import type {SlotBadge} from '@joseph/feature-registry';
import {describe, expect, it, vi} from 'vitest';
import {createAgentChatSession} from './agent-chat-session';
import {createAgentExecutionSession} from './agent-execution-session';
import {createAgentRailBadge, railBadge} from './agent-rail-badge';

/** The approval ask the fixtures deliver. */
const REQUEST = {
  request_id: 7,
  session_id: 'ses-acp-1',
  tool_call_id: 'perm-check-1',
  kind: 'execute',
  title: 'Run a command',
  command: 'rm -rf /tmp/demo && echo done',
  description: 'The agent wants to remove a scratch folder.',
  raw_input: {command: 'rm -rf /tmp/demo && echo done'},
  options: [
    {option_id: 'allow_once', kind: 'allow_once', name: 'Allow once'},
    {option_id: 'deny', kind: 'reject_once', name: 'Deny'},
  ],
} as const;

/** The empty turn outcome the conversation fixture answers with. */
const OUTCOME: AgentTurnOutcome = {
  events: [],
  result: null,
  exit_code: 0,
  stderr: '',
  truncated: false,
  ignored_events: 0,
  stopped: false,
  pre_session_failure: null,
};

/**
 * Builds a minimal chat client: the captured subscribers are all the
 * conversation session needs to count unread turns.
 * @return Fixture.
 */
function chatFixture() {
  const subscribers: Array<(message: AgentChatMessage) => void> = [];
  const client: AgentChatClient = {
    subscribeChat: vi.fn(
      async (_chatId: string, handler: (message: AgentChatMessage) => void) => {
        subscribers.push(handler);
        return () => undefined;
      }
    ),
  };
  return {client, subscribers};
}

/**
 * Builds a minimal ACP client: the captured subscribers deliver the
 * approval cards and the respond spy proves the badge never answers.
 * @return Fixture.
 */
function acpFixture() {
  const subscribers: Array<(message: AgentAcpMessage) => void> = [];
  const respondAcp = vi.fn(async () => undefined);
  const client: AgentAcpClient = {
    respondAcp,
    subscribeAcp: vi.fn(
      async (_chatId: string, handler: (message: AgentAcpMessage) => void) => {
        subscribers.push(handler);
        return () => undefined;
      }
    ),
  };
  return {client, subscribers, respondAcp};
}

/**
 * Builds the badge harness: both feature sessions over the minimal
 * fixtures, the rail badge writer over their stores and a recorder
 * for every pushed badge.
 * @return Harness.
 */
function badgeHarness() {
  const chat = chatFixture();
  const acp = acpFixture();
  const chatSession = createAgentChatSession({agentChat: chat.client});
  const execution = createAgentExecutionSession({agentAcp: acp.client});
  const badges: Array<SlotBadge | null> = [];
  // Stops the writer; the sessions keep running.
  const disposeBadge = createAgentRailBadge({
    chat: chatSession.store,
    execution: execution.store,
    setBadge: badge => badges.push(badge),
  });
  return {
    chat,
    acp,
    chatSession,
    execution,
    badges,
    disposeBadge,
    /**
     * Tears the harness down: writer first, then both sessions.
     */
    teardown(): void {
      disposeBadge();
      chatSession.dispose();
      execution.dispose();
    },
  };
}

describe('railBadge', () => {
  it('names the combined state with approvals first', () => {
    // Nothing waits: no badge.
    expect(railBadge({unread: 0, unreadApprovals: 0})).toBeNull();
    // Unread turns alone carry the conversation label.
    expect(railBadge({unread: 1, unreadApprovals: 0})).toEqual({
      label: '1 unread agent turn',
      tone: 'attention',
    });
    expect(railBadge({unread: 2, unreadApprovals: 0})).toEqual({
      label: '2 unread agent turns',
      tone: 'attention',
    });
    // Waiting approvals carry the approval label.
    expect(railBadge({unread: 0, unreadApprovals: 1})).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
    expect(railBadge({unread: 0, unreadApprovals: 3})).toEqual({
      label: '3 pending approvals',
      tone: 'attention',
    });
    // Both signals at once: the approval outranks the unread turn.
    expect(railBadge({unread: 2, unreadApprovals: 1})).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
  });
});

describe('agent rail badge writer', () => {
  it('accrues on pending approval cards while the panel is closed', () => {
    const harness = badgeHarness();
    // An unread turn alone dots the rail.
    harness.chat.subscribers[0]?.({
      kind: 'turn-finished',
      outcome: {...OUTCOME},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '1 unread agent turn',
      tone: 'attention',
    });
    // A waiting approval takes the badge over.
    harness.acp.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
    // A second card accrues on the same badge.
    harness.acp.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST, request_id: 8, tool_call_id: 'perm-check-2'},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '2 pending approvals',
      tone: 'attention',
    });
    // Resolving one card drops back to the remaining count.
    harness.acp.subscribers[0]?.({
      kind: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'timeout'},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
    // With no card waiting, the unread turn resurfaces.
    harness.acp.subscribers[0]?.({
      kind: 'permission-resolved',
      requestId: 8,
      resolution: {by: 'user', option_id: 'deny'},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '1 unread agent turn',
      tone: 'attention',
    });
    // Opening the conversation panel reads the unread turn away.
    harness.chatSession.markViewActive(true);
    expect(harness.badges.at(-1)).toBeNull();
    harness.teardown();
  });

  it('reads the badge away when the panel opens without answering', () => {
    const harness = badgeHarness();
    harness.acp.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    expect(harness.badges.at(-1)).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
    // Opening the execution panel reads the count away.
    harness.execution.markViewActive(true);
    expect(harness.badges.at(-1)).toBeNull();
    // Clearing the badge is not answering: the card is still in the
    // thread, still waiting, and no decision traveled to the host.
    const card = harness.execution.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.resolution : 'invented').toBeNull();
    expect(harness.acp.respondAcp).not.toHaveBeenCalled();
    // Closing the panel with the card still waiting dots the rail
    // again — the badge names what waits, it never decides.
    harness.execution.markViewActive(false);
    expect(harness.badges.at(-1)).toEqual({
      label: '1 pending approval',
      tone: 'attention',
    });
    expect(harness.acp.respondAcp).not.toHaveBeenCalled();
    harness.teardown();
  });

  it('keeps streaming events out of the badge pushes', () => {
    const harness = badgeHarness();
    harness.acp.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const pushes = harness.badges.length;
    // Deltas with no running turn leave the thread alone; the badge
    // label never changes, so the rail is never re-pushed.
    harness.acp.subscribers[0]?.({kind: 'event', event: {TextDelta: 'Hel'}});
    harness.acp.subscribers[0]?.({kind: 'event', event: {TextDelta: 'lo'}});
    harness.chat.subscribers[0]?.({kind: 'event', event: {TextDelta: 'hi'}});
    expect(harness.badges.length).toBe(pushes);
    harness.teardown();
  });

  it('stops pushing after dispose', () => {
    const harness = badgeHarness();
    // Only the writer is disposed: the sessions keep counting, but no
    // push reaches the rail after disposal.
    harness.disposeBadge();
    const pushes = harness.badges.length;
    harness.acp.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    harness.chat.subscribers[0]?.({
      kind: 'turn-finished',
      outcome: {...OUTCOME},
    });
    expect(harness.badges.length).toBe(pushes);
    expect(harness.execution.store.get().unreadApprovals).toBe(1);
    harness.teardown();
  });
});
