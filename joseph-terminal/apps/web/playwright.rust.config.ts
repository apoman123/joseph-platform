/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Browser tests for a fresh Rust migration server or container. */

import {defineConfig, devices} from '@playwright/test';
import {desktopProfile} from './playwright.browser';

/** Desktop browser profile for this fresh fixture-server run. */
const profile = desktopProfile();

export default defineConfig({
  testDir: './e2e-rust',
  // Not inside test-results/: the main suite empties that folder when it
  // runs after this one in the same job.
  outputDir: './test-results-rust',
  timeout: 20_000,
  workers: 1,
  use: {
    ...devices[profile],
    // Pin the browser locale: the suites assert exact English text.
    locale: 'en-US',
    baseURL: process.env.JOSEPH_RUST_URL ?? 'http://127.0.0.1:8040',
  },
});
