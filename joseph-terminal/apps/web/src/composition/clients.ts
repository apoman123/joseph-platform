/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Builds the backend clients injected into every feature.
 */

import {
  ApiError,
  HttpExecutionClient,
  HttpMarketDataClient,
  HttpMultiClient,
  HttpScreenerClient,
  HttpStrategyClient,
  HttpWatchlistsClient,
  HttpWorkspaceSetClient,
  PythonClient,
  WebSocketStreamClient,
  type AgentAcpClient,
  type AgentChatClient,
  type AgentStatus,
  type AgentStatusClient,
  type BackendClients,
  type ExecutionClient,
  type StreamClient,
  type WorkspaceSetClient,
} from '@joseph/contracts';
import {
  DEMO_INSTRUMENT_SPECS,
  DEMO_PINE_SCREENER_SCRIPT,
  DemoExecutionClient,
  DemoMarketDataClient,
  DemoMarketStream,
  DemoMultiClient,
  DemoScreenerClient,
  DemoScriptsClient,
  DemoStrategyClient,
  DemoStudyClient,
  DemoUserStream,
  DemoWatchlistsClient,
  DemoWorkspaceSetClient,
  demoLastPrice,
  type DemoWatchlistStorage,
} from '@joseph/mock-provider';
import {
  detectDesktopBridge,
  type DesktopAgentStatus,
  type DesktopBridge,
} from './desktop-bridge';
import type {TerminalConfig} from './env';
import {historyFirst} from './history-first';
import {createSessionTokens, type SessionTokens} from './session-tokens';

/** Clients plus the capability names they provide. */
export interface ClientBundle {
  /** Backend clients. */
  clients: BackendClients;
  /**
   * Capability names (`demo`, `market`, `strategy`, `execution`,
   * `user-stream`, `venue:mock`) that feature manifests may require.
   */
  capabilities: string[];
  /**
   * Per-user workspace set storage (the Market engine; in DEMO an
   * in-memory stand-in). Shell only: features never see it.
   */
  workspaces: WorkspaceSetClient;
}

/**
 * Returns an execution client for deployments without an execution engine,
 * so trading UI fails closed with an actionable message.
 * @return Execution client whose every method rejects with `ApiError` 503
 *     (`VENUE_UNAVAILABLE`).
 */
export function unavailableExecutionClient(): ExecutionClient {
  const fail = async (): Promise<never> => {
    throw new ApiError(503, {
      code: 'VENUE_UNAVAILABLE',
      message:
        'Trading is not connected. Set NEXT_PUBLIC_EXECUTION_API_URL to an execution engine.',
      trace_id: 'client',
      retryable: false,
      field_errors: [],
    });
  };
  // Every property read goes through the `get` trap and returns `fail`, so
  // the empty target never needs the client's members.
  const target: Partial<ExecutionClient> = {};
  return new Proxy(target, {get: () => fail}) as ExecutionClient;
}

/** Stream that never emits and reports itself closed (no user stream). */
const NULL_STREAM: StreamClient = {
  subscribe: () => () => undefined,
  onStatus: handler => {
    handler('CLOSED');
    return () => undefined;
  },
  close: () => undefined,
};

/**
 * Returns the current DEMO mark for broker simulation. It follows the same
 * price path as the DEMO candles: for session markets, the last session's
 * close while the market is closed, on the tick ladder.
 * @param instrumentId Canonical instrument id.
 * @return Mark price as a decimal string, or null for non-DEMO instruments.
 */
export function demoMark(instrumentId: string): string | null {
  const spec = DEMO_INSTRUMENT_SPECS.find(s => s.instrumentId === instrumentId);
  if (!spec) return null;
  return demoLastPrice(spec, Date.now()).price.toString();
}

/**
 * Returns the browser's local storage for the DEMO watchlists, or null
 * where it is unavailable (server rendering, blocked site data).
 * @return Storage or null.
 */
export function demoWatchlistStorage(): DemoWatchlistStorage | null {
  try {
    return typeof window === 'undefined' ? null : window.localStorage;
  } catch {
    return null;
  }
}

/** URL query parameter that opts the DEMO into the LIVE arming rehearsal. */
export const DEMO_LIVE_REHEARSAL_PARAM = 'demo-live-rehearsal';

/**
 * Returns whether the page asked for the DEMO LIVE rehearsal account
 * (`?demo-live-rehearsal=1`). Only DEMO clients read it; a configured
 * execution engine ignores it.
 * @param search Query string; defaults to the current page's (empty during
 *     server rendering).
 * @return True when the rehearsal is requested.
 */
