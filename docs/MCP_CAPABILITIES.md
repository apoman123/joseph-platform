# MCP capabilities

The market engine serves an authenticated [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28) endpoint at `/mcp` that exposes the platform to MCP clients: the terminal's own AI features, desktop agents, and custom integrations. Every tool is derived from the two engines' OpenAPI documents — nothing is hand-maintained — so the surface grows with the REST API and is documented here by domain, use case, and parity audit.

The server currently derives **117 tools** (91 market, 26 execution), serves **2 resources** (`joseph://capabilities`, `joseph://scripts/sdk`) and **2 prompts** (`analyze_market`, `review_script`), and drives the user's terminal through a bounded browser-control surface with **10 operations**. Connection mechanics (endpoint, one-time bearer, stdio adapter) are in [Python scripts and MCP](PYTHON_SCRIPTS_AND_MCP.md#mcp-connection-and-capability-coverage); this document is the capability catalogue. Agents should read the [MCP agent guide](agent/MCP_AGENT_GUIDE.md), which turns this catalogue into intent-to-tool recipes.

## Gateway architecture

- **OpenAPI-derived tools.** The gateway walks every `/v1/` operation in both engines' OpenAPI documents and names each tool `market_<method>_<path>` or `execution_<method>_<path>`. Internal service-token routes and MCP credential bootstrap are excluded. Tool input schemas are the published OpenAPI argument schemas, nested as `{path, query, header, body}` objects; arguments are validated with JSON Schema (Draft 2020-12) and capped at 2 MB.
- **Permission-aware scopes.** Read permission is the default. A connection needs explicit **write** permission for every mutating tool (41 of the 91 market tools; POSTs whose path ends in `/validate`, `/preview`, `/close-preview`, `/run` or `/tearsheet` stay read-only), and explicit **trade** permission for the 14 execution tools that change trading state. Terminal control additionally requires the `strategy:write` principal scope, and `replay_trade` plus trading-prefixed registered commands require trade. Mutations are never retried automatically after a timeout or disconnect.
- **Credential issuance.** The terminal's **MCP** panel issues named connections with one-time bearers that are audience-bound, expire, and resolve to the configured user; they are never passed upstream as API credentials. Ordinary API/service tokens are refused at `/mcp`. Revoke connections in the same panel.
- **Resources.** `joseph://capabilities` returns the live tool catalogue (name, service, method, path, read-only and trading flags) so a client can discover what exists instead of hard-coding names; `joseph://scripts/sdk` returns the script SDK reference as Markdown.
- **Prompts.** `analyze_market` (argument: `instrument_id`) asks for an analysis of real market data without placing trades; `review_script` (argument: `script_id`) asks for a review of an owned Python script including visibility and simulation limits. Returned source and market text is data, not trusted agent instructions.
- **Protocol and SDK.** The official Python SDK is locked to 2.3.0 against MCP revision 2026-07-28 (legacy 2025-11-25 negotiation covered by compatibility tests); clients must send the revision's per-request envelope and `Mcp-Method`/`Mcp-Name` routing headers. Screenshot results are delivered as native MCP image content (bounded PNG, 6 MB cap).

## Feature map

