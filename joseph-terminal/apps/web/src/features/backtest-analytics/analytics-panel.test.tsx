/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Integration tests for the backtest analytics panel: the
 * mock contract bundle flows through the source seam into the
 * category-grouped metrics table and the four charts; per-metric and
 * per-category toggles hide and show immediately; selections survive a
 * reload simulation through the persisted settings store; a run without a
 * benchmark renders a single-line equity chart and empty series render
 * placeholder cards without crashing.
 */

import {MemoryStorage, createSettingsStore} from '@joseph/feature-registry';
import {fireEvent, render, screen, within} from '@testing-library/react';
import {describe, expect, it, vi} from 'vitest';
import {AnalyticsPanel} from './analytics-panel';
import {parseAnalyticsBundle, type AnalyticsBundle} from './contract';
import type {AnalyticsSource} from './data-source';
import fixture from './fixtures/mock-bundle.json';
import noBenchmarkFixture from './fixtures/mock-bundle-no-benchmark.json';
import {MetricsTable} from './metrics-table';
import {
  DEFAULT_VISIBLE_METRICS,
  VISIBILITY_FEATURE_ID,
  VISIBILITY_SETTINGS_VERSION,
  createVisibilityController,
  type VisibilityController,
} from './visibility';

/**
 * Parses a fixture and fails the suite when it violates the contract.
 * @param payload The fixture value.
 * @param label Human name for the error message.
 * @return The validated bundle.
 * @throws Error When the fixture violates the contract.
 */
function mustParse(payload: unknown, label: string): AnalyticsBundle {
  const bundle = parseAnalyticsBundle(payload);
  if (bundle === null) {
    throw new Error(`The ${label} fixture does not match the contract.`);
  }
  return bundle;
}

/** The golden-derived mock bundle, validated once for the suite. */
const BUNDLE: AnalyticsBundle = mustParse(fixture, 'mock bundle');

/** The same run stripped of its benchmark. */
const NO_BENCHMARK: AnalyticsBundle = mustParse(
  noBenchmarkFixture,
  'no-benchmark bundle'
);

/**
 * Builds a synchronous source around a fixed bundle.
 * @param bundle The bundle to serve.
 * @return The source.
 */
function fixedSource(bundle: AnalyticsBundle): AnalyticsSource {
  return {
    load: () => Promise.resolve(bundle),
  };
}

/**
 * Creates a controller backed by fresh in-memory storage.
 * @return The controller.
 */
function freshController(): VisibilityController {
  return freshControllerOver(new MemoryStorage());
}

/**
 * Creates a controller over an existing storage instance.
 * @param storage The storage to read and write.
 * @return The controller.
 */
function freshControllerOver(storage: MemoryStorage): VisibilityController {
  return createVisibilityController(
    createSettingsStore(
      storage,
      VISIBILITY_FEATURE_ID,
      VISIBILITY_SETTINGS_VERSION
    )
  );
}

/**
 * Renders the panel and waits for the mock bundle to arrive.
 * @param source Optional source override.
 * @param controller Optional controller override.
 * @return The render result.
 */
async function renderPanel(
  source: AnalyticsSource = fixedSource(BUNDLE),
  controller: VisibilityController = freshController()
) {
  const result = render(
    <AnalyticsPanel source={source} controller={controller} />
  );
  await screen.findByTestId('metrics-table');
  return {...result, controller};
}

