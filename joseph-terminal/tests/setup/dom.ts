/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Setup file for the jsdom test projects: registers the
 * jest-dom matchers, pins the interface locale to English and unmounts
 * rendered React trees after each test.
 */

import '@testing-library/jest-dom/vitest';
import {cleanup} from '@testing-library/react';
import {afterEach} from 'vitest';
import {setActiveLocale} from '../../packages/i18n/src/index';

// Pin the interface locale: the suites assert exact English text, and the
// runner's system locale must not leak into formatting or resolution.
setActiveLocale('en');

afterEach(() => {
  cleanup();
});
