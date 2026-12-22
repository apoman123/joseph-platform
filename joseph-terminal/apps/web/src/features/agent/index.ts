/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Agent feature: the read-only Tier-1 status of the
 * local agent bridge beside the chart, with a status board over the
 * market feeds, positions and alert jobs the terminal already serves,
 * and the Tier-2 conversation over the desktop bridge's chat sessions.
 * The conversation session is created at activation (the thread and
 * the rail attention badge outlive tab switches) and disposed with the
 * feature.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {createAgentChatSession} from './agent-chat-session';
import {agentFeatureView} from './agent-panel';

/** The agent feature; it contributes the side-panel status and conversation widget. */
export const AGENT_FEATURE: WebFeature = {
  manifest: {
    id: 'agent',
    version: '1.1.0',
    owner: 'terminal-agent',
    displayName: 'Agent',
    description:
      'Status and conversation of the local agent bridge beside the chart: the read-only status board over the market feeds, positions and alert jobs the terminal already serves, plus a chat thread over the desktop bridge’s agent sessions.',
    uiSlots: ['side-panel'],
    permissions: ['market:read', 'orders:read', 'strategy:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'No persisted data; the status and the conversation are read live from the desktop bridge and the terminal clients, and the thread lives only in the page.',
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
    const disposeContribution = ctx.slots.contribute('side-panel', {
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
      view: agentFeatureView(session),
    });
    return () => {
      session.dispose();
      disposeContribution();
    };
  },
};
