// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `GET /v1/venues`: the contract `VenueStatusList`, each venue's
//! capabilities and feed health, as the Python service lists them.
//!
//! Venues report through a [`VenueStatusPort`]: the DEMO venue, and every
//! enabled keyless crypto venue through [`crate::venue_status::LiveVenue`]
//! with its observed feed health. Exchange and rate venues are not listed
//! yet.

use super::V1;
use axum::{Json, extract::State};
use joseph_contracts::Venue;
use serde_json::{Value, json};
use std::sync::Arc;

/// A venue's capabilities and observed feed health.
pub trait VenueStatusPort: Send + Sync {
    /// Returns the venue.
    fn venue(&self) -> Venue;

    /// Returns the contract `VenueCapabilities`.
    fn capabilities(&self) -> Value;

    /// Returns the contract `FeedHealth` at `now_ms`.
    fn health(&self, now_ms: u64) -> Value;
}

/// Returns the contract `VenueStatusList` of the reporting venues in
/// configuration order.
pub async fn list(State(v1): State<Arc<V1>>) -> Json<Value> {
    let now = v1.clock.now_ms();
    let venues: Vec<Value> = v1
        .venue_status
        .iter()
        .map(|port| json!({"capabilities": port.capabilities(), "health": port.health(now)}))
        .collect();
    Json(json!({"venues": venues, "as_of_ms": now}))
}

/// Returns the health state of each reporting venue, keyed by venue, for
/// `/health`.
pub fn states(v1: &V1) -> serde_json::Map<String, Value> {
    let now = v1.clock.now_ms();
    v1.venue_status
        .iter()
        .map(|port| {
            (
                port.venue().as_str().to_owned(),
                port.health(now)["state"].clone(),
            )
        })
        .collect()
}
