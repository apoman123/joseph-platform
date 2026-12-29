# ADR-0014: `request.financial` is point-in-time by publication date, US first, registry-validated

- **Status:** Accepted (2026-12-29). Implements Phase 0 of
  [docs/REQUEST_FINANCIAL_IMPLEMENTATION_PLAN.md](../REQUEST_FINANCIAL_IMPLEMENTATION_PLAN.md).
  Builds on [ADR-0002](0002-public-private-trust-boundary.md) (no strategy
  content in platform code) and the existing Yahoo fundamentals board in
  `crates/market-feeds/src/yahoo/fundamentals.rs`.
- **Context:** `request.financial` needs fiscal-period history, which the
  existing snapshot-only fundamentals board does not have. Serving today's
  snapshot on historical bars would be a look-ahead bug that silently
  flatters every backtest and screener built on it. Yahoo's
  `quoteSummary` statement-history modules (`incomeStatementHistory`,
  `balanceSheetHistory`, `cashflowStatementHistory`) carry per-period
  `maxAge` timestamps that approximate publication/filing dates; coverage
  is uneven across symbols and some periods have no `maxAge` at all.
- **Decision:**
  - **Point-in-time by publication date.** A period's value is visible
    only on bars at or after its effective time: `maxAge` when Yahoo
    publishes one, otherwise period end plus ninety days (a conservative
    delay, never period end itself). The engine steps on the last
    effective point at or before the bar; before the first period and on
    gaps the value is `na`, never a fabricated or zero value. The
    look-ahead regression test in `crates/pine` pins this rule.
  - **Explicit id registry, fail loud.** `crates/pine/src/financial.rs`
    is the single registry: id, group, allowed periods, Yahoo field path
    and derived-ratio definitions. An unknown id or a period the id does
    not accept is a compile diagnostic. Known-but-unserved ids
    (snapshot ratios, Phase 2) compile and read `na` until their source
    lands; they are never silently dropped.
  - **US first, one Yahoo client.** Phase 1 serves nasdaq/nyse venues
    only, extending the existing `YahooFundamentals` service and its
    throttle/four-in-flight cap with statement-history parsing and a
    separate cache (statement-history version in the cache key, 6h TTL
    like the summary board). TWSE/TPEx via MOPS is Phase 3 with its own
    source. The `GET /v1/fundamentals` contract grows additively
    (`financial_id`/`period` query parameters and a `history` field on
    rows); existing fields, the 50-symbol bound and per-symbol `error`
    rows are unchanged.
  - **Prefetch through the existing host path.** Compile records
    constant-argument `request.financial` calls in
    `Script::financial_requests()`; `joseph-pine-host` emits them as
    declaration entries and both market services prefetch period history
    before the run, passing `(effective_ms, value)` points into the
    bundle. `syminfo.tickerid` resolves to the chart symbol;
    `ignore_invalid_symbol` yields `na` instead of an error;
    `currency` normalizes through the host's implied-rate path as in the
    summary board.
- **Alternatives:** Step on next fiscal period start (TradingView's
  documented semantics, rejected as the primary rule because it exposes
  values before publication — the plan allows it only when publication
  data is unavailable, and the 90-day fallback is stricter than that);
  a second Yahoo client for statements (rejected: duplicates throttle,
  session renewal and caching); serving the snapshot board as a series
  (rejected: look-ahead by construction).
- **Consequences:** Backtests and screeners built on `request.financial`
  cannot see unpublished periods. Availability findings: Yahoo statement
  history is uneven (annual-only symbols, missing `maxAge`); those
  degrade to `na` or the 90-day fallback, and scan prefetch is capped
  with degradation to `na` rather than failure. Derived ratios (margins,
  free cash flow, per-share cash flows) are computed from raw fields of
  the same period in the feeds, so they inherit the same point-in-time
  stepping.
- **Migration:** None for existing surfaces; the fundamentals contract
  change is additive and the Pine runtime change only activates for
  scripts calling `request.financial`.
- **Rollback:** Revert the change set; `request.financial` returns to its
  current compile error and the summary board is untouched.
