/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pure seam of the agent execution surface (Tier-3
 * execution with approvals): the chat id the panel talks over, the
 * availability resolution (a wired client first, then the honest DEMO
 * refusal, then the desktop-required and bridge-disabled states), the
 * thread reducer that folds the turn stream, the approval cards and
 * their resolutions into entries, the honest clearing of cards that
 * outlived their session or turn, the honest sentences — the
 * session state line, the resolution sentences, the turn receipt, the
 * usage and plan annotations, the mode labels, the read-only
 * approvals-policy notes, the rail badge label and the waiting-card
 * count — and the feature-level session.
 */

import type {
  AgentAcpChatState,
  AgentAcpClient,
  AgentAcpInfoUpdate,
  AgentAcpPermissionRequest,
  AgentAcpPlanEntry,
  AgentAcpPolicy,
  AgentAcpResolution,
  AgentAcpServerEvent,
  AgentAcpSessionMode,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
  AgentAcpUsageUpdate,
  AgentChatEvent,
  AgentUnavailableReason,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {DemoAgentAcpClient} from '@joseph/mock-provider';
import type {DesktopBridge} from '../../composition/desktop-bridge';
import {messageOf} from './agent-model';
import {
  type AgentChatAvailability,
  type ChatSegment,
  foldOne,
} from './agent-chat';

/**
 * The chat id of the terminal's execution surface. It follows the
 * desktop session-name rule (1 to 48 characters of `[A-Za-z0-9_-]`,
 * prefixed with `joseph-` by the shell). It differs from the
 * conversation's chat id on purpose: the ACP host and the
 * conversation runtime are separate hosts, and their event streams
 * must never fold into each other's threads.
 */
export const AGENT_EXECUTION_CHAT_ID = 'terminal-acp';

/** What the availability resolution needs from its caller. */
export interface AgentExecutionInput {
  /** The wired ACP client, when composition provided one. */
  client?: AgentAcpClient;
  /** Whether these clients serve synthetic DEMO data. */
  demo: boolean;
  /** The page's desktop bridge; null in a browser. */
  desktop: DesktopBridge | null;
}

/** The honest sentences for each unavailable reason. */
const EXECUTION_UNAVAILABLE_SENTENCES: Record<AgentUnavailableReason, string> =
  {
    'desktop-required':
      'Agent execution with approvals is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to run and approve agent actions here.',
    'bridge-off':
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to run and approve agent actions here.',
    'bridge-disabled':
      'The desktop app is connected, but the Terminal window cannot run agent executions in this build.',
  };

/**
 * Resolves the execution surface's availability, honestly. A wired
 * ACP client with the methods the panel needs wins; DEMO refuses
 * instead of fabricating an approval surface — an approval card that
 * does nothing is dangerous; a hosted web terminal reports the
 * desktop-required state; and with the desktop app connected but no
 * ACP client wired, the panel reports the bridge-disabled state.
 * @param input The client, mode and bridge.
 * @return The availability.
 */
export async function resolveAgentExecutionAvailability(
  input: AgentExecutionInput
): Promise<AgentChatAvailability> {
  const client = input.client;
  const complete =
    client !== undefined &&
    client.startAcp !== undefined &&
    client.sendAcp !== undefined &&
    client.stopAcp !== undefined &&
    client.closeAcp !== undefined &&
    client.setAcpMode !== undefined &&
    client.readAcpState !== undefined &&
    client.readAcpPolicy !== undefined &&
    client.respondAcp !== undefined &&
    client.subscribeAcp !== undefined;
  if (complete) return {state: 'ready'};
  if (input.demo) {
    // DEMO refuses the execution surface instead of fabricating one;
    // the refusal sentence is the honest guidance.
    const refusal: AgentAcpClient = new DemoAgentAcpClient();
    try {
      await refusal.readAcpState?.(AGENT_EXECUTION_CHAT_ID);
    } catch (error: unknown) {
      return {
        state: 'unavailable',
        reason: 'desktop-required',
        detail: messageOf(error),
      };
    }
  }
  if (input.desktop === null) {
    return {state: 'unavailable', reason: 'desktop-required', detail: null};
  }
  return {state: 'unavailable', reason: 'bridge-disabled', detail: null};
}

/**
 * Returns the sentence an unavailable execution surface shows: the
 * source's own detail when it gave one, else the honest reason
 * sentence.
 * @param reason Why the execution surface is unavailable.
 * @param detail The source's explanation, when it gave one.
 * @return A complete sentence.
 */
export function executionUnavailableSentence(
  reason: AgentUnavailableReason,
  detail: string | null
): string {
  return detail ?? translate(EXECUTION_UNAVAILABLE_SENTENCES[reason], 'agent');
}

/**
 * The lifecycle state of one agent turn in the execution thread: the
 * send call is in flight (`sending`, the turn may wait on approval
 * cards while it runs), the turn completed (`done`), or the send
 * failed (`failed`).
 */
export type ExecutionTurnStatus = 'sending' | 'done' | 'failed';

/** One user prompt in the execution thread. */
export interface ExecutionUserEntry {
  /** Entry kind. */
  kind: 'user';
  /** Stable id for the list keys. */
  id: number;
  /** The prompt text. */
  text: string;
}

/** One agent turn in the execution thread. */
export interface ExecutionAgentEntry {
  /** Entry kind. */
  kind: 'agent';
  /** Stable id for the list keys. */
  id: number;
  /** The turn's lifecycle state. */
  status: ExecutionTurnStatus;
  /** The rendered pieces, in stream order. */
  segments: readonly ChatSegment[];
  /** The turn receipt once the turn completed. */
  receipt: AgentAcpTurnReceipt | null;
  /** The send failure's sentence, when the send failed. */
  error: string | null;
  /** The latest usage annotation, when one arrived. */
  usage: AgentAcpUsageUpdate | null;
  /** The latest plan annotation, when one arrived. */
  plan: readonly AgentAcpPlanEntry[] | null;
}

/**
 * Why waiting approval cards were cleared without an answer: the
 * execution session closed, the turn was cancelled, or the agent
 * server went away. The contract has no "closed" resolution variant —
 * clearing is not answering.
 */
export type CardsClearedReason = 'closed' | 'stopped' | 'server-gone';

/** One approval card in the execution thread. */
export interface ExecutionApprovalEntry {
  /** Entry kind. */
  kind: 'approval';
  /** Stable id for the list keys. */
  id: number;
  /** The request exactly as the agent asked it. */
  request: AgentAcpPermissionRequest;
  /** How the card stopped pending, or null while it waits. */
  resolution: AgentAcpResolution | null;
  /**
   * The honest note when the session or the turn ended with the card
   * still waiting, or null while it waits or resolved.
   */
  clearedNote: string | null;
  /** Whether a decision call is in flight. */
  responding: boolean;
  /** The refusal's sentence, when the host rejected the answer. */
  respondError: string | null;
}

/** One entry of the execution thread. */
export type ExecutionThreadEntry =
  ExecutionUserEntry | ExecutionAgentEntry | ExecutionApprovalEntry;

/** The thread's pure state. */
export interface ExecutionThreadState {
  /** The entries, oldest first. */
  entries: readonly ExecutionThreadEntry[];
  /** The next stable entry id. */
  nextId: number;
}

/** The empty thread. */
export const EMPTY_EXECUTION_THREAD: ExecutionThreadState = {
  entries: [],
  nextId: 1,
};

/**
 * A thread action: a prompt, a streamed event, a turn receipt, a send
 * failure, an approval card and its lifecycle, or an info update.
 */
export type ExecutionThreadAction =
  | {
      /** The user sent a prompt; the ids were drawn by the caller. */
      type: 'prompt';
      /** The prompt text. */
      text: string;
      /** The user entry's id. */
      userId: number;
      /** The agent turn's id. */
      responseId: number;
    }
  | {
      /** One parsed event of the running turn. */
      type: 'event';
      /** The event. */
      event: AgentChatEvent;
    }
  | {
      /** The send call carried the finished turn's receipt. */
      type: 'receipt';
      /** The turn the receipt belongs to. */
      responseId: number;
      /** The turn receipt. */
      receipt: AgentAcpTurnReceipt;
    }
  | {
      /** The send call failed before the turn could complete. */
      type: 'send-failed';
      /** The turn the failure belongs to. */
      responseId: number;
      /** The error the client reported. */
      error: string;
    }
  | {
      /** The agent asked permission; a card lands in the thread. */
      type: 'permission-request';
      /** The request. */
      request: AgentAcpPermissionRequest;
    }
  | {
      /** A card stopped pending. */
      type: 'permission-resolved';
      /** The request id the resolution carries. */
      requestId: number;
      /** How the card stopped pending. */
      resolution: AgentAcpResolution;
    }
  | {
      /** A decision call started for a card. */
      type: 'respond-start';
      /** The request id the decision targets. */
      requestId: number;
    }
  | {
      /** The host rejected a decision. */
      type: 'respond-failed';
      /** The request id the refusal targets. */
      requestId: number;
      /** The error the host reported. */
      error: string;
    }
  | {
      /**
       * The session closed, the turn was stopped, or the server went
       * away while cards were still waiting: every waiting card stops
       * pending with an honest note, never with a fabricated
       * resolution.
       */
      type: 'cards-cleared';
      /** Why the waiting cards were cleared. */
      reason: CardsClearedReason;
    }
  | {
      /** An info update: usage and plan annotate the latest turn. */
      type: 'info';
      /** The update. */
      update: AgentAcpInfoUpdate;
    };

/**
 * Returns the agent entry with the id, or undefined.
 * @param state The current thread.
 * @param id The turn id.
 * @return The entry, or undefined.
 */
function findAgent(
  state: ExecutionThreadState,
  id: number
): ExecutionAgentEntry | undefined {
  const entry = state.entries.find(
    candidate => candidate.kind === 'agent' && candidate.id === id
  );
  return entry !== undefined && entry.kind === 'agent' ? entry : undefined;
}

/**
 * Returns the approval entry for a request id, or undefined.
 * @param state The current thread.
 * @param requestId The request id.
 * @return The entry, or undefined.
 */
function findApproval(
  state: ExecutionThreadState,
  requestId: number
): ExecutionApprovalEntry | undefined {
  const entry = state.entries.find(
    candidate =>
      candidate.kind === 'approval' &&
      candidate.request.request_id === requestId
  );
  return entry !== undefined && entry.kind === 'approval' ? entry : undefined;
}

/**
 * Builds a fresh agent turn entry.
 * @param id The turn id.
 * @return The entry.
 */
function agentEntry(id: number): ExecutionAgentEntry {
  return {
    kind: 'agent',
    id,
    status: 'sending',
    segments: [],
    receipt: null,
    error: null,
    usage: null,
    plan: null,
  };
}

/**
 * Reduces the thread: prompts append a user entry and a turn, streamed
 * events fold into the earliest turn whose send call is still in
 * flight, receipts and failures resolve their own turn, approval
 * cards append in arrival order (a duplicate request id is ignored),
 * resolutions and refusals land on their own card, and usage and plan
 * annotations attach to the latest turn. An event or delivery with
 * nothing to belong to is never invented into the thread.
 * @param state The current thread.
 * @param action The action.
 * @return The next thread.
 */
export function executionThreadReducer(
  state: ExecutionThreadState,
  action: ExecutionThreadAction
): ExecutionThreadState {
  switch (action.type) {
    case 'prompt':
      return {
        ...state,
        entries: [
          ...state.entries,
          {kind: 'user', id: action.userId, text: action.text},
          agentEntry(action.responseId),
        ],
        nextId: state.nextId + 2,
      };
    case 'event': {
      // Events belong to the earliest turn whose send call is still in
      // flight (the host runs one prompt per chat at a time). An event
      // with no such turn belongs to a turn this panel did not start,
      // so it is dropped rather than invented.
      const target = state.entries.find(
        entry => entry.kind === 'agent' && entry.status === 'sending'
      );
      if (target === undefined || target.kind !== 'agent') return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'agent' && entry.id === target.id
            ? {...entry, segments: foldOne(entry.segments, action.event)}
            : entry
        ),
      };
    }
    case 'receipt': {
      const target = findAgent(state, action.responseId);
      if (target === undefined) return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'agent' && entry.id === action.responseId
            ? {...entry, status: 'done' as const, receipt: action.receipt}
            : entry
        ),
      };
    }
    case 'send-failed': {
      const target = findAgent(state, action.responseId);
      if (target === undefined) return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'agent' && entry.id === action.responseId
            ? {
                ...entry,
                status: 'failed' as const,
                error: translate(
                  'Couldn’t send the prompt: {{error}}',
                  'agent',
                  {
                    error: action.error,
                  }
                ),
              }
            : entry
        ),
      };
    }
    case 'permission-request': {
      // A duplicate ask (a redelivered event) never lands twice; the
      // card the panel already shows keeps its state.
      if (findApproval(state, action.request.request_id) !== undefined) {
        return state;
      }
      return {
        ...state,
        entries: [
          ...state.entries,
          {
            kind: 'approval',
            id: state.nextId,
            request: action.request,
            resolution: null,
            clearedNote: null,
            responding: false,
            respondError: null,
          },
        ],
        nextId: state.nextId + 1,
      };
    }
    case 'permission-resolved': {
      const target = findApproval(state, action.requestId);
      // A resolution for a card the panel never saw is real but has
      // nothing to render on; inventing a card would fabricate it.
      if (target === undefined) return state;
      // The first resolution wins: an optimistic user decision and the
      // host's echo describe the same outcome.
      if (target.resolution !== null) return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'approval' &&
          entry.request.request_id === action.requestId
            ? {...entry, resolution: action.resolution, responding: false}
            : entry
        ),
      };
    }
    case 'respond-start': {
      const target = findApproval(state, action.requestId);
      if (target === undefined || target.resolution !== null) return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'approval' &&
          entry.request.request_id === action.requestId
            ? {...entry, responding: true}
            : entry
        ),
      };
    }
    case 'respond-failed': {
      const target = findApproval(state, action.requestId);
      // A refusal lands only on a card still waiting: once the card
      // resolved or was cleared, its outcome stands and a late
      // refusal must not append an error to it.
      if (
        target === undefined ||
        target.resolution !== null ||
        target.clearedNote !== null
      ) {
        return state;
      }
      return {
        ...state,
        entries: state.entries.map(entry =>
          entry.kind === 'approval' &&
          entry.request.request_id === action.requestId
            ? {
                ...entry,
                responding: false,
                respondError: translate(
                  'Your answer was not accepted: {{error}}',
                  'agent',
                  {error: action.error}
                ),
              }
            : entry
        ),
      };
    }
    case 'cards-cleared': {
      // Clearing is not answering: the host denies the open asks on
      // the wire, but the contract has no "closed" resolution variant,
      // so every card still waiting stops pending with the honest
      // note of why — never with a fabricated resolution. The first
      // clearing wins, and resolved cards keep their resolution.
      const note = clearedCardNote(action.reason);
      const waiting = (
        entry: ExecutionThreadEntry
      ): entry is ExecutionApprovalEntry =>
        entry.kind === 'approval' &&
        entry.resolution === null &&
        entry.clearedNote === null;
      if (!state.entries.some(waiting)) return state;
      return {
        ...state,
        entries: state.entries.map(entry =>
          waiting(entry)
            ? {
                ...entry,
                clearedNote: note,
                responding: false,
                respondError: null,
              }
            : entry
        ),
      };
    }
    case 'info': {
      // Usage and plan annotate the latest turn; a mode update carries
      // no thread content (the session routes it to the mode view).
      const target = [...state.entries]
        .reverse()
        .find(entry => entry.kind === 'agent');
      if (target === undefined || target.kind !== 'agent') return state;
      if (action.update.kind === 'usage') {
        const usage: AgentAcpUsageUpdate = {
          used: action.update.used,
          size: action.update.size,
          cost: action.update.cost,
        };
        return {
          ...state,
          entries: state.entries.map(entry =>
            entry.kind === 'agent' && entry.id === target.id
              ? {...entry, usage}
              : entry
          ),
        };
      }
      if (action.update.kind === 'plan') {
        const plan = action.update.entries;
        return {
          ...state,
          entries: state.entries.map(entry =>
            entry.kind === 'agent' && entry.id === target.id
              ? {...entry, plan}
              : entry
          ),
        };
      }
      return state;
    }
    default:
      return state;
  }
}