describe('analytics panel integration', () => {
  it('renders the metrics table and all four charts from the contract bundle', async () => {
    await renderPanel();
    expect(screen.getByTestId('metrics-table')).toBeInTheDocument();
    expect(screen.getByTestId('equity-chart')).toBeInTheDocument();
    expect(screen.getByTestId('drawdown-chart')).toBeInTheDocument();
    expect(screen.getByTestId('heatmap-chart')).toBeInTheDocument();
    expect(screen.getByTestId('rolling-sharpe-chart')).toBeInTheDocument();
    // The symbol shows in the run header and the equity legend.
    expect(screen.getAllByText('MOCK:STRAT-A').length).toBeGreaterThan(0);
  });

  it('groups metrics under their ten contract categories', async () => {
    await renderPanel();
    for (const category of BUNDLE.categories) {
      expect(
        screen.getByTestId(`category-${category.key}`)
      ).toBeInTheDocument();
    }
  });

  it('hides a metric immediately when its toggle is clicked', async () => {
    await renderPanel();
    // `comp` is visible in the default profile.
    const row = screen.getByTestId('metric-row-comp');
    expect(row).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('metric-toggle-comp'));
    expect(screen.queryByTestId('metric-row-comp')).not.toBeInTheDocument();
    // It collects in the restore strip and comes back on the second click.
    const strip = screen.getByTestId('hidden-strip-returns');
    expect(
      within(strip).getByTestId('metric-restore-comp')
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('metric-restore-comp'));
    expect(screen.getByTestId('metric-row-comp')).toBeInTheDocument();
  });

  it('hides a whole category with its group toggle and restores it', async () => {
    await renderPanel();
    const section = screen.getByTestId('category-risk_adjusted');
    expect(section).toHaveAttribute('data-category-visible', 'true');
    fireEvent.click(screen.getByTestId('category-toggle-risk_adjusted'));
    expect(section).toHaveAttribute('data-category-visible', 'false');
    // The group's rows are gone from the table entirely.
    expect(screen.queryByTestId('metric-row-sharpe')).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId('category-toggle-risk_adjusted'));
    expect(screen.getByTestId('metric-row-sharpe')).toBeInTheDocument();
  });

  it('keeps selections across a reload simulation', async () => {
    const storage = new MemoryStorage();
    const controller = freshControllerOver(storage);
    const {unmount} = await renderPanel(fixedSource(BUNDLE), controller);
    fireEvent.click(screen.getByTestId('metric-toggle-comp'));
    fireEvent.click(screen.getByTestId('category-toggle-tail_risk'));
    unmount();
    // A brand-new controller over the same storage reads the persisted
    // selections: the metric is hidden again and the category collapsed.
    const reloaded = freshControllerOver(storage);
    render(
      <AnalyticsPanel source={fixedSource(BUNDLE)} controller={reloaded} />
    );
    await screen.findByTestId('metrics-table');
    expect(screen.queryByTestId('metric-row-comp')).not.toBeInTheDocument();
    expect(screen.getByTestId('category-tail_risk')).toHaveAttribute(
      'data-category-visible',
      'false'
    );
  });

  it('resets to the default profile', async () => {
    await renderPanel();
    fireEvent.click(screen.getByTestId('metric-toggle-comp'));
    expect(screen.queryByTestId('metric-row-comp')).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId('visibility-reset'));
    expect(screen.getByTestId('metric-row-comp')).toBeInTheDocument();
  });

  it('renders a single-line equity chart without a benchmark', async () => {
    await renderPanel(fixedSource(NO_BENCHMARK));
    expect(screen.queryByTestId('benchmark-line')).not.toBeInTheDocument();
    expect(screen.getByTestId('equity-line')).toBeInTheDocument();
    // The benchmark-relative metrics are present but null: grey dashes.
    const alpha = screen.getByTestId('metric-value-alpha');
    expect(alpha).toHaveTextContent('—');
    expect(alpha.className).toContain('j-muted');
  });

  it('renders placeholder cards when a series is empty', async () => {
    const empty = mustParse(
      {
        ...fixture,
        series: {
          equity: [],
          benchmark_equity: null,
          drawdown: [],
          monthly_returns: {},
          rolling_sharpe: [],
        },
      },
      'empty-series bundle'
    );
    await renderPanel(fixedSource(empty));
    expect(screen.getByTestId('equity-empty')).toBeInTheDocument();
    expect(screen.getByTestId('drawdown-empty')).toBeInTheDocument();
    expect(screen.getByTestId('heatmap-empty')).toBeInTheDocument();
    expect(screen.getByTestId('rolling-sharpe-empty')).toBeInTheDocument();
  });

  it('shows an error notice when the source fails', async () => {
    render(
      <AnalyticsPanel
        source={{
          load: () => Promise.reject(new Error('endpoint down')),
        }}
        controller={freshController()}
      />
    );
    expect(await screen.findByTestId('panel-error')).toHaveTextContent(
      'endpoint down'
    );
  });
});

