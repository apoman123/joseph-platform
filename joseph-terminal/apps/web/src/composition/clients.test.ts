/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the client bundle: the DEMO LIVE rehearsal is
 * opt-in through the page URL and DEMO-only.
 */

import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  buildClients,
  desktopAgentStatusClient,
  demoLiveRehearsalRequested,
} from './clients';
import {
  DesktopBridge,
  type DesktopAgentStatus,
  type DesktopInfo,
  type DesktopInvoke,
} from './desktop-bridge';
import type {TerminalConfig} from './env';

/** DEMO configuration (no backend). */
const DEMO_CONFIG: TerminalConfig = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Desktop facts for the bridge fixtures. */
const BRIDGE_INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

/** Agent status the bridge answers with. */
const AGENT_STATUS: DesktopAgentStatus = {
  enabled: true,
  kind: 'claude',
  hermes_profile: null,
  binary: null,
  timeout_secs: 300,
};

/**
 * Builds a desktop bridge whose `agent_status` answers with `answer`.
 * @param answer The command's result (or a throw).
 * @return Bridge over the fake transport.
 */
function agentBridge(answer: (command: string) => unknown): DesktopBridge {
  const invoke = vi.fn<DesktopInvoke>(async command => answer(command));
  return new DesktopBridge(BRIDGE_INFO, invoke);
}

afterEach(() => {
  window.history.replaceState(null, '', '/');
});

/**
 * Returns whether the bundle's execution client lists a LIVE-capable
 * account.
 * @param config Configuration to build the clients from.
 * @return True when an account offers LIVE.
 */
async function offersLive(config: TerminalConfig): Promise<boolean> {
  const {accounts} =
    await buildClients(config).clients.execution.listAccounts();
  return accounts.some(a => a.modes.includes('LIVE'));
}

describe('DEMO live rehearsal opt-in', () => {
  it('reads only the explicit query parameter', () => {
    expect(demoLiveRehearsalRequested('?demo-live-rehearsal=1')).toBe(true);
    expect(demoLiveRehearsalRequested('?demo-live-rehearsal=0')).toBe(false);
    expect(demoLiveRehearsalRequested('?live=1')).toBe(false);
    expect(demoLiveRehearsalRequested('')).toBe(false);
  });

  it('keeps every DEMO account off LIVE unless the page opts in', async () => {
    expect(await offersLive(DEMO_CONFIG)).toBe(false);
    window.history.replaceState(null, '', '/?demo-live-rehearsal=1');
    expect(demoLiveRehearsalRequested()).toBe(true);
    expect(await offersLive(DEMO_CONFIG)).toBe(true);
  });

  it('ignores the opt-in with a configured execution engine', async () => {
    window.history.replaceState(null, '', '/?demo-live-rehearsal=1');
    const bundle = buildClients({
      ...DEMO_CONFIG,
      marketApiUrl: 'http://market.test',
      executionApiUrl: 'http://engine.test',
      demo: false,
    });
    expect(bundle.clients.demo).toBe(false);
    expect(bundle.capabilities).toContain('execution');
  });
});

describe('desktopAgentStatusClient', () => {
  it('maps a live bridge to a ready status per backend', async () => {
    const claude = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS}))
    );
    expect(await claude.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'claude',
      profile: null,
    });

    const codex = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'codex'}))
    );
    expect(await codex.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'codex',
      profile: null,
    });

    const hermes = desktopAgentStatusClient(
      agentBridge(() => ({
        ...AGENT_STATUS,
        kind: 'hermes',
        hermes_profile: 'work',
      }))
    );
    expect(await hermes.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: 'work'},
    });

    // A null Hermes profile is the CLI's own default profile.
    const bare = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'hermes'}))
    );
    expect(await bare.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: null},
    });
  });

  it('maps a turned-off bridge to bridge-off', async () => {
    const client = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, enabled: false}))
    );
    expect(await client.readAgentStatus?.()).toEqual({
      state: 'unavailable',
      reason: 'bridge-off',
      detail: null,
      checked_at_ms: expect.any(Number),
    });
  });

  it('maps a refused or malformed read to bridge-disabled', async () => {
    const refused = desktopAgentStatusClient(
      agentBridge(() => {
        // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
        throw 'agent_status is not allowed';
      })
    );
    expect(await refused.readAgentStatus?.()).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: 'agent_status is not allowed',
    });

    // The bridge turns a malformed answer into a command error.
    const malformed = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'claude_code'}))
    );
    expect(await malformed.readAgentStatus?.()).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: expect.stringContaining('unexpected answer'),
    });
  });
});

describe('buildClients agent status wiring', () => {
  it('wires the client only when a desktop bridge exists', async () => {
    // A browser has no bridge: the panel keeps its fallbacks.
    expect(buildClients(DEMO_CONFIG).clients.agentStatus).toBeUndefined();

    // An injected bridge wires the read in both modes.
    const bridge = agentBridge(() => ({...AGENT_STATUS}));
    const demo = buildClients(DEMO_CONFIG, undefined, bridge);
    const wired = await demo.clients.agentStatus?.readAgentStatus?.();
    expect(wired).toMatchObject({state: 'ready', backend: 'claude'});

    const live = buildClients(
      {...DEMO_CONFIG, marketApiUrl: 'http://market.test', demo: false},
      undefined,
      bridge
    );
    const served = await live.clients.agentStatus?.readAgentStatus?.();
    expect(served).toMatchObject({state: 'ready'});
  });

  it('detects the bridge from the page marker', async () => {
    window.__JOSEPH_DESKTOP__ = BRIDGE_INFO;
    window.__TAURI__ = {core: {invoke: async () => ({...AGENT_STATUS})}};
    try {
      const detected = buildClients(DEMO_CONFIG);
      const status = await detected.clients.agentStatus?.readAgentStatus?.();
      expect(status).toMatchObject({state: 'ready', backend: 'claude'});
    } finally {
      delete window.__JOSEPH_DESKTOP__;
      delete window.__TAURI__;
    }
  });
});