/** One note under a rendered entry: an error row or an info row. */
export interface ExecutionNote {
  /** The note's sentence. */
  text: string;
  /** Whether the note reads as an error. */
  tone: 'error' | 'info' | 'warning';
}

/**
 * Returns the notes one turn carries: its failure sentence, the turn
 * receipt's honest facts (the stop reason and the token counts) and
 * the latest usage and plan annotations.
 * @param entry The turn.
 * @return The notes, in reading order.
 */
export function turnNotes(
  entry: ExecutionThreadEntry
): readonly ExecutionNote[] {
  if (entry.kind !== 'agent') return [];
  const notes: ExecutionNote[] = [];
  if (entry.error !== null) {
    notes.push({text: entry.error, tone: 'error'});
  }
  const receipt = entry.receipt;
  if (receipt !== null) {
    notes.push({text: receiptSentence(receipt), tone: 'info'});
  }
  if (entry.usage !== null) {
    notes.push({text: usageSentence(entry.usage), tone: 'info'});
  }
  if (entry.plan !== null) {
    notes.push({
      text: translate('Plan update: {{count}} entries.', 'agent', {
        count: entry.plan.length,
      }),
      tone: 'info',
    });
  }
  return notes;
}

/**
 * Returns the stop reason's honest label; an unmapped reason stays
 * visible as its protocol vocabulary instead of being guessed.
 * @param reason The agent's stop reason.
 * @return The label.
 */
