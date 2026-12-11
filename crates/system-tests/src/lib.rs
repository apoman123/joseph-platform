// SPDX-License-Identifier: MIT
//! Rust harness for the cross-service system tests.
//!
//! The harness starts the same topology as the Python suite
//! (`system-tests/tests/conftest.py`): the market engine with only the
//! deterministic `mock` (DEMO) venue and the system-test probe plugin, and
//! the execution engine with LIVE trading off, both as `uv run --frozen
//! uvicorn ...` subprocesses on free localhost ports with throwaway SQLite
//! databases. Further execution engines (`clocked`, `clocked_queue`,
//! `live`) start on first use, against the same market engine. Instead of
//! starting anything, the harness can target an already running stack by
//! URL (see [`config`]).
//!
//! The test cases themselves live in `tests/system/` and are `#[ignore]`d:
//! they run only with `--ignored` and `JOSEPH_SYSTEM_TESTS=1`
//! (see [`session`]).

pub mod client;
pub mod clock;
pub mod config;
pub mod engine;
pub mod error;
pub mod gaps;
pub mod postgres;
pub mod schema;
pub mod session;
pub mod stack;
pub mod totp;
pub mod values;
pub mod ws;

pub use client::{Api, Reply};
pub use error::HarnessError;
pub use session::{ClockedEngine, Session, session};

/// Shared token of the engine-to-engine `/internal` calls.
pub const SERVICE_TOKEN: &str = "system-test-service-token";
/// Development bearer token of tenant A.
pub const TOKEN_A: &str = "system-token-a";
/// Development bearer token of tenant B.
pub const TOKEN_B: &str = "system-token-b";
/// Tenant behind [`TOKEN_A`].
pub const TENANT_A: &str = "tenant-a";
/// Tenant behind [`TOKEN_B`].
pub const TENANT_B: &str = "tenant-b";
/// Deep-history budget of the system-test market engine (engine minimum).
pub const MAX_ANCHORED_BARS: u32 = 2_000;
/// Base32 TOTP secret of the `live` execution engine.
pub const STEP_UP_SECRET: &str = "NJXXGZLQNAWXG6LTORSW2LLUMVZXILJR";
/// DEMO perpetual of the `mock` venue.
pub const MOCK_BTC: &str = "mock:perp:BTCUSD";
/// DEMO stock of the `mock` venue (XNYS calendar).
pub const ACME: &str = "mock:stock:ACME";
/// Tenant A's USD paper account.
pub const PAPER: &str = "acct-paper-tenant-a";
/// Tenant A's TWD paper account.
pub const TWD_PAPER: &str = "acct-twd-paper-tenant-a";
/// Catalog id of the system-test plugin strategy.
pub const PROBE_ID: &str = "plugin:system-probe:probe-long";
/// Catalog id of the system-test plugin strategy that uses the order API.
pub const ORDERS_PROBE_ID: &str = "plugin:system-probe-orders:python_orders_strategy";
/// Catalog id of the Rust (Wasm) twin of [`ORDERS_PROBE_ID`], which the Rust
/// Market service loads from `JOSEPH_SCRIPT_WASM_DIR`.
pub const ORDERS_WASM_ID: &str = "plugin:wasm:rust_orders_strategy";
/// Module source of the order-API probe plugin: the Python twin
/// `crates/script-runner/tests/parity/strategy_orders.py` of the Rust guest
/// `guest-strategy-orders` and the Pine twin `strategy_orders.pine`.
pub const ORDERS_PROBE_SOURCE: &str =
    include_str!("../../script-runner/tests/parity/strategy_orders.py");
/// Pine source of the order-API strategy's Pine twin.
pub const ORDERS_PINE_SOURCE: &str =
    include_str!("../../script-runner/tests/parity/strategy_orders.pine");
/// Module source of the probe plugin, run in process by the market engine.
///
/// Identical to `PROBE_SOURCE` in `system-tests/tests/conftest.py`.
pub const PROBE_SOURCE: &str = r#""""System-test plugin strategy with one fixed entry."""

import joseph_script


class ProbeLong(joseph_script.Strategy):
    """Buys once, on the first bar starting at or after after_ms."""

    ID = "probe-long"
    TITLE = "System probe long"
    DESCRIPTION = "Queues one long entry at the first bar after after_ms."
    INPUTS = {"after_ms": joseph_script.Input(0, title="First bar (ms)")}

    def __init__(self):
        self.done = False

    def on_bar(self, ctx):
        if self.done or ctx.position_size:
            return
        if ctx.bar["time_ms"] < int(ctx.input("after_ms")):
            return
        close = float(ctx.bar["close"])
        ctx.entry(
            "long",
            0.001,
            stop=close * 0.99,
            target=close * 1.02,
            comment="system probe",
        )
        self.done = True
"#;
