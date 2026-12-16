# Analytics contract fixtures

Contract-format metrics bundles (`schema_version` 1, see
`src/joseph/scripts/analytics.py`) used by the Phase Q3 analytics seam
tests and served by `FixtureMetricsProvider` until the Rust metrics
crate lands (Q6).

Provenance: converted from golden measurement fixtures produced by an
external metrics toolchain that stays outside the repository. The
repository carries no dependency on, and no import of, that tooling —
these files are data only. One-time conversion conventions:

- `equity` / `benchmark_equity`: cumulative product of the fixture's
  per-bar returns, normalized to 1.0 at the first timestamp; `bars`
  equals the return count, with one equity point per timestamp.
- `drawdown`: `equity / running peak - 1` per point (non-positive).
- `rolling_sharpe`: 30-return window, sample stdev, annualized by
  `sqrt(periods_per_year)`, rf = 0; zero- or non-finite-variance
  windows are skipped.
- Point series are strided down to at most 2000 samples (the contract
  chart ceiling), first and last sample preserved.
- Metric values are the golden measurements. Metrics the golden does
  not define — the benchmark-relative five without a benchmark,
  `rolling_volatility`, `drawdown_details`, `monthly_returns`, and any
  non-finite golden value (the intraday fixture's implied volatility)
  — are `null`.
- `meta.symbol` is `SYNTH:DEMO` and `meta.strategy_id` is
  `fixture:<name>`: the fixtures carry synthetic identifiers.
  `FixtureMetricsProvider` overrides `meta` from the live request.

Regenerating: the converter is a one-time tool kept outside the repo;
edit `METRIC_SPECS` in `analytics.py` and re-run the converter from
the repo root so fixtures, schema and tearsheet stay in sync.
