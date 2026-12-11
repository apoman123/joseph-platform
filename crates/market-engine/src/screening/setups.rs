// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Saved screener setups of each tenant's users, a port of the Python
//! Market service's `joseph/screening/setups.py` over the
//! `screener_setups` table (Market migration 6).
//!
//! Every change raises a setup's `revision` by one and is stored only on
//! the revision read, so two writers never silently overwrite each other.

use super::{
    Screener,
    models::{MAX_SETUPS, ScreenerSetup, ScreenerSetupInput, check_setup},
};
use crate::api::{auth::Principal, error::V1Error};
use joseph_market_store::{ScreenerSetupRow, ScreenerSetupStore};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Draws a new setup ID: `ss_` and 16 random lowercase hex digits.
pub fn new_setup_id() -> String {
    let mut bytes = [0u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes.iter().fold(String::from("ss_"), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Returns the 404 for a setup the caller does not have.
fn unknown(setup_id: &str) -> V1Error {
    V1Error::not_found(format!("unknown screener setup {setup_id}"))
}

/// Maps a store failure to the v1 500 response.
fn store_error(err: impl std::fmt::Display) -> V1Error {
    eprintln!("screener setup store failed: {err}");
    V1Error::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Decodes a stored body.
fn decode(body: &str) -> Result<ScreenerSetup, V1Error> {
    serde_json::from_str(body).map_err(store_error)
}

/// Builds the stored row of `setup` owned by `principal`.
fn row(principal: &Principal, setup: &ScreenerSetup) -> Result<ScreenerSetupRow, V1Error> {
    Ok(ScreenerSetupRow {
        tenant_id: principal.tenant_id.clone(),
        user_id: principal.user_id.clone(),
        setup_id: setup.setup_id.clone(),
        revision: setup.revision,
        created_at_ms: setup.created_at_ms,
        updated_at_ms: setup.updated_at_ms,
        body: serde_json::to_string(setup).map_err(store_error)?,
    })
}

impl Screener {
    /// Returns the contract `ScreenerSetupList` of `principal`, oldest
    /// first.
    pub async fn list_setups(&self, principal: &Principal) -> Result<Value, V1Error> {
        let bodies = self
            .store
            .setups(&principal.tenant_id, &principal.user_id)
            .await
            .map_err(store_error)?;
        let found = bodies
            .iter()
            .map(|body| decode(body))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"setups": found}))
    }

    /// Returns setup `setup_id` of `principal`, or a 404.
    pub async fn setup(
        &self,
        principal: &Principal,
        setup_id: &str,
    ) -> Result<ScreenerSetup, V1Error> {
        let body = self
            .store
            .setup(&principal.tenant_id, &principal.user_id, setup_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(setup_id))?;
        decode(&body)
    }

    /// Saves a new setup of `principal` from `request` (its revision is
    /// ignored); 409 when the user already keeps the most setups.
    pub async fn create_setup(
        &self,
        principal: &Principal,
        request: &ScreenerSetupInput,
    ) -> Result<ScreenerSetup, V1Error> {
        let name = check_setup(request)?;
        let now = self.now_ms();
        let setup = ScreenerSetup {
            setup_id: (self.new_setup_id)(),
            name,
            screen: request.screen.clone(),
            view: request.view.clone(),
            revision: 1,
            created_at_ms: now,
            updated_at_ms: now,
        };
        if !self
            .store
            .insert_setup(&row(principal, &setup)?, MAX_SETUPS)
            .await
            .map_err(store_error)?
        {
            return Err(V1Error::conflict(format!(
                "a user keeps at most {MAX_SETUPS} screener setups"
            )));
        }
        Ok(setup)
    }

    /// Replaces setup `setup_id` of `principal` with `request`; 409 when
    /// `revision` is not the stored one or the setup changed meanwhile.
    pub async fn replace_setup(
        &self,
        principal: &Principal,
        setup_id: &str,
        request: &ScreenerSetupInput,
    ) -> Result<ScreenerSetup, V1Error> {
        let current = self.setup(principal, setup_id).await?;
        if let Some(revision) = request.revision
            && revision != current.revision
        {
            return Err(V1Error::conflict(format!(
                "screener setup {setup_id} is at revision {}, not {revision}",
                current.revision
            )));
        }
        let name = check_setup(request)?;
        let changed = ScreenerSetup {
            name,
            screen: request.screen.clone(),
            view: request.view.clone(),
            revision: current.revision + 1,
            updated_at_ms: self.now_ms(),
            ..current.clone()
        };
        if !self
            .store
            .update_setup(&row(principal, &changed)?, current.revision)
            .await
            .map_err(store_error)?
        {
            self.setup(principal, setup_id).await?;
            return Err(V1Error::conflict(format!(
                "screener setup {setup_id} changed meanwhile; reload it"
            )));
        }
        Ok(changed)
    }

    /// Deletes setup `setup_id` of `principal`, or answers 404.
    pub async fn delete_setup(&self, principal: &Principal, setup_id: &str) -> Result<(), V1Error> {
        if !self
            .store
            .delete_setup(&principal.tenant_id, &principal.user_id, setup_id)
            .await
            .map_err(store_error)?
        {
            return Err(unknown(setup_id));
        }
        Ok(())
    }
}

/// Tests the setup IDs.
#[cfg(test)]
mod tests {
    use super::*;

    /// Draws `ss_` and 16 hexadecimal digits.
    #[test]
    fn draws_setup_ids() {
        let id = new_setup_id();
        assert_eq!(id.len(), 19);
        assert!(id.starts_with("ss_"));
        assert!(id[3..].bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}
