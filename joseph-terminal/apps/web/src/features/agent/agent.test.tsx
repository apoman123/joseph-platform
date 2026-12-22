/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the agent status panel: the DEMO
 * refusal, the desktop-required state, the wired status client (ready,
 * Hermes profile, bridge-off, stale, failure), the status board rows
 * over the DEMO clients, the account follow-through, the attention dot
 * and the refresh button.
 */

import {
  type AgentBackend,
  type AgentHermesProfile,
  type AgentStatus,
  type AgentStatusClient,
} from '@joseph/contracts';
import {DemoMarketDataClient} from '@joseph/mock-provider';
import {screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type FakeContextOptions,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {AGENT_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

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
  checkedAtMs = Date.now()
): AgentStatus {
  return {state: 'ready', backend, profile, checked_at_ms: checkedAtMs};
}

/**
 * Builds a wired status client that answers with one status.
 * @param status The status the read answers with.
 * @return Client.
 */
function client(status: AgentStatus): AgentStatusClient {
  return {readAgentStatus: async () => status};
}

/**
 * Renders the agent panel over a fake context.
 * @param options Context overrides.
 * @return Render result with context and disposer.
 */
async function renderAgent(
  options: FakeContextOptions = {}
): Promise<RenderedFeature> {
  const result = await renderFeature(
    AGENT_FEATURE,
    'side-panel',
    undefined,
    createFakeContext(options)
  );
  rendered = result;
  return result;
}

describe('agent status panel', () => {
  it('refuses honestly in DEMO mode', async () => {
    await renderAgent();
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent('Unavailable');
    expect(status).toHaveTextContent(
      /connect the desktop app with the agent bridge enabled/
    );
    expect(status).toHaveTextContent(/does not fabricate status/);
    expect(screen.getByTestId('agent-attention')).toBeInTheDocument();
  });

  it('shows the desktop-required state outside the desktop app', async () => {
    await renderAgent({clients: {demo: false}});
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent(
      /only available in the Joseph desktop app/
    );
  });

  it('reads the status through a wired client', async () => {
    await renderAgent({clients: {agentStatus: client(ready('claude'))}});
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent('The agent bridge runs Claude Code.');
    expect(status).toHaveTextContent('Ready');
    expect(screen.queryByTestId('agent-attention')).not.toBeInTheDocument();
  });

  it('shows the Hermes profile of a wired status', async () => {
    await renderAgent({
      clients: {agentStatus: client(ready('hermes', {profile: 'work'}))},
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      'The agent bridge runs Hermes with the work profile.'
    );
  });

  it('shows the bridge-off state', async () => {
    await renderAgent({
      clients: {
        agentStatus: {
          readAgentStatus: async () => ({
            state: 'unavailable',
            reason: 'bridge-off',
            detail: null,
            checked_at_ms: Date.now(),
          }),
        },
      },
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      /turned off in the Joseph desktop app/
    );
  });

  it('marks an old status stale', async () => {
    await renderAgent({
      clients: {
        agentStatus: client(ready('claude', null, Date.now() - 200_000)),
      },
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      'Stale'
    );
  });

  it('reports a wired client failure', async () => {
    await renderAgent({
      clients: {
        agentStatus: {
          readAgentStatus: async () => {
            throw new Error('bridge down');
          },
        },
      },
    });
    const error = await screen.findByTestId('agent-error');
    expect(error).toHaveTextContent(
      'Couldn’t read the agent status: bridge down'
    );
    expect(screen.queryByTestId('agent-status')).not.toBeInTheDocument();
    expect(screen.getByTestId('agent-attention')).toBeInTheDocument();
  });

  it('answers the board rows over the existing clients', async () => {
    await renderAgent({clients: {market: new DemoMarketDataClient()}});
    expect(await screen.findByTestId('agent-row-feeds')).toHaveTextContent(
      'The market feed is healthy.'
    );
    expect(screen.getByTestId('agent-row-positions')).toHaveTextContent(
      'No positions are open.'
    );
    expect(screen.getByTestId('agent-row-alerts')).toHaveTextContent(
      'No alert jobs are armed.'
    );
    expect(screen.getByTestId('agent-row-screen')).toHaveTextContent(
      'The active chart shows BTCUSD on the 5m timeframe.'
    );
  });

  it('degrades one board row without losing the others', async () => {
    await renderAgent();
    // The fake market client refuses the venue list.
    expect(await screen.findByTestId('agent-row-feeds')).toHaveTextContent(
      /Couldn’t read the feed status/
    );
    expect(screen.getByTestId('agent-row-positions')).toHaveTextContent(
      'No positions are open.'
    );
  });

  it('follows the selected account into the positions row', async () => {
    const result = await renderAgent();
    await screen.findByTestId('agent-row-positions');
    const listPositions = vi.spyOn(
      result.ctx.clients.execution,
      'listPositions'
    );
    result.ctx.select({accountId: 'acc-2'});
    await waitFor(
      () => void expect(listPositions).toHaveBeenCalledWith('acc-2')
    );
  });

  it('refetches on demand', async () => {
    const readAgentStatus = vi.fn(async () => ready('codex'));
    await renderAgent({clients: {agentStatus: {readAgentStatus}}});
    await screen.findByText('The agent bridge runs Codex.');
    expect(readAgentStatus).toHaveBeenCalledTimes(1);
    await userEvent.setup().click(screen.getByTestId('agent-refresh'));
    await waitFor(() => void expect(readAgentStatus).toHaveBeenCalledTimes(2));
  });

  it('contributes the agent tab after news at order 16', async () => {
    const result = await renderAgent();
    const contributions = result.ctx.contributions('side-panel');
    expect(contributions).toHaveLength(1);
    expect(contributions[0]).toMatchObject({
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
    });
  });
});
