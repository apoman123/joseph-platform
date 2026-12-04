/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Browser tests for a fresh Rust migration server or container. */

import {defineConfig, devices} from '@playwright/test';

/** Desktop browser profile for this fresh fixture-server run. */
const profile =
  process.env.E2E_BROWSER === 'firefox'
    ? 'Desktop Firefox'
    : process.env.E2E_BROWSER === 'webkit'
      ? 'Desktop Safari'
      : 'Desktop Chrome';

export default defineConfig({
  testDir: './e2e-rust',
  outputDir: '../../../target/playwright-rust',
  timeout: 20_000,
  workers: 1,
  use: {
    ...devices[profile],
    baseURL: process.env.JOSEPH_RUST_URL ?? 'http://127.0.0.1:8040',
  },
});
