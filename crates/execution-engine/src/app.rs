// SPDX-License-Identifier: MIT
//! Composition root: wires storage, vault, simulators, the core's OMS,
//! kill switch, LIVE gate and reconciler, and the application services
//! (port of `bootstrap.build_container`).

use std::collections::HashMap;
use std::sync::Arc;

use joseph_execution_core::demo_market::{DemoMarket, MOCK_BTC, MOCK_ETH, MOCK_SOL};
use joseph_execution_core::enums::OrderMode;
use joseph_execution_core::memory::{SystemClock, Uuid7Ids};
use joseph_execution_core::oms::kill_switch::KillSwitchService;
use joseph_execution_core::oms::live::LiveGate;
use joseph_execution_core::oms::preview::PreviewSigner;
use joseph_execution_core::oms::service::{Oms, OmsDeps, OmsSettings};
use joseph_execution_core::oms::simulators;
use joseph_execution_core::paper::{PaperVenue, QuoteCache};
use joseph_execution_core::ports::{
    AdapterResolver, Clock, CredentialVault, EventPublisher, IdGenerator, MarketData, Metrics,
    PortResult, StepUpVerifier,
};
use joseph_execution_core::reconciliation::Reconciler;
use joseph_execution_core::risk::gateway::RiskGateway;

use crate::brokers::{self, BrokerPump};
use crate::config::{ClosedMarketPolicy, Settings};
use crate::live_streams::{self, LiveStreamSupervisor};
use crate::market_http::{GatewayBuildError, HttpMarketData};
use crate::metrics::MetricsRegistry;
use crate::redact;
use crate::resolver::AdapterRegistry;
use crate::services::{AccountDeps, AccountService, DeploymentService, SignalIntake};
use crate::shadow::ShadowVenue;
use crate::step_up::TotpStepUpVerifier;
use crate::storage::{SqlStore, StorageError};
use crate::streams::{DEFAULT_RETENTION, UserStreamHub};
use crate::vault::{AesGcmVault, DEFAULT_KEY_ID, VaultError};
use crate::venues;

/// Lifetime of preview tokens (Python default).
pub const PREVIEW_TTL_MS: i64 = 30_000;

/// Failure to build the engine.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The database could not be opened or migrated.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The vault key is invalid.
    #[error(transparent)]
    Vault(#[from] VaultError),
    /// The live venue adapters could not start.
    #[error("venue adapters: {0}")]
    Venues(joseph_execution_core::error::ExecutionError),
    /// The HTTP market gateway could not be created.
    #[error(transparent)]
    Market(#[from] GatewayBuildError),
}

/// Replaceable collaborators, for tests and restart drills.
#[derive(Default)]
pub struct Overrides {
    /// Time source (default: system clock).
    pub clock: Option<Arc<dyn Clock>>,
    /// Id generator (default: UUIDv7).
    pub ids: Option<Arc<dyn IdGenerator>>,
    /// DEMO market (default: a new one on the clock with
    /// `JOSEPH_MARKET_GATEWAY=static`, the HTTP gateway with `http`); an
    /// override wins over the setting.
    pub market: Option<Arc<DemoMarket>>,
    /// PAPER simulator (default: a new one); sharing it across two engines
    /// models a venue that outlives a service restart.
    pub paper: Option<Arc<PaperVenue>>,
    /// Storage (default: connect to `database_url` and migrate).
    pub store: Option<Arc<SqlStore>>,
}

impl std::fmt::Debug for Overrides {
    /// Writes which collaborators are replaced.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overrides")
            .field("clock", &self.clock.is_some())
            .field("ids", &self.ids.is_some())
            .field("market", &self.market.is_some())
            .field("paper", &self.paper.is_some())
            .field("store", &self.store.is_some())
            .finish()
    }
}

