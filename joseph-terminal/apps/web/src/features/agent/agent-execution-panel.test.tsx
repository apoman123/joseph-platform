/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the agent execution surface
 * (Tier-3 execution with approvals): the DEMO refusal and the
 * desktop-required state, the approval card with the FULL command,
 * description and option set, the respond flows for each option, the
 * resolution rendering (user choice, timeout), the pending-deadline
 * notes, the lifecycle controls (start, stop, close), the session
 * mode switcher, the read-only approvals policy, the usage and plan
 * annotations and the server lifecycle notices.
 */

import type {
  AgentAcpChatState,
  AgentAcpClient,
  AgentAcpMessage,
  AgentAcpPolicy,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
} from '@joseph/contracts';
import {screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type FakeContextOptions,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {AGENT_EXECUTION_CHAT_ID} from './agent-execution';
import {AGENT_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/** The ACP state snapshot the fixture answers with. */
const STATE: AgentAcpChatState = {
  chat_id: AGENT_EXECUTION_CHAT_ID,
  session_id: 'ses-acp-1',
  workdir: '/home/me/.local/share/joseph/agent-sessions/terminal-acp',
  phase: 'idle',
  mode: 'default',
  prompts_in_flight: 0,
  pending_permissions: 0,
  turns: 0,
  ignored_updates: 0,
  server_generation: 1,
  reattached: false,
};

/** The approval ask the fixture delivers. */
const REQUEST = {
  request_id: 7,
  session_id: 'ses-acp-1',
  tool_call_id: 'perm-check-1',
  kind: 'execute',
  title: 'Run a command',
  command: 'rm -rf /tmp/demo && echo done',
  description: 'The agent wants to remove a scratch folder.',
  raw_input: {command: 'rm -rf /tmp/demo && echo done'},
  options: [
    {option_id: 'allow_once', kind: 'allow_once', name: 'Allow once'},
    {
      option_id: 'allow_session',
      kind: 'allow_always',
      name: 'Allow for session',
    },
    {option_id: 'deny', kind: 'reject_once', name: 'Deny'},
  ],
} as const;

/** The turn receipt the fixture answers with. */
const RECEIPT: AgentAcpTurnReceipt = {
  stop_reason: 'end_turn',
  usage: {input: 10, output: 5, total: 15, cache_read: null, cache_write: null},
};

/** The approvals policy the fixture answers with. */
const POLICY: AgentAcpPolicy = {
  profile: 'night-desk',
  config_path: '/home/me/.hermes/profiles/night-desk/config.yaml',
  found: true,
  mode: 'smart',
  timeout_secs: 60,
  single_query_mode: 'approve',
  cron_mode: null,
  unattended_mode: null,
  deny_globs: [],
  read_error: null,
};

/** The read-only status the fixture answers with. */
const STATUS: AgentAcpStatus = {
  enabled: true,
  kind: 'hermes',
  hermes_profile: 'night-desk',
  server_running: true,
  server_generation: 2,
  agent: {name: 'hermes-agent', version: '1.0.8', protocol_version: 1},
  chats: [AGENT_EXECUTION_CHAT_ID],
  stderr_tail: '',
};

/** Options of the ACP fixture. */
interface AcpFixtureOptions {
  /** The state the lifecycle calls answer with. */
  state?: AgentAcpChatState;
  /**
   * What the state reads answer with; defaults to `state`, and null
   * models a chat that never started.
   */
  stateRead?: AgentAcpChatState | null;
  /** When set, the send call rejects with this message. */
  sendError?: string;
  /** When set, the respond call rejects with this message. */
  respondError?: string;
  /** When set, the policy read rejects with this message. */
  policyError?: string;
  /** What the stop call answers with. */
  stopped?: boolean;
}

/**
 * Builds the ACP client fixture: recorded calls and the captured
 * subscribers.
 * @param options State, send, respond and policy answers.
 * @return Fixture.
 */
function acpFixture(options: AcpFixtureOptions = {}) {
  const state = options.state ?? STATE;
  const stateRead = options.stateRead === undefined ? state : options.stateRead;
  const subscribers: Array<(message: AgentAcpMessage) => void> = [];
  const client: AgentAcpClient = {
    readAcpStatus: vi.fn(async () => STATUS),
    startAcp: vi.fn(async () => state),
    sendAcp: vi.fn(() =>
      options.sendError === undefined
        ? Promise.resolve(RECEIPT)
        : Promise.reject(new Error(options.sendError))
    ),
    stopAcp: vi.fn(async () => options.stopped ?? true),
    closeAcp: vi.fn(async () => true),
    setAcpMode: vi.fn(async (_chatId: string, modeId: string) => ({
      ...state,
      mode: modeId,
    })),
    readAcpState: vi.fn(async () => stateRead),
    readAcpPolicy: vi.fn(() =>
      options.policyError === undefined
        ? Promise.resolve(POLICY)
        : Promise.reject(new Error(options.policyError))
    ),
    respondAcp: vi.fn(() =>
      options.respondError === undefined
        ? Promise.resolve()
        : Promise.reject(new Error(options.respondError))
    ),
    subscribeAcp: vi.fn(
      async (_chatId: string, handler: (message: AgentAcpMessage) => void) => {
        subscribers.push(handler);
        return () => undefined;
      }
    ),
  };
  return {client, subscribers};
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

/**
 * Sends one prompt through the rendered execution section.
 * @param text The prompt text.
 */
async function sendPromptExec(text: string): Promise<void> {
  const user = userEvent.setup();
  await user.type(await screen.findByTestId('agent-exec-input'), text);
  await user.click(screen.getByTestId('agent-exec-send'));
}

describe('agent execution availability', () => {
  it('refuses the execution surface honestly in DEMO mode', async () => {
    await renderAgent();
    const unavailable = await screen.findByTestId('agent-exec-unavailable');
    expect(unavailable).toHaveTextContent(/never fabricates approvals/);
    expect(screen.queryByTestId('agent-exec-form')).not.toBeInTheDocument();
    expect(screen.queryByTestId('agent-exec-card')).not.toBeInTheDocument();
  });

  it('shows the desktop-required state outside the desktop app', async () => {
    await renderAgent({clients: {demo: false}});
    expect(
      await screen.findByTestId('agent-exec-unavailable')
    ).toHaveTextContent(/only available in the Joseph desktop app/);
  });
});

describe('agent execution approval cards', () => {
  it('renders the full command, description and the offered options', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const card = await screen.findByTestId('agent-exec-card');
    expect(card).toHaveAttribute('data-status', 'pending');
    // The full command, never truncated.
    expect(screen.getByTestId('agent-exec-card-command').textContent).toBe(
      REQUEST.command
    );
    expect(screen.getByTestId('agent-exec-card-description')).toHaveTextContent(
      REQUEST.description
    );
    expect(screen.getByTestId('agent-exec-card-summary')).toHaveTextContent(
      REQUEST.title
    );
    const options = screen.getAllByTestId('agent-exec-card-option');
    expect(
      options.map(option => option.getAttribute('data-option-id'))
    ).toEqual(['allow_once', 'allow_session', 'deny']);
    expect(options.map(option => option.textContent)).toEqual([
      'Allow once',
      'Allow for session',
      'Deny',
    ]);
    // The pending notes: the deadline pauses, and no answer is a deny.
    const deadline = screen.getAllByTestId('agent-exec-card-deadline');
    expect(deadline).toHaveLength(2);
    expect(deadline[0]).toHaveTextContent('deadline is paused');
    expect(deadline[1]).toHaveTextContent('Hermes denies the request itself');
    // Nothing is answered until the user clicks: no auto-approve.
    expect(fixture.client.respondAcp).not.toHaveBeenCalled();
  });

  it('answers each offered option through the wired client', async () => {
    const user = userEvent.setup();
    for (const [optionId, label] of [
      ['allow_once', 'Allow once'],
      ['allow_session', 'Allow for session'],
      ['deny', 'Deny'],
    ] as const) {
      const fixture = acpFixture();
      await renderAgent({clients: {agentAcp: fixture.client}});
      await sendPromptExec('run it');
      fixture.subscribers[0]?.({
        kind: 'permission-request',
        request: {...REQUEST},
      });
      await screen.findByTestId('agent-exec-card');
      const button = screen
        .getAllByTestId('agent-exec-card-option')
        .find(option => option.getAttribute('data-option-id') === optionId);
      if (button === undefined) {
        throw new Error(`the ${optionId} option is missing`);
      }
      await user.click(button);
      await waitFor(
        () =>
          void expect(fixture.client.respondAcp).toHaveBeenCalledWith(
            AGENT_EXECUTION_CHAT_ID,
            7,
            optionId
          )
      );
      const resolution = await screen.findByTestId(
        'agent-exec-card-resolution'
      );
      expect(resolution).toHaveTextContent(`You chose: ${label}.`);
      // Tear this iteration's tree down before the next render: the
      // feature disposer alone leaves the mounted panel in the document.
      rendered?.unmount();
      rendered?.dispose();
      rendered = null;
    }
  });

  it('renders the host’s resolution back on the card', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const card = await screen.findByTestId('agent-exec-card');
    fixture.subscribers[0]?.({
      kind: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'timeout'},
    });
    const resolution = await screen.findByTestId('agent-exec-card-resolution');
    expect(resolution).toHaveTextContent(
      'Hermes ran out of time and denied the request itself'
    );
    expect(card).toHaveAttribute('data-status', 'resolved');
    // The buttons are gone once the card resolved.
    expect(screen.queryAllByTestId('agent-exec-card-option')).toHaveLength(0);
  });

  it('lands a refused answer on the card and keeps it open', async () => {
    const fixture = acpFixture({
      respondError: 'the request is no longer pending',
    });
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await screen.findByTestId('agent-exec-card');
    const deny = screen
      .getAllByTestId('agent-exec-card-option')
      .find(option => option.getAttribute('data-option-id') === 'deny');
    if (deny === undefined) {
      throw new Error('the deny option is missing');
    }
    await userEvent.setup().click(deny);
    const error = await screen.findByTestId('agent-exec-card-error');
    expect(error).toHaveTextContent(
      'Your answer was not accepted: the request is no longer pending'
    );
    expect(
      screen.queryByTestId('agent-exec-card-resolution')
    ).not.toBeInTheDocument();
  });

  it('surfaces an offered set without a deny option honestly', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {
        ...REQUEST,
        options: [
          {option_id: 'allow_once', kind: 'allow_once', name: 'Allow once'},
        ],
      },
    });
    await screen.findByTestId('agent-exec-card');
    expect(screen.getByTestId('agent-exec-card-no-deny')).toHaveTextContent(
      'offered no deny option'
    );
  });

  it('clears the waiting card with an honest note when the session closes', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const card = await screen.findByTestId('agent-exec-card');
    expect(card).toHaveAttribute('data-status', 'pending');
    const close = await screen.findByTestId('agent-exec-close');
    await waitFor(() => void expect(close).toBeEnabled());
    await userEvent.setup().click(close);
    // The card stops pending with the honest note: the session
    // closed, the request was never answered, no decision was sent.
    const note = await screen.findByTestId('agent-exec-card-cleared');
    expect(note).toHaveTextContent(
      'The session closed while this card was waiting; the request was never answered.'
    );
    expect(card).toHaveAttribute('data-status', 'cleared');
    expect(
      screen.queryByTestId('agent-exec-card-resolution')
    ).not.toBeInTheDocument();
    expect(screen.queryAllByTestId('agent-exec-card-option')).toHaveLength(0);
    expect(fixture.client.respondAcp).not.toHaveBeenCalled();
  });

  it('clears the waiting card when the turn is stopped', async () => {
    const fixture = acpFixture({state: {...STATE, phase: 'running'}});
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const card = await screen.findByTestId('agent-exec-card');
    const stop = await screen.findByTestId('agent-exec-stop');
    await waitFor(() => void expect(stop).toBeEnabled());
    await userEvent.setup().click(stop);
    const note = await screen.findByTestId('agent-exec-card-cleared');
    expect(note).toHaveTextContent(
      'The turn stopped while this card was waiting; the request was never answered.'
    );
    expect(card).toHaveAttribute('data-status', 'cleared');
    expect(screen.queryAllByTestId('agent-exec-card-option')).toHaveLength(0);
  });

  it('clears the waiting card when the server goes away', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    const card = await screen.findByTestId('agent-exec-card');
    fixture.subscribers[0]?.({
      kind: 'server',
      event: {event: 'gone', generation: 2, stderr: 'boom'},
    });
    const note = await screen.findByTestId('agent-exec-card-cleared');
    expect(note).toHaveTextContent(
      'The agent server went away while this card was waiting; the request was never answered.'
    );
    expect(card).toHaveAttribute('data-status', 'cleared');
    expect(screen.queryAllByTestId('agent-exec-card-option')).toHaveLength(0);
  });
});