export function stopReasonLabel(reason: string): string {
  const labels: Record<string, string> = {
    end_turn: 'the agent finished its turn',
    cancelled: 'the turn was cancelled',
    refusal: 'the agent refused',
    max_tokens: 'the turn hit its token limit',
    max_turn_requests: 'the turn hit its turn-request limit',
  };
  return labels[reason] ?? reason;
}

/**
 * Returns the receipt's sentence: the stop reason and the token
 * counts when the agent reported them.
 * @param receipt The turn receipt.
 * @return A complete sentence.
 */
export function receiptSentence(receipt: AgentAcpTurnReceipt): string {
  const parts = [
    translate('The turn ended: {{reason}}.', 'agent', {
      reason: stopReasonLabel(receipt.stop_reason),
    }),
  ];
  const usage = receipt.usage;
  if (usage !== null) {
    if (usage.total !== null) {
      parts.push(
        translate('The turn used {{total}} tokens.', 'agent', {
          total: usage.total,
        })
      );
    } else {
      // Only the reported counts are named; an unreported count is
      // never rendered as zero.
      const counts: string[] = [];
      if (usage.input !== null) {
        counts.push(
          translate('{{count}} input', 'agent', {count: usage.input})
        );
      }
      if (usage.output !== null) {
        counts.push(
          translate('{{count}} output', 'agent', {count: usage.output})
        );
      }
      if (counts.length > 0) {
        parts.push(
          translate('The turn used {{counts}} tokens.', 'agent', {
            counts: counts.join(', '),
          })
        );
      }
    }
  }
  return parts.join(' ');
}