/// The wired service.
pub struct Engine {
    /// Settings.
    pub settings: Settings,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Id generator.
    pub ids: Arc<dyn IdGenerator>,
    /// Storage.
    pub store: Arc<SqlStore>,
    /// Market data gateway (DEMO or HTTP).
    pub market: Arc<dyn MarketData>,
    /// The DEMO market behind `market`, when it is the static gateway.
    pub demo_market: Option<Arc<DemoMarket>>,
    /// PAPER simulator.
    pub paper: Arc<PaperVenue>,
    /// SHADOW recorder.
    pub shadow: Arc<ShadowVenue>,
    /// Adapter registry.
    pub registry: Arc<AdapterRegistry>,
    /// Credential vault.
    pub vault: Arc<AesGcmVault>,
    /// OMS.
    pub oms: Arc<Oms<SqlStore>>,
    /// Kill switches.
    pub kill_switches: Arc<KillSwitchService<SqlStore>>,
    /// LIVE arming and consent gate.
    pub live: Arc<LiveGate<SqlStore>>,
    /// Reconciler.
    pub reconciler: Arc<Reconciler<SqlStore>>,
    /// Accounts.
    pub accounts: Arc<AccountService>,
    /// Deployments.
    pub deployments: Arc<DeploymentService>,
    /// Signal intake.
    pub intake: Arc<SignalIntake>,
    /// User stream hub.
    pub hub: Arc<UserStreamHub>,
    /// Metrics.
    pub metrics: Arc<MetricsRegistry>,
    /// Instruments the DEMO walk moves.
    pub walk_instruments: Vec<String>,
    /// Private streams of live crypto accounts.
    pub live_streams: Arc<LiveStreamSupervisor>,
    /// Securities broker adapters and their event pump.
    pub brokers: Arc<BrokerPump>,
}

impl std::fmt::Debug for Engine {
    /// Writes the settings only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Rebuilds the PAPER and SHADOW simulators from the database (Python
    /// `bootstrap.restore_simulators`). Called once at start, after the
    /// writer lock is held and before any loop or request runs.
    ///
    /// # Errors
    ///
    /// A storage failure while reading.
    pub fn restore_simulators(&self) -> PortResult<()> {
        simulators::restore(
            self.store.as_ref(),
            &[
                (OrderMode::Paper, self.paper.as_ref()),
                (OrderMode::Shadow, self.shadow.simulator().as_ref()),
            ],
        )
    }

