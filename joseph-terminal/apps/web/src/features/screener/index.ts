/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Screener feature: screens of a watchlist, a preset list
 * or a venue with fixed metric columns, indicator and script value
 * columns, a Pine Screener and column filters, run on the market engine.
 */

import {createElement} from 'react';
import type {WebFeature, WebSlotProps} from '../../shell/react-bindings';
import {ScreenerPanel} from './screener-panel';

/**
 * Renders the screener panel with the slot's context.
 * @param props Slot props.
 * @return Element.
 */
function ScreenerSlot(props: WebSlotProps) {
  return createElement(ScreenerPanel, {ctx: props.ctx});
}

/** The screener feature. */
export const SCREENER_FEATURE: WebFeature = {
  manifest: {
    id: 'screener',
    version: '1.0.0',
    owner: 'terminal-trading',
    displayName: 'Screener',
    description:
      'Market screener: watchlist, preset or venue universes, price and performance columns, up to 15 indicator or script columns, a Pine Screener and column filters, run on the market engine.',
    uiSlots: ['side-panel'],
    requiredCapabilities: ['market'],
    permissions: ['market:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'Screens and saved screener setups live on the market engine; removal deletes only local settings.',
    },
  },
  activate(ctx) {
    return ctx.slots.contribute('side-panel', {
      id: 'screener',
      title: 'Screener',
      order: 20,
      icon: 'filter',
      view: ScreenerSlot,
    });
  },
};
