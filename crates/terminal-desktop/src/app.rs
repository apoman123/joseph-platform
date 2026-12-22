// SPDX-License-Identifier: MIT
//! The Tauri application (feature `gui`).
//!
//! Two windows:
//!
//! - `main` hosts the Terminal UI from a URL or an asset folder
//!   ([`crate::ui_source`]). Its origin may call a small set of commands:
//!   desktop info, the read-only agent status, the chat-session surface,
//!   session tokens, workspace file dialogs and handoff. It is web
//!   content, possibly remote, so it can never turn on the agent bridge,
//!   install an update or change settings.
//! - `panel` is the shell's own local page (`desktop-ui/`): workspace
//!   handoff, updates, background mode and the local agent bridge. It may
//!   call every command. Turning the agent bridge on and installing an
//!   update each ask the user again in a native dialog.
//!
//! The app has a tray icon (show, hide, import, desktop panel, quit), keeps
//! running in the tray when the window is closed if background mode is on,
//! runs as a single instance (a second launch hands its deep links and
//! files to the first) and registers the `joseph://` scheme.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tauri::ipc::CapabilityBuilder;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{DownloadEvent, PageLoadEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_deep_link::DeepLinkExt as _;
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};

use crate::agent::{
    self, AgentBridge, AgentKind, AgentOutput, AgentSettings, ChatState, SessionRuntime,
};
use crate::chat_session::{self, ChatSendReceipt};
use crate::deep_link::{LaunchRequest, parse_launch_args, parse_link};
use crate::handoff::{self, HandoffOffer, PairingCode};
use crate::keychain::{OsKeychain, SessionKind, SessionToken, SessionVault};
use crate::keys::{current_platform, platform_id};
use crate::settings::{self, DesktopSettings};
use crate::ui_source::{self, ASSET_SCHEME, UiSource};
use crate::update::install::{self, Installer, TrialOutcome};
use crate::update::package::{self, Installation};
use crate::update::{self, CheckOutcome, FeedCheck, UpdateOffer};
use crate::workspace_file::{self, WorkspaceFile};

/// The label of the Terminal window.
const MAIN: &str = "main";

/// The label of the desktop panel window.
const PANEL: &str = "panel";

/// The update feed used when the settings name none; empty means updates
/// are not configured for this build.
const DEFAULT_FEED_URL: &str = match option_env!("JOSEPH_UPDATE_FEED_URL") {
    Some(url) => url,
    None => "",
};

/// The pinned update keys (comma-separated base64), set when building a
/// release; a build without them cannot install updates.
const UPDATE_PUBLIC_KEYS: &str = match option_env!("JOSEPH_UPDATE_PUBLIC_KEYS") {
    Some(keys) => keys,
    None => "",
};

/// How long a new version has to report a healthy start.
const TRIAL_DEADLINE: Duration = Duration::from_secs(90);

/// How long a handoff offer stays open.
const HANDOFF_DEADLINE: Duration = Duration::from_secs(300);

/// The per-read and per-write timeout of a handoff connection.
const HANDOFF_IO_TIMEOUT: Duration = Duration::from_secs(20);

/// The commands the Terminal window may call.
const TERMINAL_COMMANDS: &[&str] = &[
    "desktop_info",
    "agent_status",
    "agent_session_start",
    "agent_session_send",
    "agent_session_stop",
    "agent_session_state",
    "agent_acp_status",
    "agent_acp_start",
    "agent_acp_send",
    "agent_acp_stop",
    "agent_acp_state",
    "agent_acp_close",
    "agent_acp_set_mode",
    "agent_acp_policy",
    "agent_permission_respond",
    "session_token_get",
    "session_token_set",
    "session_token_clear",
    "workspace_import",
    "workspace_export",
    "handoff_offer",
    "handoff_receive",
];

/// The commands only the desktop panel may call, on top of the Terminal's.
const PANEL_COMMANDS: &[&str] = &[
    "settings_get",
    "settings_update",
    "update_check",
    "update_offered",
    "update_install",
    "update_decline",
    "agent_enable",
    "agent_run",
    "workspace_import_file",
    "deliver_workspace",
];

/// The shell's state shared by commands and event handlers.
struct Shell {
    /// Holds the settings file path.
    settings_path: PathBuf,
    /// Holds the current settings.
    settings: Mutex<DesktopSettings>,
    /// Holds the session token store.
    vault: Arc<SessionVault<OsKeychain>>,
    /// Holds the offer shown to the user, if any.
    offer: Mutex<Option<UpdateOffer>>,
    /// Holds the staged-install manager.
    installer: Installer,
    /// Holds the empty folder the agent CLI runs in.
    agent_dir: PathBuf,
    /// Holds the chat-session runtime registry, rebuilt on settings change.
    sessions: chat_session::SessionRegistry,
    /// Holds the folder every chat session runs in, one per chat.
    sessions_dir: PathBuf,
    /// Holds the ACP host registry (the hermes approval transport),
    /// rebuilt on settings change.
    acp: agent::AcpRegistry,
    /// Holds the HTTP client for the update feed.
    http: reqwest::Client,
}

impl Shell {
    /// Returns a copy of the settings.
    fn settings(&self) -> DesktopSettings {
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Applies `change` to the settings and saves them; returns the result.
    fn change_settings(
        &self,
        change: impl FnOnce(&mut DesktopSettings),
    ) -> Result<DesktopSettings, String> {
        let mut settings = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut settings);
        settings
            .save(&self.settings_path)
            .map_err(|e| e.to_string())?;
        Ok(settings.clone())
    }

    /// Returns the session runtime for the current agent settings,
    /// rebuilding it when the settings changed since the last call (the
    /// chat-to-id maps are dropped; the CLIs' own sessions survive, and
    /// a turn already running finishes on the runtime it started on).
    fn session_runtime(&self) -> Arc<SessionRuntime> {
        self.sessions.runtime(&self.settings().agent)
    }

    /// Returns the ACP host for the current agent settings, rebuilding
    /// it when the settings changed since the last call (the old server
    /// dies with the rebuild; hermes's session store survives and the
    /// fresh host re-attaches the chats with `session/load`).
    fn acp_host(&self) -> Arc<agent::AcpHost> {
        self.acp.host(&self.settings().agent)
    }
}

