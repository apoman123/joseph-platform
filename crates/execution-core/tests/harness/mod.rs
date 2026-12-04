// SPDX-License-Identifier: AGPL-3.0-only
//! Deterministic in-memory execution engine for the OMS, chaos and
//! property tests; port of Python `joseph_execution.testing.harness`.

#![allow(dead_code)]

use std::sync::Arc;

use joseph_execution_core::demo_market::{DemoMarket, MOCK_BTC};
use joseph_execution_core::domain::accounts::{Account, paper_account_id};
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::enums::{
    AccountStatus, IntentSource, MarginMode, OrderMode, OrderSide, OrderType, TimeInForce,
};
use joseph_execution_core::memory::{
    ManualClock, MemoryState, MemoryStore, ModeResolver, RecordingMetrics, RecordingPublisher,
    SequentialIds,
};
use joseph_execution_core::oms::kill_switch::KillSwitchService;
use joseph_execution_core::oms::preview::PreviewSigner;
use joseph_execution_core::oms::service::{Oms, OmsDeps, OmsSettings};
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{MarketData, Store, UnitOfWork};
use joseph_execution_core::reconciliation::Reconciler;
use joseph_execution_core::risk::gateway::RiskGateway;
use rust_decimal::Decimal;

/// Tenant A's principal.
pub fn tenant_a() -> Principal {
    Principal::new("tenant-a", "user-a")
}

/// Tenant B's principal.
pub fn tenant_b() -> Principal {
    Principal::new("tenant-b", "user-b")
}

/// Tenant A's paper account id.
pub const PAPER_A: &str = "acct-paper-tenant-a";

/// The mock BTC perpetual.
pub const BTC: &str = MOCK_BTC;

/// Harness clock start (Python `ManualClock` default).
pub const START_MS: i64 = 1_795_000_000_000;

/// Parses a decimal literal.
pub fn d(text: &str) -> Decimal {
    text.parse().expect("test decimals are valid")
}

/// Wired engine plus handles to the simulated pieces.
pub struct Harness {
    /// Storage.
    pub store: Arc<MemoryStore>,
    /// Manual clock.
    pub clock: Arc<ManualClock>,
    /// Market gateway.
    pub market: Arc<DemoMarket>,
    /// PAPER venue simulator.
    pub paper: Arc<PaperVenue>,
    /// OMS.
    pub oms: Arc<Oms<MemoryStore>>,
    /// Kill switch service.
    pub kill_switches: KillSwitchService<MemoryStore>,
    /// Reconciler.
    pub reconciler: Reconciler<MemoryStore>,
    /// Recorded metrics.
    pub metrics: Arc<RecordingMetrics>,
    /// Recorded stream events.
    pub publisher: Arc<RecordingPublisher>,
    /// Starting equity of provisioned paper accounts.
    pub starting_equity: Decimal,
}

/// Builds a harness with default settings and 100,000 paper equity.
pub fn build() -> Harness {
    build_with(OmsSettings::default(), d("100000"))
}

