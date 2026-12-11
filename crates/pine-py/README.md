# joseph-pine-py

The `joseph_pine` Python extension: Joseph's Pine Script engine for the
Python Market service. It wraps [`joseph-pine-host`](../pine-host/README.md),
the code the Rust Market service calls directly, so both services compile and
run Pine identically. Four functions take and return JSON text: `compile`,
`run` (both release the GIL), `imports` and `library_script_id`;
`joseph_pine.pyi` is the stub.

It is a stable-ABI (abi3, Python 3.12+) wheel built by maturin, like
`crates/indicators-py`, and installed with the Market engine's `rust` extra:

```sh
cd joseph-market-engine && uv sync --extra rust
```

The Market image builds it from the repository root
(`joseph-market-engine/Dockerfile`). The PyO3 glue sits behind the `python`
feature, so `cargo test --workspace` needs no Python:

```sh
cargo +1.94.1 test -p joseph-pine-py
```

Licence: MIT, with the engine's bundled TradingView libraries under MPL-2.0.
