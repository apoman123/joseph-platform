/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Event bus of the DEMO execution client: it publishes the
 * broker events to the listeners registered through
 * `DemoExecutionClient.onEvent`, which `DemoUserStream` subscribes to.
 */

import type {DemoBrokerEvent} from './demo-execution-types';

/**
 * Listeners of the DEMO broker events, with copy-on-publish semantics.
 */
export class DemoBrokerEventBus {
  private readonly listeners = new Set<(event: DemoBrokerEvent) => void>();

  /**
   * Subscribes to broker events.
   * @param listener Called synchronously for every event.
   * @return Function that removes the listener.
   */
  subscribe(listener: (event: DemoBrokerEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /**
   * Publishes an event to every listener.
   * @param event Event to publish.
   */
  publish(event: DemoBrokerEvent): void {
    // Iterate a copy so a listener may unsubscribe while it is called.
    for (const listener of [...this.listeners]) {
      listener(event);
    }
  }
}
