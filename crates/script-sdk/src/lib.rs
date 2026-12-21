// SPDX-License-Identifier: MIT
//! Rust SDK for the Indicator, Alert, Strategy and Filter script roles.
//!
//! A Rust script is a guest crate compiled to `wasm32-unknown-unknown`. It
//! implements exactly one role trait for one type and exports it with
//! [`export_script!`]; the host (`joseph-script-runner`) loads the module in
//! a Wasmtime sandbox and runs one versioned job per fresh instance. The
//! traits mirror the Python `joseph_script` abstract base classes:
//!
//! | Role | Trait | You implement | Outputs |
//! | --- | --- | --- | --- |
//! | Indicator | [`Indicator`] | `on_bar(&mut Context)` | plots |
//! | Alert | [`Alert`] | `on_bar(&mut Context)` | alert events (and preview plots) |
//! | Strategy | [`Strategy`] | `on_bar(&mut StrategyContext)` | plots, orders on the broker emulator ([`backtest`]) |
//! | Filter | [`Filter`] | `matches(&Context) -> Decision` | match, no match or unavailable |
//!
//! `on_bar` runs once per bar, oldest first, after the bar has closed; only a
//! chart indicator's last bar may be provisional ([`Context::is_confirmed`]).
//! Scripts keep their state on `self`, start from [`Default`] for every run,
//! and read only bars up to the current one.
//!
//! Guests may call the built-in indicators of `joseph-indicators`
//! (re-exported as [`indicators`]) so Rust scripts, Python scripts and the
//! chart share one implementation. A cross-symbol built-in such as
//! `correlation` reads a second symbol: declare it with
//! [`Declaration::request`] and [`Request::symbol`] on the chart's
//! resolution, pair each chart bar with that symbol's bar through
//! [`Context::secondary_bar`], and feed both series to
//! [`indicators::Study::update_with`].
//!
//! The SDK has no host-only dependencies and performs no I/O: guests have
//! no clock, file system, network or environment.
//!
//! # Example
//!
//! ```
//! use joseph_script_sdk::{Context, Declaration, Indicator, Input, Script, ScriptError, export_script};
//!
//! /// Plots the close minus the close `length` bars ago.
//! #[derive(Default)]
//! struct Momentum;
//!
//! impl Script for Momentum {
//!     fn declaration() -> Declaration {
//!         Declaration::new("momentum")
//!             .title("Momentum")
//!             .overlay(false)
//!             .input("length", Input::new(10).title("Length").minimum(1.0).maximum(500.0))
//!     }
//! }
//!
//! impl Indicator for Momentum {
//!     fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
//!         let length = ctx.inputs().length("length")?;
//!         let history = ctx.history();
//!         let value = (history.len() > length)
//!             .then(|| history[history.len() - 1].close - history[history.len() - 1 - length].close);
//!         ctx.plot("Momentum", value)
//!     }
//! }
//!
//! export_script!(indicator: Momentum);
//! ```

#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod abi;
mod context;
mod declare;
mod error;
pub mod runtime;
pub mod wire;

