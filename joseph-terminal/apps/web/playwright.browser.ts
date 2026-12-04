/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Desktop browser profile shared by the Playwright configs,
 * chosen with `E2E_BROWSER` (`chromium`, `firefox` or `webkit`).
 */

/** Playwright device names of the supported desktop browsers. */
export type DesktopProfile =
  'Desktop Chrome' | 'Desktop Firefox' | 'Desktop Safari';

/**
 * Selects the desktop browser profile for a run.
 * @param browser Value of `E2E_BROWSER`; anything else selects Chromium.
 * @return Playwright device name.
 */
export function desktopProfile(
  browser: string | undefined = process.env.E2E_BROWSER
): DesktopProfile {
  if (browser === 'firefox') return 'Desktop Firefox';
  if (browser === 'webkit') return 'Desktop Safari';
  return 'Desktop Chrome';
}
