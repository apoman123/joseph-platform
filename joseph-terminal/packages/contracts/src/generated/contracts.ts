/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview GENERATED FILE - DO NOT EDIT.
 * Source: packages/contracts/schemas/*.schema.json
 * Regenerate with `pnpm contracts:gen`.
 */
/* eslint-disable */

/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "JsonValue".
 */
export type JsonValue = unknown;
/**
 * Engine-assigned multi-run id: `mrun_` and 16 lowercase hexadecimal digits.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunId".
 */
export type MultiRunId = string;
/**
 * Multi-run job status. The engine runs long batches as jobs on the script-jobs pattern (`multi_runs.py`); `POST /v1/backtests/multi/{run_id}/cancel` moves a `pending` or `running` run to `cancelled` and abandons its batch, like `ScreenJob` and the scan jobs.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunStatus".
 */
export type MultiRunStatus =
  'pending' | 'running' | 'complete' | 'failed' | 'cancelled';
/**
 * UTC epoch milliseconds.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TimestampMs".
 */
export type TimestampMs = number;
/**
 * Candle resolution. Boundaries are UTC-aligned half-open intervals [start_ms, end_ms). Case matters: 1m is one minute, 1M one calendar month (starts on the 1st 00:00 UTC, 28-31 days). Seconds bars are built by the engine from the venue's public trades.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Timeframe".
 */
export type Timeframe =
  | '1s'
  | '5s'
  | '15s'
  | '30s'
  | '1m'
  | '3m'
  | '5m'
  | '10m'
  | '15m'
  | '30m'
  | '45m'
  | '1h'
  | '2h'
  | '4h'
  | '6h'
  | '8h'
  | '12h'
  | '1d'
  | '1w'
  | '1M';
/**
 * Canonical venue-scoped instrument id `{venue}:{market_type}:{venue_market_id}`, e.g. `binance:perp:BTCUSDT`, `hyperliquid:perp:BTC`, `hyperliquid:perp:xyz/TSLA`, `twse:stock:2330`, `tpex:etf:00679B`, `nasdaq:etf:TLT`, `cboe:etf:GOVT`, `nse:stock:RELIANCE` or `treasury:rate:UST10Y`. An NSE symbol's `&` is written `_` (`M&M` is `nse:stock:M_M`). A Hyperliquid builder-deployed (HIP-3) dex coin, native `{dex}:{COIN}` such as `xyz:TSLA`, uses `hyperliquid:perp:{dex}/{COIN}`; main-dex IDs never contain `/`. The same base asset on two venues is two instruments.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentId".
 */
export type InstrumentId = string;
/**
 * Engine-assigned user-group id: `ug_` and 16 lowercase hexadecimal digits.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "UserGroupId".
 */
export type UserGroupId = string;
/**
 * Exact decimal number encoded as a string. Never an IEEE-754 float.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DecimalString".
 */
export type DecimalString = string;
/**
 * Exact non-negative decimal number encoded as a string.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "NonNegativeDecimalString".
 */
export type NonNegativeDecimalString = string;
/**
 * Market venue identifier: a crypto venue, a securities exchange (`twse` Taiwan Stock Exchange, `tpex` Taipei Exchange mainboard, `nasdaq`, `nyse`, `cboe` Cboe BZX, `nse` National Stock Exchange of India; `nyse` also covers NYSE Arca and NYSE American listings, `cboe` lists GOVT and many other ETFs) or a rate publisher (`treasury`, US Treasury yield curves). `mock` is the synthetic DEMO venue and is never tradable live.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Venue".
 */
export type Venue =
  | 'bybit'
  | 'okx'
  | 'coinbase'
  | 'kraken'
  | 'deriv'
  | 'binance'
  | 'hyperliquid'
  | 'lighter'
  | 'bitget'
  | 'mexc'
  | 'twse'
  | 'tpex'
  | 'nasdaq'
  | 'nyse'
  | 'cboe'
  | 'nse'
  | 'treasury'
  | 'mock';
/**
 * Securities broker that executes orders on exchange venues: `ibkr` (Interactive Brokers: nasdaq, nyse, cboe), `sinopac` (SinoPac Shioaji: twse, tpex), `cathay` (Cathay Securities: twse, tpex).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Broker".
 */
export type Broker = 'ibkr' | 'sinopac' | 'cathay';
/**
 * Where an account trades: a crypto venue (orders go to the venue itself) or a securities broker.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TradingVenue".
 */
export type TradingVenue =
  | 'binance'
  | 'hyperliquid'
  | 'lighter'
  | 'bitget'
  | 'mexc'
  | 'ibkr'
  | 'sinopac'
  | 'cathay'
  | 'mock';
/**
 * Session calendar. `24x7` markets never close and use UTC-aligned bars. Exchange calendars align intraday bars to the session open (the last bar of a session is cut at the close), make a daily bar one session and weekly/monthly bars the sessions of an ISO week/calendar month in exchange time. XTAI: TWSE and TPEx 09:00-13:30 Asia/Taipei. XNYS: NYSE/Nasdaq/Cboe 09:30-16:00 America/New_York with early closes. USBOND: US Treasury market business days 08:00-17:00 America/New_York. XNSE: NSE India 09:15-15:30 Asia/Kolkata (observed sessions; Muhurat evening sessions are not modeled).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CalendarId".
 */
export type CalendarId = '24x7' | 'XTAI' | 'XNYS' | 'USBOND' | 'XNSE';
/**
 * Product type at the venue. `stock` and `etf` are exchange-listed cash securities; `rate` is a published, non-tradable rate series (Treasury par and real yields, in percent).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MarketType".
 */
export type MarketType = 'perp' | 'spot' | 'future' | 'stock' | 'etf' | 'rate';
/**
 * Requested market-data transport policy.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FeedMode".
 */
export type FeedMode =
  'AUTO' | 'NATIVE_WS' | 'REST_POLL' | 'EXTERNAL_VENDOR' | 'REPLAY';
/**
 * Observed provenance of data shown to users. DEMO is synthetic and must never be presented as live. DELAYED is data from a source that publishes with a delay (Yahoo Finance); it is never presented as real time and never supports new exposure.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FeedState".
 */
export type FeedState =
  | 'LIVE'
  | 'POLL'
  | 'REPLAY'
  | 'STALE'
  | 'DEMO'
  | 'UNAVAILABLE'
  | 'CONNECTING'
  | 'DELAYED';
/**
 * Health of a feed, adapter or account connection.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HealthState".
 */
export type HealthState = 'HEALTHY' | 'DEGRADED' | 'STALE' | 'UNAVAILABLE';
/**
 * Strategy trade direction.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Direction".
 */
export type Direction = 'LONG' | 'SHORT';
/**
 * Directional bias of a structure or area of interest.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ZoneSide".
 */
export type ZoneSide = 'bullish' | 'bearish' | 'neutral';
/**
 * Strategy activation mode. Saving a rule never implies AUTO_LIVE.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ExecutionMode".
 */
export type ExecutionMode = 'ALERT_ONLY' | 'PAPER' | 'SHADOW' | 'AUTO_LIVE';
/**
 * Mode of an individual order intent. LIVE is disabled by default and fails closed.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderMode".
 */
export type OrderMode = 'PAPER' | 'SHADOW' | 'LIVE';
/**
 * Actionable machine-readable error code shown to users.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ErrorCode".
 */
export type ErrorCode =
  | 'MARKET_STALE'
  | 'MISSING_DATA'
  | 'ORDER_UNKNOWN'
  | 'INSUFFICIENT_MARGIN'
  | 'RISK_LIMIT'
  | 'VENUE_UNAVAILABLE'
  | 'AUTH_SCOPE_MISSING'
  | 'UNAUTHENTICATED'
  | 'FORBIDDEN'
  | 'STEP_UP_REQUIRED'
  | 'INVALID_TICK_SIZE'
  | 'INVALID_LOT_SIZE'
  | 'MIN_NOTIONAL'
  | 'TRADE_MODE_DISABLED'
  | 'LIVE_TRADING_DISABLED'
  | 'LIVE_NOT_ARMED'
  | 'KILL_SWITCH_ENGAGED'
  | 'DUPLICATE_INTENT'
  | 'IDEMPOTENCY_CONFLICT'
  | 'PREVIEW_REQUIRED'
  | 'PREVIEW_EXPIRED'
  | 'POSITION_UNKNOWN'
  | 'UNSUPPORTED'
  | 'UNSUPPORTED_ORDER_TYPE'
  | 'VALIDATION_FAILED'
  | 'NOT_FOUND'
  | 'CONFLICT'
  | 'RATE_LIMITED'
  | 'INTERNAL';
/**
 * Corporate-action normalization of historical OHLC: RAW, stock SPLIT normalization, or provider ALL actions. Actual quotes, orders and reported volume stay native.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PriceAdjustment".
 */
export type PriceAdjustment = 'RAW' | 'SPLIT' | 'ALL';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderSide".
 */
export type OrderSide = 'buy' | 'sell';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PositionEffect".
 */
export type PositionEffect = 'open' | 'close' | 'reduce';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderType".
 */
export type OrderType = 'market' | 'limit' | 'stop_market' | 'stop_limit';
/**
 * Time in force. DAY (TWSE ROD) expires at the close of the exchange session and applies to exchange-listed securities only; crypto venues trade 24x7 and use GTC/IOC/FOK/POST_ONLY.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TimeInForce".
 */
export type TimeInForce = 'GTC' | 'IOC' | 'FOK' | 'POST_ONLY' | 'DAY';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MarginMode".
 */
export type MarginMode = 'isolated' | 'cross';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PriceBasis".
 */
export type PriceBasis = 'mark' | 'last';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "IntentSource".
 */
export type IntentSource =
  'MANUAL_TICKET' | 'CHART' | 'QUICK_TRADE' | 'STRATEGY' | 'EMERGENCY';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "RiskDomain".
 */
export type RiskDomain =
  | 'MODE'
  | 'IDENTITY'
  | 'ACCOUNT'
  | 'MARKET_STATUS'
  | 'DATA_QUALITY'
  | 'SIZE'
  | 'EXPOSURE'
  | 'LIQUIDITY'
  | 'DECISION_QUALITY'
  | 'DUPLICATE'
  | 'CONNECTIVITY'
  | 'KILL_SWITCH'
  | 'PROTECTION';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderState".
 */
export type OrderState =
  | 'DRAFT'
  | 'VALIDATED'
  | 'RESERVED'
  | 'SUBMITTING'
  | 'ACKNOWLEDGED'
  | 'PARTIALLY_FILLED'
  | 'FILLED'
  | 'REJECTED'
  | 'CANCEL_PENDING'
  | 'CANCELED'
  | 'EXPIRED'
  | 'FAILED'
  | 'UNKNOWN_RECONCILING';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderRole".
 */
export type OrderRole = 'PRIMARY' | 'STOP_LOSS' | 'TAKE_PROFIT' | 'CLOSE';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TradingStatus".
 */
export type TradingStatus = 'AVAILABLE' | 'READ_ONLY' | 'TRADING_UNAVAILABLE';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AccountStatus".
 */
export type AccountStatus =
  | 'CONNECTED'
  | 'PENDING_VERIFICATION'
  | 'READ_ONLY'
  | 'TRADING_UNAVAILABLE'
  | 'DISCONNECTED';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "KillSwitchScope".
 */
export type KillSwitchScope = 'GLOBAL' | 'ACCOUNT' | 'STRATEGY';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentStatus".
 */
export type InstrumentStatus =
  'TRADING' | 'HALTED' | 'PRE_LAUNCH' | 'DELISTED' | 'UNKNOWN';
/**
 * Asset class; selects the thresholds of the built-in liquidity qualification filter.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AssetClass".
 */
export type AssetClass = 'CRYPTO' | 'RWA' | 'EQUITY' | 'BOND' | 'UNKNOWN';
/**
 * Origin of a bar's buy volume. `taker`: the venue's aggressor flag (true delta). `classified`: trades classified against the prevailing quote (Lee-Ready / quote rule) on markets that publish no aggressor side, such as stock exchanges.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BuyVolumeMethod".
 */
export type BuyVolumeMethod = 'taker' | 'classified';
/**
 * Half-open `[start, end)` span of a text in Unicode code points.
 *
 * @minItems 2
 * @maxItems 2
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TextSpan".
 */
export type TextSpan = [number, number];
/**
 * [price, base_quantity] pair.
 *
 * @minItems 2
 * @maxItems 2
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BookLevel".
 */
export type BookLevel = [string, string];
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FundingKind".
 */
export type FundingKind = 'PREDICTED' | 'SETTLED';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Transport".
 */
export type Transport = 'NATIVE_WS' | 'REST_POLL' | 'REPLAY' | 'MOCK' | 'NONE';
export type LastError = string | null;
export type LastProcessedMs = number;
export type Condition = 'script' | 'price';
export type CreatedAtMs = number;
export type Emitted = number;
export type Enabled = boolean;
export type ExpiresMs = number | null;
export type FiredBarMs = number | null;
export type Frequency =
  'only_once' | 'once_per_bar' | 'once_per_bar_close' | 'every_time';
export type HistoryBars = number;
export type InstrumentId1 = string;
export type JobId = string;
export type LastCheckedMs = number | null;
export type LastError1 = string | null;
export type LastFiredMs = number | null;
export type LastProcessedMs1 = number;
export type Message = string;
export type Operator =
  'crossing' | 'crossing_up' | 'crossing_down' | 'greater_than' | 'less_than';
export type Source =
  'close' | 'open' | 'high' | 'low' | 'hl2' | 'hlc3' | 'ohlc4';
export type Value = string;
export type ScriptId = string | null;
export type Repeat = number | null;
export type Tone =
  ('chime' | 'marimba' | 'harp' | 'ping' | 'beep' | 'alarm') | null;
export type SourceHash = string | null;
export type State = 'active' | 'triggered' | 'expired';
export type Kind = 'plot' | 'alertcondition' | 'alert';
export type Name = string | null;
export type Operator1 =
  | (
      | 'crossing'
      | 'crossing_up'
      | 'crossing_down'
      | 'greater_than'
      | 'less_than'
    )
  | null;
export type OtherPlot = string | null;
export type Plot = string | null;
export type Value1 = string | null;
/**
 * @maxItems 50
 */
export type SubscriptionIds = string[];
export type Title = string;
export type Version = number;
export type Condition1 = 'script' | 'price';
export type Enabled1 = boolean;
export type ExpiresMs1 = number | null;
export type Frequency1 =
  'only_once' | 'once_per_bar' | 'once_per_bar_close' | 'every_time';
export type HistoryBars1 = number;
export type InstrumentId2 = string;
export type Message1 = string;
export type ScriptId1 = string | null;
/**
 * @maxItems 50
 */
export type SubscriptionIds1 = string[];
export type Version1 = number;
export type Key = string;
export type Label = string;
export type Order1 = number;
export type BarSeconds = number;
export type Bars = number;
export type BenchmarkSymbol = string | null;
export type Currency = string;
export type End = string;
export type PeriodsPerYear = number;
export type Start = string;
export type StrategyId = string;
export type Symbol = string;
export type Category = string;
export type Description = string;
export type Fmt = 'pct' | 'ratio' | 'days' | 'currency' | 'count';
export type HigherBetter = boolean | null;
export type Label1 = string;
export type Value2 = number | null;
export type BenchmarkEquity = [unknown, unknown][] | null;
export type Drawdown = [unknown, unknown][];
export type Equity = [unknown, unknown][];
export type RollingSharpe = [unknown, unknown][];
export type CreatedAtMs1 = number;
export type FromMs = number | null;
export type InstrumentId3 = string;
export type Language = string;
export type RunId = string;
export type ScriptId2 = string;
export type Timeframe1 = string;
export type ToMs = number | null;
export type Version2 = number;
export type CreatedAtMs2 = number;
export type FromMs1 = number | null;
export type InstrumentId4 = string;
export type Language1 = string;
export type RunId1 = string;
export type ScriptId3 = string;
export type Timeframe2 = string;
export type ToMs1 = number | null;
export type Version3 = number;
export type Runs = BacktestRunItem[];
export type Color = string | null;
export type TimeMs = number;
export type Dropped = string[];
export type ScriptId4 = string;
export type Group = string;
export type Maximum = number | null;
export type Minimum = number | null;
export type Options = JsonValue[] | null;
export type Step = number | null;
export type Title1 = string;
export type Tooltip = string;
export type Failures = {
  [k: string]: string | null | undefined;
}[];
export type Category1 = string;
export type Description1 = string;
export type Enabled2 = boolean;
export type Kind1 = 'indicator' | 'strategy' | 'library' | 'filter' | 'alert';
export type Language2 = 'rust' | 'python' | 'pine';
export type Metrics = string[];
export type Origin = 'builtin' | 'plugin';
export type Overlay = boolean;
export type Package = string | null;
export type PackageVersion = string | null;
export type ScriptId5 = string;
export type ShortTitle = string;
export type Source1 = string | null;
export type SourceAvailable = boolean;
export type SourceHash1 = string;
export type Strategy = {
  [k: string]: JsonValue | undefined;
} | null;
export type Title2 = string;
export type Scripts = CatalogScript[];
export type Bottom = string;
export type Top = string;
export type Available = boolean;
export type Currency1 = string;
export type DefaultLimit = number;
export type Id = string;
export type Label2 = string;
export type Reason = string | null;
export type Section = string;
export type Type = 'stocks' | 'etfs' | 'crypto';
export type Datasets = HeatmapDataset[];
export type Available1 = boolean;
export type Id1 = 'sector' | 'asset_class' | 'none';
export type Label3 = string;
export type Reason1 = string | null;
export type Available2 = boolean;
export type Format = 'currency' | 'percent' | 'number' | 'ratio';
export type Id2 = string;
export type Label4 = string;
export type Reason2 = string | null;
export type Scale = ('diverging' | 'sequential') | null;
export type AsOfMs = number | null;
export type Field = string;
export type Note = string | null;
export type Source2 = string;
export type ColorMetrics = HeatmapMetric[];
export type Currency2 = string;
export type Dataset = string;
export type DatasetLabel = string;
export type DefaultColor = string;
export type DefaultGrouping = 'sector' | 'asset_class' | 'none';
export type DefaultSize = string;
export type Demo = boolean;
export type GeneratedAtMs = number;
export type Groupings = HeatmapGrouping[];
export type Limit = number;
export type Pending = boolean;
export type PricedCount = number;
export type Provenance = HeatmapProvenance[];
export type SizeMetrics = HeatmapMetric[];
export type AsOfMs1 = number | null;
export type ChartUnavailableReason = string | null;
export type Error = string | null;
export type Exchange = string | null;
export type Group1 = string | null;
export type Industry = string | null;
export type InstrumentId5 = string | null;
export type Key1 = string;
export type LayoutWeight = string | null;
export type Name1 = string | null;
export type Price = string | null;
export type Spark = string[] | null;
export type Symbol1 = string;
export type Tiles = HeatmapTile[];
export type Type1 = 'stocks' | 'etfs' | 'crypto';
export type UniverseCount = number;
export type Path = string;
export type Source3 = string;
export type Error1 = string | null;
export type Kind2 = 'indicator' | 'strategy' | 'library' | 'filter' | 'alert';
export type Modules = number;
export type Name2 = string;
export type Path1 = string;
export type ScriptId6 = string | null;
export type Status = 'created' | 'updated' | 'unchanged' | 'failed';
export type Version4 = number | null;
export type ActiveRule = boolean | null;
export type Confirm = boolean | null;
export type Display =
  | []
  | ['status_line' | 'data_window']
  | ['status_line' | 'data_window', 'status_line' | 'data_window']
  | null;
export type Group2 = string;
export type Inline = string | null;
export type Maximum1 = number | null;
export type Minimum1 = number | null;
export type Options1 = JsonValue[] | null;
export type Step1 = number | null;
export type Title3 = string;
export type Tooltip1 = string;
export type Type2 =
  | (
      | 'int'
      | 'float'
      | 'bool'
      | 'string'
      | 'color'
      | 'source'
      | 'symbol'
      | 'timeframe'
      | 'session'
      | 'time'
      | 'price'
      | 'text_area'
      | 'enum'
    )
  | null;
export type ScriptId7 = string;
export type Version5 = number;
export type Categories = AnalyticsCategory[];
export type SchemaVersion = number;
export type Message2 = string;
export type Title4 = string;
export type Alertconditions = PineAlertCondition[];
export type FinancialId = string;
export type InstrumentId6 = string | null;
export type Period = 'FY' | 'FQ' | 'TTM';
export type Symbol2 = string;
export type FinancialRequests = PineFinancialRequest[];
export type Format1 = 'price' | 'percent' | 'volume';
export type Imports = string[];
export type Kind3 = 'indicator' | 'strategy' | 'library';
export type Overlay1 = boolean;
export type Plots1 = string[];
export type Precision = number | null;
export type InstrumentId7 = string | null;
export type Interval = string;
export type Loaded = boolean | null;
export type Symbol3 = string;
export type Tf = string | null;
export type Count = number;
export type Unit = 'Second' | 'Minute' | 'Hour' | 'Day' | 'Week' | 'Month';
export type Requests1 = PineRequest[];
export type ShortTitle1 = string;
export type Strategy1 = {
  [k: string]: JsonValue | undefined;
} | null;
export type Title5 = string;
export type Version6 = number;
export type BarIndex = number;
export type Level = 'info' | 'warning' | 'error' | 'note';
export type Line = number;
export type Message3 = string;
export type Provisional = boolean;
export type TimeMs1 = number;
export type Alertconditions1 = PineAlertCondition[];
export type Format2 = 'price' | 'percent' | 'volume';
/**
 * @maxItems 5000
 */
export type Logs = PineLog[];
export type Notes = string[];
export type Precision1 = number | null;
export type Requests2 = PineRequest[];
export type Strategy2 = {
  [k: string]: JsonValue | undefined;
} | null;
export type Version7 = number;
export type Direction1 = 'up' | 'down';
export type MaxHeight = number;
export type MinHeight = number;
export type Color1 = string | null;
export type Hidden = boolean | null;
export type TimeMs2 = number;
export type Value3 = number | null;
export type Name3 = string;
/**
 * @maxItems 5000
 */
export type Points = PlotPoint[];
export type Char = string;
export type Location = string;
export type PineShape = string;
export type Shape = string;
export type Size = number;
export type Text = string;
export type Color2 = string | null;
export type Display1 = string;
export type DisplayFlags = (
  'pane' | 'status_line' | 'data_window' | 'price_scale'
)[];
export type Editable = boolean;
export type ForceOverlay = boolean;
export type Format3 = 'price' | 'percent' | 'volume';
export type Hidden1 = boolean;
export type Histbase = number | null;
export type Join = boolean;
export type LineStyle = string;
export type Offset = number;
export type Palette = (string | null)[];
export type PineStyle = string;
export type Precision2 = number;
export type Role = string;
export type SeriesOf = string;
export type ShowLast = number;
export type Style = string;
export type Title6 = string;
export type Trackprice = boolean;
export type Width = number;
export type ScriptId8 = string;
export type Version8 = number | null;
export type ScriptId9 = string;
export type SourceHash2 = string;
export type Title7 = string;
export type Version9 = number;
/**
 * @maxItems 10
 */
export type Conditions =
  | []
  | [ScanCondition]
  | [ScanCondition, ScanCondition]
  | [ScanCondition, ScanCondition, ScanCondition]
  | [ScanCondition, ScanCondition, ScanCondition, ScanCondition]
  | [ScanCondition, ScanCondition, ScanCondition, ScanCondition, ScanCondition]
  | [
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
    ]
  | [
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
    ]
  | [
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
    ]
  | [
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
    ]
  | [
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
      ScanCondition,
    ];
export type HistoryBars2 = number;
export type MaxSymbols = number;
/**
 * @maxItems 3
 */
export type Metrics3 =
  | []
  | ['order_book' | 'open_interest' | 'funding']
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ]
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ];
export type OrderBy = 'symbol' | 'turnover';
export type Query = string;
export type Version10 = number | null;
export type Conditions1 = ScanConditionPin[];
export type CreatedAtMs3 = number;
export type Error2 = string | null;
export type Errors = {
  [k: string]: string | undefined;
}[];
export type JobId1 = string;
export type Matches = {
  [k: string]: JsonValue | undefined;
}[];
export type Scanned = number;
export type ScriptId10 = string;
export type SourceHash3 = string;
export type Status1 =
  'pending' | 'running' | 'complete' | 'failed' | 'cancelled';
export type Total = number;
export type Unavailable = {
  [k: string]: string | undefined;
}[];
export type UniverseCount1 = number;
export type Version11 = number;
export type Freq = ('once_per_bar' | 'once_per_bar_close' | 'all') | null;
export type Message4 = string;
export type Name4 = string;
export type Severity = 'INFO' | 'WARNING' | 'ENTRY' | 'CRITICAL';
export type Source4 = ('alert' | 'alertcondition' | 'order_fill') | null;
export type TimeMs3 = number;
export type Diagnostics =
  | []
  | [ScriptDiagnostic]
  | [ScriptDiagnostic, ScriptDiagnostic]
  | [ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic]
  | [ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | [
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
      ScriptDiagnostic,
    ]
  | null;
export type Error3 = string | null;
export type Etag = string | null;
export type Patch = {
  [k: string]: JsonValue | undefined;
} | null;
/**
 * @maxItems 2000
 */
export type Alerts = ScriptAlertEvent[];
export type ArrowMaxHeight = number;
export type ArrowMinHeight = number;
export type Background = string | null;
export type BarIndex1 = number;
export type BorderColor = string | null;
export type BorderStyle = string;
export type BorderWidth = number;
export type Bordercolor = string | null;
export type Bgcolor = string | null;
export type Column = number;
export type Height = number;
export type Row = number;
export type Text1 = string;
export type TextColor = string | null;
export type TextFontFamily = string;
export type TextFormatting = string;
export type TextHalign = string;
export type TextSize = string;
export type TextValign = string;
export type Tooltip2 = string;
export type Width1 = number;
export type Cells = TableCellData[];
export type Char1 = string;
export type Close = number | null;
export type Closed = boolean;
export type Color3 = string | null;
export type Colors1 = BarColor[];
export type Columns = number;
export type Curved = boolean;
export type Editable1 = boolean;
export type Extend = string;
export type Fill1 = string | null;
export type FillGaps = boolean;
export type First = string;
export type ForceOverlay1 = boolean;
export type FrameColor = string | null;
export type FrameWidth = number;
export type FromMs2 = number | null;
export type FromPrice = number | null;
export type Hidden2 = boolean;
export type High = number | null;
export type LineStyle1 = string;
export type LineWidth = number;
export type Location1 = string;
export type Low = number | null;
export type Lower = number | null;
export type Merges = [number, number, number, number][];
export type Name5 = string;
export type Offset1 = number;
export type Opacity = number;
export type Open = number | null;
export type PineShape1 = string;
export type Plot1 = string;
export type Points1 = (number | null)[][];
export type Position1 = string;
export type Price1 = number | null;
export type RowCount = number;
export type Rows = string[][];
export type Second = string;
export type Shape1 = string;
export type ShowLast1 = number;
export type Size1 = string | number;
export type Style1 = string;
export type Text2 = string;
export type TextColor1 = string | null;
export type TextFontFamily1 = string;
export type TextFormatting1 = string;
export type TextHalign1 = string;
export type TextSize1 = string;
export type TextValign1 = string;
export type TextWrap = string;
export type Textalign = string;
export type Textcolor = string | null;
export type TimeMs4 = number | null;
export type Title8 = string;
export type ToMs2 = number | null;
export type ToPrice = number | null;
export type Tooltip3 = string;
export type Upper = number | null;
export type Value4 = number | null;
export type Wickcolor = string | null;
export type Width2 = number;
export type Xloc = 'bar_index' | 'bar_time';
export type Yloc = string;
export type Id3 = string;
export type Kind4 =
  | 'line'
  | 'polyline'
  | 'box'
  | 'label'
  | 'table'
  | 'fill'
  | 'hline'
  | 'linefill'
  | 'barcolor'
  | 'bgcolor'
  | 'shape'
  | 'candle'
  | 'bar';
/**
 * @maxItems 16000
 */
export type BarVisuals = ScriptVisual[];
export type BarsCount = number;
export type Complete = boolean;
export type DataSource = string;
/**
 * @maxItems 5000
 */
export type EquityCurve = PlotPoint[];
export type FeedState1 = string;
export type Effect = 'entry' | 'exit' | 'reversal';
export type Fee = number;
export type Price2 = number;
export type Quantity = number;
export type Side = 'buy' | 'sell';
export type TimeMs5 = number;
/**
 * @maxItems 4000
 */
export type Fills = SimulatedFill[];
export type InstrumentId8 = string;
export type Kind5 = 'indicator' | 'strategy' | 'filter' | 'alert';
export type Matched = boolean | null;
export type Action = 'long' | 'short' | 'close';
export type Comment = string;
export type FillTimeMs = number | null;
export type Quantity1 = number;
export type Reference = number;
export type Status2 = 'pending' | 'filled' | 'rejected' | 'unchanged';
export type Stop = number | null;
export type Target = number | null;
export type TimeMs6 = number;
/**
 * @maxItems 4000
 */
export type Orders = StrategyOrder[];
export type Overlay2 = boolean;
/**
 * @maxItems 64
 */
export type Plots2 = PlotSeries[];
export type PositionSize = number;
export type RunId2 = string | null;
export type ScriptId11 = string;
export type SourceHash4 = string;
export type Strategy3 = {
  [k: string]: JsonValue | undefined;
} | null;
export type Tf1 = string;
export type Direction2 = 'LONG' | 'SHORT';
export type EntryPrice = number;
export type EntryTimeMs = number;
export type ExitPrice = number | null;
export type ExitTimeMs = number | null;
export type Fees = number;
export type Pnl = number | null;
export type Quantity2 = number;
export type ReturnPct = number | null;
/**
 * @maxItems 4000
 */
export type Trades = StrategyTrade[];
export type Version12 = number;
/**
 * @maxItems 500
 */
export type Visuals = ScriptVisual[];
export type ScriptId12 = string;
export type Index = number;
export type BaseEtag = string | null;
export type ScriptId13 = string;
export type Version13 = number | null;
export type Results = ScriptBatchEntry[];
export type BenchmarkInstrument = string | null;
export type CommissionBps = number;
export type CurrencyRates =
  [[unknown, unknown], ...[unknown, unknown][]] | null;
export type FromMs3 = number | null;
export type IncludeAnalytics = boolean;
export type IncludeOpen = boolean;
export type InitialEquity = number;
export type InstrumentId9 = string;
export type Limit1 = number;
export type Persist = boolean;
/**
 * @minItems 1
 * @maxItems 16
 */
export type Runs1 =
  | [ScriptBatchItem]
  | [ScriptBatchItem, ScriptBatchItem]
  | [ScriptBatchItem, ScriptBatchItem, ScriptBatchItem]
  | [ScriptBatchItem, ScriptBatchItem, ScriptBatchItem, ScriptBatchItem]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ]
  | [
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
      ScriptBatchItem,
    ];
