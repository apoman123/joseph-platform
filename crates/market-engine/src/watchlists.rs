// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Named watchlists of each tenant's users, a port of the Python Market
//! service's `joseph/watchlists/models.py` and `service.py` with the same
//! rules, order of checks, messages and stored rows.
//!
//! A list holds 1 to 50 sections; only the first may be untitled. Each
//! instrument appears at most once per list (1000 at most), and a user
//! keeps at most 50 lists. Every change raises the list's `revision` by
//! one and is stored only on the revision read
//! (docs/WATCHLISTS_AND_SEARCH.md).

use crate::api::{auth::Principal, error::V1Error};
use joseph_market_core::Clock;
use joseph_market_store::{WatchlistRow, WatchlistStore};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt::Write as _, sync::Arc};

/// Longest list name or section title, in characters.
pub const MAX_NAME: usize = 64;
/// Most sections of one list.
pub const MAX_SECTIONS: usize = 50;
/// Most instruments of one list.
pub const MAX_INSTRUMENTS: usize = 1000;
/// Most lists of one user.
pub const MAX_WATCHLISTS: i64 = 50;
/// How a refusal describes the instrument IDs it expects.
const INSTRUMENT_EXAMPLE: &str = "an instrument id such as binance:perp:BTCUSDT";

/// A section to save (`WatchlistSectionInput`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SectionInput {
    /// Section ID, or None to have one assigned.
    #[serde(default)]
    pub section_id: Option<String>,
    /// Heading; empty only for the first section.
    #[serde(default)]
    pub title: String,
    /// Whether the Terminal shows it folded.
    #[serde(default)]
    pub collapsed: bool,
    /// Instruments in order.
    #[serde(default)]
    pub instrument_ids: Vec<String>,
}

/// Body of `POST /v1/watchlists` and `PUT /v1/watchlists/{id}`
/// (`WatchlistInput`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WatchlistInput {
    /// List name.
    pub name: String,
    /// Sections, or None to keep (or, for a new list, create one empty
    /// untitled) section.
    #[serde(default)]
    pub sections: Option<Vec<SectionInput>>,
    /// On `PUT`, the revision the change was made from.
    #[serde(default)]
    pub revision: Option<i64>,
}

/// Body of `POST /v1/watchlists/{id}/items` (`WatchlistItemInput`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ItemInput {
    /// Instrument to append.
    pub instrument_id: String,
    /// Section to append to, or None for the last one.
    #[serde(default)]
    pub section_id: Option<String>,
}

/// A saved section (`WatchlistSection`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Section {
    /// Section ID.
    pub section_id: String,
    /// Heading; empty for an untitled first section.
    pub title: String,
    /// Whether the Terminal shows it folded.
    pub collapsed: bool,
    /// Instruments in order.
    pub instrument_ids: Vec<String>,
}

/// A saved watchlist (`Watchlist`), serialized in the Python field order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Watchlist {
    /// `wl_` and 16 hexadecimal digits.
    pub watchlist_id: String,
    /// List name.
    pub name: String,
    /// Sections in order.
    pub sections: Vec<Section>,
    /// Grows by one on every change.
    pub revision: i64,
    /// Creation time.
    pub created_at_ms: i64,
    /// Time of the last change.
    pub updated_at_ms: i64,
}

impl Watchlist {
    /// Returns the instruments of every section in order.
    pub fn instrument_ids(&self) -> impl Iterator<Item = &String> {
        self.sections
            .iter()
            .flat_map(|section| section.instrument_ids.iter())
    }
}

/// Returns whether `text` is a canonical instrument ID (the contract
/// `InstrumentId` pattern of the Python models).
pub fn valid_instrument_id(text: &str) -> bool {
    crate::scripts::models::valid_instrument_id(text)
}

