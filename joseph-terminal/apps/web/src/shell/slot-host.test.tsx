/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the slot host's rail attention badge: a tab
 * carries its contribution's badge dot while the badge is set, its
 * accessible name says what the badge means, and clearing the badge
 * removes both.
 */

import {act, render, screen} from '@testing-library/react';
import type {ReactElement} from 'react';
import {describe, expect, it} from 'vitest';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import type {WebFeature} from './react-bindings';
import {RuntimeProvider} from './runtime-context';
import {SlotTabs} from './slot-host';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Renders a placeholder body for the badge tab.
 * @return Panel element.
 */
function BadgeView(): ReactElement {
  return <div>Badge panel.</div>;
}

/** A feature contributing one side-panel tab so a badge can be set on it. */
const BADGE_FEATURE: WebFeature = {
  manifest: {
    id: 'test-badge',
    version: '1.0.0',
    owner: 'terminal-test',
    displayName: 'Test Badge',
    description: 'Contributes one tab so the rail badge can be tested.',
    uiSlots: ['side-panel'],
    permissions: [],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes: 'Test-only feature; it has nothing to remove.',
    },
  },
  activate(ctx) {
    return ctx.slots.contribute('side-panel', {
      id: 'badge',
      title: 'Badge',
      order: 1,
      icon: 'activity',
      view: BadgeView,
    });
  },
};

/**
 * Creates and activates a runtime hosting only the badge feature.
 * @return Runtime.
 */
async function badgeDock(): Promise<TerminalRuntime> {
  const runtime = createRuntime(() => [BADGE_FEATURE], DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

describe('SlotTabs attention badge', () => {
  it('shows the badge dot, names it, and clears it', async () => {
    const runtime = await badgeDock();
    render(
      <RuntimeProvider runtime={runtime}>
        <SlotTabs
          slot="side-panel"
          label="Side panel"
          orientation="side"
          storagePrefix="joseph.badge-test"
        />
      </RuntimeProvider>
    );
    // No badge yet: the tab's name is its title alone.
    expect(screen.queryByTestId('tab-badge-badge')).not.toBeInTheDocument();
    expect(screen.getByRole('tab', {name: 'Badge'})).toBeInTheDocument();
    act(() => {
      runtime.slots.setBadge?.('side-panel', 'badge', {
        label: '2 unread agent turns',
        tone: 'attention',
      });
    });
    expect(screen.getByTestId('tab-badge-badge')).toBeInTheDocument();
    // The accessible name carries the badge's meaning.
    expect(
      screen.getByRole('tab', {name: 'Badge: 2 unread agent turns'})
    ).toBeInTheDocument();
    act(() => {
      runtime.slots.setBadge?.('side-panel', 'badge', null);
    });
    expect(screen.queryByTestId('tab-badge-badge')).not.toBeInTheDocument();
    expect(screen.getByRole('tab', {name: 'Badge'})).toBeInTheDocument();
  });
});
