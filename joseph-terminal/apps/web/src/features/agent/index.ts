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
 * are created at activation (the threads, the unread count and the
 * rail badge outlive tab switches) and disposed with the feature.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {createAgentChatSession} from './agent-chat-session';
import {createAgentExecutionSession} from './agent-execution-session';
import {agentFeatureView} from './agent-panel';

/** The agent feature; it contributes the side-panel status, conversation and execution widget. */
export const AGENT_FEATURE: WebFeature = {
  manifest: {
    id: 'agent',
    version: '1.2.0',
    owner: 'terminal-agent',
    displayName: 'Agent',
    description:
      'Status, conversation and execution of the local agent bridge beside the chart: the read-only status board over the market feeds, positions and alert jobs the terminal already serves, a chat thread over the desktop bridge’s agent sessions, and an execution surface whose dangerous-command approvals arrive as cards.',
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
    // The session is feature-level: the thread, the unread count and
    // the rail badge outlive the panel's mount, so a turn that finishes
    // while the tab is closed still dots the rail.
    const session = createAgentChatSession({
      agentChat: ctx.clients.agentChat,
      setBadge: badge => ctx.slots.setBadge?.('side-panel', 'agent', badge),
      notify: (message, tone) => void ctx.notifier.notify(message, tone),
    });
    // The execution session is feature-level too: the thread and the
    // pending approval cards outlive the panel's mount, and a decision
    // only ever travels through the wired client.
    const execution = createAgentExecutionSession({
      agentAcp: ctx.clients.agentAcp,
      notify: (message, tone) => void ctx.notifier.notify(message, tone),
    });
    const disposeContribution = ctx.slots.contribute('side-panel', {
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
      view: agentFeatureView(session, execution),
    });
    return () => {
      session.dispose();
      execution.dispose();
      disposeContribution();
    };
  },
};
