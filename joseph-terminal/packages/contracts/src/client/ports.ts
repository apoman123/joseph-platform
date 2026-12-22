/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Client ports for the Joseph backends.
 *
 * Features depend on these interfaces only. The composition root injects
 * HTTP implementations (live) or `@joseph/mock-provider` implementations
 * (DEMO). Write operations exist only on the authenticated execution and
 * strategy clients; there is no browser path that signs or sends venue
 * orders directly.
 */

import type {
  ScriptBatchEntry,
  ScriptBatchResult,
  ScriptBatchRun,
  AlertJob,
  AlertJobInput,
  ScanInput,
  ScanJob,
  Signal,
  AccountList,
  AccountLiveConsentRequest,
  AlertSubscription,
  AlertDelivery,
  AlertSubscriptionList,
  AccountSummary,
  AmendRequest,
  AuditEventList,
  BacktestRun,
  BacktestRunList,
  CandleBatch,
  CatalogList,
  CatalogScript,
  ChannelSpec,
  ClosePositionRequest,
  Deployment,
  DeploymentList,
  DeploymentRequest,
  FillList,
  InstrumentGroupList,
  InstrumentList,
  KillSwitchList,
  KillSwitchRequest,
  KillSwitchState,
  MarketSnapshot,
  MarketSnapshotList,
  MarketType,
  MultiRun,
  MultiRunLaunch,
  MultiRunList,
  MultiRunRequest,
  Order,
  OrderBook,
  OrderIntentRequest,
  OrderList,
  OrderPreview,
  OrderState,
  PositionList,
  ResolvedGroup,
  SessionList,
  SignalKind,
  ScriptResult,
  ScriptRun,
  ScriptVersion,
  SignalList,
  StrategyActivation,
  StrategyActivationInput,
  StrategyActivationList,
  StreamEnvelope,
  SubmitIntentResponse,
  Timeframe,
  Venue,
  VenueStatusList,
  Watchlist,
  WatchlistInput,
  WatchlistItemInput,
  WatchlistList,
  WorkspaceSet,
  WorkspaceSetRecord,
  ScreenInput,
  ScreenJob,
  ScreenPresetList,
  ScreenSourceOutputs,
  ScreenerSetup,
  ScreenerSetupInput,
  ScreenerSetupList,
} from '../generated/contracts';
import type {ExchangeCalendarId} from '../sessions';

/** A private source catalog with explicit runtime availability. */
export interface PythonCatalog {
  /** Latest immutable versions visible to the authenticated tenant. */
  scripts: ScriptVersion[];
  /** Whether the operator enabled the isolated container runtime. */
  runtime_enabled: boolean;
  /**
   * Whether the operator enabled the Rust script sandbox; Rust source runs
   * through the Wasm paths, so it needs no Docker runtime. Left out by an
   * engine without tenant Rust scripts.
   */
  rust_enabled?: boolean;
  /** Next bounded catalog window, or null at the end. */
  next_offset?: number | null;
}

/**
 * Market filters (scans) and alert conditions over built-in, plugin and
 * owned scripts. The HTTP implementation is `PythonClient`; DEMO mode has
 * an offline implementation.
 */
export interface ScriptsClient {
  /**
   * Lists built-in and plugin scripts.
   * @param kind Optional role filter.
   * @return Catalog listing.
   */
  catalog(kind?: CatalogScript['kind']): Promise<CatalogList>;
  /**
   * Lists the caller's own scripts.
   * @param offset Nonnegative offset.
   * @return Owned latest versions and runtime availability.
   */
  list(offset?: number): Promise<PythonCatalog>;
  /**
   * Starts a scan of conditions combined with AND.
   * @param body Market, bounds and conditions.
   * @return Pending job.
   */
  screen(body: ScanInput): Promise<ScanJob>;
  /**
   * Reads scan progress and results.
   * @param id Job id.
   * @return Current job state.
   */
  scanStatus(id: string): Promise<ScanJob>;
  /**
   * Cancels a scan, keeping partial results.
   * @param id Job id.
   * @return Job state.
   */
  cancelScan(id: string): Promise<ScanJob>;
  /**
   * Lists alert jobs.
   * @return Owned alert jobs.
   */
  alerts(): Promise<AlertJob[]>;
  /**
   * Creates or replaces an alert job.
   * @param body Condition script, symbol, inputs and destinations.
   * @param id Job to replace, when editing.
   * @return Saved job.
   */
  saveAlert(body: AlertJobInput, id?: string): Promise<AlertJob>;
  /**
   * Deletes an alert job, keeping its log.
   * @param id Job id.
   * @return Resolves after removal.
   */
  deleteAlert(id: string): Promise<void>;
  /**
   * Lists the alert log: signals of kind `CUSTOM_ALERT`, newest first.
   * @param limit Maximum rows.
   * @return Alert signals.
   */
  alertLog(limit?: number): Promise<Signal[]>;
  /**
   * DEMO only: fires an alert job now, as if its condition held on the
   * latest bar, so the in-app pop-up and sound can be tried. Engines leave
   * it out.
   * @param id Job id.
   * @return The recorded alert signal.
   */
  fireDemoAlert?(id: string): Promise<Signal>;
}

/** Query for the instrument registry. */
export interface InstrumentQuery {
  /** Restrict to one venue. */
  venue?: Venue;
  /** Restrict to one market type. */
  marketType?: MarketType;
  /** Free-text search on symbol/base, e.g. `BTC`. */
  q?: string;
  /** Maximum results (the engine serves up to 5000; default 500). */
  limit?: number;
  /**
   * The user's own instrument ids (watchlists, recent picks), ranked first
   * among the matches; the engine reads the first 500.
   */
  prefer?: readonly string[];
}

/** Query for historical candles. */
export interface CandleQuery {
  /** Optional signal that cancels obsolete history reads and their body. */
  signal?: AbortSignal;
  /** Canonical instrument id. */
  instrumentId: string;
  /** Bar resolution. */
  timeframe: Timeframe;
  /** Inclusive start (UTC ms). */
  fromMs?: number;
  /** Exclusive end (UTC ms). */
  toMs?: number;
  /** Maximum number of bars (server caps apply). */
  limit?: number;
}

/** Query for the trading sessions of an exchange calendar. */
export interface SessionQuery {
  /** Exchange calendar (never `24x7`, which has no sessions). */
  calendar: ExchangeCalendarId;
  /** Inclusive start (UTC ms). */
  fromMs: number;
  /** Exclusive end (UTC ms); the engine serves windows up to ~400 days. */
  toMs: number;
}

/** Query for the signal history. */
export interface SignalQuery {
  /** Restrict to one strategy. */
  strategyId?: string;
  /** Restrict to signal kinds. */
  kinds?: readonly SignalKind[];
  /** Restrict to one instrument. */
  instrumentId?: string;
  /** Inclusive lower bound on bar close (UTC ms). */
  fromMs?: number;
  /** Exclusive upper bound on bar close (UTC ms). */
  toMs?: number;
  /** Maximum rows. */
  limit?: number;
}

/** The pre-market block of an extended-hours quote. */
export interface ExtendedHoursPreMarket {
  /** Newest pre-market price. */
  price: number | null;
  /** Its timestamp text, e.g. `2026-12-15 21:19 UTC`. */
  as_of_utc: string | null;
  /** Change against the previous close, in percent. */
  change_vs_previous_close_pct: number | null;
  /** The previous close the change compares against. */
  reference_close: number | null;
}

/** The regular-session block of an extended-hours quote. */
export interface ExtendedHoursRegular {
  /** Live last during the session, the daily close afterwards. */
  price: number | null;
  /** Its timestamp text, null before the first regular print. */
  as_of_utc: string | null;
  /** Change against the previous close, in percent. */
  change_pct: number | null;
}

/** The post-market block of an extended-hours quote. */
export interface ExtendedHoursPostMarket {
  /** Newest post-market price. */
  price: number | null;
  /** Its timestamp text, e.g. `2026-12-15 21:19 UTC`. */
  as_of_utc: string | null;
  /** Change against the regular close, in percent. */
  change_vs_regular_close_pct: number | null;
}