export function demoLiveRehearsalRequested(search?: string): boolean {
  const query =
    search ?? (typeof window === 'undefined' ? '' : window.location.search);
  return new URLSearchParams(query).get(DEMO_LIVE_REHEARSAL_PARAM) === '1';
}

/**
 * Wraps the desktop bridge as the read-only agent status client: a live
 * bridge maps to a ready status with its backend and Hermes profile, a
 * turned-off bridge to the honest bridge-off state, and a refused or
 * malformed read to bridge-disabled carrying the shell's own reason.
 * @param bridge The page's desktop bridge.
 * @return Status client for the agent panel.
 */
export function desktopAgentStatusClient(
  bridge: DesktopBridge
): AgentStatusClient {
  return {
    readAgentStatus: async (): Promise<AgentStatus> => {
      const checkedAtMs = Date.now();
      let status: DesktopAgentStatus;
      try {
        status = await bridge.agentStatus();
      } catch (error: unknown) {
        return {
          state: 'unavailable',
          reason: 'bridge-disabled',
          detail: error instanceof Error ? error.message : String(error),
          checked_at_ms: checkedAtMs,
        };
      }
      if (!status.enabled) {
        return {
          state: 'unavailable',
          reason: 'bridge-off',
          detail: null,
          checked_at_ms: checkedAtMs,
        };
      }
      return {
        state: 'ready',
        backend: status.kind,
        profile:
          status.kind === 'hermes' ? {profile: status.hermes_profile} : null,
        checked_at_ms: checkedAtMs,
      };
    },
  };
}

/**
 * Wraps the desktop bridge as the agent chat client: the session
 * commands map one to one onto the bridge's typed methods, and the
 * subscription filters the bridge's deliveries down to one chat. The
 * bridge already refuses malformed answers, so the client passes the
 * shell's own errors through unchanged.
 * @param bridge The page's desktop bridge.
 * @return Chat client for the agent conversation panel.
 */
export function desktopAgentChatClient(bridge: DesktopBridge): AgentChatClient {
  return {
    startChat: chatId => bridge.agentSessionStart(chatId),
    sendChat: (chatId, prompt) => bridge.agentSessionSend(chatId, prompt),
    stopChat: chatId => bridge.agentSessionStop(chatId),
    readChatState: chatId => bridge.agentSessionState(chatId),
    subscribeChat: (chatId, handler) =>
      bridge.subscribeAgentChat((deliveredId, message) => {
        if (deliveredId === chatId) handler(message);
      }),
  };
}

/**
 * Wraps the desktop bridge as the ACP execution client (Tier-3
 * execution with approvals): the lifecycle commands, the approvals
 * policy and the decision on a pending card map one to one onto the
 * bridge's typed methods. The subscription filters the chat-scoped
 * deliveries down to one chat; server lifecycle messages carry no chat
 * id and reach every subscriber. The bridge already refuses malformed
 * answers, so the client passes the shell's own errors through
 * unchanged.
 * @param bridge The page's desktop bridge.
 * @return ACP client for the agent execution panel.
 */
export function desktopAgentAcpClient(bridge: DesktopBridge): AgentAcpClient {
  return {
    readAcpStatus: () => bridge.agentAcpStatus(),
    startAcp: chatId => bridge.agentAcpStart(chatId),
    sendAcp: (chatId, prompt) => bridge.agentAcpSend(chatId, prompt),
    stopAcp: chatId => bridge.agentAcpStop(chatId),
    closeAcp: chatId => bridge.agentAcpClose(chatId),
    setAcpMode: (chatId, modeId) => bridge.agentAcpSetMode(chatId, modeId),
    readAcpState: chatId => bridge.agentAcpState(chatId),
    readAcpPolicy: () => bridge.agentAcpPolicy(),
    respondAcp: (chatId, requestId, optionId) =>
      bridge.agentPermissionRespond(chatId, requestId, optionId),
    subscribeAcp: (chatId, handler) =>
      bridge.subscribeAgentAcp((deliveredId, message) => {
        // Server lifecycle carries no chat id (null) and always passes;
        // chat-scoped messages are filtered to the subscriber's chat.
        if (deliveredId === null || deliveredId === chatId) handler(message);
      }),
  };
}