pub use context::{
    ALERT_LIMIT, BoxOptions, CandleOptions, Context, DEFAULT_COLOR, Entry, FillOptions,
    HlineOptions, LabelOptions, LineExtend, LineOptions, LinefillOptions, MAX_ALERT_MESSAGE_CHARS,
    MAX_BAR_VISUALS, MAX_COMMENT_CHARS, MAX_PLOT_VALUE, MAX_PLOTS, MAX_SHAPE_TEXT_CHARS,
    MAX_SMA_LENGTH, MAX_TABLE_CELL_CHARS, MAX_VISUAL_DATA_BYTES, MAX_VISUAL_ID_CHARS,
    MAX_VISUAL_TEXT_CHARS, MAX_VISUALS, MarkerPosition, Orders, Plot, PlotarrowOptions,
    PlotcharOptions, PolylineOptions, RequestField, ShapeOptions, Side, StrategyContext,
    StrokeStyle, TABLE_MAX_COLUMNS, TABLE_MAX_ROWS, TableOptions, TablePosition, VisualShape,
};
pub use declare::{
    Declaration, DisplaySurface, FilterMetric, Input, InputKind, InputValue, Inputs, MAX_INPUTS,
    MAX_INTRABAR_LIMIT, MAX_NAME_CHARS, MAX_REQUEST_LIMIT, MAX_REQUESTS, PERIOD_TIMEFRAMES,
    Request, TIMEFRAME_TOKENS, UNLESS_FIELDS,
};
pub use error::{ErrorKind, ScriptError};
pub use joseph_backtest as backtest;
pub use joseph_backtest::{
    CloseAllArgs, CloseArgs, Command, Direction, EntryArgs, ExitArgs, LossLimit, OcaType, RiskRule,
};
pub use joseph_indicators as indicators;
pub use joseph_indicators::PriceSource;
pub use serde_json;
pub use wire::{Bar, PlotDisplay, PlotStyle, Severity, Visual};

use serde::{Deserialize, Serialize};
use std::fmt;

/// Version of the host-guest ABI: export names, pointer packing and the
/// JSON documents in [`wire`]. A change that old hosts or guests cannot read
/// increments it.
pub const ABI_VERSION: u32 = 1;

/// Version of this SDK, recorded in every module's manifest.
pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The four executable script roles.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Closed-bar visual calculations without trading authority.
    Indicator,
    /// Conditions that publish alert events.
    Alert,
    /// Visual studies with a simulated account and order intents.
    Strategy,
    /// Per-instrument market-universe decisions.
    Filter,
}

impl Role {
    /// Every role, in catalog order.
    pub const ALL: [Self; 4] = [Self::Indicator, Self::Strategy, Self::Filter, Self::Alert];

    /// Returns the stable lowercase name used in jobs and catalogs.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Indicator => "indicator",
            Self::Alert => "alert",
            Self::Strategy => "strategy",
            Self::Filter => "filter",
        }
    }
}

impl fmt::Display for Role {
    /// Writes the role's lowercase name to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A filter's answer for one instrument.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Include the instrument.
    Match,
    /// Exclude the instrument.
    NoMatch,
    /// Missing or stale data keeps the filter from deciding; the scanner
    /// reports the reason and never counts it as a match. Python filters
    /// raise `joseph_script.Unavailable` instead.
    Unavailable(String),
}

impl Decision {
    /// Returns an [`Decision::Unavailable`] carrying `reason`.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable(reason.into())
    }
}

impl From<bool> for Decision {
    /// Returns [`Decision::Match`] when `matched` and
    /// [`Decision::NoMatch`] otherwise.
    fn from(matched: bool) -> Self {
        if matched { Self::Match } else { Self::NoMatch }
    }
}

/// Declarations and set-up shared by every role.
///
/// A fresh [`Default`] instance runs each job, like Python's fresh class
/// instance per run.
pub trait Script: Default {
    /// Returns what the script declares about itself without running.
    fn declaration() -> Declaration;

    /// Prepares state from the resolved `inputs` before the first bar; the
    /// default does nothing.
    fn start(&mut self, inputs: &Inputs) -> Result<(), ScriptError> {
        let _ = inputs;
        Ok(())
    }
}

/// A closed-bar visual calculation without trading authority.
pub trait Indicator: Script {
    /// Calculates and plots outputs after another bar of `ctx` has closed.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError>;
}

/// An alert condition evaluated on closed bars.
///
/// Events go through the host's durable notification outbox, which applies
/// rate limits, de-duplication and quiet hours; never to trading.
pub trait Alert: Script {
    /// Evaluates conditions on the newly closed bar of `ctx` and publishes
    /// matching events with [`Context::alert`].
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError>;
}

