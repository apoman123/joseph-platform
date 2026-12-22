/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Model and session tests for the agent execution
 * surface (Tier-3 execution with approvals): the availability
 * resolution (wired client, DEMO refusal, desktop-required and
 * bridge-disabled), the thread reducer (prompts, streamed events,
 * receipts, approval cards and their resolutions, info annotations),
 * the honest sentences (resolutions, receipts, state line, mode
 * labels, policy notes), the rail badge label and the waiting-card
 * count, and the feature-level session (send, respond, mode switch,
 * lifecycle, event routing, visibility and dispose).
 */

import type {
  AgentAcpChatState,
  AgentAcpClient,
  AgentAcpMessage,
  AgentAcpPolicy,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
} from '@joseph/contracts';
import {waitFor} from '@testing-library/react';
import {describe, expect, it, vi} from 'vitest';
import {
  DesktopBridge,
  type DesktopInfo,
} from '../../composition/desktop-bridge';
import {
  AGENT_EXECUTION_CHAT_ID,
  approvalBadgeLabel,
  availableModeIds,
  clearedCardNote,
  EMPTY_EXECUTION_THREAD,
  executionStateSentence,
  executionThreadReducer,
  modeLabel,
  offersDenyOption,
  pendingCardNotes,
  planEntrySentence,
  policyNotes,
  receiptSentence,
  resolveAgentExecutionAvailability,
  resolutionSentence,
  stopReasonLabel,
  unreadApprovalCount,
  type AgentExecutionInput,
  type ExecutionThreadState,
} from './agent-execution';
import {createAgentExecutionSession} from './agent-execution-session';

/** Desktop facts for the bridge fixture. */
const BRIDGE_INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

/** The ACP state snapshot the fixture answers with. */
const STATE: AgentAcpChatState = {
  chat_id: AGENT_EXECUTION_CHAT_ID,
  session_id: 'ses-acp-1',
  workdir: '/home/me/.local/share/joseph/agent-sessions/terminal-acp',
  phase: 'idle',
  mode: null,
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
  deny_globs: ['rm -rf /'],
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
  /** The state reads answer with; null models a chat that never started. */
  state?: AgentAcpChatState | null;
  /** The state snapshot reads answer with; defaults to `state`. */
  stateRead?: AgentAcpChatState | null;
  /** When set, the send call rejects with this message. */
  sendError?: string;
  /** When set, the send call stays pending until `send` resolves it. */
  controllable?: boolean;
  /** When set, the respond call rejects with this message. */
  respondError?: string;
  /** When set, the policy read rejects with this message. */
  policyError?: string;
  /** What the stop call answers with. */
  stopped?: boolean;
  /** What the close call answers with. */
  closed?: boolean;
}

/**
 * Builds the ACP client fixture: recorded calls, a controllable send
 * and the captured subscribers.
 * @param options State, send, respond and policy answers.
 * @return Fixture.
 */
