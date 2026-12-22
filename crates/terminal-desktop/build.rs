// SPDX-License-Identifier: MIT
//! Build script: runs Tauri's code generation for the `gui` feature only,
//! so the library builds without the Tauri toolchain or platform WebView.

/// Runs `tauri_build` with the app's command list when the `gui` feature
/// is on; does nothing otherwise.
fn main() {
    #[cfg(feature = "gui")]
    {
        // Each command gets `allow-<command>` / `deny-<command>` permissions,
        // which `src/app.rs` grants per window.
        const COMMANDS: &[&str] = &[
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
            "workspace_import_file",
            "workspace_export",
            "deliver_workspace",
            "handoff_offer",
            "handoff_receive",
            "settings_get",
            "settings_update",
            "agent_enable",
            "agent_run",
            "update_check",
            "update_offered",
            "update_decline",
            "update_install",
        ];
        let attributes = tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
        if let Err(error) = tauri_build::try_build(attributes) {
            eprintln!("tauri-build failed: {error:#}");
            std::process::exit(1);
        }
    }
}
