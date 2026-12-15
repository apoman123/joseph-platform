/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Hash-chained audit log of the DEMO execution client. Like
 * the engine's audit chain, each event hash covers the previous hash and
 * the event's canonical JSON without its own hash, so the log can detect
 * an altered event or a broken link.
 */

import type {AuditEvent, AuditEventList} from '@joseph/contracts';
import {DEMO_ACCOUNT_ID, DEMO_TENANT_ID, DEMO_USER_ID} from './instruments';
import {canonicalJson, sha256Hex} from '../strategy/sha256';

/**
 * Append-only audit log, oldest first, with hash-chain verification.
 */
export class DemoAuditLog {
  /** Events, oldest first. */
  private readonly events: AuditEvent[] = [];

  /**
   * Creates the log.
   * @param nextId Id generator shared with the rest of the broker.
   * @param now Clock in epoch milliseconds (UTC).
   */
  constructor(
    private readonly nextId: (prefix: string) => string,
    private readonly now: () => number
  ) {}

  /**
   * Appends a hash-chained audit event.
   * @param action Action name, such as `order.submit`.
   * @param entityType Kind of entity acted on, such as `order` or `account`.
   * @param entityId Id of that entity.
   * @param payload Action details, stored as JSON.
   * @param accountId Account the event belongs to (defaults to the USD paper
   *     account).
   */
  record(
    action: string,
    entityType: string,
    entityId: string,
    payload: Record<string, unknown>,
    accountId: string = DEMO_ACCOUNT_ID
  ): void {
    const prevHash = this.events[this.events.length - 1]?.hash ?? 'genesis';
    const base = {
      event_id: this.nextId('demo-audit'),
      tenant_id: DEMO_TENANT_ID,
      account_id: accountId,
      actor: DEMO_USER_ID,
      action,
      entity_type: entityType,
      entity_id: entityId,
      trace_id: this.nextId('demo-trace'),
      ts_ms: this.now(),
      payload,
      prev_hash: prevHash,
    };
    // Like the engine's audit chain, each hash covers the previous hash and
    // the event's canonical JSON without its own hash, so `listAuditEvents`
    // can detect an altered event or a broken link.
    this.events.push({
      ...base,
      hash: sha256Hex(prevHash + canonicalJson(base)),
    });
  }

  /**
   * Lists audit events newest first and verifies the chain.
   * @param accountId Account to keep; every account when omitted.
   * @param limit Maximum number of events; the newest are kept.
   * @return Events and whether the whole chain, not only the returned
   *     events, verifies.
   */
  list(accountId?: string, limit = 200): AuditEventList {
    let valid = true;
    let prev = 'genesis';
    for (const event of this.events) {
      const {hash, ...rest} = event;
      if (
        event.prev_hash !== prev ||
        sha256Hex(prev + canonicalJson(rest)) !== hash
      ) {
        valid = false;
      }
      prev = hash;
    }
    const events = this.events
      .filter(e => !accountId || e.account_id === accountId)
      .slice(-limit)
      .reverse();
    return {events, chain_valid: valid};
  }
}
