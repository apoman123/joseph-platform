// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Cathay Securities (TWSE, TPEx): fail-closed until its SDK arrives (port
//! of `adapters/brokers/cathay.py`).
//!
//! Cathay Securities publishes no developer API; an SDK/spec is available
//! only through a Cathay representative. Until one is integrated this entry
//! declares Cathay's role (TWSE and TPEx, cash account, TWD) and refuses
//! every call before anything is sent: [`build`] returns a
//! [`FailClosedBrokerAdapter`], which has no client and no network access,
//! whatever the deployment's LIVE flags say.

use crate::base::FailClosedBrokerAdapter;
use crate::capabilities;

/// Returns the Cathay adapter: fail-closed, refusing every call with
/// [`capabilities::CATHAY_AWAITING_SDK`] as the reason.
pub fn build() -> FailClosedBrokerAdapter {
    FailClosedBrokerAdapter::new(capabilities::cathay(), capabilities::CATHAY_AWAITING_SDK)
}
