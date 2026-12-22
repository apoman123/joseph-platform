/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview The top bar's Alert button (Create alert, Alt+A). */

'use client';
import {translate} from '@joseph/i18n';
import {AlarmClock} from 'lucide-react';
import type {ReactNode} from 'react';

/**
 * Renders the top bar's Alert button.
 * @param props `run` creates an alert on the active chart.
 * @param props.run Called on click.
 * @return Button element.
 */
export function AlertTopBarButton({run}: {run: () => void}): ReactNode {
  return (
    // Icon-only like the other top-bar controls: the bar is already at its
    // width limit on a 1440px viewport, and a text label here would push
    // the theme toggle and palette off-screen. The aria-label and tooltip
    // still name the action.
    <button
      type="button"
      className="j-btn j-btn--ghost j-btn--icon"
      aria-label={translate('Create alert', 'features-other')}
      title={translate('Create alert (Alt+A)', 'features-other')}
      data-testid="topbar-alert"
      onClick={run}
    >
      <AlarmClock size={16} aria-hidden="true" />
    </button>
  );
}
