// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Alert settings, read from the Python Market service's variables
//! (`platform/config.py`) so one deployment configures both services.
//!
//! Secrets (`JOSEPH_TELEGRAM_BOT_TOKEN`, `JOSEPH_LINE_CHANNEL_TOKEN`,
//! `JOSEPH_WEBHOOK_SECRET`, `JOSEPH_SMTP_PASSWORD`,
//! `JOSEPH_WHATSAPP_ACCESS_TOKEN`, `JOSEPH_WEB_PUSH_PRIVATE_KEY`) may also
//! come from the file named by `NAME_FILE`; `NAME` wins when both are set.
//! `JOSEPH_MARKET_ENV_FILE` may name a dotenv file whose alert variables
//! (and their `_FILE` forms) fill in what the environment leaves unset.
//! Secrets never appear in `Debug` output or error messages.

use std::{collections::BTreeMap, fmt, path::Path, time::Duration};

/// Alert variables a `JOSEPH_MARKET_ENV_FILE` may set (Python
/// `_ALERT_ENV_NAMES` without the script and MCP settings).
const ENV_FILE_NAMES: [&str; 16] = [
    "JOSEPH_TELEGRAM_BOT_TOKEN",
    "JOSEPH_LINE_CHANNEL_TOKEN",
    "JOSEPH_WEBHOOK_SECRET",
    "JOSEPH_SMTP_HOST",
    "JOSEPH_SMTP_PORT",
    "JOSEPH_SMTP_FROM",
    "JOSEPH_SMTP_USERNAME",
    "JOSEPH_SMTP_PASSWORD",
    "JOSEPH_WHATSAPP_ACCESS_TOKEN",
    "JOSEPH_WHATSAPP_PHONE_NUMBER_ID",
    "JOSEPH_WHATSAPP_TEMPLATE",
    "JOSEPH_WHATSAPP_LANGUAGE",
    "JOSEPH_WHATSAPP_API_VERSION",
    "JOSEPH_WEB_PUSH_PRIVATE_KEY",
    "JOSEPH_WEB_PUSH_PUBLIC_KEY",
    "JOSEPH_WEB_PUSH_CONTACT",
];

/// WhatsApp Cloud API credentials.
#[derive(Clone)]
pub struct WhatsAppSettings {
    /// Business access token (secret).
    pub token: String,
    /// Numeric sending phone number id.
    pub phone_id: String,
    /// Approved one-parameter template.
    pub template: String,
    /// Template locale.
    pub language: String,
    /// Graph API version.
    pub version: String,
}

/// VAPID key pair and contact of Web Push.
#[derive(Clone)]
pub struct WebPushSettings {
    /// Base64url raw P-256 private key (secret).
    pub private_key: String,
    /// Matching base64url public key.
    pub public_key: String,
    /// `mailto:` or `https://` contact.
    pub contact: String,
}

/// SMTP server of e-mail alerts.
#[derive(Clone)]
pub struct SmtpSettings {
    /// Host.
    pub host: String,
    /// Port, default 587.
    pub port: u16,
    /// Sender address.
    pub from: String,
    /// Login user.
    pub username: Option<String>,
    /// Login password (secret).
    pub password: Option<String>,
}

/// Every alert setting of the Market service.
#[derive(Clone)]
pub struct AlertSettings {
    /// Pause between outbox passes (`JOSEPH_ALERT_INTERVAL_S`, default 2 s,
    /// at least 0.5 s).
    pub interval: Duration,
    /// Shortest time between two script rounds of one live alert series
    /// (`JOSEPH_ALERT_LIVE_INTERVAL_S`, default 1 s, at least 0.1 s).
    pub live_interval: Duration,
    /// Live alert script runs that may execute at once
    /// (`JOSEPH_ALERT_LIVE_CONCURRENCY`, default 2, 1 to 32).
    pub live_concurrency: usize,
    /// Telegram bot token (`JOSEPH_TELEGRAM_BOT_TOKEN`).
    pub telegram_bot_token: Option<String>,
    /// LINE channel token (`JOSEPH_LINE_CHANNEL_TOKEN`).
    pub line_channel_token: Option<String>,
    /// Webhook HMAC secret (`JOSEPH_WEBHOOK_SECRET`).
    pub webhook_secret: Option<String>,
    /// SMTP server (`JOSEPH_SMTP_HOST` and `JOSEPH_SMTP_FROM` enable it).
    pub smtp: Option<SmtpSettings>,
    /// WhatsApp (`JOSEPH_WHATSAPP_ACCESS_TOKEN`, `_PHONE_NUMBER_ID` and
    /// `_TEMPLATE` enable it).
    pub whatsapp: Option<WhatsAppSettings>,
    /// Web Push (`JOSEPH_WEB_PUSH_PRIVATE_KEY`, `_PUBLIC_KEY` and `_CONTACT`
    /// enable it).
    pub web_push: Option<WebPushSettings>,
    /// Service token of the Execution service (`JOSEPH_SERVICE_TOKEN`).
    pub service_token: Option<String>,
    /// Execution service base URL (`JOSEPH_EXECUTION_URL`).
    pub execution_url: String,
    /// Whether PAPER/SHADOW entries are forwarded (`JOSEPH_FORWARD_SIGNALS`).
    pub forward_signals: bool,
}

