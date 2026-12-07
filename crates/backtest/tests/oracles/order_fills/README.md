# TradingView order-fill oracles

These Pine scripts and the observations below are data from OpenTern
(<https://github.com/ahaan-shah/opentern>, MIT, Copyright (c) 2026 Ahaan
Shah), copied unchanged from `crates/pine/tests/oracles/order_fills/` at
commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. A contributor ran them on
TradingView and reported the results in OpenTern pull request #8 (November
2026, BYBIT:SOLUSDT.P history, Bar Magnifier off).

| File | SHA-256 |
| --- | --- |
| `closing_tick.pine` | `3095055c230d1ea0652fbd9ffa08469b9d80662679d70fc4fdda9449b883bdbc` |
| `path.pine` | `7da3d2101babce0f35c2869ac574666060d214a7314c201d8d66dff133338bd1` |
| `shared_tick.pine` | `7425da14328cd4f0fb88aa1e38cb31ed0285e9491a3bd93cda82fc71ae588834` |

The scripts test order mechanics only; they hold no trading strategy.
`joseph-backtest` has no Pine engine, so `../../oracles.rs` re-expresses
each script as a Rust closure over the broker and holds it to TradingView's
results on synthetic bars of the same shape. When the Pine engine
(`crates/pine`) lands, it should run these files directly. OpenTern's fourth
oracle, `conditional_state.pine`, tests Pine `varip` state rather than the
broker and belongs with the Pine engine.

## What TradingView showed

Run each script in Pine v6 on historical standard candles, with Bar Magnifier
and "On history bar tick" off.

| Script | Observation |
| --- | --- |
| `closing_tick.pine` | Ladder: four fills on one bar. With "On bar close" off (2022-01-04 12:00 UTC, O 171.795, mintick 0.01): A and its close both fill at that bar's open, 171.80, with or without `immediately`; three passes (open 1, 0, 0). Orders carried into a bar fill before its open tick, so an order sent from their fill gets the open tick. With "On bar close" on: A fills at the signal bar's close with no extra pass; the script sees it on the next bar, whose close fills the exit. One pass per bar. |
| `shared_tick.pine` | Cancel mode: both A and B fill before the callback can cancel B. Reversal: +1 → -1 → -1, no flat position in between. |
| `path.pine` | A, B and TP fill on the target bar; C only on the next bar, at the high already passed. |

Still open upstream: on the public repro bar (BYBIT:SOLUSDT.P 4h,
2026-11-29 08:00 UTC, O/H/L/C 70.69/70.87/69.07/70.46) TradingView runs the
script three times and OpenTern four (a separate closing calculation). The
fills match; the rule that skips the closing calculation is not known yet.
