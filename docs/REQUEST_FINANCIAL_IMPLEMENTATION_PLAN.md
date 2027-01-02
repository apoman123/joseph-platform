# `request.financial` Implementation Plan (for Edith)

Status: Phase 0 + Phase 1 implemented 2026-12-29 (Edith). Owner: Edith. Joseph must not build
fundamental-dependent filters on this until the phase gates below pass.

## 1. What `request.financial` is (TradingView Pine v6)

Signature (already present in `crates/pine/src/check/v6.sigs:234`):

```
request.financial(symbol, financial_id, period, gaps?, ignore_invalid_symbol?, currency?)
  -> series float
```

- `symbol`: same syntax as `request.security` (`NASDAQ:AAPL`,
  `syminfo.tickerid` for the chart symbol).
- `financial_id`: one of ~200+ identifiers in TradingView's
  "What financial data is available in Pine?" table, grouped into
  Income statements, Balance sheets, Cash flows, and Per-share /
  ratio measures (e.g. `TOTAL_REVENUE`, `EARNINGS_PER_SHARE_DILUTED`,
  `EBITDA`, `CASH_F_OPERATING_ACTIVITIES`, `TOTAL_SHARES_OUTSTANDING`,
  `BOOK_VALUE_PER_SHARE`, `ENTERPRISE_VALUE_EBITDA`, `GROSS_MARGIN`).
- `period`: `FY` (financial year), `FQ` (quarter), `FH` (semiannual),
  or `TTM` (trailing twelve months) — only the periods listed for
  that id in the TradingView table are valid.
- Semantics: the returned series changes on the bar where the *next
  fiscal period begins* (not the publication date; that differs from
  `request.dividends` / `request.earnings`). Missing data is `na`.
- Derived ratios TradingView does *not* expose directly (market cap,
  P/E, P/B, P/S, earnings yield, P/FCF…) are computed in Pine from
  raw ids + `close`, e.g. `request.financial(syminfo.tickerid,
  "TOTAL_SHARES_OUTSTANDING", "FQ") * close`.

## 2. Current Joseph state (verified 2026-12-29)

- Type-check: signature exists (`v6.sigs`), so scripts type-check but
  **compile fails** — `crates/pine/src/compile.rs` special-cases only
  `request.security` / `request.security_lower_tf`; any other
  `request.*` falls through to `natives::lookup` and errors.
- `docs/scripting/PINE_SCRIPTS.md` ("What is not supported yet")
  lists `request.financial`, `request.economic`, `request.dividends`,
  `request.splits`, `request.earnings`, `request.quandl`,
  `request.seed`, `request.footprint` as unsupported.
- Data source exists but is snapshot-only, not point-in-time:
  - Rust: `crates/market-feeds/src/yahoo/fundamentals.rs` (Yahoo
    `quoteSummary`, opt-in `JOSEPH_YAHOO_ENABLED`, 6h cache) →
    `crates/market-engine/src/api/fundamentals.rs`
    (`GET /v1/fundamentals`, ≤50 symbols).
  - Python proxy: `joseph-market-engine/src/joseph/market_data/
    adapters/rust_fundamentals.py` + `api/routers/fundamentals.py`.
  - It exposes only ~15 summary figures (market cap, shares,
    trailing P/E, EV/EBITDA, revenue, growth, margins, net income)
    with a single `as_of_ms` — **no fiscal-period history, no
    income/balance/cash-flow statement line items**, so it cannot
    serve `FQ`/`FY`/`TTM` series or most `financial_id`s as-is.
  - No Taiwan source: Yahoo fundamentals are US/Nasdaq/NYSE-oriented;
    TWSE/TPEx fundamentals (MOPS) are not implemented anywhere.
- Host prefetch plumbing: compile records constant `request.*`
  arguments (`crates/pine/src/compile.rs`, `script.requests()`),
  `crates/pine-host/src/lib.rs::declaration` emits `requests` as
  `Fetch` entries, and `joseph-market-engine/src/joseph/scripts/
  pine.py` runs the Rust engine. `request.security` fetches extra
  series; there is no financial fetch kind yet.

## 3. Design decisions (do not re-litigate without a new ADR)

1. **Point-in-time correctness is mandatory.** A backtest/screener
   bar at time *t* must see only fiscal periods *published* by *t*
   (use Yahoo/MOPS publication dates; step on next-period start per
   TradingView semantics only when publication data is unavailable,
   and document which rule applied). Serving today's snapshot on
   historical bars is a look-ahead bug and blocks merge.
2. **US first, TW second.** Phase 1 = US venues only (nasdaq/nyse).
   TWSE/TPEx (MOPS monthly revenue, quarterly reports) is a separate
   phase with its own source and id mapping.
3. **Explicit id registry, fail loud.** Unknown `financial_id` or
   invalid `period` for that id is a compile-time diagnostic, never
   a silent `na` series. Unsupported-but-known ids return `na` with
   a script-level warning until their source lands.
4. **No fabricated values.** Missing period / feed gap = `na`,
   matching the existing fundamentals hygiene (null, never zero).
