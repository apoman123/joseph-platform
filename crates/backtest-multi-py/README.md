# joseph-backtest-multi-py

Python bindings of the native cross-instrument backtest aggregation crate
(`joseph-backtest-multi`): the aggregate report bundle over JSON text,
built with maturin as a stable-ABI (abi3, Python ≥3.12) extension —
the same pattern as `crates/backtest-analytics-py`.

The PyO3 glue sits behind the default-off `python` feature, so
`cargo test --workspace` exercises the binding functions without an
interpreter or libpython. The market engine builds this wheel through its
`rust` extra (`uv sync --extra rust` from `joseph-market-engine/`).

```sh
# Build the wheel (from this directory)
maturin build --release
```

```python
import json

import joseph_backtest_multi_py as bmb

bundle = json.loads(bmb.multi_bundle(json.dumps({
    "from_ms": 1704067200000,
    "to_ms": 1704240000000,
    "periods_per_year": 252,
    "rf": 0.0,
    "account_currency": "USD",
    "instruments": [
        {
            "instrument_id": "binance:spot:BTCUSDT",
            "venue": "binance",
            "asset_class": "CRYPTO",
            "market_type": "spot",
            "initial_equity": 10000.0,
            "equity_curve": [[1704067200000, 10000.0]],
            "trades": [],
        },
    ],
})))
```