/**
 * Pre-market, regular and post-market prices of one US symbol
 * (`GET /v1/quotes/extended-hours`).
 */
export interface ExtendedHoursQuote {
  /** Upper-case symbol. */
  symbol: string;
  /** Always `USD`. */
  currency: string;
  /** Always null: the stock snapshot names no listing exchange. */
  exchange: unknown;
  /** `PRE`, `REGULAR`, `POST` or `CLOSED`. */
  market_state: 'PRE' | 'REGULAR' | 'POST' | 'CLOSED';
  /** Previous session close, null when unknown. */
  previous_close: number | null;
  /** Pre-market block, null when that session has no print yet. */
  pre_market: ExtendedHoursPreMarket | null;
  /** Regular-session block, null without a regular price. */
  regular: ExtendedHoursRegular | null;
  /** Post-market block, null when that session has no print yet. */
  post_market: ExtendedHoursPostMarket | null;
  /** Always `alpaca`. */
  source: string;
}

/** The news category of the licensed feed: `crypto`, `stocks` or `all`. */
export type NewsCategory = 'crypto' | 'stocks' | 'all';

/** Query for the licensed news feed (`GET /v1/news`). */
export interface NewsQuery {
  /** Ticker filter; absent for the category feed. */
  symbol?: string;
  /** Category of the feed; the engine defaults to `stocks`. */
  category?: NewsCategory;
  /** Articles to return, 1 to 50; the engine defaults to 10. */
  limit?: number;
}

/** One licensed news article (`NewsItem` of `GET /v1/news`). */
export interface NewsItem {
  /** Headline as published. */
  title: string;
  /** Canonical article link. */
  url: string;
  /** Publication timestamp text from the provider. */
  published: string;
  /** Cleaned description, at most 300 characters. */
  summary: string;
  /** Publisher name. */
  source: string;
}

/**
 * The licensed news feed for one symbol or category
 * (`NewsSummary` of `GET /v1/news`). A spent Marketaux budget or a
 * failing provider degrades to the `note` instead of failing.
 */
export interface NewsSummary {
  /** Requested ticker, or null for a category feed. */
  symbol: string | null;
  /** Requested category. */
  category: NewsCategory;
  /** Articles returned. */
  count: number;
  /** Articles in the provider's order. */
  items: NewsItem[];
  /** Always `marketaux`. */
  provider: string;
  /** Response time, ISO 8601 UTC. */
  timestamp: string;
  /** Why the feed is stale or unavailable, else null. */
  note: string | null;
}

/** One article behind the sentiment verdict (`SentimentArticle`). */
export interface SentimentArticle {
  /** Headline, at most 120 characters. */
  title: string;
  /** Canonical article link. */
  url: string;
  /** `bullish`, `bearish` or `neutral`. */
  sentiment: 'bullish' | 'bearish' | 'neutral';
  /** Publisher name. */
  source: string;
  /** Publication timestamp text from the provider. */
  published: string;
}

/**
 * The news-driven sentiment verdict for one symbol
 * (`SentimentReport` of `GET /v1/news/sentiment`).
 */
export interface SentimentReport {
  /** Upper-case ticker that was analyzed. */
  symbol: string;
  /** Mean article score in [-1, 1], rounded to three decimals. */
  sentiment_score: number;
  /** Verdict for the score, e.g. `Strongly Bullish`. */
  sentiment_label: string;
  /** Articles scored. */
  posts_analyzed: number;
  /** Articles scoring above 0.05. */
  bullish_count: number;
  /** Articles scoring below -0.05. */
  bearish_count: number;
  /** Articles within [-0.05, 0.05]. */
  neutral_count: number;
  /** First five articles with their own sentiment. */
  top_posts: SentimentArticle[];
  /** Provider attribution labels. */
  sources: string[];
  /** Always `marketaux`. */
  provider: string;
  /** Response time, ISO 8601 UTC. */
  timestamp: string;
  /** Why the feed is stale or unavailable, else null. */
  note: string | null;
}

/** Read-only public market data and backend indicator outputs. */
export interface MarketDataClient {
  /**
   * Lists venues with negotiated capabilities and live feed health.
   * @return Venue status list.
   */
  listVenues(): Promise<VenueStatusList>;
  /**
   * Searches the instrument registry.
   * @param query Filters.
   * @return Matching instruments.
   */
  listInstruments(query: InstrumentQuery): Promise<InstrumentList>;
  /**
   * Fetches historical candles with provenance and gaps.
   * @param query Series and range.
   * @return Candle batch.
   */
  getCandles(query: CandleQuery): Promise<CandleBatch>;
  /**
   * Fetches the latest market snapshot.
   * @param instrumentId Canonical instrument id.
   * @return Snapshot (stale flag set when old).
   */
  getSnapshot(instrumentId: string): Promise<MarketSnapshot>;
  /**
   * Fetches the snapshots of up to 50 instruments in one request
   * (`GET /v1/market/snapshots`). Optional: without it callers fetch one
   * snapshot at a time.
   * @param instrumentIds Canonical instrument ids (at most 50).
   * @return Snapshots in request order and the instruments without one.
   */
  getSnapshots?(instrumentIds: readonly string[]): Promise<MarketSnapshotList>;
  /**
   * Fetches the pre-market, regular-session and post-market prices of one
   * US symbol (`GET /v1/quotes/extended-hours`). Optional: without it the
   * terminal shows no extended-hours indicator, and an engine without the
   * US market reads answers 503 `VENUE_UNAVAILABLE`.
   * @param symbol US ticker such as `AAPL`.
   * @return The session prices with the derived market state.
   */
  getExtendedHours?(symbol: string): Promise<ExtendedHoursQuote>;
  /**
   * Loads the licensed news feed for a symbol or category
   * (`GET /v1/news`). Optional: without it the terminal shows no news
   * widget. An engine without a Marketaux token answers 503
   * `VENUE_UNAVAILABLE`; a spent daily budget or a failing provider
   * degrades to the report's `note`.
   * @param query Ticker, category and article limit; all optional.
   * @return The feed with its articles and freshness note.
   */
  getNews?(query?: NewsQuery): Promise<NewsSummary>;
  /**
   * Builds the news-driven sentiment verdict for one symbol
   * (`GET /v1/news/sentiment`). Optional: without it the news widget
   * shows the feed only.
   * @param symbol Ticker to analyze, at most 16 ticker-shaped characters.
   * @param category Category of the feed; the engine defaults to `all`.
   * @return Mean score, verdict label, counts and top articles.
   */
  getSentiment?(
    symbol: string,
    category?: NewsCategory
  ): Promise<SentimentReport>;
  /**
   * Fetches the reconciled order book.
   * @param instrumentId Canonical instrument id.
   * @param depth Levels per side.
   * @return Order book.
   */
  getOrderBook(instrumentId: string, depth?: number): Promise<OrderBook>;
  /**
   * Lists the trading sessions of an exchange calendar overlapping a window
   * (`GET /v1/calendars/{calendar_id}/sessions`). Optional: without it the
   * terminal uses the regular weekday hours of the calendar.
   * @param query Calendar and window.
   * @return Session list.
   */
  getSessions?(query: SessionQuery): Promise<SessionList>;
}

/**
 * The user's named watchlists, saved by the market engine per tenant and
 * user (`/v1/watchlists`). Every method rejects with an `ApiError`-shaped
 * error for a refusal: 404 for an unknown list, 409 for a stale revision,
 * 422 for a broken rule.
 */
