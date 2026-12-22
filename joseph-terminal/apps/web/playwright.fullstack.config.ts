/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Full-stack browser system tests: the production web build
 * talks to the real market and execution engines (DEMO venue only, LIVE
 * trading off). Run with `pnpm test:e2e:fullstack`. `E2E_ENGINES` picks
 * the engine path: `rust` (the default) runs the workspace binaries from
 * `target/debug`; `python` runs the uv-run uvicorn services — for that
 * path, sync the market engine with its Rust built-ins first
 * (`uv sync --frozen --extra rust`); `uv run` keeps the extension because
 * its sync is inexact.
 */

import {defineConfig, devices} from '@playwright/test';
import {generateKeyPairSync} from 'node:crypto';

/**
 * Generates ephemeral test-only VAPID keys; no production secrets are used.
 * @return Environment values accepted by the market engine's push sender.
 */
function testPushKeys(): Record<string, string> {
  const {privateKey} = generateKeyPairSync('ec', {namedCurve: 'prime256v1'});
  const jwk = privateKey.export({format: 'jwk'});
  const publicKey = Buffer.concat([
    Buffer.from([4]),
    Buffer.from(jwk.x ?? '', 'base64url'),
    Buffer.from(jwk.y ?? '', 'base64url'),
  ]).toString('base64url');
  return {
    JOSEPH_WEB_PUSH_PRIVATE_KEY: jwk.d ?? '',
    JOSEPH_WEB_PUSH_PUBLIC_KEY: publicKey,
    JOSEPH_WEB_PUSH_CONTACT: 'mailto:tests@example.com',
  };
}

/** Per-run application keys enable registration tests without real recipients. */
const PUSH_KEYS = testPushKeys();

/** Port of the web server. */
const WEB = Number(process.env.E2E_WEB_PORT ?? 3158);
/** Port of the market engine. */
const MARKET = Number(process.env.E2E_MARKET_PORT ?? 18_000);
/** Port of the execution engine. */
const EXECUTION = Number(process.env.E2E_EXECUTION_PORT ?? 18_100);
/** How engines are started (`uv run --no-sync` reuses an existing venv). */
const UV_RUN = process.env.E2E_UV_RUN ?? 'uv run --frozen';
// Engine-path knob: `rust` (the default — the Rust services are the
// stack) or `python` (the uv-run uvicorn services, kept for parity
// debugging during the migration).
const ENGINES = process.env.E2E_ENGINES ?? 'rust';
const RUST = ENGINES === 'rust';
// A fresh database file per run keeps the Rust engines' persisted state
// (workspaces, paper accounts) clean across runs; the in-memory `sqlite://`
// of the Python path is per-connection for the Rust pools, so the Rust
// engines get file-backed stores instead.
const RUN_DB = `${Date.now()}-${process.pid}`;
/** Development bearer token the engines accept for the test tenant. */
const TOKEN = 'fullstack-token';
/** Service token the engines use between themselves. */
const SERVICE = 'fullstack-service-token';
/** Repository root, relative to this config's directory. */
const ROOT = '../../..';
/**
 * Starts one Rust engine binary with the repository root as its cwd.
 *
 * @param bin The engine binary name, e.g. `joseph-market-engine`.
 * @return The webServer command running the debug binary from the repository root.
 */
function rustEngine(bin: string): string {
  return process.platform === 'win32'
    ? `cd ${ROOT} && target\\debug\\${bin}.exe`
    : `cd ${ROOT} && ./target/debug/${bin}`;
}
/** Build-time environment that points the web build at both engines. */
const API = {
  NEXT_PUBLIC_MARKET_API_URL: `http://127.0.0.1:${MARKET}`,
  NEXT_PUBLIC_MARKET_WS_URL: `ws://127.0.0.1:${MARKET}`,
  NEXT_PUBLIC_EXECUTION_API_URL: `http://127.0.0.1:${EXECUTION}`,
  NEXT_PUBLIC_EXECUTION_WS_URL: `ws://127.0.0.1:${EXECUTION}`,
  NEXT_PUBLIC_DEV_TOKEN: TOKEN,
};
/** Environment shared by both engines: tokens, CORS and LIVE trading off. */
const ENGINE_ENV = {
  JOSEPH_DEV_TOKENS: `${TOKEN}:tenant-web:user-web`,
  JOSEPH_SERVICE_TOKEN: SERVICE,
  JOSEPH_CORS_ORIGINS: `http://127.0.0.1:${WEB}`,
  JOSEPH_LIVE_TRADING_ENABLED: 'false',
};

