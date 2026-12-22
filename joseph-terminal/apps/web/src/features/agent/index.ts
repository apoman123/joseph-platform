/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Agent feature: the read-only Tier-1 status of the
 * local agent bridge beside the chart, with a status board over the
 * market feeds, positions and alert jobs the terminal already serves,
 * the Tier-2 conversation over the desktop bridge's chat sessions, and
 * the Tier-3 execution surface with its approval cards. Both sessions
 * are created at activation (the threads, the unread counts and the
 * rail badge outlive tab switches) and disposed with the feature.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {createAgentChatSession} from './agent-chat-session';
import {createAgentExecutionSession} from './agent-execution-session';
import {agentFeatureView} from './agent-panel';
import {createAgentRailBadge} from './agent-rail-badge';

/** The agent feature; it contributes the side-panel status, conversation and execution widget. */
export const AGENT_FEATURE: WebFeature = {
  manifest: {
    id: 'agent',
    version: '1.3.0',
    owner: 'terminal-agent',
    displayName: 'Agent',
    description:
      'Status, conversation and execution of the local agent bridge beside the chart: the read-only status board over the market feeds, positions and alert jobs the terminal already serves, a chat thread over the desktop bridge’s agent sessions, an execution surface whose dangerous-command approvals arrive as cards, and a rail badge that dots the tab while turns are unread or approvals wait.',
    uiSlots: ['side-panel'],
    permissions: ['market:read', 'orders:read', 'strategy:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'No persisted data; the status, the conversation and the execution are read live from the desktop bridge and the terminal clients, and the threads live only in the page.',
    },
  },
  activate(ctx) {
    // The sessions are feature-level: the threads, the unread counts
    // and the rail badge outlive the panel's mount, so a turn that
    // finishes or an approval that arrives while the tab is closed
    // still dots the rail.
    const session = createAgentChatSession({
      agentChat: ctx.clients.agentChat,
      notify: (message, tone) => void ctx.notifier.notify(message, tone),
    });
    // The execution session is feature-level too: the thread and the
    // pending approval cards outlive the panel's mount, and a decision
    // only ever travels through the wired client.
    const execution = createAgentExecutionSession({
      agentAcp: ctx.clients.agentAcp,
      notify: (message, tone) => void ctx.notifier.notify(message, tone),
    });
    // One badge writer for the feature: pending approvals outrank
    // unread turns, and the badge only ever counts and names — the
    // decisions stay with the user.
    const disposeRailBadge = createAgentRailBadge({
      chat: session.store,
      execution: execution.store,
      setBadge: badge => ctx.slots.setBadge?.('side-panel', 'agent', badge),
    });
    const disposeContribution = ctx.slots.contribute('side-panel', {
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
      view: agentFeatureView(session, execution),
    });
    return () => {
      disposeRailBadge();
      session.dispose();
      execution.dispose();
      disposeContribution();
    };
  },
};
