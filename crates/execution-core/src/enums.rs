// SPDX-License-Identifier: MIT
//! Enumerations mirroring `execution.schema.json` and `common.schema.json`.
//!
//! Wire values are contract values and must not change.

use crate::error::wire_enum;

wire_enum! {
    /// Venue identifiers (contract `Venue`).
    ///
    /// Crypto venues trade their own instruments; `twse`, `tpex`, `nasdaq`,
    /// `nyse` and `cboe` are securities exchanges reached through a broker;
    /// `treasury` publishes rates that are never tradable.
    pub enum Venue {
        /// Binance.
        Binance => "binance",
        /// Bybit.
        Bybit => "bybit",
        /// OKX.
        Okx => "okx",
        /// Coinbase.
        Coinbase => "coinbase",
        /// Kraken.
        Kraken => "kraken",
        /// Deriv.
        Deriv => "deriv",
        /// Hyperliquid.
        Hyperliquid => "hyperliquid",
        /// Lighter.
        Lighter => "lighter",
        /// Bitget.
        Bitget => "bitget",
        /// MEXC.
        Mexc => "mexc",
        /// Taiwan Stock Exchange.
        Twse => "twse",
        /// Taipei Exchange mainboard.
        Tpex => "tpex",
        /// Nasdaq.
        Nasdaq => "nasdaq",
        /// New York Stock Exchange.
        Nyse => "nyse",
        /// Cboe BZX.
        Cboe => "cboe",
        /// US Treasury rate series (never tradable).
        Treasury => "treasury",
        /// The simulated paper venue.
        Mock => "mock",
    }
}

wire_enum! {
    /// Securities brokers (contract `Broker`); values double as the venue of
    /// broker accounts.
    pub enum Broker {
        /// Interactive Brokers.
        Ibkr => "ibkr",
        /// SinoPac Securities.
        Sinopac => "sinopac",
        /// Cathay Securities.
        Cathay => "cathay",
    }
}

wire_enum! {
    /// Order side.
    pub enum OrderSide {
        /// Buy.
        Buy => "buy",
        /// Sell.
        Sell => "sell",
    }
}

impl OrderSide {
    /// Returns the other side: `Sell` for `Buy` and vice versa.
    pub const fn opposite(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }
}

wire_enum! {
    /// Intended effect on the position.
    pub enum PositionEffect {
        /// Opens or increases.
        Open => "open",
        /// Closes the whole position.
        Close => "close",
        /// Reduces part of the position.
        Reduce => "reduce",
    }
}

wire_enum! {
    /// Order type.
    pub enum OrderType {
        /// Market order.
        Market => "market",
        /// Limit order.
        Limit => "limit",
        /// Stop (trigger) market order.
        StopMarket => "stop_market",
        /// Stop (trigger) limit order.
        StopLimit => "stop_limit",
    }
}

wire_enum! {
    /// Time in force; `DAY` (TWSE `ROD`) expires at the exchange close.
    pub enum TimeInForce {
        /// Good till canceled.
        Gtc => "GTC",
        /// Immediate or cancel.
        Ioc => "IOC",
        /// Fill or kill.
        Fok => "FOK",
        /// Maker only.
        PostOnly => "POST_ONLY",
        /// Rest of the exchange day (securities only).
        Day => "DAY",
    }
}

wire_enum! {
    /// Margin mode.
    pub enum MarginMode {
        /// Isolated margin.
        Isolated => "isolated",
        /// Cross margin.
        Cross => "cross",
    }
}

wire_enum! {
    /// Trigger price basis: the mark price or the last trade price.
    pub enum PriceBasis {
        /// Mark price.
        Mark => "mark",
        /// Last trade price.
        Last => "last",
    }
}

wire_enum! {
    /// Where an intent originated; `EMERGENCY` intents flatten a kill switch.
    pub enum IntentSource {
        /// Manual order ticket.
        ManualTicket => "MANUAL_TICKET",
        /// Chart trading.
        Chart => "CHART",
        /// Quick trade buttons.
        QuickTrade => "QUICK_TRADE",
        /// A strategy deployment.
        Strategy => "STRATEGY",
        /// Kill switch flattening.
        Emergency => "EMERGENCY",
    }
}

impl IntentSource {
    /// Whether a human submitted the intent through the UI.
    pub const fn is_manual(self) -> bool {
        matches!(self, Self::ManualTicket | Self::Chart | Self::QuickTrade)
    }
}

wire_enum! {
    /// Order mode: whether an order reaches a real venue.
    ///
    /// `PAPER` fills in the simulator and `SHADOW` is only recorded; `LIVE`
    /// sends real orders and is opt-in behind the Risk Gateway's LIVE gates.
    pub enum OrderMode {
        /// Simulated fills.
        Paper => "PAPER",
        /// Recorded only.
        Shadow => "SHADOW",
        /// Real venue orders.
        Live => "LIVE",
    }
}

