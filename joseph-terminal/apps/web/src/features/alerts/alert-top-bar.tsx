/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview The top bar's Alert button (Create alert, Alt+A). */

'use client';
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
    <button
      type="button"
      className="j-btn j-btn--ghost"
      aria-label="Create alert"
      title="Create alert (Alt+A)"
      data-testid="topbar-alert"
      onClick={run}
    >
      <AlarmClock size={16} aria-hidden="true" />
      <span>Alert</span>
    </button>
  );
}