export interface WatchlistsClient {
  /**
   * Lists the user's watchlists.
   * @return Lists, oldest first.
   */
  list(): Promise<WatchlistList>;
  /**
   * Creates a watchlist.
   * @param input Name and optional sections.
   * @return The new list at revision 1.
   */
  create(input: WatchlistInput): Promise<Watchlist>;
  /**
   * Reads one watchlist.
   * @param watchlistId List id.
   * @return The list.
   */
  get(watchlistId: string): Promise<Watchlist>;
  /**
   * Renames a list and, with `sections`, replaces its sections.
   * @param watchlistId List id.
   * @param input New name, sections and the revision they were made from.
   * @return The list at the next revision.
   */
  replace(watchlistId: string, input: WatchlistInput): Promise<Watchlist>;
  /**
   * Deletes a watchlist.
   * @param watchlistId List id.
   * @return Completion.
   */
  remove(watchlistId: string): Promise<void>;
  /**
   * Appends an instrument to a section (default the last one); one the
   * list already holds changes nothing.
   * @param watchlistId List id.
   * @param item Instrument and optional section.
   * @return The list.
   */
  addItem(watchlistId: string, item: WatchlistItemInput): Promise<Watchlist>;
  /**
   * Removes an instrument; one the list does not hold changes nothing.
   * @param watchlistId List id.
   * @param instrumentId Instrument to remove.
   * @return The list.
   */
  removeItem(watchlistId: string, instrumentId: string): Promise<Watchlist>;
}

/**
 * The screener (`/v1/screens`, `/v1/screener/*`, `/v1/screener-setups`):
 * background screens of a watchlist, a venue's preset list or a venue,
 * the preset lists, what a script offers a value column, and the user's
 * saved setups. Every method rejects with an `ApiError`-shaped error for a
 * refusal: 404 for an unknown screen, setup, watchlist or preset, 409 for
 * a running or stale one, 422 for a broken rule.
 */
export interface ScreenerClient {
  /**
   * Starts a screen.
   * @param input Universe, value columns, filters and bounds.
   * @return The pending job.
   */
  run(input: ScreenInput): Promise<ScreenJob>;
  /**
   * Reads a screen's progress and rows.
   * @param jobId Screen job id.
   * @return The job.
   */
  status(jobId: string): Promise<ScreenJob>;
  /**
   * Cancels a screen, keeping the rows found so far.
   * @param jobId Screen job id.
   * @return The cancelled or finished job.
   */
  cancel(jobId: string): Promise<ScreenJob>;
  /**
   * Evaluates a finished screen's unavailable and failed instruments again.
   * @param jobId Screen job id.
   * @return The running job, or the job unchanged when nothing failed.
   */
  retry(jobId: string): Promise<ScreenJob>;
  /**
   * Lists the preset instrument lists of the enabled venues.
   * @return Presets.
   */
  presets(): Promise<ScreenPresetList>;
  /**
   * Describes what a script offers a value column.
   * @param scriptId Catalog id or own script slug.
   * @param version Own script version; latest when omitted.
   * @return Inputs, plots, Pine Screener plots and alert conditions.
   */
  outputs(scriptId: string, version?: number): Promise<ScreenSourceOutputs>;
  /**
   * Lists the user's saved setups.
   * @return Setups, oldest first.
   */
  listSetups(): Promise<ScreenerSetupList>;
  /**
   * Saves a new setup.
   * @param input Name, screen and view.
   * @return The setup at revision 1.
   */
  createSetup(input: ScreenerSetupInput): Promise<ScreenerSetup>;
  /**
   * Reads one saved setup.
   * @param setupId Setup id.
   * @return The setup.
   */
  getSetup(setupId: string): Promise<ScreenerSetup>;
  /**
   * Replaces a saved setup.
   * @param setupId Setup id.
   * @param input New name, screen and view, and the revision they were
   *     made from.
   * @return The setup at the next revision.
   */
  replaceSetup(
    setupId: string,
    input: ScreenerSetupInput
  ): Promise<ScreenerSetup>;
  /**
   * Deletes a saved setup.
   * @param setupId Setup id.
   * @return Completion.
   */
  removeSetup(setupId: string): Promise<void>;
}

/** Where a Strategy script comes from. */
export type StrategyOrigin = 'builtin' | 'plugin' | 'tenant';

/** The language a Strategy script is written in. */
export type StrategyScriptLanguage = 'python' | 'pine' | 'rust';

/** A Strategy script that can be backtested and activated. */
export interface StrategyScript {
  /** `builtin:<id>`, `plugin:<entry>:<id>` or an owned script slug. */
  script_id: string;
  /** Built-in, installed plugin or owned (tenant) script. */
  origin: StrategyOrigin;
  /** Display title. */
  title: string;
  /** Catalog description; empty for owned scripts. */
  description: string;
  /** Owned script version, 0 for catalog scripts. */
  version: number;
  /**
   * The language the script is written in; the Terminal gates owned runs
   * by it. Left out by a provider that does not report languages.
   */
  language?: StrategyScriptLanguage;
  /**
   * Declared inputs in display order; owned scripts expose their saved
   * defaults with no bounds.
   */
  inputs: CatalogScript['inputs'];
  /** Whether the source can be read (built-ins and owned scripts). */
  source_available: boolean;
  /** False when the operator disabled a catalog script. */
  enabled: boolean;
}

/** Strategy scripts available to the tenant. */
export interface StrategyScriptList {
  /** Built-in and plugin strategies first, then owned ones. */
  scripts: StrategyScript[];
  /** Whether owned (tenant) source can execute (isolated runner). */
  runtime_enabled: boolean;
  /**
   * Whether the operator enabled the Rust script sandbox; Rust source runs
   * through the Wasm paths, so it needs no Docker runtime. Left out by an
   * engine without tenant Rust scripts.
   */
  rust_enabled?: boolean;
}

/** The capital and cost knobs of a walk-forward validation. */
export interface WalkForwardSettings {
  /** Starting simulated cash, in quote units. */
  initial_capital?: number;
  /** Commission, percent of value per side. */
  commission_pct?: number;
  /** Slippage, percent of price per side. */
  slippage_pct?: number;
}

/** One walk-forward validation of a single strategy. */
export interface WalkForwardRequest {
  /** Canonical venue:market:symbol identifier. */
  instrument_id: string;
  /** Bar resolution such as `1d`. */
  timeframe: string;
  /** Maximum closed bars, two through five thousand. */
  limit?: number;
  /** Optional inclusive UTC epoch millisecond lower boundary. */
  from_ms?: number;
  /** Optional exclusive UTC epoch millisecond upper boundary. */
  to_ms?: number;
  /** The strategy to validate. */
  script_id: string;
  /** Fold count, two through ten. */
  n_splits?: number;
  /** The train share of each fold, 0.5 through 0.9. */
  train_ratio?: number;
  /** Input overrides for the strategy. */
  inputs?: Record<string, unknown>;
  /** Capital and cost knobs. */
  settings?: WalkForwardSettings;
}

/**
 * One fold's train and test windows and their robustness score (the
 * engine's `FoldResult`).
 */
export interface WalkForwardFold {
  /** 1-based fold number. */
  fold: number;
  /** First train bar start, epoch ms. */
  train_from_ms: number;
  /** Last train bar start, epoch ms. */
  train_to_ms: number;
  /** Train window bar count. */
  train_candles: number;
  /** Train window total return, percent. */
  train_return_pct: number;
  /** Train window trade count. */
  train_trades: number;
  /** Train window per-trade Sharpe. */
  train_sharpe: number;
  /** First test bar start, epoch ms. */
  test_from_ms: number;
  /** Last test bar start, epoch ms. */
  test_to_ms: number;
  /** Test window bar count. */
  test_candles: number;
  /** Test window total return, percent. */
  test_return_pct: number;
  /** Test window trade count. */
  test_trades: number;
  /** Test window per-trade Sharpe. */
  test_sharpe: number;
  /** The score, null when insufficient data. */
  fold_robustness_score: number | null;
  /** True when the test window could not warm up. */
  insufficient_data: boolean;
}