function acpFixture(options: AcpFixtureOptions = {}) {
  const state = options.state ?? STATE;
  const stateRead = options.stateRead === undefined ? state : options.stateRead;
  const subscribers: Array<(message: AgentAcpMessage) => void> = [];
  let resolveSend: ((receipt: AgentAcpTurnReceipt) => void) | null = null;
  const client: AgentAcpClient = {
    readAcpStatus: vi.fn(async () => STATUS),
    startAcp: vi.fn(async () => state),
    sendAcp: vi.fn(() => {
      if (options.sendError !== undefined) {
        return Promise.reject(new Error(options.sendError));
      }
      if (options.controllable) {
        return new Promise<AgentAcpTurnReceipt>(resolve => {
          resolveSend = resolve;
        });
      }
      return Promise.resolve(RECEIPT);
    }),
    stopAcp: vi.fn(async () => options.stopped ?? true),
    closeAcp: vi.fn(async () => options.closed ?? true),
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
  return {
    client,
    subscribers,
    /**
     * Resolves the pending send call with the receipt.
     * @param receipt The receipt to resolve with.
     */
    send: (receipt: AgentAcpTurnReceipt) => {
      resolveSend?.(receipt);
    },
  };
}

/**
 * Builds the availability input with a real bridge when asked.
 * @param overrides Input overrides.
 * @return Availability input.
 */
function availabilityInput(
  overrides: Partial<AgentExecutionInput> = {}
): AgentExecutionInput {
  return {
    demo: false,
    desktop: new DesktopBridge(BRIDGE_INFO, async () => null),
    ...overrides,
  };
}

describe('resolveAgentExecutionAvailability', () => {
  it('resolves ready for a complete wired client', async () => {
    const fixture = acpFixture();
    const availability = await resolveAgentExecutionAvailability(
      availabilityInput({client: fixture.client, demo: true})
    );
    expect(availability).toEqual({state: 'ready'});
  });

  it('refuses in DEMO mode instead of fabricating an approval surface', async () => {
    const availability = await resolveAgentExecutionAvailability(
      availabilityInput({demo: true, desktop: null})
    );
    expect(availability.state).toBe('unavailable');
    if (availability.state !== 'unavailable') return;
    expect(availability.reason).toBe('desktop-required');
    expect(availability.detail).toMatch(/never fabricates approvals/);
  });

  it('reports the desktop-required state outside the desktop app', async () => {
    const availability = await resolveAgentExecutionAvailability(
      availabilityInput({demo: false, desktop: null})
    );
    expect(availability).toEqual({
      state: 'unavailable',
      reason: 'desktop-required',
      detail: null,
    });
  });

  it('reports bridge-disabled with the desktop connected but no client', async () => {
    const availability = await resolveAgentExecutionAvailability(
      availabilityInput({demo: false})
    );
    expect(availability).toEqual({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: null,
    });
  });
});

describe('executionThreadReducer', () => {
  /**
   * Returns a thread with one prompt and one running turn.
   * @return The thread.
   */
  function withPrompt(): ExecutionThreadState {
    return executionThreadReducer(EMPTY_EXECUTION_THREAD, {
      type: 'prompt',
      text: 'run it',
      userId: 1,
      responseId: 2,
    });
  }

  it('appends a user entry and a running turn for a prompt', () => {
    const state = withPrompt();
    expect(state.entries).toHaveLength(2);
    expect(state.entries[0]).toMatchObject({kind: 'user', text: 'run it'});
    expect(state.entries[1]).toMatchObject({
      kind: 'agent',
      id: 2,
      status: 'sending',
    });
    expect(state.nextId).toBe(3);
  });

  it('folds streamed events into the running turn byte for byte', () => {
    let state = executionThreadReducer(withPrompt(), {
      type: 'event',
      event: {TextDelta: 'Hel'},
    });
    state = executionThreadReducer(state, {
      type: 'event',
      event: {TextDelta: 'lo'},
    });
    const entry = state.entries[1];
    expect(entry?.kind === 'agent' ? entry.segments : []).toEqual([
      {kind: 'text', text: 'Hello'},
    ]);
    // An event with no running turn is dropped, never invented.
    const done = executionThreadReducer(state, {
      type: 'receipt',
      responseId: 2,
      receipt: RECEIPT,
    });
    expect(
      executionThreadReducer(done, {
        type: 'event',
        event: {TextDelta: 'late'},
      })
    ).toEqual(done);
  });

  it('lands the receipt on its own turn', () => {
    const state = executionThreadReducer(withPrompt(), {
      type: 'receipt',
      responseId: 2,
      receipt: RECEIPT,
    });
    const entry = state.entries[1];
    expect(entry).toMatchObject({kind: 'agent', status: 'done'});
    expect(entry?.kind === 'agent' ? entry.receipt : null).toEqual(RECEIPT);
  });

  it('reports a failed send on its own turn', () => {
    const state = executionThreadReducer(withPrompt(), {
      type: 'send-failed',
      responseId: 2,
      error: 'agent_acp_send is not allowed',
    });
    const entry = state.entries[1];
    expect(entry).toMatchObject({kind: 'agent', status: 'failed'});
    expect(entry?.kind === 'agent' ? entry.error : '').toContain(
      'Couldn’t send the prompt: agent_acp_send is not allowed'
    );
  });

  it('appends approval cards in arrival order and ignores duplicates', () => {
    let state = executionThreadReducer(withPrompt(), {
      type: 'permission-request',
      request: {...REQUEST},
    });
    expect(state.entries).toHaveLength(3);
    expect(state.entries[2]).toMatchObject({kind: 'approval'});
    expect(state.nextId).toBe(4);
    // A redelivered ask never lands twice.
    state = executionThreadReducer(state, {
      type: 'permission-request',
      request: {...REQUEST, command: 'changed'},
    });
    expect(state.entries).toHaveLength(3);
    expect(
      state.entries[2]?.kind === 'approval'
        ? state.entries[2].request.command
        : ''
    ).toBe(REQUEST.command);
  });

  it('renders every resolution on its own card and keeps the first', () => {
    const card = executionThreadReducer(withPrompt(), {
      type: 'permission-request',
      request: {...REQUEST},
    });
    const resolved = executionThreadReducer(card, {
      type: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'timeout'},
    });
    expect(
      resolved.entries[2]?.kind === 'approval'
        ? resolved.entries[2].resolution
        : null
    ).toEqual({by: 'timeout'});
    // The host's echo describes the same outcome: the first wins.
    const echoed = executionThreadReducer(resolved, {
      type: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'user', option_id: 'deny'},
    });
    expect(echoed).toEqual(resolved);
    // A resolution for a card the panel never saw is not invented.
    expect(
      executionThreadReducer(card, {
        type: 'permission-resolved',
        requestId: 99,
        resolution: {by: 'server_gone'},
      })
    ).toEqual(card);
  });

  it('tracks the decision call on the card', () => {
    const card = executionThreadReducer(withPrompt(), {
      type: 'permission-request',
      request: {...REQUEST},
    });
    const starting = executionThreadReducer(card, {
      type: 'respond-start',
      requestId: 7,
    });
    expect(
      starting.entries[2]?.kind === 'approval'
        ? starting.entries[2].responding
        : false
    ).toBe(true);
    const failed = executionThreadReducer(starting, {
      type: 'respond-failed',
      requestId: 7,
      error: 'the request is no longer pending',
    });
    const entry = failed.entries[2];
    expect(entry?.kind === 'approval' ? entry.responding : true).toBe(false);
    expect(entry?.kind === 'approval' ? entry.respondError : '').toContain(
      'Your answer was not accepted: the request is no longer pending'
    );
  });

  it('keeps a late refusal off a card that already resolved', () => {
    const card = executionThreadReducer(withPrompt(), {
      type: 'permission-request',
      request: {...REQUEST},
    });
    const starting = executionThreadReducer(card, {
      type: 'respond-start',
      requestId: 7,
    });
    const resolved = executionThreadReducer(starting, {
      type: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'server_gone'},
    });
    // The refusal races the resolution (the host's write-failure path
    // emits ServerGone): the outcome stands and no error is appended.
    expect(
      executionThreadReducer(resolved, {
        type: 'respond-failed',
        requestId: 7,
        error: 'the request is no longer pending',
      })
    ).toEqual(resolved);
    // The same holds once the card was cleared instead of resolved:
    // clearing is not answering, and a late refusal never rewrites it.
    const cleared = executionThreadReducer(card, {
      type: 'cards-cleared',
      reason: 'closed',
    });
    expect(
      executionThreadReducer(cleared, {
        type: 'respond-failed',
        requestId: 7,
        error: 'the request is no longer pending',
      })
    ).toEqual(cleared);
    // A refusal on a card still waiting does land.
    const refused = executionThreadReducer(starting, {
      type: 'respond-failed',
      requestId: 7,
      error: 'the request is no longer pending',
    });
    expect(refused).not.toEqual(starting);
  });

  it('clears every waiting card with an honest note', () => {
    let state = executionThreadReducer(withPrompt(), {
      type: 'permission-request',
      request: {...REQUEST},
    });
    // A second card resolves before the clearing: its resolution
    // stands and the clear never touches it.
    state = executionThreadReducer(state, {
      type: 'permission-request',
      request: {...REQUEST, request_id: 8, tool_call_id: 'perm-check-2'},
    });
    state = executionThreadReducer(state, {
      type: 'permission-resolved',
      requestId: 8,
      resolution: {by: 'timeout'},
    });
    const cleared = executionThreadReducer(state, {
      type: 'cards-cleared',
      reason: 'stopped',
    });
    // The waiting card stopped pending with the honest note — never
    // with a fabricated resolution.
    const waiting = cleared.entries[2];
    expect(waiting?.kind === 'approval' ? waiting.clearedNote : '').toBe(
      clearedCardNote('stopped')
    );
    expect(
      waiting?.kind === 'approval' ? waiting.resolution : 'invented'
    ).toBeNull();
    // The resolved card keeps its resolution; the clear skipped it.
    const resolved = cleared.entries[3];
    expect(resolved?.kind === 'approval' ? resolved.clearedNote : 'x').toBe(
      null
    );
    expect(resolved?.kind === 'approval' ? resolved.resolution : null).toEqual({
      by: 'timeout',
    });
    // The first clearing wins: a second clear changes nothing.
    expect(
      executionThreadReducer(cleared, {
        type: 'cards-cleared',
        reason: 'closed',
      })
    ).toEqual(cleared);
    // Clearing with no waiting cards is a no-op, never an invention.
    expect(
      executionThreadReducer(EMPTY_EXECUTION_THREAD, {
        type: 'cards-cleared',
        reason: 'closed',
      })
    ).toEqual(EMPTY_EXECUTION_THREAD);
  });

  it('annotates the latest turn with usage and plan updates', () => {
    let state = executionThreadReducer(withPrompt(), {
      type: 'info',
      update: {kind: 'usage', used: 10, size: 100, cost: null},
    });
    expect(
      state.entries[1]?.kind === 'agent' ? state.entries[1].usage : null
    ).toEqual({used: 10, size: 100, cost: null});
    state = executionThreadReducer(state, {
      type: 'info',
      update: {
        kind: 'plan',
        entries: [{content: 'step one', priority: 'high', status: 'pending'}],
      },
    });
    expect(
      state.entries[1]?.kind === 'agent' ? state.entries[1].plan : null
    ).toEqual([{content: 'step one', priority: 'high', status: 'pending'}]);
    // A mode update carries no thread content.
    expect(
      executionThreadReducer(state, {
        type: 'info',
        update: {kind: 'mode', current_mode_id: 'default', available_modes: []},
      })
    ).toEqual(state);
    // An info update with no turn is dropped, never invented.
    expect(
      executionThreadReducer(EMPTY_EXECUTION_THREAD, {
        type: 'info',
        update: {kind: 'usage', used: 1, size: 2, cost: null},
      })
    ).toEqual(EMPTY_EXECUTION_THREAD);
  });
});