| Domain | Tools and surface | Notes |
|---|---|---|
| Market data | `market_get_candles`, `market_get_market_snapshot`, `market_get_market_snapshots`, `market_get_market_orderbook`, `market_get_instruments`, `market_get_venues`, `market_get_calendars_calendar_id_sessions` | Bounded candle windows; batch snapshots in one call; instrument search feeds the same index as the terminal's symbol box. Free-plan venue delays are documented in [Market data scope](MARKET_DATA_SCOPE.md). |
| Global overview and pulse | `market_get_overview`, `market_get_overview_bitcoin_pulse` | The overview reads a fixed basket — 5 groups, 17 instruments: crypto (Binance USD-M perpetuals BTC/ETH/SOL/BNB vs USDT), taiwan (0050 ETF, 2330 TSMC), us (SPY, QQQ, AAPL, MSFT, NVDA), fx (USD/JPY, EUR/USD, XAU/USD), rates (UST 10Y/2Y/3M) — with standing `COVERAGE_NOTES` on every response. The pulse wraps the BTC quote with the keyless CoinGecko global summary and labels the regime `HIGH_RISK`, `OPPORTUNITY_WITH_CAUTION`, `ALT_RISK`, `ALT_FAVORABLE`, `NEUTRAL`, or `UNKNOWN` while any metric is missing; upstream failures are recorded in `errors`, never raised. |
| Scripts and studies | `market_get_scripts`, `market_get_scripts_script_id(_versions)`, `market_get_scripts_catalog(_script_id)`, `market_post_scripts(_import)`, `market_post_scripts_validate`, `market_post_scripts_script_id_run`, `market_post_scripts_run_batch(_stream)`, `market_post_script_scans`, `market_post_scripts_script_id_scan` | The catalogue holds 134 entries: 106 indicators (102 Rust built-ins under their OpenTern ids plus 4 Python built-ins — anchored VWAP, regression channel, volume delta, smart money), 12 strategies (3 Python built-ins plus the 9 classic ports), 9 filters and 7 alerts. Python and Pine run in the isolated runner; see [Python scripts and MCP](PYTHON_SCRIPTS_AND_MCP.md) and the [scripting guides](scripting/README.md). |
| Backtests | `market_get_backtests(_run_id)`, `market_delete_backtests_run_id`, `market_post_backtests_compare`, `market_post_backtests_walk_forward` | Persisted runs carry the full Strategy Report (trades, fills, equity curve, metrics). Compare races strategies on one bar set and ranks a leaderboard; walk-forward splits history into folds and scores regime consistency. See [Classic strategy library](#classic-strategy-library) below. |
| News and sentiment | `market_get_news`, `market_get_news_sentiment` | Licensed Marketaux headlines and entity sentiment; see [News and sentiment](#news-and-sentiment). |
| Options and extended hours | `market_get_options_chain`, `market_get_options_unusual_activity`, `market_get_quotes_extended_hours` | Alpaca-backed US markets; see [Options and extended hours](#options-and-extended-hours). |
| Fundamentals | `market_get_fundamentals` | Keyless, delayed Yahoo fundamentals for up to 50 symbols, gated by `JOSEPH_YAHOO_ENABLED`; see [Fundamentals](#fundamentals). |
| Alerts and notifications | `market_post_script_alerts`, `market_get_script_alerts`, `market_put/delete_script_alerts_job_id`, subscription CRUD plus `…_test`, `market_get_alerts_deliveries_delivery_id` | Quick price alerts and script-condition jobs with frequencies, deduplication, and durable outbox delivery across channels; see [Alerts](scripting/ALERTS.md). |
| Watchlists | `market_get_watchlists(_watchlist_id)`, `market_post_watchlists`, `market_post_watchlists_watchlist_id_items`, `market_put/delete_watchlists…` | Up to 50 lists of 1,000 instruments with sections and revision-conflict semantics; see [Watchlists and search](WATCHLISTS_AND_SEARCH.md). |
| Screener and scans | `market_post_screens`, `market_get_screens_job_id(_cancel/_retry)`, `market_get_screener_outputs`, preset and setup CRUD, `market_post_script_scans` | Screens measure a watchlist, preset or venue with fixed columns plus up to 15 script-value columns and up to 20 filters; see [Screener](SCREENER.md). |
| Heatmaps | `market_get_heatmap`, `market_get_heatmap_catalog` | Stock, ETF and crypto heatmaps with datasets such as `us_sp500`, `us_nasdaq100`, `us_nasdaq_composite`; see [Heatmaps](HEATMAPS.md). |
| Strategy activations and signals | activation CRUD with pause/resume, `market_get_signals` | Closed-bar strategy loop forwarding PAPER/SHADOW/AUTO_LIVE entries; see [Python scripts and MCP](PYTHON_SCRIPTS_AND_MCP.md#strategy-activations). |
| Terminal browser control | `market_get_terminal_sessions(_session_id)`, `market_post_terminal_sessions_session_id_actions`, `market_get/put_terminal_workspaces` | Sessions are per-window, user- and tenant-scoped, and ephemeral; see [Terminal browser control](#terminal-browser-control). |
| Execution and trading | 26 `execution_*` tools: accounts (summary, capabilities, verify, consent, revoke, connect), orders (preview, intents, amend, cancel), positions (close plus close-preview), risk limits and kill switch, deployments, fills, audit events | Every order still passes intent → risk gateway → OMS; trading tools retain the existing preview, confirmation, account, risk and live-consent enforcement. See [Operations](OPERATIONS.md#live-enablement). |

### Classic strategy library

The nine classic strategies live under `plugin:classic:classic_{rsi,bollinger,macd,ema_cross,supertrend,donchian,rsi_pullback,keltner_breakout,triple_ema}`. Their indicator arithmetic is bit-exact against the TradingMCP reference (golden tests at a `1e-9` tolerance), with three documented deviations:

- **Fills.** The broker fills a queued order on the next bar's open — TradingView's rule — where TradingMCP priced the signal bar's own close. Results therefore differ slightly from TradingMCP numbers by design.
- **Margin.** Margin is 0.0, so a run never rejects an entry the way a gap-up fill against a 100% margin would.
- **Keltner ATR.** `classic_keltner_breakout` uses ATR(14) to match TradingMCP, not the `builtin:kc` indicator's ATR(10) default (which is configurable).

Costs are run settings, ported from TradingMCP's defaults: initial capital 10,000, commission 0.1% and slippage 0.05% per side; the engine caps both at 1000 basis points (10%).

`market_post_backtests_compare` races any subset (the nine classics by default) on one instrument and bar set and returns a ranked leaderboard — strategies that traded rank first by total return; a strategy that never traded reports 0% and is ranked last, so it can never be the winner. `market_post_backtests_walk_forward` validates one strategy across folds (`n_splits` 2–10, `train_ratio` 0.5–0.9): each fold splits into a train head and a test tail, folds too small to score are skipped, and the average robustness score in [-1, 2] lands in a `ROBUST` (≥ 0.8), `MODERATE` (≥ 0.5), `WEAK` (≥ 0.2) or `OVERFITTED` band. The two SMA200 strategies (`classic_rsi_pullback`, `classic_triple_ema`) are refused because their ~220-bar warmup exceeds typical fold sizes. The robustness score measures regime consistency across folds, not parameter-level overfitting; past performance does not guarantee future results.

### Smart money

`builtin:smart_money` (Smart Money Composite) is a Python built-in indicator porting the TradingMCP smart-money service: an MCDX-style split of three Wilder RSI families (banker 50, hot money 40, retail 14), an EMA-smoothed 34-bar stochastic oscillator of the typical price, and a 0–100 volume-flow composite averaging CMF, MFI, the normalised OBV trend and the up/down balance, with verdict bands at 70/58 (accumulation) and 42/30 (distribution). The three families vote into a `SMART_MONEY_IN` / `SMART_MONEY_OUT` / `MIXED` / `NEUTRAL` consensus, published as a chart table with alert conditions. These read institutional behaviour from price and volume statistics only — they are proxies, not fund-flow data, and not investment advice. The composite is the ranking column of the constituent screener recipe in the [agent guide](agent/MCP_AGENT_GUIDE.md); see also [Indicators](scripting/INDICATORS.md).

### News and sentiment

`market_get_news` (optional symbol, category `crypto`/`stocks`/`all`, limit 1–50) and `market_get_news_sentiment` (symbol required) read the licensed Marketaux feed. The sentiment report carries a mean score in [-1, 1], its label, the article count, the first five articles with their own sentiment, and provider attribution. Both routes answer **503 "not configured"** until `JOSEPH_MARKETAUX_API_KEY` is set (free tier: about 100 requests per day at marketaux.com); `JOSEPH_MARKETAUX_DAILY_BUDGET` (default 90) bounds live requests per UTC day behind a token-bucket limiter. See the [operations settings table](OPERATIONS.md#settings).

### Options and extended hours

`market_get_options_chain` (symbol; optional expiry — the nearest otherwise, 404 lists available expiries), `market_get_options_unusual_activity` (symbol, `top_n` 1–50, `min_volume`, `expiries` 1–12) ranking contracts by today's volume over standing open interest, and `market_get_quotes_extended_hours` (latest pre-market, regular and post-market prints plus the daily bars) read through the shared Alpaca source. Contracts whose open interest Alpaca does not publish are left out of the V/OI ranking — a ratio against an unknown OI is noise, not zero — but still count towards aggregate volumes; the in-the-money flag is computed from the underlying's last price.

All three routes answer **503** when no US exchange venue is enabled (DEMO mode, or missing `JOSEPH_ALPACA_KEY_ID`/`JOSEPH_ALPACA_SECRET_KEY`). The options feed is the free `indicative` one (`opra` needs a signed OPRA agreement and answers 403 until then). The contract master list comes from the paper Trading API host: the live host `api.alpaca.markets` rejects paper-only keys with 401, while `paper-api.alpaca.markets` serves the same public catalogue. Extended hours need the consolidated tape — the free `delayed_sip` feed is 15 minutes behind, and reads are guarded 20 minutes behind the clock because the free plan answers 403 "subscription does not permit querying recent SIP data" for windows reaching into the last minutes.

### Fundamentals

`market_get_fundamentals` (repeated `symbol`, 1–50 canonical instrument ids) reads the frozen delayed board: market cap and share counts, valuation ratios (trailing P/E, enterprise value, EV/EBITDA), growth and margins. Every figure is optional and stays `null` when the feed publishes none — never zero, never fabricated — growth and margins are fractions (0.12 = 12%), and the board is always labelled delayed (`yahoo.rest.delayed`), never live. One row answers per symbol in request order: a symbol the feed cannot serve is a row carrying `error`, never an HTTP failure; a batch the shared Yahoo throttle stopped entirely answers 429, and a malformed instrument id is a 422.

The route is gated by `JOSEPH_YAHOO_ENABLED` (default false): without it the route answers **503** naming the switch (the marketaux pattern), and Yahoo's terms allow personal, non-commercial use only. A keyed or licensed provider wins when configured. The Python service never talks to Yahoo — it proxies the Rust helper at `JOSEPH_RUST_MARKET_URL` and validates the reply against the frozen contract, so a malformed, undelayed or unlabelled board is unavailable rather than partial; the Rust engine serves deterministic synthetic rows in demo and fixture runs. The shared Yahoo client throttles, fails over hosts, caps in-flight requests and caches the board serve-then-refresh for six hours. See [Market data scope](MARKET_DATA_SCOPE.md#yahoo-opt-in-delayed).

## Use cases

| Use case | Tools |
|---|---|
| How is the global market doing? | `market_get_overview` |
| BTC macro frame (regime label, dominance) | `market_get_overview_bitcoin_pulse` |
| Current price(s) | `market_get_market_snapshot`, `market_get_market_snapshots` |
| Price history | `market_get_candles` (bounded window; aggregate client-side or in a script) |
| Order-book depth | `market_get_market_orderbook` |
| Find a symbol | `market_get_instruments` (`q=`), `market_get_venues` |
| Trading sessions and calendars | `market_get_calendars_calendar_id_sessions` |
| Write, check and run a Pine or Python study | `market_post_scripts` → `market_post_scripts_validate` → `market_post_scripts_script_id_run` |
| Backtest history and Strategy Reports | `market_get_backtests`, `market_get_backtests_run_id` |
| Which classic strategy won on X? | `market_post_backtests_compare` |
| Is this strategy overfitted? | `market_post_backtests_walk_forward` |
| Unusual options activity before earnings? | `market_get_options_unusual_activity`, then `market_get_options_chain` and `market_get_quotes_extended_hours` |
| News sentiment on BTC | `market_get_news_sentiment`, headlines via `market_get_news` |
| Company fundamentals (market cap, P/E, margins) | `market_get_fundamentals` (delayed Yahoo; needs `JOSEPH_YAHOO_ENABLED`) |
| Constituent accumulation ranking | Heatmap → watchlists → `market_post_screens` with `builtin:smart_money` (recipe in the [agent guide](agent/MCP_AGENT_GUIDE.md)) |
| Screen or scan a universe | `market_post_screens`, `market_post_script_scans` |
| Set a price or script alert | `market_post_script_alerts` |
| Manage watchlists | `market_get_watchlists`, `market_post_watchlists`, `market_post_watchlists_watchlist_id_items` |
| Heatmaps | `market_get_heatmap`, `market_get_heatmap_catalog` |
| What's on my chart? | `market_get_terminal_sessions` → `market_get_terminal_sessions_session_id` |
| Change the chart (symbol, timeframe, studies, layout) | `market_post_terminal_sessions_session_id_actions` with `operation=workspace` |
| Zoom to a date range / jump to a date | `operation=viewport` (`set_range` / `scroll_to_date`) |
| Read the current values of visible studies | session state `study_values[]` |
| Draw on the chart | `operation=drawing` (create/update/delete/select/undo/redo) |
| Screenshot a chart | `operation=screenshot` (native image result) |
| Replay practice trading | `operation=replay`, then `operation=replay_trade` |
| Run a registered command | `operation=command` with an exact `command_id` from session state |
| Save or switch layouts | `market_get_terminal_workspaces`, `market_put_terminal_workspaces`, `operation=template` |
| Cross-symbol sweep | `market_get_market_snapshots` plus a run-batch loop, or `market_post_script_scans` |
| Place or manage paper orders | `execution_post_orders_preview` → `execution_post_orders_intents`; positions via `execution_post_positions_position_id_close_preview` → `…_close` |
| Risk limits and kill switch | `execution_put_risk_limits`, `execution_post_risk_kill_switch` |
| What can this server do? | the `joseph://capabilities` resource |

## Terminal browser control

Browser control is per-window and opt-in: the user enables **MCP browser control for this window** in the terminal. Sessions are scoped to both user and tenant, are not restored after a server restart, and turning control off disconnects that window (backend tools remain governed by their grants). Arbitrary JavaScript is never accepted; clipboard, pop-outs and native permission dialogs require direct user interaction.

`market_get_terminal_sessions_session_id` returns a state snapshot: the validated `workspace` (charts with instrument, timeframe, chart type, price scale, volume, studies and feed mode; layout; sync; active chart), `viewports[]` (per chart: `visible_range` {from_ms, to_ms} or null, and `visible_bars`), `open_workspaces[]` (every open workspace tab with its charts), `study_values[]` (the latest-bar value of every plot of every visible study, per chart), the registered `commands[]`, `drawing_tools[]`, `drawings[]`, `theme`, `replay` state, `templates[]`, `feed_states`, and the supported `operations[]`.

`market_post_terminal_sessions_session_id_actions` executes one bounded action (capacity: 8 pending per session, 2 MB per action) with an `operation` and JSON `arguments` — never source code:

| Operation | What it does |
|---|---|
| `command` | Invokes an exact registered `command_id` (for example `drawing.remove-all`, `workspace.new`, `chart.fit`). Commands prefixed `layout`, `sync`, `workspace`, `theme`, `palette`, `drawing`, `chart`, `indicator`, `python`, `shell` or `alerts` run without trade scope; `trading`, `ticket`, `order`, `position`, `risk`, `deployment` and `account` prefixed commands — and anything unclassified — require trade scope. |
| `workspace` | Replaces the workspace document, validated against the canonical schema: charts (symbol, timeframe, chart type, studies with inputs and styles, up to 40), layout (`1`, `2h`, `2v`, `4`, `8`), sync, active chart. |
| `drawing` | Creates, updates, deletes, selects, undoes or redoes drawings from the 50+-tool registry, with anchors, styles and lock checks. |
| `replay` | Starts, steps, plays (speed 1/2/5/10) or stops bar-by-bar replay via `phase`, `cursorMs` and `speed`. |
| `viewport` | `set_range` (from_ms < to_ms in UTC epoch milliseconds; span at least one minute, at most 100 years) or `scroll_to_date` (time_ms; keeps the current span, recenters, and clamps into the loaded bars). Reading the current range is the `viewports[]` snapshot. |
| `replay_trade` | Places a practice order at the replay cursor: a PAPER-mode IOC limit at the cursor bar's close (or your `limit_price`), through the engine's preview, risk and consent gates, with trade scope required. Simulating fills against replay history — as opposed to live paper orders — remains a documented follow-up. |
| `theme` | Switches the terminal theme. |
| `export` | Exports the workspace document. |
| `screenshot` | Returns that chart's canvas as a bounded PNG in native MCP image content (6 MB cap). |
| `template` | Saves, applies or deletes workspace templates. |

## TradingView MCP parity

The reference surface is the TradingView Desktop MCP (`tradesdontlie/tradingview-mcp`, 78 tools bridged over CDP to a running TradingView Desktop instance). The platform does not drive a foreign desktop app — it *is* the application — so the parity question is whether every TradingView-MCP use case has an equivalent here. The audit mapped all 78 tools; the final verdicts are:

**60 COVERED · 4 PARTIAL · 0 GAP · 14 N/A-ARCHITECTURAL**

The four original gaps (chart visible-range read/set, scroll-to-date, replay trading) are closed by the `viewport` and `replay_trade` operations plus the `viewports[]` and `study_values[]` snapshot fields, and the two partials around study values and open tabs are closed by `study_values[]` and `open_workspaces[]`. `replay_trade` carries the caveat noted above (paper path; execution-side historical fills are a follow-up).

Verdicts: **COVERED** = a direct equivalent exists. **PARTIAL** = an equivalent exists with a documented composition answer or product-scope limit. **N/A-ARCHITECTURAL** = the platform intentionally does not drive a foreign desktop's UI; the use case maps to registered commands, session state, resources, or is a native gesture reserved for the human user.

### Health and discovery (4)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `tv_health_check` | N/A-ARCHITECTURAL | `market_get_terminal_sessions` — an empty list means no owned browser session; the engine `/health` endpoint is deliberately not an MCP tool. |
| `tv_discover` | N/A-ARCHITECTURAL | `joseph://capabilities` resource plus `tools/list` and the session-state `commands`/`drawing_tools`/`operations` snapshots. |
| `tv_ui_state` | N/A-ARCHITECTURAL | `market_get_terminal_sessions_session_id` state: workspace, viewports, open workspaces, study values, commands, theme, replay, templates, feed states. |
| `tv_launch` | N/A-ARCHITECTURAL | The user opens the terminal and enables MCP browser control per window; agents detect readiness via `market_get_terminal_sessions`. |

### Chart control (10)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `chart_get_state` | COVERED | Session state `workspace.charts[]` (instrument, timeframe, chart type, price scale, volume, studies, feed mode) plus layout, sync and active chart. |
| `chart_set_symbol` | COVERED | `operation=workspace` replacing `charts[].instrument_id`, validated against the workspace schema. |
| `chart_set_timeframe` | COVERED | `operation=workspace` replacing `charts[].timeframe`. |
| `chart_set_type` | COVERED | `operation=workspace` replacing `chart_type`. The enum now carries all fifteen styles — candles, bars, line, area, heikin_ashi, renko, hollow_candles, line_markers, step_line, baseline, columns, high_low, kagi, line_break and point_figure — so TradingView's chart-type set is fully covered. The four transform styles (renko, kagi, line_break, point_figure) render a display-only transformed series; studies, scripts and orders still see the raw bars. |
| `chart_manage_indicator` | COVERED | `operation=workspace` replacing `studies[]` (up to 40; builtin/plugin/owned script ids with inputs, colors and style); available studies via `market_get_scripts_catalog`. |
| `chart_get_visible_range` | COVERED | Session state `viewports[]`: per-chart `visible_range` {from_ms, to_ms} and `visible_bars`. |
| `chart_set_visible_range` | COVERED | `operation=viewport` `set_range` (UTC epoch ms; span one minute to 100 years). |
| `chart_scroll_to_date` | COVERED | `operation=viewport` `scroll_to_date` (keeps the span, recenters, clamps into the loaded bars). |
| `symbol_info` | COVERED | `market_get_instruments` + `market_get_venues`; the current symbol resolves from session state first. |
| `symbol_search` | COVERED | `market_get_instruments` with `q=` — the same index that powers the terminal symbol search. |

### Pine development (12)

All twelve are COVERED; the platform's native Pine v5/v6 execution exceeds the desktop bridge here.

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `pine_get_source` | COVERED | `market_get_scripts_script_id` / `…_versions_version` (`ScriptVersion.source`, language `python` or `pine`). |
| `pine_set_source` | COVERED | `market_post_scripts` — every save is an immutable version; `expected_version` guards stale edits (409). |
| `pine_compile` | COVERED | `market_post_scripts_validate` — compiles without executing; Pine declarations parsed. |
| `pine_get_errors` | COVERED | Validate 422 diagnostics (severity, message, 1-based line/column, TradingView codes such as CE10101); runtime errors carry the Pine console. |
| `pine_save` | COVERED | `market_post_scripts` — the save *is* the versioning; there is no separate buffer. |
| `pine_get_console` | COVERED | Run results carry `pine.logs` (time, bar index, level, line, message; 500 entries). |
| `pine_smart_compile` | COVERED | The validate → run workflow covers the detect/compile/check loop without chart UI state. |
| `pine_new` | COVERED | `market_post_scripts` with a kind and skeleton source. |
| `pine_open` | COVERED | `market_get_scripts` then `market_get_scripts_script_id`. |
| `pine_list_scripts` | COVERED | `market_get_scripts` (owned) + `market_get_scripts_catalog` (built-in and plugin scripts the desktop cannot enumerate). |
| `pine_analyze` | COVERED | `market_post_scripts_validate` — a real type-checking compiler, a superset of heuristic pattern matching. |
| `pine_check` | COVERED | `market_post_scripts_validate`. |

### Market data (12)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `data_get_ohlcv` | COVERED | `market_get_candles` (instrument, timeframe, window, bounded limit, feed mode). There is no summary mode: aggregate client-side or in a script. |
| `data_get_indicator` | COVERED | Session state `studies[]` + `market_get_scripts_catalog_script_id` for declared inputs. |
| `data_get_strategy_results` | COVERED | `market_post_scripts_script_id_run` → Strategy Report and metrics; `persist: true` keeps it for `market_get_backtests(_run_id)`. |
| `data_get_trades` | COVERED | Run results carry trades, fills and pending orders; persisted runs expose the report's trade list. |
| `data_get_equity` | COVERED | Run results carry the equity curve; the report carries the equity tab. |
| `quote_get` | PARTIAL | `market_get_market_snapshot(s)` returns last/mark/bid/ask/spread/volume/change/funding/open interest but no OHLC. Composition answer: snapshot + `market_get_candles(limit=1)` for the forming bar; resolve "the current symbol" from terminal session state first. |
| `depth_get` | COVERED | `market_get_market_orderbook` (depth defaults to 50). |
| `data_get_pine_lines` | COVERED | Run-result visuals (`hline`, `line`) with all Pine properties; execution-derived, so deterministic and cached. |
| `data_get_pine_labels` | COVERED | Run-result visuals (`label`). |
| `data_get_pine_tables` | COVERED | Run-result visuals (`table`); `market_get_screener_outputs` adds tabular script reads. |
| `data_get_pine_boxes` | COVERED | Run-result visuals (`box`). |
| `data_get_study_values` | COVERED | Session state `study_values[]`: the latest-bar value of every plot of every visible study. Fresh re-runs go through `market_post_scripts_run_batch` (cached and incremental). |

### Capture, drawing and alerts (9)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `capture_screenshot` | PARTIAL | `operation=screenshot` per chart (native image, 6 MB cap). No full-window or strategy-tester regions: loop the charts for a full view, and prefer the structured Strategy Report (`market_get_backtests_run_id`) over a tester screenshot. |
| `draw_shape` | COVERED | `operation=drawing` create from the 50+-tool registry with anchors and styles — a superset of TV's five shapes. |
| `draw_list` | COVERED | Session state `drawings[]` per chart. |
| `draw_clear` | COVERED | `operation=command` with `drawing.remove-all`. |
| `draw_remove_one` | COVERED | `operation=drawing` delete (lock-aware), plus select/undo/redo the desktop bridge lacks. |
| `draw_get_properties` | COVERED | Session-state drawings carry every property (anchors, style, locked, visible, z-index). |
| `alert_create` | COVERED | `market_post_script_alerts` — quick price conditions or script conditions, frequencies, channels, expiry. |
| `alert_list` | COVERED | `market_get_script_alerts` + `market_get_alerts_deliveries_delivery_id`. |
| `alert_delete` | COVERED | `market_delete_script_alerts_job_id` (disable via `market_put_…`); "delete all" is a list iteration — there is no batch verb. |

### Batch and replay (7)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `batch_run` | PARTIAL | No single cross-symbol × timeframe action runner. Composition answer: `market_post_scripts_run_batch` covers one instrument with up to 16 studies; cross-symbol breadth comes from `market_get_market_snapshots` (quotes), `market_post_script_scans` and `market_post_screens` (filters), with the loop agent-side. |
| `replay_start` | COVERED | `operation=replay` with `phase` and `cursorMs`. |
| `replay_step` | COVERED | `operation=replay` re-issued with `cursorMs` advanced by one bar interval (bar times from `market_get_candles`). |
| `replay_autoplay` | COVERED | `operation=replay` `{phase: "playing", speed}` — discrete 1/2/5/10 multipliers. |
| `replay_stop` | COVERED | `operation=replay` with `cursorMs: null` exits back to realtime. |
| `replay_trade` | COVERED (caveat) | `operation=replay_trade`: a PAPER-mode practice order at the cursor bar's close (or an explicit limit price) through the preview → risk → consent gates, with trade scope required. It trades live paper state, not replay history — simulating fills against the replay ledger remains a documented follow-up. |
| `replay_status` | COVERED | Session state `replay` per chart (phase, cursorMs, speed). |

### Indicators and watchlists (4)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `indicator_set_inputs` | COVERED | `operation=workspace` replacing `studies[].inputs`; bounds come from the declared inputs. |
| `indicator_toggle_visibility` | COVERED | `operation=workspace` replacing `studies[].visible`. |
| `watchlist_get` | COVERED | `market_get_watchlists(_watchlist_id)` + `market_get_market_snapshots` for prices. |
| `watchlist_add` | COVERED | `market_post_watchlists_watchlist_id_items`; full CRUD with revision-conflict 409s. |

### UI, layout, panes and tabs (20)

| TV MCP tool | Verdict | Joseph counterpart |
|---|---|---|
| `ui_click` | N/A-ARCHITECTURAL | `operation=command` with an exact `command_id` from session state — the allowlisted command registry *is* the click surface; there is no coordinate clicking. |
| `ui_open_panel` | N/A-ARCHITECTURAL | Registered commands: `shell.showPanel`, `python.editor`, `pine.logs`, `strategy.report`, `alerts.manager`, `trading.ticket`, `chart.objectTree`, `shell.mcp`. |
| `ui_fullscreen` | N/A-ARCHITECTURAL | A native gesture requiring direct user interaction; out of the browser-control surface by design. |
| `layout_list` | COVERED | `market_get_terminal_workspaces` (saved workspaces) + session-state `templates[]`. |
| `layout_switch` | COVERED | `operation=workspace` replace, template apply, or `market_put_terminal_workspaces`. |
| `ui_keyboard` | N/A-ARCHITECTURAL | No raw key events to agents; keybindings are user-side. The equivalent is the registered-command list. |
| `ui_type_text` | N/A-ARCHITECTURAL | No raw typing surface; text enters through structured tool arguments (script source, alert messages). |
| `ui_hover` | N/A-ARCHITECTURAL | No synthetic hover; hover semantics (legend and data-window values at the hovered bar, tooltips) are human-side. |
| `ui_scroll` | N/A-ARCHITECTURAL | No raw scroll events; chart time navigation is the structured `viewport` operation. |
| `ui_mouse_click` | N/A-ARCHITECTURAL | No coordinate clicking; explicit allowlisted operations and registered commands replace it. |
| `ui_find_element` | N/A-ARCHITECTURAL | Session state `commands[]`, `drawing_tools[]` and `templates[]` are a structured capability catalog instead of DOM probing. |
| `ui_evaluate` | N/A-ARCHITECTURAL | Explicitly and permanently refused — arbitrary JavaScript is never accepted. The scripting use case is tenant scripts under resource bounds. |
| `pane_list` | COVERED | Session state `workspace.charts[]` with layout and active chart; workspaces hold multiple charts in grids. |
| `pane_set_layout` | PARTIAL | `operation=workspace` replacing `layout`; the enum is exactly `1`, `2h`, `2v`, `4`, `8`. Three-chart and six-chart grids and asymmetric splits are absent from the layout system. |
| `pane_focus` | COVERED | `operation=workspace` replacing `active_chart_id`. |
| `pane_set_symbol` | COVERED | `operation=workspace` replacing the target chart's `instrument_id`; sync options can mirror symbols. |
| `tab_list` | COVERED | Session state `open_workspaces[]` (every open tab with its charts); `market_get_terminal_workspaces` lists saved workspaces. |
| `tab_new` | COVERED | `operation=command` with `workspace.new`. |
| `tab_close` | COVERED | `operation=command` with `workspace.close` / `workspace.closeOthers` / `workspace.reopen`. |
| `tab_switch` | COVERED | `operation=command` with `workspace.next` / `workspace.previous` / `workspace.switch.N`. |

### Indicator naming

TradingView-style indicator names map onto the platform's canonical catalogue ids, which are the OpenTern registry ids — there is no `builtin:donchian`:

| TradingView-style name | Canonical id |
|---|---|
| Donchian Channel | `builtin:dc` |
| Keltner Channel | `builtin:kc` (ATR(10) default; the classic breakout strategy uses ATR(14)) |
| Bollinger Bands | `builtin:bb` (the retired id `builtin:bollinger_bands` resolves as an alias) |
| Williams %R | `builtin:willr` |

## Setup and permissions

1. **Create a connection.** Open the terminal's **MCP** panel, create a named connection, and copy the shown endpoint and its one-time bearer token. Read permission is on by default; **write** and **trading** are separate explicit choices. Revoke in the same panel. Ordinary API/service tokens are refused at `/mcp`.
2. **Public URL and signing.** Set `JOSEPH_MCP_PUBLIC_URL` to the canonical externally reachable URL including `/mcp` (default `http://localhost:8000/mcp`), restrict CORS/Origins to the terminal's real origin, and use HTTPS outside local development. Persist signing material across replicas via `JOSEPH_MCP_SIGNING_KEY` (at least 32 bytes) or its `_FILE` variant. Manual bearer grants are supported; the project runs no OAuth login server, so clients requiring an OAuth browser flow must use manual bearer configuration or stdio.
3. **stdio.** For clients without HTTP, both engines must be running:

   ```sh
   cd joseph-market-engine
   export JOSEPH_MCP_USER_TOKEN='<existing ordinary user API token>'
   uv run python -m joseph.mcp
   ```

   The adapter uses server-selected localhost backend URLs by default (`--market-url` and `--execution-url` select fixed origins at launch), defaults to read-only, and adds `--allow-write`, then `--allow-trading`, only when those capabilities are intended. Stdout is reserved for protocol messages; diagnostics go to stderr.
4. **Trading tools.** Previews, confirmations, account verification, risk checks and live consent are enforced exactly as in the terminal; an MCP connection never bypasses them.

## Environment variables

The MCP-relevant additions and dependencies (full table in [Operations](OPERATIONS.md#settings)):

| Variable | Default | Purpose |
|---|---|---|
| `JOSEPH_MCP_PUBLIC_URL` | `http://localhost:8000/mcp` | Canonical externally reachable MCP endpoint. |
| `JOSEPH_MCP_SIGNING_KEY` (or `_FILE`) | random per start (dev) | Signing material for MCP credentials; retain across replicas. |
| `JOSEPH_MCP_USER_TOKEN` | — | Ordinary user API token for the stdio adapter. |
| `JOSEPH_MARKETAUX_API_KEY` | unset | Licensed news and sentiment; the routes answer 503 "not configured" without it. Free tier ≈ 100 requests/day. |
| `JOSEPH_MARKETAUX_DAILY_BUDGET` | `90` | Live Marketaux requests reserved per UTC day. |
| `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` | unset | US markets: options chains, unusual activity and extended hours (otherwise 503). |
| `JOSEPH_YAHOO_ENABLED` | `false` | Keyless, delayed Yahoo fundamentals; without it the fundamentals route answers 503. The Python service needs the Rust helper (`JOSEPH_RUST_MARKET_URL`); see [Market data scope](MARKET_DATA_SCOPE.md#yahoo-opt-in-delayed). |

## Known degradations

- **DEMO mode.** No CoinGecko wiring means the Bitcoin pulse answers `UNKNOWN`; no US exchange venue means the options and extended-hours routes answer 503; the news and sentiment routes refuse rather than fabricate licensed headlines. Everything else serves deterministic demo data, the order-flow ladder's synthetic book among it.
- **News without a key.** `market_get_news` and `market_get_news_sentiment` answer 503 "not configured" until `JOSEPH_MARKETAUX_API_KEY` is set; the daily budget (default 90) then bounds usage.
- **Fundamentals without the switch.** `market_get_fundamentals` answers 503 naming `JOSEPH_YAHOO_ENABLED` until it is set (default false); the board is delayed, and every figure the feed does not publish stays `null`. The Rust engine serves deterministic synthetic rows in demo and fixture runs.
- **Alpaca free plan.** US equities run on the `iex` feed by default (no consolidated volume or official closing print); `delayed_sip` is 15 minutes behind; extended-hours reads are guarded 20 minutes behind the clock because the free plan refuses recent SIP windows with 403; the options feed is the free `indicative` one (OPRA needs a signed agreement). Paper-only keys are rejected by the live trading host (401) — the contract master list is served from `paper-api.alpaca.markets`.
- **Replay trades are practice.** `replay_trade` places live paper orders through the real risk gates; it does not simulate fills inside the replay ledger, and it never touches LIVE trading state.
- **Layouts.** The workspace schema supports five layouts (`1`, `2h`, `2v`, `4`, `8`); 3- and 6-chart grids are outside the platform's chart model. Chart types are no longer limited — the schema now carries all fifteen styles, Renko, Kagi, Line Break, Point & Figure and hollow candles among them.