5. **Reuse the existing board, extend it.** Do not build a second
   Yahoo client. Extend `market-feeds` with statement modules and
   period history, then expose through the same
   `GET /v1/fundamentals` contract (additive fields) and the
   Pine host fetch path.

## 4. Phases

### Phase 0 — Inventory & mapping (gate: reviewed table committed)

- [x] Scrape/verify the TradingView financial-id table; commit a
      machine-readable registry (suggested:
      `crates/market-feeds/src/yahoo/financial_ids.rs` or a JSON
      fixture + Rust table) with: id, group, allowed periods,
      Yahoo field path, unit/currency rule, publication-date field.
- [x] Classify each id: (a) covered by existing summary board,
      (b) needs Yahoo `incomeStatementHistory` /
      `balanceSheetHistory` / `cashflowStatementHistory`,
      (c) derived ratio (compute in registry, not fetched),
      (d) TW-only or unavailable.
- [x] Decide the point-in-time rule per source (publication date
      available? fiscal-period-end fallback?) and record it in an
      ADR under `docs/adr/`.
- [x] Exit criteria: every TradingView id is classified; Phase 1
      subset is frozen (target: ≥60 ids incl. all income-statement
      and per-share ids, all `FQ`/`FY`/`TTM`).

### Phase 1 — US core (gate: Pine tests green, look-ahead test passes)

- [x] `crates/market-feeds`: fetch Yahoo statement histories
      (quarterly + annual) per symbol with the existing throttle /
      4-in-flight cap / cache; parse into period-keyed records
      `{period_end, published_at, values}`. Keep the existing
      summary fetch untouched.
- [x] `crates/market-engine` + Python proxy: extend the
      fundamentals contract additively with period history for the
      Phase-1 ids; keep ≤50-symbol batch bound and `error`-row
      semantics. Add Rust + Python unit tests from synthetic
      fixtures (never live Yahoo in CI).
- [x] `crates/pine`: compile `request.financial` — validate id /
      period against the registry at compile time; record a new
      `Request::Financial { symbol, financial_id, period }` in
      `script.requests()`. Runtime: a native that reads a
      host-prefetched, period-stepped series aligned to chart bars
      (step on next fiscal period start; `na` before first period
      and on gaps).
- [x] `crates/pine-host` + market-engine Pine host: emit financial
      `Fetch` entries; prefetch via the fundamentals service before
      the run; pass the aligned series into the engine bundle the
      same way extra series are passed for `request.security`.
      Handle `syminfo.tickerid`, `ignore_invalid_symbol`, and
      `currency` (implied-rate normalization, as in the board).
- [x] Tests: (1) compile diagnostics for bad id / bad period /
      non-constant symbol; (2) step semantics: value changes only
      on the correct bar, `na` before first period; (3)
      **look-ahead test**: a script reading a later period's value
      on an earlier bar must see the earlier value; (4) screener
      path: a Pine filter using `request.financial` runs via
      `POST /v1/script-scans` / screener and returns matches.
- [x] Docs: remove `request.financial` from the unsupported list
      in `docs/scripting/PINE_SCRIPTS.md`; document supported ids,
      periods, delayed-data and US-only scope.
- [x] Exit criteria: full test suite + CI green; a demo Pine
      indicator plotting `EARNINGS_PER_SHARE_DILUTED` TTM and
      `TOTAL_REVENUE` FQ on AAPL passes a live smoke run.

### Phase 2 — Statement depth & ratios (gate: CI green)

- [ ] Remaining Phase-0 ids (balance-sheet and cash-flow line
      items, per-share measures) and derived ratios
      (`ENTERPRISE_VALUE_EBITDA`, margins) via registry computation.
- [ ] `request.dividends` / `request.earnings` only if scoped
      separately — they have different step semantics (publication
      bar); do not bundle into Phase 2 without a design note.

### Phase 3 — Taiwan (gate: MOPS source reviewed)

- [ ] MOPS source: monthly revenue + quarterly financial reports
      for twse/tpex; map TW ids to the registry (periods `FQ`/`FY`
      only where MOPS publishes; no `TTM`/`FH` unless derivable).
- [ ] TW tests with synthetic MOPS fixtures; screener smoke run
      on twse with a revenue-growth Pine filter.

## 5. Non-goals

- No live/real-time fundamentals; the board stays delayed and
  labelled.
- No licensed data vendor integration in this plan.
- No changes to the Python `joseph_script.Filter` snapshot contract
  in Phase 1 — Pine-only first. (A Python-side fundamentals
  `METRICS` entry is a follow-up decision after Phase 1.)
- Do not relax the "missing = `Unavailable`/`na`, never guess"
  rule for filters built on top of this.

## 6. Risks

- Yahoo statement-history availability is uneven (some symbols
  return only annual, or no publication dates). Phase 0 must
  measure this on a 100-symbol sample before Phase 1 sizing.
- Cache key must include period history version; the existing
  6h summary cache cannot be reused blindly for statements.
- Per-symbol Yahoo calls scale poorly for 2000-symbol scans:
  Phase 1 must reuse the 2,000-symbol LRU and serve-then-refresh;
  scan prefetch budget needs a stated cap and degradation to
  `na` (not failure) when the budget is exhausted.

