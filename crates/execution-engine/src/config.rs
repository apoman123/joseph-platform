// SPDX-License-Identifier: MIT
//! Service settings from `JOSEPH_*` environment variables (port of the
//! execution part of `platform/config.py`).
//!
//! Defaults and parsing follow Python: LIVE trading is off unless
//! `JOSEPH_LIVE_TRADING_ENABLED` is truthy; `development` gets a dev token,
//! a dev service token and an ephemeral vault key; every other environment
//! must configure `JOSEPH_VAULT_MASTER_KEY`. Secret settings are registered
//! for log redaction and never appear in `Debug` output.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::str::FromStr;

use data_encoding::BASE64;
use joseph_execution_core::domain::accounts::{LIVE_ARM_CEILING_MS, LIVE_ARM_DEFAULT_MS};
use joseph_execution_core::domain::risk::DEFAULT_TWD_LIMIT_FACTOR;
use ring::rand::{SecureRandom, SystemRandom};
use rust_decimal::Decimal;

use crate::redact;

/// Values Python treats as true.
const TRUE: &[&str] = &["1", "true", "yes", "on"];

/// Invalid configuration (the message names the variable, never a value).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid configuration: {0}")]
pub struct ConfigError(pub String);

/// What a DAY market order does while its market is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosedMarketPolicy {
    /// Refuse it.
    Reject,
    /// Queue it for the next open.
    Queue,
}

/// Service settings.
#[derive(Clone)]
pub struct Settings {
    /// `development`, `test`, `production`, ...
    pub environment: String,
    /// SQLAlchemy or SQLx database URL.
    pub database_url: String,
    /// Market data gateway: `static` (built-in DEMO data) or `http` (the
    /// Market service at `market_url`).
    pub market_gateway: String,
    /// Market service base URL of the `http` gateway.
    pub market_url: String,
    /// Bearer tokens: token -> (tenant, user).
    pub dev_tokens: BTreeMap<String, (String, String)>,
    /// Token of service-to-service calls (signal intake, metrics).
    pub service_token: Option<String>,
    /// Global LIVE gate (default off).
    pub live_trading_enabled: bool,
    /// Platform halt: blocks all new exposure.
    pub emergency_halt: bool,
    /// 32-byte vault master key.
    pub vault_master_key: Vec<u8>,
    /// Whether the vault key is an ephemeral development key.
    pub vault_key_ephemeral: bool,
    /// HMAC secret of preview tokens.
    pub preview_secret: Vec<u8>,
    /// Base32 TOTP secret of step-up checks (`None`: fail closed).
    pub step_up_totp_secret: Option<String>,
    /// Longest LIVE arming.
    pub live_arm_max_ms: i64,
    /// Allowed CORS origins.
    pub cors_origins: Vec<String>,
    /// Starting equity of USD paper accounts.
    pub paper_starting_equity: Decimal,
    /// Starting cash of TWD paper accounts (`None`: not provisioned).
    pub paper_twd_starting_cash: Option<Decimal>,
    /// Closed-market policy of DAY market orders.
    pub closed_market_orders: ClosedMarketPolicy,
    /// Multiplier of USD-sized money limits for TWD accounts.
    pub twd_limit_factor: Decimal,
    /// Run the background loops.
    pub background_tasks: bool,
    /// Send orders right after their transaction commits (else only the
    /// outbox loop sends); not an environment setting.
    pub inline_dispatch: bool,
    /// Simulator pump interval.
    pub tick_interval_ms: u64,
    /// Reconciliation interval.
    pub reconcile_interval_ms: u64,
    /// How long resting PAPER and SHADOW orders reuse a Market quote
    /// between ticks with the HTTP market gateway (0: one quote per
    /// instrument and tick; the DEMO market is always read per tick).
    pub sim_quote_interval_ms: u64,
    /// Outbox delivery interval.
    pub outbox_interval_ms: u64,
    /// Kill-switch enforcement interval.
    pub kill_switch_interval_ms: u64,
    /// Idle time before a stream heartbeat.
    pub stream_heartbeat_ms: u64,
    /// Largest random DEMO mark move per tick, in basis points.
    pub demo_walk_bps: i64,
    /// Listen address.
    pub bind: SocketAddr,
    /// Live crypto venue adapter settings (`JOSEPH_VENUE_*`,
    /// `JOSEPH_LIVE_STREAMS`).
    pub venues: crate::venues::VenueSettings,
    /// Securities broker settings (`JOSEPH_IBKR_*`, `JOSEPH_SINOPAC_*`,
    /// `JOSEPH_BROKER_RESYNC_INTERVAL_MS`).
    pub brokers: joseph_execution_brokers::catalog::BrokerSettings,
}