/// Returns whether `text` is 1 to 32 ASCII letters, digits, `_` or `-`.
pub fn valid_section_id(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Strips `name` and checks its length; returns the stripped name.
pub fn normalize_name(name: &str) -> Result<String, V1Error> {
    let name = name.trim();
    if !(1..=MAX_NAME).contains(&name.chars().count()) {
        return Err(V1Error::validation(format!(
            "name must have 1 to {MAX_NAME} characters"
        )));
    }
    Ok(name.to_owned())
}

/// Checks `sections` in the Python order and assigns each missing section
/// ID `s<n>` with the smallest unused `n`; titles are stripped.
pub fn normalize_sections(sections: &[SectionInput]) -> Result<Vec<Section>, V1Error> {
    if !(1..=MAX_SECTIONS).contains(&sections.len()) {
        return Err(V1Error::validation(format!(
            "a watchlist has 1 to {MAX_SECTIONS} sections"
        )));
    }
    let mut used: HashSet<&str> = HashSet::new();
    let mut listed: HashSet<&str> = HashSet::new();
    for (i, section) in sections.iter().enumerate() {
        if let Some(section_id) = &section.section_id {
            if !valid_section_id(section_id) {
                return Err(V1Error::validation(format!(
                    "sections[{i}].section_id must be 1 to 32 letters, digits, _ or -"
                )));
            }
            if !used.insert(section_id) {
                return Err(V1Error::validation(format!(
                    "section id {section_id} is used twice"
                )));
            }
        }
        let title = section.title.trim();
        if title.chars().count() > MAX_NAME {
            return Err(V1Error::validation(format!(
                "sections[{i}].title must have at most {MAX_NAME} characters"
            )));
        }
        if i > 0 && title.is_empty() {
            return Err(V1Error::validation(format!(
                "sections[{i}].title is empty; only the first section may be untitled"
            )));
        }
        for (j, item) in section.instrument_ids.iter().enumerate() {
            if !valid_instrument_id(item) {
                return Err(V1Error::validation(format!(
                    "sections[{i}].instrument_ids[{j}] is not {INSTRUMENT_EXAMPLE}"
                )));
            }
            if !listed.insert(item) {
                return Err(V1Error::validation(format!("{item} is listed twice")));
            }
        }
    }
    if listed.len() > MAX_INSTRUMENTS {
        return Err(V1Error::validation(format!(
            "a watchlist holds at most {MAX_INSTRUMENTS} instruments"
        )));
    }
    let mut taken: HashSet<String> = used.into_iter().map(str::to_owned).collect();
    let mut number = 1;
    Ok(sections
        .iter()
        .map(|section| {
            let section_id = section.section_id.clone().unwrap_or_else(|| {
                while taken.contains(&format!("s{number}")) {
                    number += 1;
                }
                let assigned = format!("s{number}");
                taken.insert(assigned.clone());
                assigned
            });
            Section {
                section_id,
                title: section.title.trim().to_owned(),
                collapsed: section.collapsed,
                instrument_ids: section.instrument_ids.clone(),
            }
        })
        .collect())
}

/// Draws a new watchlist ID: `wl_` and 16 random lowercase hex digits.
pub fn new_watchlist_id() -> String {
    let mut bytes = [0u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes.iter().fold(String::from("wl_"), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Generator of watchlist IDs (tests pin it).
pub type IdSource = Arc<dyn Fn() -> String + Send + Sync>;

/// The watchlist application: the store, the clock and the ID source.
pub struct Watchlists {
    /// Saved rows.
    store: Arc<dyn WatchlistStore>,
    /// Service clock.
    clock: Arc<dyn Clock>,
    /// Watchlist ID generator.
    new_id: IdSource,
}

/// Returns the 404 for a list the caller does not have.
fn unknown(watchlist_id: &str) -> V1Error {
    V1Error::not_found(format!("unknown watchlist {watchlist_id}"))
}

/// Maps a store failure to the v1 500 response.
fn store_error(err: joseph_market_store::StoreError) -> V1Error {
    eprintln!("watchlist store failed: {err}");
    V1Error::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Decodes a stored body.
fn decode(body: &str) -> Result<Watchlist, V1Error> {
    serde_json::from_str(body).map_err(|err| {
        eprintln!("corrupt watchlist row: {err}");
        V1Error::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

impl Watchlists {
    /// Creates the application over `store`, timed by `clock`, with random
    /// IDs.
    pub fn new(store: Arc<dyn WatchlistStore>, clock: Arc<dyn Clock>) -> Self {
        Self::with_ids(store, clock, Arc::new(new_watchlist_id))
    }

    /// Creates the application with the ID generator `new_id`.
    pub fn with_ids(
        store: Arc<dyn WatchlistStore>,
        clock: Arc<dyn Clock>,
        new_id: IdSource,
    ) -> Self {
        Self {
            store,
            clock,
            new_id,
        }
    }

    /// Returns the clock time in milliseconds.
    fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    /// Returns the contract `WatchlistList` of `principal`, oldest first.
    pub async fn list(&self, principal: &Principal) -> Result<serde_json::Value, V1Error> {
        let bodies = self
            .store
            .watchlists(&principal.tenant_id, &principal.user_id)
            .await
            .map_err(store_error)?;
        let found = bodies
            .iter()
            .map(|body| decode(body))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({"watchlists": found, "as_of_ms": self.now_ms()}))
    }

    /// Returns list `watchlist_id` of `principal`, or a 404.
    pub async fn get(
        &self,
        principal: &Principal,
        watchlist_id: &str,
    ) -> Result<Watchlist, V1Error> {
        let body = self
            .store
            .watchlist(&principal.tenant_id, &principal.user_id, watchlist_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(watchlist_id))?;
        decode(&body)
    }

    /// Creates a list for `principal` from `request` (its revision is
    /// ignored); 409 when the user already keeps the most lists.
    pub async fn create(
        &self,
        principal: &Principal,
        request: &WatchlistInput,
    ) -> Result<Watchlist, V1Error> {
        let name = normalize_name(&request.name)?;
        let sections = match &request.sections {
            Some(sections) => normalize_sections(sections)?,
            None => normalize_sections(&[SectionInput::default()])?,
        };
        let now = self.now_ms();
        let watchlist = Watchlist {
            watchlist_id: (self.new_id)(),
            name,
            sections,
            revision: 1,
            created_at_ms: now,
            updated_at_ms: now,
        };
        let row = self.row(principal, &watchlist)?;
        if !self
            .store
            .insert_watchlist(&row, MAX_WATCHLISTS)
            .await
            .map_err(store_error)?
        {
            return Err(V1Error::conflict(format!(
                "a user keeps at most {MAX_WATCHLISTS} watchlists"
            )));
        }
        Ok(watchlist)
    }

    /// Builds the stored row of `watchlist` owned by `principal`.
    fn row(&self, principal: &Principal, watchlist: &Watchlist) -> Result<WatchlistRow, V1Error> {
        Ok(WatchlistRow {
            tenant_id: principal.tenant_id.clone(),
            user_id: principal.user_id.clone(),
            watchlist_id: watchlist.watchlist_id.clone(),
            revision: watchlist.revision,
            created_at_ms: watchlist.created_at_ms,
            updated_at_ms: watchlist.updated_at_ms,
            body: serde_json::to_string(watchlist).map_err(|err| {
                eprintln!("watchlist encoding failed: {err}");
                unknown(&watchlist.watchlist_id)
            })?,
        })
    }

    /// Stores `previous` with `name` and `sections` at the next revision;
    /// 409 when it changed meanwhile and 404 when it was deleted.
    async fn store(
        &self,
        principal: &Principal,
        previous: &Watchlist,
        name: String,
        sections: Vec<Section>,
    ) -> Result<Watchlist, V1Error> {
        let changed = Watchlist {
            name,
            sections,
            revision: previous.revision + 1,
            updated_at_ms: self.now_ms(),
            ..previous.clone()
        };
        let row = self.row(principal, &changed)?;
        if !self
            .store
            .update_watchlist(&row, previous.revision)
            .await
            .map_err(store_error)?
        {
            self.get(principal, &previous.watchlist_id).await?;
            return Err(V1Error::conflict(format!(
                "watchlist {} changed meanwhile; reload it",
                previous.watchlist_id
            )));
        }
        Ok(changed)
    }

    /// Renames list `watchlist_id` or replaces its sections; a stale
    /// `revision` answers 409 before the body is checked.
    pub async fn replace(
        &self,
        principal: &Principal,
        watchlist_id: &str,
        request: &WatchlistInput,
    ) -> Result<Watchlist, V1Error> {
        let current = self.get(principal, watchlist_id).await?;
        if let Some(revision) = request.revision
            && revision != current.revision
        {
            return Err(V1Error::conflict(format!(
                "watchlist {watchlist_id} is at revision {}, not {revision}",
                current.revision
            )));
        }
        let name = normalize_name(&request.name)?;
        let sections = match &request.sections {
            Some(sections) => normalize_sections(sections)?,
            None => current.sections.clone(),
        };
        self.store(principal, &current, name, sections).await
    }

    /// Deletes list `watchlist_id`; 404 when the caller has no such list.
    pub async fn delete(&self, principal: &Principal, watchlist_id: &str) -> Result<(), V1Error> {
        if self
            .store
            .delete_watchlist(&principal.tenant_id, &principal.user_id, watchlist_id)
            .await
            .map_err(store_error)?
        {
            Ok(())
        } else {
            Err(unknown(watchlist_id))
        }
    }

    /// Appends `request.instrument_id` to its section (default the last);
    /// a held instrument changes nothing.
    pub async fn add_item(
        &self,
        principal: &Principal,
        watchlist_id: &str,
        request: &ItemInput,
    ) -> Result<Watchlist, V1Error> {
        if !valid_instrument_id(&request.instrument_id) {
            return Err(V1Error::validation(format!(
                "instrument_id is not {INSTRUMENT_EXAMPLE}"
            )));
        }
        let current = self.get(principal, watchlist_id).await?;
        let mut sections = current.sections.clone();
        let target = match &request.section_id {
            Some(section_id) => sections
                .iter()
                .position(|section| &section.section_id == section_id)
                .ok_or_else(|| {
                    V1Error::not_found(format!(
                        "watchlist {watchlist_id} has no section {section_id}"
                    ))
                })?,
            None => sections.len() - 1,
        };
        let held = current.instrument_ids().count();
        if current
            .instrument_ids()
            .any(|item| *item == request.instrument_id)
        {
            return Ok(current);
        }
        if held >= MAX_INSTRUMENTS {
            return Err(V1Error::validation(format!(
                "a watchlist holds at most {MAX_INSTRUMENTS} instruments"
            )));
        }
        sections[target]
            .instrument_ids
            .push(request.instrument_id.clone());
        let name = current.name.clone();
        self.store(principal, &current, name, sections).await
    }

    /// Removes `instrument_id` from list `watchlist_id`; an instrument the
    /// list does not hold changes nothing.
    pub async fn remove_item(
        &self,
        principal: &Principal,
        watchlist_id: &str,
        instrument_id: &str,
    ) -> Result<Watchlist, V1Error> {
        let current = self.get(principal, watchlist_id).await?;
        if !current.instrument_ids().any(|item| item == instrument_id) {
            return Ok(current);
        }
        let sections = current
            .sections
            .iter()
            .map(|section| Section {
                instrument_ids: section
                    .instrument_ids
                    .iter()
                    .filter(|item| *item != instrument_id)
                    .cloned()
                    .collect(),
                ..section.clone()
            })
            .collect();
        let name = current.name.clone();
        self.store(principal, &current, name, sections).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a section input titled `title` holding `ids`.
    fn section(title: &str, ids: &[&str]) -> SectionInput {
        SectionInput {
            title: title.into(),
            instrument_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..SectionInput::default()
        }
    }

    /// Returns the message of the refusal of `sections`.
    fn refusal(sections: &[SectionInput]) -> String {
        normalize_sections(sections)
            .unwrap_err()
            .message()
            .to_owned()
    }

    /// Applies the Python rules in the Python order with its messages.
    #[test]
    fn checks_sections_like_python() {
        assert_eq!(refusal(&[]), "a watchlist has 1 to 50 sections");
        let mut bad = section("", &[]);
        bad.section_id = Some("bad id".into());
        assert_eq!(
            refusal(&[bad]),
            "sections[0].section_id must be 1 to 32 letters, digits, _ or -"
        );
        assert_eq!(
            refusal(&[section("", &[]), section(" ", &[])]),
            "sections[1].title is empty; only the first section may be untitled"
        );
        assert_eq!(
            refusal(&[section("", &["mock:perp:BTCUSD", "BTC"])]),
            "sections[0].instrument_ids[1] is not an instrument id such as binance:perp:BTCUSDT"
        );
        assert_eq!(
            refusal(&[
                section("", &["mock:perp:BTCUSD"]),
                section("B", &["mock:perp:BTCUSD"])
            ]),
            "mock:perp:BTCUSD is listed twice"
        );
        let mut named = section("Later", &[]);
        named.section_id = Some("s2".into());
        let sections =
            normalize_sections(&[section(" ", &[]), named, section(" Alts ", &[])]).unwrap();
        let ids: Vec<&str> = sections.iter().map(|s| s.section_id.as_str()).collect();
        assert_eq!(ids, ["s1", "s2", "s3"]);
        assert_eq!(sections[2].title, "Alts");
        assert_eq!(
            normalize_name("  ").unwrap_err().message(),
            "name must have 1 to 64 characters"
        );
    }

    /// Draws IDs of the contract form.
    #[test]
    fn draws_contract_ids() {
        let id = new_watchlist_id();
        assert_eq!(id.len(), 19);
        assert!(id.starts_with("wl_"));
        assert!(id[3..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(id, new_watchlist_id());
    }

    /// Serializes in the Python field order and compact form.
    #[test]
    fn stores_the_python_body_text() {
        let watchlist = Watchlist {
            watchlist_id: "wl_0000000000000001".into(),
            name: "Ünï".into(),
            sections: vec![Section {
                section_id: "s1".into(),
                title: String::new(),
                collapsed: false,
                instrument_ids: vec!["mock:perp:BTCUSD".into()],
            }],
            revision: 1,
            created_at_ms: 5,
            updated_at_ms: 6,
        };
        assert_eq!(
            serde_json::to_string(&watchlist).unwrap(),
            "{\"watchlist_id\":\"wl_0000000000000001\",\"name\":\"Ünï\",\"sections\":\
             [{\"section_id\":\"s1\",\"title\":\"\",\"collapsed\":false,\
             \"instrument_ids\":[\"mock:perp:BTCUSD\"]}],\"revision\":1,\
             \"created_at_ms\":5,\"updated_at_ms\":6}"
        );
    }
}