/**
 * Builds DEMO or HTTP clients from configuration. Study runs yield to
 * pending candle requests (`historyFirst`). Without an execution
 * engine URL, trading calls reject (`unavailableExecutionClient`); without
 * its WebSocket URL, the user stream stays closed. Market and strategy
 * calls carry the market session token, trading calls the execution one.
 * A desktop bridge wires the read-only agent status client
 * (`desktopAgentStatusClient`), the agent chat client
 * (`desktopAgentChatClient`) and the ACP execution client
 * (`desktopAgentAcpClient`) in both modes; a hosted page has none and
 * the agent panel keeps its honest unavailable states.
 * @param config Terminal configuration.
 * @param tokens Session tokens; by default the build-time development
 *     token for both engines.
 * @param desktop The page's desktop bridge; detected from the page by
 *     default (null in a browser or during server rendering).
 * @return Clients and the capabilities they provide.
 */
export function buildClients(
  config: TerminalConfig,
  tokens: SessionTokens = createSessionTokens(config, {desktop: null}),
  desktop: DesktopBridge | null = detectDesktopBridge()
): ClientBundle {
  // The agent panel reads the bridge only through these clients;
  // without one it keeps its desktop-required path.
  const agentStatus =
    desktop === null ? undefined : desktopAgentStatusClient(desktop);
  const agentChat =
    desktop === null ? undefined : desktopAgentChatClient(desktop);
  const agentAcp =
    desktop === null ? undefined : desktopAgentAcpClient(desktop);
  if (config.demo) {
    const gate = historyFirst();
    const market = gate.market(new DemoMarketDataClient());
    const execution = new DemoExecutionClient({
      markPrice: demoMark,
      liveRehearsal: demoLiveRehearsalRequested(),
    });
    const strategy = new DemoStrategyClient();
    const studies = gate.studies(new DemoStudyClient(market));
    const watchlists = new DemoWatchlistsClient({
      storage: demoWatchlistStorage(),
    });
    return {
      clients: {
        market,
        marketStream: new DemoMarketStream(),
        strategy,
        execution,
        userStream: new DemoUserStream(execution, strategy),
        scripts: new DemoScriptsClient({
          market,
          owned: [DEMO_PINE_SCREENER_SCRIPT],
        }),
        studies,
        watchlists,
        screener: new DemoScreenerClient({
          market,
          studies,
          watchlists,
          storage: demoWatchlistStorage(),
        }),
        multi: new DemoMultiClient({watchlists}),
        agentStatus,
        agentChat,
        agentAcp,
        demo: true,
      },
      capabilities: [
        'demo',
        'market',
        'strategy',
        'execution',
        'user-stream',
        'venue:mock',
      ],
      workspaces: new DemoWorkspaceSetClient(),
    };
  }
  const token = tokens.provider('market');
  const marketBase = config.marketApiUrl ?? '';
  const capabilities = ['market', 'strategy'];
  const execution = config.executionApiUrl
    ? new HttpExecutionClient({
        baseUrl: config.executionApiUrl,
        getToken: tokens.provider('execution'),
      })
    : unavailableExecutionClient();
  if (config.executionApiUrl) capabilities.push('execution');
  const userStream = config.executionWsUrl
    ? new WebSocketStreamClient({
        // Browsers cannot set headers on a WebSocket handshake, so the
        // session token travels in the query string.
        url: () => {
          const session = tokens.current('execution');
          return `${config.executionWsUrl}/v1/stream/user${session ? `?token=${encodeURIComponent(session)}` : ''}`;
        },
      })
    : NULL_STREAM;
  if (config.executionWsUrl) capabilities.push('user-stream');
  const gate = historyFirst();
  return {
    clients: {
      market: gate.market(
        new HttpMarketDataClient({baseUrl: marketBase, getToken: token})
      ),
      marketStream: new WebSocketStreamClient({
        url: `${config.marketWsUrl ?? ''}/v1/stream/market`,
      }),
      strategy: new HttpStrategyClient({baseUrl: marketBase, getToken: token}),
      execution,
      userStream,
      scripts: new PythonClient({baseUrl: marketBase, getToken: token}),
      studies: gate.studies(
        new PythonClient({baseUrl: marketBase, getToken: token})
      ),
      watchlists: new HttpWatchlistsClient({
        baseUrl: marketBase,
        getToken: token,
      }),
      screener: new HttpScreenerClient({baseUrl: marketBase, getToken: token}),
      multi: new HttpMultiClient({baseUrl: marketBase, getToken: token}),
      agentStatus,
      agentChat,
      agentAcp,
      demo: false,
    },
    capabilities,
    workspaces: new HttpWorkspaceSetClient({
      baseUrl: marketBase,
      getToken: token,
    }),
  };
}
