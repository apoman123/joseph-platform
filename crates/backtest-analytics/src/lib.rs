// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Native backtest analytics for the Joseph platform: the quantstats-level
//! metric suite as pure closed-form `f64` functions, validated against
//! committed golden fixtures. **Zero quantstats code or dependencies** — the
//! fixtures in `fixtures/` are measurement *data* recorded once from
//! quantstats 0.0.86 outside the repo; every statistic here is a documented
//! formula (see the per-metric docs in [`metrics`] and [`bench`]).
//!
//! # Layout
//!
//! * [`math`] — pandas-compatible statistical primitives (skip-`NaN`
//!   aggregations, ddof'd moments, bias-corrected skew/kurtosis, linear-
//!   interpolation quantiles) and a from-scratch normal CDF/PPF.
//! * [`series`] — timestamps, equity curve, drawdown series/details, monthly
//!   pivot, rolling windows.
//! * [`metrics`] — the ~50 scalar metrics + [`compute_metrics`].
//! * [`bench`] — benchmark-relative metrics (beta/alpha/R²/IR/Treynor).
//! * [`request`] / [`bundle`] — the input contract and the frozen metrics-
//!   contract JSON output ([`bundle::metrics_bundle_json`]).
//!
//! # Conventions (pinned by `fixtures/*/conventions` + source reading)
//!
//! 1. **Inputs are simple returns**, never prices. `NaN` observations are
//!    skipped exactly where pandas `skipna=True` skips them; `inf` is
//!    treated as `NaN`.
//! 2. **ddof=1 everywhere** for standard deviations (pandas default); the
//!    Sharpe divisor is explicitly `std(ddof=1)`.
//! 3. **Quantiles use pandas' linear interpolation** (`h = q·(n-1)` between
//!    order statistics) — this is what tail ratio, outlier ratios, VaR-family
//!    guards and the 99% drawdown cutoff all consume.
//! 4. **Drawdowns** run from a phantom baseline equity of 1.0 one bar before
//!    the first observation, so a first-bar loss counts; values are fractions
//!    ≤ 0 with `±inf`/`-0.0` normalized to `0.0`. `max_drawdown` is the
//!    deepest point (negative).
//! 5. **Monthly pivot** = `resample("ME")` semantics: every calendar month
//!    spanned by the series is emitted (empty months `0.0`), each value the
//!    compounded product of that month's bars, keyed `"YYYY-MM"`.
//! 6. **Rolling windows** are right-aligned with `min_periods = window`
//!    (pandas default): `None` until the window fills; a `NaN` inside a
//!    window poisons that window's value.
//! 7. **`implied_volatility` scalar = the last value** of quantstats' rolling
//!    log-return volatility series (fixture convention); a window longer than
//!    the series yields `NaN` (the intraday fixture's case).
//! 8. **`gain_to_pain_ratio` resamples to calendar-day sums first**
//!    (quantstats `resolution="D"`); `rf` is accepted but not applied.
//! 9. **`rar`/`calmar` internal CAGR annualizes over 252 periods**, never the
//!    caller's `periods` — a quantstats quirk the fixtures pin (see
//!    [`metrics::QUANTSTATS_CAGR_DEFAULT_PERIODS`]). `cagr` itself uses the
//!    caller's `periods`.
//! 10. **Benchmark metrics** (Treynor/R²/IR/alpha/beta) inner-join on
//!     timestamps and drop pairs with a `NaN` side; undefined beta/alpha
//!     report `0.0` (quantstats `greeks(...).fillna(0)`), and a zero beta
//!     makes Treynor `0`. Without a benchmark these keys are absent (→ JSON
//!     `null`, acceptance criterion QE).
//! 11. **rf** is annualized and de-annualized per metric the way quantstats
//!     `to_excess_returns` does (`(1+rf)^(1/periods) - 1`); `rf = 0` is a
//!     no-op. `cagr` and `gain_to_pain_ratio` never apply rf (quantstats
//!     `apply_rf=False`).
//! 12. **`NaN` means "undefined"** in [`MetricsOutput::scalars`]; the bundle
//!     layer maps every non-finite value to JSON `null`.
//!
//! # Golden fixtures
//!
//! `fixtures/` holds four recorded fixtures (daily 2y ± benchmark, intraday
//! 5m, zero-heavy) — CSV return series plus JSON golden metric values from
//! quantstats 0.0.86 (instrument-only, recorded outside the repo). The
//! parity suite in `tests/golden_parity.rs` replays every fixture through
//! this crate at 1e-8 relative tolerance. Known fixture quirks pinned by the
//! suite: the generator's `alpha`/`beta` keys are **swapped** (its
//! `g["Alpha"]` lookup misses and falls back to positional indexing — the
//! crate computes them correctly and the test cross-checks), and
//! `intraday_5m.implied_volatility` is `NaN` (window > series length).

pub mod bench;
pub mod bundle;
pub mod math;
pub mod metrics;
pub mod request;
pub mod series;

pub use bundle::{compute_bundle_from_json, metrics_bundle_json};
pub use metrics::{MetricsOutput, compute_metrics};
pub use request::MetricsRequest;
pub use series::{DrawdownDetail, Timestamp};