/// Builds a harness with `settings` and `starting_equity`, with both test
/// tenants' paper accounts provisioned.
pub fn build_with(settings: OmsSettings, starting_equity: Decimal) -> Harness {
    let store = Arc::new(MemoryStore::new());
    let clock = Arc::new(ManualClock::new(START_MS));
    let ids = Arc::new(SequentialIds::new("id"));
    let market = Arc::new(DemoMarket::new(clock.clone()));
    let paper = Arc::new(PaperVenue::new(market.clone(), clock.clone(), "paper"));
    let resolver = Arc::new(ModeResolver::new(paper.clone()).with(OrderMode::Paper, paper.clone()));
    let metrics = Arc::new(RecordingMetrics::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let oms = Arc::new(Oms::new(OmsDeps {
        store: store.clone(),
        gateway: RiskGateway::default(),
        resolver: resolver.clone(),
        market: market.clone() as Arc<dyn MarketData>,
        clock: clock.clone(),
        ids: ids.clone(),
        publisher: publisher.clone(),
        metrics: metrics.clone(),
        signer: PreviewSigner::new(b"preview-secret-for-tests", 30_000),
        settings,
    }));
    let kill_switches = KillSwitchService::new(
        store.clone(),
        oms.clone(),
        publisher.clone(),
        clock.clone(),
        ids.clone(),
    );
    let reconciler = Reconciler::new(
        store.clone(),
        resolver,
        oms.clone(),
        clock.clone(),
        ids,
        metrics.clone(),
    );
    let harness = Harness {
        store,
        clock,
        market,
        paper,
        oms,
        kill_switches,
        reconciler,
        metrics,
        publisher,
        starting_equity,
    };
    harness.ensure_paper_account("tenant-a");
    harness.ensure_paper_account("tenant-b");
    harness
}

impl Harness {
    /// Provisions the USD paper account of `tenant_id`.
    pub fn ensure_paper_account(&self, tenant_id: &str) {
        let account = Account {
            account_id: paper_account_id(tenant_id, "USD"),
            tenant_id: tenant_id.to_owned(),
            venue: "mock".to_owned(),
            label: "Paper trading".to_owned(),
            status: AccountStatus::Connected,
            modes: vec![OrderMode::Paper, OrderMode::Shadow],
            currency: "USD".to_owned(),
            created_at_ms: START_MS,
            starting_equity: Some(self.starting_equity),
            is_paper: true,
            credential_id: None,
            withdrawal_disabled: false,
        };
        self.store
            .transact(|uow| {
                if uow.accounts().get(&account.account_id).is_none() {
                    uow.accounts().add(account.clone())?;
                }
                Ok(())
            })
            .expect("provisioning a paper account succeeds");
    }

    /// Ticks the simulator and applies its events; returns the events that
    /// changed OMS state.
    pub fn pump(&self) -> usize {
        self.paper.tick();
        let mut applied = 0;
        for account_id in self.paper.account_ids() {
            let events = self.paper.drain_events(&account_id);
            if !events.is_empty() {
                applied += self
                    .oms
                    .apply_venue_events(&account_id, &events)
                    .expect("venue events apply");
            }
        }
        applied
    }

    /// Moves the mock mark of `instrument_id` to `mark` (fresh quote).
    pub fn set_mark(&self, instrument_id: &str, mark: &str) {
        self.market.set_mark(instrument_id, d(mark), 1, None);
    }

    /// Returns a copy of the committed storage state.
    pub fn db(&self) -> MemoryState {
        self.store.snapshot()
    }

    /// Runs `read` over a unit of work of the committed state.
    pub fn with_uow<R>(&self, read: impl FnOnce(&mut dyn UnitOfWork) -> R) -> R {
        self.store.read(read).expect("reads succeed")
    }
}

/// Returns tenant A's default request: a PAPER market IOC buy of 0.010
/// BTC at leverage 2 from the manual ticket (Python `intent_body`).
pub fn req() -> OrderIntentRequest {
    let mut request = OrderIntentRequest::draft(
        PAPER_A,
        BTC,
        OrderSide::Buy,
        OrderType::Market,
        d("0.010"),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    request.time_in_force = TimeInForce::Ioc;
    request.margin_mode = MarginMode::Isolated;
    request.leverage = d("2");
    request
}

/// Returns the default request as a GTC limit order at `price`.
pub fn limit(price: &str) -> OrderIntentRequest {
    let mut request = req();
    request.order_type = OrderType::Limit;
    request.limit_price = Some(d(price));
    request.time_in_force = TimeInForce::Gtc;
    request
}

/// Returns the default request with `quantity`.
pub fn sized(mut request: OrderIntentRequest, quantity: &str) -> OrderIntentRequest {
    request.quantity_base = d(quantity);
    request
}
