// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Builds the broker adapters with the deployment's gates applied (port of
//! `adapters/brokers/catalog.py` and the securities part of
//! `platform/config.py`).
//!
//! A broker is open only when the global LIVE flag is on *and* the broker
//! is explicitly enabled and configured; otherwise its adapter is gated and
//! refuses every call without opening a connection or starting a sidecar.
//! Cathay is always fail-closed (no API yet). The remaining LIVE gates
//! (account LIVE mode, preview tokens, AUTO_LIVE consent with step-up, Risk
//! Gateway, kill switch) still apply to every order in the OMS.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use joseph_execution_core::ports::{Clock, MarketData};

use crate::base::{AccountLookup, BrokerAdapter};
use crate::cathay;
use crate::ibkr::{IbkrAdapter, IbkrConfig};
use crate::sinopac::bridge::{Launcher, ProcessLauncher};
use crate::sinopac::{SinopacAdapter, SinopacConfig};

/// Why a broker is gated while the global LIVE flag is off.
pub const LIVE_OFF: &str =
    "live trading is disabled on this deployment (JOSEPH_LIVE_TRADING_ENABLED=false)";

/// Default command of the Shioaji sidecar (the Python Execution package
/// with the `sinopac` extra).
pub const DEFAULT_SIDECAR: &str = "python3 -m joseph_execution.adapters.brokers.shioaji_sidecar";

/// IB Gateway/TWS live API ports (gateway, container relay, TWS).
const IB_LIVE_PORTS: &[u16] = &[4001, 4003, 7496];
/// IB Gateway/TWS paper API ports.
const IB_PAPER_PORTS: &[u16] = &[4002, 4004, 7497];
/// Values Python treats as true.
const TRUE: &[&str] = &["1", "true", "yes", "on"];

/// Explains why a broker is gated, if it is: the global LIVE flag first,
/// then the broker's own flag `variable`. `None` when it may connect.
pub fn gate_reason(live_trading_enabled: bool, enabled: bool, variable: &str) -> Option<String> {
    if !live_trading_enabled {
        return Some(LIVE_OFF.to_owned());
    }
    if !enabled {
        return Some(format!("the broker is not enabled ({variable}=false)"));
    }
    None
}

/// Broker settings from `JOSEPH_*` variables (`SecuritiesSettings`).
#[derive(Clone, PartialEq, Eq)]
pub struct BrokerSettings {
    /// Connect to IB Gateway/TWS (`JOSEPH_IBKR_ENABLED`, default false).
    pub ibkr_enabled: bool,
    /// IB Gateway host (`JOSEPH_IBKR_HOST`).
    pub ibkr_host: String,
    /// Gateway API port (`JOSEPH_IBKR_PORT`, default 4002).
    pub ibkr_port: u16,
    /// API client id (`JOSEPH_IBKR_CLIENT_ID`, default 17).
    pub ibkr_client_id: i64,
    /// The gateway is logged in to the paper account (`JOSEPH_IBKR_PAPER`,
    /// default true); must match the port.
    pub ibkr_paper: bool,
    /// The IBKR account may short (`JOSEPH_IBKR_SHORT_SELLING`).
    pub ibkr_short_selling: bool,
    /// Connect read-only (`JOSEPH_IBKR_READONLY`).
    pub ibkr_readonly: bool,
    /// Log in to Shioaji (`JOSEPH_SINOPAC_ENABLED`, default false).
    pub sinopac_enabled: bool,
    /// Shioaji simulation mode (`JOSEPH_SINOPAC_SIMULATION`, default true).
    pub sinopac_simulation: bool,
    /// API key (secret `JOSEPH_SINOPAC_API_KEY` or `_FILE`).
    pub sinopac_api_key: Option<String>,
    /// Secret key (secret `JOSEPH_SINOPAC_SECRET_KEY` or `_FILE`).
    pub sinopac_secret_key: Option<String>,
    /// CA certificate path (`JOSEPH_SINOPAC_CA_PATH`).
    pub sinopac_ca_path: Option<String>,
    /// CA password (secret `JOSEPH_SINOPAC_CA_PASSWORD` or `_FILE`).
    pub sinopac_ca_password: Option<String>,
    /// National id for CA activation (secret `JOSEPH_SINOPAC_PERSON_ID` or
    /// `_FILE`).
    pub sinopac_person_id: Option<String>,
    /// Command that starts the Shioaji sidecar (`JOSEPH_SINOPAC_SIDECAR`;
    /// new in the Rust service).
    pub sinopac_sidecar: String,
    /// Interval of the periodic broker resync
    /// (`JOSEPH_BROKER_RESYNC_INTERVAL_MS`, default 60000).
    pub broker_resync_interval_ms: u64,
}