/// Builds the ACP sink that pushes the host's events to the windows:
/// the normalized turn events go through the existing B2 channel
/// ([`chat_session::AGENT_EVENT`]); the approval ask, its resolution,
/// the usage/plan/mode info, the chat state snapshots and the server
/// lifecycle go through their own events on the same scheme. The
/// callback runs on the host's reader thread: emitting is a
/// serialize-and-dispatch, it neither panics nor blocks.
fn acp_sink(app: &AppHandle) -> agent::AcpSink {
    let app = app.clone();
    Arc::new(move |event: &agent::AcpEvent| match event {
        agent::AcpEvent::TurnEvent { chat_id, event } => {
            let _ = tauri::Emitter::emit(
                &app,
                chat_session::AGENT_EVENT,
                chat_session::ChatEvent {
                    chat_id: chat_id.clone(),
                    event: event.clone(),
                },
            );
        }
        agent::AcpEvent::PermissionRequest { chat_id, request } => {
            let _ = tauri::Emitter::emit(
                &app,
                agent::ACP_PERMISSION_REQUEST,
                agent::PermissionRequestEvent {
                    chat_id: chat_id.clone(),
                    request: request.clone(),
                },
            );
        }
        agent::AcpEvent::PermissionResolved {
            chat_id,
            request_id,
            resolution,
        } => {
            let _ = tauri::Emitter::emit(
                &app,
                agent::ACP_PERMISSION_RESOLVED,
                agent::PermissionResolvedEvent {
                    chat_id: chat_id.clone(),
                    request_id: *request_id,
                    resolution: resolution.clone(),
                },
            );
        }
        agent::AcpEvent::Info { chat_id, update } => {
            let _ = tauri::Emitter::emit(
                &app,
                agent::ACP_INFO,
                agent::AcpInfoEvent {
                    chat_id: chat_id.clone(),
                    update: update.clone(),
                },
            );
        }
        agent::AcpEvent::Session { chat_id, state } => {
            let _ = tauri::Emitter::emit(
                &app,
                agent::ACP_SESSION,
                agent::AcpSessionEvent {
                    chat_id: chat_id.clone(),
                    state: state.clone(),
                },
            );
        }
        agent::AcpEvent::Server(lifecycle) => {
            let _ = tauri::Emitter::emit(
                &app,
                agent::ACP_SERVER,
                agent::AcpServerEventPayload {
                    event: lifecycle.into(),
                },
            );
        }
    })
}

/// Facts about the shell the Terminal UI adapts to.
#[derive(Serialize)]
struct DesktopInfo {
    /// Holds `windows`, `linux` or `macos`.
    platform: &'static str,
    /// Holds the app version (the bundle's, from `tauri.conf.json` or the
    /// crate).
    version: String,
    /// Holds the primary modifier's label, `Cmd` or `Ctrl`.
    primary_modifier: &'static str,
    /// Holds whether browser-reserved chords reach the page (always true on
    /// desktop, so the UI keeps those bindings instead of Web alternatives).
    keeps_browser_reserved_keys: bool,
}

/// Returns the version of the running app.
fn app_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Returns the desktop facts.
fn desktop_info_value(app: &AppHandle) -> DesktopInfo {
    let platform = current_platform();
    DesktopInfo {
        platform: platform_id(platform),
        version: app_version(app),
        primary_modifier: if platform_id(platform) == "macos" {
            "Cmd"
        } else {
            "Ctrl"
        },
        keeps_browser_reserved_keys: true,
    }
}

/// Returns the desktop facts to the UI.
#[tauri::command]
fn desktop_info(app: AppHandle) -> DesktopInfo {
    desktop_info_value(&app)
}

/// Runs `job` with the session vault on a blocking worker thread: keychain
/// calls may wait on D-Bus or an OS prompt and must not block the UI thread.
async fn with_vault<T: Send + 'static>(
    shell: &Shell,
    job: impl FnOnce(&SessionVault<OsKeychain>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let vault = Arc::clone(&shell.vault);
    tauri::async_runtime::spawn_blocking(move || job(&vault))
        .await
        .map_err(|e| e.to_string())?
}

/// Returns the stored `kind` session token for `origin`.
#[tauri::command]
async fn session_token_get(
    shell: State<'_, Shell>,
    kind: SessionKind,
    origin: String,
) -> Result<Option<String>, String> {
    with_vault(&shell, move |vault| {
        vault
            .token(kind, &origin)
            .map(|t| t.map(|t| t.expose().to_string()))
            .map_err(|e| e.to_string())
    })
    .await
}

/// Stores `token` as the `kind` session token for `origin` in the keychain.
#[tauri::command]
async fn session_token_set(
    shell: State<'_, Shell>,
    kind: SessionKind,
    origin: String,
    token: String,
) -> Result<(), String> {
    let token = SessionToken::new(token).map_err(|e| e.to_string())?;
    with_vault(&shell, move |vault| {
        vault
            .store(kind, &origin, &token)
            .map_err(|e| e.to_string())
    })
    .await
}

/// Removes the `kind` session token for `origin`.
#[tauri::command]
async fn session_token_clear(
    shell: State<'_, Shell>,
    kind: SessionKind,
    origin: String,
) -> Result<(), String> {
    with_vault(&shell, move |vault| {
        vault.clear(kind, &origin).map_err(|e| e.to_string())
    })
    .await
}