/** A strategy's walk-forward validation. */
export interface WalkForwardResponse {
  /** The validated instrument. */
  instrument_id: string;
  /** The validated strategy. */
  script_id: string;
  /** The bar resolution. */
  timeframe: string;
  /** Bars of the full history. */
  total_candles: number;
  /** The fold count. */
  n_splits: number;
  /** The train share. */
  train_ratio: number;
  /** The history's first bar start, epoch ms. */
  from_ms: number;
  /** The history's last bar start, epoch ms. */
  to_ms: number;
  /** Mean train return over scored folds. */
  avg_train_return_pct: number;
  /** Mean test return over scored folds. */
  avg_test_return_pct: number;
  /** Mean fold robustness score. */
  robustness_score: number;
  /** Folds that were scored. */
  scored_folds: number;
  /** Folds excluded for lack of warmup. */
  insufficient_data_folds: number;
  /** The robustness verdict band. */
  verdict: string;
  /** What the score measures. */
  caveat: string;
  /** Out-of-sample trade count across folds. */
  oos_total_trades: number;
  /** Out-of-sample win rate. */
  oos_win_rate_pct: number;
  /** Out-of-sample per-trade Sharpe. */
  oos_sharpe_ratio: number;
  /** Out-of-sample max drawdown, percent. */
  oos_max_drawdown_pct: number;
  /** Out-of-sample compounded return, percent. */
  oos_total_return_pct: number;
  /** The period's buy-and-hold return. */
  buy_and_hold_return_pct: number;
  /** The starting cash. */
  initial_capital: number;
  /** The per-side commission, percent. */
  commission_pct: number;
  /** The per-side slippage, percent. */
  slippage_pct: number;
  /** The per-fold results. */
  folds: WalkForwardFold[];
}

/**
 * Authenticated Python strategy backtests, live activations, signal history
 * and notification subscriptions. Activations never enable automatic live
 * trading: AUTO_LIVE is refused with `TRADE_MODE_DISABLED`.
 */
export interface StrategyClient {
  /**
   * Lists built-in, plugin and owned Strategy scripts.
   * @return Strategies with their declared inputs.
   */
  listStrategyScripts(): Promise<StrategyScriptList>;
  /**
   * Reads the public source of a built-in or owned strategy.
   * @param scriptId Strategy id.
   * @return Python source text.
   */
  getStrategySource(scriptId: string): Promise<string>;
  /**
   * Copies a strategy's source into a new owned script.
   * @param scriptId Strategy to copy.
   * @param newId New owned script slug.
   * @return The saved owned version 1.
   */
  copyStrategy(scriptId: string, newId: string): Promise<ScriptVersion>;
  /**
   * Backtests a strategy on closed bars (`POST /v1/scripts/{id}/run`).
   * @param scriptId Strategy id.
   * @param request Instrument, timeframe, bars, inputs and costs.
   * @return Fills, orders, trades, equity and metrics.
   */
  backtestStrategy(scriptId: string, request: ScriptRun): Promise<ScriptResult>;
  /**
   * Validates a strategy out-of-sample across walk-forward folds (`POST
   * /v1/backtests/walk-forward`): the engine splits the history into
   * folds, runs the strategy in-sample and out-of-sample on each and
   * scores how well the test window held up against the train window.
   * @param request Instrument, timeframe, bars, strategy, fold count,
   *     train share, inputs and the capital and cost knobs.
   * @return The fold results, the robustness score and the verdict.
   */
  walkForward(request: WalkForwardRequest): Promise<WalkForwardResponse>;
  /**
   * Lists the tenant's persisted backtest runs, newest first.
   * @return History rows with their Summary.
   */
  listBacktestRuns(): Promise<BacktestRunList>;
  /**
   * Reads one persisted run with its settings, inputs and report.
   * @param runId Run id.
   * @return The stored run.
   */
  getBacktestRun(runId: string): Promise<BacktestRun>;
  /**
   * Deletes one persisted run.
   * @param runId Run id.
   * @return Completion after deletion.
   */
  deleteBacktestRun(runId: string): Promise<void>;
  /**
   * Lists the tenant's strategy activations.
   * @return Activations, newest first.
   */
  listActivations(): Promise<StrategyActivationList>;
  /**
   * Activates a strategy on future closed bars.
   * @param request Strategy, instruments, timeframe, inputs, mode, channels.
   * @return The ACTIVE activation.
   */
  createActivation(
    request: StrategyActivationInput
  ): Promise<StrategyActivation>;
  /**
   * Pauses an activation.
   * @param activationId Activation id.
   * @return The PAUSED activation.
   */
  pauseActivation(activationId: string): Promise<StrategyActivation>;
  /**
   * Resumes an activation from the next closed bar.
   * @param activationId Activation id.
   * @return The ACTIVE activation.
   */
  resumeActivation(activationId: string): Promise<StrategyActivation>;
  /**
   * Deletes an activation; its signals stay in the history.
   * @param activationId Activation id.
   * @return Completion after deletion.
   */
  deleteActivation(activationId: string): Promise<void>;
  /**
   * Lists signal history.
   * @param query Filters.
   * @return Signals, newest first.
   */
  listSignals(query: SignalQuery): Promise<SignalList>;
  /**
   * Lists the caller's notification subscriptions and the channels the
   * server can deliver to.
   * @return Subscriptions.
   */
  listAlertSubscriptions(): Promise<AlertSubscriptionList>;
  /**
   * Creates or replaces one notification subscription.
   * @param subscription Subscription (its id is the key).
   * @return Stored subscription.
   */
  putAlertSubscription(
    subscription: AlertSubscription
  ): Promise<AlertSubscription>;
  /**
   * Removes an owned notification destination.
   * @param subscriptionId Public subscription id.
   * @return Completion after deletion.
   */
  deleteAlertSubscription(subscriptionId: string): Promise<void>;
  /**
   * Queues a notification-only test, without producing a trading signal.
   * @param subscriptionId Enabled destination id.
   * @return Durable delivery status for polling.
   */
  testAlertSubscription(subscriptionId: string): Promise<AlertDelivery>;
  /**
   * Reads tenant-scoped provider delivery progress.
   * @param deliveryId Opaque durable delivery id.
   * @return Redacted delivery metadata; acceptance does not imply receipt.
   */
  getAlertDelivery(deliveryId: string): Promise<AlertDelivery>;
}

