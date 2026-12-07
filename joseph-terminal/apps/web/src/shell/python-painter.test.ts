/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Bounds of declarative script tables. */

import {describe, expect, it} from 'vitest';
import {TABLE_MAX_COLUMNS, TABLE_MAX_ROWS, tableCells} from './python-painter';

describe('tableCells', () => {
  it('keeps a seasonality row of a label, twelve months and the year', () => {
    const header = [
      'Date',
      ...['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun'],
      ...['Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'],
      'Year',
    ];
    const cells = tableCells([header, ['2025', ...header.slice(1)]]);
    expect(cells[0]).toEqual(header);
    expect(cells[1]).toHaveLength(14);
  });

  it('bounds rows and columns and skips malformed rows', () => {
    const wide = Array.from({length: 40}, (_, i) => i);
    const rows = [...Array.from({length: 30}, () => wide), 'not a row'];
    const cells = tableCells(rows);
    expect(cells).toHaveLength(TABLE_MAX_ROWS);
    expect(cells[0]).toHaveLength(TABLE_MAX_COLUMNS);
    expect(cells[0]?.[3]).toBe('3');
    expect(tableCells('nope')).toEqual([]);
  });
});