/// Shows the native open dialog and returns the chosen workspace file, or
/// `None` when the user cancels.
fn pick_workspace(app: &AppHandle) -> Result<Option<WorkspaceFile>, String> {
    let Some(chosen) = app
        .dialog()
        .file()
        .set_title("Import workspace")
        .add_filter("Joseph workspace", &["json"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = chosen.into_path().map_err(|e| e.to_string())?;
    workspace_file::read_file(&path)
        .map_err(|e| e.to_string())?
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Lets the user choose a workspace file and returns it to the UI.
#[tauri::command]
async fn workspace_import(app: AppHandle) -> Result<Option<WorkspaceFile>, String> {
    tauri::async_runtime::spawn_blocking(move || pick_workspace(&app))
        .await
        .map_err(|e| e.to_string())?
}

/// Lets the user choose a workspace file from the panel and imports it into
/// the Terminal window.
#[tauri::command]
async fn workspace_import_file(app: AppHandle) -> Result<bool, String> {
    let handle = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || pick_workspace(&handle))
        .await
        .map_err(|e| e.to_string())??;
    match picked {
        Some(file) => deliver_import(&app, &file).map(|()| true),
        None => Ok(false),
    }
}

/// Imports the workspace `text` (from a handoff) into the Terminal window.
#[tauri::command]
fn deliver_workspace(app: AppHandle, text: String) -> Result<(), String> {
    let file = workspace_file::classify(&text).map_err(|e| e.to_string())?;
    deliver_import(&app, &file)
}

/// Shows the native save dialog and writes the workspace `text`; returns
/// the path written, or `None` when the user cancels.
#[tauri::command]
async fn workspace_export(
    app: AppHandle,
    text: String,
    file_name: Option<String>,
) -> Result<Option<String>, String> {
    workspace_file::classify(&text).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(chosen) = app
            .dialog()
            .file()
            .set_title("Export workspace")
            .add_filter("Joseph workspace", &["json"])
            .set_file_name(file_name.unwrap_or_else(|| workspace_file::DEFAULT_FILE_NAME.into()))
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = chosen.into_path().map_err(|e| e.to_string())?;
        workspace_file::write_file(&path, &text).map_err(|e| e.to_string())?;
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the sender shows the user for a handoff.
#[derive(Serialize)]
struct HandoffTicket {
    /// Holds the code to type on the other computer, as `123 456`.
    code: String,
    /// Holds the address to type on the other computer, `ip:port`.
    address: String,
}

/// Offers the workspace `text` to another instance on the LAN; the result
/// arrives as the `joseph-desktop://handoff-finished` event.
#[tauri::command]
fn handoff_offer(app: AppHandle, text: String) -> Result<HandoffTicket, String> {
    workspace_file::classify(&text).map_err(|e| e.to_string())?;
    // Listen on the LAN interface only, never on every interface.
    let offer =
        HandoffOffer::open((handoff::lan_address(), 0).into()).map_err(|e| e.to_string())?;
    let ticket = HandoffTicket {
        code: offer.code().display(),
        address: offer.local_addr().map_err(|e| e.to_string())?.to_string(),
    };
    std::thread::spawn(move || {
        let result = offer
            .serve(text.as_bytes(), HANDOFF_DEADLINE, HANDOFF_IO_TIMEOUT)
            .map(|peer| peer.to_string())
            .map_err(|e| e.to_string());
        // The event is informational; a closed window is fine.
        let _ = tauri::Emitter::emit(&app, "joseph-desktop://handoff-finished", result);
    });
    Ok(ticket)
}

/// Receives a workspace from the instance at `address` with `code`.
#[tauri::command]
async fn handoff_receive(address: String, code: String) -> Result<WorkspaceFile, String> {
    let addr: std::net::SocketAddr = address
        .trim()
        .parse()
        .map_err(|_| format!("`{address}` is not an address such as 192.168.1.20:52000"))?;
    let code = PairingCode::parse(&code).map_err(|e| e.to_string())?;
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        handoff::receive_from(addr, &code, HANDOFF_IO_TIMEOUT)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let text =
        String::from_utf8(bytes).map_err(|_| "the workspace is not UTF-8 text".to_string())?;
    workspace_file::classify(&text).map_err(|e| e.to_string())
}

/// Returns the settings.
#[tauri::command]
fn settings_get(shell: State<'_, Shell>) -> DesktopSettings {
    shell.settings()
}

/// Changes the background mode, automatic update checks and the agent
/// kind or path (not whether it is on; see [`agent_enable`]).
#[tauri::command]
fn settings_update(
    shell: State<'_, Shell>,
    background_on_close: Option<bool>,
    check_updates_automatically: Option<bool>,
    agent: Option<AgentSettings>,
) -> Result<DesktopSettings, String> {
    shell.change_settings(|s| {
        if let Some(value) = background_on_close {
            s.background_on_close = value;
        }
        if let Some(value) = check_updates_automatically {
            s.updates.check_automatically = value;
        }
        if let Some(agent) = agent {
            let enabled = s.agent.enabled;
            s.agent = AgentSettings { enabled, ..agent };
        }
    })
}

/// Turns the agent bridge on or off; turning it on asks the user in a
/// native dialog first.
#[tauri::command]
async fn agent_enable(
    app: AppHandle,
    shell: State<'_, Shell>,
    enabled: bool,
) -> Result<DesktopSettings, String> {
    if enabled {
        let kind = shell.settings().agent.kind;
        let handle = app.clone();
        let confirmed = tauri::async_runtime::spawn_blocking(move || {
            handle
                .dialog()
                .message(format!(
                    "Let Joseph run the {} command line tool installed on this computer when you ask it to? \
                     It runs with your own sign-in for that tool and receives no Joseph session tokens.",
                    kind.binary_name()
                ))
                .title("Turn on the local agent")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Turn on".into(),
                    "Cancel".into(),
                ))
                .blocking_show()
        })
        .await
        .map_err(|e| e.to_string())?;
        if !confirmed {
            return Ok(shell.settings());
        }
    }
    shell.change_settings(|s| s.agent.enabled = enabled)
}

/// Runs the agent CLI with `prompt`, if the user turned the bridge on.
#[tauri::command]
async fn agent_run(shell: State<'_, Shell>, prompt: String) -> Result<AgentOutput, String> {
    let bridge = AgentBridge::new(shell.settings().agent);
    let dir = shell.agent_dir.clone();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    tauri::async_runtime::spawn_blocking(move || bridge.run(&prompt, &dir, &env))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// The read-only agent status the Terminal's agent panel shows: the
/// settings' agent selection, projected without running anything.
#[derive(Serialize)]
struct AgentStatusInfo {
    /// Holds whether the user turned the bridge on.
    enabled: bool,
    /// Holds the backend name the web contract uses: `claude`, `codex`
    /// or `hermes`.
    kind: &'static str,
    /// Holds the Hermes profile name, or `None` for the CLI's default
    /// profile.
    hermes_profile: Option<String>,
    /// Holds the configured CLI path as text, or `None` to search `PATH`.
    binary: Option<String>,
    /// Holds the deadline for one run, in seconds.
    timeout_secs: u64,
}

/// Returns the web contract's name of `kind`: the desktop's own
/// serialization says `claude_code` where the contract says `claude`;
/// `codex` and `hermes` already match their executables' names.
fn agent_backend_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Hermes => "hermes",
    }
}

/// Projects the agent settings `agent` to the read-only status: a pure
/// view of the settings that never runs the CLI, never looks for the
/// binary and never touches the session vault.
fn agent_status_value(agent: &AgentSettings) -> AgentStatusInfo {
    AgentStatusInfo {
        enabled: agent.enabled,
        kind: agent_backend_name(agent.kind),
        hermes_profile: agent.hermes_profile.clone(),
        binary: agent.binary.as_ref().map(|path| path.display().to_string()),
        timeout_secs: agent.timeout_secs,
    }
}

/// Returns the read-only agent status to the Terminal window. Turning
/// the bridge on and running the CLI stay panel commands
/// ([`agent_enable`], [`agent_run`]).
#[tauri::command]
fn agent_status(shell: State<'_, Shell>) -> AgentStatusInfo {
    agent_status_value(&shell.settings().agent)
}