/** Authenticated execution trust boundary: accounts, orders, risk. */
export interface ExecutionClient {
  /**
   * Lists connected accounts for the tenant.
   * @return Account summaries.
   */
  listAccounts(): Promise<AccountList>;
  /**
   * Fetches one account summary.
   * @param accountId Account id.
   * @return Summary with positions and open orders.
   */
  getAccountSummary(accountId: string): Promise<AccountSummary>;
  /**
   * Arms manual LIVE orders on a verified account until a server-chosen
   * time (`POST /v1/accounts/{id}/live-consent`). The execution engine
   * verifies the step-up code exactly like deployment AUTO_LIVE consent.
   * @param accountId Account id.
   * @param request Step-up code, risk acknowledgement and lifetime.
   * @return Summary whose `live_armed_until_ms` is the arming end.
   */
  grantAccountLiveConsent(
    accountId: string,
    request: AccountLiveConsentRequest
  ): Promise<AccountSummary>;
  /**
   * Disarms LIVE on an account (`DELETE /v1/accounts/{id}/live-consent`).
   * @param accountId Account id.
   * @return Summary with `live_armed_until_ms` null.
   */
  revokeAccountLiveConsent(accountId: string): Promise<AccountSummary>;
  /**
   * Previews an order: rounding, fees, margin and the full risk verdict.
   * @param request Draft intent.
   * @return Preview including a short-lived preview token.
   */
  previewOrder(request: OrderIntentRequest): Promise<OrderPreview>;
  /**
   * Submits an order intent. Repeating the idempotency key replays the
   * original response instead of creating a second order.
   * @param request Intent confirmed by the user (with preview token).
   * @param idempotencyKey Client-generated unique key per user action.
   * @return Intent, risk decision and resulting orders.
   */
  submitIntent(
    request: OrderIntentRequest,
    idempotencyKey: string
  ): Promise<SubmitIntentResponse>;
  /**
   * Lists orders.
   * @param accountId Optional account filter.
   * @param states Optional state filter.
   * @return Orders.
   */
  listOrders(
    accountId?: string,
    states?: readonly OrderState[]
  ): Promise<OrderList>;
  /**
   * Requests cancellation; the final state comes from the venue.
   * @param orderId Order id.
   * @return Order in CANCEL_PENDING or its terminal state.
   */
  cancelOrder(orderId: string): Promise<Order>;
  /**
   * Requests an amendment after server-side re-validation.
   * @param orderId Order id.
   * @param request New price/quantity and expected version.
   * @return Updated order.
   */
  amendOrder(orderId: string, request: AmendRequest): Promise<Order>;
  /**
   * Lists positions.
   * @param accountId Optional account filter.
   * @return Positions.
   */
  listPositions(accountId?: string): Promise<PositionList>;
  /**
   * Lists fills.
   * @param accountId Optional account filter.
   * @return Fills, newest first.
   */
  listFills(accountId?: string): Promise<FillList>;
  /**
   * Previews a reduce-only close of a position.
   * @param positionId Position id.
   * @param request Fraction and order type.
   * @return Preview with token.
   */
  closePositionPreview(
    positionId: string,
    request: ClosePositionRequest
  ): Promise<OrderPreview>;
  /**
   * Closes (part of) a position with a reduce-only order.
   * @param positionId Position id.
   * @param request Fraction, order type and preview token.
   * @param idempotencyKey Unique key per user action.
   * @return Submission result.
   */
  closePosition(
    positionId: string,
    request: ClosePositionRequest,
    idempotencyKey: string
  ): Promise<SubmitIntentResponse>;
  /**
   * Lists kill-switch states.
   * @return Kill switches.
   */
  getKillSwitches(): Promise<KillSwitchList>;
  /**
   * Engages or releases a kill switch.
   * @param request Scope and options.
   * @return New state.
   */
  setKillSwitch(request: KillSwitchRequest): Promise<KillSwitchState>;
  /**
   * Lists audit events with chain verification.
   * @param accountId Optional account filter.
   * @param limit Maximum rows.
   * @return Audit events.
   */
  listAuditEvents(accountId?: string, limit?: number): Promise<AuditEventList>;
  /**
   * Lists strategy deployments.
   * @return Deployments.
   */
  listDeployments(): Promise<DeploymentList>;
  /**
   * Creates a deployment (AUTO_LIVE starts in PENDING_CONSENT).
   * @param request Strategy version, account, limits and sizing.
   * @return Deployment.
   */
  createDeployment(request: DeploymentRequest): Promise<Deployment>;
  /**
   * Disables a deployment.
   * @param deploymentId Deployment id.
   * @return Updated deployment.
   */
  disableDeployment(deploymentId: string): Promise<Deployment>;
}

/** Connection status of a stream client. */
export type StreamStatus = 'CONNECTING' | 'OPEN' | 'RECONNECTING' | 'CLOSED';

/** Handler for stream envelopes. */
export type StreamHandler = (envelope: StreamEnvelope) => void;

/**
 * Resumable WebSocket stream. Implementations resubscribe after reconnects
 * with `last_sequence` and surface `snapshot_required` to handlers so they
 * refetch REST snapshots.
 */
export interface StreamClient {
  /**
   * Subscribes to channels.
   * @param channels Channel specs.
   * @param handler Receives envelopes for these channels.
   * @return Unsubscribe function.
   */
  subscribe(
    channels: readonly ChannelSpec[],
    handler: StreamHandler
  ): () => void;
  /**
   * Observes connection status.
   * @param handler Receives status changes.
   * @return Unsubscribe function.
   */
  onStatus(handler: (status: StreamStatus) => void): () => void;
  /** Closes the connection and stops reconnecting. */
  close(): void;
}

/** Script role names of the engine catalog. */
export type CatalogKind = CatalogScript['kind'];

/**
 * Receives one completed study before the rest of its batch finishes.
 * @param entry Independent validated result or study error.
 * @param index Zero-based position in the original batch request.
 */
export type StudyProgress = (entry: ScriptBatchEntry, index: number) => void;

/**
 * Chart studies: the engine's built-in and plugin script catalog and
 * batched script runs (`/v1/scripts/catalog`, `/v1/scripts/run-batch`).
 */
export interface StudyClient {
  /**
   * Lists the built-in and installed plugin scripts.
   * @param kind Optional role filter, such as `indicator`.
   * @return Scripts in catalog order (without source) and skipped plugins.
   */
  catalog(kind?: CatalogKind): Promise<CatalogList>;
  /**
   * Reads one catalog script with its public source, when it has one.
   * @param scriptId Catalog id such as `builtin:ema`.
   * @return The script; protected plugin source is null.
   */
  catalogScript(scriptId: string): Promise<CatalogScript>;
  /**
   * Runs several studies over one fetch of the same chart candles.
   * @param body Shared candle range plus one entry per study.
   * @param onResult Optional completion callback; HTTP clients use NDJSON
   *     when present. Clients without streaming may return all entries at EOF.
   * @return One result or error per study, in request order.
   */
  runBatch(
    body: ScriptBatchRun,
    onResult?: StudyProgress
  ): Promise<ScriptBatchResult>;
}

/**
 * Multi-instrument backtests and instrument groups: launch one script
 * over many instruments as a background job, poll its progress and
 * outcomes, and resolve the preset/user groups a selection expands
 * through.
 */
export interface MultiClient {
  /**
   * Lists the group catalogue (`GET /v1/instrument-groups`).
   * @return The presets and the caller's user groups.
   */
  listInstrumentGroups(): Promise<InstrumentGroupList>;
  /**
   * Resolves one preset or user group (`GET
   * /v1/instrument-groups/{group_id}/instruments`).
   * @param groupId Preset or user-group id.
   * @param topN Optional top-N membership cap.
   * @return The resolved members with their stamp and rule snapshot.
   */
  resolveGroup(groupId: string, topN?: number): Promise<ResolvedGroup>;
  /**
   * Launches one script over the selection as a background job (`POST
   * /v1/backtests/multi`, answered 202).
   * @param request Script, window, selection and simulation settings.
   * @return The pending multi-run to poll.
   */
  launchMultiRun(request: MultiRunRequest): Promise<MultiRunLaunch>;
  /**
   * Reads one multi-run with its outcomes and aggregate report (`GET
   * /v1/backtests/multi/{run_id}`).
   * @param runId Multi-run id.
   * @return The stored run.
   * @throws ApiError 404 for an unknown multi-run.
   */
  multiRunStatus(runId: string): Promise<MultiRun>;
  /**
   * Cancels a multi-run, abandoning the instruments still working
   * (`POST /v1/backtests/multi/{run_id}/cancel`).
   * @param runId Multi-run id.
   * @return The cancelled or already finished run.
   * @throws ApiError 404 for an unknown multi-run.
   */
  cancelMultiRun(runId: string): Promise<MultiRun>;
  /**
   * Lists the tenant's multi-runs, newest first (`GET
   * /v1/backtests/multi`).
   * @return The history list.
   */
  listMultiRuns(): Promise<MultiRunList>;
  /**
   * Deletes one multi-run (`DELETE /v1/backtests/multi/{run_id}`).
   * @param runId Multi-run id.
   * @return Completion after deletion.
   * @throws ApiError 404 for an unknown multi-run.
   */
  deleteMultiRun(runId: string): Promise<void>;
}

/**
 * The local agent CLI backends the desktop bridge can run. The names
 * match the executables the bridge looks up on `PATH`.
 */
export type AgentBackend = 'claude' | 'codex' | 'hermes';

/**
 * The Hermes profile selection: the profile name the bridge passes to
 * the CLI's global `-p` flag, or null to apply the CLI's own default
 * profile.
 */
export interface AgentHermesProfile {
  /**
   * Hermes profile name following the CLI's own rule
   * (`^[a-z0-9][a-z0-9_-]{0,63}$`); null applies the default profile.
   */
  profile: string | null;
}

/**
 * Why the agent status cannot be read. The bridge is desktop-local
 * (Tauri IPC), so absence stays honest: `desktop-required` means the
 * page runs outside the Joseph desktop app and no bridge exists;
 * `bridge-off` means the desktop app is connected but the agent bridge
 * is not enabled; `bridge-disabled` means the desktop app is connected
 * but the status surface cannot be read from the Terminal window.
 */
