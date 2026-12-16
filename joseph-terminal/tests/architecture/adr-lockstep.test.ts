/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The ADR lockstep: the five decision records joseph-terminal
 * ships under docs/adr must stay byte-identical to the platform root copies,
 * guarding the documented lockstep between the two trees.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import {describe, expect, it} from 'vitest';

/** The joseph-terminal directory. */
const ROOT = join(__dirname, '..', '..');

/** The terminal's own ADR copy. */
const TERMINAL_ADR = join(ROOT, 'docs', 'adr');

/** The platform root's ADR copy. */
const PLATFORM_ADR = join(ROOT, '..', 'docs', 'adr');

/** The five decision records shared between both trees. */
const SHARED = [
  '0001-modular-monolith-hexagonal.md',
  '0002-public-private-trust-boundary.md',
  '0003-event-time-confirmed-bars.md',
  '0007-feature-manifests-and-migration.md',
  '0008-capability-negotiation.md',
];

describe('ADR lockstep', () => {
  it('ships exactly the five documented shared records', () => {
    expect(readdirSync(TERMINAL_ADR).sort()).toEqual([...SHARED].sort());
  });

  it('keeps every shared record byte-identical to the platform root', () => {
    for (const name of SHARED) {
      const terminal = readFileSync(join(TERMINAL_ADR, name));
      const platform = readFileSync(join(PLATFORM_ADR, name));
      expect(platform.equals(terminal), name).toBe(true);
    }
  });
});
