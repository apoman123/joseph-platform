/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Short position planner: entry, target and stop boxes with
 * reward/risk. A planning aid only; it never places orders.
 */

import {createPositionTool} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Short position tool. */
export const shortPositionTool = createPositionTool('short', {
  id: 'short-position',
  version: 1,
  get displayName() {
    return translate('Short position', 'packages');
  },
  group: 'trading',
  icon: 'arrow-down-right',
  anchorCount: 1,
});