/**
 * Returns the usage annotation's sentence: the context window's fill.
 * @param usage The usage update.
 * @return A complete sentence.
 */
export function usageSentence(usage: AgentAcpUsageUpdate): string {
  return translate('Context: {{used}} of {{size}} tokens.', 'agent', {
    used: usage.used,
    size: usage.size,
  });
}

/**
 * Returns a plan entry's sentence: its status label and content. An
 * unmapped status stays visible as its protocol vocabulary.
 * @param entry The plan entry.
 * @return A complete line.
 */
export function planEntrySentence(entry: AgentAcpPlanEntry): string {
  const labels: Record<string, string> = {
    pending: 'pending',
    in_progress: 'in progress',
    completed: 'completed',
  };
  const status = labels[entry.status] ?? entry.status;
  return translate('{{status}} — {{content}}', 'agent', {
    status,
    content: entry.content,
  });
}

/**
 * Returns the card's pending notes: the deadline pauses while the
 * card waits, and no answer is a deny.
 * @return The notes, in reading order.
 */
export function pendingCardNotes(): readonly string[] {
  return [
    translate(
      'The turn deadline is paused while this card waits on you — the clock is yours, not the server’s.',
      'agent'
    ),
    translate(
      'If nobody answers, Hermes denies the request itself after its approvals timeout.',
      'agent'
    ),
  ];
}