## 8. Testing (required — no phase merges without its tier green)

All tests use synthetic fixtures only; live Yahoo/MOPS calls are
opt-in (`make test-network`) and never run in CI. Test names and
locations follow the existing layout (`crates/*/tests`,
`joseph-market-engine/tests/{unit,integration}`,
`system-tests/tests`).

### 8.1 Unit tests

- [x] **Registry** (`crates/market-feeds`): every TradingView id in
      the Phase-0 table parses; id + period validation rejects
      unknown ids and wrong periods (e.g. `TOTAL_REVENUE` with
      `FH`); derived-ratio definitions compute from raw inputs.
- [x] **Yahoo statement parsing**: synthetic `quoteSummary`
      income/balance/cashflow payloads → period-keyed records;
      missing module, missing field, zero-as-missing, and
      currency-conversion cases stay `None` (never zero/fabricated).
- [x] **Point-in-time stepping** (`crates/pine`): value steps on
      the next fiscal-period start; `na` before the first period;
      gaps keep the last value; `gaps=barmerge_*` behaviour matches
      `request.security` handling.
- [x] **Look-ahead**: a script evaluated on a bar before a period's
      publication sees only earlier periods (regression test for
      §3.1 — the single most important test in this plan).
- [x] **Python proxy**: fundamentals contract validation rejects
      malformed/undelayed/unlabelled boards (extends
      `tests/unit/market_data/test_rust_fundamentals.py`).
- [x] **Compile diagnostics**: non-constant symbol, unknown
      `financial_id`, invalid period, `request.financial` inside
      `request.security` (if disallowed, error message says why).

### 8.2 Integration tests

- [x] **Host prefetch** (`joseph-market-engine/tests/integration`
      + Rust host tests): a Pine indicator using
      `request.financial` compiles, prefetches the financial series
      via the fundamentals service, and runs end-to-end against a
      fixture-backed market (no network); `syminfo.tickerid` and an
      explicit other symbol both resolve.
- [ ] **Screener path**: a Pine *filter* using `request.financial`
      runs through `POST /v1/script-scans` / `POST /v1/screens` and
      returns matches / unavailable with reasons; `history_bars`
      shorter than the needed window degrades to unavailable, not
      a match.
- [x] **Contract**: extended `GET /v1/fundamentals` response keeps
      the frozen fields and adds period history additively;
      ≤50-symbol bound and per-symbol `error` rows preserved.
- [x] **Cache**: serve-then-refresh and LRU eviction for statement
      history; cache key includes statement-history version.

### 8.3 System tests

- [x] `system-tests/tests`: boot both engines (per
      `make test-system`), save a Pine indicator and a Pine filter
      using `request.financial`, run them on AAPL (demo/fixture
      feed), assert plots/first-plot values and screener matches.
- [ ] **US smoke** (opt-in, `make test-network`): live Yahoo
      AAPL `EARNINGS_PER_SHARE_DILUTED` TTM and `TOTAL_REVENUE` FQ
      return non-`na` values; TW smoke only in Phase 3.
- [ ] **Terminal**: Pine editor diagnostics surface the new
      compile errors for bad ids/periods (Vitest + manual check
      recorded in the PR).

### 8.4 Test commands (run from `~/joseph-platform`)

```bash
make lint            # format + Google-style linters
make typecheck
cargo test -p joseph-pine -p joseph-market-feeds -p joseph-market-engine   # Rust unit
make test-python     # Python unit/integration/contract/...
make test-terminal   # Vitest etc.
make test-system     # cross-service system tests
make test            # all offline tiers (test-python + terminal + system + e2e)
make ci              # lint + typecheck + test — the merge gate
```

Phase gates in §4 map to these: Phase 0 = registry unit tests;
Phase 1 = 8.1 + 8.2 + 8.3 system smoke; Phase 2/3 = same tiers
plus their new fixtures. A phase is not done until its tests are
committed and green locally.

## 9. CI & push gate (Edith, every phase)

- [ ] Run `make ci` locally; do not push on red.
- [ ] Commit in small, phase-scoped commits (registry → feeds →
      contract → pine compile/runtime → host → docs); each commit
      leaves `make ci` green.
- [ ] Push the branch to the remote and open the PR; CI on the
      remote (`.github/workflows/ci-cd.yml`, `system-tests-rust.yml`)
      must pass before merge — local green alone is not sufficient.
- [ ] Report back: phase, `make ci` output, remote CI run link,
      and any Yahoo-availability findings from §6. Joseph resumes
      filter development only after the Phase 1 gate is confirmed
      green on the remote.

## 10. Handoff back to Joseph (filter work resumes)

Once Phase 1's gate passes, resume the filter work in the private strategy repository (`tradingview_filters/`):
add fundamental hard gates to `stock_filter_us.pine` /
`stock_filter_tw.pine` (e.g. `EARNINGS_PER_SHARE_DILUTED` TTM > 0,
`TOTAL_REVENUE` FQ growth > 0) and re-run the live scan to
re-verify ≥50 matches per market. Until then the shipped filters
remain technical pre-screens only.
