/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the DEMO agent chat client: every call is
 * refused honestly and fabricates no conversation.
 */

import {describe, expect, it} from 'vitest';
import {DemoAgentChatClient} from './demo-agent-chat';

describe('DemoAgentChatClient', () => {
  it('refuses every conversation call instead of fabricating one', async () => {
    const client = new DemoAgentChatClient();
    await expect(client.startChat?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.sendChat?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.stopChat?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.readChatState?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
    await expect(client.subscribeChat?.()).rejects.toThrow(
      /connect the desktop app with the agent bridge enabled/
    );
  });

  it('labels the refusal as DEMO mode', async () => {
    const client = new DemoAgentChatClient();
    await expect(client.readChatState?.()).rejects.toThrow(
      /DEMO mode never fabricates conversation/
    );
  });
});