export type AgentUnavailableReason =
  'desktop-required' | 'bridge-off' | 'bridge-disabled';

/**
 * The read-only agent backend status. A status is either ready with
 * its backend selection or unavailable with the honest reason; the
 * two are never mixed, so a missing backend can never be mistaken for
 * a live one.
 */
export type AgentStatus =
  | {
      /** The bridge answered with a live backend selection. */
      state: 'ready';
      /** The CLI the bridge runs. */
      backend: AgentBackend;
      /** The Hermes profile selection; null unless the backend is `hermes`. */
      profile: AgentHermesProfile | null;
      /** When the status was read, UTC epoch milliseconds. */
      checked_at_ms: number;
    }
  | {
      /** The status cannot be read here; `reason` says why, honestly. */
      state: 'unavailable';
      /** Why the status is unavailable. */
      reason: AgentUnavailableReason;
      /** The source's own explanation (for example a DEMO refusal). */
      detail: string | null;
      /** When the read was attempted, UTC epoch milliseconds. */
      checked_at_ms: number;
    };

/**
 * Read-only access to the local agent bridge's status. The bridge is
 * desktop-local; a hosted web terminal has none, and the Terminal
 * window may not call the bridge's agent commands (they belong to the
 * desktop settings panel).
 */
export interface AgentStatusClient {
  /**
   * Reads the agent backend status. Optional: without it (or when the
   * source refuses the read) the agent panel shows the honest
   * unavailable state instead of a fabricated status.
   * @return The status; rejects when the source refuses the read.
   */
  readAgentStatus?(): Promise<AgentStatus>;
}

/**
 * The phase of a chat session's turn loop: prompts run one at a time,
 * and a prompt sent while a turn runs joins the queue instead.
 */
export type AgentChatPhase = 'idle' | 'running';

/**
 * A snapshot of one chat session (`agent_session_state`). The desktop
 * shell hosts the chat; the Terminal window reads its state through the
 * session commands.
 */
export interface AgentChatState {
  /** The session name: `joseph-` followed by the panel thread id. */
  name: string;
  /** Whether a turn is running. */
  phase: AgentChatPhase;
  /** How many prompts wait behind the running turn. */
  queued: number;
  /** The CLI's session id of the latest turn that reported one. */
  cli_session_id: string | null;
  /** How many turns the chat has run, whether they succeeded or failed. */
  turns: number;
  /** The folder every turn of the chat runs in. */
  workdir: string;
}

/** Token counts of one turn, normalized across backends. */
export interface AgentTokenUsage {
  /** The prompt tokens, when reported. */
  input: number | null;
  /** The completion tokens, when reported. */
  output: number | null;
  /** The total, when the CLI reports it. */
  total: number | null;
  /** The cached prompt tokens read. */
  cache_read: number | null;
  /** The cached prompt tokens written. */
  cache_write: number | null;
}

/**
 * The terminal `result` record of one turn, normalized across
 * backends.
 */
export interface AgentTurnResult {
  /** The CLI's session id, when reported. */
  session_id: string | null;
  /** The exit code the CLI reports for the turn, when reported. */
  exit_code: number | null;
  /** The final answer text, when reported. */
  text: string | null;
  /** The token counts, when reported. */
  tokens: AgentTokenUsage | null;
  /** The turn's duration in milliseconds, when reported. */
  duration_ms: number | null;
  /** Why the turn failed; null on success. */
  error: string | null;
  /** The number of agentic turns the run took, when reported. */
  num_turns: number | null;
  /**
   * Whether the CLI re-attached after the viewer fell behind: its text
   * events stopped at the gap and `text` above is the whole reply.
   */
  replay_gap: boolean;
}

/**
 * One parsed agent event of a running turn, on the wire exactly as the
 * desktop shell serializes it: an externally tagged union (`Init`,
 * `TextDelta`, `ToolUse`, `ToolResult`, `Result`). Concatenating the
 * `TextDelta` chunks reproduces the answer byte for byte.
 */
export type AgentChatEvent =
  | {
      /** The session started: the model and the CLI's session id. */
      Init: {
        /** The model the CLI resolved, when reported. */
        model: string | null;
        /** The CLI's session id, when reported. */
        session_id: string | null;
      };
    }
  | {
      /** A chunk of the answer. */
      TextDelta: string;
    }
  | {
      /** The agent started a tool call. */
      ToolUse: {
        /** The tool's name. */
        name: string;
        /** The call id pairing the result with the call. */
        call_id: string | null;
        /** The call arguments, when the CLI reports them as an object. */
        input: Record<string, unknown> | null;
      };
    }
  | {
      /** The result of a tool call. */
      ToolResult: {
        /** The tool's name, when reported. */
        name: string | null;
        /** The call id pairing the result with its call. */
        call_id: string | null;
        /** The tool's output, capped by the CLI, when reported. */
        output: string | null;
        /** The tool's duration in milliseconds, when reported. */
        duration_ms: number | null;
        /** Whether the tool call failed. */
        is_error: boolean;
      };
    }
  | {
      /** The terminal `result` record of one turn. */
      Result: AgentTurnResult;
    };

/**
 * The outcome of one completed turn: the parsed events in stream
 * order, the terminal result record, and the runtime's honest facts
 * about how the turn ended (exit code, stderr, truncation, skipped
 * lines, a stop signal, or a failure before the session started).
 */
export interface AgentTurnOutcome {
  /** The normalized events, in stream order. */
  events: readonly AgentChatEvent[];
  /** The terminal `result` record, when the stream carried one. */
  result: AgentTurnResult | null;
  /** The process exit code, or null when a signal ended it. */
  exit_code: number | null;
  /**
   * Standard error, lossily decoded and capped: the CLI's diagnostics
   * (and Hermes's trailing `session_id:` line).
   */
  stderr: string;
  /** Whether stdout or stderr was cut at the size limit. */
  truncated: boolean;
  /**
   * How many non-empty stdout lines the adapter skipped (not JSON, or
   * lines whose events the slice does not normalize): protocol drift
   * stays visible instead of failing the turn.
   */
  ignored_events: number;
  /** Whether the user stopped the turn. */
  stopped: boolean;
  /**
   * The CLI's stderr text when the stream never started: no `init` and
   * no `result`, but diagnostics (a Hermes hard error for a
   * nonexistent profile, for example). Null otherwise.
   */
  pre_session_failure: string | null;
}

/**
 * What an `agent_session_send` call returned: the ran turn's outcome
 * (delivery is disjoint — every other completed turn arrives through
 * the event channel), or the prompt's 1-based place in the queue.
 */
export type AgentSendReceipt =
  | {
      /** The prompt's turn ran to completion on the calling thread. */
      receipt: 'ran';
      /** The turn's outcome. */
      outcome: AgentTurnOutcome;
    }
  | {
      /** The prompt joined the queue; its outcome arrives later. */
      receipt: 'queued';
      /** The prompt's 1-based place in the queue. */
      position: number;
    };

/**
 * One delivery from the chat's event channels: a parsed event of a
 * running turn, the outcome of a turn that drained from the queue
 * (drained turns do not stream deltas — their whole outcome arrives at
 * once), or why a queued turn could not run.
 */
export type AgentChatMessage =
  | {
      /** One parsed event of a running turn. */
      kind: 'event';
      /** The event. */
      event: AgentChatEvent;
    }
  | {
      /** The outcome of a turn that drained from the queue. */
      kind: 'turn-finished';
      /** The turn's outcome. */
      outcome: AgentTurnOutcome;
    }
  | {
      /** A queued turn could not run; the prompt keeps its queue place. */
      kind: 'turn-failed';
      /** The error the runtime reported. */
      error: string;
    };

/**
 * Access to the Joseph desktop app's agent chat sessions. Every method
 * is optional: without it (or when the source refuses the call) the
 * conversation panel shows the honest unavailable states instead of a
 * fabricated conversation.
 */