/**
 * Returns the rail badge label for the approval cards that wait while
 * the panel is closed.
 * @param count How many cards wait.
 * @return A complete accessible label.
 */
export function approvalBadgeLabel(count: number): string {
  return count === 1
    ? translate('1 pending approval', 'agent')
    : translate('{{count}} pending approvals', 'agent', {count});
}

/**
 * Counts the approval cards the rail badge carries for one thread: the
 * cards that still wait — no resolution and no clearing note. A card
 * that stopped pending never counts, so the badge can never claim an
 * approval that is no longer waiting.
 * @param thread The execution thread.
 * @return The waiting-card count.
 */
export function unreadApprovalCount(thread: ExecutionThreadState): number {
  let count = 0;
  for (const entry of thread.entries) {
    if (
      entry.kind === 'approval' &&
      entry.resolution === null &&
      entry.clearedNote === null
    ) {
      count += 1;
    }
  }
  return count;
}

/**
 * Returns whether the offered option set includes a deny option. The
 * ids and kinds are the protocol's vocabulary; a set without one is
 * surfaced honestly (the timeout deny covers it) rather than papered
 * over with a fabricated button the host would reject.
 * @param request The approval request.
 * @return True when an offered option denies.
 */
export function offersDenyOption(request: AgentAcpPermissionRequest): boolean {
  return request.options.some(
    option =>
      option.option_id === 'deny' ||
      option.option_id === 'deny_always' ||
      option.kind.startsWith('reject')
  );
}

