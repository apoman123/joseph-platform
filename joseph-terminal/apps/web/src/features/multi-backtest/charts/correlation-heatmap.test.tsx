/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the correlation heatmap: one cell
 * per label pair with the diverging colours, the head summary, the
 * capped-grid note, missing cells as em dashes and the empty state.
 */

import type {MultiCorrelation} from '@joseph/contracts';
import {render, screen} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {CorrelationHeatmap} from './correlation-heatmap';

/**
 * Builds one correlation section.
 * @param labels The instrument labels.
 * @param matrix The cell values, null where undefined.
 * @return The correlation section.
 */
function correlationOf(
  labels: string[],
  matrix: Array<Array<number | null>>
): MultiCorrelation {
  return {
    labels,
    matrix,
    average_pairwise: labels.length > 1 ? 0.15 : null,
    diversification_score: labels.length > 1 ? 0.85 : null,
  };
}

describe('CorrelationHeatmap', () => {
  it('renders one cell per label pair with the diverging colours', () => {
    render(
      <CorrelationHeatmap
        correlation={correlationOf(
          ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
          [
            [1, 0.15],
            [0.15, 1],
          ]
        )}
      />
    );
    expect(
      screen.getByTestId('correlation-cell-mock:perp:BTCUSD-mock:perp:ETHUSD')
    ).toHaveTextContent('0.15');
    const diagonal = screen.getByTestId(
      'correlation-cell-mock:perp:BTCUSD-mock:perp:BTCUSD'
    );
    expect(diagonal).toHaveTextContent('1.00');
    // Positive cells mix the profit token into their background.
    expect(diagonal.getAttribute('style')).toContain('var(--bid)');
    expect(screen.getByTestId('correlation-summary')).toHaveTextContent(
      'Average pairwise 15% · diversification 85%'
    );
  });

  it('keeps a missing cell as an em dash', () => {
    render(
      <CorrelationHeatmap
        correlation={correlationOf(
          ['a', 'b'],
          [
            [1, null],
            [null, 1],
          ]
        )}
      />
    );
    expect(screen.getByTestId('correlation-cell-a-b')).toHaveTextContent('—');
  });

  it('notes the labels the 100-label budget drops', () => {
    const labels: string[] = [];
    for (let index = 0; index < 120; index += 1) {
      labels.push(`i${index}`);
    }
    render(
      <CorrelationHeatmap
        correlation={correlationOf(
          labels,
          labels.map(() => labels.map(() => 1))
        )}
      />
    );
    expect(screen.getByTestId('correlation-capped')).toHaveTextContent(
      'Showing the first 100 of 120 instruments.'
    );
    expect(screen.getAllByTestId(/^correlation-cell-/)).toHaveLength(10_000);
  });

  it('notes an empty matrix', () => {
    render(<CorrelationHeatmap correlation={correlationOf([], [])} />);
    expect(screen.getByTestId('correlation-empty')).toBeTruthy();
  });
});