impl std::fmt::Debug for Settings {
    /// Writes the non-secret settings only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Settings(environment={:?}, market_gateway={:?}, live_trading_enabled={}, \
             emergency_halt={}, bind={}, secrets=[REDACTED])",
            self.environment,
            self.market_gateway,
            self.live_trading_enabled,
            self.emergency_halt,
            self.bind
        )
    }
}

/// Parses `JOSEPH_DEV_TOKENS` entries `token:tenant:user`, comma separated.
///
/// # Errors
///
/// A malformed entry.
pub fn parse_tokens(raw: &str) -> Result<BTreeMap<String, (String, String)>, ConfigError> {
    let mut tokens = BTreeMap::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let parts: Vec<&str> = entry.split(':').collect();
        if parts.len() != 3 || parts.iter().any(|p| p.is_empty()) {
            return Err(ConfigError(
                "JOSEPH_DEV_TOKENS entries are token:tenant:user".into(),
            ));
        }
        tokens.insert(
            parts[0].to_owned(),
            (parts[1].to_owned(), parts[2].to_owned()),
        );
    }
    Ok(tokens)
}

/// Returns `n` random bytes.
fn random_bytes(n: usize) -> Result<Vec<u8>, ConfigError> {
    let mut bytes = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| ConfigError("random source unavailable".into()))?;
    Ok(bytes)
}

/// Converts the positive, finite `seconds` to whole milliseconds (at
/// least 1).
fn seconds_to_ms(seconds: f64) -> u64 {
    let millis = (seconds * 1_000.0).round().clamp(1.0, 86_400_000.0);
    // Clamped to [1, 86_400_000], so the conversion is exact.
    format!("{millis:.0}").parse().unwrap_or(1)
}

/// Parses `raw` of `name` as a number.
fn number<T: FromStr>(name: &str, raw: &str) -> Result<T, ConfigError> {
    raw.trim()
        .parse()
        .map_err(|_| ConfigError(format!("{name} must be a number")))
}

impl Settings {
    /// Reads the settings from the process environment.
    ///
    /// # Errors
    ///
    /// Any invalid variable.
    pub fn from_env() -> Result<Self, ConfigError> {
        let vars: BTreeMap<String, String> = std::env::vars().collect();
        Self::from_vars(&vars)
    }

