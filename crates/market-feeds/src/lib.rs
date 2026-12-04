// SPDX-License-Identifier: AGPL-3.0-only
//! Public venue candle adapters for the read-only market port.
//!
//! Each venue module converts its REST history and live updates to Joseph v1
//! candles. `http`, `ws` and `normalize` hold the bounded transports, exact
//! decimal parsing and paging shared by the adapters; `credentials` reads
//! provider keys for the equity and rate sources.

pub mod alpaca;
pub mod binance;
pub mod bybit;
pub mod coinbase;
pub mod credentials;
pub mod fred;
pub mod fugle;
mod http;
pub mod kraken;
mod normalize;
pub mod okx;
pub mod overview;
pub mod tpex;
pub mod treasury;
pub mod twse;
pub mod upstox;
mod ws;

pub use binance::{Binance, BinanceEndpoints};
pub use bybit::{Bybit, BybitEndpoints};
pub use coinbase::{Coinbase, CoinbaseEndpoints};
pub use kraken::{Kraken, KrakenEndpoints};
pub(crate) use normalize::exact_decimal;
pub use okx::{Okx, OkxEndpoints};