export default defineConfig({
  testDir: './e2e-fullstack',
  outputDir: './test-results-fullstack',
  timeout: 90_000,
  expect: {timeout: 15_000},
  workers: 1,
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${WEB}`,
    viewport: {width: 1440, height: 900},
    // Pin the browser locale: the suites assert exact English text.
    locale: 'en-US',
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  projects: [
    {
      name: 'chromium',
      use: {...devices['Desktop Chrome'], viewport: {width: 1440, height: 900}},
    },
  ],
  webServer: [
    {
      command: RUST
        ? rustEngine('joseph-market-engine')
        : `cd ${ROOT}/joseph-market-engine && ${UV_RUN} uvicorn joseph.bootstrap:create_application --factory --host 127.0.0.1 --port ${MARKET}`,
      url: `http://127.0.0.1:${MARKET}/health`,
      timeout: 120_000,
      reuseExistingServer: false,
      env: {
        ...ENGINE_ENV,
        ...PUSH_KEYS,
        JOSEPH_MCP_PUBLIC_URL: `http://127.0.0.1:${MARKET}/mcp`,
        JOSEPH_SCRIPT_RUNTIME:
          process.env.JOSEPH_SCRIPT_TESTS === '1' ? 'docker' : 'disabled',
        JOSEPH_EXECUTION_URL: `http://127.0.0.1:${EXECUTION}`,
        ...(RUST
          ? {
              // The Rust Market service: DEMO venue, a file-backed store
              // (terminal workspaces need a database), and the Python
              // interpreter as its script-sandbox worker.
              JOSEPH_RUST_BIND: `127.0.0.1:${MARKET}`,
              JOSEPH_RUST_SOURCE: 'mock',
              JOSEPH_RUST_DEV_TOKENS: `${TOKEN}:tenant-web:user-web`,
              JOSEPH_RUST_DATABASE_URL: `sqlite:///./target/fullstack-market-${RUN_DB}.db`,
              JOSEPH_RUST_PYTHON_WORKER: JSON.stringify([
                'uv',
                'run',
                '--frozen',
                '--project',
                'joseph-market-engine',
                'python',
              ]),
            }
          : {
              JOSEPH_DEMO_ONLY: 'true',
              JOSEPH_DATABASE_URL: 'sqlite://',
            }),
      },
    },
    {
      command: RUST
        ? rustEngine('joseph-execution-engine')
        : `cd ${ROOT}/joseph-execution-engine && ${UV_RUN} uvicorn joseph_execution.bootstrap:create_application --factory --host 127.0.0.1 --port ${EXECUTION}`,
      url: `http://127.0.0.1:${EXECUTION}/health`,
      timeout: 120_000,
      reuseExistingServer: false,
      env: {
        ...ENGINE_ENV,
        JOSEPH_MARKET_GATEWAY: 'http',
        JOSEPH_MARKET_URL: `http://127.0.0.1:${MARKET}`,
        ...(RUST
          ? {
              JOSEPH_DATABASE_URL: `sqlite:///./target/fullstack-execution-${RUN_DB}.db`,
              JOSEPH_EXECUTION_BIND: `127.0.0.1:${EXECUTION}`,
            }
          : {JOSEPH_DATABASE_URL: 'sqlite://'}),
      },
    },
    {
      command: `pnpm exec next build && pnpm exec next start -p ${WEB} -H 127.0.0.1`,
      url: `http://127.0.0.1:${WEB}`,
      timeout: 300_000,
      reuseExistingServer: false,
      env: {
        ...API,
        NEXT_DIST_DIR: process.env.E2E_DIST_DIR ?? '.next/fullstack',
      },
    },
  ],
});

export {API, TOKEN};
