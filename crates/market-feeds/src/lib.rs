// SPDX-License-Identifier: AGPL-3.0-only
//! Public venue candle adapters for the read-only market port.
//!
//! Each venue module converts its REST history and live updates to Joseph v1
//! candles. `http`, `ws` and `normalize` hold the bounded transports, exact
//! decimal parsing and paging shared by the adapters.

pub mod binance;
pub mod binance_book;
pub mod bybit;
pub mod bybit_book;
pub mod coinbase;
mod depth;
mod http;
pub mod hyperliquid;
pub mod kraken;
mod normalize;
pub mod okx;
pub mod overview;
pub mod upstox;
mod ws;

pub use binance::{Binance, BinanceEndpoints};
pub use binance_book::{BinanceBook, BinanceBookEndpoints};
pub use bybit::{Bybit, BybitEndpoints};
pub use bybit_book::BybitBook;
pub use coinbase::{Coinbase, CoinbaseEndpoints};
pub use hyperliquid::{Hyperliquid, HyperliquidEndpoints};
pub use kraken::{Kraken, KrakenEndpoints};
pub(crate) use normalize::exact_decimal;
pub use okx::{Okx, OkxEndpoints};
