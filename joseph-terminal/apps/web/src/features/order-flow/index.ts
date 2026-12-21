/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Order-flow feature: the depth ladder of the selected
 * instrument's venue order book, in the side panel between the
 * watchlist and the news.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {OrderFlowPanel} from './order-flow-panel';

/** The order-flow feature; it contributes the side-panel depth ladder. */
export const ORDER_FLOW_FEATURE: WebFeature = {
  manifest: {
    id: 'order-flow',
    version: '1.0.0',
    owner: 'terminal-trading',
    displayName: 'Order flow',
    description:
      'Depth ladder of the venue order book behind the selected instrument: bid and ask rows with sizes and running totals, the spread and mid, and a live, stale or reconnecting status.',
    uiSlots: ['side-panel'],
    requiredCapabilities: ['market'],
    permissions: ['market:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes: 'No persisted data; the book is read from the market engine.',
    },
  },
  activate(ctx) {
    return ctx.slots.contribute('side-panel', {
      id: 'order-flow',
      title: 'Order flow',
      order: 12,
      icon: 'align-justify',
      view: OrderFlowPanel,
    });
  },
};