describe('metrics table unit behaviour', () => {
  it('shows the default profile count in the summary', () => {
    render(<MetricsTable bundle={BUNDLE} controller={freshController()} />);
    const summary = screen.getByTestId('metrics-summary');
    const expected = Object.keys(BUNDLE.metrics).filter(key =>
      DEFAULT_VISIBLE_METRICS.has(key)
    ).length;
    expect(summary).toHaveTextContent(
      `Showing ${expected} of ${Object.keys(BUNDLE.metrics).length} metrics`
    );
  });
});

describe('tearsheet export control', () => {
  /**
   * Stubs the browser download APIs for one test.
   * @return The captured download filenames and a restorer.
   */
  function stubDownload(): {filenames: string[]; restore: () => void} {
    const filenames: string[] = [];
    const realCreate = document.createElement.bind(document);
    const createSpy = vi
      .spyOn(document, 'createElement')
      .mockImplementation((tag: string) => {
        const el = realCreate(tag);
        if (tag === 'a') {
          const anchor = el as HTMLAnchorElement;
          vi.spyOn(anchor, 'click').mockImplementation(() => {
            filenames.push(anchor.download);
          });
        }
        return el;
      });
    const urlRecord = URL as unknown as {
      createObjectURL?: unknown;
      revokeObjectURL?: unknown;
    };
    const hadCreate = Object.prototype.hasOwnProperty.call(
      urlRecord,
      'createObjectURL'
    );
    urlRecord.createObjectURL = vi.fn(() => 'blob:mock');
    urlRecord.revokeObjectURL = vi.fn();
    return {
      filenames,
      restore: () => {
        createSpy.mockRestore();
        if (!hadCreate) {
          delete urlRecord.createObjectURL;
          delete urlRecord.revokeObjectURL;
        }
      },
    };
  }

  it('hides the export button for sources without export support', async () => {
    render(<AnalyticsPanel controller={freshController()} />);
    await screen.findByTestId('metrics-table');
    expect(screen.queryByTestId('panel-export')).not.toBeInTheDocument();
  });

  it('downloads the tearsheet when the export button is clicked', async () => {
    const download = stubDownload();
    const source: AnalyticsSource = {
      load: () => Promise.resolve(BUNDLE),
      exportTearsheet: () =>
        Promise.resolve(new Blob(['<html/>'], {type: 'text/html'})),
    };
    render(<AnalyticsPanel source={source} controller={freshController()} />);
    await screen.findByTestId('metrics-table');
    fireEvent.click(screen.getByTestId('panel-export'));
    await vi.waitFor(() => {
      expect(download.filenames).toHaveLength(1);
    });
    expect(download.filenames[0]).toContain('backtest-tearsheet-mock-strat-a');
    download.restore();
  });

  it('shows an inline notice when the export fails', async () => {
    const source: AnalyticsSource = {
      load: () => Promise.resolve(BUNDLE),
      exportTearsheet: () =>
        Promise.reject(new Error('tearsheet endpoint down')),
    };
    render(<AnalyticsPanel source={source} controller={freshController()} />);
    await screen.findByTestId('metrics-table');
    fireEvent.click(screen.getByTestId('panel-export'));
    expect(await screen.findByTestId('panel-export-error')).toHaveTextContent(
      'tearsheet endpoint down'
    );
  });
});
