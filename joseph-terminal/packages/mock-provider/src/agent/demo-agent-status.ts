/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO agent status client: it refuses the status
 * read instead of fabricating one, the way the DEMO market client
 * refuses the licensed news feed.
 */

import type {AgentStatus, AgentStatusClient} from '@joseph/contracts';

/** The DEMO agent status client; every read is refused honestly. */
export class DemoAgentStatusClient implements AgentStatusClient {
  /**
   * Refuses the agent status read: the status comes from the Joseph
   * desktop app's agent bridge, and DEMO has no bridge to read. DEMO
   * never fabricates an agent status.
   * @return Rejected promise without a fabricated status.
   * @throws Error explaining that the desktop app must be connected
   *     with the agent bridge enabled.
   */
  async readAgentStatus(): Promise<AgentStatus> {
    throw new Error(
      "The agent status comes from the Joseph desktop app's agent bridge; connect the desktop app with the agent bridge enabled to read it. DEMO mode does not fabricate status."
    );
  }
}