impl Default for AlertSettings {
    /// Returns settings without any external channel.
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            live_interval: Duration::from_secs(1),
            live_concurrency: 2,
            telegram_bot_token: None,
            line_channel_token: None,
            webhook_secret: None,
            smtp: None,
            whatsapp: None,
            web_push: None,
            service_token: None,
            execution_url: "http://localhost:8100".into(),
            forward_signals: true,
        }
    }
}

impl fmt::Debug for AlertSettings {
    /// Writes the configured channels without any secret.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = |value: bool| if value { "***" } else { "None" };
        formatter
            .debug_struct("AlertSettings")
            .field("interval", &self.interval)
            .field("live_interval", &self.live_interval)
            .field("live_concurrency", &self.live_concurrency)
            .field(
                "telegram_bot_token",
                &set(self.telegram_bot_token.is_some()),
            )
            .field(
                "line_channel_token",
                &set(self.line_channel_token.is_some()),
            )
            .field("webhook_secret", &set(self.webhook_secret.is_some()))
            .field("smtp_host", &self.smtp.as_ref().map(|smtp| &smtp.host))
            .field("whatsapp", &set(self.whatsapp.is_some()))
            .field("web_push", &set(self.web_push.is_some()))
            .field("service_token", &set(self.service_token.is_some()))
            .field("execution_url", &self.execution_url)
            .field("forward_signals", &self.forward_signals)
            .finish()
    }
}

/// Parses the dotenv `text` into its assignments (python-dotenv without
/// interpolation): `KEY=value`, optional `export `, `#` comments, and
/// single- or double-quoted values.
pub fn parse_dotenv(text: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\''))
        {
            inner.to_owned()
        } else if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            inner
                .replace("\\n", "\n")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
        } else {
            value
                .split_once(" #")
                .map_or(value, |(value, _)| value)
                .trim()
                .to_owned()
        };
        values.insert(key.trim().to_owned(), value);
    }
    values
}

/// Variables as the Python settings see them: the environment over the
/// alert entries of `JOSEPH_MARKET_ENV_FILE`.
struct Source<F> {
    /// Environment lookup.
    lookup: F,
    /// Selected dotenv entries.
    file: BTreeMap<String, String>,
}

impl<F: Fn(&str) -> Option<String>> Source<F> {
    /// Returns the value of `name`, from the environment first.
    fn get(&self, name: &str) -> Option<String> {
        (self.lookup)(name).or_else(|| self.file.get(name).cloned())
    }

    /// Returns the non-empty value of `name`.
    fn nonempty(&self, name: &str) -> Option<String> {
        self.get(name).filter(|value| !value.is_empty())
    }

    /// Reads secret `name` from `NAME` or the file named by `NAME_FILE`
    /// (Python `secret_value`), stripped.
    fn secret(&self, name: &str) -> Result<Option<String>, String> {
        let mut value = self.get(name).unwrap_or_default().trim().to_owned();
        if value.is_empty()
            && let Some(path) = self
                .get(&format!("{name}_FILE"))
                .filter(|path| !path.is_empty())
        {
            value = std::fs::read_to_string(Path::new(&path))
                .map_err(|_| format!("{name}_FILE is not readable"))?
                .trim()
                .to_owned();
        }
        Ok((!value.is_empty()).then_some(value))
    }
}