wire_enum! {
    /// OMS order states (contract `OrderState`); see
    /// [`crate::domain::orders::TRANSITIONS`].
    pub enum OrderState {
        /// Created, not validated.
        Draft => "DRAFT",
        /// Structurally valid.
        Validated => "VALIDATED",
        /// Risk approved and margin reserved.
        Reserved => "RESERVED",
        /// Being sent to the venue.
        Submitting => "SUBMITTING",
        /// The venue acknowledged it.
        Acknowledged => "ACKNOWLEDGED",
        /// Partly filled.
        PartiallyFilled => "PARTIALLY_FILLED",
        /// Completely filled.
        Filled => "FILLED",
        /// Refused by risk or the venue.
        Rejected => "REJECTED",
        /// A cancel request is outstanding.
        CancelPending => "CANCEL_PENDING",
        /// Canceled.
        Canceled => "CANCELED",
        /// Expired.
        Expired => "EXPIRED",
        /// Definitely not sent.
        Failed => "FAILED",
        /// Venue outcome unknown; reconciliation resolves it.
        UnknownReconciling => "UNKNOWN_RECONCILING",
    }
}

impl OrderState {
    /// Whether the state is absorbing (no transition leaves it).
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Filled | Self::Rejected | Self::Canceled | Self::Expired | Self::Failed
        )
    }

    /// Whether the order may rest or fill at the venue.
    pub const fn is_working(self) -> bool {
        matches!(
            self,
            Self::Acknowledged | Self::PartiallyFilled | Self::CancelPending
        )
    }
}

wire_enum! {
    /// Role of an order within an intent.
    pub enum OrderRole {
        /// The intent's own order.
        Primary => "PRIMARY",
        /// Protective stop-loss child.
        StopLoss => "STOP_LOSS",
        /// Protective take-profit child.
        TakeProfit => "TAKE_PROFIT",
        /// A closing or reducing order.
        Close => "CLOSE",
    }
}

wire_enum! {
    /// Risk check domains (contract `RiskDomain`).
    pub enum RiskDomain {
        /// Order mode and LIVE gates.
        Mode => "MODE",
        /// Tenant and account scope.
        Identity => "IDENTITY",
        /// Account margin, cash and routing.
        Account => "ACCOUNT",
        /// Instrument and session status.
        MarketStatus => "MARKET_STATUS",
        /// Market data freshness.
        DataQuality => "DATA_QUALITY",
        /// Quantity, price and order type validity.
        Size => "SIZE",
        /// Exposure and loss limits.
        Exposure => "EXPOSURE",
        /// Spread and slippage.
        Liquidity => "LIQUIDITY",
        /// Strategy deployment and signal quality.
        DecisionQuality => "DECISION_QUALITY",
        /// Duplicate intents.
        Duplicate => "DUPLICATE",
        /// Venue connectivity.
        Connectivity => "CONNECTIVITY",
        /// Kill switches.
        KillSwitch => "KILL_SWITCH",
        /// Protective orders.
        Protection => "PROTECTION",
    }
}

wire_enum! {
    /// Outcome of one risk check.
    pub enum CheckOutcome {
        /// Passed.
        Pass => "PASS",
        /// Failed.
        Fail => "FAIL",
        /// Passed with a warning.
        Warn => "WARN",
        /// Not applicable.
        Skip => "SKIP",
        /// Could not decide (blocks).
        Unknown => "UNKNOWN",
    }
}

wire_enum! {
    /// Risk Gateway verdict; only `ALLOW` authorizes an order.
    ///
    /// Severity ranks ALLOW < REJECT < PAUSE < BLOCK.
    pub enum Decision {
        /// Every check passed, warned or skipped.
        Allow => "ALLOW",
        /// The order itself is invalid.
        Reject => "REJECT",
        /// A check failed or could not decide (fail closed).
        Block => "BLOCK",
        /// A check that pauses trading failed.
        Pause => "PAUSE",
    }
}

impl Decision {
    /// Returns the severity rank: ALLOW 0, REJECT 1, PAUSE 2, BLOCK 3.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Reject => 1,
            Self::Pause => 2,
            Self::Block => 3,
        }
    }
}

wire_enum! {
    /// Kill switch scope; scopes never cross tenants.
    pub enum KillSwitchScope {
        /// The whole tenant.
        Global => "GLOBAL",
        /// One account.
        Account => "ACCOUNT",
        /// One strategy (version or id).
        Strategy => "STRATEGY",
    }
}

