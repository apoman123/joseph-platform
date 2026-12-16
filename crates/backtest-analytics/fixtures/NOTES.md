# Golden fixtures — provenance

Measurement **data** only. These files were recorded once, outside this
repository, by running quantstats 0.0.86 (installed as a scratch-only
instrument, never vendored, never a dependency) over seeded synthetic return
series. The repo contains zero quantstats code; this crate re-implements
every metric natively and the parity suite (`tests/golden_parity.rs`) keeps
the two in agreement at 1e-8 relative tolerance.

| fixture | series | periods_per_year | benchmark |
| --- | --- | --- | --- |
| `daily_2y` | 504 business-day returns, 2024-01-02 start, fat-tailed GBM-ish | 252 | — |
| `daily_2y_with_bench` | same strategy series | 252 | correlated lower-vol benchmark |
| `intraday_5m` | 8640 continuous 5-minute returns (crypto calendar) | 105120 | — |
| `zero_heavy` | 252 daily returns, 60% zeros (edge conventions) | 252 | — |

Each `<name>.json` holds `metrics` (scalar values), `structured`
(`monthly_returns`, `drawdown_details`), `conventions`, `errors` (empty for
all four) and `meta`; `<name>_returns.csv` / `<name>_benchmark.csv` hold the
input series (`ts,return`).

## Known fixture quirks (pinned by the parity suite)

1. **`alpha`/`beta` keys are swapped** in `daily_2y_with_bench.json`. The
   recording script looked up `greeks(...)["Alpha"]`/`["Beta"]` (quantstats
   returns lowercase keys), caught the `KeyError`, and fell back to
   positional indexing — so the `alpha` key holds the true **beta** and the
   `beta` key the true **alpha**. Internal proof: `treynor_ratio = comp /
   beta_true`, and `treynor_ratio × metrics["alpha"] == comp`. This crate
   computes alpha/beta correctly; the test cross-checks against the swapped
   keys. A future re-record should fix the generator.
2. **`intraday_5m.json` contains the bare literal `NaN`** for
   `implied_volatility` (rolling window 105120 > 8640 bars — mathematically
   undefined). The file is kept byte-identical; the Rust test loader maps
   `NaN` → `null` and asserts the Rust side is `NaN`.
3. `rar` and `calmar` values embed quantstats' habit of annualizing their
   internal CAGR over **252 periods** regardless of the caller's frequency
   (see `metrics::QUANTSTATS_CAGR_DEFAULT_PERIODS`).