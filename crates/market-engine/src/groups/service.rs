// SPDX-License-Identifier: MIT
//! Resolves preset and user-defined instrument groups against the live
//! registry, a port of the Python Market service's
//! `joseph/instrument_groups/service.py` with the same rules, order of
//! checks, messages, stored rows and cache.
//!
//! The service reads the live instrument list from the instrument
//! directory, the CoinGecko market caps for top-N groups and the licensed
//! S&P 500 membership for the index group, then lets the Rust resolver
//! decide membership and stamp the resolution. Replies are cached for a
//! five-minute TTL keyed by group and `top_n`, and a resolver error
//! naming missing runtime data becomes a `MISSING_DATA` (422) refusal
//! instead of a silent empty group.

use crate::{
    api::{
        auth::Principal,
        error::V1Error,
        instruments::{InstrumentDirectory, Listing},
    },
    groups::{
        models::{self, MAX_USER_GROUPS, PresetSummary, ResolvedGroup, UserGroup, UserGroupInput},
        sources::{CoinMarkets, Sp500Constituents},
    },
};
use futures_util::future::BoxFuture;
use joseph_instrument_groups::{
    GroupDef, GroupRule,
    instrument::{AssetClass, InstrumentInfo},
    preset, presets,
    request::GroupRequest,
};
use joseph_market_core::Clock;
use joseph_market_store::{StoreError, UserGroupRow, UserGroupStore};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// How long one resolution stays cached, in milliseconds: the Python
/// service's 300-second TTL.
pub const TTL_MS: i64 = 300_000;
/// Resolver error texts naming these report missing runtime data, as the
/// Python service's `_MISSING_DATA`.
const MISSING_DATA_MARKERS: [&str; 3] = ["market-cap", "constituent", "matched none"];

/// Generator of user-group IDs (tests pin it).
pub type IdSource = Arc<dyn Fn() -> String + Send + Sync>;

/// One cached resolution with its stamp.
struct CachedResolution {
    /// The resolution's `resolved_at_ms`: the age of the entry.
    stamp: i64,
    /// The resolved group.
    resolved: ResolvedGroup,
}

/// The instrument-group application: the store, the clock, the live
/// instrument directory, the runtime-data sources and the cache.
pub struct Groups {
    /// Saved user-group rows.
    store: Arc<dyn UserGroupStore>,
    /// Service clock.
    clock: Arc<dyn Clock>,
    /// Live instrument directory.
    instruments: Arc<dyn InstrumentDirectory>,
    /// CoinGecko coin markets for top-N groups, or None when the
    /// deployment builds no heatmap sources.
    coins: Option<Arc<dyn CoinMarkets>>,
    /// Licensed S&P 500 membership source, or None.
    sp500: Option<Arc<dyn Sp500Constituents>>,
    /// User-group ID generator.
    new_id: IdSource,
    /// Lifetime of a cached resolution, in milliseconds.
    ttl_ms: i64,
    /// Resolutions cached per group and `top_n`.
    cache: Mutex<HashMap<(String, Option<i64>), CachedResolution>>,
}

/// The seam the multi-instrument backtest package consumes (ADR 0013):
/// the groups service expands a group ID into its member IDs, carrying
/// its registry, CoinGecko and S&P 500 sources, its TTL cache and its
/// `MISSING_DATA` mapping entirely on the groups side. The multi service
/// carries no principal of its own; the caller passes the principal of
/// the running task, or None outside one, which serves presets but not
/// `ug_` user groups (the Python `GroupResolverAdapter` behaves the
/// same).
pub trait GroupResolver: Send + Sync {
    /// Returns the members of `group_id` in resolver order.
    fn resolve_members<'a>(
        &'a self,
        group_id: &'a str,
        top_n: Option<i64>,
        principal: Option<&'a Principal>,
    ) -> BoxFuture<'a, Result<Vec<String>, V1Error>>;
}

impl GroupResolver for Groups {
    /// Resolves through [`Groups::resolve`] and keeps the members.
    fn resolve_members<'a>(
        &'a self,
        group_id: &'a str,
        top_n: Option<i64>,
        principal: Option<&'a Principal>,
    ) -> BoxFuture<'a, Result<Vec<String>, V1Error>> {
        Box::pin(async move { Ok(self.resolve(group_id, top_n, principal).await?.members) })
    }
}

/// Returns the 404 for a group the caller does not have.
fn unknown(group_id: &str) -> V1Error {
    V1Error::not_found(format!("unknown instrument group {group_id}"))
}

