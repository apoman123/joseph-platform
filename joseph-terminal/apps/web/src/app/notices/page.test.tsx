/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component test for the licenses and notices page: it shows
 * the terminal's MIT license and the third-party credits.
 */

import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {render, screen} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import NoticesPage from './page';

/** The terminal's LICENSE file, five levels above this folder. */
const LICENSE_PATH = join(import.meta.dirname, '../../../../../LICENSE');

describe('NoticesPage', () => {
  it('shows the MIT license text from LICENSE and the credits', () => {
    const {container} = render(<NoticesPage />);
    const licenseText = screen.getByLabelText('MIT License text');
    expect(licenseText.textContent).toBe(readFileSync(LICENSE_PATH, 'utf8'));
    expect(
      screen.getByText(/released under the MIT License/)
    ).toBeInTheDocument();
    expect(
      screen.getByRole('link', {name: /lightweight-charts-drawing/})
    ).toHaveAttribute(
      'href',
      'https://github.com/deepentropy/lightweight-charts-drawing'
    );
    expect(
      screen.getByRole('link', {name: 'https://www.tradingview.com/'})
    ).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/AGPL|Affero/);
  });
});
