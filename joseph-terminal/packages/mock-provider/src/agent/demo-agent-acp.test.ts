/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO agent ACP client: every execution
 * and approval call is refused honestly, and no approval card is ever
 * fabricated (a card whose decision goes nowhere is dangerous).
 */

import {describe, expect, it} from 'vitest';
import {DemoAgentAcpClient} from './demo-agent-acp';

describe('DemoAgentAcpClient', () => {
  it('refuses every execution and approval call instead of fabricating one', async () => {
    const client = new DemoAgentAcpClient();
    await expect(client.readAcpStatus?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.startAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.sendAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.stopAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.closeAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.setAcpMode?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.readAcpState?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.readAcpPolicy?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.respondAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.subscribeAcp?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
  });

  it('never fabricates an approval', async () => {
    const client = new DemoAgentAcpClient();
    await expect(client.respondAcp?.()).rejects.toThrow(
      /DEMO never fabricates approvals/
    );
    await expect(client.startAcp?.()).rejects.toThrow(
      /DEMO never fabricates approvals/
    );
  });
});