export type SlippageBps = number;
export type StrategyProperties = {
  [k: string]: JsonValue | undefined;
} | null;
export type ToMs3 = number | null;
export type Version14 = number | null;
export type WindowFromMs = number | null;
/**
 * @minItems 1
 * @maxItems 500
 */
export type Files = [ImportFile, ...ImportFile[]];
export type Files1 = number;
export type Scripts1 = ImportedScript[];
export type Skipped = {
  [k: string]: string | undefined;
}[];
export type Category2 = string;
export type Declared = boolean;
export type Description2 = string;
export type ExpectedVersion = number | null;
export type Kind6 = 'indicator' | 'strategy' | 'library' | 'filter' | 'alert';
export type Language3 = 'python' | 'pine' | 'rust';
/**
 * @maxItems 3
 */
export type Metrics5 =
  | []
  | ['order_book' | 'open_interest' | 'funding']
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ]
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ];
export type Module = string | null;
export type Name6 = string;
export type Overlay3 = boolean;
/**
 * @maxItems 3
 */
export type Periods =
  | []
  | ['1d' | '1w' | '1M']
  | ['1d' | '1w' | '1M', '1d' | '1w' | '1M']
  | ['1d' | '1w' | '1M', '1d' | '1w' | '1M', '1d' | '1w' | '1M'];
export type InstrumentId10 = string | null;
export type Intrabars = boolean;
export type Limit2 = number;
export type Tf2 = Timeframe | 'auto';
export type TfInput = string;
export type Unless = '' | 'quote_turnover' | 'trade_count' | 'taker_buy_volume';
export type UnlessInput = string;
export type ScriptId14 = string;
export type ShortTitle2 = string;
export type Source5 = string;
export type Strategy4 = {
  [k: string]: JsonValue | undefined;
} | null;
export type BenchmarkInstrument1 = string | null;
export type CommissionBps1 = number;
export type CurrencyRates1 =
  [[unknown, unknown], ...[unknown, unknown][]] | null;
export type FromMs4 = number | null;
export type IncludeAnalytics1 = boolean;
export type IncludeOpen1 = boolean;
export type InitialEquity1 = number;
export type InstrumentId11 = string;
export type Limit3 = number;
export type Persist1 = boolean;
export type SlippageBps1 = number;
export type StrategyProperties1 = {
  [k: string]: JsonValue | undefined;
} | null;
export type ToMs4 = number | null;
export type Version15 = number | null;
export type WindowFromMs1 = number | null;
export type Diagnostics1 = ScriptDiagnostic[] | null;
export type Executed = boolean;
export type Inputs12 = {
  [k: string]: InputSpec | undefined;
} | null;
export type Kind7 = 'indicator' | 'strategy' | 'library' | 'filter' | 'alert';
export type Language4 = ('python' | 'pine' | 'rust') | null;
export type Valid = boolean;
export type Category3 = string;
export type CreatedAtMs4 = number;
export type Declared1 = boolean;
export type Description3 = string;
export type ExpectedVersion1 = number | null;
export type Kind8 = 'indicator' | 'strategy' | 'library' | 'filter' | 'alert';
export type Language5 = 'python' | 'pine' | 'rust';
/**
 * @maxItems 3
 */
export type Metrics6 =
  | []
  | ['order_book' | 'open_interest' | 'funding']
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ]
  | [
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
      'order_book' | 'open_interest' | 'funding',
    ];
export type Module1 = string | null;
export type Name7 = string;
export type Overlay4 = boolean;
/**
 * @maxItems 3
 */
export type Periods1 =
  | []
  | ['1d' | '1w' | '1M']
  | ['1d' | '1w' | '1M', '1d' | '1w' | '1M']
  | ['1d' | '1w' | '1M', '1d' | '1w' | '1M', '1d' | '1w' | '1M'];
export type ScriptId15 = string;
export type ShortTitle3 = string;
export type Source6 = string;
export type SourceHash5 = string;
export type Strategy5 = {
  [k: string]: JsonValue | undefined;
} | null;
export type Version16 = number;
export type ActivationId = string;
/**
 * @maxItems 8
 */
export type Channels =
  | []
  | [string]
  | [string, string]
  | [string, string, string]
  | [string, string, string, string]
  | [string, string, string, string, string]
  | [string, string, string, string, string, string]
  | [string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string];
export type CreatedAtMs5 = number;
export type Emitted1 = number;
export type HistoryBars3 = number;
/**
 * @minItems 1
 * @maxItems 20
 */
export type InstrumentIds =
  | [string]
  | [string, string]
  | [string, string, string]
  | [string, string, string, string]
  | [string, string, string, string, string]
  | [string, string, string, string, string, string]
  | [string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string, string]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ];
export type LastCheckedMs1 = number | null;
export type LastError2 = string | null;
export type Mode = 'ALERT_ONLY' | 'PAPER' | 'SHADOW' | 'AUTO_LIVE';
export type Name8 = string;
export type ScriptId16 = string;
export type SourceHash6 = string;
export type State1 = 'ACTIVE' | 'PAUSED';
export type StrategyVersionId = string;
export type UpdatedAtMs = number;
export type Version17 = number;
/**
 * @maxItems 8
 */
export type Channels1 =
  | []
  | [string]
  | [string, string]
  | [string, string, string]
  | [string, string, string, string]
  | [string, string, string, string, string]
  | [string, string, string, string, string, string]
  | [string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string];
export type HistoryBars4 = number;
/**
 * @minItems 1
 * @maxItems 20
 */
export type InstrumentIds1 =
  | [string]
  | [string, string]
  | [string, string, string]
  | [string, string, string, string]
  | [string, string, string, string, string]
  | [string, string, string, string, string, string]
  | [string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string]
  | [string, string, string, string, string, string, string, string, string]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ]
  | [
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
      string,
    ];
export type Mode1 = 'ALERT_ONLY' | 'PAPER' | 'SHADOW' | 'AUTO_LIVE';
export type ScriptId17 = string;
export type Version18 = number | null;
export type Activations = StrategyActivation[];
export type ForwardingEnabled = boolean;
export type RuntimeEnabled = boolean;
export type Alertcondition = string | null;
export type ColumnId = string;
export type Plot2 = string | null;
export type ScriptId18 = string;
export type Title9 = string;
export type Version19 = number | null;
export type Alertcondition1 = string | null;
export type ColumnId1 = string;
export type Kind9 = string;
export type Language6 = 'python' | 'pine' | 'rust';
export type Plot3 = string | null;
export type Plots3 = string[];
export type ScriptId19 = string;
export type SourceHash7 = string;
export type Tf3 = string;
export type Title10 = string;
export type Version20 = number;
export type Error4 = string;
export type InstrumentId12 = string;
export type Against = string | null;
export type Closed1 = boolean;
export type Column1 = string;
export type Op =
  | 'above'
  | 'below'
  | 'at_least'
  | 'at_most'
  | 'equal'
  | 'not_equal'
  | 'between'
  | 'outside'
  | 'crossed_above'
  | 'crossed_below';
export type Value5 = number | null;
export type Value21 = number | null;
export type Within = number;
export type Columns1 = ScreenColumn[];
export type Filters = ScreenFilter[];
export type HistoryBars5 = number;
export type MaxSymbols1 = number;
export type OrderBy1 = 'symbol' | 'turnover';
export type Kind10 = 'watchlist' | 'preset' | 'venue';
export type PresetId = string | null;
export type Query1 = string;
export type WatchlistId = string | null;
export type Columns2 = ScreenColumnPin[];
export type CreatedAtMs6 = number;
export type Error5 = string | null;
export type Errors1 = ScreenFailure[];
export type Excluded = number;
export type JobId2 = string;
export type InstrumentId13 = string;
export type Rows1 = ScreenRow[];
export type Scanned1 = number;
export type Status3 =
  'pending' | 'running' | 'complete' | 'failed' | 'cancelled';
export type Total1 = number;
export type Unavailable1 = ScreenFailure[];
export type UniverseCount2 = number;
export type InstrumentIds2 = string[];
export type PresetId1 = string;
export type Title11 = string;
export type Presets = ScreenPreset[];
export type Alertconditions2 = string[];
export type Kind11 = string;
export type Language7 = 'python' | 'pine' | 'rust';
export type Plots4 = string[];
export type ScreenerPlots = string[];
export type ScriptId20 = string;
export type Title12 = string;
export type Version21 = number;
export type Hidden3 = string[];
export type Mode2 = 'standard' | 'pine';
export type SortColumn = string | null;
export type SortDescending = boolean;
export type CreatedAtMs7 = number;
export type Name9 = string;
export type Revision = number;
export type SetupId = string;
export type UpdatedAtMs1 = number;
export type Name10 = string;
export type Revision1 = number | null;
export type Setups = ScreenerSetup[];
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Severity".
 */
export type Severity1 = 'INFO' | 'WARNING' | 'ENTRY' | 'CRITICAL';
/**
 * ENTRY_CONFIRMED and POSITION_EXITED come from strategy activations, CUSTOM_ALERT from alert jobs.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SignalKind".
 */
export type SignalKind = 'ENTRY_CONFIRMED' | 'POSITION_EXITED' | 'CUSTOM_ALERT';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StreamEventType".
 */
export type StreamEventType =
  | 'candle.updated'
  | 'orderbook.updated'
  | 'feed.health'
  | 'signal.created'
  | 'order.updated'
  | 'fill.created'
  | 'position.updated'
  | 'account.updated'
  | 'risk.kill_switch'
  | 'subscribed'
  | 'snapshot_required'
  | 'heartbeat'
  | 'error';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChannelName".
 */
export type ChannelName =
  | 'candles'
  | 'orderbook'
  | 'feed_health'
  | 'signals'
  | 'orders'
  | 'fills'
  | 'positions'
  | 'account'
  | 'risk';
/**
 * Server-assigned watchlist id: `wl_` and 16 lowercase hexadecimal digits.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistId".
 */
export type WatchlistId1 = string;
/**
 * Section id, unique within its list. The service assigns `s1`, `s2`, ... (the smallest unused number) to a section saved without one.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistSectionId".
 */
export type WatchlistSectionId = string;
/**
 * Chart rendering style. Renko, Kagi, Line Break and Point & Figure draw series transformed from the raw bars; every other style draws the raw bars. Transformed series are display only.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChartType".
 */
export type ChartType =
  | 'candles'
  | 'bars'
  | 'line'
  | 'area'
  | 'heikin_ashi'
  | 'renko'
  | 'hollow_candles'
  | 'line_markers'
  | 'step_line'
  | 'baseline'
  | 'columns'
  | 'high_low'
  | 'kagi'
  | 'line_break'
  | 'point_figure';
/**
 * Price axis mode: linear, logarithmic, percent from the first visible bar, or indexed to 100 at the first visible bar.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PriceScaleMode".
 */
export type PriceScaleMode = 'linear' | 'log' | 'percent' | 'indexed';
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "LayoutId".
 */
export type LayoutId = '1' | '2h' | '2v' | '4' | '8';

/**
 * Pass-through JSON object: `bundle.rs` echoes whatever `meta` the request carried, untouched. The engine fills it with its run header (`script_id`, `tf`, `from_ms`, `to_ms`, `account_currency`, `periods_per_year`, `rf`, `instruments`); the crate contract test carries `{"run_id": "contract-test"}`. Deliberately permissive so both shapes validate.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiMeta".
 */
export interface MultiMeta {
  [k: string]: JsonValue | undefined;
}
/**
 * The pooled cross-instrument headline. `win_rate` is a fraction 0–1; the drawdown-family and return metrics are raw floats (annualised where noted); `net_pnl` and the trade P&Ls are in the account currency.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiHeadline".
 */
export interface MultiHeadline {
  /**
   * Instruments the aggregate pooled.
   */
  instruments: number;
  /**
   * Sum of every supplied trade P&L; null without trades.
   */
  net_pnl: number | null;
  /**
   * Total trades across all instruments.
   */
  trades: number;
  /**
   * Trades with positive P&L.
   */
  wins: number;
  /**
   * Trades with negative P&L.
   */
  losses: number;
  /**
   * Wins over trades, a fraction 0–1; null without trades.
   */
  win_rate: number | null;
  /**
   * Gross win over gross loss; null when undefined.
   */
  profit_factor: number | null;
  /**
   * Mean winning-trade P&L.
   */
  avg_win: number | null;
  /**
   * Mean losing-trade P&L.
   */
  avg_loss: number | null;
  /**
   * Largest single-trade P&L.
   */
  best_trade: number | null;
  /**
   * Smallest single-trade P&L.
   */
  worst_trade: number | null;
  /**
   * Deepest pooled-equity drawdown, a fraction.
   */
  max_drawdown: number | null;
  /**
   * Annualised Sharpe ratio of the pooled returns.
   */
  sharpe: number | null;
  /**
   * Annualised Sortino ratio of the pooled returns.
   */
  sortino: number | null;
  /**
   * Annualised volatility of the pooled returns.
   */
  volatility: number | null;
  /**
   * Pooled compound annual growth rate.
   */
  cagr: number | null;
}
/**
 * The pooled equity curve behind the headline: `[time_ms, equity]` pairs over the union timeline, oldest first, stride-sampled to at most 5000 points (first and last kept). `equity` is null where the pooled value is not finite.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiPooledEquity".
 */
export interface MultiPooledEquity {
  /**
   * [time_ms, equity] pairs, oldest first.
   */
  points: [unknown, unknown][];
  /**
   * Whether the curve was stride-sampled to the bundle cap.
   */
  truncated: boolean;
}
/**
 * One instrument's row of the per-symbol summary table, in request order. `win_rate` and `max_drawdown` are fractions; the sharpe-family and `cagr` are annualised raw floats.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiPerSymbolRow".
 */
export interface MultiPerSymbolRow {
  /**
   * The venue-qualified instrument id.
   */
  instrument_id: string;
  /**
   * Venue name.
   */
  venue: string;
  /**
   * Asset class value.
   */
  asset_class: string;
  /**
   * Market type value.
   */
  market_type: string;
  /**
   * Sum of the instrument's trade P&Ls.
   */
  net_pnl: number | null;
  /**
   * Trades in the run.
   */
  trades: number;
  /**
   * Trades with positive P&L.
   */
  wins: number;
  /**
   * Trades with negative P&L.
   */
  losses: number;
  /**
   * Wins over trades, a fraction 0–1; null without trades.
   */
  win_rate: number | null;
  /**
   * Gross win over gross loss; null when undefined.
   */
  profit_factor: number | null;
  /**
   * Mean winning-trade P&L.
   */
  avg_win: number | null;
  /**
   * Mean losing-trade P&L.
   */
  avg_loss: number | null;
  /**
   * Largest single-trade P&L.
   */
  best_trade: number | null;
  /**
   * Smallest single-trade P&L.
   */
  worst_trade: number | null;
  /**
   * Longest winning streak.
   */
  max_consecutive_wins: number;
  /**
   * Longest losing streak.
   */
  max_consecutive_losses: number;
  /**
   * Deepest own-equity drawdown, a fraction.
   */
  max_drawdown: number | null;
  /**
   * Annualised Sharpe ratio of the own returns.
   */
  sharpe: number | null;
  /**
   * Annualised Sortino ratio of the own returns.
   */
  sortino: number | null;
  /**
   * Annualised volatility of the own returns.
   */
  volatility: number | null;
  /**
   * Own compound annual growth rate.
   */
  cagr: number | null;
}
/**
 * One leaderboard ranking of one instrument.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRank".
 */
export interface MultiRank {
  /**
   * The instrument the rank refers to.
   */
  instrument_id: string;
  /**
   * The metric value that earned the rank; null when not finite.
   */
  value: number | null;
}
/**
 * Best and worst instrument for one leaderboard metric. The crate ranks `net_pnl`, `profit_factor`, `sharpe` and `max_drawdown` (`summary.rs`).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiLeaderboardEntry".
 */
export interface MultiLeaderboardEntry {
  /**
   * Metric name, e.g. `net_pnl`.
   */
  metric: string;
  /**
   * Highest-valued instrument; null when every value is null.
   */
  best: MultiRank | null;
  /**
   * Lowest-valued instrument; null when every value is null.
   */
  worst: MultiRank | null;
}
/**
 * Cross-instrument return correlation. `labels[i]` labels row and column i of the symmetric Pearson `matrix`; entries are null where undefined.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiCorrelation".
 */
export interface MultiCorrelation {
  /**
   * Instrument ids, index i labelling row and column i.
   */
  labels: string[];
  /**
   * Symmetric Pearson matrix; null where undefined.
   */
  matrix: (number | null)[][];
  /**
   * Mean of the unique off-diagonal entries.
   */
  average_pairwise: number | null;
  /**
   * Bounded linear diversification heuristic.
   */
  diversification_score: number | null;
}
/**
 * One symbol's P&L contribution.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiContributionSymbol".
 */
export interface MultiContributionSymbol {
  /**
   * The venue-qualified instrument id.
   */
  instrument_id: string;
  /**
   * Asset class value.
   */
  asset_class: string;
  /**
   * Venue name.
   */
  venue: string;
  /**
   * The symbol's summed trade P&L.
   */
  net_pnl: number | null;
}
/**
 * One sector or venue's P&L contribution.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiGroupContribution".
 */
export interface MultiGroupContribution {
  /**
   * The group key, e.g. an asset class or venue name.
   */
  key: string;
  /**
   * Instruments in the group.
   */
  instruments: number;
  /**
   * The group's summed trade P&L.
   */
  net_pnl: number | null;
}
/**
 * P&L attribution per symbol, sector and venue; both groupings sum to the headline `net_pnl`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiContributions".
 */
export interface MultiContributions {
  /**
   * One row per instrument.
   */
  symbols: MultiContributionSymbol[];
  /**
   * One row per asset class.
   */
  sectors: MultiGroupContribution[];
  /**
   * One row per venue.
   */
  venues: MultiGroupContribution[];
}
/**
 * One group's breakdown row.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiGroupRow".
 */
export interface MultiGroupRow {
  /**
   * The group key, the dimension value.
   */
  key: string;
  /**
   * Instruments in the group.
   */
  instruments: number;
  /**
   * The group's summed trade P&L.
   */
  net_pnl: number | null;
  /**
   * Total trade count across the group.
   */
  trades: number;
  /**
   * Winning trades across the group.
   */
  wins: number;
  /**
   * Losing trades across the group.
   */
  losses: number;
}
/**
 * One calendar bucket of pooled realised P&L. Keys: `YYYY-MM-DD` (daily), the ISO-Monday `YYYY-MM-DD` (weekly), `YYYY-MM` (monthly) or `YYYY` (yearly); the daily buckets sum to the pooled equity change.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiTimeRow".
 */
export interface MultiTimeRow {
  /**
   * The bucket key.
   */
  key: string;
  /**
   * P&L realised inside the bucket.
   */
  pnl: number | null;
}
/**
 * Sector and time breakdowns of the run.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiBreakdown".
 */
export interface MultiBreakdown {
  /**
   * Group rows per asset class.
   */
  by_asset_class: MultiGroupRow[];
  /**
   * Group rows per venue.
   */
  by_venue: MultiGroupRow[];
  /**
   * Group rows per market type.
   */
  by_market_type: MultiGroupRow[];
  /**
   * Pooled P&L per calendar day.
   */
  daily_pnl: MultiTimeRow[];
  /**
   * Pooled P&L per calendar week (ISO Monday keys).
   */
  weekly_pnl: MultiTimeRow[];
  /**
   * Pooled P&L per calendar month.
   */
  monthly_pnl: MultiTimeRow[];
  /**
   * Pooled P&L per calendar year.
   */
  yearly_pnl: MultiTimeRow[];
}
/**
 * Trade statistics for one tag. `win_rate` is a fraction 0–1.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiTagStat".
 */
export interface MultiTagStat {
  /**
   * The tag: an exit reason, or `long`/`short`.
   */
  tag: string;
  /**
   * Trades carrying the tag.
   */
  count: number;
  /**
   * Trades with strictly positive P&L.
   */
  wins: number;
  /**
   * Trades with strictly negative P&L.
   */
  losses: number;
  /**
   * Sum of the tagged trades' P&L.
   */
  total_pnl: number | null;
  /**
   * Mean of the tagged trades' P&L.
   */
  avg_pnl: number | null;
  /**
   * Wins over count, a fraction 0–1.
   */
  win_rate: number | null;
}
/**
 * Entry/exit tag statistics over every trade; counts and P&L sum to the trade list.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiTags".
 */
export interface MultiTags {
  /**
   * Statistics per exit-reason tag, sorted by tag.
   */
  by_exit_reason: MultiTagStat[];
  /**
   * Statistics per direction, sorted by tag.
   */
  by_direction: MultiTagStat[];
}
/**
 * One instrument's time-in-market exposure. `time_in_market_frac` is a fraction 0–1 of the window.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiInstrumentExposure".
 */
export interface MultiInstrumentExposure {
  /**
   * The venue-qualified instrument id.
   */
  instrument_id: string;
  /**
   * Milliseconds holding at least one position.
   */
  time_in_market_ms: number;
  /**
   * Exposure fraction of the window, 0–1.
   */
  time_in_market_frac: number | null;
}
/**
 * Concurrency of open positions across every instrument.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiConcurrent".
 */
export interface MultiConcurrent {
  /**
   * Peak simultaneously open positions.
   */
  max_concurrent: number;
  /**
   * Time-weighted average of that count.
   */
  avg_concurrent: number | null;
  /**
   * Milliseconds with any position open.
   */
  time_with_any_position_ms: number;
}
/**
 * Exposure and concurrent-position analysis.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiExposure".
 */
export interface MultiExposure {
  /**
   * One exposure row per instrument.
   */
  per_instrument: MultiInstrumentExposure[];
  concurrent: MultiConcurrent;
}
/**
 * One position still open at the window end.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiOpenTrade".
 */
export interface MultiOpenTrade {
  /**
   * The venue-qualified instrument id.
   */
  instrument_id: string;
  /**
   * `long` or `short`.
   */
  direction: string;
  /**
   * Bar start of the entry, epoch milliseconds.
   */
  entry_time_ms: number;
  /**
   * Entry price, quote-currency units.
   */
  entry_price: number | null;
  /**
   * Positive base-asset quantity.
   */
  quantity: number | null;
  /**
   * Current or unrealised P&L as supplied.
   */
  pnl: number | null;
  /**
   * Exit-reason tag carried by the trade record.
   */
  exit_reason: string;
}
/**
 * One pooled drawdown episode. `days` is inclusive of both endpoints; `max_drawdown` and `max_drawdown_99` are PERCENT (×100), unlike the fractional drawdowns elsewhere in the bundle.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiDrawdownEpisode".
 */
export interface MultiDrawdownEpisode {
  /**
   * First bar of the episode (`YYYY-MM-DD`).
   */
  start: string;
  /**
   * Bar of the deepest decline (`YYYY-MM-DD`).
   */
  valley: string;
  /**
   * Last bar of the episode (`YYYY-MM-DD`).
   */
  end: string;
  /**
   * Duration in calendar days, inclusive of both endpoints.
   */
  days: number | null;
  /**
   * Deepest decline in the episode, in percent.
   */
  max_drawdown: number | null;
  /**
   * Deepest decline excluding the extreme 1 percent, in percent.
   */
  max_drawdown_99: number | null;
}
/**
 * One instrument's own deepest drawdown, a fraction.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiInstrumentDrawdown".
 */
export interface MultiInstrumentDrawdown {
  /**
   * The venue-qualified instrument id.
   */
  instrument_id: string;
  /**
   * Deepest point-to-trough decline, a fraction.
   */
  max_drawdown: number | null;
}
/**
 * Pooled and per-instrument drawdown analysis.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiDrawdown".
 */
export interface MultiDrawdown {
  /**
   * Deepest pooled-equity drawdown, a fraction.
   */
  pooled_max_drawdown: number | null;
  /**
   * Per-episode details of the pooled drawdown.
   */
  pooled_episodes: MultiDrawdownEpisode[];
  /**
   * One row per instrument.
   */
  per_instrument_max_drawdown: MultiInstrumentDrawdown[];
}
/**
 * One multi-run's aggregate report bundle: the frozen JSON-out contract of `crates/backtest-multi/src/bundle.rs`, pinned by its contract test. Twelve sections; every non-finite metric is null.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiBundle".
 */
export interface MultiBundle {
  meta: MultiMeta;
  headline: MultiHeadline;
  pooled_equity: MultiPooledEquity;
  /**
   * The per-symbol summary table, request order.
   */
  per_symbol: MultiPerSymbolRow[];
  /**
   * Best/worst instrument per leaderboard metric.
   */
  leaderboard: MultiLeaderboardEntry[];
  correlation: MultiCorrelation;
  contributions: MultiContributions;
  breakdown: MultiBreakdown;
  tags: MultiTags;
  exposure: MultiExposure;
  /**
   * Positions still open at the window end.
   */
  open_trades: MultiOpenTrade[];
  drawdown: MultiDrawdown;
}
/**
 * The instrument selection a multi-run asked for: explicit ids, preset-group expansions with their top-N cap, and watchlist expansions.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunSelection".
 */
export interface MultiRunSelection {
  /**
   * Explicitly selected instrument ids.
   */
  instrument_ids: string[];
  /**
   * Group ids the run expands.
   */
  group_ids: string[];
  /**
   * Membership cap handed to every group, or null.
   */
  group_top_n: number | null;
  /**
   * Watchlist ids the run expands.
   */
  watchlist_ids: string[];
}
/**
 * One instrument's slot: its kept run, its result or its failure. `run_id` deep-links the single-run the completed instrument was kept under in the backtest history; it is null when the instrument failed.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunOutcomeItem".
 */
export interface MultiRunOutcomeItem {
  /**
   * The instrument the run targeted.
   */
  instrument_id: string;
  /**
   * The single-run id the completed run was kept under; null on failure.
   */
  run_id: string | null;
  /**
   * Its Strategy Report contract (`python-scripts.schema.json#/$defs/ScriptResult`); null when it failed. Deliberately permissive here: a `$ref` to `ScriptResult` from this file (which sorts first in the type bundle) perturbs the generator's alias assignment for existing contracts. The UI consumes per-instrument results through the `run_id` deep link and `StrategyClient.getBacktestRun`, never through this field.
   */
  result: {
    [k: string]: JsonValue | undefined;
  } | null;
  /**
   * Why it failed; null when it succeeded.
   */
  error: string | null;
}
/**
 * One preset group's resolved membership, as the multi-run's resolution record keeps it (the engine names it `GroupExpansion`).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiGroupExpansion".
 */
export interface MultiGroupExpansion {
  /**
   * The group the resolver expanded.
   */
  group_id: string;
  /**
   * The membership cap the resolver was handed, or null.
   */
  top_n: number | null;
  /**
   * Resolved member ids, resolver order.
   */
  instrument_ids: string[];
  resolved_at_ms: TimestampMs;
}
/**
 * One watchlist's resolved membership, as the multi-run's resolution record keeps it.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiWatchlistExpansion".
 */
