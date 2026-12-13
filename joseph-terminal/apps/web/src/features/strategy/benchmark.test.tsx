/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the benchmark comparison chart: the
 * analytics tiles and the strategy-versus-benchmark equity overlay, plus
 * the muted note a run without a benchmark symbol renders.
 */

import type {BacktestReport} from '@joseph/contracts';
import {
  demoProps,
  runDemoStrategy,
  type DemoOrder,
  type DemoStrategyBar,
} from '@joseph/mock-provider';
import {render, screen} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {BenchmarkChart} from './benchmark';

/** One day in milliseconds. */
const DAY = 86_400_000;

/** Context of the hand-worked runs. */
const CONTEXT = {symbol: 'TEST', timeframe: '1d', inputs: []};

/**
 * Returns a flat bar on day `day`.
 * @param day Day index.
 * @param open Open.
 * @param close Close.
 * @return Bar with high and low one away from the body.
 */
function bar(day: number, open: number, close: number): DemoStrategyBar {
  return {
    time_ms: day * DAY,
    open,
    high: Math.max(open, close) + 1,
    low: Math.min(open, close) - 1,
    close,
  };
}

/**
 * Orders the hand-worked runs place: a long on day 0, a short reversal
 * on day 1 and a close on day 3.
 * @param i Bar index.
 * @return Orders.
 */
function script(i: number): DemoOrder[] {
  if (i === 0) return [{action: 'long', id: 'L'}];
  if (i === 1) return [{action: 'short', id: 'S', comment: 'Flip'}];
  if (i === 3) return [{action: 'close', id: 'X'}];
  return [];
}

/**
 * Returns the hand-worked report with a benchmark fixture attached: the
 * benchmark equity walks the run's timestamps on its own synthetic path.
 * @return The report.
 */
function reportWithBenchmark(): BacktestReport {
  const bars = [
    bar(0, 100, 100),
    bar(1, 100, 104),
    bar(2, 110, 110),
    bar(3, 110, 106),
    bar(4, 106, 106),
  ];
  const {report} = runDemoStrategy(
    bars,
    demoProps({initial_capital: 1000}, 0.01),
    script,
    CONTEXT
  );
  const walk = [1000, 1010, 1020, 1015, 1025];
  return {
    ...report,
    benchmark: {
      instrument: 'mock:perp:ETHUSD',
      alpha: 0.001,
      beta: 0.5,
      information_ratio: 0.25,
      equity: report.equity.map((point, i) => ({
        time_ms: point.time_ms,
        equity: walk[i] ?? 1000,
      })),
    },
  };
}

describe('BenchmarkChart', () => {
  it('tiles the analytics and overlays the benchmark equity', () => {
    render(<BenchmarkChart report={reportWithBenchmark()} />);
    expect(screen.getByTestId('benchmark-tiles')).toBeInTheDocument();
    // The symbol names both the tile and the legend entry.
    expect(screen.getAllByText('mock:perp:ETHUSD')).toHaveLength(2);
    // Alpha 0.001 per bar is 0.10%; beta 0.5 and the ratio 0.25 render.
    expect(screen.getByText('0.10%')).toBeInTheDocument();
    expect(screen.getByText('0.50')).toBeInTheDocument();
    expect(screen.getByText('0.25')).toBeInTheDocument();
    // The overlay draws both series.
    const svg = screen.getByRole('img');
    const lines = svg.querySelectorAll('polyline');
    expect(lines).toHaveLength(2);
  });

  it('notes a run that names no benchmark', () => {
    const report = reportWithBenchmark();
    render(<BenchmarkChart report={{...report, benchmark: null}} />);
    expect(screen.getByTestId('benchmark-empty')).toBeInTheDocument();
  });
});