export interface AgentChatClient {
  /**
   * Starts the chat session `chatId` (starting an existing chat keeps
   * its continuity, queue and turn count).
   * @param chatId Chat id following the session-name rule.
   * @return The chat's state snapshot.
   */
  startChat?(chatId: string): Promise<AgentChatState>;
  /**
   * Sends `prompt` to the chat; the turn streams its events while it
   * runs and the call carries its outcome, or the prompt's queue place.
   * @param chatId Chat id.
   * @param prompt The prompt text.
   * @return The send receipt.
   */
  sendChat?(chatId: string, prompt: string): Promise<AgentSendReceipt>;
  /**
   * Stops the chat's running turn, best effort; queued prompts stay
   * queued.
   * @param chatId Chat id.
   * @return Whether a turn was running and was signalled.
   */
  stopChat?(chatId: string): Promise<boolean>;
  /**
   * Reads the chat's state snapshot.
   * @param chatId Chat id.
   * @return The state, or null when the chat was never started (or a
   *     settings change dropped it).
   */
  readChatState?(chatId: string): Promise<AgentChatState | null>;
  /**
   * Subscribes to the chat's event channels.
   * @param chatId Chat id; deliveries carry it for filtering.
   * @param handler Called with each message of the chat.
   * @return Disposer that unsubscribes.
   */
  subscribeChat?(
    chatId: string,
    handler: (message: AgentChatMessage) => void
  ): Promise<() => void>;
}

/**
 * The phase of an ACP-hosted chat: prompts run while the agent streams,
 * and a dangerous-command approval card pauses the turn (and the turn's
 * deadline) while it waits on the user.
 */
export type AgentAcpPhase = 'idle' | 'running' | 'awaiting_approval';

/**
 * One permission option the agent offered with a dangerous-command
 * approval request. The option ids are the protocol's stable vocabulary
 * (`allow_once`, `allow_session`, `allow_always`, `deny`, `deny_always`);
 * the kind is the protocol's hint about the option's nature.
 */
export interface AgentAcpPermissionOption {
  /** The option id the decision carries back. */
  option_id: string;
  /** The protocol's hint (`allow_once`, `allow_always`, `reject_once`, `reject_always`). */
  kind: string;
  /** The human-readable label the agent wrote for the panel. */
  name: string;
}

/**
 * One dangerous-command approval ask, exactly as the desktop host
 * serializes it (`joseph-desktop://agent-permission-request`). The
 * command is the full text the agent wants to run — never truncated —
 * and the option set is the request's own: an answer must carry one of
 * the offered option ids.
 */
export interface AgentAcpPermissionRequest {
  /** The JSON-RPC id of the request; the decision echoes it. */
  request_id: number;
  /** The ACP session the request arrived for. */
  session_id: string;
  /** The agent's tool-call id of the ask. */
  tool_call_id: string;
  /** The tool kind (`execute`, `edit`, …), when reported. */
  kind: string | null;
  /** The agent's title for the ask, when reported. */
  title: string | null;
  /** The full command the agent wants to run, when the ask carries one. */
  command: string | null;
  /** The agent's description of the action, when reported. */
  description: string | null;
  /**
   * The raw input the agent attached (Hermes: `{command, description}`
   * for commands, `{tool, arguments}` for file edits). Hermes's asks are
   * always plain objects; anything else is protocol drift and is
   * refused by the bridge readers rather than guessed.
   */
  raw_input: Record<string, unknown> | null;
  /** The options the panel may choose from, in the agent's order. */
  options: readonly AgentAcpPermissionOption[];
}

/**
 * How a pending approval card stopped pending: the user answered with
 * one of the offered options, Hermes's approvals timeout self-denied
 * it, the server went away with the card open, or the host denied a
 * request whose session it could not map to a chat (fail-closed).
 */
export type AgentAcpResolution =
  | {by: 'user'; option_id: string}
  | {by: 'timeout'}
  | {by: 'server_gone'}
  | {by: 'unmapped_session'};

/** One plan entry of an ACP plan update. */
export interface AgentAcpPlanEntry {
  /** What the task aims to accomplish. */
  content: string;
  /** The priority (`high`, `medium`, `low`). */
  priority: string;
  /** The status (`pending`, `in_progress`, `completed`). */
  status: string;
}

/**
 * One usage update: the context window's fill and the cumulative
 * session cost, when reported.
 */
export interface AgentAcpUsageUpdate {
  /** The tokens currently in context. */
  used: number;
  /** The total context window size in tokens. */
  size: number;
  /** The cumulative session cost, as arbitrary JSON; null when unreported. */
  cost: unknown;
}

/** One session mode the agent offers. */
export interface AgentAcpSessionMode {
  /** The mode id. */
  id: string;
  /** The mode's display name. */
  name: string;
  /** The mode's description. */
  description: string;
}

/**
 * One session-mode update: the mode now in effect and the modes the
 * agent offers, when it listed them.
 */
export interface AgentAcpModeUpdate {
  /** The mode id now in effect (`default`, `accept_edits`, `dont_ask`). */
  current_mode_id: string;
  /** The modes the agent offers, when it listed them. */
  available_modes: readonly AgentAcpSessionMode[];
}

/**
 * One info update of an ACP session, exactly as the desktop host
 * serializes it (`joseph-desktop://agent-acp-info`): an internally
 * tagged union on `kind`.
 */
export type AgentAcpInfoUpdate =
  | ({kind: 'usage'} & AgentAcpUsageUpdate)
  | {kind: 'plan'; entries: readonly AgentAcpPlanEntry[]}
  | ({kind: 'mode'} & AgentAcpModeUpdate);

/**
 * A snapshot of one ACP-hosted chat, exactly as the desktop host
 * serializes it (the `agent_acp_state` result and the
 * `joseph-desktop://agent-acp-session` event).
 */
export interface AgentAcpChatState {
  /** The chat the panel thread id names. */
  chat_id: string;
  /** The ACP session id the chat is attached to. */
  session_id: string;
  /** The session's working folder (the chat's). */
  workdir: string;
  /** Whether a turn runs or a card waits. */
  phase: AgentAcpPhase;
  /** The session mode in effect, when reported. */
  mode: string | null;
  /** How many prompts the agent has in flight for the chat. */
  prompts_in_flight: number;
  /** How many permission cards wait on the user. */
  pending_permissions: number;
  /** How many turns the chat has completed. */
  turns: number;
  /** How many session updates the host does not map (drift stays visible). */
  ignored_updates: number;
  /** The server generation hosting the session. */
  server_generation: number;
  /** Whether the last start re-attached an existing ACP session. */
  reattached: boolean;
}

/**
 * What one finished ACP turn returned: the agent's stop reason
 * (`end_turn`, `cancelled`, `refusal`, `max_tokens`, `max_turn_requests`)
 * and the turn's token counts, when the agent reported them.
 */
export interface AgentAcpTurnReceipt {
  /** The agent's stop reason. */
  stop_reason: string;
  /** The turn's token counts, when reported. */
  usage: AgentTokenUsage | null;
}

/** Facts about the ACP server from its handshake. */
export interface AgentAcpServerInfo {
  /** The agent's name, when reported. */
  name: string | null;
  /** The agent's version, when reported. */
  version: string | null;
  /** The protocol version the agent answered with. */
  protocol_version: number;
}

/**
 * The read-only ACP status the panel shows (`agent_acp_status`): the
 * server's lifecycle facts, the chats the host knows and the server's
 * capped stderr tail.
 */
export interface AgentAcpStatus {
  /** Whether the user turned the bridge on. */
  enabled: boolean;
  /** The backend name the web contract uses. */
  kind: AgentBackend;
  /** The Hermes profile name, or null for the default. */
  hermes_profile: string | null;
  /** Whether the server process is running. */
  server_running: boolean;
  /** The current server generation (0 when none ran yet). */
  server_generation: number;
  /** The handshake facts, when the server completed one. */
  agent: AgentAcpServerInfo | null;
  /** The ids of the chats the host knows. */
  chats: readonly string[];
  /** The tail of the server's stderr (its diagnostics), capped. */
  stderr_tail: string;
}

