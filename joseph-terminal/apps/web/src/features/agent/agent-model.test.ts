/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Model tests for the agent status panel: the status
 * resolution (wired client, DEMO refusal, desktop-required and
 * bridge-disabled states), the display-state machine, and the status
 * board's answer sentences.
 */

import {
  type AgentBackend,
  type AgentHermesProfile,
  type AgentStatus,
  type AgentStatusClient,
  type AgentUnavailableReason,
  type AlertJob,
  type FeedHealth,
  type Position,
} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {desktopAgentStatusClient} from '../../composition/clients';
import {
  DesktopBridge,
  type DesktopInfo,
} from '../../composition/desktop-bridge';
import {
  alertSentence,
  backendLabel,
  boardRow,
  feedSentence,
  positionSentence,
  readySentence,
  resolveAgentStatus,
  selectionSentence,
  statusBadge,
  statusLabel,
  statusSentence,
  statusView,
  STALE_AFTER_MS,
  unavailableSentence,
} from './agent-model';

/** A desktop bridge stand-in for the resolver tests. */
const bridge = {} as unknown as DesktopBridge;

/** Desktop facts for the wired-client tests. */
const DESKTOP_INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

/**
 * Builds a ready agent status.
 * @param backend The backend selection.
 * @param profile The Hermes profile selection.
 * @param checkedAtMs When the status was read.
 * @return Status.
 */
function ready(
  backend: AgentBackend,
  profile: AgentHermesProfile | null = null,
  checkedAtMs = 1_000
): Extract<AgentStatus, {state: 'ready'}> {
  return {state: 'ready', backend, profile, checked_at_ms: checkedAtMs};
}

/**
 * Builds an unavailable agent status.
 * @param reason Why the status is unavailable.
 * @param detail The source's explanation, when it gave one.
 * @param checkedAtMs When the read was attempted.
 * @return Status.
 */
function unavailable(
  reason: AgentUnavailableReason,
  detail: string | null = null,
  checkedAtMs = 1_000
): Extract<AgentStatus, {state: 'unavailable'}> {
  return {state: 'unavailable', reason, detail, checked_at_ms: checkedAtMs};
}

/**
 * Builds a feed health record for the mock venue.
 * @param state The venue's health state.
 * @return Health record.
 */
function health(state: FeedHealth['state']): FeedHealth {
  return {
    venue: 'mock',
    state,
    feed_mode: 'AUTO',
    feed_state: 'DEMO',
    transport: 'MOCK',
    reconnects: 0,
    gaps_detected: 0,
    as_of_ms: 1_000,
  };
}

/**
 * Builds an open position.
 * @param accountId The account the position belongs to.
 * @param side Long or short.
 * @param unrealized The unrealized PnL, when the engine sent one.
 * @return Position.
 */
function position(
  accountId: string,
  side: 'long' | 'short',
  unrealized: string | null
): Position {
  return {
    position_id: `pos-${accountId}-${side}`,
    account_id: accountId,
    instrument_id: 'mock:perp:BTCUSD',
    side,
    quantity_base: '1',
    unrealized_pnl: unrealized,
    realized_pnl: '0',
    mode: 'PAPER',
    stale: false,
    as_of_ms: 1_000,
  };
}

/**
 * Builds an alert job.
 * @param state The job's lifecycle state.
 * @return Job.
 */
function job(state?: AlertJob['state']): AlertJob {
  return {
    created_at_ms: 1_000,
    instrument_id: 'mock:perp:BTCUSD',
    job_id: 'job',
    last_processed_ms: 1_000,
    tf: '5m',
    state,
  };
}