describe('execution sentences', () => {
  it('renders every resolution honestly', () => {
    expect(
      resolutionSentence({by: 'user', option_id: 'deny'}, {...REQUEST})
    ).toBe('You chose: Deny.');
    expect(
      resolutionSentence({by: 'user', option_id: 'allow_once'}, {...REQUEST})
    ).toBe('You chose: Allow once.');
    // An option the request did not offer stays visible as its id.
    expect(
      resolutionSentence({by: 'user', option_id: 'custom'}, {...REQUEST})
    ).toBe('You chose: custom.');
    expect(resolutionSentence({by: 'timeout'}, {...REQUEST})).toContain(
      'Hermes ran out of time and denied the request itself'
    );
    expect(resolutionSentence({by: 'server_gone'}, {...REQUEST})).toContain(
      'went away with this card open'
    );
    expect(
      resolutionSentence({by: 'unmapped_session'}, {...REQUEST})
    ).toContain('maps to no chat');
  });

  it('states every clearing reason honestly', () => {
    // The notes say the card stopped waiting and the request was
    // never answered — they never pose as a resolution variant.
    expect(clearedCardNote('closed')).toBe(
      'The session closed while this card was waiting; the request was never answered.'
    );
    expect(clearedCardNote('stopped')).toBe(
      'The turn stopped while this card was waiting; the request was never answered.'
    );
    expect(clearedCardNote('server-gone')).toBe(
      'The agent server went away while this card was waiting; the request was never answered.'
    );
    // Clearing is not answering: no note claims a decision.
    for (const reason of ['closed', 'stopped', 'server-gone'] as const) {
      expect(clearedCardNote(reason)).toContain('never answered');
      expect(clearedCardNote(reason)).not.toContain('chose');
      expect(clearedCardNote(reason)).not.toContain('denied');
    }
  });

  it('labels stop reasons and keeps unknown ones visible', () => {
    expect(stopReasonLabel('end_turn')).toBe('the agent finished its turn');
    expect(stopReasonLabel('cancelled')).toBe('the turn was cancelled');
    expect(stopReasonLabel('refusal')).toBe('the agent refused');
    expect(stopReasonLabel('max_tokens')).toBe('the turn hit its token limit');
    expect(stopReasonLabel('weird_reason')).toBe('weird_reason');
  });

  it('renders the receipt without inventing unreported counts', () => {
    expect(receiptSentence(RECEIPT)).toBe(
      'The turn ended: the agent finished its turn. The turn used 15 tokens.'
    );
    expect(receiptSentence({stop_reason: 'end_turn', usage: null})).toBe(
      'The turn ended: the agent finished its turn.'
    );
    expect(
      receiptSentence({
        stop_reason: 'cancelled',
        usage: {
          input: 3,
          output: null,
          total: null,
          cache_read: null,
          cache_write: null,
        },
      })
    ).toBe(
      'The turn ended: the turn was cancelled. The turn used 3 input tokens.'
    );
  });

  it('renders the usage and plan annotations', () => {
    expect(
      planEntrySentence({
        content: 'step one',
        priority: 'high',
        status: 'in_progress',
      })
    ).toBe('in progress — step one');
    expect(
      planEntrySentence({content: 'odd', priority: 'low', status: 'weird'})
    ).toBe('weird — odd');
  });

  it('renders the state line for every phase', () => {
    expect(executionStateSentence(null)).toBe(
      'The execution session has not started. Send a prompt or press Start to begin.'
    );
    expect(executionStateSentence({...STATE, phase: 'idle'})).toContain(
      'The session is idle.'
    );
    expect(executionStateSentence({...STATE, phase: 'running'})).toContain(
      'A turn is running.'
    );
    const awaiting = executionStateSentence({
      ...STATE,
      phase: 'awaiting_approval',
      pending_permissions: 1,
    });
    expect(awaiting).toContain('The turn is waiting on your decision.');
    expect(awaiting).toContain(
      '1 permission card is waiting on you; the turn deadline is paused while it waits.'
    );
    expect(
      executionStateSentence({...STATE, pending_permissions: 2})
    ).toContain('2 permission cards are waiting on you');
    const rich = executionStateSentence({
      ...STATE,
      turns: 2,
      reattached: true,
      ignored_updates: 3,
    });
    expect(rich).toContain('2 turns have run.');
    expect(rich).toContain(
      'Turns run in /home/me/.local/share/joseph/agent-sessions/terminal-acp.'
    );
    expect(rich).toContain('The ACP session is ses-acp-1.');
    expect(rich).toContain('The session re-attached after a server restart.');
    expect(rich).toContain(
      '3 session updates were not understood and skipped.'
    );
  });

  it('renders the policy notes for every stance', () => {
    const smart = policyNotes(POLICY);
    expect(smart.some(note => note.text === 'Mode: smart.')).toBe(true);
    expect(
      smart.some(note =>
        note.text.includes('The guardian reviews flagged commands')
      )
    ).toBe(true);
    expect(
      smart.some(note => note.text.includes('Hermes waits 60 seconds'))
    ).toBe(true);
    expect(
      smart.some(note => note.text.includes('Single-query runs: approve.'))
    ).toBe(true);
    expect(smart.some(note => note.text.includes('Cron runs: unset'))).toBe(
      true
    );
    expect(
      smart.some(note =>
        note.text.includes('Blocked unconditionally: rm -rf /.')
      )
    ).toBe(true);
    expect(
      smart.some(note =>
        note.text.includes('Read from the night-desk profile.')
      )
    ).toBe(true);
    expect(
      policyNotes({...POLICY, mode: null}).some(note =>
        note.text.startsWith('Mode: unset')
      )
    ).toBe(true);
    expect(
      policyNotes({...POLICY, mode: 'manual'}).some(note =>
        note.text.includes('Every flagged command asks here.')
      )
    ).toBe(true);
    expect(
      policyNotes({...POLICY, mode: 'off'}).some(note =>
        note.text.includes('the hard floors still apply')
      )
    ).toBe(true);
    expect(
      policyNotes({...POLICY, mode: 'weird'}).some(
        note => note.tone === 'warning'
      )
    ).toBe(true);
    expect(
      policyNotes({...POLICY, read_error: 'permission denied'}).map(
        note => note.text
      )
    ).toEqual(['The policy could not be read: permission denied']);
    expect(
      policyNotes({...POLICY, found: false}).map(note => note.text)
    ).toEqual([
      'No approvals config file was found; Hermes runs on its defaults.',
    ]);
    expect(
      policyNotes({...POLICY, timeout_secs: null, deny_globs: []}).some(note =>
        note.text.includes('No deny globs are set.')
      )
    ).toBe(true);
  });

  it('labels the modes without inventing semantics', () => {
    expect(modeLabel('default', [])).toBe('Default');
    expect(modeLabel('dont_ask', [])).toBe('Don’t ask');
    expect(modeLabel('weird', [])).toBe('weird');
    expect(
      modeLabel('default', [
        {id: 'default', name: 'The agent’s own label', description: 'desc'},
      ])
    ).toBe('The agent’s own label');
    expect(availableModeIds([])).toEqual([
      'default',
      'accept_edits',
      'dont_ask',
    ]);
    expect(availableModeIds([{id: 'x', name: 'X', description: 'd'}])).toEqual([
      'x',
    ]);
    expect(offersDenyOption({...REQUEST})).toBe(true);
    expect(
      offersDenyOption({
        ...REQUEST,
        options: [{option_id: 'allow_once', kind: 'allow_once', name: 'Allow'}],
      })
    ).toBe(false);
    expect(
      offersDenyOption({
        ...REQUEST,
        options: [{option_id: 'no', kind: 'reject_once', name: 'No'}],
      })
    ).toBe(true);
    expect(pendingCardNotes()).toHaveLength(2);
    expect(pendingCardNotes()[0]).toContain('deadline is paused');
  });
});