/**
 * Returns the sentence a resolved card shows. The user decision names
 * the option the agent offered; the other resolutions state honestly
 * how the card stopped pending.
 * @param resolution How the card stopped pending.
 * @param request The request the card carries.
 * @return A complete sentence.
 */
export function resolutionSentence(
  resolution: AgentAcpResolution,
  request: AgentAcpPermissionRequest
): string {
  if (resolution.by === 'user') {
    const option = request.options.find(
      candidate => candidate.option_id === resolution.option_id
    );
    return translate('You chose: {{option}}.', 'agent', {
      option: option?.name ?? resolution.option_id,
    });
  }
  if (resolution.by === 'timeout') {
    return translate(
      'Hermes ran out of time and denied the request itself — nobody answered before its approvals timeout.',
      'agent'
    );
  }
  if (resolution.by === 'server_gone') {
    return translate(
      'The agent server went away with this card open; the request was never answered.',
      'agent'
    );
  }
  return translate(
    'The host denied the request without asking: its session maps to no chat.',
    'agent'
  );
}

/**
 * Returns the honest note a cleared card carries. Clearing is not
 * answering: the note says the card stopped pending because the
 * session closed, the turn stopped or the server went away, and the
 * request was never answered — it never poses as one of the
 * contract's resolution variants.
 * @param reason Why waiting cards were cleared.
 * @return A complete sentence.
 */
export function clearedCardNote(reason: CardsClearedReason): string {
  if (reason === 'stopped') {
    return translate(
      'The turn stopped while this card was waiting; the request was never answered.',
      'agent'
    );
  }
  if (reason === 'server-gone') {
    return translate(
      'The agent server went away while this card was waiting; the request was never answered.',
      'agent'
    );
  }
  return translate(
    'The session closed while this card was waiting; the request was never answered.',
    'agent'
  );
}

/**
 * Returns the session state sentence: the phase, the waiting cards
 * (the turn deadline pauses while one waits), the turn count, the
 * workdir, the session id and the drift counters, or the honest
 * not-started sentence.
 * @param session The chat's state snapshot, or null before it starts.
 * @return A complete sentence.
 */
export function executionStateSentence(
  session: AgentAcpChatState | null
): string {
  if (session === null) {
    return translate(
      'The execution session has not started. Send a prompt or press Start to begin.',
      'agent'
    );
  }
  const parts: string[] = [];
  if (session.phase === 'awaiting_approval') {
    parts.push(translate('The turn is waiting on your decision.', 'agent'));
  } else {
    parts.push(
      session.phase === 'running'
        ? translate('A turn is running.', 'agent')
        : translate('The session is idle.', 'agent')
    );
  }
  if (session.pending_permissions > 0) {
    parts.push(
      session.pending_permissions === 1
        ? translate(
            '1 permission card is waiting on you; the turn deadline is paused while it waits.',
            'agent'
          )
        : translate(
            '{{count}} permission cards are waiting on you; the turn deadline is paused while they wait.',
            'agent',
            {count: session.pending_permissions}
          )
    );
  }
  if (session.turns === 1) {
    parts.push(translate('1 turn has run.', 'agent'));
  } else {
    parts.push(
      translate('{{count}} turns have run.', 'agent', {count: session.turns})
    );
  }
  parts.push(
    translate('Turns run in {{workdir}}.', 'agent', {workdir: session.workdir})
  );
  parts.push(
    translate('The ACP session is {{id}}.', 'agent', {
      id: session.session_id,
    })
  );
  if (session.reattached) {
    parts.push(
      translate('The session re-attached after a server restart.', 'agent')
    );
  }
  if (session.ignored_updates > 0) {
    parts.push(
      session.ignored_updates === 1
        ? translate('1 session update was not understood and skipped.', 'agent')
        : translate(
            '{{count}} session updates were not understood and skipped.',
            'agent',
            {count: session.ignored_updates}
          )
    );
  }
  return parts.join(' ');
}

/**
 * Returns the server lifecycle sentence for the status line: whether
 * the server runs and which generation hosts the chats.
 * @param status The read-only ACP status, or null.
 * @return A complete sentence, or null when there is no status.
 */
export function serverSentence(status: AgentAcpStatus | null): string | null {
  if (status === null) return null;
  const parts = [
    status.server_running
      ? translate('The agent server is running.', 'agent')
      : translate('The agent server is not running.', 'agent'),
  ];
  if (status.server_generation > 0) {
    parts.push(
      translate('The server generation is {{generation}}.', 'agent', {
        generation: status.server_generation,
      })
    );
  }
  return parts.join(' ');
}

