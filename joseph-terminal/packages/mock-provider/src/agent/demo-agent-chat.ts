/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO agent chat client: it refuses every
 * conversation call instead of fabricating one, the way the DEMO agent
 * status client refuses the status read. A conversation comes from the
 * Joseph desktop app's agent bridge, and DEMO has no bridge to talk to.
 */

import type {
  AgentChatClient,
  AgentChatState,
  AgentSendReceipt,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/**
 * The honest refusal every conversation call carries: the English
 * source, which `translate` renders at throw time.
 */
const REFUSAL =
  "The agent conversation comes from the Joseph desktop app's agent bridge; connect the desktop app with the agent bridge enabled to chat. DEMO mode never fabricates conversation.";

/**
 * The DEMO agent chat client; every call is refused honestly. The
 * methods take no arguments: the refusal never depends on them.
 */
export class DemoAgentChatClient implements AgentChatClient {
  /**
   * Refuses to start a chat session: there is no bridge to start one
   * on, and DEMO never fabricates a conversation.
   * @return Rejected promise without a fabricated session.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async startChat(): Promise<AgentChatState> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to send a prompt: DEMO never fabricates a conversation.
   * @return Rejected promise without a fabricated receipt.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async sendChat(): Promise<AgentSendReceipt> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to stop a turn: there is no turn to stop, and DEMO never
   * fabricates a conversation.
   * @return Rejected promise without a fabricated result.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async stopChat(): Promise<boolean> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to read the chat state: there is no chat to read, and DEMO
   * never fabricates a conversation.
   * @return Rejected promise without a fabricated state.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async readChatState(): Promise<AgentChatState | null> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to subscribe to the chat's events: there is no chat to
   * listen to, and DEMO never fabricates a conversation.
   * @return Rejected promise without a fabricated subscription.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async subscribeChat(): Promise<() => void> {
    throw new Error(translate(REFUSAL, 'agent'));
  }
}