/// Returns whether `text` fully matches `v[0-9]{1,2}\.[0-9]{1,2}`.
fn valid_version(text: &str) -> bool {
    let digits =
        |part: &str| (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    text.strip_prefix('v')
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(major, minor)| digits(major) && digits(minor))
}

/// Returns whether `text` fully matches `[a-z][a-z0-9_]{0,511}`.
fn valid_template(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && text.len() <= 512
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl AlertSettings {
    /// Reads the settings from the process environment.
    ///
    /// # Errors
    ///
    /// Returns which variable is invalid or which secret file is unreadable.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the settings through `lookup`.
    ///
    /// # Errors
    ///
    /// Returns which variable is invalid or which secret file is unreadable.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut file = BTreeMap::new();
        if let Some(path) = lookup("JOSEPH_MARKET_ENV_FILE").filter(|path| !path.trim().is_empty())
        {
            let text = std::fs::read_to_string(path.trim())
                .map_err(|_| "JOSEPH_MARKET_ENV_FILE is not readable".to_owned())?;
            file = parse_dotenv(&text)
                .into_iter()
                .filter(|(key, _)| {
                    let base = key.strip_suffix("_FILE").unwrap_or(key);
                    ENV_FILE_NAMES.contains(&key.as_str()) || ENV_FILE_NAMES.contains(&base)
                })
                .collect();
        }
        let source = Source { lookup, file };
        let interval: f64 = match source.get("JOSEPH_ALERT_INTERVAL_S") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_ALERT_INTERVAL_S must be a number".to_owned())?,
            None => 2.0,
        };
        let live_interval: f64 = match source.get("JOSEPH_ALERT_LIVE_INTERVAL_S") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_ALERT_LIVE_INTERVAL_S must be a number".to_owned())?,
            None => 1.0,
        };
        let live_concurrency: i64 = match source.get("JOSEPH_ALERT_LIVE_CONCURRENCY") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_ALERT_LIVE_CONCURRENCY must be an integer".to_owned())?,
            None => 2,
        };
        let phone_id = source.nonempty("JOSEPH_WHATSAPP_PHONE_NUMBER_ID");
        if phone_id
            .as_ref()
            .is_some_and(|id| !id.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Err("JOSEPH_WHATSAPP_PHONE_NUMBER_ID must contain ASCII digits".into());
        }
        let version = source
            .get("JOSEPH_WHATSAPP_API_VERSION")
            .unwrap_or_else(|| "v27.0".into());
        if !valid_version(&version) {
            return Err("invalid JOSEPH_WHATSAPP_API_VERSION".into());
        }
        let template = source.nonempty("JOSEPH_WHATSAPP_TEMPLATE");
        if template.as_ref().is_some_and(|name| !valid_template(name)) {
            return Err("invalid JOSEPH_WHATSAPP_TEMPLATE".into());
        }
        let whatsapp_token = source.secret("JOSEPH_WHATSAPP_ACCESS_TOKEN")?;
        let whatsapp = match (whatsapp_token, phone_id, template) {
            (Some(token), Some(phone_id), Some(template)) => Some(WhatsAppSettings {
                token,
                phone_id,
                template,
                language: source
                    .get("JOSEPH_WHATSAPP_LANGUAGE")
                    .unwrap_or_else(|| "en_US".into()),
                version,
            }),
            _ => None,
        };
        let web_push = match (
            source.secret("JOSEPH_WEB_PUSH_PRIVATE_KEY")?,
            source.nonempty("JOSEPH_WEB_PUSH_PUBLIC_KEY"),
            source.nonempty("JOSEPH_WEB_PUSH_CONTACT"),
        ) {
            (Some(private_key), Some(public_key), Some(contact)) => Some(WebPushSettings {
                private_key,
                public_key,
                contact,
            }),
            _ => None,
        };
        let port = match source.get("JOSEPH_SMTP_PORT") {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SMTP_PORT must be a port number".to_owned())?,
            None => 587,
        };
        let password = source.secret("JOSEPH_SMTP_PASSWORD")?;
        let smtp = match (
            source.nonempty("JOSEPH_SMTP_HOST"),
            source.nonempty("JOSEPH_SMTP_FROM"),
        ) {
            (Some(host), Some(from)) => Some(SmtpSettings {
                host,
                port,
                from,
                username: source.nonempty("JOSEPH_SMTP_USERNAME"),
                password,
            }),
            _ => None,
        };
        let forward = source.get("JOSEPH_FORWARD_SIGNALS");
        Ok(Self {
            interval: Duration::from_secs_f64(if interval.is_finite() {
                interval.max(0.5)
            } else {
                2.0
            }),
            live_interval: Duration::from_secs_f64(if live_interval.is_finite() {
                live_interval.max(0.1)
            } else {
                1.0
            }),
            live_concurrency: live_concurrency.clamp(1, 32) as usize,
            telegram_bot_token: source.secret("JOSEPH_TELEGRAM_BOT_TOKEN")?,
            line_channel_token: source.secret("JOSEPH_LINE_CHANNEL_TOKEN")?,
            webhook_secret: source.secret("JOSEPH_WEBHOOK_SECRET")?,
            smtp,
            whatsapp,
            web_push,
            service_token: source.nonempty("JOSEPH_SERVICE_TOKEN"),
            execution_url: source
                .get("JOSEPH_EXECUTION_URL")
                .unwrap_or_else(|| "http://localhost:8100".into())
                .trim_end_matches('/')
                .to_owned(),
            forward_signals: match forward.as_deref().map(str::trim) {
                None | Some("") => true,
                Some(value) => ["1", "true", "yes", "on"].contains(&value.to_lowercase().as_str()),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads Python's variables, secret files and the env file whitelist.
    #[test]
    fn reads_python_variables() {
        let dir =
            std::env::temp_dir().join(format!("joseph-alert-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let secret = dir.join("line");
        std::fs::write(&secret, " line-token \n").unwrap();
        let env_file = dir.join("market.env");
        std::fs::write(
            &env_file,
            "# alerts\nexport JOSEPH_SMTP_HOST=smtp.test\nJOSEPH_SMTP_FROM='a@b.co'\n\
             JOSEPH_SMTP_PORT=2525 # comment\nJOSEPH_EXECUTION_URL=http://elsewhere\n",
        )
        .unwrap();
        let vars: BTreeMap<String, String> = [
            ("JOSEPH_TELEGRAM_BOT_TOKEN", " tg "),
            ("JOSEPH_LINE_CHANNEL_TOKEN_FILE", secret.to_str().unwrap()),
            ("JOSEPH_MARKET_ENV_FILE", env_file.to_str().unwrap()),
            ("JOSEPH_WHATSAPP_ACCESS_TOKEN", "wa"),
            ("JOSEPH_WHATSAPP_PHONE_NUMBER_ID", "123"),
            ("JOSEPH_WHATSAPP_TEMPLATE", "joseph_alert"),
            ("JOSEPH_ALERT_INTERVAL_S", "0.1"),
            ("JOSEPH_FORWARD_SIGNALS", "off"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        let settings = AlertSettings::from_lookup(|name| vars.get(name).cloned()).unwrap();
        assert_eq!(settings.telegram_bot_token.as_deref(), Some("tg"));
        assert_eq!(settings.line_channel_token.as_deref(), Some("line-token"));
        let smtp = settings.smtp.as_ref().unwrap();
        assert_eq!(
            (smtp.host.as_str(), smtp.port, smtp.from.as_str()),
            ("smtp.test", 2525, "a@b.co")
        );
        // Only alert variables come from the env file.
        assert_eq!(settings.execution_url, "http://localhost:8100");
        assert_eq!(settings.whatsapp.as_ref().unwrap().version, "v27.0");
        assert_eq!(settings.interval, Duration::from_millis(500));
        assert!(!settings.forward_signals);
        let debug = format!("{settings:?}");
        assert!(!debug.contains("tg\"") && !debug.contains("line-token"));
        let bad = |name: &str, value: &str| {
            AlertSettings::from_lookup(|key| (key == name).then(|| value.to_owned())).unwrap_err()
        };
        assert_eq!(
            bad("JOSEPH_WHATSAPP_API_VERSION", "27"),
            "invalid JOSEPH_WHATSAPP_API_VERSION"
        );
        assert_eq!(
            bad("JOSEPH_WEBHOOK_SECRET_FILE", "/nonexistent"),
            "JOSEPH_WEBHOOK_SECRET_FILE is not readable"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