/**
 * One server lifecycle event, exactly as the desktop host serializes it
 * inside the `joseph-desktop://agent-acp-server` payload: the server
 * completed its handshake, or its process went away.
 */
export type AgentAcpServerEvent =
  | {event: 'started'; generation: number; info: AgentAcpServerInfo}
  | {event: 'gone'; generation: number; stderr: string};

/**
 * The `approvals` settings of one Hermes profile, as the desktop host
 * surfaces them (`agent_acp_policy`). Read-only: the panel displays the
 * profile's stance and never changes it.
 */
export interface AgentAcpPolicy {
  /** The profile name the settings were read from, or null for the default. */
  profile: string | null;
  /** The config file the settings were read from. */
  config_path: string;
  /** Whether the config file exists and was read. */
  found: boolean;
  /** `approvals.mode` (`manual`, `smart` or `off`), or null when unset. */
  mode: string | null;
  /** `approvals.timeout` in seconds, or null when unset (Hermes defaults to 300). */
  timeout_secs: number | null;
  /** `approvals.single_query_mode` (`approve` or `deny`), or null when unset. */
  single_query_mode: string | null;
  /** `approvals.cron_mode` (`approve` or `deny`), or null when unset. */
  cron_mode: string | null;
  /** `approvals.unattended_mode` (`approve` or `deny`), or null when unset. */
  unattended_mode: string | null;
  /** The user's `approvals.deny` globs — commands blocked unconditionally. */
  deny_globs: readonly string[];
  /** Why the file could not be read or parsed, when it could not. */
  read_error: string | null;
}

/**
 * One delivery from the ACP event channels: a streamed turn event (the
 * ACP host reuses the existing agent-event channel), an approval ask or
 * its resolution, an info update, a session-state snapshot, or the
 * server lifecycle (which carries no chat id).
 */
export type AgentAcpMessage =
  | {kind: 'event'; event: AgentChatEvent}
  | {kind: 'permission-request'; request: AgentAcpPermissionRequest}
  | {
      kind: 'permission-resolved';
      requestId: number;
      resolution: AgentAcpResolution;
    }
  | {kind: 'info'; update: AgentAcpInfoUpdate}
  | {kind: 'session'; state: AgentAcpChatState}
  | {kind: 'server'; event: AgentAcpServerEvent};

/**
 * Access to the Joseph desktop app's ACP execution surface (Tier-3
 * execution with approvals): the lifecycle commands, the approvals
 * policy, the decision on a pending approval card, and the event
 * subscription. Every method is optional: without it (or when the
 * source refuses the call) the execution panel shows the honest
 * unavailable states instead of a fabricated conversation, and an
 * approval card that does nothing is never rendered.
 */
export interface AgentAcpClient {
  /**
   * Reads the read-only ACP status.
   * @return The status: the server's lifecycle facts and chats.
   */
  readAcpStatus?(): Promise<AgentAcpStatus>;
  /**
   * Starts the chat in the ACP transport; the shell derives the chat's
   * working folder and the ACP session.
   * @param chatId Chat id following the session-name rule.
   * @return The chat's state snapshot.
   */
  startAcp?(chatId: string): Promise<AgentAcpChatState>;
  /**
   * Sends `prompt` to the chat's ACP session and waits for the turn;
   * the turn's events stream on the subscription while it runs, and the
   * deadline pauses while an approval card waits on the user.
   * @param chatId Chat id.
   * @param prompt The prompt text.
   * @return The turn receipt: the stop reason and the token counts.
   */
  sendAcp?(chatId: string, prompt: string): Promise<AgentAcpTurnReceipt>;
  /**
   * Stops the chat's running turn (the protocol's cancel), best effort.
   * @param chatId Chat id.
   * @return Whether the chat had something to cancel.
   */
  stopAcp?(chatId: string): Promise<boolean>;
  /**
   * Closes the chat's ACP session and forgets it.
   * @param chatId Chat id.
   * @return Whether the chat existed.
   */
  closeAcp?(chatId: string): Promise<boolean>;
  /**
   * Switches the chat's session mode — the panel's explicit user
   * action; the host never switches one on its own.
   * @param chatId Chat id.
   * @param modeId The mode id (`default`, `accept_edits`, `dont_ask`).
   * @return The chat's state snapshot.
   */
  setAcpMode?(chatId: string, modeId: string): Promise<AgentAcpChatState>;
  /**
   * Reads the chat's ACP state snapshot.
   * @param chatId Chat id.
   * @return The state, or null when the chat was never started or closed.
   */
  readAcpState?(chatId: string): Promise<AgentAcpChatState | null>;
  /**
   * Reads the profile's approvals settings (the panel surfaces them
   * read-only).
   * @return The policy.
   */
  readAcpPolicy?(): Promise<AgentAcpPolicy>;
  /**
   * Answers one pending approval card with one of the options the
   * request offered; a wrong chat, an expired request or an unoffered
   * option is rejected fail-closed by the host.
   * @param chatId Chat id.
   * @param requestId The JSON-RPC id the request carried.
   * @param optionId One of the request's offered option ids.
   */
  respondAcp?(
    chatId: string,
    requestId: number,
    optionId: string
  ): Promise<void>;
  /**
   * Subscribes to the ACP event channels.
   * @param chatId Chat id; chat-scoped deliveries carry it for filtering
   *     (server lifecycle deliveries do not).
   * @param handler Called with each message of the chat.
   * @return Disposer that unsubscribes.
   */
  subscribeAcp?(
    chatId: string,
    handler: (message: AgentAcpMessage) => void
  ): Promise<() => void>;
}

/** All backend clients injected into features. */
export interface BackendClients {
  /** Public market data. */
  market: MarketDataClient;
  /** Market-data stream. */
  marketStream: StreamClient;
  /** Strategy authoring and signals. */
  strategy: StrategyClient;
  /** Execution trust boundary. */
  execution: ExecutionClient;
  /** Authenticated user stream (orders, fills, positions, signals). */
  userStream: StreamClient;
  /** Market filter scans and alert jobs over built-in and owned scripts. */
  scripts: ScriptsClient;
  /** Chart study catalog and runs. */
  studies: StudyClient;
  /** The user's saved watchlists. */
  watchlists: WatchlistsClient;
  /** Screens, preset lists and saved screener setups. */
  screener: ScreenerClient;
  /** Multi-instrument backtests and instrument groups. */
  multi: MultiClient;
  /**
   * Read-only desktop agent bridge status. Optional: a hosted web
   * terminal has no bridge, and the Terminal window has no read-only
   * status command yet, so nothing injects it today; the agent panel
   * degrades to the honest unavailable state.
   */
  agentStatus?: AgentStatusClient;
  /**
   * The Joseph desktop app's agent chat sessions. Optional: only a
   * desktop bridge injects it (DEMO refuses through its own client,
   * never fabricating a conversation); a hosted web terminal has none,
   * and the conversation panel keeps its honest unavailable states.
   */
  agentChat?: AgentChatClient;
  /**
   * The Joseph desktop app's ACP execution surface (Tier-3 execution
   * with approvals). Optional: only a desktop bridge injects it (DEMO
   * refuses through its own client, never fabricating an approval); a
   * hosted web terminal has none, and the execution panel keeps its
   * honest unavailable states.
   */
  agentAcp?: AgentAcpClient;
  /** Whether these clients serve synthetic DEMO data. */
  demo: boolean;
}

/**
 * Per-user storage of the Terminal's workspace set on the Market engine
 * (`/v1/terminal/workspaces`). The engine keeps the set as sent; the
 * Terminal validates and migrates what it reads back.
 */
export interface WorkspaceSetClient {
  /**
   * Reads the caller's saved set.
   * @return The record; `workspace_set` is null before the first save.
   */
  load(): Promise<WorkspaceSetRecord>;
  /**
   * Saves the caller's set, replacing the stored one.
   * @param set Workspace set.
   * @return The stored record with its new revision.
   */
  save(set: WorkspaceSet): Promise<WorkspaceSetRecord>;
}