export interface MultiWatchlistExpansion {
  /**
   * The list the resolver expanded.
   */
  watchlist_id: string;
  /**
   * Resolved member ids, list order.
   */
  instrument_ids: string[];
  resolved_at_ms: TimestampMs;
}
/**
 * How a multi-run's selection expanded into instruments: the explicit selection, the group and watchlist expansions in request order, and the final de-duplicated list the runs used.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiResolution".
 */
export interface MultiResolution {
  /**
   * The explicit selection, as requested.
   */
  instrument_ids: string[];
  /**
   * Preset-group expansions, in request order.
   */
  groups: MultiGroupExpansion[];
  /**
   * Watchlist expansions, in request order.
   */
  watchlists: MultiWatchlistExpansion[];
  /**
   * The final de-duplicated instrument list the runs used.
   */
  selected: string[];
}
/**
 * One persisted multi-run with its full record (`GET /v1/backtests/multi/{run_id}`). `aggregate` is null when no instrument completed; `resolution` is null before the runs resolved it.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRun".
 */
export interface MultiRun {
  run_id: MultiRunId;
  /**
   * The script every instrument ran.
   */
  script_id: string;
  /**
   * Pinned script version, 0 for catalog scripts.
   */
  version: number;
  /**
   * Language the script runs in.
   */
  language: string;
  /**
   * The chart timeframe of the runs.
   */
  timeframe: string;
  /**
   * Requested window start, or null.
   */
  from_ms: number | null;
  /**
   * Requested window end, or null.
   */
  to_ms: number | null;
  status: MultiRunStatus;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
  /**
   * Job-level failure reason, otherwise null.
   */
  error: string | null;
  /**
   * The per-instrument run settings: limit, initial equity, commission and slippage, account currency, rf and, when the request carried them, the strategy properties every run used.
   */
  settings: {
    [k: string]: JsonValue | undefined;
  };
  /**
   * The script input values the runs used.
   */
  inputs: {
    [k: string]: JsonValue | undefined;
  };
  selection: MultiRunSelection;
  /**
   * How the selection expanded; null before the runs resolved it.
   */
  resolution: MultiResolution | null;
  /**
   * The aggregate's annualisation convention; null when no instrument completed.
   */
  periods_per_year: number | null;
  /**
   * One entry per selected instrument, in run order.
   */
  outcomes: MultiRunOutcomeItem[];
  /**
   * The aggregate report bundle; null when no instrument completed.
   */
  aggregate: MultiBundle | null;
  /**
   * Pooling and convention warnings of the run.
   */
  warnings: string[];
}
/**
 * One multi-run as the history list shows it (`GET /v1/backtests/multi`).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunItem".
 */
export interface MultiRunItem {
  run_id: MultiRunId;
  /**
   * The script every instrument ran.
   */
  script_id: string;
  /**
   * Pinned script version, 0 for catalog scripts.
   */
  version: number;
  /**
   * Language the script runs in.
   */
  language: string;
  /**
   * The chart timeframe of the runs.
   */
  timeframe: string;
  /**
   * Requested window start, or null.
   */
  from_ms: number | null;
  /**
   * Requested window end, or null.
   */
  to_ms: number | null;
  status: MultiRunStatus;
  /**
   * Instruments the selection resolved to; 0 before the resolution.
   */
  instruments: number;
  /**
   * Instruments whose run completed.
   */
  completed: number;
  /**
   * Instruments captured as errors.
   */
  failed: number;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
  /**
   * Job-level failure reason, otherwise null.
   */
  error: string | null;
}
/**
 * Answer of `GET /v1/backtests/multi`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunList".
 */
export interface MultiRunList {
  /**
   * The tenant's persisted multi-runs, newest first.
   */
  runs: MultiRunItem[];
}
/**
 * Answer of `POST /v1/backtests/multi` (202): the new multi-run id to poll.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunLaunch".
 */
export interface MultiRunLaunch {
  run_id: MultiRunId;
  /**
   * The resolved script id.
   */
  script_id: string;
  /**
   * The pinned script version, 0 for catalog scripts.
   */
  version: number;
  /**
   * Always `pending` at launch.
   */
  status: 'pending';
  created_at_ms: TimestampMs;
}
/**
 * Body of `POST /v1/backtests/multi`. The selection is the union of explicit ids, preset-group expansions and watchlist expansions, de-duplicated in that order; at least one source must be non-empty (a validator JSON Schema cannot express). Per-instrument runs reuse the single-run settings unchanged.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MultiRunRequest".
 */
export interface MultiRunRequest {
  /**
   * Tenant slug, `builtin:<id>` or `plugin:<entry>:<id>`.
   */
  script_id: string;
  /**
   * Pinned script version, or latest when omitted.
   */
  version?: number | null;
  tf: Timeframe;
  /**
   * Maximum closed bars per instrument run.
   */
  limit?: number;
  /**
   * Optional inclusive UTC epoch millisecond window start.
   */
  from_ms?: number | null;
  /**
   * Optional exclusive UTC epoch millisecond window end.
   */
  to_ms?: number | null;
  /**
   * JSON input values overriding the version's defaults.
   */
  inputs?: {
    [k: string]: JsonValue | undefined;
  };
  /**
   * Positive initial simulated cash per instrument.
   */
  initial_equity?: number;
  /**
   * Commission in basis points per simulated fill.
   */
  commission_bps?: number;
  /**
   * Adverse slippage in basis points per fill.
   */
  slippage_bps?: number;
  /**
   * A strategy's `strategy()` properties to replace for every instrument run, as the Strategy Tester's Properties (initial capital, commission type and value, tick slippage, order size, pyramiding, margin, recalculation and fill overrides), over a Pine strategy's declaration or a Python strategy's `PROPERTIES`; ignored for other scripts. The single-run `ScriptRun.strategy_properties` field with the same JSON bounds; null keeps the script's values.
   */
  strategy_properties?: {
    [k: string]: JsonValue | undefined;
  } | null;
  /**
   * Explicitly selected instrument ids.
   */
  instrument_ids?: InstrumentId[];
  /**
   * Preset group ids to expand through the resolver.
   */
  group_ids?: string[];
  /**
   * Optional membership cap handed to every group resolver call (top-N style groups).
   */
  group_top_n?: number | null;
  /**
   * Watchlist ids to expand through the resolver.
   */
  watchlist_ids?: string[];
  /**
   * Currency code every equity curve is pooled in.
   */
  account_currency?: string;
  /**
   * Annualised risk-free rate; zero disables the adjustment.
   */
  rf?: number;
}
/**
 * One preset group as the catalogue lists it. `rule_kind` is how membership resolves: `static_ids`, `top_n_by_market_cap`, `index_constituents` or `asset_class_filter`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PresetSummary".
 */
export interface PresetSummary {
  /**
   * Stable preset id such as `crypto-top-n`.
   */
  group_id: string;
  /**
   * Human-readable name.
   */
  name: string;
  /**
   * One line on what the group covers.
   */
  description: string;
  /**
   * How membership resolves.
   */
  rule_kind: string;
}
/**
 * A saved user group. `revision` grows by one on every change; `description` is empty when unset; `instrument_ids` is empty for a preset reference.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "UserGroup".
 */
export interface UserGroup {
  group_id: UserGroupId;
  /**
   * Group name, 1 to 64 characters.
   */
  name: string;
  /**
   * Free text; empty when unset.
   */
  description: string;
  /**
   * Preset the group mirrors, or null.
   */
  preset_id: string | null;
  /**
   * Explicit members in order; empty for a preset reference.
   *
   * @maxItems 1000
   */
  instrument_ids: InstrumentId[];
  /**
   * Grows by one on every change.
   */
  revision: number;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
}
/**
 * Body of `POST /v1/instrument-groups` and its `PUT`. Exactly one of `instrument_ids` or `preset_id` is required; on `PUT` a `revision` newer than the stored one answers 409 `CONFLICT`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "UserGroupInput".
 */
export interface UserGroupInput {
  /**
   * Group name, 1 to 64 characters.
   */
  name: string;
  /**
   * Free text; null keeps the stored one on a `PUT`.
   */
  description?: string | null;
  /**
   * Preset the group mirrors, or null for an explicit set.
   */
  preset_id?: string | null;
  /**
   * Explicit member ids; null keeps the stored source on a `PUT`.
   */
  instrument_ids?: InstrumentId[] | null;
  /**
   * On `PUT`, the revision the change was made from; a newer stored revision answers 409.
   */
  revision?: number | null;
}
/**
 * The group catalogue for one caller (`GET /v1/instrument-groups`).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentGroupList".
 */
export interface InstrumentGroupList {
  /**
   * System presets in the crate's declaration order.
   */
  presets: PresetSummary[];
  /**
   * The caller's own groups, oldest first.
   */
  user_groups: UserGroup[];
  as_of_ms: TimestampMs;
}
/**
 * One resolved group (`GET /v1/instrument-groups/{group_id}/instruments?top_n=`). `rule` is the rule snapshot as it resolved, straight from the Rust resolver: `{kind: static_ids, ids}`, `{kind: top_n_by_market_cap, default_n}`, `{kind: index_constituents}` or `{kind: asset_class_filter, asset_classes, market_types, venues}`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ResolvedGroup".
 */
export interface ResolvedGroup {
  /**
   * The group the members were resolved for.
   */
  group_id: string;
  /**
   * Resolved instrument ids in the resolver's order.
   */
  members: InstrumentId[];
  resolved_at_ms: TimestampMs;
  /**
   * The rule snapshot as it resolved.
   */
  rule: {
    [k: string]: JsonValue | undefined;
  };
}
/**
 * One trading session [open_ms, close_ms).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TradingSession".
 */
export interface TradingSession {
  /**
   * Exchange-local trading date.
   */
  day: string;
  open_ms: TimestampMs;
  close_ms: TimestampMs;
}
/**
 * Validation failure for one request field.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FieldError".
 */
export interface FieldError {
  field: string;
  message: string;
}
/**
 * One problem in a user script's source, at a 1-based line and column of the script the editor shows. Validation and run errors of tenant scripts carry a list of them; the first one also fills the single legacy error message.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptDiagnostic".
 */
export interface ScriptDiagnostic {
  /**
   * How serious the problem is.
   */
  severity: 'error' | 'warning' | 'info';
  /**
   * Plain-language explanation, such as `ValueError: length must be positive`.
   */
  message: string;
  /**
   * 1-based line of the script source.
   */
  line: number;
  /**
   * 1-based column, in characters, on `line`.
   */
  column: number;
  /**
   * 1-based last line of the marked range, or null for a point.
   */
  end_line?: number | null;
  /**
   * 1-based column just past the marked range on `end_line`, or null.
   */
  end_column?: number | null;
  /**
   * Short machine-readable kind, such as `SyntaxError`, `ValueError` or `ScriptStructure`, or null.
   */
  code?: string | null;
}
/**
 * Bounded output a script printed during one run (standard output and standard error, in order). The runner keeps at most 200 lines and 16 KiB; `truncated` says that later output was dropped.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptConsole".
 */
export interface ScriptConsole {
  /**
   * Printed lines without their line breaks, oldest first.
   *
   * @maxItems 200
   */
  lines: string[];
  /**
   * Whether output beyond the line or byte limit was dropped.
   */
  truncated: boolean;
}
/**
 * Uniform error body for every REST endpoint.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ErrorResponse".
 */
export interface ErrorResponse {
  code: ErrorCode;
  message: string;
  trace_id: string;
  retryable: boolean;
  field_errors: FieldError[];
  source_status?: string | null;
  /**
   * Script validation and run errors only: the problems found, each at a line of the script, first one first. `message` repeats the first one's message for older clients.
   *
   * @maxItems 20
   */
  diagnostics?:
    | []
    | [ScriptDiagnostic]
    | [ScriptDiagnostic, ScriptDiagnostic]
    | [ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic]
    | [ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic, ScriptDiagnostic]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ]
    | [
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
        ScriptDiagnostic,
      ];
  /**
   * Script run errors only: what the script printed before it failed, or null.
   */
  console?: ScriptConsole | null;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StopLossSpec".
 */
