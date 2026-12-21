// SPDX-License-Identifier: MIT
//! Public venue candle adapters for the read-only market port.
//!
//! Each venue module converts its REST history and live updates to Joseph v1
//! candles. `http`, `ws` and `normalize` hold the bounded transports, exact
//! decimal parsing and paging shared by the adapters; `credentials` reads
//! provider keys for the equity and rate sources. `yahoo` is the opt-in,
//! keyless and delayed US and NSE stock source and overview boards.

pub mod alpaca;
mod alpaca_minutes;
mod alpaca_stream;
mod alpaca_trades;
pub mod binance;
pub mod binance_book;
pub mod binance_ticker;
mod binance_trades;
pub mod binance_vision;
pub mod bitget;
pub mod bitget_archive;
pub mod bitget_book;
pub mod bitget_ticker;
mod bitget_trades;
pub mod bybit;
pub mod bybit_book;
pub mod bybit_ticker;
mod classification;
pub mod coinbase;
pub mod coinbase_book;
pub mod coinbase_ticker;
pub mod credentials;
pub mod day_archive;
mod depth;
pub mod deriv;
pub mod deriv_ticker;
pub mod fred;
pub mod fugle;
mod http;
pub mod hyperliquid;
pub mod hyperliquid_ticker;
mod hyperliquid_trades;
pub mod kraken;
pub mod kraken_book;
pub mod kraken_ticker;
pub mod lighter;
pub mod lighter_archive;
pub mod lighter_book;
pub mod lighter_ticker;
mod lighter_trades;
pub mod listings;
pub mod mexc;
pub mod mexc_book;
pub mod mexc_ticker;
mod mexc_trades;
pub mod mis;
pub mod mis_bars;
mod normalize;
pub mod okx;
pub mod okx_book;
pub mod okx_ticker;
pub mod overview;
#[cfg(test)]
mod snapshot_fixtures;
pub mod tpex;
mod trade_paging;
pub mod treasury;
pub mod twse;
pub mod upstox;
mod us_trade_bars;
mod ws;
pub mod yahoo;

pub use binance::{Binance, BinanceEndpoints};
pub use binance_book::{BinanceBook, BinanceBookEndpoints};
pub use bitget::{Bitget, BitgetEndpoints};
pub use bybit::{Bybit, BybitEndpoints};
pub use bybit_book::BybitBook;
pub use coinbase::{Coinbase, CoinbaseEndpoints};
pub use deriv::{Deriv, DerivEndpoints};
pub use hyperliquid::{Hyperliquid, HyperliquidEndpoints};
pub use kraken::{Kraken, KrakenEndpoints};
pub use lighter::{Lighter, LighterEndpoints};
pub use mexc::{Mexc, MexcEndpoints};
pub(crate) use normalize::exact_decimal;
pub use okx::{Okx, OkxEndpoints};
pub use okx_book::{OkxBook, OkxBookEndpoints};
