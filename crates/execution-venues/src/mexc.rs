// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Placeholder of the Mexc adapter (being ported).

use std::sync::Arc;

use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};
use rust_decimal::Decimal;

use crate::catalog;
use crate::errors;
use crate::live::{SessionBase, VenueContext, VenueDeps, VenueProtocol, VenueSession};
use crate::ws::StreamDriver;

/// Placeholder session.
#[derive(Debug)]
pub struct MexcSession {
    /// Shared session part.
    base: SessionBase,
}

impl VenueSession for MexcSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

/// Placeholder protocol.
#[derive(Debug)]
pub struct Mexc {
    /// Adapter context.
    ctx: VenueContext,
}

impl Mexc {
    /// Returns the protocol over `deps`.
    pub fn new(deps: VenueDeps) -> Self {
        let documented = catalog::documented("mexc").unwrap_or_else(|| unreachable!("documented"));
        Self {
            ctx: VenueContext::new(documented, deps),
        }
    }
}

/// Returns the placeholder refusal.
fn todo<T>() -> PortResult<T> {
    Err(errors::unavailable("not ported"))
}

impl VenueProtocol for Mexc {
    type Session = MexcSession;
    const REQUIRED_FIELDS: &'static [&'static str] = &["api_key", "api_secret"];
    const SANDBOX_NAME: Option<&'static str> = None;

    /// Returns the context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds a session.
    fn new_session(&self, base: SessionBase) -> MexcSession {
        MexcSession { base }
    }

    /// Refuses.
    async fn probe_health(&self, _sandbox: bool) -> PortResult<()> {
        todo()
    }

    /// Refuses.
    async fn probe_permissions(&self, _session: &MexcSession) -> PortResult<Vec<String>> {
        todo()
    }

    /// Refuses.
    async fn snapshot(&self, _session: &MexcSession) -> PortResult<VenueAccountSnapshot> {
        todo()
    }

    /// Refuses.
    async fn open_orders(&self, _session: &MexcSession) -> PortResult<Vec<VenueOrderState>> {
        todo()
    }

    /// Refuses.
    async fn positions(&self, _session: &MexcSession) -> PortResult<Vec<VenuePosition>> {
        todo()
    }

    /// Refuses.
    async fn fills(&self, _session: &MexcSession, _since_ms: i64) -> PortResult<Vec<VenueFill>> {
        todo()
    }

    /// Refuses.
    async fn submit(
        &self,
        _session: &MexcSession,
        _request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        todo()
    }

    /// Refuses.
    async fn cancel(&self, _session: &MexcSession, _cid: &str) -> PortResult<VenueOrderState> {
        todo()
    }

    /// Refuses.
    async fn amend(
        &self,
        _session: &MexcSession,
        _cid: &str,
        _limit_price: Option<Decimal>,
        _trigger_price: Option<Decimal>,
        _quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        todo()
    }

    /// Refuses.
    async fn query(
        &self,
        _session: &MexcSession,
        _cid: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        todo()
    }

    /// Unsupported.
    fn stream_driver(_protocol: Arc<Self>, _session: Arc<MexcSession>) -> Arc<dyn StreamDriver> {
        unreachable!("not ported")
    }
}
