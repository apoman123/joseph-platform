# joseph-backtest-analytics-py

Python bindings of the native backtest analytics crate
(`joseph-backtest-analytics`): the frozen metrics-contract bundle over JSON
text, built with maturin as a stable-ABI (abi3, Python ≥3.12) extension —
the same pattern as `crates/pine-py`.

The PyO3 glue sits behind the default-off `python` feature, so
`cargo test --workspace` exercises the binding functions without an
interpreter or libpython. Service wiring (compare/run endpoints, MCP tools,
HTML tearsheet) is Phase Q3/Q6 territory; this crate only exposes the
contract surface.

```sh
# Build the wheel (from this directory)
maturin build --release
```

```python
import joseph_backtest_analytics as bba

bundle = bba.metrics_bundle({
    "returns": [0.01, -0.02, 0.03],
    "timestamps": ["2024-01-01", "2024-01-02", "2024-01-03"],
    "periods_per_year": 252,
})
```