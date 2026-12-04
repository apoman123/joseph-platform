/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for shell pieces (jsdom; the canvas chart
 * itself is covered by Playwright).
 */

import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import {activeChart} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {
  MARKET_OVERVIEW_FEATURE,
  marketOverviewOpen,
  setMarketOverview,
} from '../features/shell/market-overview';
import {CommandPalette, StatusBar, Toasts} from './chrome';
import {DrawingToolbar} from './drawing-toolbar';
import {DrawingFavorites, DRAWING_FAVORITES} from './drawing-favorites';
import {ProvenanceBadge, ProvenanceRibbon, provenanceLabel} from './provenance';
import type {WebFeature} from './react-bindings';
import {RuntimeProvider} from './runtime-context';
import {SlotTabs} from './slot-host';
import {TopBar, worstFeedState} from './top-bar';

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
 * Creates and activates a DEMO runtime.
 * @param extra Features registered after the composed ones.
 * @return Runtime.
 */
async function demoRuntime(extra: WebFeature[] = []): Promise<TerminalRuntime> {
  const runtime = createRuntime(rt => [...composeFeatures(rt), ...extra], DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

describe('provenance', () => {
  it('labels DEMO data unmistakably and explains it', () => {
    render(<ProvenanceBadge state="DEMO" />);
    expect(screen.getByTestId('provenance-badge')).toHaveTextContent(
      'Demo data'
    );
    expect(screen.getByTestId('provenance-badge')).toHaveAttribute(
      'title',
      expect.stringMatching(/Synthetic/)
    );
  });

  it('shows stale age and encodes state on the ribbon', () => {
    expect(provenanceLabel('STALE', 42_000)).toBe('Stale for 42 s');
    const {container} = render(<ProvenanceRibbon state="POLL" />);
    expect(container.firstChild).toHaveClass('ribbon--poll');
  });

  it('summarizes the worst provenance across panes', () => {
    expect(worstFeedState({a: 'LIVE', b: 'STALE'})).toBe('STALE');
    expect(worstFeedState({a: 'LIVE', b: 'DEMO'})).toBe('DEMO');
    expect(worstFeedState({})).toBe('CONNECTING');
    expect(worstFeedState({a: 'CLOSED', b: 'LIVE'})).toBe('LIVE');
    expect(worstFeedState({a: 'CLOSED'})).toBe('CLOSED');
    expect(worstFeedState({a: 'CLOSED', b: 'STALE'})).toBe('STALE');
  });

  it('labels an expected closed session without a stale-price warning', () => {
    render(<ProvenanceBadge state="CLOSED" ageMs={25_200_000} />);
    const badge = screen.getByTestId('provenance-badge');
    expect(badge).toHaveTextContent('Market closed');
    expect(badge).not.toHaveTextContent(/stale|blocked/i);
  });
});

describe('TopBar', () => {
  it('switches timeframe and layout through the workspace', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    fireEvent.click(
      within(screen.getByRole('navigation', {name: 'Timeframe'})).getByRole(
        'button',
        {name: '1h'}
      )
    );
    expect(runtime.selection.get().timeframe).toBe('1h');
    fireEvent.click(screen.getByTestId('layout-menu'));
    fireEvent.click(screen.getByTestId('layout-4'));
    expect(runtime.workspace.get().layout).toBe('4');
    expect(screen.getByTestId('order-mode')).toHaveTextContent('Paper trading');
  });

  it('adds built-in studies and toggles them per chart', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByTestId('indicators-menu'));
    fireEvent.click(await screen.findByTestId('add-study-builtin:rsi'));
    const chart = runtime.workspace.get().charts[0];
    expect(chart?.studies.map(study => study.study_id)).toEqual([
      'builtin:ema',
      'builtin:volume_delta',
      'builtin:pivot_points',
      'builtin:rsi',
    ]);
    const toggle = await screen.findByTestId('layer-toggle-builtin:rsi');
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    expect(
      runtime.workspace
        .get()
        .charts[0]?.studies.find(study => study.study_id === 'builtin:rsi')
        ?.visible
    ).toBe(false);
  });

  it('shows the market overview trigger only while its feature is on', async () => {
    const runtime = await demoRuntime();
    const {unmount} = render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    const trigger = screen.getByRole('button', {name: 'Market overview'});
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByLabelText('Chart style')).toBeNull();
    unmount();

    // A saved open overview neither renders nor hides the chart controls
    // while the feature is missing.
    const without = createRuntime(
      rt =>
        composeFeatures(rt).filter(
          feature => feature.manifest.id !== MARKET_OVERVIEW_FEATURE
        ),
      DEMO
    );
    await without.registry.activateAll();
    setMarketOverview(without, true);
    render(
      <RuntimeProvider runtime={without}>
        <TopBar />
      </RuntimeProvider>
    );
    expect(screen.queryByRole('button', {name: 'Market overview'})).toBeNull();
    expect(screen.getByLabelText('Chart style')).toBeInTheDocument();
  });

  it('opens a chart for a symbol picked over the market overview', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    const before = runtime.workspace.get();
    const previous = activeChart(before);
    fireEvent.click(screen.getByRole('button', {name: 'Market overview'}));
    fireEvent.click(screen.getByTestId('instrument-selector'));
    const listbox = await screen.findByRole('listbox', {name: 'Instruments'});
    const option = await waitFor(() => {
      const found = within(listbox)
        .getAllByRole('option')
        .find(
          item =>
            item.dataset.testid !==
            `instrument-option-${previous.instrument_id}`
        );
      if (!found) throw new Error('no other instrument listed');
      return found;
    });
    const picked = option.dataset.testid?.replace('instrument-option-', '');
    fireEvent.click(option);
    const after = runtime.workspace.get();
    expect(after.charts).toHaveLength(before.charts.length + 1);
    expect(activeChart(after)).toMatchObject({
      instrument_id: picked,
      view_type: 'candles',
    });
    // The chart behind the overview keeps its instrument.
    expect(
      after.charts.find(chart => chart.chart_id === previous.chart_id)
        ?.instrument_id
    ).toBe(previous.instrument_id);
    await waitFor(
      () => void expect(marketOverviewOpen(runtime.workspace.get())).toBe(false)
    );
  });
});

