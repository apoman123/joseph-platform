// SPDX-License-Identifier: AGPL-3.0-only
//! Public venue candle adapters for the read-only market port.
//!
//! Each venue module converts its REST history and live updates to Joseph v1
//! candles. `http`, `ws` and `normalize` hold the bounded transports, exact
//! decimal parsing and paging shared by the adapters.

pub mod binance;
pub mod bitget;
pub mod bybit;
pub mod coinbase;
pub mod deriv;
mod http;
pub mod kraken;
pub mod lighter;
pub mod mexc;
mod normalize;
pub mod okx;
pub mod overview;
pub mod upstox;
mod ws;

pub use binance::{Binance, BinanceEndpoints};
pub use bitget::{Bitget, BitgetEndpoints};
pub use bybit::{Bybit, BybitEndpoints};
pub use coinbase::{Coinbase, CoinbaseEndpoints};
pub use deriv::{Deriv, DerivEndpoints};
pub use kraken::{Kraken, KrakenEndpoints};
pub use lighter::{Lighter, LighterEndpoints};
pub use mexc::{Mexc, MexcEndpoints};
pub(crate) use normalize::exact_decimal;
pub use okx::{Okx, OkxEndpoints};