/**
 * Returns the server-gone notice: the generation that died and the
 * honest way back (starting the chat re-attaches).
 * @param event The lifecycle event.
 * @return A complete sentence.
 */
export function serverGoneSentence(event: AgentAcpServerEvent): string {
  return translate(
    'The agent server went away (generation {{generation}}). Start the session again to re-attach.',
    'agent',
    {generation: event.generation}
  );
}

/**
 * Returns the session mode's display name: the agent's own name when
 * it reported the mode, else the canonical label, else the raw id so
 * drift stays visible.
 * @param modeId The mode id.
 * @param available The modes the agent reported, when it listed them.
 * @return The display name.
 */
export function modeLabel(
  modeId: string,
  available: readonly AgentAcpSessionMode[]
): string {
  const reported = available.find(mode => mode.id === modeId);
  if (reported !== undefined) return reported.name;
  const labels: Record<string, string> = {
    default: 'Default',
    accept_edits: 'Accept edits',
    dont_ask: 'Don’t ask',
  };
  return labels[modeId] ?? modeId;
}

/**
 * Returns the session mode's description when the agent reported one;
 * null otherwise (the canonical labels carry no invented semantics).
 * @param modeId The mode id.
 * @param available The modes the agent reported, when it listed them.
 * @return The description, or null.
 */
export function modeDescription(
  modeId: string,
  available: readonly AgentAcpSessionMode[]
): string | null {
  const reported = available.find(mode => mode.id === modeId);
  return reported?.description ?? null;
}

/** The canonical session mode ids the host accepts. */
export const CANONICAL_MODE_IDS: readonly string[] = [
  'default',
  'accept_edits',
  'dont_ask',
];

/**
 * Returns the mode ids the switcher offers: the agent's reported list
 * when it listed modes, else the canonical three the host accepts.
 * @param available The modes the agent reported, when it listed them.
 * @return The mode ids, in display order.
 */
export function availableModeIds(
  available: readonly AgentAcpSessionMode[]
): readonly string[] {
  return available.length > 0
    ? available.map(mode => mode.id)
    : CANONICAL_MODE_IDS;
}

/**
 * Returns the mode switcher's honest note: switching is the panel's
 * explicit user action and sensitive paths always ask.
 * @return A complete sentence.
 */
export function modeNote(): string {
  return translate(
    'Switching modes is your explicit action; the host never switches one on its own. Sensitive paths always ask, in every mode.',
    'agent'
  );
}

/**
 * Returns the policy notes: the read-error state, the missing-config
 * state, or the profile's stance — the effective mode with its
 * explanation, the answer timeout, the unattended knobs, the deny
 * globs, the profile and the config path.
 * @param policy The approvals policy.
 * @return The notes, in reading order.
 */
export function policyNotes(policy: AgentAcpPolicy): readonly ExecutionNote[] {
  if (policy.read_error !== null) {
    return [
      {
        text: translate('The policy could not be read: {{error}}', 'agent', {
          error: policy.read_error,
        }),
        tone: 'error',
      },
    ];
  }
  if (!policy.found) {
    return [
      {
        text: translate(
          'No approvals config file was found; Hermes runs on its defaults.',
          'agent'
        ),
        tone: 'info',
      },
    ];
  }
  const notes: ExecutionNote[] = [];
  const mode = policy.mode;
  if (mode === null) {
    notes.push({
      text: translate(
        'Mode: unset — Hermes runs on its default, smart mode.',
        'agent'
      ),
      tone: 'info',
    });
    notes.push({text: smartModeExplanation(), tone: 'info'});
  } else if (mode === 'smart') {
    notes.push({text: translate('Mode: smart.', 'agent'), tone: 'info'});
    notes.push({text: smartModeExplanation(), tone: 'info'});
  } else if (mode === 'manual') {
    notes.push({text: translate('Mode: manual.', 'agent'), tone: 'info'});
    notes.push({
      text: translate('Every flagged command asks here.', 'agent'),
      tone: 'info',
    });
  } else if (mode === 'off') {
    notes.push({text: translate('Mode: off.', 'agent'), tone: 'info'});
    notes.push({
      text: translate(
        'The recoverable approval layer is bypassed; the hard floors still apply.',
        'agent'
      ),
      tone: 'info',
    });
  } else {
    notes.push({
      text: translate('Mode: {{mode}}.', 'agent', {mode}),
      tone: 'info',
    });
    notes.push({
      text: translate(
        'That is not a known mode; Hermes decides what it means.',
        'agent'
      ),
      tone: 'warning',
    });
  }
  if (policy.timeout_secs !== null) {
    notes.push({
      text: translate(
        'Hermes waits {{seconds}} seconds for an answer before it self-denies.',
        'agent',
        {seconds: policy.timeout_secs}
      ),
      tone: 'info',
    });
  } else {
    notes.push({
      text: translate(
        'The answer timeout is unset; Hermes’s default of 300 seconds applies.',
        'agent'
      ),
      tone: 'info',
    });
  }
  notes.push({
    text: knobSentence('Single-query', policy.single_query_mode),
    tone: 'info',
  });
  notes.push({text: knobSentence('Cron', policy.cron_mode), tone: 'info'});
  notes.push({
    text: knobSentence('Unattended', policy.unattended_mode),
    tone: 'info',
  });
  if (policy.deny_globs.length > 0) {
    notes.push({
      text: translate('Blocked unconditionally: {{globs}}.', 'agent', {
        globs: policy.deny_globs.join(', '),
      }),
      tone: 'info',
    });
  } else {
    notes.push({
      text: translate('No deny globs are set.', 'agent'),
      tone: 'info',
    });
  }
  notes.push({
    text:
      policy.profile !== null
        ? translate('Read from the {{profile}} profile.', 'agent', {
            profile: policy.profile,
          })
        : translate('Read from the default profile.', 'agent'),
    tone: 'info',
  });
  notes.push({
    text: translate('Config: {{path}}.', 'agent', {path: policy.config_path}),
    tone: 'info',
  });
  return notes;
}