export interface StopLossSpec {
  trigger: DecimalString;
  basis: PriceBasis;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TakeProfitSpec".
 */
export interface TakeProfitSpec {
  trigger: DecimalString;
  fraction: NonNegativeDecimalString;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Bracket".
 */
export interface Bracket {
  stop_loss?: StopLossSpec | null;
  /**
   * @maxItems 4
   */
  take_profit?:
    | []
    | [TakeProfitSpec]
    | [TakeProfitSpec, TakeProfitSpec]
    | [TakeProfitSpec, TakeProfitSpec, TakeProfitSpec]
    | [TakeProfitSpec, TakeProfitSpec, TakeProfitSpec, TakeProfitSpec];
}
/**
 * Client-submitted draft. The server assigns intent_id, tenant, user and client_order_id and re-runs every risk check.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderIntentRequest".
 */
export interface OrderIntentRequest {
  account_id: string;
  instrument_id: InstrumentId;
  side: OrderSide;
  position_effect: PositionEffect;
  order_type: OrderType;
  quantity_base: NonNegativeDecimalString;
  limit_price?: DecimalString | null;
  trigger_price?: DecimalString | null;
  trigger_basis?: PriceBasis | null;
  time_in_force: TimeInForce;
  reduce_only: boolean;
  margin_mode?: MarginMode;
  leverage?: NonNegativeDecimalString | null;
  bracket?: Bracket | null;
  mode: OrderMode;
  source: IntentSource;
  strategy_version_id?: string | null;
  signal_id?: string | null;
  expires_at_ms?: TimestampMs | null;
  /**
   * Token from /v1/orders/preview binding the confirmed parameters. Required for manual LIVE submissions.
   */
  preview_token?: string | null;
  /**
   * Securities only: allow execution outside regular trading hours (Interactive Brokers outsideRth; limit and stop-limit orders). Omitted when false.
   */
  outside_rth?: boolean;
}
/**
 * Immutable server-side intent.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderIntent".
 */
export interface OrderIntent {
  /**
   * UUIDv7 generated server-side.
   */
  intent_id: string;
  tenant_id: string;
  user_id: string;
  idempotency_key: string;
  client_order_id: string;
  created_at_ms: TimestampMs;
  request: OrderIntentRequest;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "RiskCheckResult".
 */
export interface RiskCheckResult {
  check: string;
  domain: RiskDomain;
  outcome: 'PASS' | 'FAIL' | 'WARN' | 'SKIP' | 'UNKNOWN';
  code?: ErrorCode | null;
  message: string;
  observed?: string | null;
  limit?: string | null;
}
/**
 * Deny-by-default policy pipeline verdict. Any FAIL or UNKNOWN on a mandatory check blocks new exposure.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "RiskDecision".
 */
export interface RiskDecision {
  decision: 'ALLOW' | 'REJECT' | 'BLOCK' | 'PAUSE';
  checks: RiskCheckResult[];
  policy_version: string;
  evaluated_at_ms: TimestampMs;
  reservation_id?: string | null;
}
/**
 * Whether protective orders are venue-native. Server-side software stops are never presented as guaranteed.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ProtectionInfo".
 */
export interface ProtectionInfo {
  native_stop_loss: boolean;
  native_take_profit: boolean;
  note: string;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderPreview".
 */
export interface OrderPreview {
  allowed: boolean;
  normalized: OrderIntentRequest;
  notional: DecimalString;
  estimated_fee: DecimalString;
  estimated_slippage_pct?: DecimalString | null;
  margin_required: DecimalString;
  mark_price?: DecimalString | null;
  best_bid?: DecimalString | null;
  best_ask?: DecimalString | null;
  risk: RiskDecision;
  warnings: string[];
  preview_token: string;
  expires_at_ms: TimestampMs;
  protection: ProtectionInfo;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Order".
 */
export interface Order {
  order_id: string;
  intent_id: string;
  tenant_id: string;
  account_id: string;
  instrument_id: InstrumentId;
  client_order_id: string;
  exchange_order_id?: string | null;
  parent_order_id?: string | null;
  mode: OrderMode;
  role: OrderRole;
  side: OrderSide;
  order_type: OrderType;
  time_in_force: TimeInForce;
  quantity_base: NonNegativeDecimalString;
  filled_base: NonNegativeDecimalString;
  avg_fill_price?: DecimalString | null;
  limit_price?: DecimalString | null;
  trigger_price?: DecimalString | null;
  reduce_only: boolean;
  state: OrderState;
  state_reason?: string | null;
  strategy_version_id?: string | null;
  signal_id?: string | null;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
  version: number;
}
/**
 * Result of POST /v1/orders/intents. A repeated Idempotency-Key returns the original response with replayed=true.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SubmitIntentResponse".
 */
export interface SubmitIntentResponse {
  intent: OrderIntent;
  risk: RiskDecision;
  orders: Order[];
  replayed: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AmendRequest".
 */
export interface AmendRequest {
  limit_price?: DecimalString | null;
  trigger_price?: DecimalString | null;
  quantity_base?: NonNegativeDecimalString | null;
  expected_version?: number;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Fill".
 */
export interface Fill {
  fill_id: string;
  order_id: string;
  account_id: string;
  instrument_id: InstrumentId;
  exchange_fill_id: string;
  side: OrderSide;
  price: DecimalString;
  quantity_base: NonNegativeDecimalString;
  fee: DecimalString;
  fee_asset: string;
  liquidity: 'maker' | 'taker';
  ts_ms: TimestampMs;
  mode: OrderMode;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Position".
 */
export interface Position {
  position_id: string;
  account_id: string;
  instrument_id: InstrumentId;
  side: 'long' | 'short' | 'flat';
  quantity_base: NonNegativeDecimalString;
  entry_price?: DecimalString | null;
  mark_price?: DecimalString | null;
  unrealized_pnl?: DecimalString | null;
  realized_pnl: DecimalString;
  liquidation_price?: DecimalString | null;
  margin?: DecimalString | null;
  leverage?: DecimalString | null;
  funding_accrued?: DecimalString | null;
  mode: OrderMode;
  stale: boolean;
  as_of_ms: TimestampMs;
}
/**
 * What the venue adapter can do for this account, negotiated at runtime. Unsupported features are rejected, never emulated silently.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TradingCapabilities".
 */
export interface TradingCapabilities {
  venue: TradingVenue;
  status: TradingStatus;
  order_types: OrderType[];
  time_in_force: TimeInForce[];
  native_reduce_only: boolean;
  native_stop_loss: boolean;
  native_take_profit: boolean;
  native_oco: boolean;
  amend: boolean;
  batch: boolean;
  position_modes: ('ONE_WAY' | 'HEDGE')[];
  margin_modes: MarginMode[];
  client_order_id: boolean;
  query_by_client_id: boolean;
  notes: string[];
  /**
   * Exchange venues this broker (or paper account) routes securities to, e.g. ibkr -> nasdaq, nyse, cboe; sinopac and cathay -> twse, tpex. Empty for crypto venues, which trade their own instruments.
   */
  tradable_venues?: Venue[];
  /**
   * Securities trade from cash: no leverage and no margin modes.
   */
  cash_account?: boolean;
  /**
   * Securities may be sold short; false means long-only (sells are limited to shares held).
   */
  short_selling?: boolean;
  /**
   * Orders may carry an outside-regular-trading-hours flag (Interactive Brokers).
   */
  outside_rth?: boolean;
  /**
   * Intraday odd-lot orders (1 to board_lot-1 shares; TWSE limit ROD only, e.g. Shioaji order_lot IntradayOdd).
   */
  odd_lot?: boolean;
  /**
   * The broker queues DAY market orders placed while the exchange is closed for the next open; Joseph additionally requires configuration to allow it.
   */
  queue_market_when_closed?: boolean;
  /**
   * The account is a broker paper/simulation environment (IBKR paper account, Shioaji simulation) or the Joseph simulator.
   */
  simulation?: boolean;
  /**
   * Settlement currencies of the account, e.g. USD or TWD.
   */
  currencies?: string[];
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AccountSummary".
 */
export interface AccountSummary {
  account_id: string;
  tenant_id: string;
  venue: TradingVenue;
  label: string;
  status: AccountStatus;
  /**
   * Order modes currently permitted for this account.
   */
  modes: OrderMode[];
  equity?: DecimalString | null;
  available_margin?: DecimalString | null;
  currency: string;
  positions: Position[];
  open_orders: Order[];
  capabilities: TradingCapabilities;
  health: HealthState;
  stale: boolean;
  last_sync_ms: TimestampMs | null;
  /**
   * Settled cash of a securities or paper account, when known.
   */
  settled_cash?: DecimalString | null;
  /**
   * Net cash awaiting settlement (TWSE T+2, US T+1); negative when purchases are payable.
   */
  unsettled_cash?: DecimalString | null;
  /**
   * End of the server-side LIVE arming of this account (POST /v1/accounts/{account_id}/live-consent). Manual LIVE orders (ticket, chart, quick trade) need an unexpired, unrevoked arming; `null` when the account is not armed.
   */
  live_armed_until_ms?: TimestampMs | null;
}
/**
 * Arms manual LIVE orders on one verified (LIVE-capable) account for a bounded time: `POST /v1/accounts/{account_id}/live-consent`. The step-up code is verified exactly like the AUTO_LIVE consent of a deployment. `DELETE` on the same path disarms. Both return the `AccountSummary`.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AccountLiveConsentRequest".
 */
export interface AccountLiveConsentRequest {
  /**
   * Step-up (TOTP) code verified by the execution engine.
   */
  step_up_code: string;
  /**
   * Explicit acknowledgement that orders use real money.
   */
  acknowledge_risk: true;
  /**
   * Arming lifetime. Defaults to, and may not exceed, the server's JOSEPH_LIVE_ARM_MAX_MS (8 hours unless configured; never more than 24 hours).
   */
  duration_ms?: number;
}
/**
 * Engaging blocks new opening orders. Cancelling and flattening are separate explicit options.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "KillSwitchRequest".
 */
export interface KillSwitchRequest {
  scope: KillSwitchScope;
  target_id?: string | null;
  engage: boolean;
  cancel_open_orders: boolean;
  flatten_positions: boolean;
  reason: string;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "KillSwitchState".
 */
export interface KillSwitchState {
  scope: KillSwitchScope;
  target_id?: string | null;
  engaged: boolean;
  cancel_open_orders: boolean;
  flatten_positions: boolean;
  reason: string;
  actor: string;
  changed_at_ms: TimestampMs;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "KillSwitchList".
 */
export interface KillSwitchList {
  switches: KillSwitchState[];
}
/**
 * Append-only, hash-chained audit record.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AuditEvent".
 */
export interface AuditEvent {
  event_id: string;
  tenant_id: string;
  account_id?: string | null;
  actor: string;
  action: string;
  entity_type: string;
  entity_id: string;
  trace_id: string;
  ts_ms: TimestampMs;
  payload: {};
  prev_hash: string;
  hash: string;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AuditEventList".
 */
export interface AuditEventList {
  events: AuditEvent[];
  chain_valid: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DeploymentLimits".
 */
export interface DeploymentLimits {
  max_notional: NonNegativeDecimalString;
  max_open_positions: number;
  max_daily_loss: NonNegativeDecimalString;
  allowed_instruments: InstrumentId[];
  max_leverage: NonNegativeDecimalString;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SizingModel".
 */
export interface SizingModel {
  model: 'RISK_PCT' | 'FIXED_QTY';
  risk_pct?: NonNegativeDecimalString;
  fixed_qty?: NonNegativeDecimalString;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "LiveConsent".
 */
export interface LiveConsent {
  consented_at_ms: TimestampMs;
  expires_at_ms: TimestampMs;
  scope_hash: string;
  actor: string;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DeploymentRequest".
 */
export interface DeploymentRequest {
  strategy_version_id: string;
  account_id: string;
  mode: 'PAPER' | 'SHADOW' | 'AUTO_LIVE';
  limits: DeploymentLimits;
  sizing: SizingModel;
}
/**
 * Binding of one immutable strategy version to one account. AUTO_LIVE stays PENDING_CONSENT until scoped consent, step-up and the global live gate all pass.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Deployment".
 */
export interface Deployment {
  deployment_id: string;
  tenant_id: string;
  strategy_version_id: string;
  account_id: string;
  mode: 'PAPER' | 'SHADOW' | 'AUTO_LIVE';
  state: 'ENABLED' | 'DISABLED' | 'PENDING_CONSENT' | 'REVOKED';
  limits: DeploymentLimits;
  sizing: SizingModel;
  live_consent?: LiveConsent | null;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderList".
 */
export interface OrderList {
  orders: Order[];
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FillList".
 */
export interface FillList {
  fills: Fill[];
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PositionList".
 */
export interface PositionList {
  positions: Position[];
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AccountList".
 */
export interface AccountList {
  accounts: AccountSummary[];
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DeploymentList".
 */
export interface DeploymentList {
  deployments: Deployment[];
}
/**
 * Close or reduce a position with a reduce-only order. Never reverses the position.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ClosePositionRequest".
 */
export interface ClosePositionRequest {
  fraction: NonNegativeDecimalString;
  order_type: 'market' | 'limit';
  limit_price?: DecimalString | null;
  preview_token?: string | null;
}
/**
 * Structured identity of a tradable contract. Never key solely on a symbol such as BTCUSDT.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentKey".
 */
export interface InstrumentKey {
  venue: Venue;
  market_type: MarketType;
  venue_market_id: string;
  canonical_base: string;
  quote: string;
  settlement: string;
  instrument_version: number;
}
/**
 * One rung of a price-dependent tick ladder: prices at or above min_price move in tick_size steps.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TickStep".
 */
export interface TickStep {
  min_price: NonNegativeDecimalString;
  tick_size: NonNegativeDecimalString;
}
/**
 * Venue instrument with precision and contract metadata.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Instrument".
 */
export interface Instrument {
  instrument_id: InstrumentId;
  key: InstrumentKey;
  display_symbol: string;
  tick_size: NonNegativeDecimalString;
  lot_size: NonNegativeDecimalString;
  min_qty: NonNegativeDecimalString;
  max_qty?: NonNegativeDecimalString | null;
  min_notional?: NonNegativeDecimalString | null;
  contract_multiplier: NonNegativeDecimalString;
  linear: boolean;
  status: InstrumentStatus;
  funding_interval_hours?: number | null;
  max_leverage?: NonNegativeDecimalString | null;
  asset_class: AssetClass;
  source: string;
  as_of_ms: TimestampMs;
  calendar?: CalendarId;
  /**
   * Exchange that lists a security, e.g. `Nasdaq`, `NYSE Arca`, `Cboe BZX`, `TWSE`, `TPEx`; null for crypto.
   */
  listing_exchange?: string | null;
  /**
   * Price-dependent ticks (TWSE, TPEx). Empty when tick_size applies at every price.
   */
  tick_ladder?: TickStep[];
  /**
   * Daily price limit from the reference price in percent (TWSE and TPEx 10); null when unlimited.
   */
  price_limit_pct?: NonNegativeDecimalString | null;
  /**
   * Shares per board lot (TWSE and TPEx 1000); null when orders are in single units.
   */
  board_lot?: NonNegativeDecimalString | null;
  /**
   * Issuer or series name in English, e.g. `Taiwan Semiconductor Manufacturing` or `US 10-Year Treasury par yield`; null when the venue publishes none (crypto).
   */
  name?: string | null;
  /**
   * Name in the listing market's language, e.g. `台積電` on TWSE, `環球晶` on TPEx; null when none.
   */
  local_name?: string | null;
}
/**
 * Trading sessions of a calendar overlapping [from_ms, to_ms). Empty for 24x7 markets, which never close.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SessionList".
 */
export interface SessionList {
  calendar: CalendarId;
  sessions: TradingSession[];
  from_ms: TimestampMs;
  to_ms: TimestampMs;
}
/**
 * Spans of an instrument's display symbol, name and local name that matched the search text, in order and without overlaps. A field without a match is left out.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentHighlight".
 */
export interface InstrumentHighlight {
  display_symbol?: TextSpan[];
  name?: TextSpan[];
  local_name?: TextSpan[];
}
/**
 * Instrument search results, best match first. `highlights` is present when the search had text: for each listed instrument whose display symbol, name or local name matched, the matched spans.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InstrumentList".
 */
export interface InstrumentList {
  instruments: Instrument[];
  as_of_ms: TimestampMs;
  highlights?: {
    [k: string]: InstrumentHighlight | undefined;
  };
}
/**
 * OHLCV bar over the half-open interval [start_ms, end_ms). Only is_final bars may confirm signals. Corrections increment revision.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Candle".
 */
export interface Candle {
  instrument_id: InstrumentId;
  timeframe: Timeframe;
  start_ms: TimestampMs;
  end_ms: TimestampMs;
  open: DecimalString;
  high: DecimalString;
  low: DecimalString;
  close: DecimalString;
  base_volume: NonNegativeDecimalString;
  quote_turnover?: NonNegativeDecimalString | null;
  trade_count?: number | null;
  /**
   * Base volume of trades whose aggressor bought (venue-published or summed from the venue's public trades). Enables true volume delta; null when the venue publishes neither.
   */
  taker_buy_base_volume?: NonNegativeDecimalString | null;
  /**
   * How taker_buy_base_volume was obtained; null when it is null.
   */
  taker_buy_method?: BuyVolumeMethod | null;
  is_final: boolean;
  revision: number;
  /**
   * Origin such as `binance.rest`, `binance.ws`, `replay`, `mock`.
   */
  source: string;
  feed_state: FeedState;
  received_at_ms: TimestampMs;
  event_ts_ms?: TimestampMs | null;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TimeGap".
 */
export interface TimeGap {
  from_ms: TimestampMs;
  to_ms: TimestampMs;
}
/**
 * Historical candles response with provenance and detected gaps.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CandleBatch".
 */
export interface CandleBatch {
  schema_version: 1;
  instrument_id: InstrumentId;
  timeframe: Timeframe;
  candles: Candle[];
  feed_state: FeedState;
  source: string;
  as_of_ms: TimestampMs;
  complete: boolean;
  gaps: TimeGap[];
  price_adjustment?: PriceAdjustment;
  price_adjustment_epoch_ms?: TimestampMs;
  price_adjustment_refresh_after_ms?: TimestampMs;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Trade".
 */
export interface Trade {
  instrument_id: InstrumentId;
  trade_id: string;
  venue_event_ts_ms: TimestampMs;
  received_at_ms: TimestampMs;
  price: DecimalString;
  base_quantity: NonNegativeDecimalString;
  quote_quantity?: NonNegativeDecimalString | null;
  aggressor_side: 'buy' | 'sell' | 'unknown';
  is_aggregated: boolean;
}
/**
 * Order book built from a snapshot plus validated increments. A stale book must never price real slippage.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OrderBook".
 */
export interface OrderBook {
  instrument_id: InstrumentId;
  venue_sequence?: number | null;
  snapshot_ts_ms: TimestampMs;
  received_at_ms: TimestampMs;
  bids: BookLevel[];
  asks: BookLevel[];
  depth: number;
  stale: boolean;
  source: string;
  checksum_verified?: boolean | null;
}
/**
 * Funding rate. normalized_8h_pct = rate * 100 * 8 / interval_hours, for comparison only.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Funding".
 */
export interface Funding {
  instrument_id: InstrumentId;
  rate: DecimalString;
  interval_hours: number;
  normalized_8h_pct: DecimalString;
  kind: FundingKind;
  effective_time_ms: TimestampMs;
  next_funding_ms?: TimestampMs | null;
  source: string;
  as_of_ms: TimestampMs;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "OpenInterest".
 */
export interface OpenInterest {
  instrument_id: InstrumentId;
  base_quantity: NonNegativeDecimalString;
  notional_usd: NonNegativeDecimalString;
  mark_price?: DecimalString | null;
  source: string;
  as_of_ms: TimestampMs;
}
/**
 * Latest market state for one instrument. Mark, last and index are separate fields; missing values are null, never zero.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MarketSnapshot".
 */
export interface MarketSnapshot {
  instrument_id: InstrumentId;
  last?: DecimalString | null;
  mark?: DecimalString | null;
  index?: DecimalString | null;
  best_bid?: DecimalString | null;
  best_ask?: DecimalString | null;
  spread_pct?: DecimalString | null;
  turnover_24h_quote?: NonNegativeDecimalString | null;
  volume_24h_base?: NonNegativeDecimalString | null;
  change_24h_pct?: DecimalString | null;
  funding?: Funding | null;
  open_interest?: OpenInterest | null;
  feed_state: FeedState;
  source: string;
  as_of_ms: TimestampMs;
  data_age_ms: number;
  stale: boolean;
}
/**
 * Why one instrument of a batch has no snapshot: the error `GET /v1/market/snapshot` answers for it.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SnapshotFailure".
 */
export interface SnapshotFailure {
  instrument_id: string;
  status: number;
  code: ErrorCode;
  message: string;
}
/**
 * Snapshots of up to 50 instruments in one request (`GET /v1/market/snapshots`), in request order; an instrument without one is listed under `failures` instead.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MarketSnapshotList".
 */
export interface MarketSnapshotList {
  snapshots: MarketSnapshot[];
  failures: SnapshotFailure[];
  as_of_ms: TimestampMs;
}
/**
 * Observable health of one venue feed. Fallbacks are always visible here.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FeedHealth".
 */
export interface FeedHealth {
  venue: Venue;
  state: HealthState;
  feed_mode: FeedMode;
  feed_state: FeedState;
  transport: Transport;
  last_message_ms?: TimestampMs | null;
  lag_ms?: number | null;
  reconnects: number;
  gaps_detected: number;
  last_error?: string | null;
  as_of_ms: TimestampMs;
}
/**
 * Market-data features a venue adapter actually implements. Unsupported is false, never faked.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MarketDataCapabilities".
 */
export interface MarketDataCapabilities {
  rest_history: boolean;
  native_ws_candles: boolean;
  native_ws_trades: boolean;
  native_ws_book: boolean;
  book_snapshot: boolean;
  open_interest: boolean;
  funding: boolean;
  trades_history: boolean;
  /**
   * The venue's klines (1m and above) carry taker_buy_base_volume, so true delta is available on every timeframe. Seconds bars built from trades (trade_built_timeframes) carry it on every venue regardless of this flag.
   */
  taker_volume?: boolean;
  /**
   * 1m-and-above bars fully covered by recorded public trades carry a true delta summed from the trades' aggressor side, although the venue's klines carry none.
   */
  trade_delta?: boolean;
  /**
   * The market publishes no aggressor side (stock exchanges); buy volume is classified from trades against the prevailing quote (taker_buy_method = classified).
   */
  classified_delta?: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "VenueCapabilities".
 */
export interface VenueCapabilities {
  venue: Venue;
  display_name: string;
  market_types: MarketType[];
  market_data: MarketDataCapabilities;
  timeframes: Timeframe[];
  /**
   * Subset of timeframes the engine builds from the venue's public trade stream (seconds bars), because the venue publishes no such klines. History is limited to what the venue's trade history endpoint returns.
   */
  trade_built_timeframes?: Timeframe[];
  /**
   * Subset of timeframes the engine aggregates from a shorter native timeframe that tiles it exactly (e.g. 1M from 1d where the venue publishes no monthly bars).
   */
  aggregated_timeframes?: Timeframe[];
  calendar?: CalendarId;
  /**
   * Delay of the data this deployment is entitled to (e.g. 900000 on a free consolidated feed); null when real time.
   */
  data_delay_ms?: number | null;
  /**
   * The data source needs an API key (e.g. Alpaca for Nasdaq/NYSE).
   */
  requires_credentials?: boolean;
  /**
   * Whether that key is configured on this deployment (true when none is required).
   */
  credentials_configured?: boolean;
  notes: string[];
  docs_url: string;
  verified_at_ms?: TimestampMs | null;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "VenueStatus".
 */
export interface VenueStatus {
  capabilities: VenueCapabilities;
  health: FeedHealth;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "VenueStatusList".
 */
export interface VenueStatusList {
  venues: VenueStatus[];
  as_of_ms: TimestampMs;
}
/**
 * Evaluation progress of one activated instrument.
 *
 * Attributes:
 *     last_processed_ms: Newest bar close already turned into signals or
 *         skipped; bars at or before it are never signalled.
 *     last_error: Last evaluation error, None after a clean pass.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ActivationInstrumentStatus".
 */
export interface ActivationInstrumentStatus {
  last_error?: LastError;
  last_processed_ms: LastProcessedMs;
}
/**
 * Persistent alert evaluation state and visible diagnostics.
 *
 * The fields after ``title`` were added after the first release; they
 * come last so a stored job of the first release gains them by appending
 * (migration 0002) and stays exactly this model's JSON.
 *
 * Attributes:
 *     job_id: Opaque tenant-owned alert identifier.
 *     created_at_ms: Creation time in UTC epoch milliseconds.
 *     last_processed_ms: Latest successfully evaluated bar close of a
 *         bar-close job; the save time (when the job was armed) of a live
 *         job.
 *     last_error: Visible missing-data, provider or user-code failure, if any.
 *     last_checked_ms: Last evaluation attempt in UTC epoch milliseconds.
 *     emitted: Number of times the job fired (signals recorded).
 *     source_hash: Source identity pinned at save; a catalog script whose
 *         installed source changed is not evaluated until saved again.
 *         Price alerts hash their condition.
 *     title: Display name of the condition script, or the price
 *         condition's summary, at save.
 *     condition: script or price, as in ``AlertJobInput``.
 *     price: The price condition of a price alert.
 *     frequency: How often the job fires, as in ``AlertJobInput``.
 *     expires_ms: Expiry, UTC epoch milliseconds, or None.
 *     message: Notification template, as in ``AlertJobInput``.
 *     state: active, triggered (an only-once job that fired) or expired.
 *         Saving the job makes it active again.
 *     last_fired_ms: When the job last fired, UTC epoch milliseconds.
 *     fired_bar_ms: Start of the bar of the last fire, so a once-per-bar
 *         job fires once per bar across restarts.
 *     study: The study condition, as in ``AlertJobInput``; left out when
 *         None, so jobs saved without it keep their stored JSON.
 *     sound: The Terminal's sound, as in ``AlertJobInput``; left out when
 *         None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertJob".
 */
export interface AlertJob {
  condition?: Condition;
  created_at_ms: CreatedAtMs;
  emitted?: Emitted;
  enabled?: Enabled;
  expires_ms?: ExpiresMs;
  fired_bar_ms?: FiredBarMs;
  frequency?: Frequency;
  history_bars?: HistoryBars;
  inputs?: Inputs;
  instrument_id: InstrumentId1;
  job_id: JobId;
  last_checked_ms?: LastCheckedMs;
  last_error?: LastError1;
  last_fired_ms?: LastFiredMs;
  last_processed_ms: LastProcessedMs1;
  message?: Message;
  price?: PriceCondition | null;
  script_id?: ScriptId;
  sound?: AlertSound | null;
  source_hash?: SourceHash;
  state?: State;
  study?: StudyCondition | null;
  subscription_ids?: SubscriptionIds;
  tf: Timeframe;
  title?: Title;
  version?: Version;
}
export interface Inputs {
  [k: string]: JsonValue | undefined;
}
/**
 * A quick price alert: a bar source compared with a fixed value.
 *
 * Attributes:
 *     operator: crossing, crossing_up, crossing_down, greater_than or
 *         less_than. A crossing needs the source to come from the other
 *         side of the value.
 *     value: The level, a decimal string.
 *     source: Bar value watched: close (the last price), open, high,
 *         low, hl2, hlc3 or ohlc4.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PriceCondition".
 */
export interface PriceCondition {
  operator: Operator;
  source?: Source;
  value: Value;
}
/**
 * The Terminal's sound for one alert; the server only stores it.
 *
 * Attributes:
 *     tone: The tone, or None for the Terminal's default tone.
 *     repeat: Plays, 0 meaning until the user stops it, or None for the
 *         Terminal's default.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertSound".
 */
export interface AlertSound {
  repeat?: Repeat;
  tone?: Tone;
}
/**
 * Selects the outputs of a script alert's study that fire it.
 *
 * Attributes:
 *     kind: plot (a plot compared with a value or another plot),
 *         alertcondition (one alert condition by its title) or alert
 *         (any ``alert()`` call).
 *     plot: The plot watched, for plot conditions.
 *     operator: crossing, crossing_up, crossing_down, greater_than or
 *         less_than, for plot conditions.
 *     value: The level a plot is compared with, a decimal string.
 *     other_plot: The plot a plot is compared with instead of a value.
 *     name: The alert condition's title, for alertcondition conditions.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyCondition".
 */
export interface StudyCondition {
  kind: Kind;
  name?: Name;
  operator?: Operator1;
  other_plot?: OtherPlot;
  plot?: Plot;
  value?: Value1;
}
/**
 * Explicitly enables a script or price condition on one instrument.
 *
 * Fields added after the first release have defaults, so older clients
 * keep working: their jobs are script alerts that fire once per bar
 * close, never expire and use the script's message.
 *
 * Attributes:
 *     condition: script (the script's alert events) or price (a quick
 *         price alert described by ``price``).
 *     price: The price condition; required for price alerts, absent for
 *         script alerts.
 *     frequency: only_once, once_per_bar, once_per_bar_close (closed
 *         bars, the default) or every_time (at most once a second). Only
 *         once, once per bar and every time evaluate live prices.
 *     expires_ms: When the job stops and becomes Expired, UTC epoch
 *         milliseconds; None never expires.
 *     message: Notification text with ``{{ticker}}``, ``{{exchange}}``,
 *         ``{{interval}}``, ``{{open}}``, ``{{high}}``, ``{{low}}``,
 *         ``{{close}}``, ``{{volume}}``, ``{{time}}`` and ``{{timenow}}``
 *         placeholders; empty uses the script's message or the price
 *         condition's summary. Its first line titles the alert.
 *     study: Which outputs of a script alert's study fire it (a plot
 *         condition, one alert condition or any ``alert()`` call); None
 *         fires on every alert event of the script.
 *     sound: The Terminal's tone and repeat for this alert; stored only.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertJobInput".
 */
export interface AlertJobInput {
  condition?: Condition1;
  enabled?: Enabled1;
  expires_ms?: ExpiresMs1;
  frequency?: Frequency1;
  history_bars?: HistoryBars1;
  inputs?: Inputs1;
  instrument_id: InstrumentId2;
  message?: Message1;
  price?: PriceCondition | null;
  script_id?: ScriptId1;
  sound?: AlertSound | null;
  study?: StudyCondition | null;
  subscription_ids?: SubscriptionIds1;
  tf: Timeframe;
  version?: Version1;
}
export interface Inputs1 {
  [k: string]: JsonValue | undefined;
}
/**
 * One metrics grouping.
 *
 * Attributes:
 *     key: Stable category key.
 *     label: Display label.
 *     order: One-based display order.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AnalyticsCategory".
 */
export interface AnalyticsCategory {
  key: Key;
  label: Label;
  order: Order1;
}
/**
 * The bundle's run header.
 *
 * Attributes:
 *     symbol: The instrument's canonical identifier.
 *     strategy_id: The script that ran.
 *     bars: Bars the run evaluated.
 *     bar_seconds: One bar's length in seconds.
 *     periods_per_year: Bars per year the provider annualizes by.
 *     benchmark_symbol: The benchmark, or None without one.
 *     start: First bar's UTC date, ``YYYY-MM-DD``; empty when unknown.
 *     end: Last bar's UTC date, ``YYYY-MM-DD``; empty when unknown.
 *     currency: The account currency code.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AnalyticsMeta".
 */
export interface AnalyticsMeta {
  bar_seconds: BarSeconds;
  bars: Bars;
  benchmark_symbol?: BenchmarkSymbol;
  currency: Currency;
  end: End;
  periods_per_year: PeriodsPerYear;
  start: Start;
  strategy_id: StrategyId;
  symbol: Symbol;
}
/**
 * One scalar metric and how it renders.
 *
 * Attributes:
 *     value: The measurement; null when undefined or benchmark-gated.
 *     fmt: Value formatting kind.
 *     category: The category key this metric belongs to.
 *     higher_better: Direction flag, or None when descriptive.
 *     label: Display label.
 *     description: One-sentence explanation.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AnalyticsMetric".
 */
export interface AnalyticsMetric {
  category: Category;
  description: Description;
  fmt: Fmt;
  higher_better?: HigherBetter;
  label: Label1;
  value?: Value2;
}
/**
 * The bundle's chart series; points are ``(time_ms, value)``.
 *
 * Attributes:
 *     equity: Strategy equity over the run.
 *     benchmark_equity: The benchmark over the run; None without one.
 *     drawdown: Equity drawdown as a negative fraction per point.
 *     monthly_returns: Calendar-month compounded returns, by month.
 *     rolling_sharpe: Rolling-window Sharpe ratio, annualized.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AnalyticsSeries".
 */
export interface AnalyticsSeries {
  benchmark_equity?: BenchmarkEquity;
  drawdown: Drawdown;
  equity: Equity;
  monthly_returns: MonthlyReturns;
  rolling_sharpe: RollingSharpe;
}
export interface MonthlyReturns {
  [k: string]: number | undefined;
}
/**
 * One persisted strategy backtest run (``GET /v1/backtests/{run_id}``).
 *
 * Attributes:
 *     run_id: Id the run was kept under.
 *     script_id: Id of the script that was run.
 *     version: Script version, 0 for catalog scripts.
 *     language: Language the script ran in (``python``, ``pine`` or
 *         ``rust``).
 *     instrument_id: Id of the instrument the run used.
 *     timeframe: Timeframe of the run's candles.
 *     from_ms: First candle of the range in UTC epoch milliseconds, or
 *         None when unbounded.
 *     to_ms: Last candle of the range in UTC epoch milliseconds, or
 *         None when unbounded.
 *     created_at_ms: Creation time in UTC epoch milliseconds.
 *     settings: Resolved run settings (``limit``, ``initial_equity``,
 *         ``commission_bps``, ``slippage_bps`` and, when set,
 *         ``strategy_properties``).
 *     inputs: Resolved script inputs.
 *     summary: The run's Summary — the report's headline numbers.
 *     report: The Strategy Report snapshot of the run.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRun".
 */
export interface BacktestRun {
  created_at_ms: CreatedAtMs1;
  from_ms?: FromMs;
  inputs: Inputs2;
  instrument_id: InstrumentId3;
  language: Language;
  report: Report;
  run_id: RunId;
  script_id: ScriptId2;
  settings: Settings;
  summary: Summary;
  timeframe: Timeframe1;
  to_ms?: ToMs;
  version: Version2;
}
export interface Inputs2 {
  [k: string]: JsonValue | undefined;
}
export interface Report {
  [k: string]: JsonValue | undefined;
}
export interface Settings {
  [k: string]: JsonValue | undefined;
}
export interface Summary {
  [k: string]: number | undefined;
}
/**
 * One row of the backtest history list.
 *
 * Attributes:
 *     run_id: Id the run was kept under.
 *     script_id: Id of the script that was run.
 *     version: Script version, 0 for catalog scripts.
 *     language: Language the script ran in.
 *     instrument_id: Id of the instrument the run used.
 *     timeframe: Timeframe of the run's candles.
 *     from_ms: First candle of the range in UTC epoch milliseconds, or
 *         None when unbounded.
 *     to_ms: Last candle of the range in UTC epoch milliseconds, or
 *         None when unbounded.
 *     created_at_ms: Creation time in UTC epoch milliseconds.
 *     summary: The run's Summary — the report's headline numbers.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRunItem".
 */
export interface BacktestRunItem {
  created_at_ms: CreatedAtMs2;
  from_ms?: FromMs1;
  instrument_id: InstrumentId4;
  language: Language1;
  run_id: RunId1;
  script_id: ScriptId3;
  summary: Summary1;
  timeframe: Timeframe2;
  to_ms?: ToMs1;
  version: Version3;
}
export interface Summary1 {
  [k: string]: number | undefined;
}
/**
 * Answer of ``GET /v1/backtests``.
 *
 * Attributes:
 *     runs: The tenant's persisted runs, newest first.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRunList".
 */
export interface BacktestRunList {
  runs: Runs;
}
/**
 * A color on one bar (per-bar fill colors).
 *
 * Attributes:
 *     time_ms: Bar start.
 *     color: Color, or None where nothing is drawn.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BarColor".
 */
export interface BarColor {
  color: Color;
  time_ms: TimeMs;
}
/**
 * A retired catalog id, or retired inputs of an id, that still resolve.
 *
 * The engine runs the retired id as ``script_id`` with translated inputs;
 * the terminal rewrites saved studies the same way and moves retired
 * style inputs into the study's plot colors and level values.
 *
 * Attributes:
 *     script_id: Catalog id the alias runs.
 *     inputs: Retired input name to the target's input name.
 *     values: Retired input name to a map from retired text values to the
 *         target's values, applied before the rename.
 *     colors: Retired color input to the target plot it colors.
 *     levels: Retired level input to the target level whose value it sets.
 *     plots: Retired plot name to the target's plot name.
 *     dropped: Retired inputs the target has no use for.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CatalogAlias".
 */
export interface CatalogAlias {
  colors: Colors;
  dropped: Dropped;
  inputs: Inputs3;
  levels: Levels;
  plots: Plots;
  script_id: ScriptId4;
  values: Values;
}
export interface Colors {
  [k: string]: string | undefined;
}
export interface Inputs3 {
  [k: string]: string | undefined;
}
export interface Levels {
  [k: string]: string | undefined;
}
export interface Plots {
  [k: string]: string | undefined;
}
export interface Values {
  [k: string]:
    | {
        [k: string]: JsonValue | undefined;
      }
    | undefined;
}
/**
 * A declared input of a built-in or plugin script.
 *
 * Attributes:
 *     default: JSON default value.
 *     title: Settings label.
 *     minimum: Optional inclusive numeric lower bound; an integer bound
 *         stays an integer.
 *     maximum: Optional inclusive numeric upper bound.
 *     options: Optional accepted values.
 *     step: Optional numeric step.
 *     group: Optional settings section.
 *     tooltip: Optional help text.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CatalogInput".
 */
export interface CatalogInput {
  default: JsonValue;
  group: Group;
  maximum: Maximum;
  minimum: Minimum;
  options: Options;
  step: Step;
  title: Title1;
  tooltip: Tooltip;
}
/**
 * Installed built-in and plugin scripts and skipped plugin packages.
 *
 * Attributes:
 *     scripts: Scripts in catalog order.
 *     failures: Plugin entry points that failed to load, with reasons.
 *     aliases: Retired catalog ids that still resolve, by retired id.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CatalogList".
 */
export interface CatalogList {
  aliases?: Aliases;
  failures: Failures;
  scripts: Scripts;
}
export interface Aliases {
  [k: string]: CatalogAlias | undefined;
}
/**
 * A built-in or installed plugin script that the engine runs in process.
 *
 * Attributes:
 *     script_id: ``builtin:<id>`` or ``plugin:<entry point>:<id>``.
 *     kind: indicator, strategy, library, filter or alert.
 *     origin: builtin or plugin.
 *     language: The script's language: ``rust`` for the generated Rust
 *         built-ins, ``python`` for the Python built-ins and plugins.
 *     package: Providing distribution of a plugin.
 *     package_version: That distribution's version.
 *     title: Display name.
 *     short_title: Compact legend name.
 *     description: Catalog description.
 *     category: Catalog section.
 *     overlay: Whether plots share the price pane.
 *     inputs: Declared inputs in display order.
 *     requests: Declared additional series by alias.
 *     source_available: Whether the public source can be read.
 *     source_hash: Identity of the installed code.
 *     enabled: False when disabled by configuration.
 *     source: Public source text on the single-script route, else None.
 *     metrics: Market data a filter loads beyond the snapshot.
 *     strategy: A strategy's declared ``PROPERTIES`` (Pine
 *         ``strategy()`` argument names); left out when it declares none.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "CatalogScript".
 */
export interface CatalogScript {
  category: Category1;
  description: Description1;
  enabled: Enabled2;
  inputs: Inputs4;
  kind: Kind1;
  language?: Language2;
  metrics?: Metrics;
  origin: Origin;
  overlay: Overlay;
  package: Package;
  package_version: PackageVersion;
  requests: Requests;
  script_id: ScriptId5;
  short_title: ShortTitle;
  source?: Source1;
  source_available: SourceAvailable;
  source_hash: SourceHash1;
  strategy?: Strategy;
  title: Title2;
}
export interface Inputs4 {
  [k: string]: CatalogInput | undefined;
}
export interface Requests {
  [k: string]:
    | {
        [k: string]: JsonValue | undefined;
      }
    | undefined;
}
/**
 * The series of a gradient fill, whose point colors are its colors.
 *
 * Attributes:
 *     top: Series holding the top value and top color.
 *     bottom: Series holding the bottom value and bottom color.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "FillGradient".
 */
export interface FillGradient {
  bottom: Bottom;
  top: Top;
}
/**
 * Every data set and the default per heatmap family.
 *
 * Attributes:
 *     datasets: Data sets in menu order.
 *     defaults: Default data set id per heatmap family.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapCatalog".
 */
export interface HeatmapCatalog {
  datasets: Datasets;
  defaults: Defaults;
}
/**
 * A selectable data set (an index, a market or a coin universe).
 *
 * Attributes:
 *     id: Stable id, e.g. ``us_sp500`` or ``crypto_all``.
 *     type: Heatmap family.
 *     label: Human label, e.g. ``S&P 500``.
 *     section: Menu section, e.g. ``United States``, ``Taiwan``, ``Crypto``.
 *     currency: Quote currency of prices and sizes (``USD`` or ``TWD``).
 *     default_limit: Tiles shown by default (the largest first).
 *     available: Whether the configured sources can serve it.
 *     reason: Why it is unavailable, or None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapDataset".
 */
export interface HeatmapDataset {
  available: Available;
  currency: Currency1;
  default_limit: DefaultLimit;
  id: Id;
  label: Label2;
  reason?: Reason;
  section: Section;
  type: Type;
}
export interface Defaults {
  [k: string]: string | undefined;
}
/**
 * A grouping option of the selected data set.
 *
 * Attributes:
 *     id: ``sector``, ``asset_class`` or ``none``.
 *     label: Human label, e.g. ``Sector``.
 *     available: Whether tiles carry this grouping.
 *     reason: Why the grouping is unavailable, or None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapGrouping".
 */
export interface HeatmapGrouping {
  available: Available1;
  id: Id1;
  label: Label3;
  reason?: Reason1;
}
/**
 * One size or colour metric and whether the source supplies it.
 *
 * Attributes:
 *     id: Stable metric id, e.g. ``market_cap`` or ``change_1d``.
 *     label: Human label, e.g. ``Change 1D, %``.
 *     format: Value format: currency amount, percent, plain number or
 *         ratio (relative volume).
 *     scale: Colour scale of a colour metric: ``diverging`` (red/grey/green)
 *         or ``sequential`` (single-hue intensity); None for size metrics.
 *     available: Whether at least the source can supply the metric.
 *     reason: Why the metric is unavailable, or None when available.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapMetric".
 */
export interface HeatmapMetric {
  available: Available2;
  format: Format;
  id: Id2;
  label: Label4;
  reason?: Reason2;
  scale?: Scale;
}
/**
 * Where one part of the heatmap comes from.
 *
 * Attributes:
 *     field: What the source supplies, e.g. ``Sector & market cap``.
 *     source: Source label, e.g. ``Nasdaq.com screener (unofficial,
 *         delayed)``.
 *     as_of_ms: When the source data was fetched or observed, UTC epoch
 *         milliseconds, or None when it is not loaded yet.
 *     note: Optional caveat such as ``derived: shares x last price``.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapProvenance".
 */
export interface HeatmapProvenance {
  as_of_ms?: AsOfMs;
  field: Field;
  note?: Note;
  source: Source2;
}
/**
 * A heatmap of one data set with metric availability and provenance.
 *
 * Attributes:
 *     type: Heatmap family.
 *     dataset: Data set id.
 *     dataset_label: Data set label.
 *     currency: Currency of prices and currency-valued metrics.
 *     tiles: Tiles, largest default size first.
 *     universe_count: Members of the data set before the limit.
 *     limit: Requested maximum tiles.
 *     priced_count: Tiles with a price.
 *     size_metrics: Size-by options with availability.
 *     color_metrics: Colour-by options with availability.
 *     groupings: Group-by options with availability.
 *     default_size: Default size metric id.
 *     default_color: Default colour metric id.
 *     default_grouping: Default grouping id.
 *     provenance: Source of each part of the data.
 *     source_errors: Per-source failures limiting the result.
 *     pending: True while a slow source is still loading; the client
 *         should poll again soon for fuller coverage.
 *     generated_at_ms: Response time, UTC epoch milliseconds.
 *     demo: True for synthetic DEMO data.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapSnapshot".
 */
export interface HeatmapSnapshot {
  color_metrics: ColorMetrics;
  currency: Currency2;
  dataset: Dataset;
  dataset_label: DatasetLabel;
  default_color: DefaultColor;
  default_grouping: DefaultGrouping;
  default_size: DefaultSize;
  demo?: Demo;
  generated_at_ms: GeneratedAtMs;
  groupings: Groupings;
  limit: Limit;
  pending?: Pending;
  priced_count: PricedCount;
  provenance: Provenance;
  size_metrics: SizeMetrics;
  source_errors?: SourceErrors;
  tiles: Tiles;
  type: Type1;
  universe_count: UniverseCount;
}
export interface SourceErrors {
  [k: string]: string | undefined;
}
/**
 * One symbol of the map.
 *
 * Attributes:
 *     key: Unique key within the data set (ticker or coin id).
 *     symbol: Display ticker.
 *     name: Company, fund or coin name, or None.
 *     group: Sector (stocks), asset class (ETFs) or None (crypto).
 *     industry: Industry within the sector, or None.
 *     exchange: Listing exchange, or None.
 *     instrument_id: Canonical instrument to chart, or None when no
 *         configured venue lists it.
 *     chart_unavailable_reason: Why no chart can open, or None.
 *     price: Last price as a decimal string, or None.
 *     spark: Optional completed daily closes, oldest first, as decimal
 *         strings in the same quote currency and price basis.
 *     layout_weight: Optional default-metric layout weight when a tile
 *         lacks a measured size. It is separate from displayed metrics.
 *     metrics: Available metric values by metric id (decimal strings);
 *         a missing key means the value is unavailable for this symbol.
 *     as_of_ms: Quote observation or fetch time, or None.
 *     error: Per-symbol source problem, or None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "HeatmapTile".
 */
export interface HeatmapTile {
  as_of_ms?: AsOfMs1;
  chart_unavailable_reason?: ChartUnavailableReason;
  error?: Error;
  exchange?: Exchange;
  group?: Group1;
  industry?: Industry;
  instrument_id?: InstrumentId5;
  key: Key1;
  layout_weight?: LayoutWeight;
  metrics?: Metrics1;
  name?: Name1;
  price?: Price;
  spark?: Spark;
  symbol: Symbol1;
}
export interface Metrics1 {
  [k: string]: string | undefined;
}
/**
 * One selected file of a script import.
 *
 * Attributes:
 *     path: Path relative to the selected folder, such as
 *         ``src/pkg/indicator.py``; a file's own name when files are
 *         selected one by one.
 *     source: UTF-8 file text, at most sixty-four KiB.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ImportFile".
 */
export interface ImportFile {
  path: Path;
  source: Source3;
}
/**
 * The outcome of one script file of an import.
 *
 * Attributes:
 *     path: The script file.
 *     kind: indicator, strategy, filter or alert.
 *     status: created (new script), updated (new version), unchanged
 *         (same as the latest version) or failed.
 *     script_id: Saved script id (the class ``ID`` with "-" for "_"), or
 *         None when it failed before one was known.
 *     name: Display title, or the class name.
 *     version: Latest version after the import, or None when it failed.
 *     modules: Number of helper modules bundled with it.
 *     error: Why it failed, otherwise None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ImportedScript".
 */
export interface ImportedScript {
  error?: Error1;
  kind: Kind2;
  modules?: Modules;
  name: Name2;
  path: Path1;
  script_id?: ScriptId6;
  status: Status;
  version?: Version4;
}
/**
 * A declared input of a script class, as its settings dialog shows it.
 *
 * Attributes:
 *     default: JSON default value.
 *     title: Settings label; the input name when empty.
 *     minimum: Optional inclusive numeric lower bound.
 *     maximum: Optional inclusive numeric upper bound.
 *     options: Optional accepted values.
 *     step: Optional numeric step.
 *     group: Optional settings section.
 *     tooltip: Optional help text.
 *     type: The control the input needs (Pine's ``input.*`` functions
 *         and typed Python inputs; untyped Python inputs infer it from
 *         the default and leave it out).
 *     inline: Inputs sharing this id share a row.
 *     confirm: Whether the value is asked for when the study is added.
 *     display: Where the value shows next to the title (``status_line``,
 *         ``data_window``); left out for the default rule.
 *     active_rule: Whether an ``active=`` rule the server evaluates may
 *         disable the input.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "InputSpec".
 */
export interface InputSpec {
  active_rule?: ActiveRule;
  confirm?: Confirm;
  default: JsonValue;
  display?: Display;
  group?: Group2;
  inline?: Inline;
  maximum?: Maximum1;
  minimum?: Minimum1;
  options?: Options1;
  step?: Step1;
  title?: Title3;
  tooltip?: Tooltip1;
  type?: Type2;
}
/**
 * Pins one reusable library to an immutable tenant-owned version.
 *
 * Attributes:
 *     script_id: Tenant-local library slug.
 *     version: Positive immutable version number; never resolves latest.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "LibraryRef".
 */
export interface LibraryRef {
  script_id: ScriptId7;
  version: Version5;
}
/**
 * One run's metrics contract bundle (the frozen JSON contract).
 *
 * Attributes:
 *     schema_version: The contract version; currently 1.
 *     meta: The run header.
 *     categories: The category set, in display order.
 *     metrics: Every contract metric key, present even when null.
 *     series: The chart series.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "MetricsBundle".
 */
export interface MetricsBundle {
  categories: Categories;
  meta: AnalyticsMeta;
  metrics: Metrics2;
  schema_version: SchemaVersion;
  series: AnalyticsSeries;
}
export interface Metrics2 {
  [k: string]: AnalyticsMetric | undefined;
}
/**
 * An ``alertcondition()`` a Pine script declares.
 *
 * Attributes:
 *     title: Its title, the name of the alert events it fires.
 *     message: Its message template, placeholders unrendered.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineAlertCondition".
 */
export interface PineAlertCondition {
  message: Message2;
  title: Title4;
}
/**
 * What the compiler reads from a Pine script without running it.
 *
 * Attributes:
 *     kind: The declaration statement: indicator, strategy or library.
 *     version: The Pine language version (``//@version=``).
 *     title: The declaration's title.
 *     short_title: The declaration's short title.
 *     overlay: Whether it draws on the price chart.
 *     format: Value format: price, percent or volume.
 *     precision: Decimals, when declared.
 *     requests: The ``request.*`` series read with constant arguments.
 *     financial_requests: The ``request.financial`` series read with
 *         constant arguments.
 *     imports: Imported library paths (``publisher/name/version``).
 *     alertconditions: The declared ``alertcondition()`` calls.
 *     plots: Plot titles, in order.
 *     max_counts: Most labels, lines, boxes, tables, linefills and
 *         polylines kept.
 *     strategy: The ``strategy()`` arguments, for strategies.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineDeclaration".
 */
export interface PineDeclaration {
  alertconditions?: Alertconditions;
  financial_requests?: FinancialRequests;
  format: Format1;
  imports?: Imports;
  kind: Kind3;
  max_counts?: MaxCounts;
  overlay: Overlay1;
  plots?: Plots1;
  precision?: Precision;
  requests?: Requests1;
  short_title: ShortTitle1;
  strategy?: Strategy1;
  title: Title5;
  version: Version6;
}
/**
 * A ``request.financial`` series a script reads, and its source.
 *
 * Attributes:
 *     symbol: The symbol as the script wrote it.
 *     financial_id: The financial id, e.g. ``TOTAL_REVENUE``.
 *     period: The period: ``FY``, ``FQ`` or ``TTM``.
 *     instrument_id: The Joseph instrument the symbol resolves to,
 *         or None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineFinancialRequest".
 */
export interface PineFinancialRequest {
  financial_id: FinancialId;
  instrument_id?: InstrumentId6;
  period: Period;
  symbol: Symbol2;
}
export interface MaxCounts {
  [k: string]: number | undefined;
}
/**
 * A series a Pine script reads through ``request.*``, and its source.
 *
 * Attributes:
 *     symbol: The symbol as the script wrote it.
 *     timeframe: The Pine interval.
 *     interval: The interval as Pine text (``60``, ``1D``).
 *     instrument_id: The Joseph instrument the symbol resolves to, or None.
 *     tf: Joseph's timeframe of the interval, or None when unsupported.
 *     loaded: In run results, whether the series was available.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineRequest".
 */
export interface PineRequest {
  instrument_id?: InstrumentId7;
  interval: Interval;
  loaded?: Loaded;
  symbol: Symbol3;
  tf?: Tf;
  timeframe: PineInterval;
}
/**
 * A Pine interval as a count of units.
 *
 * Attributes:
 *     count: Units per bar, at least one.
 *     unit: Second, Minute, Hour, Day, Week or Month.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineInterval".
 */
export interface PineInterval {
  count: Count;
  unit: Unit;
}
/**
 * One ``log.*`` entry of a Pine run.
 *
 * Attributes:
 *     time_ms: Bar start.
 *     bar_index: Bar index.
 *     level: info, warning, error or note.
 *     line: Source line of the call.
 *     message: The message.
 *     provisional: Whether it was logged on the forming bar.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineLog".
 */
export interface PineLog {
  bar_index: BarIndex;
  level: Level;
  line: Line;
  message: Message3;
  provisional: Provisional;
  time_ms: TimeMs1;
}
/**
 * What a Pine run produces besides the shared result fields.
 *
 * Attributes:
 *     version: Pine language version.
 *     format: Study value format: price, percent or volume.
 *     precision: Study decimals, when declared.
 *     alertconditions: The declared ``alertcondition()`` calls, which
 *         alert jobs and screeners select by title.
 *     logs: ``log.*`` entries, oldest first.
 *     requests: The series read with constant arguments and whether
 *         each was available.
 *     notes: Outputs left out at a result limit.
 *     strategy: The strategy report of a Pine strategy, when the engine
 *         produces one.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PineResult".
 */
export interface PineResult {
  alertconditions?: Alertconditions1;
  format: Format2;
  logs?: Logs;
  notes?: Notes;
  precision?: Precision1;
  requests?: Requests2;
  strategy?: Strategy2;
  version: Version7;
}
/**
 * The arrows of a ``plotarrow`` series.
 *
 * Attributes:
 *     min_height: Smallest arrow in pixels.
 *     max_height: Largest arrow in pixels.
 *     direction: up or down.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PlotArrow".
 */
export interface PlotArrow {
  direction: Direction1;
  max_height: MaxHeight;
  min_height: MinHeight;
}
/**
 * One script-produced scalar at a closed bar.
 *
 * Attributes:
 *     time_ms: Bar start in UTC epoch milliseconds.
 *     value: Finite numeric output, or None during warm-up.
 *     color: Optional literal per-bar hex color for conditional plot coloring.
 *     hidden: True where the point's color is ``na`` (Pine): the value
 *         stays readable but is not drawn; left out otherwise.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PlotPoint".
 */
export interface PlotPoint {
  color?: Color1;
  hidden?: Hidden;
  time_ms: TimeMs2;
  value: Value3;
}
/**
 * Named output series displayed by the terminal.
 *
 * Attributes:
 *     name: Public series name, one to sixty-four characters.
 *     points: At most five thousand chronological closed-bar values.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PlotSeries".
 */
export interface PlotSeries {
  name: Name3;
  points: Points;
}
/**
 * The marker of a ``plotshape``, ``plotchar`` or ``plotarrow`` series.
 *
 * Attributes:
 *     shape: Shape name as in ``VisualData.shape``.
 *     pine_shape: The Pine shape name.
 *     location: abovebar, belowbar, top, bottom or absolute.
 *     text: Text drawn with the shape.
 *     size: Size in pixels.
 *     char: The ``plotchar`` character, or an empty string.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PlotShape".
 */
export interface PlotShape {
  char: Char;
  location: Location;
  pine_shape: PineShape;
  shape: Shape;
  size: Size;
  text: Text;
}
/**
 * How one plot series is drawn and where its values show.
 *
 * The Python SDK writes ``color``, ``style``, ``width``, ``offset`` and
 * ``display``; Pine scripts write those and the rest. Keys a series does
 * not use are absent.
 *
 * Attributes:
 *     color: Main hex color.
 *     style: line, step, area, histogram, columns, circles or crosses.
 *     width: Line width in pixels.
 *     offset: Bars the series is shifted by.
 *     display: ``data_window`` when the series is listed but not drawn.
 *     hidden: True when it is neither drawn nor listed.
 *     line_style: dashed or dotted.
 *     title: The Pine title, before names were made unique.
 *     pine_style: The exact Pine style (line, linebr, stepline,
 *         stepline_diamond, steplinebr, histogram, columns, area, areabr,
 *         circles, cross, shape, candle, bar, hidden).
 *     display_flags: Where values show: pane, status_line, data_window,
 *         price_scale (the status line and Data Window read the series'
 *         values on the hovered bar).
 *     palette: The colors a script picks from.
 *     editable: Changeable in the style settings.
 *     format: price, percent or volume.
 *     precision: Decimals.
 *     trackprice: Draw a line at the last value.
 *     histbase: Base of histograms and columns.
 *     join: Join circles and crosses.
 *     show_last: Bars shown, from the last.
 *     force_overlay: Drawn on the price pane whatever the script's pane.
 *     shape: The marker of a shape series.
 *     arrow: The arrows of a plotarrow series.
 *     role: open, high, low or close of a candle or bar series.
 *     series_of: The candle or bar series a part belongs to.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "PlotStyleSpec".
 */
export interface PlotStyleSpec {
  arrow?: PlotArrow;
  color?: Color2;
  display?: Display1;
  display_flags?: DisplayFlags;
  editable?: Editable;
  force_overlay?: ForceOverlay;
  format?: Format3;
  hidden?: Hidden1;
  histbase?: Histbase;
  join?: Join;
  line_style?: LineStyle;
  offset?: Offset;
  palette?: Palette;
  pine_style?: PineStyle;
  precision?: Precision2;
  role?: Role;
  series_of?: SeriesOf;
  shape?: PlotShape;
  show_last?: ShowLast;
  style?: Style;
  title?: Title6;
  trackprice?: Trackprice;
  width?: Width;
  [k: string]: unknown | undefined;
}
/**
 * One filter of a composed scan; an instrument must match every one.
 *
 * Attributes:
 *     script_id: Owned Filter slug, ``builtin:<id>`` or a plugin id.
 *     version: Tenant version, latest when omitted; catalog scripts pin
 *         their installed source hash instead.
 *     inputs: JSON values overriding the filter's defaults.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScanCondition".
 */
export interface ScanCondition {
  inputs?: Inputs5;
  script_id: ScriptId8;
  version?: Version8;
}
export interface Inputs5 {
  [k: string]: JsonValue | undefined;
}
/**
 * A scan condition resolved and pinned at submission.
 *
 * Attributes:
 *     script_id: Filter identifier.
 *     version: Tenant version, or 0 for a catalog script.
 *     source_hash: Exact source identity evaluated.
 *     title: Display name of the filter.
 *     inputs: Effective inputs (defaults plus overrides).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScanConditionPin".
 */
export interface ScanConditionPin {
  inputs?: Inputs6;
  script_id: ScriptId9;
  source_hash: SourceHash2;
  title: Title7;
  version: Version9;
}
export interface Inputs6 {
  [k: string]: JsonValue | undefined;
}
/**
 * Selects a real market universe for an isolated Python filter job.
 *
 * Attributes:
 *     version: Optional immutable filter version; defaults to the latest.
 *     venue: Exchange/market venue to scan, or all enabled venues.
 *     market_type: Optional instrument market category, such as stock or perp.
 *     query: Optional symbol/name search within that market.
 *     max_symbols: Explicit maximum instruments, one through ten thousand.
 *     history_bars: Closed bars per instrument; zero uses snapshots only.
 *     tf: Resolution used when historical bars are requested.
 *     inputs: JSON values overriding the pinned filter's defaults.
 *     conditions: Further filters an instrument must also match (AND);
 *         the only filters of a scan submitted without a path script.
 *     metrics: Data to load beyond the snapshot; catalog filters add the
 *         metrics they declare.
 *     order_by: "symbol" scans instruments by id; "turnover" loads every
 *         quote first and scans the highest 24h turnover first, so
 *         max_symbols keeps the most active instruments.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScanInput".
 */
export interface ScanInput {
  conditions?: Conditions;
  history_bars?: HistoryBars2;
  inputs?: Inputs7;
  market_type?: MarketType | null;
  max_symbols?: MaxSymbols;
  metrics?: Metrics3;
  order_by?: OrderBy;
  query?: Query;
  tf?: Timeframe;
  venue?: Venue | null;
  version?: Version10;
}
export interface Inputs7 {
  [k: string]: JsonValue | undefined;
}
/**
 * Progress and reproducible results for an asynchronous market scan.
 *
 * Attributes:
 *     job_id: Opaque tenant-owned scan identifier.
 *     script_id: Filter script slug.
 *     version: Immutable filter version pinned at submission.
 *     status: Pending, running, complete, failed or cancelled job state.
 *     created_at_ms: Submission time, UTC epoch milliseconds.
 *     total: Number of eligible instruments selected by the explicit scan
 *         bound.
 *     scanned: Instruments evaluated or reported unavailable so far.
 *     matches: Matching instrument records with real source snapshots.
 *     errors: Per-instrument filter failures (script errors).
 *     error: Job-level error, otherwise None.
 *     source_hash: Immutable source/dependency configuration hash.
 *     universe_count: Total eligible market instruments before max_symbols.
 *     conditions: Every pinned filter, in evaluation order; the first is
 *         also described by script_id, version and source_hash.
 *     unavailable: Instruments without the data a filter needs (missing
 *         quote, history or metric), with the reason; never matches.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScanJob".
 */
export interface ScanJob {
  conditions?: Conditions1;
  created_at_ms: CreatedAtMs3;
  error?: Error2;
  errors?: Errors;
  job_id: JobId1;
  matches?: Matches;
  scanned?: Scanned;
  script_id: ScriptId10;
  source_hash: SourceHash3;
  status: Status1;
  total?: Total;
  unavailable?: Unavailable;
  universe_count?: UniverseCount1;
  version: Version11;
}
/**
 * One user-authored alert condition matched on a source bar.
 *
 * Attributes:
 *     name: Stable condition name used for per-bar delivery deduplication.
 *     message: Plain-text message, at most five hundred characters.
 *     time_ms: Source bar start, UTC epoch milliseconds.
 *     severity: Notification priority used by delivery filters and quiet
 *         hours.
 *     freq: A Pine ``alert()`` event's own frequency (``once_per_bar``,
 *         ``once_per_bar_close`` or ``all``); absent for other events
 *         and for Python, which follow the alert job's frequency.
 *     source: ``alert`` for a Pine ``alert()`` call, ``alertcondition``
 *         for a triggered ``alertcondition()``, ``order_fill`` for a
 *         strategy order fill; left out for Python.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptAlertEvent".
 */
export interface ScriptAlertEvent {
  freq?: Freq;
  message: Message4;
  name: Name4;
  severity?: Severity;
  source?: Source4;
  time_ms: TimeMs3;
}
/**
 * The outcome of one study of a batched run.
 *
 * Attributes:
 *     script_id: Requested script id.
 *     result: Validated result, or None when the study failed or the
 *         entry carries a patch.
 *     error: Why the study failed, otherwise None.
 *     diagnostics: Where in the script it failed, for a tenant script's
 *         validation or run error; otherwise None.
 *     etag: Content tag of the study's result; None on failure.
 *     patch: Structural patch turning the result named by the request's
 *         base_etag into this result, sent instead of ``result``; an
 *         empty object means unchanged. Nodes are ``{"$v": value}``,
 *         ``{"$o": {key: node}, "$d": [key]}`` or
 *         ``{"$l": length, "$p": {"index": node}}``.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptBatchEntry".
 */
export interface ScriptBatchEntry {
  diagnostics?: Diagnostics;
  error?: Error3;
  etag?: Etag;
  patch?: Patch;
  result?: ScriptResult | null;
  script_id: ScriptId12;
}
/**
 * Reproducible plots and optional simulated strategy performance.
 *
 * Attributes:
 *     script_id: Tenant-owned script slug.
 *     version: Immutable script version evaluated.
 *     kind: Indicator, strategy, filter or alert; libraries are import-only.
 *     source_hash: Content hash including default inputs and dependency pins.
 *     instrument_id: Canonical source instrument identifier.
 *     tf: Source bar resolution.
 *     bars_count: Number of source bars evaluated, including provisional bars
 *         only when explicitly requested for an indicator.
 *     feed_state: Source provenance; DEMO data remains explicitly marked.
 *     data_source: Upstream provider provenance label.
 *     complete: Whether the requested history has no closed-bar gaps.
 *     overlay: Whether plots share the main price pane.
 *     plots: At most sixty-four scalar output series.
 *     fills: The broker emulator's fills, as the host replayed them;
 *         empty for other roles.
 *     orders: Market orders still waiting after the last closed bar,
 *         which strategy activations turn into signals; empty for other
 *         roles.
 *     trades: Closed trades, then open ones, from the host's replay.
 *     position_size: Signed simulated position after the last bar.
 *     equity_curve: Equity at each bar's close; empty for indicators.
 *     metrics: Finite headline numbers of the Strategy Report (its top
 *         level and All tab by field name) plus ``initial_equity``,
 *         ``final_equity``, ``return_pct``, ``fill_count``, ``fees``,
 *         ``trade_count``, ``win_rate_pct`` and ``unfilled_intents``.
 *     matched: Boolean decision for a filter, otherwise None.
 *     alerts: Previewed alert events; delivery requires an enabled alert job.
 *     visuals: Bounded declarative drawings, fills, coloring and tables.
 *     bar_closes: Confirmed source bar starts mapped to actual evaluated
 *         closes;
 *         alert checkpoints never consult a later, different market window.
 *     plot_styles: Per-series input/style settings used by the renderer.
 *     bar_visuals: Per-bar colors, symbols and custom OHLC series, separately
 *         bounded from persistent drawing objects.
 *     console: What a tenant script printed while this run evaluated its
 *         bars, bounded by the runner; None for catalog scripts.
 *     pine: Pine-only output (logs, declared alert conditions, requests,
 *         the strategy report); left out for Python scripts.
 *     strategy: The Strategy Report contract of a strategy run
 *         (``report`` with every tab, ``fills`` and ``pending`` orders),
 *         for Pine, Python and Rust strategies alike; left out for other
 *         roles.
 *     analytics: The metrics contract bundle when the request asked
 *         for one (``include_analytics``) and a metrics provider is
 *         wired; left out otherwise.
 *     run_id: The id the run was kept under in the backtest history
 *         (``GET /v1/backtests``); left out unless the run asked to
 *         persist.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptResult".
 */
export interface ScriptResult {
  alerts?: Alerts;
  analytics?: MetricsBundle | null;
  bar_closes?: BarCloses;
  bar_visuals?: BarVisuals;
  bars_count: BarsCount;
  complete: Complete;
  console?: ScriptConsole | null;
  data_source: DataSource;
  equity_curve: EquityCurve;
  feed_state: FeedState1;
  fills: Fills;
  instrument_id: InstrumentId8;
  kind: Kind5;
  matched?: Matched;
  metrics: Metrics4;
  orders?: Orders;
  overlay: Overlay2;
  pine?: PineResult | null;
  plot_styles?: PlotStyles;
  plots: Plots2;
  position_size?: PositionSize;
  run_id?: RunId2;
  script_id: ScriptId11;
  source_hash: SourceHash4;
  strategy?: Strategy3;
  tf: Tf1;
  trades?: Trades;
  version: Version12;
  visuals?: Visuals;
}
export interface BarCloses {
  [k: string]: number | undefined;
}
/**
 * A bounded declarative drawing; never executable browser code.
 *
 * Attributes:
 *     id: Stable visual id unique within this script instance.
 *     kind: Plot/drawing category interpreted by the chart renderer.
 *     data: JSON coordinates, text and presentation; renderers read only
 *         documented fields and never inject HTML, CSS URLs or JavaScript.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptVisual".
 */
export interface ScriptVisual {
  data: VisualData;
  id: Id3;
  kind: Kind4;
}
/**
 * Coordinates, text and presentation of one drawing.
 *
 * Every known key is typed; keys a kind does not use are absent, and a
 * script's own extra keys are kept as written. Times are UTC epoch
 * milliseconds and colors ``#rrggbb`` or ``#rrggbbaa``. The Python SDK
 * writes the keys from ``from_ms`` through ``shape``; Pine scripts write
 * those and the rest, named as in Pine.
 *
 * Attributes:
 *     from_ms: line/box start time.
 *     from_price: line start price.
 *     to_ms: line/box end time.
 *     to_price: line end price.
 *     color: Main color (line stroke, label and box background).
 *     width: Line width in pixels.
 *     style: line style (solid, dashed, dotted, arrow_left, arrow_right,
 *         arrow_both) or label style (label_down, circle, and so on).
 *     extend: none, left, right or both.
 *     points: polyline anchors as [time, price] pairs.
 *     closed: Whether a polyline closes.
 *     fill: Polyline fill color, or None.
 *     lower: Box bottom price.
 *     upper: Box top price.
 *     opacity: Fill opacity from 0 to 1.
 *     text: Label, box or shape text.
 *     time_ms: Anchor or bar time.
 *     price: Anchor price.
 *     position: Label or shape position (above, below, at, top, bottom)
 *         or table position (top_right and so on).
 *     rows: Table text, row by row.
 *     background: Table background color.
 *     name: hline title, or a candle series name.
 *     first: Fill or linefill first plot, hline or line id.
 *     second: Fill or linefill second plot, hline or line id.
 *     open: Candle or bar open.
 *     high: Candle or bar high, or the chart bar's high for a shape.
 *     low: Candle or bar low, or the chart bar's low for a shape.
 *     close: Candle or bar close.
 *     shape: Shape name (circle, square, diamond, cross, xcross,
 *         arrow_up, arrow_down, triangle_up, triangle_down, label_up,
 *         label_down, flag, character).
 *     textcolor: Label or shape text color.
 *     size: Label size name, or a shape's size in pixels.
 *     textalign: Label text alignment.
 *     tooltip: Hover text.
 *     text_font_family: default or monospace.
 *     text_formatting: none, bold, italic or both.
 *     yloc: price, abovebar or belowbar.
 *     xloc: bar_index or bar_time.
 *     bar_index: The bar index a drawing was placed at.
 *     force_overlay: Drawn on the price pane whatever the script's pane.
 *     border_color: Box border color.
 *     border_width: Box border width.
 *     border_style: Box border style.
 *     text_size: Box text size.
 *     text_color: Box text color.
 *     text_halign: Box text horizontal alignment.
 *     text_valign: Box text vertical alignment.
 *     text_wrap: Box text wrapping (auto or none).
 *     columns: Table columns.
 *     row_count: Table rows.
 *     cells: Table cells with their styling.
 *     merges: Merged table cells as [start column, start row, end column,
 *         end row].
 *     frame_color: Table frame color.
 *     frame_width: Table frame width.
 *     curved: Whether a polyline is curved.
 *     line_style: Polyline line style.
 *     line_width: Polyline line width.
 *     first_line: A linefill's first line, as line data.
 *     second_line: A linefill's second line, as line data.
 *     hidden: Hidden by default (hline, fill).
 *     editable: Changeable in the style settings.
 *     title: Title of a fill, bgcolor or barcolor.
 *     fill_gaps: Whether a fill bridges ``na`` values.
 *     show_last: Bars a fill shows, from the last.
 *     colors: A fill's color on each bar, when it changes.
 *     gradient: A gradient fill's top and bottom series.
 *     pine_shape: The Pine shape name.
 *     location: The Pine shape location.
 *     value: The shape series value on the bar.
 *     plot: The series a shape belongs to.
 *     offset: Bars the drawing is shifted by.
 *     char: A ``plotchar`` character.
 *     arrow_min_height: Smallest ``plotarrow`` arrow, in pixels.
 *     arrow_max_height: Largest ``plotarrow`` arrow, in pixels.
 *     wickcolor: Candle wick color.
 *     bordercolor: Candle border color.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "VisualData".
 */
export interface VisualData {
  arrow_max_height?: ArrowMaxHeight;
  arrow_min_height?: ArrowMinHeight;
  background?: Background;
  bar_index?: BarIndex1;
  border_color?: BorderColor;
  border_style?: BorderStyle;
  border_width?: BorderWidth;
  bordercolor?: Bordercolor;
  cells?: Cells;
  char?: Char1;
  close?: Close;
  closed?: Closed;
  color?: Color3;
  colors?: Colors1;
  columns?: Columns;
  curved?: Curved;
  editable?: Editable1;
  extend?: Extend;
  fill?: Fill1;
  fill_gaps?: FillGaps;
  first?: First;
  first_line?: FirstLine;
  force_overlay?: ForceOverlay1;
  frame_color?: FrameColor;
  frame_width?: FrameWidth;
  from_ms?: FromMs2;
  from_price?: FromPrice;
  gradient?: FillGradient;
  hidden?: Hidden2;
  high?: High;
  line_style?: LineStyle1;
  line_width?: LineWidth;
  location?: Location1;
  low?: Low;
  lower?: Lower;
  merges?: Merges;
  name?: Name5;
  offset?: Offset1;
  opacity?: Opacity;
  open?: Open;
  pine_shape?: PineShape1;
  plot?: Plot1;
  points?: Points1;
  position?: Position1;
  price?: Price1;
  row_count?: RowCount;
  rows?: Rows;
  second?: Second;
  second_line?: SecondLine;
  shape?: Shape1;
  show_last?: ShowLast1;
  size?: Size1;
  style?: Style1;
  text?: Text2;
  text_color?: TextColor1;
  text_font_family?: TextFontFamily1;
  text_formatting?: TextFormatting1;
  text_halign?: TextHalign1;
  text_size?: TextSize1;
  text_valign?: TextValign1;
  text_wrap?: TextWrap;
  textalign?: Textalign;
  textcolor?: Textcolor;
  time_ms?: TimeMs4;
  title?: Title8;
  to_ms?: ToMs2;
  to_price?: ToPrice;
  tooltip?: Tooltip3;
  upper?: Upper;
  value?: Value4;
  wickcolor?: Wickcolor;
  width?: Width2;
  xloc?: Xloc;
  yloc?: Yloc;
  [k: string]: unknown | undefined;
}
/**
 * One non-empty cell of a Pine table.
 *
 * Attributes:
 *     row: Row, from zero.
 *     column: Column, from zero.
 *     text: Cell text.
 *     width: Width in percent of the pane, zero for automatic.
 *     height: Height in percent of the pane, zero for automatic.
 *     text_color: Text color, or None.
 *     text_halign: left, center or right.
 *     text_valign: top, center or bottom.
 *     text_size: Pine size name or points.
 *     bgcolor: Background color, or None.
 *     tooltip: Hover text.
 *     text_font_family: default or monospace.
 *     text_formatting: none, bold, italic or both.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "TableCellData".
 */
export interface TableCellData {
  bgcolor: Bgcolor;
  column: Column;
  height: Height;
  row: Row;
  text: Text1;
  text_color: TextColor;
  text_font_family: TextFontFamily;
  text_formatting: TextFormatting;
  text_halign: TextHalign;
  text_size: TextSize;
  text_valign: TextValign;
  tooltip: Tooltip2;
  width: Width1;
}
export interface FirstLine {
  [k: string]: JsonValue | undefined;
}
export interface SecondLine {
  [k: string]: JsonValue | undefined;
}
/**
 * An isolated strategy simulation fill, never an executable broker order.
 *
 * Attributes:
 *     time_ms: Fill bar start in UTC epoch milliseconds.
 *     side: Buy or sell after converting the signed position target.
 *     quantity: Positive base-asset quantity filled.
 *     price: Fill price including adverse slippage, in quote/base units.
 *     fee: Nonnegative commission in quote units.
 *     effect: Entry, exit or reversal for unambiguous chart trade markers.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SimulatedFill".
 */
export interface SimulatedFill {
  effect?: Effect;
  fee: Fee;
  price: Price2;
  quantity: Quantity;
  side: Side;
  time_ms: TimeMs5;
}
export interface Metrics4 {
  [k: string]: number | undefined;
}
/**
 * A strategy order queued on a closed bar and its simulated outcome.
 *
 * Attributes:
 *     time_ms: Start of the closed bar on which the order was queued.
 *     action: long or short entry target, or close.
 *     quantity: Target absolute base quantity; zero for close.
 *     reference: Close of the bar the order was queued on, the planned
 *         entry of live signals.
 *     stop: Protective stop declared with an entry, if any.
 *     target: Profit target declared with an entry, if any.
 *     comment: Plain-text reason given by the strategy.
 *     status: pending (no later bar yet), filled, rejected for
 *         insufficient simulated equity, or unchanged (the position
 *         already matched).
 *     fill_time_ms: Start of the bar whose open filled the order.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyOrder".
 */
export interface StrategyOrder {
  action: Action;
  comment?: Comment;
  fill_time_ms?: FillTimeMs;
  quantity: Quantity1;
  reference: Reference;
  status: Status2;
  stop?: Stop;
  target?: Target;
  time_ms: TimeMs6;
}
export interface PlotStyles {
  [k: string]: PlotStyleSpec | undefined;
}
/**
 * A simulated round trip reconstructed from verified fills.
 *
 * Attributes:
 *     direction: LONG or SHORT.
 *     entry_time_ms: Start of the bar of the opening fill.
 *     exit_time_ms: Start of the bar of the closing fill; None while open.
 *     quantity: Largest absolute base quantity held.
 *     entry_price: Quantity-weighted average opening price.
 *     exit_price: Quantity-weighted average closing price; None while open.
 *     fees: Commissions of every fill of the trade.
 *     pnl: Realized profit after fees; None while open.
 *     return_pct: pnl relative to the opening notional; None while open.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyTrade".
 */
export interface StrategyTrade {
  direction: Direction2;
  entry_price: EntryPrice;
  entry_time_ms: EntryTimeMs;
  exit_price?: ExitPrice;
  exit_time_ms?: ExitTimeMs;
  fees?: Fees;
  pnl?: Pnl;
  quantity: Quantity2;
  return_pct?: ReturnPct;
}
/**
 * One completed study in the NDJSON batch stream.
 *
 * Attributes:
 *     index: Original request position, integer from zero through fifteen.
 *     entry: Independent result or error for that position. Each index is
 *         emitted once, in completion order rather than request order.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptBatchFrame".
 */
export interface ScriptBatchFrame {
  entry: ScriptBatchEntry;
  index: Index;
}
/**
 * One study of a batched run.
 *
 * Attributes:
 *     script_id: Tenant slug, ``builtin:<id>`` or ``plugin:<entry>:<id>``.
 *     version: Pinned tenant version, or latest when omitted.
 *     inputs: Input overrides of this study.
 *     base_etag: Etag of this study's result the client still holds; the
 *         entry may then carry a patch against it instead of the result.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptBatchItem".
 */
export interface ScriptBatchItem {
  base_etag?: BaseEtag;
  inputs?: Inputs8;
  script_id: ScriptId13;
  version?: Version13;
}
export interface Inputs8 {
  [k: string]: JsonValue | undefined;
}
/**
 * Per-study outcomes of a batched run, in request order.
 *
 * Attributes:
 *     results: One entry per requested study.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptBatchResult".
 */
export interface ScriptBatchResult {
  results: Results;
}
/**
 * Runs several studies over one fetch of the same chart candles.
 *
 * The shared fields select the candles and simulation settings; top-level
 * ``inputs`` are merged under each study's own.
 *
 * Attributes:
 *     runs: One through sixteen studies, run in order.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptBatchRun".
 */
export interface ScriptBatchRun {
  benchmark_instrument?: BenchmarkInstrument;
  commission_bps?: CommissionBps;
  currency_rates?: CurrencyRates;
  from_ms?: FromMs3;
  include_analytics?: IncludeAnalytics;
  include_open?: IncludeOpen;
  initial_equity?: InitialEquity;
  inputs?: Inputs9;
  instrument_id: InstrumentId9;
  limit?: Limit1;
  persist?: Persist;
  runs: Runs1;
  slippage_bps?: SlippageBps;
  strategy_properties?: StrategyProperties;
  tf: Timeframe;
  to_ms?: ToMs3;
  version?: Version14;
  window_from_ms?: WindowFromMs;
}
export interface Inputs9 {
  [k: string]: JsonValue | undefined;
}
/**
 * Imports the scripts among selected files as the caller's own.
 *
 * Attributes:
 *     files: Selected ``.py`` files (scripts and the helper modules and
 *         packages they import) and ``.pine`` files (Pine scripts and
 *         libraries), at most five hundred.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptImport".
 */
export interface ScriptImport {
  files: Files;
}
/**
 * What an import saved.
 *
 * Attributes:
 *     scripts: One outcome per script file, in path order.
 *     skipped: Files that could not be read, with the reason.
 *     files: Number of files received.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptImportResult".
 */
export interface ScriptImportResult {
  files: Files1;
  scripts: Scripts1;
  skipped?: Skipped;
}
/**
 * Creates an immutable script version with explicit type and dependencies.
 *
 * Attributes:
 *     script_id: Stable tenant-local slug; must match the path on updates.
 *     kind: One of the five script roles; immutable after creation.
 *     name: Display title, one to one hundred twenty characters.
 *     source: UTF-8 Python, Pine or Rust source, at most
 *         sixty-four KiB.
 *     overlay: Whether indicator/strategy plots share the main price pane.
 *     defaults: Default JSON input values overridden by an individual run.
 *     libraries: Python import aliases mapped to pinned library versions.
 *     expected_version: Optimistic lock for edits; required for a new version.
 *     requests: Up to four declared cross-symbol/timeframe source aliases.
 *     declared: Whether name, overlay, defaults, requests and the fields
 *         below come from the class declarations (``TITLE``, ``INPUTS``,
 *         ``REQUESTS``...); the engine reads them in the isolated runner
 *         on every save. Imported scripts are declared.
 *     module: Dotted module name of the source when it belongs to a
 *         package (relative imports resolve from it), otherwise None.
 *     modules: Helper modules the source imports, by dotted module name
 *         (a package by its own name); they load only inside the runner.
 *     inputs: Declared inputs in display order.
 *     short_title: Compact legend name.
 *     description: Catalog description.
 *     category: Catalog section.
 *     periods: Calendar periods read with ``ctx.period``.
 *     metrics: Market data a filter loads beyond the snapshot.
 *     strategy: A declared strategy's class properties (Python
 *         ``PROPERTIES`` keys), set by the server on save; None
 *         otherwise.
 *     language: ``python`` (the default, left out of output), ``pine``
 *         or ``rust``. A Pine script's name, overlay, inputs and
 *         defaults come from its declarations on every save; it has no
 *         requests, modules or periods, and its ``libraries`` pin
 *         import paths. A Rust script's name, overlay, inputs and
 *         defaults come from its module declaration on every save; it
 *         has no requests, modules, periods or libraries. The Rust
 *         engine compiles, validates and runs Rust source; this Python
 *         service refuses it.
 *     pine: What the compiler read from a Pine script, set by the server
 *         on save; None for Python.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptInput".
 */
export interface ScriptInput {
  category?: Category2;
  declared?: Declared;
  defaults?: Defaults1;
  description?: Description2;
  expected_version?: ExpectedVersion;
  inputs?: Inputs10;
  kind: Kind6;
  language?: Language3;
  libraries?: Libraries;
  metrics?: Metrics5;
  module?: Module;
  modules?: Modules1;
  name: Name6;
  overlay?: Overlay3;
  periods?: Periods;
  pine?: PineDeclaration | null;
  requests?: Requests3;
  script_id: ScriptId14;
  short_title?: ShortTitle2;
  source: Source5;
  strategy?: Strategy4;
}
export interface Defaults1 {
  [k: string]: JsonValue | undefined;
}
export interface Inputs10 {
  [k: string]: InputSpec | undefined;
}
export interface Libraries {
  [k: string]: LibraryRef | undefined;
}
export interface Modules1 {
  /**
   * This interface was referenced by `Modules1`'s JSON-Schema definition
   * via the `patternProperty` "^[A-Za-z_][A-Za-z0-9_]{0,63}(\.[A-Za-z_][A-Za-z0-9_]{0,63}){0,7}$".
   */
  [k: string]: string | undefined;
}
export interface Requests3 {
  [k: string]: SeriesRequest | undefined;
}
/**
 * Declares another symbol/resolution before isolated indicator execution.
 *
 * Attributes:
 *     instrument_id: Optional canonical symbol; defaults to the chart symbol.
 *     tf: Requested resolution, with confirmed-bar visibility enforced by
 *         host; "auto" picks the chart's lower timeframe for intrabars.
 *     limit: Maximum closed source bars, one through five hundred (five
 *         thousand for intrabars).
 *     intrabars: Lower-timeframe bars inside the newest chart bars.
 *     tf_input: Input whose value, unless "auto", replaces ``tf``.
 *     unless: Optional bar field; intrabars are fetched only for chart
 *         bars that lack it.
 *     unless_input: Boolean input that switches ``unless`` on.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SeriesRequest".
 */
export interface SeriesRequest {
  instrument_id?: InstrumentId10;
  intrabars?: Intrabars;
  limit?: Limit2;
  tf: Tf2;
  tf_input?: TfInput;
  unless?: Unless;
  unless_input?: UnlessInput;
}
/**
 * Requests a reproducible run using closed, real backend candles.
 *
 * Attributes:
 *     version: Pinned script version, or latest when omitted.
 *     instrument_id: Canonical venue:market:symbol identifier.
 *     tf: Supported chart timeframe, one second through one calendar month.
 *     limit: Maximum closed bars, from two through five thousand.
 *     from_ms: Optional inclusive UTC epoch millisecond lower boundary.
 *     to_ms: Optional exclusive UTC epoch millisecond visibility boundary.
 *     window_from_ms: Optional start of the displayed window; intrabar
 *         requests then cover only chart bars from there on.
 *     include_open: Evaluate the provisional last bar for indicators only;
 *         alerts and simulated orders always require closed bars.
 *     inputs: JSON input values overriding the version's defaults.
 *     initial_equity: Positive initial simulated cash in quote units; a
 *         Python strategy's ``initial_capital`` unless it is 10,000.
 *     commission_bps: Commission in basis points per simulated fill; a
 *         Python strategy's percent commission when above zero.
 *     slippage_bps: Adverse simulated slippage in basis points per fill;
 *         for a Python strategy, ticks at the first bar's open when
 *         above zero.
 *     strategy_properties: A strategy's ``strategy()`` properties to
 *         replace for this run, as the Strategy Tester's Properties
 *         (``initial_capital``, ``commission_type``, ``commission_value``,
 *         ``slippage``, ``default_qty_type``, ``default_qty_value``,
 *         ``pyramiding``, ``currency``, ``margin_long``, ``margin_short``,
 *         ``process_orders_on_close``, ``use_bar_magnifier`` and the
 *         other ``strategy()`` arguments), over a Pine strategy's
 *         declaration or a Python strategy's ``PROPERTIES``; ignored for
 *         other scripts.
 *     currency_rates: The account currency's rate feed — ``(time each
 *         takes effect, rate)`` pairs, the previous daily closes of the
 *         pair in units of the account currency per unit of the symbol's
 *         quote currency, as TradingView takes them. A strategy whose
 *         ``currency`` differs from the symbol's quote converts at it;
 *         such a run without a feed reaching the window is refused.
 *     benchmark_instrument: The benchmark symbol a strategy compares
 *         against; the service fetches its closes aligned with the run's
 *         bars, and the report computes the alpha, beta and information
 *         ratio. Strategies only.
 *     include_analytics: Attach the metrics contract bundle
 *         (``analytics``) to a strategy's result when a metrics provider
 *         is wired; strategies only. Off by default so the chart hot
 *         path stays lean.
 *     persist: Keep the run in the backtest history
 *         (``GET /v1/backtests``); strategies only, and the service
 *         must have a database configured.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptRun".
 */
export interface ScriptRun {
  benchmark_instrument?: BenchmarkInstrument1;
  commission_bps?: CommissionBps1;
  currency_rates?: CurrencyRates1;
  from_ms?: FromMs4;
  include_analytics?: IncludeAnalytics1;
  include_open?: IncludeOpen1;
  initial_equity?: InitialEquity1;
  inputs?: Inputs11;
  instrument_id: InstrumentId11;
  limit?: Limit3;
  persist?: Persist1;
  slippage_bps?: SlippageBps1;
  strategy_properties?: StrategyProperties1;
  tf: Timeframe;
  to_ms?: ToMs4;
  version?: Version15;
  window_from_ms?: WindowFromMs1;
}
export interface Inputs11 {
  [k: string]: JsonValue | undefined;
}
/**
 * The outcome of validating a script without running it.
 *
 * Attributes:
 *     valid: Always true; an invalid script is an error response with
 *         diagnostics.
 *     kind: The script's role.
 *     executed: Always false: validation never runs user code.
 *     language: ``pine`` for a Pine script and ``rust`` for one the
 *         Rust engine validated; left out for Python.
 *     declaration: What the Pine compiler read: role, version, title,
 *         inputs, requests, imports and alert conditions; for a Rust
 *         script, its module manifest's declaration; left out for
 *         Python.
 *     inputs: A Pine or Rust script's typed inputs in declaration
 *         order, as the settings dialog renders them; left out for
 *         Python.
 *     diagnostics: A Pine script's compiler warnings with line and
 *         column; left out when there are none.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptValidation".
 */
export interface ScriptValidation {
  declaration?: PineDeclaration | null;
  diagnostics?: Diagnostics1;
  executed: Executed;
  inputs?: Inputs12;
  kind: Kind7;
  language?: Language4;
  valid: Valid;
}
/**
 * A tenant-visible immutable, content-addressed script version.
 *
 * Attributes:
 *     version: Positive monotonically increasing version number.
 *     source_hash: SHA-256 of the source and dependency/input configuration.
 *     created_at_ms: Creation time in UTC epoch milliseconds.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScriptVersion".
 */
export interface ScriptVersion {
  category?: Category3;
  created_at_ms: CreatedAtMs4;
  declared?: Declared1;
  defaults?: Defaults2;
  description?: Description3;
  expected_version?: ExpectedVersion1;
  inputs?: Inputs13;
  kind: Kind8;
  language?: Language5;
  libraries?: Libraries1;
  metrics?: Metrics6;
  module?: Module1;
  modules?: Modules2;
  name: Name7;
  overlay?: Overlay4;
  periods?: Periods1;
  pine?: PineDeclaration | null;
  requests?: Requests4;
  script_id: ScriptId15;
  short_title?: ShortTitle3;
  source: Source6;
  source_hash: SourceHash5;
  strategy?: Strategy5;
  version: Version16;
}
export interface Defaults2 {
  [k: string]: JsonValue | undefined;
}
export interface Inputs13 {
  [k: string]: InputSpec | undefined;
}
export interface Libraries1 {
  [k: string]: LibraryRef | undefined;
}
export interface Modules2 {
  /**
   * This interface was referenced by `Modules2`'s JSON-Schema definition
   * via the `patternProperty` "^[A-Za-z_][A-Za-z0-9_]{0,63}(\.[A-Za-z_][A-Za-z0-9_]{0,63}){0,7}$".
   */
  [k: string]: string | undefined;
}
export interface Requests4 {
  [k: string]: SeriesRequest | undefined;
}
/**
 * A persisted activation and its evaluation state.
 *
 * Attributes:
 *     activation_id: Opaque identifier.
 *     version: Pinned tenant version, or 0 for catalog strategies.
 *     name: Strategy display title.
 *     source_hash: Pinned exact source identity.
 *     strategy_version_id: Identity execution deployments bind:
 *         ``<script_id>:v<version>`` for tenant versions and
 *         ``<catalog id>:v<first 12 hash digits>`` for catalog classes.
 *     state: ACTIVE or PAUSED.
 *     created_at_ms: Creation time.
 *     updated_at_ms: Last configuration or state change.
 *     last_checked_ms: Last evaluation pass, None before one.
 *     last_error: Activation-wide error (such as a changed built-in or a
 *         disabled runtime), None when evaluation works.
 *     emitted: Number of new signals recorded.
 *     instruments: Progress per instrument id.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyActivation".
 */
export interface StrategyActivation {
  activation_id: ActivationId;
  channels?: Channels;
  created_at_ms: CreatedAtMs5;
  emitted?: Emitted1;
  history_bars?: HistoryBars3;
  inputs?: Inputs14;
  instrument_ids: InstrumentIds;
  instruments?: Instruments;
  last_checked_ms?: LastCheckedMs1;
  last_error?: LastError2;
  mode?: Mode;
  name: Name8;
  script_id: ScriptId16;
  source_hash: SourceHash6;
  state: State1;
  strategy_version_id: StrategyVersionId;
  tf: Timeframe;
  updated_at_ms: UpdatedAtMs;
  version?: Version17;
}
export interface Inputs14 {
  [k: string]: JsonValue | undefined;
}
export interface Instruments {
  [k: string]: ActivationInstrumentStatus | undefined;
}
/**
 * A request to evaluate a Python strategy live on closed bars.
 *
 * Attributes:
 *     script_id: Tenant strategy slug, ``builtin:<id>`` or
 *         ``plugin:<entry>:<id>``.
 *     version: Tenant version to pin; the latest when None. Ignored for
 *         catalog strategies, which pin their installed source hash.
 *     instrument_ids: Canonical instruments, one through twenty.
 *     tf: Signal timeframe.
 *     inputs: Input overrides on top of the declared defaults.
 *     mode: ALERT_ONLY, PAPER or SHADOW; AUTO_LIVE is refused with
 *         TRADE_MODE_DISABLED.
 *     channels: Notification channels (UI and external subscriptions).
 *     history_bars: Closed bars evaluated per pass, the strategy's warmup.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyActivationInput".
 */
export interface StrategyActivationInput {
  channels?: Channels1;
  history_bars?: HistoryBars4;
  inputs?: Inputs15;
  instrument_ids: InstrumentIds1;
  mode?: Mode1;
  script_id: ScriptId17;
  tf: Timeframe;
  version?: Version18;
}
export interface Inputs15 {
  [k: string]: JsonValue | undefined;
}
/**
 * Owned activations.
 *
 * Attributes:
 *     activations: Activations, newest first.
 *     runtime_enabled: Whether tenant source can execute (Docker runner).
 *     forwarding_enabled: Whether PAPER/SHADOW entries reach the execution
 *         engine in this deployment.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyActivationList".
 */
export interface StrategyActivationList {
  activations: Activations;
  forwarding_enabled: ForwardingEnabled;
  runtime_enabled: RuntimeEnabled;
}
/**
 * An indicator or script value column.
 *
 * Attributes:
 *     column_id: Id filters and sorting use: 1 to 32 lowercase letters,
 *         digits or ``_``, starting with a letter, not a fixed column id.
 *     script_id: Built-in (``builtin:<id>``), plugin or own script.
 *     version: Own script version, latest when None.
 *     inputs: Input overrides of this column.
 *     tf: Timeframe of the bars the script runs on.
 *     plot: The plot to read, by its result series name; the first plot
 *         when None and no alertcondition is named.
 *     alertcondition: An alert condition (Pine ``alertcondition()`` or
 *         an alert event name) to read as 1 on bars where it fired and
 *         0 elsewhere.
 *     title: Column title; the script's name when empty.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenColumn".
 */
export interface ScreenColumn {
  alertcondition?: Alertcondition;
  column_id: ColumnId;
  inputs?: Inputs16;
  plot?: Plot2;
  script_id: ScriptId18;
  tf?: Timeframe;
  title?: Title9;
  version?: Version19;
}
export interface Inputs16 {
  [k: string]: JsonValue | undefined;
}
/**
 * A value column resolved and pinned when its screen started.
 *
 * Attributes:
 *     column_id: Column id.
 *     script_id: Script id.
 *     version: Own script version, or 0 for a catalog script.
 *     source_hash: Exact source identity evaluated.
 *     title: Column title.
 *     kind: The script's role.
 *     language: ``python``, ``pine`` or ``rust``.
 *     tf: Timeframe of its bars.
 *     plot: The plot read, or None.
 *     alertcondition: The alert condition read, or None.
 *     inputs: Effective inputs (defaults plus overrides).
 *     plots: The plot names the script gave on its first successful
 *         evaluation; empty until then.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenColumnPin".
 */
export interface ScreenColumnPin {
  alertcondition?: Alertcondition1;
  column_id: ColumnId1;
  inputs?: Inputs17;
  kind: Kind9;
  language: Language6;
  plot?: Plot3;
  plots?: Plots3;
  script_id: ScriptId19;
  source_hash: SourceHash7;
  tf: Tf3;
  title: Title10;
  version: Version20;
}
export interface Inputs17 {
  [k: string]: JsonValue | undefined;
}
/**
 * An instrument the screen could not evaluate, and why.
 *
 * Attributes:
 *     instrument_id: Instrument.
 *     error: Reason.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenFailure".
 */
export interface ScreenFailure {
  error: Error4;
  instrument_id: InstrumentId12;
}
/**
 * A condition on a column; a row must pass every filter.
 *
 * Attributes:
 *     column: A fixed column id or a value column's id.
 *     op: ``above``, ``below``, ``at_least``, ``at_most``, ``equal`` and
 *         ``not_equal`` compare the latest value; ``between`` and
 *         ``outside`` compare it with ``value`` and ``value2``;
 *         ``crossed_above`` and ``crossed_below`` look for a cross on one
 *         of the last ``within`` bars.
 *     value: The number to compare with.
 *     value2: The upper bound of ``between`` and ``outside``.
 *     against: Another column to compare with instead of ``value``; its
 *         values are aligned with this column's from the latest bar back.
 *     within: For a cross, the bars it may be found on (1 to 20).
 *     closed: Leaves out a column's bar that is still forming.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenFilter".
 */
export interface ScreenFilter {
  against?: Against;
  closed?: Closed1;
  column: Column1;
  op: Op;
  value?: Value5;
  value2?: Value21;
  within?: Within;
}
/**
 * Body of ``POST /v1/screens``.
 *
 * Attributes:
 *     universe: The instruments to evaluate.
 *     columns: Up to 15 indicator or script value columns.
 *     filters: Up to 20 filters, combined with AND.
 *     max_symbols: Most instruments evaluated (1 to 10,000).
 *     order_by: For a venue universe, ``symbol`` evaluates by id and
 *         ``turnover`` the highest 24h turnover first.
 *     history_bars: Bars each value column's script reads (50 to 1000).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenInput".
 */
export interface ScreenInput {
  columns?: Columns1;
  filters?: Filters;
  history_bars?: HistoryBars5;
  max_symbols?: MaxSymbols1;
  order_by?: OrderBy1;
  universe: ScreenUniverse;
}
/**
 * The instruments a screen evaluates.
 *
 * Attributes:
 *     kind: ``watchlist`` (one of the caller's lists, in its order),
 *         ``preset`` (a venue's preset list) or ``venue`` (every
 *         instrument of a venue, optionally of one market type and
 *         matching a search).
 *     watchlist_id: The list of a watchlist universe.
 *     preset_id: The preset of a preset universe.
 *     venue: The venue of a venue universe.
 *     market_type: Optional market type of a venue universe.
 *     query: Optional symbol or name search of a venue universe.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenUniverse".
 */
export interface ScreenUniverse {
  kind: Kind10;
  market_type?: MarketType | null;
  preset_id?: PresetId;
  query?: Query1;
  venue?: Venue | null;
  watchlist_id?: WatchlistId;
}
/**
 * Progress and results of a screen.
 *
 * Attributes:
 *     job_id: Opaque tenant-owned id.
 *     status: pending, running, complete, failed or cancelled.
 *     created_at_ms: Submission time, UTC epoch milliseconds.
 *     request: The screen as submitted.
 *     columns: Every value column, pinned.
 *     total: Instruments selected (at most ``max_symbols``).
 *     scanned: Instruments evaluated so far.
 *     universe_count: Instruments of the universe before the bound.
 *     excluded: Evaluated instruments a filter left out.
 *     rows: Instruments that passed every filter, in evaluation order.
 *     unavailable: Instruments without the data the screen needs.
 *     errors: Instruments whose evaluation failed (a script error).
 *     error: Job-level error, otherwise None.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenJob".
 */
export interface ScreenJob {
  columns?: Columns2;
  created_at_ms: CreatedAtMs6;
  error?: Error5;
  errors?: Errors1;
  excluded?: Excluded;
  job_id: JobId2;
  request: ScreenInput;
  rows?: Rows1;
  scanned?: Scanned1;
  status: Status3;
  total?: Total1;
  unavailable?: Unavailable1;
  universe_count?: UniverseCount2;
}
/**
 * An instrument that passed every filter.
 *
 * Attributes:
 *     instrument_id: Instrument.
 *     values: The latest value of every fixed and value column by column
 *         id; None where it is missing (warm-up, short history).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenRow".
 */
export interface ScreenRow {
  instrument_id: InstrumentId13;
  values: Values1;
}
export interface Values1 {
  [k: string]: number | null | undefined;
}
/**
 * A venue's preset list of instruments.
 *
 * Attributes:
 *     preset_id: Preset id.
 *     venue: Venue of its instruments.
 *     title: Display name.
 *     instrument_ids: Instruments in order.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenPreset".
 */
export interface ScreenPreset {
  instrument_ids: InstrumentIds2;
  preset_id: PresetId1;
  title: Title11;
  venue: Venue;
}
/**
 * Answer of ``GET /v1/screener/presets``.
 *
 * Attributes:
 *     presets: Presets of the enabled venues.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenPresetList".
 */
export interface ScreenPresetList {
  presets: Presets;
}
/**
 * What a script offers a value column (``GET /v1/screener/outputs``).
 *
 * Attributes:
 *     script_id: Script id.
 *     version: Own script version, or 0 for a catalog script.
 *     title: Script name.
 *     kind: The script's role.
 *     language: ``python``, ``pine`` or ``rust``.
 *     inputs: Declared inputs (``InputSpec`` objects) by id.
 *     defaults: Default input values by id.
 *     plots: Plot series names, known before a run for Pine scripts;
 *         empty for Python scripts, whose plots a first screen reports.
 *     screener_plots: The Pine plots shown in the Pine Screener
 *         (``display.pine_screener``).
 *     alertconditions: Pine ``alertcondition()`` titles.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenSourceOutputs".
 */
export interface ScreenSourceOutputs {
  alertconditions: Alertconditions2;
  defaults: Defaults3;
  inputs: Inputs18;
  kind: Kind11;
  language: Language7;
  plots: Plots4;
  screener_plots: ScreenerPlots;
  script_id: ScriptId20;
  title: Title12;
  version: Version21;
}
export interface Defaults3 {
  [k: string]: JsonValue | undefined;
}
export interface Inputs18 {
  [k: string]:
    | {
        [k: string]: JsonValue | undefined;
      }
    | undefined;
}
/**
 * How the Terminal shows a saved screen.
 *
 * Attributes:
 *     sort_column: Column the rows sort by, or None for evaluation order.
 *     sort_descending: Whether the sort is descending.
 *     hidden: Column ids not shown.
 *     mode: ``standard`` or ``pine`` (the Pine Screener).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenView".
 */
export interface ScreenView {
  hidden?: Hidden3;
  mode?: Mode2;
  sort_column?: SortColumn;
  sort_descending?: SortDescending;
}
/**
 * A saved screen of a user.
 *
 * Attributes:
 *     setup_id: ``ss_`` and 16 hexadecimal digits.
 *     name: Setup name.
 *     screen: The screen.
 *     view: Sorting, hidden columns and mode.
 *     revision: Grows by one on every change.
 *     created_at_ms: Creation time.
 *     updated_at_ms: Time of the last change.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenerSetup".
 */
export interface ScreenerSetup {
  created_at_ms: CreatedAtMs7;
  name: Name9;
  revision: Revision;
  screen: ScreenInput;
  setup_id: SetupId;
  updated_at_ms: UpdatedAtMs1;
  view: ScreenView;
}
/**
 * Body of ``POST /v1/screener-setups`` and ``PUT .../{setup_id}``.
 *
 * Attributes:
 *     name: Setup name, 1 to 64 characters.
 *     screen: The screen.
 *     view: Sorting, hidden columns and mode.
 *     revision: On ``PUT``, the revision the change was made from; a
 *         newer stored revision answers 409.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenerSetupInput".
 */
export interface ScreenerSetupInput {
  name: Name10;
  revision?: Revision1;
  screen: ScreenInput;
  view?: ScreenView;
}
/**
 * Answer of ``GET /v1/screener-setups``.
 *
 * Attributes:
 *     setups: The caller's setups, oldest first.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ScreenerSetupList".
 */
export interface ScreenerSetupList {
  setups: Setups;
}
/**
 * One notification of a Python strategy or alert on one exact venue instrument and closed bar. Mode is ALERT_ONLY for alerts.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Signal".
 */
export interface Signal {
  /**
   * Deterministic id derived from dedupe_key.
   */
  signal_id: string;
  /**
   * Unique per tenant: strategy signals key tenant, activation, source hash, instrument, bar, kind and direction; alerts key the job, script version, condition and bar.
   */
  dedupe_key: string;
  tenant_id: string;
  /**
   * Script id of the strategy or alert.
   */
  strategy_id: string;
  /**
   * Immutable script version; execution deployments bind it.
   */
  strategy_version_id: string;
  /**
   * Hash of the script source that produced the signal.
   */
  source_hash: string;
  instrument_id: InstrumentId;
  /**
   * NONE denotes a directionless Python alert.
   */
  direction: 'LONG' | 'SHORT' | 'NONE';
  timeframe: Timeframe;
  kind: SignalKind;
  severity: Severity1;
  mode: ExecutionMode;
  bar_start_ms: TimestampMs;
  bar_close_ms: TimestampMs;
  evaluated_at_ms: TimestampMs;
  data_source: FeedState;
  /**
   * Planned entry (close of the signal bar) of ENTRY_CONFIRMED; null otherwise.
   */
  entry_price: DecimalString | null;
  /**
   * Stop the strategy declared with the entry, if any.
   */
  stop_price: DecimalString | null;
  /**
   * Target the strategy declared with the entry, if any.
   */
  target_price: DecimalString | null;
  /**
   * Reward/risk of entry, stop and target, when all three are set.
   */
  rr: DecimalString | null;
  /**
   * Human-readable summary.
   */
  message: string;
  /**
   * Name of the alert condition that matched (CUSTOM_ALERT); null for strategy signals.
   */
  condition: string | null;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SignalList".
 */
export interface SignalList {
  signals: Signal[];
  next_cursor?: string | null;
}
/**
 * Local-time window in which deliveries are held back, except bypass severities.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "QuietHours".
 */
export interface QuietHours {
  start: string;
  end: string;
  /**
   * IANA time zone, e.g. Asia/Taipei.
   */
  tz: string;
  bypass_severities?: Severity1[];
}
/**
 * Where and when a tenant receives signal notifications. Channel credentials stay on the server. Browser registrations are write-only and omitted from responses.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertSubscription".
 */
export interface AlertSubscription {
  subscription_id: string;
  channel: 'TELEGRAM' | 'LINE' | 'EMAIL' | 'WEBHOOK' | 'WHATSAPP' | 'WEB_PUSH';
  /**
   * Telegram chat id, WhatsApp E.164 phone number, Web Push device identifier, LINE user id, e-mail address or HTTPS webhook URL.
   */
  target: string;
  /**
   * Empty means every kind.
   */
  kinds: SignalKind[];
  min_severity: Severity1;
  /**
   * Empty means every strategy.
   */
  strategy_ids: string[];
  enabled: boolean;
  quiet_hours?: QuietHours | null;
  /**
   * Private browser PushSubscription input. Never returned. Required for initial WEB_PUSH registration.
   */
  web_push?: {
    /**
     * HTTPS endpoint on a supported browser push service.
     */
    endpoint: string;
    keys: {
      /**
       * Base64url uncompressed P-256 public encryption key.
       */
      p256dh: string;
      /**
       * Base64url 16-byte authentication secret; write only.
       */
      auth: string;
    };
  };
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertSubscriptionList".
 */
export interface AlertSubscriptionList {
  subscriptions: AlertSubscription[];
  /**
   * Channels the server has credentials for; deliveries on other channels stay pending until a service with credentials sends them.
   */
  configured_channels: (
    | 'UI'
    | 'TELEGRAM'
    | 'LINE'
    | 'EMAIL'
    | 'WEBHOOK'
    | 'EXECUTION'
    | 'WHATSAPP'
    | 'WEB_PUSH'
  )[];
  /**
   * Public VAPID application server key, or null when push is not configured.
   */
  web_push_public_key?: string | null;
}
/**
 * Tenant delivery progress. Delivered means provider acceptance, not receipt or read confirmation.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "AlertDelivery".
 */
export interface AlertDelivery {
  /**
   * Opaque durable outbox identifier.
   */
  delivery_id: string;
  /**
   * Notification channel.
   */
  channel: string;
  /**
   * Pending retry, provider accepted, or permanently failed.
   */
  status: 'PENDING' | 'DELIVERED' | 'DEAD';
  /**
   * Completed delivery attempts.
   */
  attempts: number;
  /**
   * Redacted last failure, if any.
   */
  last_error: string | null;
}
/**
 * What a strategy run returns beside the shared ScriptResult fields (ScriptResult.pine.strategy for Pine strategies): the Strategy Report, every fill for the chart's execution marks and the orders still waiting.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyReportOutput".
 */
export interface StrategyReportOutput {
  report: BacktestReport;
  /**
   * Every fill in order.
   */
  fills: BacktestFill[];
  /**
   * Orders still waiting to fill.
   */
  pending: BacktestOrder[];
}
/**
 * TradingView's Strategy Report as joseph-backtest computes it: the Overview, Performance, Trades analysis and Risk/performance ratios tabs, the equity chart, the List of trades and the Properties tab. Money is in the account currency.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestReport".
 */
export interface BacktestReport {
  /**
   * Starting equity.
   */
  initial_capital: number;
  all: BacktestSideStats;
  long: BacktestSideStats;
  short: BacktestSideStats;
  /**
   * Open P&L in percent of initial capital.
   */
  open_pnl_pct: number;
  /**
   * Buy and hold: the whole capital at the first bar's open, to the last close.
   */
  buy_hold_pnl: number;
  /**
   * buy_hold_pnl in percent of initial capital.
   */
  buy_hold_pct: number;
  /**
   * Net profit minus the buy-and-hold profit.
   */
  outperformance: number;
  /**
   * Sharpe ratio of monthly returns.
   */
  sharpe: number | null;
  /**
   * Sortino ratio of monthly returns.
   */
  sortino: number | null;
  /**
   * Compound annual growth rate, percent.
   */
  cagr: number | null;
  /**
   * Max intrabar drawdown plus max margin used (capped at capital).
   */
  account_size_required: number;
  /**
   * Net profit in percent of the account size required.
   */
  return_on_account_size: number | null;
  /**
   * Net profit in percent of |largest loss|.
   */
  net_profit_pct_of_largest_loss: number | null;
  /**
   * Average margin on bars in the market.
   */
  avg_margin_used: number;
  /**
   * Largest margin at a bar close.
   */
  max_margin_used: number;
  /**
   * Net profit in percent of max margin used.
   */
  margin_efficiency: number | null;
  /**
   * Margin calls.
   */
  margin_calls: number;
  /**
   * Contracts liquidated by margin calls.
   */
  liquidated_volume: number;
  /**
   * Largest single margin-call liquidation.
   */
  largest_liquidated_volume: number;
  /**
   * Average margin of a closed trade: the mean margin on the bars the trade was in the market at a close (its entry bar up to, but not including, its exit bar). Trades that opened and closed on one bar contribute no sample; null when no trade has one.
   */
  avg_margin_per_trade: number | null;
  /**
   * Net profit per unit of average margin used.
   */
  avg_profit_per_unit_margin: number | null;
  /**
   * Max close-to-close equity drawdown.
   */
  max_drawdown: number;
  /**
   * max_drawdown in percent of its peak.
   */
  max_drawdown_pct: number;
  /**
   * TradingView's headline max equity drawdown (intrabar).
   */
  max_drawdown_intrabar: number;
  /**
   * max_drawdown_intrabar in percent of its peak.
   */
  max_drawdown_intrabar_pct: number;
  /**
   * Average close-to-close drawdown.
   */
  avg_drawdown: number | null;
  /**
   * Average drawdown length in bars.
   */
  avg_drawdown_bars: number | null;
  /**
   * Max close-to-close equity run-up.
   */
  max_runup: number;
  /**
   * max_runup in percent of its trough.
   */
  max_runup_pct: number;
  /**
   * Max equity run-up (intrabar).
   */
  max_runup_intrabar: number;
  /**
   * max_runup_intrabar in percent of its trough.
   */
  max_runup_intrabar_pct: number;
  /**
   * Average close-to-close run-up.
   */
  avg_runup: number | null;
  /**
   * Average run-up length in bars.
   */
  avg_runup_bars: number | null;
  /**
   * Net profit / max close-to-close drawdown.
   */
  return_of_max_drawdown: number | null;
  /**
   * The alternating run-up and drawdown segments of the close-to-close equity curve.
   */
  periods: BacktestPeriod[];
  /**
   * Number of close-to-close drawdown segments.
   */
  drawdown_periods: number;
  /**
   * Length in bars of the longest close-to-close drawdown segment.
   */
  longest_drawdown_bars: number | null;
  /**
   * The equity's fall from its running peak at the last bar.
   */
  current_drawdown: number;
  /**
   * current_drawdown in percent of the running peak.
   */
  current_drawdown_pct: number;
  /**
   * Bars since the running peak (0 at a new high).
   */
  current_drawdown_bars: number;
  /**
   * The equity chart, one point per bar.
   */
  equity: BacktestEquityPoint[];
  /**
   * The List of trades: closed trades, then open ones.
   */
  trades: BacktestTradeRow[];
  streaks: BacktestStreaks;
  time_patterns: BacktestTimePatterns;
  /**
   * Profit and loss by entry signal, sorted by signal name.
   */
  signals: BacktestSignalStats[];
  /**
   * Monte Carlo analytics of the closed trades' order permutation; null when the run has no closed trades.
   */
  monte_carlo: BacktestMonteCarlo | null;
  /**
   * Rolling-window analytics: windows of consecutive closed trades and windows of consecutive bars over the equity curve; null when the run has too little data for both windows.
   */
  rolling: BacktestRolling | null;
  /**
   * Seasonality analytics: the realized profit and loss by month, year and weekday, and the entry grid of profit and loss by entry hour and weekday; null without closed trades.
   */
  seasonality: BacktestSeasonality | null;
  /**
   * Trade-outcome analytics beyond TradingView: the VaR and CVaR of the trades' and the equity's returns, the pain and ulcer indexes of the equity curve's drawdowns and the time in market; null without bars.
   */
  outcomes: BacktestOutcomes | null;
  /**
   * Benchmark analytics beyond TradingView: the comparison equity normalized to the initial capital and the alpha, beta and information ratio against the benchmark symbol; null when the run names no benchmark.
   */
  benchmark: BacktestBenchmark | null;
  properties: BacktestProperties;
}
/**
 * Metrics of one side (all, long or short) of a strategy's closed trades. Money is in the account currency; percentages are of initial capital unless named otherwise. A ratio or average with nothing to divide by is null.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSideStats".
 */
export interface BacktestSideStats {
  /**
   * Sum of closed trades' profit after commission.
   */
  net_profit: number;
  /**
   * net_profit in percent of initial capital.
   */
  net_profit_pct: number;
  /**
   * Sum of winning trades.
   */
  gross_profit: number;
  /**
   * gross_profit in percent of initial capital.
   */
  gross_profit_pct: number;
  /**
   * Sum of losing trades, as a positive number.
   */
  gross_loss: number;
  /**
   * gross_loss in percent of initial capital.
   */
  gross_loss_pct: number;
  /**
   * gross_profit / gross_loss.
   */
  profit_factor: number | null;
  /**
   * Commission paid on closed trades.
   */
  commission: number;
  /**
   * Closed trades.
   */
  total_trades: number;
  /**
   * Trades with profit above zero.
   */
  winners: number;
  /**
   * Trades with profit below zero.
   */
  losers: number;
  /**
   * Trades with zero profit.
   */
  even: number;
  /**
   * winners in percent of total_trades.
   */
  percent_profitable: number | null;
  /**
   * Average trade profit.
   */
  avg_trade: number | null;
  /**
   * Average trade profit in percent of entry value.
   */
  avg_trade_pct: number | null;
  /**
   * Average winning trade.
   */
  avg_win: number | null;
  /**
   * Average winning trade in percent of entry value.
   */
  avg_win_pct: number | null;
  /**
   * Average losing trade (negative).
   */
  avg_loss: number | null;
  /**
   * Average losing trade in percent of entry value.
   */
  avg_loss_pct: number | null;
  /**
   * avg_win / |avg_loss|.
   */
  win_loss_ratio: number | null;
  /**
   * Largest winning trade.
   */
  largest_win: number | null;
  /**
   * Largest winning trade's percent of entry value.
   */
  largest_win_pct: number | null;
  /**
   * largest_win in percent of gross_profit.
   */
  largest_win_pct_of_gross: number | null;
  /**
   * Largest losing trade (negative).
   */
  largest_loss: number | null;
  /**
   * Largest losing trade's percent of entry value.
   */
  largest_loss_pct: number | null;
  /**
   * |largest_loss| in percent of gross_loss.
   */
  largest_loss_pct_of_gross: number | null;
  /**
   * Average bars in trades.
   */
  avg_bars: number | null;
  /**
   * Average bars in winning trades.
   */
  avg_bars_win: number | null;
  /**
   * Average bars in losing trades.
   */
  avg_bars_loss: number | null;
  /**
   * Most contracts held at a bar close.
   */
  max_contracts: number;
  /**
   * Profit of the trades still open, marked at the last close.
   */
  open_pnl: number;
  /**
   * Trades still open.
   */
  open_trades: number;
}
/**
 * One alternating segment of the close-to-close equity curve: a run-up (trough to peak) or a drawdown (peak to trough), TradingView's run-ups and drawdowns periods.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestPeriod".
 */
export interface BacktestPeriod {
  /**
   * Whether the segment is a run-up (true) or a drawdown (false).
   */
  up: boolean;
  /**
   * The bar the segment started from, its first extreme.
   */
  start_bar: number;
  /**
   * The bar the segment ended at, its last extreme.
   */
  end_bar: number;
  /**
   * The start bar's time, UTC epoch milliseconds.
   */
  start_time_ms: number;
  /**
   * The end bar's time, UTC epoch milliseconds.
   */
  end_time_ms: number;
  /**
   * The segment's length in bars, end_bar - start_bar.
   */
  bars: number;
  /**
   * The segment's equity change: positive for a run-up, negative for a drawdown.
   */
  amount: number;
  /**
   * amount in percent of the initial capital.
   */
  amount_pct: number;
}
/**
 * One bar of the Strategy Report's equity chart.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestEquityPoint".
 */
export interface BacktestEquityPoint {
  /**
   * Bar start, UTC epoch milliseconds.
   */
  time_ms: number;
  /**
   * Equity at the close.
   */
  equity: number;
  /**
   * Equity with the closed trades' commissions up to this bar added back: the curve a zero-commission run would have followed. Open positions' commissions are not yet in equity, so they are not added back either.
   */
  gross_equity: number;
  /**
   * Lowest equity within the bar.
   */
  equity_lo: number;
  /**
   * Highest equity within the bar.
   */
  equity_hi: number;
  /**
   * Close equity's fall from its running peak, zero or more.
   */
  drawdown: number;
  /**
   * drawdown in percent of the peak.
   */
  drawdown_pct: number;
  /**
   * Equity of buying with the whole capital at the first bar's open.
   */
  buy_hold_equity: number;
  /**
   * Signed position at the close.
   */
  position: number;
}
/**
 * One row of the List of trades: a closed trade, or an open one marked at the last close.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestTradeRow".
 */
export interface BacktestTradeRow {
  /**
   * Trade number, from 1.
   */
  number: number;
  /**
   * Whether the trade is long.
   */
  long: boolean;
  /**
   * Contracts.
   */
  qty: number;
  /**
   * The entry's id.
   */
  entry_id: string;
  /**
   * The entry's signal: its comment, else its id.
   */
  entry_signal: string;
  /**
   * Entry bar index.
   */
  entry_bar: number;
  /**
   * Entry bar start, UTC epoch milliseconds.
   */
  entry_time_ms: number;
  /**
   * Entry price.
   */
  entry_price: number;
  /**
   * The exit's id; null while open.
   */
  exit_id: string | null;
  /**
   * The exit's signal: its comment, else its id; null while open.
   */
  exit_signal: string | null;
  /**
   * Exit bar index; null while open.
   */
  exit_bar: number | null;
  /**
   * Exit bar start; null while open.
   */
  exit_time_ms: number | null;
  /**
   * Exit price, or the last close while open.
   */
  exit_price: number;
  /**
   * Profit after commission (open: after entry commission).
   */
  profit: number;
  /**
   * profit in percent of the entry value.
   */
  profit_pct: number;
  /**
   * Running sum of profit.
   */
  cum_profit: number;
  /**
   * cum_profit in percent of initial capital.
   */
  cum_profit_pct: number;
  /**
   * Largest open profit, zero or more.
   */
  runup: number;
  /**
   * runup in percent of the entry value.
   */
  runup_pct: number;
  /**
   * Largest open loss, zero or less.
   */
  drawdown: number;
  /**
   * drawdown in percent of the entry value.
   */
  drawdown_pct: number;
  /**
   * Whether the trade is still open.
   */
  open: boolean;
}
/**
 * TradingView's Streaks: the longest runs of consecutive winning and losing trades, by count and by total amount.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestStreaks".
 */
export interface BacktestStreaks {
  /**
   * Longest run of consecutive winning trades.
   */
  longest_win_count: number;
  /**
   * Total profit of the longest winning run.
   */
  longest_win_amount: number;
  /**
   * Longest run of consecutive losing trades.
   */
  longest_loss_count: number;
  /**
   * Total loss of the longest losing run, positive.
   */
  longest_loss_amount: number;
  /**
   * The current run of wins (+) or losses (-), 0 when the last trade broke even or there are no trades.
   */
  current: number;
}
/**
 * TradingView's Time patterns: the trades bucketed by the hour, day of week and month (UTC) they were opened in.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestTimePatterns".
 */
export interface BacktestTimePatterns {
  /**
   * Buckets by entry hour (UTC), only hours with trades.
   */
  hour: BacktestTimeBucket[];
  /**
   * Buckets by entry day of week (UTC, Sunday first).
   */
  weekday: BacktestTimeBucket[];
  /**
   * Buckets by entry month (1-12).
   */
  month: BacktestTimeBucket[];
}
/**
 * One bucket of TradingView's Time patterns: the trades opened in one hour, day of week or month.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestTimeBucket".
 */
export interface BacktestTimeBucket {
  /**
   * The bucket key: hour 0-23, day of week 0-6 (Sunday first) or month 1-12.
   */
  key: number;
  /**
   * Trades opened in the bucket.
   */
  trades: number;
  /**
   * Winning trades.
   */
  winners: number;
  /**
   * Winners as a percent of the bucket's trades.
   */
  win_rate: number | null;
  /**
   * Net profit of the bucket's trades.
   */
  net_profit: number;
  /**
   * Average length of the bucket's trades in bars.
   */
  avg_bars: number | null;
}
/**
 * One row of TradingView's per-signal profit and loss: the trades opened with one order comment, or with one order id when the comment is empty.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSignalStats".
 */
export interface BacktestSignalStats {
  /**
   * The signal: the entry comment, or the entry id when the comment is empty.
   */
  signal: string;
  /**
   * Trades with this signal.
   */
  trades: number;
  /**
   * Winning trades.
   */
  winners: number;
  /**
   * Winners as a percent of the signal's trades.
   */
  win_rate: number | null;
  /**
   * Net profit of the signal's trades.
   */
  net_profit: number;
  /**
   * Gross profit.
   */
  gross_profit: number;
  /**
   * Gross loss, positive.
   */
  gross_loss: number;
}
/**
 * Monte Carlo analytics of a run's closed trades, beyond TradingView: the trades' order is permuted draws times from a fixed seed, so the same run always yields the same numbers. Money is in the account currency.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestMonteCarlo".
 */
export interface BacktestMonteCarlo {
  /**
   * The permutation draws.
   */
  draws: number;
  /**
   * The PRNG seed the draws were generated with.
   */
  seed: number;
  final_equity: BacktestDistribution;
  max_drawdown: BacktestDistribution;
  /**
   * The share of draws whose equity curve touches zero or less: the account ran out of money.
   */
  risk_of_ruin: number;
  bands: BacktestFanBands;
}
/**
 * The percentiles of one quantity across the Monte Carlo draws, linearly interpolated between the order statistics.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestDistribution".
 */
export interface BacktestDistribution {
  /**
   * Smallest value across the draws.
   */
  min: number;
  /**
   * 5th percentile.
   */
  p5: number;
  /**
   * Median.
   */
  p50: number;
  /**
   * 95th percentile.
   */
  p95: number;
  /**
   * Largest value across the draws.
   */
  max: number;
}
/**
 * The equity fan-chart bands of the permutations: the equity after each trade (index 0 is the initial capital, index i the equity after i trades), one series per percentile.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestFanBands".
 */
export interface BacktestFanBands {
  /**
   * The 5th percentile equity after each trade.
   */
  p5: number[];
  /**
   * The median equity after each trade.
   */
  p50: number[];
  /**
   * The 95th percentile equity after each trade.
   */
  p95: number[];
}
/**
 * Rolling-window analytics of a run, beyond TradingView: windows of consecutive closed trades and windows of consecutive bars over the equity curve, each rolled one trade or one bar at a time. Money is in the account currency.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRolling".
 */
export interface BacktestRolling {
  /**
   * The closed-trade windows; null when the run has fewer trades than the window.
   */
  trades: BacktestRollingSeries | null;
  /**
   * The bar windows over the equity curve; null when the run has fewer bars than the window.
   */
  bars: BacktestRollingSeries | null;
}
/**
 * One rolling series: a window size and the windows it rolled over the run's data, oldest first.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRollingSeries".
 */
export interface BacktestRollingSeries {
  /**
   * The window's size, in trades or in bars.
   */
  window: number;
  /**
   * One point per window position, oldest first.
   */
  points: BacktestRollingPoint[];
}
/**
 * One window of a rolling series: its net profit, win rate, Sharpe and Sortino over the window's returns, the trade profits relative to their entry values or the close-to-close equity changes, at a zero risk-free rate.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRollingPoint".
 */
export interface BacktestRollingPoint {
  /**
   * Trade windows: the 1-based number of the window's last trade. Bar windows: the 0-based index of the window's last bar.
   */
  index: number;
  /**
   * Trade windows: the last trade's exit time. Bar windows: the last bar's start time. UTC epoch milliseconds.
   */
  time_ms: number;
  /**
   * Trade windows: the sum of the window's trade profits. Bar windows: the equity's change across the window, against the bar before it (the initial capital for the first window).
   */
  net_profit: number;
  /**
   * Share of the window's trades with a positive profit (trade windows) or of its bars up on the bar before (bar windows), in percent.
   */
  win_rate: number;
  /**
   * The window's Sharpe ratio; null with fewer than two returns or none that vary.
   */
  sharpe: number | null;
  /**
   * The window's Sortino ratio; null as sharpe.
   */
  sortino: number | null;
}
/**
 * Seasonality analytics: the realized profit and loss by month, year and weekday, and the entry grid of profit and loss by entry hour and weekday.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSeasonality".
 */
export interface BacktestSeasonality {
  /**
   * Months with trades, sorted by year then month.
   */
  months: BacktestSeasonMonth[];
  /**
   * Years with trades, sorted by year.
   */
  years: BacktestSeasonYear[];
  /**
   * All seven weekdays, Sunday first, zeros included.
   */
  weekdays: BacktestSeasonWeekday[];
  /**
   * Entry cells with trades, sorted by weekday then hour.
   */
  entry: BacktestSeasonEntryCell[];
}
/**
 * One UTC month of realized profit and loss.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSeasonMonth".
 */
export interface BacktestSeasonMonth {
  /**
   * The year.
   */
  year: number;
  /**
   * The month, 1-12.
   */
  month: number;
  /**
   * The net profit of the month's trades.
   */
  net_profit: number;
  /**
   * Trades closed in the month.
   */
  trades: number;
  /**
   * Winning trades (a positive profit).
   */
  winners: number;
}
/**
 * One UTC year of realized profit and loss.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSeasonYear".
 */
export interface BacktestSeasonYear {
  /**
   * The year.
   */
  year: number;
  /**
   * The net profit of the year's trades.
   */
  net_profit: number;
  /**
   * Trades closed in the year.
   */
  trades: number;
  /**
   * Winning trades (a positive profit).
   */
  winners: number;
}
/**
 * One day of week of realized profit and loss, Sunday first.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSeasonWeekday".
 */
export interface BacktestSeasonWeekday {
  /**
   * The day of week, 0-6 with Sunday first.
   */
  weekday: number;
  /**
   * The net profit of the weekday's trades.
   */
  net_profit: number;
  /**
   * Trades closed on the weekday.
   */
  trades: number;
  /**
   * Winning trades (a positive profit).
   */
  winners: number;
}
/**
 * One cell of the entry grid: trades opened in one UTC hour of one day of week.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestSeasonEntryCell".
 */
export interface BacktestSeasonEntryCell {
  /**
   * The day of week, 0-6 with Sunday first.
   */
  weekday: number;
  /**
   * The entry hour in UTC, 0-23.
   */
  hour: number;
  /**
   * The net profit of the cell's trades.
   */
  net_profit: number;
  /**
   * Trades opened in the cell.
   */
  trades: number;
  /**
   * Winning trades (a positive profit).
   */
  winners: number;
}
/**
 * The trade-outcome analytics beyond TradingView of one run: tail risk, drawdown pain and the time in market.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestOutcomes".
 */
export interface BacktestOutcomes {
  /**
   * The VaR and CVaR of the closed trades' returns (profit over entry value); null without closed trades.
   */
  trade_returns: BacktestRiskTail | null;
  equity_returns: BacktestRiskTail;
  /**
   * Time in market: the share of bars closed with a position, percent.
   */
  time_in_market: number;
  /**
   * Pain index: the mean drawdown from the equity curve's running peak, in currency.
   */
  pain_index: number;
  /**
   * Ulcer index: the root mean square of the equity curve's drawdown percentages.
   */
  ulcer_index: number;
}
/**
 * Value at risk and conditional value at risk of one return population, at a fixed confidence level.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestRiskTail".
 */
export interface BacktestRiskTail {
  /**
   * The confidence level, percent.
   */
  confidence: number;
  /**
   * The (100 − confidence) percentile of the returns: the loss threshold the run does not cross with the confidence percent certainty, negative for a loss.
   */
  var: number;
  /**
   * The mean of the returns at or below the VaR: the expected shortfall.
   */
  cvar: number;
}
/**
 * The benchmark analytics beyond TradingView of one run: the comparison equity and the strategy's alpha, beta and information ratio against the benchmark symbol.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestBenchmark".
 */
export interface BacktestBenchmark {
  /**
   * The benchmark's instrument, as the run names it.
   */
  instrument: string;
  /**
   * The strategy's mean return minus beta times the benchmark's mean return; null without a beta.
   */
  alpha: number | null;
  /**
   * The covariance of the strategy's and the benchmark's returns over the benchmark's variance; null below two aligned return pairs or without benchmark variation.
   */
  beta: number | null;
  /**
   * The mean of the strategy's returns minus the benchmark's, over their population standard deviation; null below two pairs or without variation.
   */
  information_ratio: number | null;
  /**
   * The comparison equity, the benchmark normalized to the run's initial capital, one point per bar.
   */
  equity: BacktestBenchmarkPoint[];
}
/**
 * One point of the comparison equity.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestBenchmarkPoint".
 */
export interface BacktestBenchmarkPoint {
  /**
   * The bar's start, UTC epoch milliseconds.
   */
  time_ms: number;
  /**
   * The benchmark equity, normalized to the run's initial capital.
   */
  equity: number;
}
/**
 * The Strategy Report's Properties tab.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestProperties".
 */
export interface BacktestProperties {
  /**
   * The symbol.
   */
  symbol: string | null;
  /**
   * The chart timeframe.
   */
  timeframe: string | null;
  /**
   * Bars in the run.
   */
  bars: number;
  /**
   * First bar start, UTC epoch milliseconds.
   */
  first_bar_time_ms: number | null;
  /**
   * Last bar start.
   */
  last_bar_time_ms: number | null;
  /**
   * First fill's bar start (the trading range).
   */
  first_trade_time_ms: number | null;
  /**
   * Last fill's bar start.
   */
  last_trade_time_ms: number | null;
  /**
   * The script's inputs.
   */
  inputs: BacktestInputValue[];
  props: BacktestProps;
}
/**
 * One script input as the Properties tab lists it.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestInputValue".
 */
export interface BacktestInputValue {
  /**
   * The input's title.
   */
  name: string;
  /**
   * Its value as displayed.
   */
  value: string;
}
/**
 * The strategy() properties a run used (joseph-backtest Props): the script's declaration with the run's strategy_properties applied.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestProps".
 */
export interface BacktestProps {
  /**
   * Starting equity in account currency.
   */
  initial_capital: number;
  /**
   * How orders without a quantity are sized.
   */
  qty_type: 'fixed' | 'cash' | 'percent_of_equity';
  /**
   * Contracts, cash or percent, per qty_type.
   */
  qty_value: number;
  /**
   * The most entries in one direction; 0 and 1 both mean one.
   */
  pyramiding: number;
  /**
   * How commission is charged.
   */
  commission_type: 'percent' | 'cash_per_contract' | 'cash_per_order';
  /**
   * Percent, or account currency per contract or per order.
   */
  commission_value: number;
  /**
   * Ticks added against every market and stop fill.
   */
  slippage: number;
  /**
   * Fills market orders placed at a bar's close on that close.
   */
  process_orders_on_close: boolean;
  /**
   * Runs the script again after each group of fills on a bar.
   */
  calc_on_order_fills: boolean;
  /**
   * Runs on every update of a live bar.
   */
  calc_on_every_tick: boolean;
  /**
   * The symbol's tick size.
   */
  mintick: number;
  /**
   * Margin for longs, percent of the position's value (0 = never checked).
   */
  margin_long: number;
  /**
   * Margin for shorts, percent of the position's value.
   */
  margin_short: number;
  /**
   * The smallest tradable quantity; 0 means fractional.
   */
  min_qty: number;
  /**
   * Pine v6's exit rule: the level price reaches first wins.
   */
  nearest_exit: boolean;
  /**
   * Which entries an exit closes first.
   */
  close_entries_rule: 'fifo' | 'any';
  /**
   * Ticks price must go past a limit for it to fill.
   */
  fill_limits_assumption: number;
  /**
   * Annual risk-free rate in percent, for Sharpe and Sortino.
   */
  risk_free_rate: number;
  /**
   * Fills along lower-timeframe bars.
   */
  use_bar_magnifier: boolean;
  /**
   * The account currency; left out for the symbol's own.
   */
  currency?: string;
}
/**
 * One fill of the broker emulator, for the chart's execution marks.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestFill".
 */
export interface BacktestFill {
  /**
   * Bar index of the fill.
   */
  bar: number;
  /**
   * Start time of the fill's bar, UTC epoch milliseconds.
   */
  time_ms: number;
  /**
   * Fill price.
   */
  price: number;
  /**
   * Signed contracts: positive bought, negative sold.
   */
  qty: number;
  /**
   * The order's id ("Margin call" and "Risk management" for forced closes).
   */
  id: string;
  /**
   * The fill's comment.
   */
  comment: string;
  /**
   * Whether it closed contracts.
   */
  exit: boolean;
  /**
   * For a reversal's opening leg, the index of its closing fill.
   */
  reversal_close?: number;
  /**
   * The kind of order that filled; left out for a forced close.
   */
  kind?: 'entry' | 'order' | 'exit' | 'close';
  /**
   * For an exit, the leg of the bracket that filled.
   */
  leg?: 'target' | 'stop' | 'trail';
  /**
   * Commission charged on this fill, in the account currency; left out by hosts that predate it.
   */
  commission?: number;
}
/**
 * An order still waiting to fill at the end of the run.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "BacktestOrder".
 */
export interface BacktestOrder {
  /**
   * The order's id.
   */
  id: string;
  /**
   * What the order does when it fills.
   */
  kind: 'entry' | 'order' | 'exit' | 'close';
  /**
   * Whether it buys.
   */
  long: boolean;
  /**
   * Contracts; null uses the strategy's default size.
   */
  qty: number | null;
  /**
   * Limit price.
   */
  limit: number | null;
  /**
   * Stop price.
   */
  stop: number | null;
  /**
   * Exits: the entry they close (empty for every entry).
   */
  from_entry: string;
  /**
   * Exits and closes: how much of the position, in percent.
   */
  qty_percent: number;
  /**
   * Exits: profit target in ticks.
   */
  profit_ticks: number | null;
  /**
   * Exits: stop loss in ticks.
   */
  loss_ticks: number | null;
  /**
   * The comment shown on the fill.
   */
  comment: string;
  /**
   * Fills on the tick it is placed.
   */
  immediately: boolean;
  /**
   * Exits: ticks into profit at which the trailing stop activates.
   */
  trail_points: number | null;
  /**
   * Exits: the price at which the trailing stop activates.
   */
  trail_price: number | null;
  /**
   * Exits: ticks the trailing stop follows the best price by.
   */
  trail_offset: number | null;
  /**
   * The best price since the trailing stop activated.
   */
  trail_best: number | null;
  /**
   * Exits: the comment for a target fill.
   */
  comment_profit: string;
  /**
   * Exits: the comment for a stop fill.
   */
  comment_loss: string;
  /**
   * Exits: the comment for a trailing-stop fill.
   */
  comment_trailing: string;
  /**
   * The one-cancels-all group (empty for none).
   */
  oca_name: string;
  /**
   * What a fill does to the rest of the group.
   */
  oca_type: 'none' | 'cancel' | 'reduce';
  /**
   * A stop-limit whose stop has traded.
   */
  armed: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StreamEnvelope".
 */
export interface StreamEnvelope {
  type: StreamEventType;
  event_id: string;
  schema_version: 1;
  /**
   * Monotonic per connection stream (market) or per tenant (user).
   */
  sequence: number;
  event_ts_ms: TimestampMs;
  correlation_id?: string | null;
  /**
   * Channel key, e.g. `candles:binance:perp:BTCUSDT:5m`.
   */
  channel?: string | null;
  payload: {};
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChannelSpec".
 */
export interface ChannelSpec {
  channel: ChannelName;
  instrument_id?: InstrumentId;
  timeframe?: Timeframe;
  account_id?: string;
  feed_mode?: FeedMode;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ClientMessage".
 */
export interface ClientMessage {
  action: 'subscribe' | 'unsubscribe' | 'ping';
  channels?: ChannelSpec[];
  last_sequence?: number | null;
}
/**
 * Payload of snapshot_required: the resume point cannot be replayed, because last_sequence is older than the retention window or newer than the newest buffered sequence (a server restart). The client refetches REST snapshots of the listed channels.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SnapshotRequiredPayload".
 */
export interface SnapshotRequiredPayload {
  /**
   * Human-readable cause, e.g. that the resume point is older than retention or that the server restarted.
   */
  reason: string;
  channels: string[];
}
/**
 * An ordered run of instruments under a title. Only the first section may be untitled (`title` empty); it holds the rows above the first heading.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistSection".
 */
export interface WatchlistSection {
  section_id: WatchlistSectionId;
  title: string;
  /**
   * Whether the Terminal shows the section folded.
   */
  collapsed: boolean;
  /**
   * @maxItems 1000
   */
  instrument_ids: InstrumentId[];
}
/**
 * A named list of exact-venue instruments in sections. `revision` starts at 1 and grows by one on every change.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "Watchlist".
 */
export interface Watchlist {
  watchlist_id: WatchlistId1;
  name: string;
  /**
   * @minItems 1
   * @maxItems 50
   */
  sections: [WatchlistSection, ...WatchlistSection[]];
  revision: number;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
}
/**
 * The caller's watchlists, oldest first.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistList".
 */
export interface WatchlistList {
  watchlists: Watchlist[];
  as_of_ms: TimestampMs;
}
/**
 * A section to save; omitted fields take their defaults.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistSectionInput".
 */
export interface WatchlistSectionInput {
  section_id?: WatchlistSectionId;
  title?: string;
  collapsed?: boolean;
  /**
   * @maxItems 1000
   */
  instrument_ids?: InstrumentId[];
}
/**
 * Body of `POST /v1/watchlists` and `PUT /v1/watchlists/{watchlist_id}`. Without `sections` a new list gets one empty untitled section and a replaced list keeps its sections. A `revision` on `PUT` must equal the stored one (else 409 `CONFLICT`).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistInput".
 */
export interface WatchlistInput {
  name: string;
  /**
   * @minItems 1
   * @maxItems 50
   */
  sections?: [WatchlistSectionInput, ...WatchlistSectionInput[]];
  revision?: number;
}
/**
 * Body of `POST /v1/watchlists/{watchlist_id}/items`: appends an instrument to a section (default the last one). Adding an instrument the list already holds changes nothing.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WatchlistItemInput".
 */
export interface WatchlistItemInput {
  instrument_id: InstrumentId;
  section_id?: WatchlistSectionId;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DrawingAnchor".
 */
export interface DrawingAnchor {
  time_ms: TimestampMs;
  price: DecimalString;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DrawingStyle".
 */
export interface DrawingStyle {
  color: string;
  /**
   * Stroke width in CSS pixels (1..50), including broad highlighter strokes.
   */
  line_width: number;
  line_style: 'solid' | 'dashed' | 'dotted';
  fill_color?: string | null;
  text_color?: string | null;
  font_size?: number;
  extend_left?: boolean;
  extend_right?: boolean;
  show_labels?: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DrawingDocument".
 */
export interface DrawingDocument {
  /**
   * 2 since interval visibility (`intervals`). Readers migrate 1 to 2: a non-null `timeframe` becomes `intervals` showing only that timeframe. Writers write 2.
   */
  schema_version: 1 | 2;
  drawing_id: string;
  /**
   * Plugin id, e.g. `trendline`, `fib-retracement`.
   */
  tool_id: string;
  tool_version: number;
  instrument_id: InstrumentId;
  /**
   * Legacy single-timeframe scope (schema 1); null = every timeframe. Schema 2 writers keep it null and use `intervals`.
   */
  timeframe?: Timeframe | null;
  /**
   * Chart intervals the drawing shows on (off-interval drawings are not drawn, hit or selected); null or absent = every interval.
   */
  intervals?: StudyIntervals | null;
  /**
   * @maxItems 64
   */
  anchors: DrawingAnchor[];
  style: DrawingStyle;
  text?: string | null;
  /**
   * Tool-specific settings, e.g. fib levels or position quantity.
   */
  props?: {};
  locked: boolean;
  visible: boolean;
  z_index: number;
  created_at_ms: TimestampMs;
  updated_at_ms: TimestampMs;
}
/**
 * Chart intervals a study shows on, per unit (1s..30s are seconds, 1m..45m minutes, 1h..12h hours, 1d days, 1w weeks, 1M months).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyIntervals".
 */
export interface StudyIntervals {
  seconds: StudyIntervalRange;
  minutes: StudyIntervalRange;
  hours: StudyIntervalRange;
  days: StudyIntervalRange;
  weeks: StudyIntervalRange;
  months: StudyIntervalRange;
}
/**
 * Whether a study shows on the intervals of one unit, and from which to which count (both inclusive).
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyIntervalRange".
 */
export interface StudyIntervalRange {
  enabled: boolean;
  from: number;
  to: number;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "DrawingCollection".
 */
export interface DrawingCollection {
  schema_version: 1;
  workspace_id: string;
  instrument_id: InstrumentId;
  drawings: DrawingDocument[];
}
/**
 * User overrides of one plot of a study, by plot name; omitted fields keep the script's style. The plot color is in StudyState.colors.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyPlotStyle".
 */
export interface StudyPlotStyle {
  /**
   * Whether the plot is painted.
   */
  visible?: boolean;
  /**
   * Line width in pixels.
   */
  width?: number;
  /**
   * How the values are drawn.
   */
  plot_type?:
    'line' | 'step' | 'area' | 'histogram' | 'columns' | 'circles' | 'crosses';
  line_style?: 'solid' | 'dashed' | 'dotted';
}
/**
 * User overrides of one horizontal level (hline) of a study, by level name; omitted fields keep the script's level.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyLevelStyle".
 */
export interface StudyLevelStyle {
  visible?: boolean;
  /**
   * Level value on the study's scale.
   */
  value?: number;
  color?: string;
  line_style?: 'solid' | 'dashed' | 'dotted';
  width?: number;
}
/**
 * User overrides of one fill of a study, by fill id; omitted fields keep the script's fill.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyFillStyle".
 */
export interface StudyFillStyle {
  visible?: boolean;
  color?: string;
  opacity?: number;
}
/**
 * Presentation of a study beyond its inputs: plot, level and fill overrides by name, value precision, price-scale labels, status-line contents and the intervals it shows on.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyStyle".
 */
export interface StudyStyle {
  /**
   * Overrides by plot name.
   */
  plots: {
    [k: string]: StudyPlotStyle | undefined;
  };
  /**
   * Overrides by level name.
   */
  levels: {
    [k: string]: StudyLevelStyle | undefined;
  };
  /**
   * Overrides by fill id.
   */
  fills: {
    [k: string]: StudyFillStyle | undefined;
  };
  /**
   * Decimals of the study's values; null keeps the default.
   */
  precision: number | null;
  /**
   * Label each plot's last value on the price scale.
   */
  scale_labels: boolean;
  /**
   * Show plot values in the legend (status line).
   */
  status_values: boolean;
  /**
   * Show input values in the legend (status line).
   */
  status_inputs: boolean;
  /**
   * Intervals the study shows on; null shows it on every interval.
   */
  intervals: StudyIntervals | null;
}
/**
 * How a strategy's execution marks look on the chart, as TradingView's strategy Style tab sets them.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StrategyMarksStyle".
 */
export interface StrategyMarksStyle {
  /**
   * Draw entry and exit arrows (Trades on chart).
   */
  trades: boolean;
  /**
   * Label arrows with their signal names.
   */
  signal_labels: boolean;
  /**
   * Label arrows with their signed quantities.
   */
  quantities: boolean;
  /**
   * Colour of buy entries.
   */
  long_color: string;
  /**
   * Colour of sell entries.
   */
  short_color: string;
  /**
   * Colour of exits.
   */
  exit_color: string;
}
/**
 * A strategy study's Strategy Properties and mark style. Properties replace the script's strategy() arguments for its runs (ScriptRun.strategy_properties); the date range limits the bars the strategy runs on.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyStrategySettings".
 */
export interface StudyStrategySettings {
  /**
   * strategy() arguments the user changed, by name (initial_capital, default_qty_type, commission_value...); empty keeps the script's values.
   */
  properties: {
    [k: string]: string | number | boolean | undefined;
  };
  /**
   * Inclusive backtest start, UTC epoch ms; null starts at the first loaded bar.
   */
  from_ms: number | null;
  /**
   * Exclusive backtest end, UTC epoch ms; null runs to the latest closed bar.
   */
  to_ms: number | null;
  marks: StrategyMarksStyle;
}
/**
 * One study on a chart: a built-in, plugin or owned script instance with its inputs. Built-in and plugin scripts use version 0; owned scripts pin an immutable version.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "StudyState".
 */
export interface StudyState {
  /**
   * Unique within the chart; the script id, with a #n suffix for further instances.
   */
  study_id: string;
  /**
   * Owned script slug, builtin:<id>, plugin:<entry>:<id>, or plugin:*:<v1 plugin id> for a migrated plugin layer awaiting catalog lookup.
   */
  script_id: string;
  /**
   * Pinned owned version; 0 for built-in and plugin scripts.
   */
  version: number;
  kind: 'indicator' | 'strategy' | 'alert';
  name: string;
  visible: boolean;
  /**
   * Input overrides validated by the engine against the script's declared inputs.
   */
  inputs: {};
  /**
   * Per-plot color overrides by plot name.
   */
  colors: {
    [k: string]: string | undefined;
  };
  style: StudyStyle;
  strategy?: StudyStrategySettings;
}
/**
 * User colours of a chart for one theme; an omitted colour follows the theme.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChartColors".
 */
export interface ChartColors {
  /**
   * Body of rising bars (candles, bars, Heikin Ashi).
   */
  up?: string;
  /**
   * Body of falling bars.
   */
  down?: string;
  /**
   * Border of rising candles.
   */
  border_up?: string;
  /**
   * Border of falling candles.
   */
  border_down?: string;
  /**
   * Wick of rising candles.
   */
  wick_up?: string;
  /**
   * Wick of falling candles.
   */
  wick_down?: string;
  /**
   * Line and area charts.
   */
  line?: string;
  /**
   * Canvas background (the top colour of a gradient).
   */
  background?: string;
  /**
   * Bottom colour of a gradient background.
   */
  background_bottom?: string;
  /**
   * Vertical grid lines.
   */
  grid_vert?: string;
  /**
   * Horizontal grid lines.
   */
  grid_horz?: string;
  /**
   * Crosshair lines.
   */
  crosshair?: string;
  /**
   * Scale text.
   */
  scale_text?: string;
  /**
   * Scale borders and pane separators.
   */
  scale_lines?: string;
  /**
   * Symbol watermark.
   */
  watermark?: string;
}
/**
 * Chart settings dialog values. Every field is optional: an omitted one keeps its default, so older workspaces and templates need no migration.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChartSettings".
 */
export interface ChartSettings {
  /**
   * Symbol tab: bars, precision and time zone.
   */
  symbol?: {
    /**
     * Paint candle bodies.
     */
    body_visible?: boolean;
    /**
     * Paint candle borders.
     */
    borders_visible?: boolean;
    /**
     * Paint candle wicks.
     */
    wicks_visible?: boolean;
    /**
     * Colour bars up or down against the previous close instead of their own open.
     */
    color_on_previous_close?: boolean;
    /**
     * Width of line and area charts, in pixels.
     */
    line_width?: number;
    /**
     * Decimals of prices on the scale; null derives them from the tick size.
     */
    precision?: number | null;
    /**
     * Time zone of the time axis and crosshair: `exchange` (the venue's time for session markets, else UTC), `UTC`, `local` (the browser's), or an IANA zone such as `Asia/Kolkata`.
     */
    time_zone?: string;
  };
  /**
   * Status line (legend) contents.
   */
  status_line?: {
    /**
     * Show the symbol title and venue.
     */
    title?: boolean;
    /**
     * Show open, high, low and close.
     */
    ohlc?: boolean;
    /**
     * Show the bar's change against the previous close.
     */
    change?: boolean;
    /**
     * Show the bar's volume.
     */
    volume?: boolean;
    /**
     * Show the indicator rows of the legend.
     */
    indicator_titles?: boolean;
    /**
     * Show indicator input values (each study may hide its own).
     */
    indicator_inputs?: boolean;
    /**
     * Show indicator plot values (each study may hide its own).
     */
    indicator_values?: boolean;
  };
  /**
   * Price scale behaviour, placement and labels.
   */
  scales?: {
    /**
     * Fit the price scale to the bars in view.
     */
    auto?: boolean;
    /**
     * Invert the price scale (high at the bottom).
     */
    invert?: boolean;
    /**
     * Keep the price-to-bar ratio while zooming the time scale.
     */
    lock_ratio?: boolean;
    /**
     * Autoscale fits the price series only, not the indicators on its pane.
     */
    price_only?: boolean;
    /**
     * Side of the main price scale.
     */
    placement?: 'right' | 'left';
    /**
     * Put compared symbols on the main price scale (shown in percent) instead of their own scale.
     */
    merge_compare?: boolean;
    /**
     * Labels on the price scale.
     */
    labels?: {
      /**
       * Label of the last price on the scale.
       */
      symbol_last?: boolean;
      /**
       * Draw the last price line across the chart.
       */
      symbol_last_line?: boolean;
      /**
       * Label and line of the previous session's close.
       */
      previous_close?: boolean;
      /**
       * Labels of the highest and lowest price in view.
       */
      high_low?: boolean;
      /**
       * Labels and lines of the best bid and ask, where the venue reports them.
       */
      bid_ask?: boolean;
      /**
       * Countdown to the bar close under the last price label.
       */
      countdown?: boolean;
      /**
       * Last values of indicators on their scales.
       */
      indicator_values?: boolean;
    };
  };
  /**
   * Grid, crosshair, watermark and scale text.
   */
  lines?: {
    /**
     * Show vertical grid lines.
     */
    grid_vert?: boolean;
    /**
     * Show horizontal grid lines.
     */
    grid_horz?: boolean;
    /**
     * Dash style of the crosshair.
     */
    crosshair_style?: 'solid' | 'dashed' | 'dotted';
    /**
     * Show the symbol and interval as a watermark.
     */
    watermark?: boolean;
    /**
     * Scale text size in pixels.
     */
    text_size?: number;
  };
  /**
   * Background and margins.
   */
  canvas?: {
    /**
     * Solid background, or a vertical gradient from `background` to `background_bottom`.
     */
    background?: 'solid' | 'gradient';
    /**
     * Space above the highest price, in percent of the pane.
     */
    margin_top?: number;
    /**
     * Space below the lowest price, in percent of the pane.
     */
    margin_bottom?: number;
    /**
     * Empty bars right of the last bar.
     */
    margin_right?: number;
  };
  /**
   * Trading overlay options. `positions` and `orders` show or hide their lines; trading features may add their own keys (booleans, strings or numbers).
   */
  trading?: {
    /**
     * Show position lines.
     */
    positions?: boolean;
    /**
     * Show order lines.
     */
    orders?: boolean;
    [k: string]: boolean | string | number | undefined;
  };
  /**
   * Event marks on the chart.
   */
  events?: {
    /**
     * Show strategy execution marks.
     */
    executions?: boolean;
  };
  /**
   * Renko display options. Bricks are a rendering transform of the raw bars; studies, scripts and orders always see the raw bars.
   */
  renko?: {
    /**
     * Box size in price units; null derives one from recent movement.
     */
    brick_size?: number | null;
  };
  /**
   * Baseline chart style: where the close line splits. Up and down colours follow the chart colours.
   */
  baseline?: {
    /**
     * Level as a percent of the pane's height from the bottom; omitted keeps the default of 50.
     */
    level_percent?: number;
  };
  /**
   * Kagi display options. Strokes are a rendering transform of the raw bars; studies, scripts and orders always see the raw bars.
   */
  kagi?: {
    /**
     * Reversal threshold in price units; null derives one from the ATR of the last 14 bars.
     */
    reversal?: number | null;
  };
  /**
   * Line Break display options. Lines are a rendering transform of the raw bars; studies, scripts and orders always see the raw bars.
   */
  line_break?: {
    /**
     * Number of recent lines a reversal must break; omitted keeps the default of 3.
     */
    lines?: number;
  };
  /**
   * Point & Figure display options. Columns are a rendering transform of the raw bars; studies, scripts and orders always see the raw bars.
   */
  point_figure?: {
    /**
     * Box size in price units; null derives one from the ATR of the last 14 bars.
     */
    box_size?: number | null;
    /**
     * Boxes a column reversal needs; omitted keeps the default of 3.
     */
    reversal?: number;
  };
  /**
   * Colours per theme: each theme keeps its own, so switching back restores them.
   */
  colors?: {
    dark?: ChartColors;
    light?: ChartColors;
  };
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "ChartState".
 */
export interface ChartState {
  chart_id: string;
  instrument_id: InstrumentId;
  timeframe: Timeframe;
  chart_type: ChartType;
  price_scale: PriceScaleMode;
  show_volume: boolean;
  /**
   * Studies in legend order.
   *
   * @maxItems 40
   */
  studies: StudyState[];
  link_group?: 'A' | 'B' | 'C' | 'D' | null;
  feed_mode: FeedMode;
  /**
   * Instruments overlaid on a separate percentage axis.
   *
   * @maxItems 3
   */
  compare?:
    | []
    | [InstrumentId]
    | [InstrumentId, InstrumentId]
    | [InstrumentId, InstrumentId, InstrumentId];
  /**
   * Draw UTC session boundaries.
   */
  session_separators?: boolean;
  visible_range?: {
    from_ms: TimestampMs;
    to_ms: TimestampMs;
  } | null;
  /**
   * Tab content; omitted means candles for existing workspaces.
   */
  view_type?: 'candles' | 'heatmap';
  settings?: ChartSettings;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "SyncOptions".
 */
export interface SyncOptions {
  crosshair: boolean;
  instrument: boolean;
  timeframe: boolean;
  viewport: boolean;
}
/**
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WorkspaceDocument".
 */
export interface WorkspaceDocument {
  schema_version: 3;
  workspace_id: string;
  name: string;
  layout: LayoutId;
  sync: SyncOptions;
  active_chart_id: string;
  /**
   * Saved chart tabs without a fixed count limit; layout controls visible panes.
   *
   * @minItems 1
   */
  charts: [ChartState, ...ChartState[]];
  favorites?: {
    timeframes?: Timeframe[];
    instruments?: InstrumentId[];
  };
  /**
   * Opaque per-feature panel state keyed by feature id.
   */
  panels?: {};
  updated_at_ms: TimestampMs;
}
/**
 * Drawings of one exact instrument inside a workspace export.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WorkspaceExportDrawings".
 */
export interface WorkspaceExportDrawings {
  instrument_id: InstrumentId;
  /**
   * @maxItems 2000
   */
  drawings: DrawingDocument[];
  /**
   * Stored drawing payloads this build cannot read (for example a newer drawing schema). Exported and restored verbatim, never deleted (ADR 0007).
   *
   * @maxItems 500
   */
  opaque?: {}[];
}
/**
 * Workspace export file, format version 2: the workspace document plus the drawings of its instruments. Import also accepts a plain WorkspaceDocument (export format 1, no drawings) and the V4 starter shape (format 0), migrated step by step; schema v1 documents are migrated to v2 (indicator layers and attached scripts become studies) and v2 documents to v3 (studies gain their style); drawings of unknown tools are kept.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WorkspaceExport".
 */
export interface WorkspaceExport {
  format: 'joseph.workspace-export';
  schema_version: 2;
  exported_at_ms: TimestampMs;
  workspace: WorkspaceDocument;
  /**
   * @maxItems 500
   */
  drawings: WorkspaceExportDrawings[];
}
/**
 * A user's workspaces: the tabs above the Terminal's top bar, in display order, each its own WorkspaceDocument (charts, grid layout, sync, panel state). Saved per user by the Market engine (`PUT /v1/terminal/workspaces`) and per browser.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WorkspaceSet".
 */
export interface WorkspaceSet {
  schema_version: 1;
  /**
   * Workspace shown; the only one whose charts load.
   */
  active_workspace_id: string;
  /**
   * Workspaces in tab order; ids are unique.
   *
   * @minItems 1
   * @maxItems 50
   */
  workspaces: [WorkspaceDocument, ...WorkspaceDocument[]];
  updated_at_ms: TimestampMs;
}
/**
 * The caller's saved workspace set as the Market engine returns it (`GET`/`PUT /v1/terminal/workspaces`). The engine stores the set without reading the workspace documents; the Terminal validates and migrates them.
 *
 * This interface was referenced by `JosephContracts`'s JSON-Schema
 * via the `definition` "WorkspaceSetRecord".
 */
export interface WorkspaceSetRecord {
  /**
   * Saved set (normally a WorkspaceSet), or null before the first save.
   */
  workspace_set: {} | null;
  /**
   * Number of saves; 0 before the first.
   */
  revision: number;
  /**
   * Server time of the last save (UTC epoch ms), or null.
   */
  updated_at_ms: TimestampMs | null;
}