describe('DrawingToolbar', () => {
  it('lists registered tools and arms one via its command', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <DrawingToolbar />
      </RuntimeProvider>
    );
    expect(screen.getAllByRole('button').length).toBeGreaterThan(12);
    fireEvent.click(screen.getByTestId('tool-group-lines'));
    expect(screen.getByRole('menu', {name: 'Lines tools'})).toBeVisible();
    fireEvent.click(screen.getByTestId('tool-option-reference.trend-line'));
    await waitFor(
      () =>
        void expect(runtime.drawing.activeTool.get()).toBe(
          'reference.trend-line'
        )
    );
    expect(screen.getByTestId('tool-group-lines')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    expect(screen.getByTestId('undo')).toBeDisabled();
  });
});

describe('favorite drawing tools', () => {
  it('favorites a menu tool and persists movement and orientation in the workspace', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <DrawingToolbar />
        <DrawingFavorites />
      </RuntimeProvider>
    );
    fireEvent.click(screen.getByTestId('tool-group-lines'));
    fireEvent.click(
      screen.getByRole('menuitemcheckbox', {
        name: 'Favorite Trend line',
      })
    );
    const favorites = await screen.findByRole('toolbar', {
      name: 'Favorite drawing tools',
    });
    fireEvent.click(
      within(favorites).getByRole('button', {
        name: 'Draw Trend line',
      })
    );
    await waitFor(
      () =>
        void expect(runtime.drawing.activeTool.get()).toBe(
          'reference.trend-line'
        )
    );
    fireEvent.click(
      within(favorites).getByRole('button', {
        name: 'Vertical favorite drawing tools',
      })
    );
    await waitFor(
      () =>
        void expect(favorites).toHaveAttribute('aria-orientation', 'vertical')
    );
    fireEvent.keyDown(
      within(favorites).getByRole('button', {
        name: 'Move favorite drawing tools',
      }),
      {key: 'ArrowRight'}
    );
    await waitFor(
      () =>
        void expect(
          (
            runtime.workspace.get().panels as
              Record<string, unknown> | undefined
          )?.[DRAWING_FAVORITES]
        ).toMatchObject({
          tools: ['reference.trend-line'],
          vertical: true,
          left: 84,
        })
    );
    const canonical = JSON.parse(JSON.stringify(runtime.workspace.get())) as {
      panels: Record<string, unknown>;
    };
    expect(canonical.panels[DRAWING_FAVORITES]).toMatchObject({
      tools: ['reference.trend-line'],
      vertical: true,
      left: 84,
    });
  });
});

describe('SlotTabs', () => {
  it('renders contributions with their own context and isolates failures', async () => {
    const broken: WebFeature = {
      manifest: {
        id: 'test.broken',
        version: '1.0.0',
        owner: 'test',
        displayName: 'Broken',
        description: 'Throws on render',
        uiSlots: ['bottom-panel'],
        settingsSchemaVersion: 1,
        contractVersion: 1,
        removal: {notes: 'none'},
      },
      activate(ctx) {
        ctx.slots.contribute('bottom-panel', {
          id: 'broken',
          title: 'Broken panel',
          order: 1,
          view: () => {
            throw new Error('boom');
          },
        });
        return () => undefined;
      },
    };
    const runtime = await demoRuntime([broken]);
    const original = console.error;
    console.error = () => undefined;
    render(
      <RuntimeProvider runtime={runtime}>
        <SlotTabs
          slot="bottom-panel"
          label="Bottom panel"
          orientation="bottom"
        />
      </RuntimeProvider>
    );
    expect(screen.getByRole('alert')).toHaveTextContent(
      'Broken panel stopped working: boom'
    );
    fireEvent.click(screen.getByRole('tab', {name: /Data health/}));
    await screen.findByRole('table', {name: 'Venue data health'});
    console.error = original;
  });
});

describe('chrome', () => {
  it('opens the palette and runs a command with the keyboard', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <CommandPalette />
      </RuntimeProvider>
    );
    act(() => {
      void runtime.commands.execute('palette.open');
    });
    const input = await screen.findByRole('textbox', {name: 'Search commands'});
    fireEvent.change(input, {target: {value: 'eight charts'}});
    fireEvent.keyDown(input, {key: 'Enter'});
    await waitFor(() => void expect(runtime.workspace.get().layout).toBe('8'));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('shows demo status, attribution and toasts', async () => {
    const runtime = await demoRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <StatusBar />
        <Toasts />
      </RuntimeProvider>
    );
    expect(screen.getByText(/Demo mode: synthetic prices/)).toBeInTheDocument();
    expect(
      screen.getByRole('link', {name: /Lightweight Charts/})
    ).toHaveAttribute('href', expect.stringContaining('tradingview'));
    expect(
      screen.getByRole('link', {name: 'TradeX · Saifullah Shafin'})
    ).toHaveAttribute(
      'href',
      'https://github.com/saifullahshafin/open-source-tradingview'
    );
    act(() => void runtime.notifier.notify('Saved', 'success'));
    expect(screen.getByText('Saved')).toBeInTheDocument();
  });
});