impl std::fmt::Debug for BrokerSettings {
    /// Writes the non-secret settings only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BrokerSettings(ibkr_enabled={}, ibkr={}:{}, ibkr_paper={}, sinopac_enabled={}, \
             sinopac_simulation={}, secrets=[REDACTED])",
            self.ibkr_enabled,
            self.ibkr_host,
            self.ibkr_port,
            self.ibkr_paper,
            self.sinopac_enabled,
            self.sinopac_simulation
        )
    }
}

impl Default for BrokerSettings {
    /// Returns the defaults: every broker disabled, IBKR paper on 4002.
    fn default() -> Self {
        Self {
            ibkr_enabled: false,
            ibkr_host: "127.0.0.1".to_owned(),
            ibkr_port: 4002,
            ibkr_client_id: 17,
            ibkr_paper: true,
            ibkr_short_selling: false,
            ibkr_readonly: false,
            sinopac_enabled: false,
            sinopac_simulation: true,
            sinopac_api_key: None,
            sinopac_secret_key: None,
            sinopac_ca_path: None,
            sinopac_ca_password: None,
            sinopac_person_id: None,
            sinopac_sidecar: DEFAULT_SIDECAR.to_owned(),
            broker_resync_interval_ms: 60_000,
        }
    }
}

/// Reads a secret from `name` or the file named by `name_FILE` (`name`
/// wins; the file content is stripped); `None` when unset or empty.
fn secret_value(
    get: &dyn Fn(&str) -> Option<String>,
    name: &str,
) -> Result<Option<String>, String> {
    let mut value = get(name).filter(|v| !v.is_empty());
    if value.is_none()
        && let Some(path) = get(&format!("{name}_FILE")).filter(|p| !p.is_empty())
    {
        let text =
            std::fs::read_to_string(&path).map_err(|_| format!("{name}_FILE is not readable"))?;
        value = Some(text.trim().to_owned());
    }
    Ok(value.filter(|v| !v.is_empty()))
}

impl BrokerSettings {
    /// Reads the settings through `get` (a variable lookup).
    ///
    /// # Errors
    ///
    /// The message of an invalid value: a non-numeric port or client id, an
    /// IBKR paper flag that contradicts the gateway port, or an unreadable
    /// secret file.
    pub fn from_vars(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let flag = |name: &str, default: bool| {
            get(name).map_or(default, |v| {
                TRUE.contains(&v.trim().to_lowercase().as_str())
            })
        };
        let port: u16 = get("JOSEPH_IBKR_PORT")
            .unwrap_or_else(|| "4002".to_owned())
            .trim()
            .parse()
            .map_err(|_| "JOSEPH_IBKR_PORT must be a port number".to_owned())?;
        let paper = flag("JOSEPH_IBKR_PAPER", true);
        if paper && IB_LIVE_PORTS.contains(&port) {
            return Err(format!(
                "JOSEPH_IBKR_PAPER=true but {port} is a live IB Gateway/TWS port"
            ));
        }
        if !paper && IB_PAPER_PORTS.contains(&port) {
            return Err(format!(
                "JOSEPH_IBKR_PAPER=false but {port} is a paper IB Gateway/TWS port"
            ));
        }
        let client_id: i64 = get("JOSEPH_IBKR_CLIENT_ID")
            .unwrap_or_else(|| "17".to_owned())
            .trim()
            .parse()
            .map_err(|_| "JOSEPH_IBKR_CLIENT_ID must be a number".to_owned())?;
        let resync: u64 = get("JOSEPH_BROKER_RESYNC_INTERVAL_MS")
            .unwrap_or_else(|| "60000".to_owned())
            .trim()
            .parse()
            .map_err(|_| "JOSEPH_BROKER_RESYNC_INTERVAL_MS must be a number".to_owned())?;
        Ok(Self {
            ibkr_enabled: flag("JOSEPH_IBKR_ENABLED", false),
            ibkr_host: get("JOSEPH_IBKR_HOST").unwrap_or_else(|| "127.0.0.1".to_owned()),
            ibkr_port: port,
            ibkr_client_id: client_id,
            ibkr_paper: paper,
            ibkr_short_selling: flag("JOSEPH_IBKR_SHORT_SELLING", false),
            ibkr_readonly: flag("JOSEPH_IBKR_READONLY", false),
            sinopac_enabled: flag("JOSEPH_SINOPAC_ENABLED", false),
            sinopac_simulation: flag("JOSEPH_SINOPAC_SIMULATION", true),
            sinopac_api_key: secret_value(get, "JOSEPH_SINOPAC_API_KEY")?,
            sinopac_secret_key: secret_value(get, "JOSEPH_SINOPAC_SECRET_KEY")?,
            sinopac_ca_path: get("JOSEPH_SINOPAC_CA_PATH").filter(|p| !p.is_empty()),
            sinopac_ca_password: secret_value(get, "JOSEPH_SINOPAC_CA_PASSWORD")?,
            sinopac_person_id: secret_value(get, "JOSEPH_SINOPAC_PERSON_ID")?,
            sinopac_sidecar: get("JOSEPH_SINOPAC_SIDECAR")
                .filter(|c| !c.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_SIDECAR.to_owned()),
            broker_resync_interval_ms: resync,
        })
    }

