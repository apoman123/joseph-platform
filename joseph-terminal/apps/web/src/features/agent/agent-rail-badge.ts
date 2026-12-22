/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The agent rail badge: the feature-level combiner that
 * turns the conversation's unread turns and the execution's pending
 * approval cards into the single attention badge on the agent rail tab.
 * Approvals outrank unread turns — a waiting card is a decision the
 * user owes (its turn's deadline is paused on it), while an unread turn
 * is only news — so while any card waits the badge names the approvals,
 * and the unread label resurfaces once none wait. Only a changed badge
 * is pushed, so streaming events never churn the rail, and the badge
 * only ever counts and names: it never answers a request.
 */

import {
  type Disposer,
  type ReadableStore,
  type SlotBadge,
} from '@joseph/feature-registry';
import {unreadBadgeLabel} from './agent-chat';
import {approvalBadgeLabel} from './agent-execution';
import {type AgentChatSessionState} from './agent-chat-session';
import {type AgentExecutionSessionState} from './agent-execution-session';

/** The two unread counts the agent rail badge combines. */
export interface AgentRailBadgeCounts {
  /** Turns that finished or failed while the panel was closed. */
  unread: number;
  /** Approval cards that still wait while the panel is closed. */
  unreadApprovals: number;
}

/** What the rail badge writer needs from its caller. */
export interface AgentRailBadgeInput {
  /** The conversation session's state store. */
  chat: ReadableStore<AgentChatSessionState>;
  /** The execution session's state store. */
  execution: ReadableStore<AgentExecutionSessionState>;
  /** Sets the rail attention badge, when the host supports it. */
  setBadge: (badge: SlotBadge | null) => void;
}

/**
 * Returns the rail badge for one combined state. Pending approvals
 * outrank unread turns: while any card waits the label names the
 * approvals; the unread-turn label carries the dot once none wait;
 * with neither signal the badge clears.
 * @param counts The unread turns and the waiting approval cards.
 * @return The badge, or null when nothing waits.
 */
export function railBadge(counts: AgentRailBadgeCounts): SlotBadge | null {
  if (counts.unreadApprovals > 0) {
    return {
      label: approvalBadgeLabel(counts.unreadApprovals),
      tone: 'attention',
    };
  }
  if (counts.unread > 0) {
    return {label: unreadBadgeLabel(counts.unread), tone: 'attention'};
  }
  return null;
}

/**
 * Creates the feature's rail badge writer: it watches both session
 * stores and pushes the combined badge whenever its label changes, so
 * streaming events never re-render the rail. The writer only ever
 * counts and names — the decisions stay with the user, and nothing
 * here travels to the host.
 * @param input The two session stores and the badge sink.
 * @return Disposer that stops the badge updates.
 */
export function createAgentRailBadge(input: AgentRailBadgeInput): Disposer {
  let lastKey: string | null = null;
  const sync = (): void => {
    const badge = railBadge({
      unread: input.chat.get().unread,
      unreadApprovals: input.execution.get().unreadApprovals,
    });
    const key = badge?.label ?? null;
    if (key === lastKey) return;
    lastKey = key;
    input.setBadge(badge);
  };
  const disposeChat = input.chat.subscribe(sync);
  const disposeExecution = input.execution.subscribe(sync);
  return () => {
    disposeChat();
    disposeExecution();
  };
}
