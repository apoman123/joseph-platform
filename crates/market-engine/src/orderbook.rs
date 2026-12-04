// SPDX-License-Identifier: AGPL-3.0-only
//! v1 `/v1/market/orderbook` snapshots and `orderbook` stream channels.

use crate::{ApiError, App};
use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
};
use joseph_contracts::{Instrument, OrderBook};
use joseph_market_core::{Market, MarketError, OrderBooks};
use serde::Deserialize;

/// Levels per side when the query omits `depth`, as in the Python service.
const DEFAULT_DEPTH: usize = 50;

/// HTTP parameters of the v1 order-book query.
#[derive(Deserialize)]
pub(crate) struct OrderBookQuery {
    /// Canonical `{venue}:{market_type}:{venue_market_id}` instrument ID.
    instrument_id: Instrument,
    /// Optional levels per side from 1 to 1000. Defaults to 50.
    depth: Option<usize>,
}

/// Returns the order-book use cases of `market`, or InvalidRequest when the
/// server runs without a book port.
pub(crate) fn books_of(market: &Market) -> Result<&OrderBooks, MarketError> {
    market.books().ok_or(MarketError::InvalidRequest(
        "order books are not served by this Rust server",
    ))
}

/// Returns the v1 order book of the queried instrument, from its live book
/// when one is running and fresh, otherwise from a venue REST snapshot.
pub(crate) async fn orderbook(
    State(app): State<App>,
    query: Result<Query<OrderBookQuery>, QueryRejection>,
) -> Result<Json<OrderBook>, ApiError> {
    let Query(query) =
        query.map_err(|_| MarketError::InvalidRequest("invalid order book query"))?;
    let depth = query.depth.unwrap_or(DEFAULT_DEPTH);
    Ok(Json(
        books_of(&app.v1.market)?
            .snapshot(query.instrument_id, depth)
            .await?,
    ))
}