/// Maps a store failure to the v1 500 response.
fn store_error(err: StoreError) -> V1Error {
    eprintln!("instrument group store failed: {err}");
    V1Error::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Decodes a stored body.
fn decode(body: &str) -> Result<UserGroup, V1Error> {
    serde_json::from_str(body).map_err(|err| {
        eprintln!("corrupt user group row: {err}");
        V1Error::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

/// Maps a resolver error text onto a domain error: texts naming missing
/// runtime data become 422 `MISSING_DATA`, everything else an internal
/// 500, as the Python service maps its binding errors.
fn binding_error(message: &str) -> V1Error {
    if MISSING_DATA_MARKERS
        .iter()
        .any(|marker| message.contains(marker))
    {
        V1Error::missing_data(message)
    } else {
        V1Error::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            message,
            false,
        )
    }
}

/// Returns the resolver rule-kind token of `rule`.
fn rule_kind(rule: &GroupRule) -> &'static str {
    match rule {
        GroupRule::StaticIds(_) => "static_ids",
        GroupRule::TopNByMarketCap { .. } => "top_n_by_market_cap",
        GroupRule::IndexConstituents => "index_constituents",
        GroupRule::AssetClassFilter { .. } => "asset_class_filter",
    }
}

/// Converts one registry listing into the resolver's instrument row, the
/// way the Python service serializes a registry row. An asset class
/// outside the contract vocabulary reads as `UNKNOWN`, the listing's own
/// default.
fn instrument_info(row: &Listing) -> InstrumentInfo {
    let instrument = &row.instrument;
    InstrumentInfo {
        id: instrument.to_string(),
        venue: instrument.venue().to_string(),
        symbol: instrument.venue_market_id().to_owned(),
        asset_class: row
            .asset_class
            .parse::<AssetClass>()
            .unwrap_or(AssetClass::Unknown),
        market_type: instrument
            .market_type()
            .as_str()
            .parse()
            .expect("contract market types are resolver market types"),
    }
}

impl Groups {
    /// Creates the application over `store`, timed by `clock`, listing
    /// `instruments`, with the optional runtime-data sources and random
    /// IDs.
    pub fn new(
        store: Arc<dyn UserGroupStore>,
        clock: Arc<dyn Clock>,
        instruments: Arc<dyn InstrumentDirectory>,
        coins: Option<Arc<dyn CoinMarkets>>,
        sp500: Option<Arc<dyn Sp500Constituents>>,
    ) -> Self {
        Self::with_ids(
            store,
            clock,
            instruments,
            coins,
            sp500,
            Arc::new(models::new_user_group_id),
        )
    }

    /// Creates the application with the ID generator `new_id`.
    pub fn with_ids(
        store: Arc<dyn UserGroupStore>,
        clock: Arc<dyn Clock>,
        instruments: Arc<dyn InstrumentDirectory>,
        coins: Option<Arc<dyn CoinMarkets>>,
        sp500: Option<Arc<dyn Sp500Constituents>>,
        new_id: IdSource,
    ) -> Self {
        Self {
            store,
            clock,
            instruments,
            coins,
            sp500,
            new_id,
            ttl_ms: TTL_MS,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the application with the cached-resolution lifetime
    /// `ttl_ms` (tests shorten it).
    #[must_use]
    pub fn with_ttl_ms(mut self, ttl_ms: i64) -> Self {
        self.ttl_ms = ttl_ms;
        self
    }

    /// Returns the clock time in milliseconds.
    fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    /// Locks the resolution cache.
    fn lock(&self) -> MutexGuard<'_, HashMap<(String, Option<i64>), CachedResolution>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the crate's preset groups in declaration order.
    pub fn list_presets(&self) -> Vec<PresetSummary> {
        presets()
            .into_iter()
            .map(|group| PresetSummary {
                group_id: group.id,
                name: group.name,
                description: group.description,
                rule_kind: rule_kind(&group.rule).to_owned(),
            })
            .collect()
    }

    /// Returns the contract `InstrumentGroupList` of `principal`: the
    /// crate's presets, the caller's user groups oldest first and the
    /// service time.
    pub async fn catalogue(&self, principal: &Principal) -> Result<Value, V1Error> {
        let bodies = self
            .store
            .groups(&principal.tenant_id, &principal.user_id)
            .await
            .map_err(store_error)?;
        let user_groups = bodies
            .iter()
            .map(|body| decode(body))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({
            "presets": self.list_presets(),
            "user_groups": user_groups,
            "as_of_ms": self.now_ms(),
        }))
    }

    /// Returns user group `group_id` of `principal`, or a 404.
    pub async fn get(&self, principal: &Principal, group_id: &str) -> Result<UserGroup, V1Error> {
        let body = self
            .store
            .group(&principal.tenant_id, &principal.user_id, group_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(group_id))?;
        decode(&body)
    }

    /// Creates a user group for `principal` from `request` (its revision
    /// is ignored); 409 when the user already keeps the most groups.
    pub async fn create(
        &self,
        principal: &Principal,
        request: &UserGroupInput,
    ) -> Result<UserGroup, V1Error> {
        let name = models::normalize_name(&request.name)?;
        let description = match &request.description {
            Some(description) => models::normalize_description(description)?,
            None => String::new(),
        };
        let (preset_id, instrument_ids) = models::normalize_source(
            request.preset_id.as_deref(),
            request.instrument_ids.as_deref().unwrap_or(&[]),
        )?;
        let now = self.now_ms();
        let group = UserGroup {
            group_id: (self.new_id)(),
            name,
            description,
            preset_id,
            instrument_ids,
            revision: 1,
            created_at_ms: now,
            updated_at_ms: now,
        };
        let row = self.row(principal, &group)?;
        if !self
            .store
            .insert_group(&row, MAX_USER_GROUPS)
            .await
            .map_err(store_error)?
        {
            return Err(V1Error::conflict(format!(
                "a user keeps at most {MAX_USER_GROUPS} instrument groups"
            )));
        }
        Ok(group)
    }

    /// Builds the stored row of `group` owned by `principal`.
    fn row(&self, principal: &Principal, group: &UserGroup) -> Result<UserGroupRow, V1Error> {
        Ok(UserGroupRow {
            tenant_id: principal.tenant_id.clone(),
            user_id: principal.user_id.clone(),
            group_id: group.group_id.clone(),
            revision: group.revision,
            created_at_ms: group.created_at_ms,
            updated_at_ms: group.updated_at_ms,
            body: serde_json::to_string(group).map_err(|err| {
                eprintln!("user group encoding failed: {err}");
                unknown(&group.group_id)
            })?,
        })
    }

    /// Stores `previous` with the new name, description and source at the
    /// next revision; 409 when it changed meanwhile and 404 when it was
    /// deleted.
    async fn store(
        &self,
        principal: &Principal,
        previous: &UserGroup,
        name: String,
        description: String,
        preset_id: Option<String>,
        instrument_ids: Vec<String>,
    ) -> Result<UserGroup, V1Error> {
        let changed = UserGroup {
            name,
            description,
            preset_id,
            instrument_ids,
            revision: previous.revision + 1,
            updated_at_ms: self.now_ms(),
            ..previous.clone()
        };
        let row = self.row(principal, &changed)?;
        if !self
            .store
            .update_group(&row, previous.revision)
            .await
            .map_err(store_error)?
        {
            self.get(principal, &previous.group_id).await?;
            return Err(V1Error::conflict(format!(
                "instrument group {} changed meanwhile; reload it",
                previous.group_id
            )));
        }
        Ok(changed)
    }

    /// Renames user group `group_id` or replaces its membership source;
    /// a stale `revision` answers 409 before the body is checked.
    pub async fn replace(
        &self,
        principal: &Principal,
        group_id: &str,
        request: &UserGroupInput,
    ) -> Result<UserGroup, V1Error> {
        let current = self.get(principal, group_id).await?;
        if let Some(revision) = request.revision
            && revision != current.revision
        {
            return Err(V1Error::conflict(format!(
                "instrument group {group_id} is at revision {}, not {revision}",
                current.revision
            )));
        }
        let name = models::normalize_name(&request.name)?;
        let description = match &request.description {
            Some(description) => models::normalize_description(description)?,
            None => current.description.clone(),
        };
        let (preset_id, instrument_ids) =
            if request.preset_id.is_none() && request.instrument_ids.is_none() {
                (current.preset_id.clone(), current.instrument_ids.clone())
            } else {
                models::normalize_source(
                    request.preset_id.as_deref(),
                    request.instrument_ids.as_deref().unwrap_or(&[]),
                )?
            };
        self.store(
            principal,
            &current,
            name,
            description,
            preset_id,
            instrument_ids,
        )
        .await
    }

    /// Deletes user group `group_id`; 404 when the caller has no such
    /// group.
    pub async fn delete(&self, principal: &Principal, group_id: &str) -> Result<(), V1Error> {
        if self
            .store
            .delete_group(&principal.tenant_id, &principal.user_id, group_id)
            .await
            .map_err(store_error)?
        {
            Ok(())
        } else {
            Err(unknown(group_id))
        }
    }

    /// Builds the resolver definition of one stored user group: the
    /// mirrored preset's rule or the explicit IDs. An unknown mirrored
    /// preset answers 404.
    fn user_group_definition(&self, group: &UserGroup) -> Result<GroupDef, V1Error> {
        let rule = match &group.preset_id {
            Some(preset_id) => preset(preset_id)
                .map(|preset| preset.rule)
                .ok_or_else(|| V1Error::not_found(format!("unknown preset {preset_id}")))?,
            None => GroupRule::StaticIds(group.instrument_ids.clone()),
        };
        Ok(GroupDef {
            id: group.group_id.clone(),
            name: group.name.clone(),
            description: group.description.clone(),
            rule,
        })
    }

    /// Finds the group definition the resolver consumes: a preset, or a
    /// `ug_` ID within the caller. An unknown ID answers 404.
    async fn definition(
        &self,
        group_id: &str,
        principal: Option<&Principal>,
    ) -> Result<GroupDef, V1Error> {
        if let Some(preset) = preset(group_id) {
            return Ok(preset);
        }
        if let Some(principal) = principal.filter(|_| group_id.starts_with("ug_")) {
            let group = self.get(principal, group_id).await?;
            return self.user_group_definition(&group);
        }
        Err(unknown(group_id))
    }

    /// Reads market caps keyed by instrument ID: coins match on the
    /// instrument's canonical base, and the map stays None when the
    /// deployment has no CoinGecko source, so the resolver reports the
    /// missing data itself.
    async fn market_caps(
        &self,
        rows: &[Listing],
    ) -> Result<Option<BTreeMap<String, f64>>, V1Error> {
        let Some(coins) = &self.coins else {
            return Ok(None);
        };
        let coins = coins.markets().await?;
        let mut by_base: HashMap<String, f64> = HashMap::new();
        for coin in coins {
            if let Some(cap) = coin.market_cap {
                by_base.insert(coin.symbol, cap);
            }
        }
        let mut caps: BTreeMap<String, f64> = BTreeMap::new();
        for row in rows {
            if let Some(cap) = by_base.get(&row.canonical_base) {
                caps.insert(row.instrument.to_string(), *cap);
            }
        }
        Ok(Some(caps))
    }

    /// Reads S&P 500 constituent IDs joined onto the registry, or None
    /// without a source.
    async fn constituents(&self, rows: &[Listing]) -> Result<Option<Vec<String>>, V1Error> {
        let Some(source) = &self.sp500 else {
            return Ok(None);
        };
        let symbols: HashSet<String> = source.members().await?.into_iter().collect();
        Ok(Some(
            rows.iter()
                .filter(|row| symbols.contains(row.instrument.venue_market_id()))
                .map(|row| row.instrument.to_string())
                .collect(),
        ))
    }

    /// Reads one cached resolution inside its TTL; an expired entry is
    /// dropped.
    fn cached(&self, group_id: &str, top_n: Option<i64>) -> Option<ResolvedGroup> {
        let mut cache = self.lock();
        let entry = cache.get(&(group_id.to_owned(), top_n))?;
        if self.now_ms() - entry.stamp >= self.ttl_ms {
            cache.remove(&(group_id.to_owned(), top_n));
            return None;
        }
        Some(entry.resolved.clone())
    }

    /// Caches one resolution with its stamp.
    fn cache_store(&self, group_id: &str, top_n: Option<i64>, resolved: &ResolvedGroup) {
        self.lock().insert(
            (group_id.to_owned(), top_n),
            CachedResolution {
                stamp: resolved.resolved_at_ms,
                resolved: resolved.clone(),
            },
        );
    }

    /// Resolves one group and caches the answer: the definition is read
    /// first (so a deleted user group answers 404 even when cached), then
    /// the cache, then the live registry and the resolver.
    pub async fn resolve(
        &self,
        group_id: &str,
        top_n: Option<i64>,
        principal: Option<&Principal>,
    ) -> Result<ResolvedGroup, V1Error> {
        if let Some(top_n) = top_n
            && top_n < 1
        {
            return Err(V1Error::validation("top_n must be at least 1"));
        }
        let definition = self.definition(group_id, principal).await?;
        if let Some(cached) = self.cached(group_id, top_n) {
            return Ok(cached);
        }
        let resolved_at_ms = self.now_ms();
        let rows = self.instruments.listings(None).await?;
        let kind = rule_kind(&definition.rule);
        let market_caps = if kind == "top_n_by_market_cap" {
            self.market_caps(&rows).await?
        } else {
            None
        };
        let constituents = if kind == "index_constituents" {
            self.constituents(&rows).await?
        } else {
            None
        };
        let request = GroupRequest {
            group: definition,
            instruments: rows.iter().map(instrument_info).collect(),
            market_caps,
            constituents,
            top_n: top_n.and_then(|top_n| usize::try_from(top_n).ok()),
            resolved_at_ms,
        };
        let resolution = joseph_instrument_groups::request::resolve_group(&request)
            .map_err(|message| binding_error(&message))?;
        let resolved = ResolvedGroup {
            group_id: resolution.group_id,
            members: resolution.members,
            resolved_at_ms: resolution.resolved_at_ms,
            rule: resolution.rule_snapshot,
        };
        self.cache_store(group_id, top_n, &resolved);
        Ok(resolved.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::instruments::Listing,
        groups::{models::UserGroupInput, sources::Coin},
    };
    use joseph_market_store::StoreFuture;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// Clock reading a shared counter.
    struct TestClock(AtomicU64);

    impl Clock for TestClock {
        /// Returns the counter.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// In-memory user-group store mirroring the SQL ordering and caps.
    #[derive(Default)]
    struct FakeUserGroups(Mutex<Vec<UserGroupRow>>);

    impl UserGroupStore for FakeUserGroups {
        /// See [`UserGroupStore::groups`].
        fn groups<'a>(
            &'a self,
            tenant_id: &'a str,
            user_id: &'a str,
        ) -> StoreFuture<'a, Vec<String>> {
            Box::pin(async move {
                let rows = self.0.lock().unwrap();
                let mut owned: Vec<&UserGroupRow> = rows
                    .iter()
                    .filter(|row| row.tenant_id == tenant_id && row.user_id == user_id)
                    .collect();
                owned.sort_by(|left, right| {
                    (left.created_at_ms, &left.group_id)
                        .cmp(&(right.created_at_ms, &right.group_id))
                });
                Ok(owned.iter().map(|row| row.body.clone()).collect())
            })
        }

        /// See [`UserGroupStore::group`].
        fn group<'a>(
            &'a self,
            tenant_id: &'a str,
            user_id: &'a str,
            group_id: &'a str,
        ) -> StoreFuture<'a, Option<String>> {
            Box::pin(async move {
                Ok(self
                    .0
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|row| {
                        row.tenant_id == tenant_id
                            && row.user_id == user_id
                            && row.group_id == group_id
                    })
                    .map(|row| row.body.clone()))
            })
        }

        /// See [`UserGroupStore::insert_group`].
        fn insert_group<'a>(&'a self, row: &'a UserGroupRow, max: i64) -> StoreFuture<'a, bool> {
            Box::pin(async move {
                let mut rows = self.0.lock().unwrap();
                let count = rows
                    .iter()
                    .filter(|stored| {
                        stored.tenant_id == row.tenant_id && stored.user_id == row.user_id
                    })
                    .count() as i64;
                if count >= max {
                    return Ok(false);
                }
                rows.push(row.clone());
                Ok(true)
            })
        }

        /// See [`UserGroupStore::update_group`].
        fn update_group<'a>(
            &'a self,
            row: &'a UserGroupRow,
            previous: i64,
        ) -> StoreFuture<'a, bool> {
            Box::pin(async move {
                let mut rows = self.0.lock().unwrap();
                let stored = rows.iter_mut().find(|stored| {
                    stored.tenant_id == row.tenant_id
                        && stored.user_id == row.user_id
                        && stored.group_id == row.group_id
                        && stored.revision == previous
                });
                match stored {
                    Some(stored) => {
                        *stored = row.clone();
                        Ok(true)
                    }
                    None => Ok(false),
                }
            })
        }

        /// See [`UserGroupStore::delete_group`].
        fn delete_group<'a>(
            &'a self,
            tenant_id: &'a str,
            user_id: &'a str,
            group_id: &'a str,
        ) -> StoreFuture<'a, bool> {
            Box::pin(async move {
                let mut rows = self.0.lock().unwrap();
                let before = rows.len();
                rows.retain(|row| {
                    !(row.tenant_id == tenant_id
                        && row.user_id == user_id
                        && row.group_id == group_id)
                });
                Ok(rows.len() != before)
            })
        }
    }

    /// Coin source answering a fixed page and counting calls.
    struct FakeCoins {
        /// The page it answers.
        coins: Mutex<Vec<Coin>>,
        /// Calls so far.
        calls: AtomicUsize,
    }

    impl FakeCoins {
        /// Replaces the page it answers.
        fn set(&self, coins: Vec<Coin>) {
            *self.coins.lock().unwrap() = coins;
        }
    }

    impl CoinMarkets for FakeCoins {
        /// Returns the fixed page.
        fn markets(&self) -> BoxFuture<'_, Result<Vec<Coin>, joseph_market_core::MarketError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let coins = self.coins.lock().unwrap().clone();
            Box::pin(async move { Ok(coins) })
        }
    }

    /// Constituent source answering a fixed set and counting calls.
    struct FakeSp500(Vec<String>, AtomicUsize);

    impl Sp500Constituents for FakeSp500 {
        /// Returns the fixed set.
        fn members(&self) -> BoxFuture<'_, Result<Vec<String>, joseph_market_core::MarketError>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let symbols = self.0.clone();
            Box::pin(async move { Ok(symbols) })
        }
    }

    /// Builds a registry listing of `id` with `base` and `asset_class`.
    fn listing(id: &str, base: &str, asset_class: &str) -> Listing {
        Listing::from_contract(json!({
            "instrument_id": id,
            "key": {"canonical_base": base},
            "display_symbol": id.rsplit(':').next().unwrap(),
            "status": "TRADING",
            "asset_class": asset_class,
        }))
        .unwrap()
    }

    /// The test registry: mock perps and one US equity.
    fn directory() -> Arc<dyn InstrumentDirectory> {
        Arc::new(crate::api::instruments::StaticDirectory::new(vec![
            listing("mock:perp:BTCUSD", "BTC", "CRYPTO"),
            listing("mock:perp:ETHUSD", "ETH", "CRYPTO"),
            listing("mock:perp:SOLUSD", "SOL", "CRYPTO"),
            listing("nasdaq:stock:AAPL", "AAPL", "EQUITY"),
        ]))
    }

    /// The test caller.
    fn principal() -> Principal {
        Principal {
            tenant_id: "t1".into(),
            user_id: "u1".into(),
            scopes: Default::default(),
        }
    }

    /// Builds an application with pinned IDs over the test fixtures.
    fn service() -> (
        Arc<Groups>,
        Arc<FakeUserGroups>,
        Arc<TestClock>,
        Arc<FakeCoins>,
    ) {
        let store = Arc::new(FakeUserGroups::default());
        let clock = Arc::new(TestClock(AtomicU64::new(1_000)));
        let coins = Arc::new(FakeCoins {
            coins: Mutex::new(vec![
                Coin {
                    symbol: "BTC".into(),
                    market_cap: Some(100.0),
                },
                Coin {
                    symbol: "ETH".into(),
                    market_cap: Some(50.0),
                },
                Coin {
                    symbol: "SOL".into(),
                    market_cap: Some(10.0),
                },
            ]),
            calls: AtomicUsize::new(0),
        });
        let numbers = Arc::new(AtomicU64::new(1));
        let groups = Arc::new(
            Groups::with_ids(
                store.clone(),
                clock.clone(),
                directory(),
                Some(coins.clone()),
                Some(Arc::new(FakeSp500(
                    vec!["AAPL".into()],
                    AtomicUsize::new(0),
                ))),
                Arc::new(move || format!("ug_{:016}", numbers.fetch_add(1, Ordering::SeqCst))),
            )
            .with_ttl_ms(300_000),
        );
        (groups, store, clock, coins)
    }

    /// Builds an application without the runtime-data sources, the way
    /// a DEMO deployment builds none.
    fn bare_service() -> Arc<Groups> {
        Arc::new(Groups::with_ids(
            Arc::new(FakeUserGroups::default()),
            Arc::new(TestClock(AtomicU64::new(1_000))),
            directory(),
            None,
            None,
            Arc::new(|| "ug_0000000000000001".into()),
        ))
    }

    /// The catalog lists the seven presets in crate order and the caller's
    /// groups with the service time.
    #[tokio::test]
    async fn catalogue_lists_presets_and_user_groups() {
        let (groups, _store, clock, _coins) = service();
        let listed = groups.catalogue(&principal()).await.unwrap();
        let presets = listed["presets"].as_array().unwrap();
        let ids: Vec<&str> = presets
            .iter()
            .map(|preset| preset["group_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "crypto-majors",
                "crypto-top-n",
                "sp500",
                "us-equities",
                "tw-equities",
                "perps",
                "treasury-rates"
            ]
        );
        assert_eq!(presets[1]["rule_kind"], "top_n_by_market_cap");
        assert_eq!(presets[0]["rule_kind"], "static_ids");
        assert!(listed["user_groups"].as_array().unwrap().is_empty());
        assert_eq!(listed["as_of_ms"], json!(1_000));
        clock.0.store(2_000, Ordering::SeqCst);
        groups
            .create(
                &principal(),
                &serde_json::from_str(r#"{"name": "L", "instrument_ids": ["mock:perp:BTCUSD"]}"#)
                    .unwrap(),
            )
            .await
            .unwrap();
        let listed = groups.catalogue(&principal()).await.unwrap();
        assert_eq!(listed["user_groups"].as_array().unwrap().len(), 1);
        assert_eq!(listed["as_of_ms"], json!(2_000));
    }

    /// A static preset answers its fixed IDs verbatim with the service
    /// stamp, and a filter preset selects from the registry.
    #[tokio::test]
    async fn resolves_static_and_filter_presets() {
        let (groups, _store, clock, _coins) = service();
        let majors = groups
            .resolve("crypto-majors", None, Some(&principal()))
            .await
            .unwrap();
        assert_eq!(
            majors.members,
            [
                "binance:spot:BTCUSDT",
                "binance:spot:ETHUSDT",
                "binance:spot:SOLUSDT"
            ]
        );
        assert_eq!(majors.rule["kind"], "static_ids");
        assert_eq!(majors.resolved_at_ms, 1_000);
        clock.0.store(5_000, Ordering::SeqCst);
        let perps = groups
            .resolve("perps", None, Some(&principal()))
            .await
            .unwrap();
        assert_eq!(
            perps.members,
            ["mock:perp:BTCUSD", "mock:perp:ETHUSD", "mock:perp:SOLUSD"]
        );
        assert_eq!(perps.resolved_at_ms, 5_000);
    }

    /// Top-N groups rank by cap on the canonical base; without a source
    /// or with an unmatched map the resolver's missing-data error is a
    /// 422 `MISSING_DATA`.
    #[tokio::test]
    async fn top_n_groups_need_matching_caps() {
        let (groups, _store, _clock, coins) = service();
        let top = groups
            .resolve("crypto-top-n", Some(2), Some(&principal()))
            .await
            .unwrap();
        assert_eq!(top.members, ["mock:perp:BTCUSD", "mock:perp:ETHUSD"]);
        assert_eq!(top.rule["effective_n"], json!(2));
        assert_eq!(coins.calls.load(Ordering::SeqCst), 1);
        coins.set(vec![]);
        let refused = groups
            .resolve("crypto-top-n", None, Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "MISSING_DATA");
        assert_eq!(
            refused.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
        assert!(
            refused.message().contains("matched none"),
            "{}",
            refused.message()
        );
    }

    /// The S&P 500 preset joins constituent symbols onto the registry on
    /// the venue market ID; without a source it reports missing data.
    #[tokio::test]
    async fn sp500_joins_constituents_on_venue_market_id() {
        let (groups, _store, _clock, _coins) = service();
        let resolved = groups
            .resolve("sp500", None, Some(&principal()))
            .await
            .unwrap();
        assert_eq!(resolved.members, ["nasdaq:stock:AAPL"]);
        assert_eq!(resolved.rule["kind"], "index_constituents");
        let refused = bare_service()
            .resolve("sp500", None, Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "MISSING_DATA");
        assert!(
            refused.message().contains("constituent"),
            "{}",
            refused.message()
        );
    }

    /// A top-N group without any CoinGecko source reports the missing
    /// map as 422 `MISSING_DATA`.
    #[tokio::test]
    async fn top_n_without_a_source_is_missing_data() {
        let refused = bare_service()
            .resolve("crypto-top-n", None, Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "MISSING_DATA");
        assert!(
            refused.message().contains("market-cap"),
            "{}",
            refused.message()
        );
    }

    /// The cache serves a resolution within the TTL with its stamp and
    /// reads the source once; at the TTL the entry expires and the keys
    /// include `top_n`.
    #[tokio::test]
    async fn cache_holds_a_resolution_for_the_ttl() {
        let (groups, _store, clock, coins) = service();
        let first = groups
            .resolve("crypto-top-n", Some(1), Some(&principal()))
            .await
            .unwrap();
        let second = groups
            .resolve("crypto-top-n", Some(1), Some(&principal()))
            .await
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(coins.calls.load(Ordering::SeqCst), 1);
        // A different top_n is a different cache key.
        groups
            .resolve("crypto-top-n", Some(2), Some(&principal()))
            .await
            .unwrap();
        assert_eq!(coins.calls.load(Ordering::SeqCst), 2);
        clock.0.store(1_000 + 299_999, Ordering::SeqCst);
        groups
            .resolve("crypto-top-n", Some(1), Some(&principal()))
            .await
            .unwrap();
        assert_eq!(coins.calls.load(Ordering::SeqCst), 2, "inside the TTL");
        clock.0.store(1_000 + 300_000, Ordering::SeqCst);
        let third = groups
            .resolve("crypto-top-n", Some(1), Some(&principal()))
            .await
            .unwrap();
        assert_eq!(coins.calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            third.resolved_at_ms, 301_000,
            "the entry kept its own stamp"
        );
    }

    /// Unknown IDs answer 404 with their name; `ug_` IDs resolve only
    /// within the caller.
    #[tokio::test]
    async fn definitions_are_scoped_to_the_caller() {
        let (groups, _store, _clock, _coins) = service();
        let err = groups
            .resolve("no-such-group", None, Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "NOT_FOUND");
        assert_eq!(err.message(), "unknown instrument group no-such-group");
        let created = groups
            .create(
                &principal(),
                &serde_json::from_str(r#"{"name": "L", "instrument_ids": ["mock:perp:BTCUSD"]}"#)
                    .unwrap(),
            )
            .await
            .unwrap();
        let resolved = groups
            .resolve(&created.group_id, None, Some(&principal()))
            .await
            .unwrap();
        assert_eq!(resolved.members, ["mock:perp:BTCUSD"]);
        // Without a principal, a user group is unknown.
        let err = groups
            .resolve(&created.group_id, None, None)
            .await
            .unwrap_err();
        assert_eq!(
            err.message(),
            "unknown instrument group ug_0000000000000001"
        );
        // Another tenant cannot reach it either.
        let other = Principal {
            tenant_id: "t2".into(),
            user_id: "u1".into(),
            scopes: Default::default(),
        };
        let err = groups
            .resolve(&created.group_id, None, Some(&other))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "NOT_FOUND");
    }

    /// A mirrored preset resolves through its rule and an unknown one
    /// answers 404; `top_n` below 1 is a validation refusal.
    #[tokio::test]
    async fn mirrors_resolve_and_bad_parameters_are_refused() {
        let (groups, _store, _clock, _coins) = service();
        let mirror = groups
            .create(
                &principal(),
                &serde_json::from_str(r#"{"name": "M", "preset_id": "crypto-majors"}"#).unwrap(),
            )
            .await
            .unwrap();
        let resolved = groups
            .resolve(&mirror.group_id, None, Some(&principal()))
            .await
            .unwrap();
        assert_eq!(resolved.group_id, mirror.group_id);
        assert_eq!(resolved.members.len(), 3);
        let odd = groups
            .create(
                &principal(),
                &serde_json::from_str(r#"{"name": "O", "preset_id": "no-such-preset"}"#).unwrap(),
            )
            .await
            .unwrap();
        let err = groups
            .resolve(&odd.group_id, None, Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "NOT_FOUND");
        assert_eq!(err.message(), "unknown preset no-such-preset");
        let err = groups
            .resolve("crypto-top-n", Some(0), Some(&principal()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "VALIDATION_FAILED");
        assert_eq!(err.message(), "top_n must be at least 1");
    }

    /// The CRUD lifecycle is revision-safe with the Python messages.
    #[tokio::test]
    async fn lifecycle_is_revision_safe() {
        let (groups, _store, _clock, _coins) = service();
        let created = groups
            .create(
                &principal(),
                &serde_json::from_str(
                    r#"{"name": "  My group  ", "description": "  d  ", "instrument_ids": ["mock:perp:BTCUSD"]}"#,
                )
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created.name, "My group");
        assert_eq!(created.description, "d");
        assert_eq!(created.revision, 1);
        assert_eq!(created.group_id, "ug_0000000000000001");
        assert_eq!(
            groups.get(&principal(), &created.group_id).await.unwrap(),
            created
        );
        let stale = groups
            .replace(
                &principal(),
                &created.group_id,
                &serde_json::from_str(r#"{"name": "R", "revision": 7}"#).unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(stale.code(), "CONFLICT");
        assert_eq!(
            stale.message(),
            "instrument group ug_0000000000000001 is at revision 1, not 7"
        );
        let renamed = groups
            .replace(
                &principal(),
                &created.group_id,
                &serde_json::from_str(r#"{"name": "R", "revision": 1}"#).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(renamed.revision, 2);
        assert_eq!(renamed.name, "R");
        assert_eq!(renamed.description, "d", "the description stays");
        assert_eq!(
            renamed.instrument_ids,
            ["mock:perp:BTCUSD"],
            "the source stays"
        );
        groups
            .delete(&principal(), &created.group_id)
            .await
            .unwrap();
        let err = groups
            .get(&principal(), &created.group_id)
            .await
            .unwrap_err();
        assert_eq!(
            err.message(),
            "unknown instrument group ug_0000000000000001"
        );
    }

    /// The 51st group of one user is refused with 409.
    #[tokio::test]
    async fn each_user_keeps_at_most_fifty_groups() {
        let (groups, _store, _clock, _coins) = service();
        let request: UserGroupInput =
            serde_json::from_str(r#"{"name": "G", "instrument_ids": ["mock:perp:BTCUSD"]}"#)
                .unwrap();
        for _ in 0..MAX_USER_GROUPS {
            groups.create(&principal(), &request).await.unwrap();
        }
        let refused = groups.create(&principal(), &request).await.unwrap_err();
        assert_eq!(refused.code(), "CONFLICT");
        assert_eq!(
            refused.message(),
            "a user keeps at most 50 instrument groups"
        );
    }

    /// Resolver error texts map onto the Python domain errors.
    #[test]
    fn binding_errors_map_like_python() {
        assert_eq!(binding_error("matched none").code(), "MISSING_DATA");
        assert_eq!(
            binding_error("requires a market-cap map").code(),
            "MISSING_DATA"
        );
        assert_eq!(binding_error("constituent set").code(), "MISSING_DATA");
        let internal = binding_error("something else");
        assert_eq!(internal.code(), "INTERNAL");
        assert_eq!(
            internal.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert!(!internal.message().is_empty());
    }

    /// The stored body is the compact Python-field-order JSON.
    #[test]
    fn stores_the_python_body_text() {
        let (groups, ..) = service();
        let group = UserGroup {
            group_id: "ug_0000000000000001".into(),
            name: "Ünï".into(),
            description: String::new(),
            preset_id: None,
            instrument_ids: vec!["mock:perp:BTCUSD".into()],
            revision: 1,
            created_at_ms: 5,
            updated_at_ms: 6,
        };
        let row = groups.row(&principal(), &group).unwrap();
        assert_eq!(
            row.body,
            "{\"group_id\":\"ug_0000000000000001\",\"name\":\"Ünï\",\"description\":\"\","
                .to_owned()
                + "\"preset_id\":null,\"instrument_ids\":[\"mock:perp:BTCUSD\"],\"revision\":1,"
                + "\"created_at_ms\":5,\"updated_at_ms\":6}"
        );
    }
}
