/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pure seam of the agent status panel: the status
 * resolution (a wired client first, then the honest DEMO refusal, then
 * the desktop-required and bridge-disabled states), the display-state
 * machine with its staleness threshold, and the status board's answer
 * sentences over the market feeds, positions and alert jobs the
 * terminal's existing clients already serve.
 */

import {
  Decimal,
  parseInstrumentId,
  type AgentBackend,
  type AgentStatus,
  type AgentStatusClient,
  type AgentUnavailableReason,
  type AlertJob,
  type FeedHealth,
  type Position,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {DemoAgentStatusClient} from '@joseph/mock-provider';
import type {DesktopBridge} from '../../composition/desktop-bridge';

/** A ready status older than this is stale (three missed cycles). */
export const STALE_AFTER_MS = 180_000;

/** The panel's display state of the agent status. */
export type AgentStatusView =
  'loading' | 'ready' | 'stale' | 'unavailable' | 'error';

/** What the status resolution needs from its caller. */
export interface AgentStatusInput {
  /** The wired status client, when composition provided one. */
  client?: AgentStatusClient;
  /** Whether these clients serve synthetic DEMO data. */
  demo: boolean;
  /** The page's desktop bridge; null in a browser. */
  desktop: DesktopBridge | null;
  /** The clock, in epoch milliseconds. */
  now: () => number;
}

/** One answered row of the status board. */
export interface BoardRow {
  /** The answer sentence, when the read succeeded. */
  answer: string | null;
  /** The error sentence, when the read failed. */
  error: string | null;
}

/** The display names of the three agent backends. */
const BACKEND_LABELS: Record<AgentBackend, string> = {
  claude: 'Claude Code',
  codex: 'Codex',
  hermes: 'Hermes',
};

/** The honest sentences for each unavailable reason. */
const UNAVAILABLE_SENTENCES: Record<AgentUnavailableReason, string> = {
  'desktop-required':
    'The agent status is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to see it here.',
  'bridge-off':
    'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to see the agent status here.',
  'bridge-disabled':
    'The desktop app is connected, but the Terminal window cannot read the agent bridge status in this build.',
};

/** The lowercase labels of the feed health states. */
const HEALTH_LABELS: Record<FeedHealth['state'], string> = {
  HEALTHY: 'healthy',
  DEGRADED: 'degraded',
  STALE: 'stale',
  UNAVAILABLE: 'unavailable',
};

/**
 * Returns the text of a rejection cause.
 * @param error The rejection cause.
 * @return The message.
 */
export function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Resolves the agent backend status for this page, honestly. A wired
 * status client wins; DEMO refuses instead of fabricating; a hosted
 * web terminal reports the desktop-required state; and with the
 * desktop app connected but no read-only status command exposed to the
 * Terminal window, the panel reports the bridge-disabled state.
 * @param input The client, mode, bridge and clock.
 * @return The status; rejects only when the wired client rejects.
 */
export async function resolveAgentStatus(
  input: AgentStatusInput
): Promise<AgentStatus> {
  const client = input.client;
  const read = client?.readAgentStatus;
  if (client !== undefined && read !== undefined) return read.call(client);
  if (input.demo) {
    // DEMO refuses the status instead of fabricating one; the refusal
    // sentence is the honest guidance.
    const refusal = new DemoAgentStatusClient();
    try {
      return await refusal.readAgentStatus();
    } catch (error: unknown) {
      return {
        state: 'unavailable',
        reason: 'desktop-required',
        detail: messageOf(error),
        checked_at_ms: input.now(),
      };
    }
  }
  if (input.desktop === null) {
    return {
      state: 'unavailable',
      reason: 'desktop-required',
      detail: null,
      checked_at_ms: input.now(),
    };
  }
  // The Terminal window has no read-only agent status command in this
  // build (the bridge's agent commands belong to the desktop settings
  // panel), so the status is honestly unreadable here.
  return {
    state: 'unavailable',
    reason: 'bridge-disabled',
    detail: null,
    checked_at_ms: input.now(),
  };
}

/**
 * Returns the display name of an agent backend.
 * @param backend The backend.
 * @return Text such as `Claude Code`.
 */
export function backendLabel(backend: AgentBackend): string {
  return BACKEND_LABELS[backend];
}

/**
 * Returns the sentence a ready status shows. The brand names stay
 * verbatim; the sentence frames translate with the active locale.
 * @param status The ready status.
 * @return Text such as `The agent bridge runs Claude Code.`.
 */
export function readySentence(
  status: Extract<AgentStatus, {state: 'ready'}>
): string {
  const {backend, profile} = status;
  if (backend === 'hermes') {
    return profile?.profile
      ? translate(
          'The agent bridge runs Hermes with the {{profile}} profile.',
          'agent',
          {
            profile: profile.profile,
          }
        )
      : translate(
          'The agent bridge runs Hermes with its default profile.',
          'agent'
        );
  }
  return translate('The agent bridge runs {{backend}}.', 'agent', {
    backend: backendLabel(backend),
  });
}

/**
 * Returns the sentence an unavailable status shows: the source's own
 * detail when it gave one, else the honest reason sentence.
 * @param status The unavailable status.
 * @return A complete sentence.
 */
export function unavailableSentence(
  status: Extract<AgentStatus, {state: 'unavailable'}>
): string {
  return (
    status.detail ?? translate(UNAVAILABLE_SENTENCES[status.reason], 'agent')
  );
}

/**
 * Returns the sentence the status row shows.
 * @param status The resolved status.
 * @return A complete sentence.
 */
export function statusSentence(status: AgentStatus): string {
  return status.state === 'ready'
    ? readySentence(status)
    : unavailableSentence(status);
}

/**
 * Maps the status, the last error and the clock to the panel's display
 * state. A failed read keeps the last status and shows the error
 * notice; a ready status older than the staleness threshold is stale.
 * @param status The last resolved status, or null.
 * @param error The last read's error message, or null.
 * @param nowMs The current clock in epoch milliseconds.
 * @return Display state key.
 */
export function statusView(
  status: AgentStatus | null,
  error: string | null,
  nowMs: number
): AgentStatusView {
  if (status === null) return error === null ? 'loading' : 'error';
  if (status.state === 'unavailable') return 'unavailable';
  return nowMs - status.checked_at_ms > STALE_AFTER_MS ? 'stale' : 'ready';
}

/**
 * Returns the status badge's text.
 * @param view Display state key.
 * @return Text such as `Ready`.
 */
export function statusLabel(view: AgentStatusView): string {
  switch (view) {
    case 'ready':
      return translate('Ready', 'agent');
    case 'stale':
      return translate('Stale', 'agent');
    case 'unavailable':
      return translate('Unavailable', 'agent');
    case 'error':
      return translate('Error', 'agent');
    default:
      return translate('Loading', 'agent');
  }
}

/**
 * Maps the display state to the global badge modifier that carries its
 * tone: ready greens, error reds, everything else the muted badge.
 * @param view Display state key.
 * @return Badge modifier class such as `j-badge--bid`.
 */
export function statusBadge(view: AgentStatusView): string {
  if (view === 'ready') return 'j-badge--bid';
  if (view === 'error') return 'j-badge--ask';
  return 'j-badge--muted';
}

/**
 * Returns the feeds row's answer over the venues' health. The health
 * words translate with the active locale.
 * @param health One health record per venue.
 * @return A complete sentence.
 */
export function feedSentence(health: readonly FeedHealth[]): string {
  const total = health.length;
  if (total === 0) return translate('No market feeds are configured.', 'agent');
  const counts: Record<FeedHealth['state'], number> = {
    HEALTHY: 0,
    DEGRADED: 0,
    STALE: 0,
    UNAVAILABLE: 0,
  };
  let first: FeedHealth | null = null;
  for (const record of health) {
    counts[record.state] += 1;
    first = record;
  }
  if (total === 1 && first !== null) {
    return first.state === 'HEALTHY'
      ? translate('The market feed is healthy.', 'agent')
      : translate('The market feed is {{state}}.', 'agent', {
          state: translate(HEALTH_LABELS[first.state], 'agent'),
        });
  }
  if (counts.HEALTHY === total) {
    return translate('All {{count}} market feeds are healthy.', 'agent', {
      count: total,
    });
  }
  return translate(
    'The market feeds are not all healthy: {{healthy}} healthy, {{degraded}} degraded, {{stale}} stale and {{unavailable}} unavailable.',
    'agent',
    {
      healthy: counts.HEALTHY,
      degraded: counts.DEGRADED,
      stale: counts.STALE,
      unavailable: counts.UNAVAILABLE,
    }
  );
}

/**
 * Formats an unrealized PnL total with a leading sign and two decimals.
 * @param value The summed PnL.
 * @return Text such as `+12.50` or `−3.25`.
 */
function formatPnl(value: Decimal): string {
  const sign = value.cmp(Decimal.zero()) < 0 ? '−' : '+';
  return `${sign}${Math.abs(value.toNumber()).toFixed(2)}`;
}

/**
 * Returns the positions row's answer: the open positions with their
 * summed unrealized PnL when they all belong to one account (summing
 * across accounts would mix currencies), and plain counts otherwise.
 * The sentences carry full-sentence plural keys.
 * @param positions The engine's positions.
 * @return A complete sentence.
 */
export function positionSentence(positions: readonly Position[]): string {
  const open = positions.filter(position => position.side !== 'flat');
  const total = open.length;
  if (total === 0) return translate('No positions are open.', 'agent');
  const accounts = new Set(open.map(position => position.account_id));
  if (accounts.size > 1) {
    return translate(
      'There are {{count}} open positions across {{accounts}} accounts.',
      'agent',
      {count: total, accounts: accounts.size}
    );
  }
  let unrealized: Decimal | null = null;
  for (const position of open) {
    const value = position.unrealized_pnl;
    if (value === undefined || value === null) continue;
    if (!Decimal.isValid(value)) continue;
    const parsed = Decimal.parse(value);
    unrealized = unrealized === null ? parsed : unrealized.add(parsed);
  }
  if (unrealized === null) {
    return total === 1
      ? translate('There is 1 open position.', 'agent')
      : translate('There are {{count}} open positions.', 'agent', {
          count: total,
        });
  }
  const pnl = formatPnl(unrealized);
  return total === 1
    ? translate(
        'There is 1 open position with {{pnl}} unrealized PnL.',
        'agent',
        {
          pnl,
        }
      )
    : translate(
        'There are {{count}} open positions with {{pnl}} unrealized PnL.',
        'agent',
        {count: total, pnl}
      );
}

/**
 * Returns the alert jobs row's answer: the job count by lifecycle
 * state (a job without a state counts as active, the way the engine
 * treats a freshly saved job). The sentences carry full-sentence
 * plural keys.
 * @param jobs The owned alert jobs.
 * @return A complete sentence.
 */
export function alertSentence(jobs: readonly AlertJob[]): string {
  const total = jobs.length;
  if (total === 0) return translate('No alert jobs are armed.', 'agent');
  const counts = {active: 0, triggered: 0, expired: 0};
  for (const job of jobs) {
    counts[job.state ?? 'active'] += 1;
  }
  return total === 1
    ? translate(
        'There is 1 alert job: {{active}} active, {{triggered}} triggered and {{expired}} expired.',
        'agent',
        counts
      )
    : translate(
        'There are {{count}} alert jobs: {{active}} active, {{triggered}} triggered and {{expired}} expired.',
        'agent',
        {count: total, ...counts}
      );
}

/**
 * Returns the on-screen row's answer over the terminal's selection.
 * The instrument and timeframe data stay verbatim.
 * @param instrumentId The selected instrument.
 * @param timeframe The selected timeframe.
 * @return A complete sentence.
 */
export function selectionSentence(
  instrumentId: string,
  timeframe: string
): string {
  let symbol = instrumentId;
  try {
    symbol = parseInstrumentId(instrumentId).venueMarketId;
  } catch {
    // A malformed id shows itself; the row stays honest.
  }
  return translate(
    'The active chart shows {{symbol}} on the {{timeframe}} timeframe.',
    'agent',
    {
      symbol,
      timeframe,
    }
  );
}

/**
 * Maps one settled board read to its row: the built answer sentence on
 * success, or the honest error sentence on rejection. The row label
 * arrives already translated by the caller.
 * @param result The settled read.
 * @param label What the row reads, for the error sentence.
 * @param build The answer builder for a fulfilled value.
 * @return The row.
 */
export function boardRow<T>(
  result: PromiseSettledResult<T>,
  label: string,
  build: (value: T) => string
): BoardRow {
  if (result.status === 'fulfilled') {
    return {answer: build(result.value), error: null};
  }
  return {
    answer: null,
    error: translate('Couldn’t read the {{label}}: {{error}}', 'agent', {
      label,
      error: messageOf(result.reason),
    }),
  };
}
