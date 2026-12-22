/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO agent status client: the refusal is
 * honest and fabricates no status.
 */

import {describe, expect, it} from 'vitest';
import {DemoAgentStatusClient} from './demo-agent-status';

describe('DemoAgentStatusClient', () => {
  it('refuses the agent status instead of fabricating one', async () => {
    const client = new DemoAgentStatusClient();
    await expect(client.readAgentStatus()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
  });

  it('labels the refusal as DEMO mode', async () => {
    const client = new DemoAgentStatusClient();
    await expect(client.readAgentStatus()).rejects.toThrow(
      /DEMO mode does not fabricate status/
    );
  });
});