    /// Returns the secret values, for log redaction.
    pub fn secrets(&self) -> Vec<String> {
        [
            &self.sinopac_api_key,
            &self.sinopac_secret_key,
            &self.sinopac_ca_password,
            &self.sinopac_person_id,
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect()
    }

    /// Returns whether both Shioaji keys are set.
    pub fn sinopac_configured(&self) -> bool {
        self.sinopac_api_key.is_some() && self.sinopac_secret_key.is_some()
    }

    /// Returns the IBKR connection settings.
    pub fn ibkr_config(&self) -> IbkrConfig {
        IbkrConfig {
            host: self.ibkr_host.clone(),
            port: self.ibkr_port,
            client_id: self.ibkr_client_id,
            simulation: self.ibkr_paper,
            short_selling: self.ibkr_short_selling,
            readonly: self.ibkr_readonly,
            ..IbkrConfig::default()
        }
    }

    /// Returns the Shioaji settings, `None` unless both keys are set.
    pub fn sinopac_config(&self) -> Option<SinopacConfig> {
        let (key, secret) = self
            .sinopac_api_key
            .as_ref()
            .zip(self.sinopac_secret_key.as_ref())?;
        let mut config = SinopacConfig::new(key, secret);
        config.ca_path.clone_from(&self.sinopac_ca_path);
        config.ca_password.clone_from(&self.sinopac_ca_password);
        config.person_id.clone_from(&self.sinopac_person_id);
        config.simulation = self.sinopac_simulation;
        Some(config)
    }

    /// Returns the periodic resync interval.
    pub fn resync_interval(&self) -> Duration {
        Duration::from_millis(self.broker_resync_interval_ms)
    }
}

/// Creates one adapter per broker (`ibkr`, `sinopac`, `cathay`) behind the
/// deployment's gates; sidecars start with the settings' command.
pub fn build(
    live_trading_enabled: bool,
    settings: &BrokerSettings,
    market: Arc<dyn MarketData>,
    clock: Arc<dyn Clock>,
    lookup: AccountLookup,
) -> BTreeMap<String, Arc<dyn BrokerAdapter>> {
    let launcher: Arc<dyn Launcher> = Arc::new(
        ProcessLauncher::from_command(&settings.sinopac_sidecar).unwrap_or(ProcessLauncher {
            program: "python3".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }),
    );
    build_with(
        live_trading_enabled,
        settings,
        market,
        clock,
        lookup,
        launcher,
    )
}

/// Creates the adapters like [`build`], starting Shioaji sidecars with
/// `launcher` (tests inject a fake sidecar).
pub fn build_with(
    live_trading_enabled: bool,
    settings: &BrokerSettings,
    market: Arc<dyn MarketData>,
    clock: Arc<dyn Clock>,
    lookup: AccountLookup,
    launcher: Arc<dyn Launcher>,
) -> BTreeMap<String, Arc<dyn BrokerAdapter>> {
    let mut adapters: BTreeMap<String, Arc<dyn BrokerAdapter>> = BTreeMap::new();
    adapters.insert(
        "ibkr".to_owned(),
        Arc::new(IbkrAdapter::new(
            settings.ibkr_config(),
            Arc::clone(&market),
            Arc::clone(&clock),
            Arc::clone(&lookup),
            gate_reason(
                live_trading_enabled,
                settings.ibkr_enabled,
                "JOSEPH_IBKR_ENABLED",
            ),
        )),
    );
    adapters.insert(
        "sinopac".to_owned(),
        Arc::new(SinopacAdapter::new(
            settings.sinopac_config(),
            launcher,
            clock,
            lookup,
            gate_reason(
                live_trading_enabled,
                settings.sinopac_enabled,
                "JOSEPH_SINOPAC_ENABLED",
            ),
            Some(market),
        )),
    );
    adapters.insert("cathay".to_owned(), Arc::new(cathay::build()));
    adapters
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a lookup over `pairs`.
    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    /// Checks the gate order (Python `test_gate_reasons`).
    #[test]
    fn gate_reasons() {
        assert_eq!(gate_reason(false, true, "X").as_deref(), Some(LIVE_OFF));
        assert!(gate_reason(true, false, "X").unwrap().contains("X=false"));
        assert!(gate_reason(true, true, "X").is_none());
    }

    /// Checks settings from variables and secret files (Python
    /// `test_securities_settings_from_env`).
    #[test]
    fn settings_from_vars() {
        let dir = std::env::temp_dir().join(format!("joseph-brokers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let secret = dir.join("secret");
        std::fs::write(&secret, "shioaji-secret-value\n").unwrap();
        let path = secret.to_string_lossy().into_owned();
        let get = vars(&[
            ("JOSEPH_IBKR_ENABLED", "true"),
            ("JOSEPH_IBKR_HOST", "ib-gateway"),
            ("JOSEPH_IBKR_PORT", "4004"),
            ("JOSEPH_IBKR_CLIENT_ID", "21"),
            ("JOSEPH_SINOPAC_ENABLED", "1"),
            ("JOSEPH_SINOPAC_SIMULATION", "false"),
            ("JOSEPH_SINOPAC_API_KEY", "shioaji-api-key"),
            ("JOSEPH_SINOPAC_SECRET_KEY_FILE", &path),
            ("JOSEPH_SINOPAC_CA_PATH", "/run/secrets/Sinopac.pfx"),
        ]);
        let settings = BrokerSettings::from_vars(&get).unwrap();
        assert_eq!(
            (
                settings.ibkr_host.as_str(),
                settings.ibkr_port,
                settings.ibkr_client_id
            ),
            ("ib-gateway", 4004, 21)
        );
        assert!(settings.ibkr_paper && settings.sinopac_enabled);
        assert!(!settings.sinopac_simulation);
        assert_eq!(
            settings.sinopac_secret_key.as_deref(),
            Some("shioaji-secret-value")
        );
        assert!(!format!("{settings:?}").contains("shioaji-secret-value"));
        assert!(
            settings
                .secrets()
                .contains(&"shioaji-secret-value".to_owned())
        );
        let defaults = BrokerSettings::from_vars(&vars(&[])).unwrap();
        assert!(!defaults.ibkr_enabled && defaults.sinopac_simulation);
        assert_eq!(defaults, BrokerSettings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Checks that inconsistent values fail at startup (Python
    /// `test_securities_settings_reject_inconsistent_values`).
    #[test]
    fn settings_reject_inconsistent_values() {
        for pairs in [
            vec![("JOSEPH_IBKR_PORT", "4001")],
            vec![("JOSEPH_IBKR_PORT", "4002"), ("JOSEPH_IBKR_PAPER", "false")],
            vec![("JOSEPH_SINOPAC_API_KEY_FILE", "/nonexistent/joseph/secret")],
            vec![("JOSEPH_IBKR_PORT", "x")],
        ] {
            let error = BrokerSettings::from_vars(&vars(&pairs)).unwrap_err();
            assert!(error.contains("JOSEPH_"), "{error}");
        }
    }
}