/// Starts the chat session `chat_id`: the chat gets its folder under
/// the shell's data directory, its parent-environment snapshot and its
/// `joseph-<chat-id>` session name, and the call fails now on
/// everything the first turn would hit (the bridge switch, the CLI,
/// the Hermes profile, the Codex backend). Starting a chat
/// that exists refreshes its folder and environment and keeps its
/// continuity, queue and turn count.
///
/// # Errors
///
/// Returns the runtime's message when the chat id, the bridge settings
/// or the CLI cannot host the chat.
#[tauri::command]
async fn agent_session_start(
    shell: State<'_, Shell>,
    chat_id: String,
) -> Result<ChatState, String> {
    let runtime = shell.session_runtime();
    let root = shell.sessions_dir.clone();
    let env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    tauri::async_runtime::spawn_blocking(move || {
        let workdir = chat_session::chat_workdir(&root, &chat_id).map_err(|e| e.to_string())?;
        runtime
            .start(&chat_id, &workdir, &env)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Sends `prompt` to the chat session `chat_id`; the turn runs off the
/// main thread and streams its parsed events as
/// `joseph-desktop://agent-event` while it runs. The result carries the
/// ran turn's outcome or the prompt's queue place: turns that drained
/// from the queue afterwards stream their events on the same channel
/// and arrive as `joseph-desktop://agent-turn-finished`, and a queued
/// turn that could not run as `joseph-desktop://agent-turn-failed`.
///
/// # Errors
///
/// Returns the runtime's message for a chat that was not started, a
/// prompt the CLI cannot take, or a turn that could not run; a nonzero
/// CLI exit is in the outcome, not an error.
#[tauri::command]
async fn agent_session_send(
    app: AppHandle,
    shell: State<'_, Shell>,
    chat_id: String,
    prompt: String,
) -> Result<ChatSendReceipt, String> {
    let runtime = shell.session_runtime();
    tauri::async_runtime::spawn_blocking(move || {
        let event_app = app.clone();
        let event_chat = chat_id.clone();
        let receipt = chat_session::drive_send(&runtime, &chat_id, &prompt, &move |event| {
            // The callback runs on the runtime's reader thread: emitting
            // is a serialize-and-dispatch, it neither panics nor blocks.
            let _ = tauri::Emitter::emit(
                &event_app,
                chat_session::AGENT_EVENT,
                chat_session::ChatEvent {
                    chat_id: event_chat.clone(),
                    event: event.clone(),
                },
            );
        })
        .map_err(|e| e.to_string())?;
        if matches!(receipt, ChatSendReceipt::Ran { .. }) {
            // Drain the queue on its own thread, so this call's result
            // is not delayed by queued turns; every completed queued
            // turn reports through the event channel.
            let drain_app = app;
            let drain_chat = chat_id;
            std::thread::spawn(move || {
                chat_session::drain_turns(
                    &runtime,
                    &drain_chat,
                    &|event| {
                        // A drained turn streams like a direct send:
                        // the same channel, the same payload. The
                        // callback runs on the runtime's reader thread.
                        let _ = tauri::Emitter::emit(
                            &drain_app,
                            chat_session::AGENT_EVENT,
                            chat_session::ChatEvent {
                                chat_id: drain_chat.clone(),
                                event: event.clone(),
                            },
                        );
                    },
                    &|outcome| {
                        let _ = tauri::Emitter::emit(
                            &drain_app,
                            chat_session::AGENT_TURN_FINISHED,
                            chat_session::ChatTurnFinished {
                                chat_id: drain_chat.clone(),
                                outcome: outcome.clone(),
                            },
                        );
                    },
                    &|error| {
                        let _ = tauri::Emitter::emit(
                            &drain_app,
                            chat_session::AGENT_TURN_FAILED,
                            chat_session::ChatTurnFailed {
                                chat_id: drain_chat.clone(),
                                error: error.to_string(),
                            },
                        );
                    },
                );
            });
        }
        Ok(receipt)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Stops the chat's running turn, best effort: the process is killed,
/// the turn's outcome carries its stopped flag, and queued prompts
/// stay queued. Returns whether a turn was running and was signalled.
#[tauri::command]
fn agent_session_stop(shell: State<'_, Shell>, chat_id: String) -> bool {
    let runtime = shell.session_runtime();
    runtime.stop(&chat_id)
}

/// Returns the chat session's state snapshot, or `null` when the chat
/// was never started, was forgotten, or a settings change rebuilt the
/// runtime and dropped its maps.
#[tauri::command]
fn agent_session_state(shell: State<'_, Shell>, chat_id: String) -> Option<ChatState> {
    let runtime = shell.session_runtime();
    runtime.state(&chat_id)
}

/// Returns the read-only ACP status: whether the hermes approval
/// transport's server runs, the handshake facts, the chats it knows and
/// the server's stderr tail. Never spawns anything.
#[tauri::command]
fn agent_acp_status(shell: State<'_, Shell>) -> agent::AcpStatus {
    shell.acp_host().status()
}

/// Starts the chat in the ACP transport: the hermes server spawns on
/// demand, the chat gets its folder under the shell's data directory and
/// an ACP session (`session/new`, or `session/load` re-attaching a
/// session that outlived the server). The turn stream, the approval
/// cards and the state transitions arrive on their event channels.
///
/// # Errors
///
/// Returns the host's message when the chat id, the bridge settings,
/// the CLI or the agent cannot host the chat.
#[tauri::command]
async fn agent_acp_start(
    shell: State<'_, Shell>,
    chat_id: String,
) -> Result<agent::AcpChatState, String> {
    let host = shell.acp_host();
    let root = shell.sessions_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let workdir = chat_session::chat_workdir(&root, &chat_id).map_err(|e| e.to_string())?;
        host.start(&chat_id, &workdir).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Sends `prompt` to the chat's ACP session and waits for the turn;
/// the agent's updates stream as [`chat_session::AGENT_EVENT`] events
/// while it runs, a dangerous command raises
/// [`agent::ACP_PERMISSION_REQUEST`], and the receipt carries the stop
/// reason and the token counts. The deadline pauses while an approval
/// card waits on the user.
///
/// # Errors
///
/// Returns the host's message for a chat that was not started, a
/// prompt the protocol cannot take, a server that went away (start the
/// chat again to re-attach) or a turn past its deadline (cancelled).
#[tauri::command]
async fn agent_acp_send(
    shell: State<'_, Shell>,
    chat_id: String,
    prompt: String,
) -> Result<agent::AcpTurnReceipt, String> {
    let host = shell.acp_host();
    tauri::async_runtime::spawn_blocking(move || {
        host.send(&chat_id, &prompt).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Cancels the chat's running turn over ACP (`session/cancel`), best
/// effort; queued prompts stay the agent's own queue. Returns whether
/// the chat had something to cancel.
#[tauri::command]
fn agent_acp_stop(shell: State<'_, Shell>, chat_id: String) -> bool {
    shell.acp_host().cancel(&chat_id)
}

/// Returns the chat's ACP state snapshot (phase, session id, mode,
/// counters), or `null` when the chat was never started or was closed.
#[tauri::command]
fn agent_acp_state(shell: State<'_, Shell>, chat_id: String) -> Option<agent::AcpChatState> {
    shell.acp_host().state(&chat_id)
}

/// Closes the chat's ACP session (`session/close`) and forgets it.
///
/// # Errors
///
/// Returns the host's message when the session could not be closed.
#[tauri::command]
async fn agent_acp_close(shell: State<'_, Shell>, chat_id: String) -> Result<bool, String> {
    let host = shell.acp_host();
    tauri::async_runtime::spawn_blocking(move || host.close(&chat_id).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

/// Switches the chat's ACP session mode (`default`, `accept_edits` or
/// `dont_ask`) — the panel's explicit user action; the host never
/// switches one on its own, and sensitive paths always ask in every
/// mode.
///
/// # Errors
///
/// Returns the host's message for an unknown mode, a chat that was not
/// started or an agent that refused.
#[tauri::command]
async fn agent_acp_set_mode(
    shell: State<'_, Shell>,
    chat_id: String,
    mode_id: String,
) -> Result<agent::AcpChatState, String> {
    let host = shell.acp_host();
    tauri::async_runtime::spawn_blocking(move || {
        host.set_mode(&chat_id, &mode_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Returns the profile's `approvals` settings for the panel to surface
/// (mode, timeout, the unattended knobs, the deny globs) — read from
/// the profile's `config.yaml`, never changed.
///
/// # Errors
///
/// Returns the settings reader's message when `$HOME` or the profile
/// name cannot locate the file.
#[tauri::command]
fn agent_acp_policy(shell: State<'_, Shell>) -> Result<agent::ApprovalsPolicy, String> {
    shell.acp_host().policy().map_err(|e| e.to_string())
}

/// Answers one pending approval card: `request_id` is the id the
/// [`agent::ACP_PERMISSION_REQUEST`] event carried, `option_id` one of
/// the options it offered (`allow_once`, `allow_session`,
/// `allow_always`, `deny`, `deny_always`). The decision goes back to
/// the agent; a wrong chat, an expired request or an unoffered option
/// is rejected fail-closed.
///
/// # Errors
///
/// Returns the policy's message when the answer is not acceptable and
/// the write's message when the server went away.
#[tauri::command]
fn agent_permission_respond(
    shell: State<'_, Shell>,
    chat_id: String,
    request_id: i64,
    option_id: String,
) -> Result<(), String> {
    shell
        .acp_host()
        .respond(&chat_id, request_id, &option_id)
        .map_err(|e| e.to_string())
}

/// The update state shown in the panel.
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum UpdateStatus {
    /// Reports that the build has no update feed or keys.
    NotConfigured,
    /// Reports that the running version is current.
    UpToDate {
        /// Holds the latest version.
        latest: String,
    },
    /// Reports a version the user declined earlier.
    Skipped {
        /// Holds the version.
        version: String,
    },
    /// Offers an update.
    Available {
        /// Holds the offer.
        offer: UpdateOffer,
    },
}

/// Returns the pinned update keys of this build.
fn pinned_keys() -> Vec<ed25519_dalek::VerifyingKey> {
    UPDATE_PUBLIC_KEYS
        .split(',')
        .filter(|k| !k.trim().is_empty())
        .filter_map(|k| update::parse_public_key(k).ok())
        .collect()
}

/// Records what a feed check found in `shell`: an available offer becomes
/// the current offer and its release time the newest one seen.
fn record_check(shell: &Shell, found: FeedCheck) -> Result<UpdateStatus, String> {
    Ok(match found {
        FeedCheck::NotConfigured => UpdateStatus::NotConfigured,
        FeedCheck::Checked(CheckOutcome::UpToDate { latest }) => UpdateStatus::UpToDate { latest },
        FeedCheck::Checked(CheckOutcome::Skipped { version }) => UpdateStatus::Skipped { version },
        FeedCheck::Checked(CheckOutcome::Available(offer)) => {
            shell.change_settings(|s| {
                s.updates.last_seen_released_at_ms = Some(offer.released_at_ms);
            })?;
            *shell.offer.lock().unwrap_or_else(PoisonError::into_inner) = Some(offer.clone());
            UpdateStatus::Available { offer }
        }
    })
}

/// Checks the signed update feed; offers nothing unless the manifest
/// verifies against a pinned key.
#[tauri::command]
async fn update_check(app: AppHandle, shell: State<'_, Shell>) -> Result<UpdateStatus, String> {
    let found = update::check_feed(
        &shell.http,
        &shell.settings().updates,
        DEFAULT_FEED_URL,
        pinned_keys(),
        app.package_info().version.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;
    record_check(&shell, found)
}

/// Returns the update offered by the last check (the start-up check
/// included), if any.
#[tauri::command]
fn update_offered(shell: State<'_, Shell>) -> Option<UpdateOffer> {
    shell
        .offer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Checks for updates once at start when the user turned on automatic
/// checks; an offer opens the desktop panel, which shows it. Nothing is
/// downloaded or installed without the user.
fn spawn_start_check(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let shell = app.state::<Shell>();
        let checked = update::check_at_start(
            &shell.http,
            &shell.settings().updates,
            is_trial(),
            DEFAULT_FEED_URL,
            pinned_keys(),
            app.package_info().version.clone(),
        )
        .await;
        let status = match checked {
            None => return,
            Some(Ok(found)) => record_check(&shell, found),
            Some(Err(error)) => Err(error.to_string()),
        };
        match status {
            Ok(UpdateStatus::Available { offer }) => {
                show_panel(&app);
                // The event is informational; a panel still loading reads
                // the offer with `update_offered`.
                let _ = tauri::Emitter::emit(&app, "joseph-desktop://update-available", offer);
            }
            Ok(_) => {}
            Err(error) => eprintln!("joseph-desktop: the start-up update check failed: {error}"),
        }
    });
}

/// Records that the user declined `version`.
#[tauri::command]
fn update_decline(shell: State<'_, Shell>, version: String) -> Result<(), String> {
    shell
        .offer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    shell
        .change_settings(|s| {
            if !s.updates.skipped_versions.contains(&version) {
                s.updates.skipped_versions.push(version);
            }
        })
        .map(|_| ())
}

/// Installs the offered `version` after the user confirms in a native
/// dialog: downloads and verifies it, starts it as a supervised trial and
/// hands over to it, or keeps this version when the trial fails.
#[tauri::command]
async fn update_install(
    app: AppHandle,
    shell: State<'_, Shell>,
    version: String,
) -> Result<String, String> {
    let offer = shell
        .offer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .filter(|o| o.version == version)
        .ok_or("check for updates first")?;
    let Some(installation) = Installation::detect() else {
        return Err(format!(
            "This installation is updated by its installer: download {} and run it.",
            offer.artifact.url
        ));
    };
    let handle = app.clone();
    let notes = offer.notes.clone();
    let confirmed = tauri::async_runtime::spawn_blocking(move || {
        handle
            .dialog()
            .message(format!("Install Joseph Terminal {version}?\n\n{notes}"))
            .title("Update Joseph Terminal")
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Install".into(),
                "Later".into(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|e| e.to_string())?;
    if !confirmed {
        return Ok("not installed".into());
    }
    let consented = offer.accept();
    let bytes = update::download_artifact(&shell.http, &consented)
        .await
        .map_err(|e| e.to_string())?;
    let installer = shell.installer.clone();
    let current = app_version(&app);
    let version = consented.offer().version.clone();
    if let Some(window) = app.get_webview_window(MAIN) {
        // Hiding is cosmetic; the trial runs either way.
        let _ = window.hide();
    }
    let trial_version = version.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        install_package(&installer, &installation, &current, &trial_version, &bytes)
    })
    .await
    .map_err(|e| e.to_string())??;
    match outcome {
        TrialOutcome::Healthy => {
            app.exit(0);
            Ok(format!("Joseph Terminal {version} is running"))
        }
        TrialOutcome::Exited(_) | TrialOutcome::TimedOut => {
            show_main(&app);
            shell.change_settings(|s| s.updates.skipped_versions.push(version.clone()))?;
            Err(format!(
                "Joseph Terminal {version} did not start correctly; this version stays installed."
            ))
        }
    }
}

/// Keeps the running version for rollback, stages the new package, runs it
/// as a supervised trial and, when it starts healthily, puts it in place of
/// the running installation (on Windows, starts the MSI install that runs
/// once this version exits).
fn install_package(
    installer: &Installer,
    installation: &Installation,
    current: &str,
    version: &str,
    bytes: &[u8],
) -> Result<TrialOutcome, String> {
    package::keep_running(installer, installation, current).map_err(|e| e.to_string())?;
    let program =
        package::stage(installer, installation, version, bytes).map_err(|e| e.to_string())?;
    let outcome =
        install::supervise_trial(installer, version, Command::new(&program), TRIAL_DEADLINE)
            .map_err(|e| e.to_string())?;
    if outcome == TrialOutcome::Healthy {
        let committed = installer
            .state()
            .map_err(|e| e.to_string())?
            .current
            .ok_or("the committed version is missing")?;
        // The MSI install keeps running after this version exits.
        package::activate(installer, installation, &committed).map_err(|e| e.to_string())?;
    }
    Ok(outcome)
}

/// Shows, unminimizes and focuses the Terminal window.
fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        // Each step is best effort; a hidden window may refuse focus.
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Opens or focuses the desktop panel window.
fn show_panel(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, PANEL, WebviewUrl::App("index.html".into()))
        .title("Joseph Terminal — Desktop")
        .inner_size(520.0, 720.0)
        .build();
    if let Err(error) = built {
        eprintln!("joseph-desktop: cannot open the desktop panel: {error}");
    }
}

/// Hands the workspace `file` to the Terminal window: to the UI's own
/// importer when it has one (`window.__JOSEPH_DESKTOP_IMPORT__`), otherwise
/// as a `#ws=` share link the Terminal imports today.
fn deliver_import(app: &AppHandle, file: &WorkspaceFile) -> Result<(), String> {
    let window = app
        .get_webview_window(MAIN)
        .ok_or("the Terminal window is closed")?;
    let fragment = workspace_file::share_fragment(file).ok();
    let script = format!(
        "(function(text, fragment) {{\
           var importer = window.__JOSEPH_DESKTOP_IMPORT__;\
           if (typeof importer === 'function') {{ importer(text); return; }}\
           if (fragment) {{ window.location.hash = fragment; window.location.reload(); }}\
         }})({}, {});",
        serde_json::to_string(&file.text).map_err(|e| e.to_string())?,
        serde_json::to_string(&fragment).map_err(|e| e.to_string())?,
    );
    window.eval(script).map_err(|e| e.to_string())?;
    show_main(app);
    Ok(())
}

/// Carries out the launch requests `requests` (from argv or deep links).
fn handle_launch(app: &AppHandle, requests: Vec<LaunchRequest>) {
    for request in requests {
        let result = match request {
            LaunchRequest::Focus => {
                show_main(app);
                Ok(())
            }
            LaunchRequest::ShareToken(token) => app
                .get_webview_window(MAIN)
                .ok_or_else(|| "the Terminal window is closed".to_string())
                .and_then(|window| {
                    let script = format!(
                        "window.location.hash = {}; window.location.reload();",
                        serde_json::to_string(&format!("ws={token}")).map_err(|e| e.to_string())?
                    );
                    window.eval(script).map_err(|e| e.to_string())?;
                    show_main(app);
                    Ok(())
                }),
            LaunchRequest::ImportFile(path) => workspace_file::read_file(&path)
                .map_err(|e| e.to_string())
                .and_then(|file| file.map_err(|e| e.to_string()))
                .and_then(|file| deliver_import(app, &file)),
        };
        if let Err(error) = result {
            eprintln!("joseph-desktop: launch request failed: {error}");
        }
    }
}

/// Returns the script that tells the Terminal it runs in the desktop shell.
fn init_script(app: &AppHandle) -> String {
    let info = serde_json::to_string(&desktop_info_value(app)).unwrap_or_else(|_| "{}".into());
    format!("window.__JOSEPH_DESKTOP__ = Object.freeze({info});")
}

/// Grants the Terminal window its commands for `source`'s origin and the
/// panel window every command.
fn add_capabilities(app: &AppHandle, source: &UiSource) -> Result<(), String> {
    let mut terminal = CapabilityBuilder::new("terminal-ui").window(MAIN);
    if let UiSource::Url(_) = source {
        let pattern = source.ipc_origin_pattern().map_err(|e| e.to_string())?;
        terminal = terminal.remote(pattern);
    }
    terminal = terminal.permission("core:event:default");
    let mut panel = CapabilityBuilder::new("desktop-panel")
        .window(PANEL)
        .permission("core:default");
    for command in TERMINAL_COMMANDS {
        terminal = terminal.permission(format!("allow-{}", command.replace('_', "-")));
        panel = panel.permission(format!("allow-{}", command.replace('_', "-")));
    }
    for command in PANEL_COMMANDS {
        panel = panel.permission(format!("allow-{}", command.replace('_', "-")));
    }
    app.add_capability(terminal).map_err(|e| e.to_string())?;
    app.add_capability(panel).map_err(|e| e.to_string())
}

/// Builds the Terminal window for `source`.
fn build_main(app: &AppHandle, source: &UiSource) -> Result<(), String> {
    let start = source.start_url().map_err(|e| e.to_string())?;
    let (url, window_start) = match source {
        UiSource::Url(_) => (WebviewUrl::External(start.clone()), start),
        UiSource::AssetDir(_) => {
            let asset = asset_start_url(&start);
            (WebviewUrl::CustomProtocol(asset.clone()), asset)
        }
    };
    let downloads = app.path().download_dir().ok();
    WebviewWindowBuilder::new(app, MAIN, url)
        .title("Joseph Terminal")
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 600.0)
        .initialization_script(init_script(app))
        // The window stays on the Terminal; other pages open nowhere.
        .on_navigation(move |url| {
            ui_source::same_site(url, &window_start) || url.scheme() == "about"
        })
        .on_download(move |_webview, event| {
            if let (DownloadEvent::Requested { destination, .. }, Some(dir)) = (event, &downloads) {
                let name = destination
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(workspace_file::DEFAULT_FILE_NAME)
                    .to_string();
                *destination = workspace_file::unique_download_path(dir, &name);
            }
            true
        })
        .on_page_load(|_window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                // A trial start reports health once the UI has loaded.
                if let Err(error) = install::report_trial_healthy() {
                    eprintln!("joseph-desktop: cannot report the trial start: {error}");
                }
            }
        })
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Returns the URL the platform WebView uses for the asset protocol: as
/// given on Linux and macOS, `http://joseph-ui.localhost/` on Windows.
fn asset_start_url(start: &url::Url) -> url::Url {
    if cfg!(windows) {
        url::Url::parse(&format!("http://{ASSET_SCHEME}.localhost/"))
            .unwrap_or_else(|_| start.clone())
    } else {
        start.clone()
    }
}

/// Builds the tray icon and its menu.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show Joseph Terminal", true, None::<&str>)?;
    let hide = MenuItem::with_id(app, "hide", "Hide to tray", true, None::<&str>)?;
    let import = MenuItem::with_id(app, "import", "Import workspace…", true, None::<&str>)?;
    let panel = MenuItem::with_id(
        app,
        "panel",
        "Handoff, updates and agent…",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &hide, &import, &panel, &separator, &quit])?;
    let mut tray = TrayIconBuilder::with_id("joseph")
        .tooltip("Joseph Terminal")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "hide" => {
                if let Some(window) = app.get_webview_window(MAIN) {
                    let _ = window.hide();
                }
            }
            "import" => {
                let app = app.clone();
                std::thread::spawn(move || match pick_workspace(&app) {
                    Ok(Some(file)) => {
                        if let Err(error) = deliver_import(&app, &file) {
                            eprintln!("joseph-desktop: import failed: {error}");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        app.dialog()
                            .message(error)
                            .title("Import workspace")
                            .kind(MessageDialogKind::Error)
                            .blocking_show();
                    }
                });
            }
            "panel" => show_panel(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Builds the macOS menu bar: the app menu (without Close Window, so Cmd+W
/// stays the Terminal's) and the Edit menu the WebView needs for the
/// clipboard keys.
fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let app_menu = Submenu::with_items(
        app,
        "Joseph Terminal",
        true,
        &[
            &PredefinedMenuItem::about(app, None, None)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(
                app,
                "panel",
                "Handoff, updates and agent…",
                true,
                None::<&str>,
            )?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&app_menu, &edit_menu])
}

/// Returns whether this process is a supervised trial of a new version.
fn is_trial() -> bool {
    std::env::var_os(install::TRIAL_TOKEN_ENV).is_some()
}

/// Runs the desktop app until it quits.
///
/// # Errors
///
/// Returns a [`tauri::Error`] when the app cannot start.
pub fn run() -> tauri::Result<()> {
    let mut builder = tauri::Builder::default();
    if !is_trial() {
        // Registered first, as the plugin requires. A trial of a new version
        // runs beside the old one, so it skips the single-instance lock.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let requests = parse_launch_args(argv.iter().skip(1));
            if requests.is_empty() {
                show_main(app);
            } else {
                handle_launch(app, requests);
            }
        }));
    }
    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol(ASSET_SCHEME, |ctx, request| {
            let shell = ctx.app_handle().state::<Shell>();
            let UiSource::AssetDir(root) =
                UiSource::from_env_or(|k| std::env::var(k).ok(), &shell.settings().ui)
            else {
                return not_found();
            };
            match ui_source::resolve_asset(&root, request.uri().path()) {
                Some((path, mime)) => match std::fs::read(&path) {
                    Ok(body) => tauri::http::Response::builder()
                        .header("Content-Type", mime)
                        .body(body)
                        .unwrap_or_else(|_| not_found()),
                    Err(_) => not_found(),
                },
                None => not_found(),
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop_info,
            agent_status,
            agent_session_start,
            agent_session_send,
            agent_session_stop,
            agent_session_state,
            agent_acp_status,
            agent_acp_start,
            agent_acp_send,
            agent_acp_stop,
            agent_acp_state,
            agent_acp_close,
            agent_acp_set_mode,
            agent_acp_policy,
            agent_permission_respond,
            session_token_get,
            session_token_set,
            session_token_clear,
            workspace_import,
            workspace_import_file,
            workspace_export,
            deliver_workspace,
            handoff_offer,
            handoff_receive,
            settings_get,
            settings_update,
            agent_enable,
            agent_run,
            update_check,
            update_offered,
            update_decline,
            update_install,
        ])
        .setup(|app| {
            let config_dir = app.path().app_config_dir()?;
            let data_dir = app.path().app_data_dir()?;
            let settings_path = config_dir.join(settings::FILE_NAME);
            let settings = DesktopSettings::load(&settings_path);
            let source = UiSource::from_env_or(|k| std::env::var(k).ok(), &settings.ui);
            let agent = settings.agent.clone();
            let handle = app.handle().clone();
            app.manage(Shell {
                settings_path,
                settings: Mutex::new(settings),
                vault: Arc::new(SessionVault::new(OsKeychain::default())),
                offer: Mutex::new(None),
                installer: Installer::new(data_dir.join("updates")),
                agent_dir: data_dir.join("agent-workspace"),
                sessions: chat_session::SessionRegistry::new(agent),
                sessions_dir: data_dir.join("agent-sessions"),
                acp: agent::AcpRegistry::new(data_dir.join("agent-acp-server"), acp_sink(&handle)),
                http: reqwest::Client::builder()
                    .user_agent(concat!("joseph-desktop/", env!("CARGO_PKG_VERSION")))
                    .build()?,
            });
            add_capabilities(&handle, &source).map_err(std::io::Error::other)?;
            if cfg!(target_os = "macos") {
                handle.set_menu(build_menu(&handle)?)?;
                handle.on_menu_event(|app, event| {
                    if event.id().as_ref() == "panel" {
                        show_panel(app);
                    }
                });
            }
            build_main(&handle, &source).map_err(std::io::Error::other)?;
            build_tray(&handle)?;
            #[cfg(any(target_os = "linux", windows))]
            {
                // Installed packages register the scheme; this covers the
                // AppImage and development runs.
                if let Err(error) = app.deep_link().register_all() {
                    eprintln!("joseph-desktop: cannot register joseph:// links: {error}");
                }
            }
            let links = handle.clone();
            app.deep_link().on_open_url(move |event| {
                let requests = event
                    .urls()
                    .iter()
                    .filter_map(|url| parse_link(url.as_str()))
                    .collect();
                handle_launch(&links, requests);
            });
            let requests = parse_launch_args(std::env::args().skip(1));
            handle_launch(&handle, requests);
            spawn_start_check(&handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN
                && window.state::<Shell>().settings().background_on_close
            {
                api.prevent_close();
                // Hiding cannot meaningfully fail; the window stays open if it does.
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())?;
    app.run(|app, event| {
        if let RunEvent::ExitRequested { api, code, .. } = event {
            // Closing the last window keeps the tray app alive in background
            // mode; an explicit Quit passes an exit code.
            let background = app.state::<Shell>().settings().background_on_close;
            if code.is_none() && background {
                api.prevent_exit();
            }
        }
    });
    Ok(())
}

/// Returns an empty 404 response for the asset protocol.
fn not_found() -> tauri::http::Response<Vec<u8>> {
    let mut response = tauri::http::Response::new(Vec::new());
    *response.status_mut() = tauri::http::StatusCode::NOT_FOUND;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the projection maps every backend to the web contract's
    /// name and carries the settings over unchanged.
    #[test]
    fn agent_status_projects_the_settings() {
        // The desktop's `claude_code` is the contract's `claude`.
        let claude = agent_status_value(&AgentSettings {
            enabled: true,
            kind: AgentKind::ClaudeCode,
            hermes_profile: Some("night-desk".to_string()),
            binary: Some(PathBuf::from("/opt/agent/bin/claude")),
            timeout_secs: 45,
        });
        assert!(claude.enabled);
        assert_eq!(claude.kind, "claude");
        assert_eq!(claude.hermes_profile.as_deref(), Some("night-desk"));
        assert_eq!(claude.binary.as_deref(), Some("/opt/agent/bin/claude"));
        assert_eq!(claude.timeout_secs, 45);

        // The defaults carry over: off, no profile, no binary, 5 minutes.
        let codex = agent_status_value(&AgentSettings {
            kind: AgentKind::Codex,
            ..AgentSettings::default()
        });
        assert!(!codex.enabled);
        assert_eq!(codex.kind, "codex");
        assert_eq!(codex.hermes_profile, None);
        assert_eq!(codex.binary, None);
        assert_eq!(codex.timeout_secs, 300);

        let hermes = agent_status_value(&AgentSettings {
            kind: AgentKind::Hermes,
            hermes_profile: Some("work".to_string()),
            ..AgentSettings::default()
        });
        assert_eq!(hermes.kind, "hermes");
        assert_eq!(hermes.hermes_profile.as_deref(), Some("work"));
    }

    /// Checks the wire shape: snake_case keys, the mapped backend name
    /// and nulls for the absent values, exactly what the Terminal reads.
    #[test]
    fn agent_status_serializes_for_the_web_contract() {
        let value = serde_json::to_value(agent_status_value(&AgentSettings::default()))
            .expect("serializes");
        assert_eq!(
            value,
            serde_json::json!({
                "enabled": false,
                "kind": "claude",
                "hermes_profile": null,
                "binary": null,
                "timeout_secs": 300,
            })
        );
    }

    /// Checks the status read never spawns anything: a configured binary
    /// that would create a marker file when run is reported as text, and
    /// the marker never appears.
    #[test]
    fn agent_status_never_runs_the_cli() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("marker");
        let script = dir.path().join("fake-agent");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .expect("writes the script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("makes the script executable");
        }
        let status = agent_status_value(&AgentSettings {
            enabled: true,
            kind: AgentKind::Codex,
            binary: Some(script.clone()),
            ..AgentSettings::default()
        });
        assert_eq!(
            status.binary.as_deref(),
            Some(script.to_str().expect("a UTF-8 path"))
        );
        assert!(!marker.exists(), "the status read must not run the CLI");
    }

    /// Checks `agent_status` is Terminal-facing while turning the bridge
    /// on and running the CLI stay panel-only.
    #[test]
    fn agent_status_is_terminal_facing() {
        assert!(TERMINAL_COMMANDS.contains(&"agent_status"));
        assert!(PANEL_COMMANDS.contains(&"agent_enable"));
        assert!(PANEL_COMMANDS.contains(&"agent_run"));
    }

    /// Returns a shell over a temporary settings file for the
    /// command-surface tests: none of them touches the keychain, the
    /// update feed or a real agent CLI.
    fn test_shell() -> (Shell, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir");
        let shell = Shell {
            settings_path: dir.path().join(settings::FILE_NAME),
            settings: Mutex::new(DesktopSettings::default()),
            vault: Arc::new(SessionVault::new(OsKeychain::default())),
            offer: Mutex::new(None),
            installer: Installer::new(dir.path().join("updates")),
            agent_dir: dir.path().join("agent-workspace"),
            sessions: chat_session::SessionRegistry::new(AgentSettings::default()),
            sessions_dir: dir.path().join("agent-sessions"),
            acp: agent::AcpRegistry::new(dir.path().join("agent-acp-server"), Arc::new(|_| {})),
            http: reqwest::Client::builder().build().expect("client"),
        };
        (shell, dir)
    }

    /// Checks the chat-session commands are Terminal-facing: the window
    /// that hosts the chat panel calls them, and the panel inherits
    /// every Terminal command.
    #[test]
    fn session_commands_are_terminal_facing() {
        for command in [
            "agent_session_start",
            "agent_session_send",
            "agent_session_stop",
            "agent_session_state",
        ] {
            assert!(TERMINAL_COMMANDS.contains(&command), "{command}");
        }
    }

    /// Checks the ACP approval transport's commands are Terminal-facing:
    /// the window that hosts the chat panel and its approval cards
    /// calls them (the panel starts a turn, the card answers it), and
    /// the desktop panel inherits every Terminal command.
    #[test]
    fn acp_commands_are_terminal_facing() {
        for command in [
            "agent_acp_status",
            "agent_acp_start",
            "agent_acp_send",
            "agent_acp_stop",
            "agent_acp_state",
            "agent_acp_close",
            "agent_acp_set_mode",
            "agent_acp_policy",
            "agent_permission_respond",
        ] {
            assert!(TERMINAL_COMMANDS.contains(&command), "{command}");
        }
    }

    /// Checks every command either window may call has its autogenerated
    /// ACL permission in the manifest tauri-build generated from
    /// build.rs's list: a command missing there panics the shell when a
    /// capability asks for its permission.
    #[test]
    fn every_command_has_an_autogenerated_permission() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("gen/schemas/acl-manifests.json");
        let manifests: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path).expect("tauri-build generated the ACL manifests"),
        )
        .expect("the manifest parses");
        let permissions = &manifests["__app-acl__"]["permissions"];
        for command in TERMINAL_COMMANDS.iter().chain(PANEL_COMMANDS.iter()) {
            let allow = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.get(allow.as_str()).is_some(),
                "{allow} is missing from {}",
                path.display()
            );
        }
    }

    /// Checks the shell's session runtime follows the settings: one
    /// runtime while they hold, a fresh one when they change.
    #[test]
    fn session_runtime_follows_the_settings() {
        let (shell, _dir) = test_shell();
        let first = shell.session_runtime();
        assert!(Arc::ptr_eq(&first, &shell.session_runtime()));
        shell
            .change_settings(|s| s.agent.timeout_secs = 301)
            .expect("changes the settings");
        assert!(!Arc::ptr_eq(&first, &shell.session_runtime()));
    }
}