describe('agent execution lifecycle', () => {
  it('shows the state line and starts the session on demand', async () => {
    const fixture = acpFixture({stateRead: null});
    await renderAgent({clients: {agentAcp: fixture.client}});
    expect(await screen.findByTestId('agent-exec-state')).toHaveTextContent(
      'The execution session has not started. Send a prompt or press Start to begin.'
    );
    const start = await screen.findByTestId('agent-exec-start');
    await waitFor(() => void expect(start).toBeEnabled());
    await userEvent.setup().click(start);
    await waitFor(
      () =>
        void expect(fixture.client.startAcp).toHaveBeenCalledWith(
          AGENT_EXECUTION_CHAT_ID
        )
    );
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-exec-state')).toHaveTextContent(
          'The session is idle.'
        )
    );
  });

  it('stops a running turn and reports when nothing was running', async () => {
    const fixture = acpFixture({
      state: {...STATE, phase: 'running'},
      stopped: false,
    });
    const result = await renderAgent({clients: {agentAcp: fixture.client}});
    const stop = await screen.findByTestId('agent-exec-stop');
    await waitFor(() => void expect(stop).toBeEnabled());
    await userEvent.setup().click(stop);
    await waitFor(
      () =>
        void expect(fixture.client.stopAcp).toHaveBeenCalledWith(
          AGENT_EXECUTION_CHAT_ID
        )
    );
    await waitFor(
      () =>
        void expect(result.ctx.notifications).toContainEqual({
          message: 'No turn was running to stop.',
          tone: 'info',
        })
    );
  });

  it('closes the session with an honest notice', async () => {
    const result = await renderAgent({
      clients: {agentAcp: acpFixture().client},
    });
    const close = await screen.findByTestId('agent-exec-close');
    await waitFor(() => void expect(close).toBeEnabled());
    await userEvent.setup().click(close);
    await waitFor(
      () =>
        void expect(result.ctx.notifications).toContainEqual({
          message: 'The execution session was closed.',
          tone: 'success',
        })
    );
  });

  it('carries the server lifecycle honestly', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await screen.findByTestId('agent-exec-server');
    fixture.subscribers[0]?.({
      kind: 'server',
      event: {event: 'gone', generation: 2, stderr: 'boom'},
    });
    const notice = await screen.findByTestId('agent-exec-server-gone');
    expect(notice).toHaveTextContent(
      'The agent server went away (generation 2).'
    );
    expect(screen.getByTestId('agent-exec-server-stderr')).toHaveTextContent(
      'boom'
    );
  });

  it('reports a failed send honestly', async () => {
    const fixture = acpFixture({sendError: 'agent_acp_send is not allowed'});
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    const turn = await screen.findByTestId('agent-exec-msg-agent');
    expect(turn).toHaveAttribute('data-status', 'failed');
    expect(turn).toHaveTextContent(
      'Couldn’t send the prompt: agent_acp_send is not allowed'
    );
  });

  it('annotates the turn with the receipt, usage and plan updates', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    await sendPromptExec('run it');
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-exec-msg-agent')).toHaveAttribute(
          'data-status',
          'done'
        )
    );
    expect(screen.getByTestId('agent-exec-msg-agent')).toHaveTextContent(
      'The turn ended: the agent finished its turn. The turn used 15 tokens.'
    );
    fixture.subscribers[0]?.({
      kind: 'info',
      update: {kind: 'usage', used: 10, size: 100, cost: null},
    });
    await waitFor(
      () =>
        void expect(
          screen
            .getAllByTestId('agent-exec-turn-note')
            .map(note => note.textContent)
        ).toContain('Context: 10 of 100 tokens.')
    );
    fixture.subscribers[0]?.({
      kind: 'info',
      update: {
        kind: 'plan',
        entries: [
          {content: 'step one', priority: 'high', status: 'in_progress'},
        ],
      },
    });
    const plan = await screen.findByTestId('agent-exec-plan');
    expect(plan).toHaveTextContent('in progress — step one');
  });
});