describe('agent status resolution', () => {
  it('lets a wired status client win', async () => {
    const client: AgentStatusClient = {
      readAgentStatus: async () => ready('codex'),
    };
    const status = await resolveAgentStatus({
      client,
      demo: true,
      desktop: null,
      now: () => 5_000,
    });
    expect(status).toEqual(ready('codex'));
  });

  it('propagates a wired client rejection', async () => {
    const client: AgentStatusClient = {
      readAgentStatus: async () => {
        throw new Error('bridge down');
      },
    };
    await expect(
      resolveAgentStatus({
        client,
        demo: false,
        desktop: null,
        now: () => 5_000,
      })
    ).rejects.toThrow('bridge down');
  });

  it('resolves a live desktop bridge through the wired client', async () => {
    const desktop = new DesktopBridge(DESKTOP_INFO, async command => {
      if (command !== 'agent_status') {
        throw new Error(`unexpected command ${command}`);
      }
      return {
        enabled: true,
        kind: 'hermes',
        hermes_profile: 'work',
        binary: null,
        timeout_secs: 300,
      };
    });
    const status = await resolveAgentStatus({
      client: desktopAgentStatusClient(desktop),
      demo: false,
      desktop,
      now: () => 5_000,
    });
    expect(status).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: 'work'},
    });
  });

  it('resolves a turned-off bridge over the DEMO refusal', async () => {
    const desktop = new DesktopBridge(DESKTOP_INFO, async () => ({
      enabled: false,
      kind: 'claude',
      hermes_profile: null,
      binary: null,
      timeout_secs: 300,
    }));
    const status = await resolveAgentStatus({
      client: desktopAgentStatusClient(desktop),
      demo: true,
      desktop,
      now: () => 6_000,
    });
    expect(status).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-off',
    });
  });

  it('refuses honestly in DEMO mode', async () => {
    const status = await resolveAgentStatus({
      demo: true,
      desktop: null,
      now: () => 5_000,
    });
    if (status.state !== 'unavailable') {
      throw new Error('expected an unavailable status');
    }
    expect(status.reason).toBe('desktop-required');
    expect(status.detail).toMatch(
      /connect the desktop app with the agent bridge enabled/
    );
    expect(status.detail).toMatch(/DEMO mode does not fabricate status/);
    expect(status.checked_at_ms).toBe(5_000);
  });

  it('reports the desktop-required state without a bridge', async () => {
    const status = await resolveAgentStatus({
      demo: false,
      desktop: null,
      now: () => 7_000,
    });
    expect(status).toEqual(unavailable('desktop-required', null, 7_000));
  });

  it('reports the bridge-disabled state with the desktop app connected', async () => {
    const status = await resolveAgentStatus({
      demo: false,
      desktop: bridge,
      now: () => 9_000,
    });
    expect(status).toEqual(unavailable('bridge-disabled', null, 9_000));
  });
});

describe('agent status display', () => {
  it('labels the three backends', () => {
    expect(backendLabel('claude')).toBe('Claude Code');
    expect(backendLabel('codex')).toBe('Codex');
    expect(backendLabel('hermes')).toBe('Hermes');
  });

  it('sentences a ready status', () => {
    expect(readySentence(ready('claude'))).toBe(
      'The agent bridge runs Claude Code.'
    );
    expect(readySentence(ready('codex'))).toBe('The agent bridge runs Codex.');
    expect(readySentence(ready('hermes'))).toBe(
      'The agent bridge runs Hermes with its default profile.'
    );
    expect(readySentence(ready('hermes', {profile: 'work'}))).toBe(
      'The agent bridge runs Hermes with the work profile.'
    );
  });

  it('sentences each unavailable reason', () => {
    expect(unavailableSentence(unavailable('desktop-required'))).toBe(
      'The agent status is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to see it here.'
    );
    expect(unavailableSentence(unavailable('bridge-off'))).toBe(
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to see the agent status here.'
    );
    expect(unavailableSentence(unavailable('bridge-disabled'))).toBe(
      'The desktop app is connected, but the Terminal window cannot read the agent bridge status in this build.'
    );
  });

  it('prefers the source’s own detail', () => {
    expect(
      unavailableSentence(unavailable('desktop-required', 'Custom refusal.'))
    ).toBe('Custom refusal.');
  });

  it('maps the status, error and clock to the display state', () => {
    expect(statusView(null, null, 1_000)).toBe('loading');
    expect(statusView(null, 'boom', 1_000)).toBe('error');
    expect(statusView(ready('claude', null, 500), null, 1_000)).toBe('ready');
    expect(statusView(ready('claude', null, 0), null, STALE_AFTER_MS)).toBe(
      'ready'
    );
    expect(statusView(ready('claude', null, 0), null, STALE_AFTER_MS + 1)).toBe(
      'stale'
    );
    expect(statusView(unavailable('bridge-off'), 'boom', 1_000)).toBe(
      'unavailable'
    );
  });

  it('labels and badges the display states', () => {
    expect(statusLabel('loading')).toBe('Loading');
    expect(statusLabel('ready')).toBe('Ready');
    expect(statusLabel('stale')).toBe('Stale');
    expect(statusLabel('unavailable')).toBe('Unavailable');
    expect(statusLabel('error')).toBe('Error');
    expect(statusBadge('ready')).toBe('j-badge--bid');
    expect(statusBadge('error')).toBe('j-badge--ask');
    expect(statusBadge('stale')).toBe('j-badge--muted');
    expect(statusBadge('unavailable')).toBe('j-badge--muted');
  });

  it('sentences the resolved status', () => {
    expect(statusSentence(ready('codex'))).toBe('The agent bridge runs Codex.');
    expect(statusSentence(unavailable('bridge-off'))).toBe(
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to see the agent status here.'
    );
  });
});

