/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO agent ACP client: it refuses every execution
 * and approval call instead of fabricating one. An approval card that
 * does nothing is dangerous — the decision must travel to the real
 * agent bridge, so DEMO never renders one.
 */

import type {
  AgentAcpChatState,
  AgentAcpClient,
  AgentAcpPolicy,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/**
 * The honest refusal every execution and approval call carries: the
 * English source, which `translate` renders at throw time.
 */
const REFUSAL =
  "The agent's ACP execution and approvals come from the Joseph desktop app's agent bridge; connect the desktop app with the agent bridge enabled to run and approve agent actions. DEMO never fabricates approvals.";

/**
 * The DEMO agent ACP client; every call is refused honestly. The
 * methods take no arguments: the refusal never depends on them.
 */
export class DemoAgentAcpClient implements AgentAcpClient {
  /**
   * Refuses to read the ACP status: there is no bridge to read one
   * from, and DEMO never fabricates an execution surface.
   * @return Rejected promise without a fabricated status.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async readAcpStatus(): Promise<AgentAcpStatus> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to start an ACP session: DEMO never fabricates execution.
   * @return Rejected promise without a fabricated session.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async startAcp(): Promise<AgentAcpChatState> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to send a prompt: DEMO never fabricates a turn.
   * @return Rejected promise without a fabricated receipt.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async sendAcp(): Promise<AgentAcpTurnReceipt> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to stop a turn: there is no turn to stop, and DEMO never
   * fabricates execution.
   * @return Rejected promise without a fabricated result.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async stopAcp(): Promise<boolean> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to close a session: there is no session to close, and DEMO
   * never fabricates execution.
   * @return Rejected promise without a fabricated result.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async closeAcp(): Promise<boolean> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to switch the session mode: there is no session, and DEMO
   * never fabricates execution.
   * @return Rejected promise without a fabricated session.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async setAcpMode(): Promise<AgentAcpChatState> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to read the ACP state: there is no session to read, and
   * DEMO never fabricates execution.
   * @return Rejected promise without a fabricated state.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async readAcpState(): Promise<AgentAcpChatState | null> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to read the approvals policy: DEMO has no profile config
   * to read and never fabricates a policy.
   * @return Rejected promise without a fabricated policy.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async readAcpPolicy(): Promise<AgentAcpPolicy> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to answer an approval card: DEMO never fabricates an
   * approval, and a card whose decision goes nowhere is dangerous.
   * @return Rejected promise without a fabricated decision.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async respondAcp(): Promise<void> {
    throw new Error(translate(REFUSAL, 'agent'));
  }

  /**
   * Refuses to subscribe to the ACP events: there is no session to
   * listen to, and DEMO never fabricates an approval card.
   * @return Rejected promise without a fabricated subscription.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async subscribeAcp(): Promise<() => void> {
    throw new Error(translate(REFUSAL, 'agent'));
  }
}