/// A visual study with an isolated simulated account: the TradingView-style
/// broker emulator of `joseph-backtest`, the one Pine strategies run on.
///
/// Orders fill on following bars; strategies cannot place broker orders.
/// Account, deployment, consent and risk gates stay authoritative.
pub trait Strategy: Script {
    /// Calculates plots and places orders through `ctx` (see
    /// [`StrategyContext::strategy`]) after another bar has closed.
    fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError>;
}

/// A per-instrument market-universe filter.
///
/// The scanner batches instruments; each job decides one instrument.
pub trait Filter: Script {
    /// Replays one closed bar of `ctx` when the scan requests history; the
    /// default does nothing.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let _ = ctx;
        Ok(())
    }

    /// Decides the instrument of `ctx` after its history has been replayed.
    /// Return [`Decision::Unavailable`] for missing data instead of guessing.
    fn matches(&mut self, ctx: &Context) -> Result<Decision, ScriptError>;
}

/// Exports one role implementation as the module's guest ABI.
///
/// Use exactly once per guest crate, naming the role and the type:
/// `export_script!(indicator: MyIndicator);` (or `alert:`, `strategy:`,
/// `filter:`). On `wasm32` it generates these exports, which the host
/// requires:
///
/// | Export | Signature | Purpose |
/// | --- | --- | --- |
/// | `joseph_abi_version` | `() -> i32` | [`ABI_VERSION`] |
/// | `joseph_alloc` | `(len: i32) -> i32` | buffer for the job document |
/// | `joseph_describe` | `() -> i64` | packed location of the [`wire::Manifest`] JSON |
/// | `joseph_run` | `(ptr: i32, len: i32) -> i64` | runs the [`wire::GuestInput`] job, returns the [`wire::GuestOutput`] location |
/// | `joseph_panic_message` | `() -> i64` | location of the last panic message |
///
/// Locations pack the pointer in the high and the length in the low 32 bits.
/// On other targets it only checks that the type implements the role.
#[macro_export]
macro_rules! export_script {
    (indicator: $script:ty) => {
        $crate::export_script!(@entry $crate::runtime::IndicatorEntry<$script>);
    };
    (alert: $script:ty) => {
        $crate::export_script!(@entry $crate::runtime::AlertEntry<$script>);
    };
    (strategy: $script:ty) => {
        $crate::export_script!(@entry $crate::runtime::StrategyEntry<$script>);
    };
    (filter: $script:ty) => {
        $crate::export_script!(@entry $crate::runtime::FilterEntry<$script>);
    };
    (@entry $entry:ty) => {
        /// The exported role entrypoint of this guest.
        #[allow(dead_code)]
        type JosephScriptEntry = $entry;

        const _: () = {
            /// Fails to compile unless the exported type implements its role.
            #[allow(dead_code)]
            fn implements_role()
            where
                JosephScriptEntry: $crate::runtime::Entrypoint,
            {
            }
        };

        /// Returns the guest ABI version.
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn joseph_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        /// Returns a buffer of `length` bytes for the job document.
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn joseph_alloc(length: u32) -> u32 {
            $crate::abi::alloc(length)
        }

        /// Returns the packed location of the manifest JSON.
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn joseph_describe() -> u64 {
            $crate::abi::describe::<JosephScriptEntry>()
        }

        /// Runs the job at `pointer` of `length` bytes.
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn joseph_run(pointer: u32, length: u32) -> u64 {
            $crate::abi::run::<JosephScriptEntry>(pointer, length)
        }

        /// Returns the packed location of the last panic message.
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn joseph_panic_message() -> u64 {
            $crate::abi::panic_message()
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks role names, their wire spelling and decisions from booleans.
    #[test]
    fn roles_and_decisions_have_stable_names() {
        for role in Role::ALL {
            let json = serde_json::to_string(&role).expect("serializes");
            assert_eq!(json, format!("\"{}\"", role.name()));
            assert_eq!(role.to_string(), role.name());
        }
        assert_eq!(Decision::from(true), Decision::Match);
        assert_eq!(Decision::from(false), Decision::NoMatch);
        assert_eq!(
            Decision::unavailable("x"),
            Decision::Unavailable("x".into())
        );
    }
}
