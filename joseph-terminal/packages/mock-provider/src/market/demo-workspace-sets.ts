/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO workspace set storage: the Market engine's
 * `/v1/terminal/workspaces` kept in memory for one page load, with the
 * same revision and timestamp rules (each save adds one to the revision
 * and stamps the clock).
 */

import type {
  WorkspaceSet,
  WorkspaceSetClient,
  WorkspaceSetRecord,
} from '@joseph/contracts';

/** In-memory `WorkspaceSetClient` for the DEMO build and tests. */
export class DemoWorkspaceSetClient implements WorkspaceSetClient {
  private record: WorkspaceSetRecord = {
    workspace_set: null,
    revision: 0,
    updated_at_ms: null,
  };

  /**
   * Creates the client.
   * @param now Clock (UTC epoch ms).
   */
  constructor(private readonly now: () => number = Date.now) {}

  /**
   * Reads the saved set.
   * @return A copy of the record.
   */
  load(): Promise<WorkspaceSetRecord> {
    return Promise.resolve(structuredClone(this.record));
  }

  /**
   * Saves a set.
   * @param set Workspace set.
   * @return A copy of the stored record.
   */
  save(set: WorkspaceSet): Promise<WorkspaceSetRecord> {
    this.record = {
      workspace_set: structuredClone(set),
      revision: this.record.revision + 1,
      updated_at_ms: this.now(),
    };
    return this.load();
  }
}