    /// Reads the settings from `vars`.
    ///
    /// # Errors
    ///
    /// Any invalid variable.
    pub fn from_vars(vars: &BTreeMap<String, String>) -> Result<Self, ConfigError> {
        let get = |name: &str| vars.get(name).map(String::as_str);
        let flag = |name: &str, default: bool| {
            get(name).map_or(default, |v| {
                TRUE.contains(&v.trim().to_lowercase().as_str())
            })
        };
        let environment = get("JOSEPH_ENV").unwrap_or("development").to_owned();
        let dev = environment == "development";
        let tokens_raw = get("JOSEPH_DEV_TOKENS")
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if dev {
                    "dev-local-token:tenant-01:user-01".to_owned()
                } else {
                    String::new()
                }
            });
        let dev_tokens = parse_tokens(&tokens_raw)?;
        let service_token = get("JOSEPH_SERVICE_TOKEN")
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .or_else(|| dev.then(|| "dev-service-token".to_owned()));
        let (vault_master_key, vault_key_ephemeral) = match get("JOSEPH_VAULT_MASTER_KEY") {
            Some(raw) if !raw.is_empty() => {
                let message = "JOSEPH_VAULT_MASTER_KEY must be Base64 encoding of exactly 32 \
                               bytes; replace the placeholder in deploy/.env";
                let key = BASE64
                    .decode(raw.trim().as_bytes())
                    .map_err(|_| ConfigError(message.into()))?;
                if key.len() != 32 {
                    return Err(ConfigError(message.into()));
                }
                (key, false)
            }
            _ if dev => (random_bytes(32)?, true),
            _ => {
                return Err(ConfigError(
                    "JOSEPH_VAULT_MASTER_KEY is required in production".into(),
                ));
            }
        };
        let preview_secret = match get("JOSEPH_PREVIEW_SECRET") {
            Some(raw) if !raw.is_empty() => raw.as_bytes().to_vec(),
            _ => random_bytes(32)?,
        };
        let gateway = get("JOSEPH_MARKET_GATEWAY").unwrap_or("static").to_owned();
        if gateway != "static" && gateway != "http" {
            return Err(ConfigError(
                "JOSEPH_MARKET_GATEWAY must be static or http".into(),
            ));
        }
        let live_arm_max_ms = match get("JOSEPH_LIVE_ARM_MAX_MS").map(str::trim) {
            Some(raw) if !raw.is_empty() => number("JOSEPH_LIVE_ARM_MAX_MS", raw)?,
            _ => LIVE_ARM_DEFAULT_MS,
        };
        if !(0 < live_arm_max_ms && live_arm_max_ms <= LIVE_ARM_CEILING_MS) {
            return Err(ConfigError(
                "JOSEPH_LIVE_ARM_MAX_MS must be between 1 and 86400000 (24 h)".into(),
            ));
        }
        let closed_market_orders =
            match get("JOSEPH_EQUITY_CLOSED_MARKET_ORDERS").unwrap_or("reject") {
                "reject" => ClosedMarketPolicy::Reject,
                "queue" => ClosedMarketPolicy::Queue,
                _ => {
                    return Err(ConfigError(
                        "JOSEPH_EQUITY_CLOSED_MARKET_ORDERS must be reject or queue".into(),
                    ));
                }
            };
        let twd_raw = get("JOSEPH_PAPER_TWD_STARTING_CASH")
            .unwrap_or("3000000")
            .trim();
        let paper_twd_starting_cash = if twd_raw.is_empty()
            || ["0", "off", "none"].contains(&twd_raw.to_lowercase().as_str())
        {
            None
        } else {
            Some(number("JOSEPH_PAPER_TWD_STARTING_CASH", twd_raw)?)
        };
        let twd_limit_factor = match get("JOSEPH_TWD_LIMIT_FACTOR").map(str::trim) {
            Some(raw) if !raw.is_empty() => {
                let value: Decimal = raw.parse().map_err(|_| {
                    ConfigError("JOSEPH_TWD_LIMIT_FACTOR must be a positive number".into())
                })?;
                if value <= Decimal::ZERO {
                    return Err(ConfigError(
                        "JOSEPH_TWD_LIMIT_FACTOR must be a positive number".into(),
                    ));
                }
                value
            }
            _ => DEFAULT_TWD_LIMIT_FACTOR,
        };
        let millis = |name: &str, default: u64| -> Result<u64, ConfigError> {
            get(name).map_or(Ok(default), |raw| number(name, raw))
        };
        let heartbeat_s: f64 = get("JOSEPH_STREAM_HEARTBEAT_S")
            .map_or(Ok(15.0), |raw| number("JOSEPH_STREAM_HEARTBEAT_S", raw))?;
        if !(heartbeat_s.is_finite() && heartbeat_s > 0.0) {
            return Err(ConfigError(
                "JOSEPH_STREAM_HEARTBEAT_S must be positive".into(),
            ));
        }
        let bind: SocketAddr = get("JOSEPH_EXECUTION_BIND")
            .map_or(Ok(SocketAddr::from(([127, 0, 0, 1], 8100))), |raw| {
                number("JOSEPH_EXECUTION_BIND", raw)
            })?;
        let settings = Self {
            environment,
            database_url: get("JOSEPH_DATABASE_URL")
                .unwrap_or("sqlite:///./var/execution.db")
                .to_owned(),
            market_gateway: gateway,
            market_url: get("JOSEPH_MARKET_URL")
                .unwrap_or("http://localhost:8000")
                .to_owned(),
            dev_tokens,
            service_token,
            live_trading_enabled: flag("JOSEPH_LIVE_TRADING_ENABLED", false),
            emergency_halt: flag("JOSEPH_EMERGENCY_HALT", false),
            vault_master_key,
            vault_key_ephemeral,
            preview_secret,
            step_up_totp_secret: get("JOSEPH_STEP_UP_TOTP_SECRET")
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            live_arm_max_ms,
            cors_origins: get("JOSEPH_CORS_ORIGINS")
                .unwrap_or("http://localhost:3000,http://127.0.0.1:3000")
                .split(',')
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .map(str::to_owned)
                .collect(),
            paper_starting_equity: get("JOSEPH_PAPER_STARTING_EQUITY")
                .map_or(Ok(Decimal::from(100_000)), |raw| {
                    number("JOSEPH_PAPER_STARTING_EQUITY", raw)
                })?,
            paper_twd_starting_cash,
            closed_market_orders,
            twd_limit_factor,
            background_tasks: flag("JOSEPH_BACKGROUND_TASKS", true),
            inline_dispatch: true,
            tick_interval_ms: millis("JOSEPH_TICK_INTERVAL_MS", 1_000)?,
            reconcile_interval_ms: millis("JOSEPH_RECONCILE_INTERVAL_MS", 10_000)?,
            sim_quote_interval_ms: millis("JOSEPH_SIM_QUOTE_INTERVAL_MS", 3_000)?,
            outbox_interval_ms: millis("JOSEPH_OUTBOX_INTERVAL_MS", 500)?,
            kill_switch_interval_ms: millis("JOSEPH_KILL_SWITCH_INTERVAL_MS", 5_000)?,
            stream_heartbeat_ms: seconds_to_ms(heartbeat_s),
            demo_walk_bps: get("JOSEPH_DEMO_WALK_BPS")
                .map_or(Ok(3), |raw| number("JOSEPH_DEMO_WALK_BPS", raw))?,
            bind,
            venues: crate::venues::VenueSettings::from_vars(vars)?,
            brokers: joseph_execution_brokers::catalog::BrokerSettings::from_vars(&|name| {
                vars.get(name).cloned()
            })
            .map_err(ConfigError)?,
        };
        settings.register_secrets();
        Ok(settings)
    }

    /// Registers every secret setting for log redaction.
    fn register_secrets(&self) {
        for token in self.dev_tokens.keys() {
            redact::register(token);
        }
        if let Some(token) = &self.service_token {
            redact::register(token);
        }
        if let Some(secret) = &self.step_up_totp_secret {
            redact::register(secret);
        }
        if let Ok(text) = std::str::from_utf8(&self.preview_secret) {
            redact::register(text);
        }
        for secret in self.brokers.secrets() {
            redact::register(&secret);
        }
    }

    /// Returns settings for tests: in-memory SQLite, two tenants' tokens, a
    /// service token, fixed vault, preview and TOTP secrets, no background
    /// loops (Python `testing.harness.settings`).
    pub fn for_tests() -> Self {
        Self {
            environment: "test".into(),
            database_url: "sqlite://".into(),
            market_gateway: "static".into(),
            market_url: "http://localhost:8000".into(),
            dev_tokens: BTreeMap::from([
                (
                    "token-tenant-a".to_owned(),
                    ("tenant-a".to_owned(), "user-a".to_owned()),
                ),
                (
                    "token-tenant-b".to_owned(),
                    ("tenant-b".to_owned(), "user-b".to_owned()),
                ),
            ]),
            service_token: Some("service-token-test".into()),
            live_trading_enabled: false,
            emergency_halt: false,
            vault_master_key: vec![b'k'; 32],
            vault_key_ephemeral: false,
            preview_secret: b"preview-secret-for-tests".to_vec(),
            step_up_totp_secret: Some("JBSWY3DPEHPK3PXP".into()),
            live_arm_max_ms: LIVE_ARM_DEFAULT_MS,
            cors_origins: vec![
                "http://localhost:3000".into(),
                "http://127.0.0.1:3000".into(),
            ],
            paper_starting_equity: Decimal::from(100_000),
            paper_twd_starting_cash: None,
            closed_market_orders: ClosedMarketPolicy::Reject,
            twd_limit_factor: DEFAULT_TWD_LIMIT_FACTOR,
            background_tasks: false,
            inline_dispatch: true,
            tick_interval_ms: 1_000,
            reconcile_interval_ms: 10_000,
            sim_quote_interval_ms: 3_000,
            outbox_interval_ms: 500,
            kill_switch_interval_ms: 5_000,
            stream_heartbeat_ms: 200,
            demo_walk_bps: 3,
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            venues: crate::venues::VenueSettings::default(),
            brokers: joseph_execution_brokers::catalog::BrokerSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `pairs` as a variable map.
    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// Checks the development defaults: LIVE off, dev tokens, ephemeral key.
    #[test]
    fn development_defaults_are_safe() {
        let s = Settings::from_vars(&vars(&[])).unwrap();
        assert!(!s.live_trading_enabled);
        assert!(s.vault_key_ephemeral);
        assert_eq!(s.vault_master_key.len(), 32);
        assert_eq!(s.dev_tokens["dev-local-token"].0, "tenant-01");
        assert_eq!(s.service_token.as_deref(), Some("dev-service-token"));
        assert!(!format!("{s:?}").contains("dev-service-token"));
    }

    /// Checks that production needs a valid 32-byte master key.
    #[test]
    fn production_requires_a_master_key() {
        assert!(Settings::from_vars(&vars(&[("JOSEPH_ENV", "production")])).is_err());
        let short = vars(&[
            ("JOSEPH_ENV", "production"),
            ("JOSEPH_VAULT_MASTER_KEY", "AAAA"),
        ]);
        assert!(Settings::from_vars(&short).is_err());
        let key = BASE64.encode(&[7u8; 32]);
        let ok = vars(&[
            ("JOSEPH_ENV", "production"),
            ("JOSEPH_VAULT_MASTER_KEY", &key),
            ("JOSEPH_LIVE_TRADING_ENABLED", "yes"),
        ]);
        let s = Settings::from_vars(&ok).unwrap();
        assert_eq!(s.vault_master_key, vec![7u8; 32]);
        assert!(s.live_trading_enabled);
        assert!(s.dev_tokens.is_empty());
        assert!(s.service_token.is_none());
    }

    /// Checks token parsing and value validation.
    #[test]
    fn rejects_malformed_values() {
        assert!(parse_tokens("a:b").is_err());
        assert_eq!(parse_tokens(" a:b:c , ").unwrap().len(), 1);
        assert!(Settings::from_vars(&vars(&[("JOSEPH_LIVE_ARM_MAX_MS", "0")])).is_err());
        assert!(Settings::from_vars(&vars(&[("JOSEPH_MARKET_GATEWAY", "grpc")])).is_err());
        let http = Settings::from_vars(&vars(&[
            ("JOSEPH_MARKET_GATEWAY", "http"),
            ("JOSEPH_MARKET_URL", "http://127.0.0.1:9"),
        ]))
        .unwrap();
        assert_eq!(
            (http.market_gateway.as_str(), http.market_url.as_str()),
            ("http", "http://127.0.0.1:9")
        );
        let default = Settings::from_vars(&vars(&[])).unwrap();
        assert_eq!(default.market_url, "http://localhost:8000");
        assert!(
            Settings::from_vars(&vars(&[("JOSEPH_EQUITY_CLOSED_MARKET_ORDERS", "x")])).is_err()
        );
        let off = Settings::from_vars(&vars(&[("JOSEPH_PAPER_TWD_STARTING_CASH", "off")])).unwrap();
        assert!(off.paper_twd_starting_cash.is_none());
    }
}