describe('agent execution mode and policy', () => {
  it('switches the session mode through the wired client', async () => {
    const fixture = acpFixture();
    await renderAgent({clients: {agentAcp: fixture.client}});
    // The switcher appears once the session exists.
    const acceptEdits = await screen.findByTestId(
      'agent-exec-mode-accept_edits'
    );
    await waitFor(() => void expect(acceptEdits).toBeEnabled());
    expect(screen.getByTestId('agent-exec-mode-default')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await userEvent.setup().click(acceptEdits);
    await waitFor(
      () =>
        void expect(fixture.client.setAcpMode).toHaveBeenCalledWith(
          AGENT_EXECUTION_CHAT_ID,
          'accept_edits'
        )
    );
    await waitFor(
      () => void expect(acceptEdits).toHaveAttribute('aria-pressed', 'true')
    );
    expect(screen.getByTestId('agent-exec-mode-note')).toHaveTextContent(
      'Sensitive paths always ask, in every mode.'
    );
  });

  it('shows the read-only approvals policy', async () => {
    await renderAgent({clients: {agentAcp: acpFixture().client}});
    const notes = await screen.findAllByTestId('agent-exec-policy-note');
    const texts = notes.map(note => note.textContent);
    expect(texts).toContain('Mode: smart.');
    expect(
      texts.some(text =>
        text?.includes('The guardian reviews flagged commands')
      )
    ).toBe(true);
    expect(texts.some(text => text?.includes('Hermes waits 60 seconds'))).toBe(
      true
    );
    expect(screen.getByTestId('agent-exec-policy-readonly')).toHaveTextContent(
      'never changes them'
    );
  });

  it('surfaces a failed policy read', async () => {
    const fixture = acpFixture({policyError: 'permission denied'});
    await renderAgent({clients: {agentAcp: fixture.client}});
    expect(
      await screen.findByTestId('agent-exec-policy-error')
    ).toHaveTextContent(
      'Couldn’t read the approvals policy: permission denied'
    );
  });

  it('shows the awaiting-approval state line with the paused deadline', async () => {
    const fixture = acpFixture({
      state: {...STATE, phase: 'awaiting_approval', pending_permissions: 1},
    });
    await renderAgent({clients: {agentAcp: fixture.client}});
    // The state line follows the first state read.
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-exec-state')).toHaveTextContent(
          'The turn is waiting on your decision.'
        )
    );
    expect(screen.getByTestId('agent-exec-state')).toHaveTextContent(
      '1 permission card is waiting on you; the turn deadline is paused while it waits.'
    );
  });
});
