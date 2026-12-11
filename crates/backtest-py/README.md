# joseph-backtest-py

The `joseph_backtest` Python extension: Joseph's TradingView-style broker
emulator ([`joseph-backtest`](../backtest/README.md)) for Python.

- **Python strategies** run on it. The script worker
  (`joseph.scripts.worker`, in process for built-in and plugin strategies
  and inside the sandboxed runner image for tenant ones) drives a
  `Session` bar by bar: `ctx.strategy.*` calls become broker commands and
  the readers read the broker. The run ends with the record (declared
  properties, command tape, fills seen, protective levels) the host
  verifies.
- **The Python Market service** verifies that record with `verify`,
  `joseph_backtest::verify_json`, the function the Rust Market service
  calls directly. It replays the tape over the host's own bars and
  returns the Strategy Report and the result's summary fields, so both
  services answer alike.

`script_props`, `check_command` and `new_sessions` expose the shared rules
for properties, command bounds and session starts. Documents are JSON text;
`joseph_backtest.pyi` is the stub.

It is a stable-ABI (abi3, Python 3.12+) wheel built by maturin, like
`crates/indicators-py` and `crates/pine-py`, installed with the Market
engine's `rust` extra:

```sh
cd joseph-market-engine && uv sync --extra rust
```

The Market image and the tenant runner image
(`joseph-market-engine/script-runner/Dockerfile`) build it from the
repository root. The PyO3 glue sits behind the `python` feature, so
`cargo test --workspace` needs no Python:

```sh
cargo +1.94.1 test -p joseph-backtest-py
```