describe('rail badge count and label', () => {
  it('counts only the cards that still wait', () => {
    let thread = executionThreadReducer(EMPTY_EXECUTION_THREAD, {
      type: 'permission-request',
      request: {...REQUEST},
    });
    thread = executionThreadReducer(thread, {
      type: 'permission-request',
      request: {...REQUEST, request_id: 8, tool_call_id: 'perm-check-2'},
    });
    expect(unreadApprovalCount(thread)).toBe(2);
    // A card that stops waiting stops counting.
    thread = executionThreadReducer(thread, {
      type: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'timeout'},
    });
    expect(unreadApprovalCount(thread)).toBe(1);
    // Clearing is not answering, and a cleared card never counts.
    const cleared = executionThreadReducer(thread, {
      type: 'cards-cleared',
      reason: 'stopped',
    });
    expect(unreadApprovalCount(cleared)).toBe(0);
    expect(unreadApprovalCount(EMPTY_EXECUTION_THREAD)).toBe(0);
  });

  it('names the waiting cards for the accessible badge', () => {
    expect(approvalBadgeLabel(1)).toBe('1 pending approval');
    expect(approvalBadgeLabel(2)).toBe('2 pending approvals');
    expect(approvalBadgeLabel(5)).toBe('5 pending approvals');
  });
});

