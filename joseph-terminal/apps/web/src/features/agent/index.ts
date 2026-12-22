/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Agent feature: the read-only Tier-1 status of the
 * local agent bridge beside the chart, with a status board over the
 * market feeds, positions and alert jobs the terminal already serves.
 * The conversation runtime and the full panel are later waves.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {AgentPanel} from './agent-panel';

/** The agent feature; it contributes the side-panel status widget. */
export const AGENT_FEATURE: WebFeature = {
  manifest: {
    id: 'agent',
    version: '1.0.0',
    owner: 'terminal-agent',
    displayName: 'Agent',
    description:
      'Read-only status of the local agent bridge beside the chart, with a status board over the market feeds, positions and alert jobs the terminal already serves.',
    uiSlots: ['side-panel'],
    permissions: ['market:read', 'orders:read', 'strategy:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'No persisted data; the status is read live from the desktop bridge and the terminal clients.',
    },
  },
  activate(ctx) {
    return ctx.slots.contribute('side-panel', {
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
      view: AgentPanel,
    });
  },
};
