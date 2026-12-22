/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Long position planner: entry, target and stop boxes with
 * reward/risk. A planning aid only; it never places orders.
 */

import {createPositionTool} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Long position tool. */
export const longPositionTool = createPositionTool('long', {
  id: 'long-position',
  version: 1,
  get displayName() {
    return translate('Long position', 'packages');
  },
  group: 'trading',
  icon: 'arrow-up-right',
  anchorCount: 1,
});
