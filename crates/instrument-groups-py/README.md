# joseph-instrument-groups-py

Python bindings of the native instrument-group resolver crate
(`joseph-instrument-groups`): the group-resolution contract over JSON text,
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

import joseph_instrument_groups_py as big

resolution = json.loads(big.resolve_group(json.dumps({
    "group": {
        "id": "crypto-majors",
        "name": "Crypto majors",
        "rule": {"kind": "static_ids",
                 "ids": ["binance:spot:BTCUSDT", "binance:spot:ETHUSDT"]},
    },
    "instruments": [
        {"id": "binance:spot:BTCUSDT", "venue": "binance",
         "symbol": "BTCUSDT", "asset_class": "CRYPTO", "market_type": "spot"},
    ],
    "resolved_at_ms": 1766000000000,
})))
```