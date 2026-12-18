# Golden fixtures — provenance

Regression **snapshot** data for the aggregate bundle. Unlike
`joseph-backtest-analytics` (whose golden fixtures were recorded against an
external measurement tool for cross-implementation parity), the aggregation
has no external counterpart to compare with — the plan's risk register calls
this out — so these fixtures pin this crate's own output: a committed
request, the bundle it produces, and a replay test holding the two in
agreement at 1e-9 relative tolerance.

| fixture | contents | window | notes |
| --- | --- | --- | --- |
| `multi_snapshot_request.json` | 3 instruments (BTC spot, AAPL stock, ETH perp), daily equity points, 7 trades (5 closed, 2 open with marks) | 2026-06-01 → 2026-06-06, 365 periods/year, USD | hand-built; every curve is consistent with its trades including open marks |
| `multi_snapshot_golden.json` | the full twelve-section bundle | — | recorded through the PyO3 binding (`joseph_backtest_multi_py.multi_bundle`), the same code path the engine uses; the recording script is scratch-only, never vendored |

## Hand-computed reconciliation (pinned by `tests/golden_snapshot.rs`)

- headline net P&L **230** = per-symbol sum (**80** BTC + **50** AAPL +
  **100** ETH) = daily P&L sum (**100 + 145 − 5 − 10**) = pooled-equity
  change (**42730 − 42500**).
- tag counts sum to the trade list; contributions and the group breakdowns
  sum to the headline (the invariants are also pinned structurally by
  `tests/bundle_contract.rs`).

## Re-recording

The computation is deterministic (pure closed-form f64, no clock reads), so
the replay is exact up to the tolerance. When a bundle change is deliberate:
re-record through the binding, review the diff section by section, and commit
both fixtures with the explanation in the commit message.