/**
 * Returns the smart mode's honest explanation: the guardian reviews
 * flagged commands; safe ones auto-approve, uncertain and dangerous
 * ones arrive as approval cards.
 * @return A complete sentence.
 */
export function smartModeExplanation(): string {
  return translate(
    'The guardian reviews flagged commands; clearly safe ones are approved automatically, and the uncertain and genuinely dangerous ones arrive here as approval cards.',
    'agent'
  );
}

/**
 * Returns one unattended knob's sentence; an unset knob states the
 * default honestly.
 * @param label The knob's label (`Single-query`, `Cron`, `Unattended`).
 * @param mode The knob's value, or null when unset.
 * @return A complete sentence.
 */
function knobSentence(label: string, mode: string | null): string {
  return mode !== null
    ? translate('{{label}} runs: {{mode}}.', 'agent', {label, mode})
    : translate('{{label}} runs: unset (Hermes defaults to deny).', 'agent', {
        label,
      });
}

/**
 * Returns the read-only note under the policy block.
 * @return A complete sentence.
 */
export function policyReadOnlyNote(): string {
  return translate(
    'Read-only: this panel shows the profile’s settings and never changes them.',
    'agent'
  );
}

/**
 * Returns the execution section's heading.
 * @return The heading text.
 */
export function executionTitle(): string {
  return translate('Execution with approvals', 'agent');
}

/**
 * Returns the start button's label.
 * @return The label text.
 */
export function startLabel(): string {
  return translate('Start', 'agent');
}

/**
 * Returns the close button's label.
 * @return The label text.
 */
export function closeLabel(): string {
  return translate('Close', 'agent');
}

/**
 * Returns the session-closed notice.
 * @return A complete sentence.
 */
export function closedNotice(): string {
  return translate('The execution session was closed.', 'agent');
}

/**
 * Returns the sentence for closing a session that was not running.
 * @return A complete sentence.
 */
export function closeNothingNotice(): string {
  return translate('There was no execution session to close.', 'agent');
}

/**
 * Returns the start failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function startErrorSentence(error: string): string {
  return translate('Couldn’t start the execution session: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the close failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function closeErrorSentence(error: string): string {
  return translate('Couldn’t close the session: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the mode-switch failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function modeErrorSentence(error: string): string {
  return translate('Couldn’t switch the session mode: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the policy-read failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function policyErrorSentence(error: string): string {
  return translate('Couldn’t read the approvals policy: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the session-state read failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function stateErrorSentence(error: string): string {
  return translate('Couldn’t read the session state: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the stop failure's sentence.
 * @param error The error the client reported.
 * @return A complete sentence.
 */
export function stopErrorSentence(error: string): string {
  return translate('Couldn’t stop the turn: {{error}}', 'agent', {
    error,
  });
}

/**
 * Returns the sentence for a stop with nothing to stop.
 * @return A complete sentence.
 */
export function nothingToStopSentence(): string {
  return translate('No turn was running to stop.', 'agent');
}
