/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview The closing-price sparkline of the heatmap hover card. */

import {render, screen} from '@testing-library/react';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {ClosingSparkline} from './tooltip';

/**
 * Replaces the canvas 2D context with recording stubs.
 * @return Recorded path calls.
 */
function stubCanvas() {
  const context = {
    clearRect: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    stroke: vi.fn(),
    strokeStyle: '',
    lineWidth: 0,
  };
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
    context as unknown as CanvasRenderingContext2D
  );
  return context;
}

afterEach(() => void vi.restoreAllMocks());

describe('ClosingSparkline', () => {
  it('names its closing prices for assistive technology', () => {
    stubCanvas();
    render(<ClosingSparkline values={['101.5', '99.25', '103']} />);
    expect(
      screen.getByRole('img', {
        name: 'Recent daily closes, oldest first: 101.5, 99.25, 103',
      })
    ).toBeInTheDocument();
  });

  it('draws one point per close, the highest at the top', () => {
    const context = stubCanvas();
    render(<ClosingSparkline values={['10', '20', '15']} />);
    expect(context.moveTo).toHaveBeenCalledTimes(1);
    expect(context.lineTo).toHaveBeenCalledTimes(2);
    const [first] = context.moveTo.mock.calls;
    const [high, last] = context.lineTo.mock.calls;
    // A 480 × 64 canvas with a 2 px margin.
    expect(first).toEqual([2, 62]);
    expect(high).toEqual([240, 2]);
    expect(last).toEqual([478, 32]);
    expect(context.stroke).toHaveBeenCalledTimes(1);
  });

  it('draws a flat line through the middle when every close is equal', () => {
    const context = stubCanvas();
    render(<ClosingSparkline values={['5', '5']} />);
    expect(context.moveTo).toHaveBeenCalledWith(2, 32);
    expect(context.lineTo).toHaveBeenCalledWith(478, 32);
  });

  it('draws nothing for a single or non-numeric close', () => {
    const context = stubCanvas();
    const {rerender} = render(<ClosingSparkline values={['5']} />);
    rerender(<ClosingSparkline values={['5', 'n/a']} />);
    expect(context.stroke).not.toHaveBeenCalled();
  });
});
