// SPDX-License-Identifier: MIT
//! The desktop shell's own settings file.
//!
//! `settings.json` in the platform config folder holds where the UI comes
//! from, the window's background behavior, update preferences and the
//! agent bridge switch. It never holds a secret: session tokens live in the
//! OS keychain ([`crate::keychain`]). Unknown fields are ignored and
//! missing ones take their defaults, so older and newer versions can share
//! the file.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agent::AgentSettings;
use crate::ui_source::UiSource;

/// The file name of the settings inside the config folder.
pub const FILE_NAME: &str = "settings.json";

/// The user's update preferences and history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Holds the signed manifest URL, or `None` for the build's default.
    pub feed_url: Option<String>,
    /// Holds the release channel followed.
    pub channel: String,
    /// Holds whether the shell checks at start without being asked. Off by
    /// default: a check contacts the feed.
    pub check_automatically: bool,
    /// Holds the release time of the newest manifest accepted, against
    /// replays.
    pub last_seen_released_at_ms: Option<i64>,
    /// Holds versions the user declined or that were rolled back.
    pub skipped_versions: Vec<String>,
}

impl Default for UpdateSettings {
    /// Returns the stable channel with automatic checks off.
    fn default() -> UpdateSettings {
        UpdateSettings {
            feed_url: None,
            channel: "stable".into(),
            check_automatically: false,
            last_seen_released_at_ms: None,
            skipped_versions: Vec::new(),
        }
    }
}

/// Everything the shell remembers between runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopSettings {
    /// Holds where the UI is loaded from.
    pub ui: UiSource,
    /// Holds whether closing the window keeps the app running in the tray.
    pub background_on_close: bool,
    /// Holds the update preferences.
    pub updates: UpdateSettings,
    /// Holds the local agent bridge settings.
    pub agent: AgentSettings,
}

impl Default for DesktopSettings {
    /// Returns the defaults: the local development UI, background mode on,
    /// manual update checks, agent bridge off.
    fn default() -> DesktopSettings {
        DesktopSettings {
            ui: UiSource::default(),
            background_on_close: true,
            updates: UpdateSettings::default(),
            agent: AgentSettings::default(),
        }
    }
}

impl DesktopSettings {
    /// Reads the settings at `path`; a missing or unreadable file gives the
    /// defaults, so a damaged file never keeps the app from starting.
    pub fn load(path: &Path) -> DesktopSettings {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes `self` to `path` through a temporary file and a rename,
    /// creating the folder.
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] when the file cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.partial");
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks defaults, round trip and tolerance of damaged files.
    #[test]
    fn settings_round_trip_and_tolerate_damage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested").join(FILE_NAME);
        assert_eq!(DesktopSettings::load(&path), DesktopSettings::default());
        let mut settings = DesktopSettings::default();
        settings.agent.enabled = true;
        settings.agent.kind = crate::agent::AgentKind::Hermes;
        settings.agent.hermes_profile = Some("night-desk".into());
        settings.ui = UiSource::AssetDir("/opt/joseph/ui".into());
        settings.save(&path).expect("saves");
        assert_eq!(DesktopSettings::load(&path), settings);
        fs::write(&path, "{ damaged").expect("writes");
        assert_eq!(DesktopSettings::load(&path), DesktopSettings::default());
        fs::write(&path, r#"{"background_on_close":false,"future":1}"#).expect("writes");
        let partial = DesktopSettings::load(&path);
        assert!(!partial.background_on_close);
        assert!(!partial.agent.enabled);
        // An older file without the Hermes fields loads with the defaults.
        assert_eq!(partial.agent.hermes_profile, None);
        assert_eq!(partial.agent.kind, crate::agent::AgentKind::ClaudeCode);
    }

    /// Checks that the defaults keep risky features off.
    #[test]
    fn risky_features_default_off() {
        let settings = DesktopSettings::default();
        assert!(!settings.agent.enabled);
        assert!(!settings.updates.check_automatically);
        let json = serde_json::to_string(&settings).expect("serializes");
        assert!(!json.to_ascii_lowercase().contains("token"));
    }
}