wire_enum! {
    /// Strategy deployment mode.
    pub enum DeploymentMode {
        /// Paper intents.
        Paper => "PAPER",
        /// Shadow intents.
        Shadow => "SHADOW",
        /// LIVE intents behind consent and the LIVE gates.
        AutoLive => "AUTO_LIVE",
    }
}

impl DeploymentMode {
    /// Returns the order mode of this deployment's intents (AUTO_LIVE: LIVE).
    pub const fn order_mode(self) -> OrderMode {
        match self {
            Self::Paper => OrderMode::Paper,
            Self::Shadow => OrderMode::Shadow,
            Self::AutoLive => OrderMode::Live,
        }
    }
}

wire_enum! {
    /// Deployment lifecycle state; only `ENABLED` deployments trade.
    pub enum DeploymentState {
        /// Trading.
        Enabled => "ENABLED",
        /// Switched off by the user.
        Disabled => "DISABLED",
        /// AUTO_LIVE awaiting consent.
        PendingConsent => "PENDING_CONSENT",
        /// Reserved by the contract; treated like `DISABLED`.
        Revoked => "REVOKED",
    }
}

wire_enum! {
    /// Venue trading availability for an account.
    pub enum TradingStatus {
        /// Orders can be placed.
        Available => "AVAILABLE",
        /// Reads only.
        ReadOnly => "READ_ONLY",
        /// Trading unavailable.
        TradingUnavailable => "TRADING_UNAVAILABLE",
    }
}

wire_enum! {
    /// Account connection status.
    pub enum AccountStatus {
        /// Connected and verified.
        Connected => "CONNECTED",
        /// Credentials not yet verified.
        PendingVerification => "PENDING_VERIFICATION",
        /// Read-only credentials.
        ReadOnly => "READ_ONLY",
        /// Trading unavailable.
        TradingUnavailable => "TRADING_UNAVAILABLE",
        /// Disconnected.
        Disconnected => "DISCONNECTED",
    }
}

wire_enum! {
    /// Health of an adapter or feed.
    pub enum HealthState {
        /// Healthy.
        Healthy => "HEALTHY",
        /// Degraded.
        Degraded => "DEGRADED",
        /// Stale.
        Stale => "STALE",
        /// Down.
        Unavailable => "UNAVAILABLE",
    }
}

wire_enum! {
    /// Market-data provenance (contract `FeedState`).
    pub enum FeedState {
        /// Live push data.
        Live => "LIVE",
        /// Polled data.
        Poll => "POLL",
        /// Replayed data.
        Replay => "REPLAY",
        /// Stale data.
        Stale => "STALE",
        /// Demo data.
        Demo => "DEMO",
        /// No data.
        Unavailable => "UNAVAILABLE",
        /// Connecting.
        Connecting => "CONNECTING",
        /// Delayed-source data (Yahoo); never fresh enough to trade.
        Delayed => "DELAYED",
    }
}

wire_enum! {
    /// Instrument trading status.
    pub enum InstrumentStatus {
        /// Trading.
        Trading => "TRADING",
        /// Halted.
        Halted => "HALTED",
        /// Not yet listed.
        PreLaunch => "PRE_LAUNCH",
        /// Delisted.
        Delisted => "DELISTED",
        /// Unknown.
        Unknown => "UNKNOWN",
    }
}

wire_enum! {
    /// Asset class of an instrument (contract `AssetClass`).
    pub enum AssetClass {
        /// Crypto asset.
        Crypto => "CRYPTO",
        /// Real-world asset token.
        Rwa => "RWA",
        /// Equity.
        Equity => "EQUITY",
        /// Bond (TWSE/TPEx bond ETFs).
        Bond => "BOND",
        /// Unknown.
        Unknown => "UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trips the wire values and keeps the helper properties.
    #[test]
    fn wire_values_and_helpers() {
        for state in OrderState::ALL {
            assert_eq!(state.as_str().parse::<OrderState>().unwrap(), *state);
        }
        let terminal: Vec<_> = OrderState::ALL
            .iter()
            .filter(|s| s.is_terminal())
            .map(|s| s.as_str())
            .collect();
        assert_eq!(
            terminal,
            ["FILLED", "REJECTED", "CANCELED", "EXPIRED", "FAILED"]
        );
        assert!(!OrderState::UnknownReconciling.is_terminal());
        assert_eq!(OrderSide::Buy.opposite(), OrderSide::Sell);
        assert!(IntentSource::Chart.is_manual());
        assert!(!IntentSource::Emergency.is_manual());
        assert_eq!(DeploymentMode::AutoLive.order_mode(), OrderMode::Live);
        assert!(Decision::Block.rank() > Decision::Pause.rank());
        assert_eq!(
            serde_json::to_string(&TimeInForce::PostOnly).unwrap(),
            "\"POST_ONLY\""
        );
    }
}