    /// Builds the engine from `settings` with `overrides`.
    ///
    /// # Errors
    ///
    /// A database or vault key failure.
    pub fn build(settings: Settings, overrides: Overrides) -> Result<Self, BuildError> {
        joseph_execution_venues::log::set_logger(redact::log);
        joseph_execution_brokers::log::set_sink(Arc::new(|level: &str, message: &str| {
            redact::log(level, message);
        }));
        if settings.vault_key_ephemeral {
            redact::log(
                "WARNING",
                "JOSEPH_VAULT_MASTER_KEY unset: using an ephemeral dev key; stored credentials \
                 will not survive restarts",
            );
        }
        let clock: Arc<dyn Clock> = overrides.clock.unwrap_or_else(|| Arc::new(SystemClock));
        let ids: Arc<dyn IdGenerator> = overrides.ids.unwrap_or_else(|| Arc::new(Uuid7Ids));
        let store = match overrides.store {
            Some(store) => store,
            None => {
                let store = SqlStore::connect(&settings.database_url, Arc::clone(&clock))?;
                store.migrate()?;
                Arc::new(store)
            }
        };
        let demo_market = match overrides.market {
            Some(market) => Some(market),
            None if settings.market_gateway == "http" => None,
            None => Some(Arc::new(DemoMarket::new(Arc::clone(&clock)))),
        };
        let market_port: Arc<dyn MarketData> = match &demo_market {
            Some(market) => market.clone(),
            None => Arc::new(HttpMarketData::new(&settings.market_url)?),
        };
        // Both simulators share one quote cache. Real prices cost venue
        // requests, so resting orders reuse a recent quote; DEMO prices are
        // free and walk every tick.
        let quote_interval_ms = if demo_market.is_none() {
            i64::try_from(settings.sim_quote_interval_ms).unwrap_or(i64::MAX)
        } else {
            0
        };
        let quotes = Arc::new(QuoteCache::new(
            Arc::clone(&market_port),
            Arc::clone(&clock),
            quote_interval_ms,
        ));
        let paper = overrides.paper.unwrap_or_else(|| {
            let cash: HashMap<String, rust_decimal::Decimal> = settings
                .paper_twd_starting_cash
                .map(|twd| HashMap::from([("TWD".to_owned(), twd)]))
                .unwrap_or_default();
            Arc::new(
                PaperVenue::new(Arc::clone(&market_port), Arc::clone(&clock), "paper")
                    .with_equity(settings.paper_starting_equity, cash)
                    .with_quotes(Arc::clone(&quotes)),
            )
        });
        let shadow = Arc::new(ShadowVenue::with_quotes(
            Arc::clone(&market_port),
            Arc::clone(&clock),
            quotes,
        ));
        let vault = Arc::new(AesGcmVault::new(
            &settings.vault_master_key,
            DEFAULT_KEY_ID,
        )?);
        let venue_adapters = venues::build_crypto_adapters(
            settings.live_trading_enabled,
            &settings.venues,
            &store,
            vault.clone(),
            Arc::clone(&clock),
        )
        .map_err(BuildError::Venues)?;
        let broker_adapters = brokers::build_broker_adapters(
            settings.live_trading_enabled,
            &settings.brokers,
            Arc::clone(&market_port),
            Arc::clone(&clock),
            Arc::clone(&store),
            vault.clone(),
        );
        let registry = Arc::new(
            AdapterRegistry::new(
                Arc::clone(&paper),
                Arc::clone(&shadow),
                settings.live_trading_enabled,
            )
            .with_venue_adapters(venue_adapters.clone())
            .with_broker_adapters(broker_adapters.clone()),
        );
        let broker_pump = Arc::new(BrokerPump::new(
            broker_adapters,
            settings.brokers.resync_interval(),
        ));
        let resolver: Arc<dyn AdapterResolver> = registry.clone();
        let hub = Arc::new(UserStreamHub::new(Arc::clone(&clock), DEFAULT_RETENTION));
        let metrics = Arc::new(MetricsRegistry::new());
        let publisher: Arc<dyn EventPublisher> = hub.clone();
        let metrics_port: Arc<dyn Metrics> = metrics.clone();
        let step_up: Arc<dyn StepUpVerifier> = Arc::new(TotpStepUpVerifier::new(
            settings.step_up_totp_secret.as_deref(),
            Arc::clone(&clock),
        ));
        let oms = Arc::new(Oms::new(OmsDeps {
            store: Arc::clone(&store),
            gateway: RiskGateway::default(),
            resolver: Arc::clone(&resolver),
            market: Arc::clone(&market_port),
            clock: Arc::clone(&clock),
            ids: Arc::clone(&ids),
            publisher: Arc::clone(&publisher),
            metrics: Arc::clone(&metrics_port),
            signer: PreviewSigner::new(&settings.preview_secret, PREVIEW_TTL_MS),
            settings: OmsSettings {
                live_trading_enabled: settings.live_trading_enabled,
                emergency_halt: settings.emergency_halt,
                queue_closed_market_orders: settings.closed_market_orders
                    == ClosedMarketPolicy::Queue,
                twd_limit_factor: settings.twd_limit_factor,
                inline_dispatch: settings.inline_dispatch,
                ..OmsSettings::default()
            },
        }));
        let live_streams = Arc::new(LiveStreamSupervisor::new(
            Arc::clone(&store),
            Arc::clone(&oms),
            Arc::clone(&metrics_port),
            venue_adapters,
            live_streams::POLL,
            live_streams::RESTART,
        ));
        let kill_switches = Arc::new(KillSwitchService::new(
            Arc::clone(&store),
            Arc::clone(&oms),
            Arc::clone(&publisher),
            Arc::clone(&clock),
            Arc::clone(&ids),
        ));
        let live = Arc::new(LiveGate::new(
            Arc::clone(&store),
            Arc::clone(&resolver),
            step_up,
            Arc::clone(&clock),
            Arc::clone(&ids),
            settings.live_trading_enabled,
            Some(settings.live_arm_max_ms),
        ));
        let reconciler = Arc::new(Reconciler::new(
            Arc::clone(&store),
            Arc::clone(&resolver),
            Arc::clone(&oms),
            Arc::clone(&clock),
            Arc::clone(&ids),
            metrics_port,
        ));
        let vault_port: Arc<dyn CredentialVault> = vault.clone();
        let accounts = Arc::new(AccountService::new(AccountDeps {
            store: Arc::clone(&store),
            resolver,
            market: Arc::clone(&market_port),
            vault: vault_port,
            live: Arc::clone(&live),
            clock: Arc::clone(&clock),
            ids: Arc::clone(&ids),
            paper_equity: settings.paper_starting_equity,
            paper_twd: settings.paper_twd_starting_cash,
        }));
        let deployments = Arc::new(DeploymentService::new(
            Arc::clone(&store),
            Arc::clone(&live),
            Arc::clone(&clock),
            Arc::clone(&ids),
        ));
        let intake = Arc::new(SignalIntake::new(
            Arc::clone(&store),
            Arc::clone(&oms),
            Arc::clone(&market_port),
            Arc::clone(&clock),
            Arc::clone(&ids),
        ));
        Ok(Self {
            settings,
            clock,
            ids,
            store,
            market: Arc::clone(&market_port),
            demo_market,
            paper,
            shadow,
            registry,
            vault,
            oms,
            kill_switches,
            live,
            reconciler,
            accounts,
            deployments,
            intake,
            hub,
            metrics,
            walk_instruments: vec![MOCK_BTC.into(), MOCK_ETH.into(), MOCK_SOL.into()],
            live_streams,
            brokers: broker_pump,
        })
    }
}