describe('status board', () => {
  it('answers the feeds row', () => {
    expect(feedSentence([])).toBe('No market feeds are configured.');
    expect(feedSentence([health('HEALTHY')])).toBe(
      'The market feed is healthy.'
    );
    expect(feedSentence([health('DEGRADED')])).toBe(
      'The market feed is degraded.'
    );
    expect(feedSentence([health('HEALTHY'), health('HEALTHY')])).toBe(
      'All 2 market feeds are healthy.'
    );
    expect(feedSentence([health('HEALTHY'), health('STALE')])).toBe(
      'The market feeds are not all healthy: 1 healthy, 0 degraded, 1 stale and 0 unavailable.'
    );
  });

  it('answers the positions row', () => {
    expect(positionSentence([])).toBe('No positions are open.');
    expect(positionSentence([position('acc-1', 'long', '12.5')])).toBe(
      'There is 1 open position with +12.50 unrealized PnL.'
    );
    expect(
      positionSentence([
        position('acc-1', 'long', '10'),
        position('acc-1', 'short', '2.5'),
      ])
    ).toBe('There are 2 open positions with +12.50 unrealized PnL.');
    expect(positionSentence([position('acc-1', 'long', '-3.25')])).toBe(
      'There is 1 open position with −3.25 unrealized PnL.'
    );
    expect(positionSentence([position('acc-1', 'long', null)])).toBe(
      'There is 1 open position.'
    );
    expect(
      positionSentence([
        position('acc-1', 'long', '1'),
        position('acc-2', 'short', '2'),
      ])
    ).toBe('There are 2 open positions across 2 accounts.');
  });

  it('answers the alert jobs row', () => {
    expect(alertSentence([])).toBe('No alert jobs are armed.');
    expect(alertSentence([job(), job('triggered')])).toBe(
      'There are 2 alert jobs: 1 active, 1 triggered and 0 expired.'
    );
    expect(alertSentence([job('expired')])).toBe(
      'There is 1 alert job: 0 active, 0 triggered and 1 expired.'
    );
  });

  it('answers the on-screen row', () => {
    expect(selectionSentence('mock:perp:BTCUSD', '5m')).toBe(
      'The active chart shows BTCUSD on the 5m timeframe.'
    );
    expect(selectionSentence('malformed', '1d')).toBe(
      'The active chart shows malformed on the 1d timeframe.'
    );
  });

  it('maps settled reads to rows', async () => {
    const [ok, bad] = await Promise.allSettled([
      Promise.resolve('42'),
      Promise.reject(new Error('down')),
    ]);
    expect(boardRow(ok, 'the answer', value => `Answer: ${value}.`)).toEqual({
      answer: 'Answer: 42.',
      error: null,
    });
    expect(boardRow(bad, 'feed status', () => 'unused')).toEqual({
      answer: null,
      error: 'Couldn’t read the feed status: down',
    });
  });
});
