/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the multi-backtest feature shell:
 * the side panel and the bottom-panel placeholder, the
 * `multi-backtest.openReport` deep link (including a refused panel
 * request), and clean disposal. The picker, launch and progress
 * interactions have their own test files.
 */

import {act, screen} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {
  createFakeContext,
  renderFeature,
} from '../trading/testing/fake-context';
import {MULTI_BACKTEST_FEATURE} from './index';

describe('MULTI_BACKTEST_FEATURE', () => {
  it('contributes the side-panel and bottom-panel views', async () => {
    const ctx = createFakeContext();
    const {dispose} = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
    expect(screen.getByTestId('multi-backtest.panel')).toBeInTheDocument();
    const side = ctx.contributions('side-panel');
    expect(side.map(contribution => contribution.id)).toEqual([
      'multi-backtest',
    ]);
    expect(side[0]?.order).toBe(35);
    const bottom = ctx.contributions('bottom-panel');
    expect(bottom.map(contribution => contribution.id)).toEqual([
      'multi.report',
    ]);
    expect(bottom[0]?.order).toBe(52);
    dispose();
    expect(ctx.contributions('side-panel')).toEqual([]);
    expect(ctx.contributions('bottom-panel')).toEqual([]);
  });

  it('opens the requested run through the deep-link event', async () => {
    const ctx = createFakeContext();
    const shown: unknown[] = [];
    ctx.commands.register({
      id: 'shell.showPanel',
      title: 'Show a panel tab',
      run: args => {
        shown.push(args);
      },
    });
    const {dispose} = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'bottom-panel',
      'multi.report',
      ctx
    );
    expect(screen.getByTestId('multi-report.panel')).toBeInTheDocument();
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_0123456789abcdef',
      });
    });
    expect(screen.getByTestId('multi-report.requested')).toHaveTextContent(
      'mrun_0123456789abcdef'
    );
    expect(shown).toEqual([{slot: 'bottom-panel', id: 'multi.report'}]);
    dispose();
  });

  it('swallows a refused panel request', async () => {
    const ctx = createFakeContext();
    ctx.commands.register({
      id: 'shell.showPanel',
      title: 'Show a panel tab',
      run: async () => {
        throw new Error('panel refused');
      },
    });
    const {dispose} = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
    // The deep link still records the run; the refused panel command
    // must not escape as an unhandled rejection.
    await act(async () => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_0000000000000003',
      });
    });
    expect(screen.getByTestId('multi-backtest.requested')).toHaveTextContent(
      'mrun_0000000000000003'
    );
    dispose();
  });

  it('shows the requested run in the side panel too', async () => {
    const ctx = createFakeContext();
    const {dispose} = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_0123456789abcdef',
      });
    });
    expect(screen.getByTestId('multi-backtest.requested')).toHaveTextContent(
      'mrun_0123456789abcdef'
    );
    dispose();
  });

  it('stops reacting to the deep link after disposal', async () => {
    const ctx = createFakeContext();
    const {dispose} = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
    dispose();
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_aaaaaaaaaaaaaaaa',
      });
    });
    expect(screen.getByTestId('multi-backtest.panel')).toBeInTheDocument();
    expect(
      screen.queryByTestId('multi-backtest.requested')
    ).not.toBeInTheDocument();
  });
});
