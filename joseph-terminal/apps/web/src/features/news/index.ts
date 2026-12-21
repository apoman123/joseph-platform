/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview News feature: the licensed news feed and the
 * news-driven sentiment verdict of the active chart's ticker, in the
 * side panel next to the market info.
 */

import type {WebFeature} from '../../shell/react-bindings';
import {shellManifest} from '../shell/manifest';
import {NewsPanel} from './news-panel';

/** The news feature; it contributes the side-panel news widget. */
export const NEWS_FEATURE: WebFeature = {
  manifest: shellManifest(
    'news',
    'News',
    'Licensed news feed and news-driven sentiment for the active instrument.',
    {
      uiSlots: ['side-panel'],
      requiredCapabilities: ['market'],
      permissions: ['market:read'],
    }
  ),
  activate(ctx) {
    const remove = ctx.slots.contribute('side-panel', {
      id: 'news',
      title: 'News',
      order: 15,
      icon: 'book',
      view: NewsPanel,
    });
    return remove;
  },
};