describe('agent execution session', () => {
  it('subscribes at creation and drops deliveries after dispose', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    expect(fixture.subscribers.length).toBe(1);
    const handler = fixture.subscribers[0];
    session.dispose();
    expect(() =>
      handler?.({kind: 'permission-request', request: {...REQUEST}})
    ).not.toThrow();
  });

  it('starts the session before the first send and lands the receipt', async () => {
    const fixture = acpFixture({stateRead: null});
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.send('run it');
    expect(fixture.client.startAcp).toHaveBeenCalledWith(
      AGENT_EXECUTION_CHAT_ID
    );
    expect(fixture.client.sendAcp).toHaveBeenCalledWith(
      AGENT_EXECUTION_CHAT_ID,
      'run it'
    );
    const entry = session.store.get().thread.entries.at(-1);
    expect(entry).toMatchObject({kind: 'agent', status: 'done'});
    session.dispose();
  });

  it('routes a streamed event into the running turn', async () => {
    const fixture = acpFixture({controllable: true});
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    const done = session.send('run it');
    await waitFor(() => void expect(fixture.client.sendAcp).toHaveBeenCalled());
    fixture.subscribers[0]?.({kind: 'event', event: {TextDelta: 'Hel'}});
    fixture.subscribers[0]?.({kind: 'event', event: {TextDelta: 'lo'}});
    fixture.send(RECEIPT);
    await done;
    const entry = session.store.get().thread.entries.at(-1);
    expect(entry?.kind === 'agent' ? entry.segments : []).toEqual([
      {kind: 'text', text: 'Hello'},
    ]);
    session.dispose();
  });

  it('reports a failed send honestly', async () => {
    const fixture = acpFixture({sendError: 'agent_acp_send is not allowed'});
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.send('run it');
    const entry = session.store.get().thread.entries.at(-1);
    expect(entry).toMatchObject({kind: 'agent', status: 'failed'});
    expect(entry?.kind === 'agent' ? entry.error : '').toContain(
      'Couldn’t send the prompt: agent_acp_send is not allowed'
    );
    session.dispose();
  });

  it('answers an approval card through the wired client', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await session.respond(7, 'deny');
    expect(fixture.client.respondAcp).toHaveBeenCalledWith(
      AGENT_EXECUTION_CHAT_ID,
      7,
      'deny'
    );
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.resolution : null).toEqual({
      by: 'user',
      option_id: 'deny',
    });
    session.dispose();
  });

  it('lands a host refusal on the card', async () => {
    const fixture = acpFixture({
      respondError: 'the request is no longer pending',
    });
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await session.respond(7, 'deny');
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.responding : true).toBe(false);
    expect(card?.kind === 'approval' ? card.respondError : '').toContain(
      'Your answer was not accepted: the request is no longer pending'
    );
    // The card stays open: a refusal leaves the decision to the user.
    expect(
      card?.kind === 'approval' ? card.resolution : {by: 'timeout'}
    ).toBeNull();
    session.dispose();
  });

  it('routes a host resolution onto the card', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    fixture.subscribers[0]?.({
      kind: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'server_gone'},
    });
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.resolution : null).toEqual({
      by: 'server_gone',
    });
    session.dispose();
  });

  it('counts the waiting cards for the rail badge while closed', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    expect(session.store.get().unreadApprovals).toBe(0);
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    expect(session.store.get().unreadApprovals).toBe(1);
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST, request_id: 8, tool_call_id: 'perm-check-2'},
    });
    expect(session.store.get().unreadApprovals).toBe(2);
    // A card that stops waiting stops counting, even while closed.
    fixture.subscribers[0]?.({
      kind: 'permission-resolved',
      requestId: 7,
      resolution: {by: 'timeout'},
    });
    expect(session.store.get().unreadApprovals).toBe(1);
    session.dispose();
  });

  it('reads the count away when the panel opens and re-derives it when it closes', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST, request_id: 8, tool_call_id: 'perm-check-2'},
    });
    expect(session.store.get().unreadApprovals).toBe(2);
    // Opening the panel reads the count away — the cards stay in the
    // thread, because clearing the badge is not answering.
    session.markViewActive(true);
    expect(session.store.get().unreadApprovals).toBe(0);
    expect(
      session.store
        .get()
        .thread.entries.filter(entry => entry.kind === 'approval')
    ).toHaveLength(2);
    // A card that arrives while the panel is open never counts.
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST, request_id: 9, tool_call_id: 'perm-check-3'},
    });
    expect(session.store.get().unreadApprovals).toBe(0);
    // Closing re-derives the count from the cards that still wait.
    session.markViewActive(false);
    expect(session.store.get().unreadApprovals).toBe(3);
    // The badge never answers: no decision traveled to the host.
    expect(fixture.client.respondAcp).not.toHaveBeenCalled();
    session.dispose();
  });

  it('clears the waiting card when the session closes', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await session.close();
    const card = session.store.get().thread.entries.at(-1);
    // Clearing is not answering: the card stopped pending with the
    // honest note, and no decision ever traveled to the host.
    expect(card?.kind === 'approval' ? card.clearedNote : '').toBe(
      clearedCardNote('closed')
    );
    expect(card?.kind === 'approval' ? card.resolution : 'invented').toBeNull();
    expect(fixture.client.respondAcp).not.toHaveBeenCalled();
    session.dispose();
  });

  it('clears the waiting card when the turn is stopped', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await session.stop();
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.clearedNote : '').toBe(
      clearedCardNote('stopped')
    );
    expect(card?.kind === 'approval' ? card.resolution : 'invented').toBeNull();
    session.dispose();
  });

  it('clears the waiting card when the server goes away', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    // No resolution event arrives for this card: the lifecycle event
    // alone must clear it, never leave it waiting on a dead server.
    fixture.subscribers[0]?.({
      kind: 'server',
      event: {event: 'gone', generation: 2, stderr: 'boom'},
    });
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.clearedNote : '').toBe(
      clearedCardNote('server-gone')
    );
    session.dispose();
  });

  it('clears the waiting card when a state read reports no session', async () => {
    const fixture = acpFixture({stateRead: null});
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'permission-request',
      request: {...REQUEST},
    });
    await session.refresh();
    const card = session.store.get().thread.entries.at(-1);
    expect(card?.kind === 'approval' ? card.clearedNote : '').toBe(
      clearedCardNote('closed')
    );
    session.dispose();
  });

  it('updates the mode view from info updates and snapshots', () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'info',
      update: {
        kind: 'mode',
        current_mode_id: 'default',
        available_modes: [{id: 'default', name: 'Default', description: 'd'}],
      },
    });
    expect(session.store.get().mode).toEqual({
      current: 'default',
      available: [{id: 'default', name: 'Default', description: 'd'}],
    });
    fixture.subscribers[0]?.({
      kind: 'session',
      state: {...STATE, mode: 'accept_edits'},
    });
    expect(session.store.get().mode?.current).toBe('accept_edits');
    session.dispose();
  });

  it('carries the server lifecycle honestly', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    fixture.subscribers[0]?.({
      kind: 'server',
      event: {event: 'gone', generation: 2, stderr: 'boom'},
    });
    expect(session.store.get().serverGone).toEqual({
      event: 'gone',
      generation: 2,
      stderr: 'boom',
    });
    fixture.subscribers[0]?.({
      kind: 'server',
      event: {
        event: 'started',
        generation: 3,
        info: {name: 'hermes-agent', version: '1.0.8', protocol_version: 1},
      },
    });
    await waitFor(() => void expect(session.store.get().serverGone).toBeNull());
    session.dispose();
  });

  it('switches the mode through the wired client', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.setMode('accept_edits');
    expect(fixture.client.setAcpMode).toHaveBeenCalledWith(
      AGENT_EXECUTION_CHAT_ID,
      'accept_edits'
    );
    expect(session.store.get().mode?.current).toBe('accept_edits');
    session.dispose();
  });

  it('reports a mode-switch refusal', async () => {
    const notices: Array<{message: string; tone?: string}> = [];
    const fixture = acpFixture();
    fixture.client.setAcpMode = vi.fn(async () => {
      throw new Error('the chat is not hosted');
    });
    const session = createAgentExecutionSession({
      agentAcp: fixture.client,
      notify: (message, tone) => notices.push({message, tone}),
    });
    await session.setMode('accept_edits');
    expect(notices.at(-1)?.message).toContain(
      'Couldn’t switch the session mode: the chat is not hosted'
    );
    session.dispose();
  });

  it('stops and closes with honest notices', async () => {
    const notices: Array<{message: string; tone?: string}> = [];
    const fixture = acpFixture({stopped: false, closed: true});
    const session = createAgentExecutionSession({
      agentAcp: fixture.client,
      notify: (message, tone) => notices.push({message, tone}),
    });
    await session.stop();
    expect(notices.at(-1)).toEqual({
      message: 'No turn was running to stop.',
      tone: 'info',
    });
    await session.close();
    expect(notices.at(-1)).toEqual({
      message: 'The execution session was closed.',
      tone: 'success',
    });
    session.dispose();
  });

  it('surfaces a failed start', async () => {
    const fixture = acpFixture();
    fixture.client.startAcp = vi.fn(async () => {
      throw new Error('the server could not start');
    });
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.start();
    expect(session.store.get().sessionError).toContain(
      'Couldn’t start the execution session: the server could not start'
    );
    session.dispose();
  });

  it('refreshes the state, status and policy', async () => {
    const fixture = acpFixture();
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.refresh();
    expect(fixture.client.readAcpState).toHaveBeenCalledWith(
      AGENT_EXECUTION_CHAT_ID
    );
    expect(fixture.client.readAcpStatus).toHaveBeenCalled();
    expect(fixture.client.readAcpPolicy).toHaveBeenCalled();
    expect(session.store.get().policy).toEqual(POLICY);
    expect(session.store.get().status).toEqual(STATUS);
    session.dispose();
  });

  it('surfaces a failed policy read without hiding the panel', async () => {
    const fixture = acpFixture({policyError: 'permission denied'});
    const session = createAgentExecutionSession({agentAcp: fixture.client});
    await session.refresh();
    expect(session.store.get().policyError).toContain(
      'Couldn’t read the approvals policy: permission denied'
    );
    session.dispose();
  });
});
