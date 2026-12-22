# Desktop shell: build, run and verify

`crates/terminal-desktop` is the Joseph Terminal desktop app: a Tauri 2
window around the Terminal web UI, with the OS keychain, tray and background
mode, single instance, `joseph://` deep links, native workspace file dialogs,
signed updates with rollback, encrypted LAN handoff, and the local agent
bridge behind the Terminal's Agent panel — status, conversation and
execution with approvals over a locally installed Claude Code, Codex or
Hermes CLI. This is stage 6 of the
[migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md) ("Opentern 桌面功能驗收").

- [Design](#design)
- [Build and run](#build-and-run)
- [Package](#package)
- [Keyboard](#keyboard)
- [Session tokens](#session-tokens)
- [Workspace files](#workspace-files)
- [LAN handoff](#lan-handoff)
- [Updates](#updates)
- [Local agent bridge](#local-agent-bridge)
- [Agent surface and approvals](#agent-surface-and-approvals)
- [Commands for the Terminal UI](#commands-for-the-terminal-ui)
- [Verified on Linux](#verified-on-linux)
- [Verified on macOS and Windows](#verified-on-macos-and-windows)
- [Signing](#signing)
- [Hosted update feed](#hosted-update-feed)
- [Still open](#still-open)

## Design

Tauri 2 uses the platform WebView (WebKitGTK on Linux, WKWebView on macOS,
WebView2 on Windows), so the app stays small and needs no bundled browser,
and its shell code is Rust like the rest of the migration. It has first-party
plugins for single instance, deep links and dialogs, and an IPC permission
system that can limit a remote origin to named commands. The crate pins the
Tauri 2.13 line (`~2.13` and matching plugins), the first on gtk-rs 0.22:
glib 0.18, used up to Tauri 2.11, has an unsound iterator
(RUSTSEC-2024-0429).

The shell does not link the UI. The `main` window loads either:

- a URL: the Next.js Terminal of today (`pnpm dev` at
  `http://localhost:3000/`, the default) or a deployment; or
- an asset folder with an `index.html`: a built Terminal, such as the
  Rust/WebAssembly `crates/terminal-app` once it ships, served through the
  `joseph-ui://` protocol (path traversal and symlinks out of the folder are
  refused).

Set it with `JOSEPH_TERMINAL_URL` or `JOSEPH_TERMINAL_DIR`, or in the
`ui` field of `settings.json` in the app config folder
(`~/.config/dev.joseph.terminal/` on Linux). The settings file never holds a
secret.

Everything that needs no window is a plain library, built and tested by the
workspace CI on every platform. The window is the `gui` feature, off by
default, because the CI image has no WebKitGTK:

| Module | Job |
| --- | --- |
| `keys` | Cmd on macOS, Ctrl elsewhere, for chords and menu accelerators |
| `keychain` | Market and Execution session tokens in the OS keychain |
| `update`, `update::install` | Ed25519-signed manifests, consent, staged installs, trial start and rollback |
| `handoff` | LAN transfer of a workspace (X25519 PAKE, ChaCha20-Poly1305) |
| `agent` | the opt-in agent bridge: the one-shot CLI run, the chat-session runtime over the three CLIs, the Hermes ACP approval transport and the approvals policy |
| `chat_session` | the shell-side chat-session registry, payloads and turn driver behind the agent session commands |
| `workspace_file` | the Terminal's workspace file formats at the dialogs |
| `deep_link` | `joseph://` links and files passed at launch |
| `ui_source`, `settings` | where the UI comes from; the settings file |
| `app` (`gui`) | windows, tray, menus, plugins and commands |

There are two windows. `main` hosts the Terminal and, as web content that may
be remote, can call only the commands in
[Commands for the Terminal UI](#commands-for-the-terminal-ui), and only from
the configured UI origin. `panel` is the shell's own local page
(`desktop-ui/`, opened from the tray or the macOS app menu): handoff, file
import, updates, background mode and the agent bridge. Turning the agent on
and installing an update each ask again in a native dialog, so no web page can
do either.

## Build and run

Rust 1.94 or later. Linux needs the WebKitGTK 4.1 and tray libraries:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev \
  librsvg2-dev libxdo-dev libssl-dev patchelf
```

macOS needs the Xcode command line tools; Windows needs the MSVC build tools
and WebView2 (preinstalled on Windows 10 and 11).

```sh
# Shell library and tests: any machine, no window libraries.
cargo test --locked -p joseph-terminal-desktop

# The app, against the Terminal dev server.
pnpm --dir joseph-terminal dev            # in another terminal
cargo run --locked -p joseph-terminal-desktop --features gui

# The app, against a built Terminal folder.
JOSEPH_TERMINAL_DIR=/abs/path/to/dist cargo run --locked -p joseph-terminal-desktop --features gui
```

Closing the window keeps the app in the tray while background mode is on (the
default); Quit in the tray menu exits. A second launch focuses the first
instance and hands it its deep links and files.

## Package

Install the Tauri CLI once with a current stable Rust
(`cargo install tauri-cli --version 2.13.0 --locked`),
then from `crates/terminal-desktop`:

```sh
cargo tauri build --features gui --bundles deb,appimage   # Linux
cargo tauri build --features gui --bundles app,dmg        # macOS
cargo tauri build --features gui --bundles msi            # Windows
```

Packages land in `target/release/bundle/`. The configuration is
`crates/terminal-desktop/tauri.conf.json` (identifier `dev.joseph.terminal`,
`joseph` URL scheme, icons in `icons/`). Set `APPIMAGE_EXTRACT_AND_RUN=1` on
machines without FUSE.

The manual workflow `.github/workflows/desktop.yml` runs on GitHub-hosted
runners (`ubuntu-22.04`, `macos-15` on Apple Silicon, `windows-latest`), one
job per platform with `fail-fast: false`. Each job:

1. runs the shell tests (`cargo test -p joseph-terminal-desktop`);
2. builds the packages. Without the `sign` input they are unsigned test
   builds, signed ad hoc on macOS (`signingIdentity: "-"`) because Apple
   Silicon runs no unsigned code; with `sign` they are signed (and notarized
   on macOS) from the secrets listed at the top of the workflow, see
   [Signing](#signing);
3. smoke-tests the built app (`tests/package_smoke.rs`, under Xvfb on Linux):
   see [Verified on macOS and Windows](#verified-on-macos-and-windows);
4. builds a 0.2.0 test package (`--config` with `"version": "0.2.0"`) and
   runs the end-to-end update test (`tests/package_update.rs`): install the
   0.1.0 package, update it from a local signed feed, roll back;
5. records a [GitHub artifact attestation](https://docs.github.com/actions/security-for-github-actions/using-artifact-attestations)
   (build provenance, `actions/attest-build-provenance`) for every package
   and uploads them as `joseph-terminal-<version>-<os>-<arch>.<ext>`
   (`.AppImage`, `.deb`, `.dmg`, `.app.zip`, `.msi`).

Anyone can check a downloaded package with
`gh attestation verify <file> -R apoman123/joseph-platform`. Repository
variables `JOSEPH_UPDATE_PUBLIC_KEYS` and `JOSEPH_UPDATE_FEED_URL` pin the
update keys and feed into the build. With the `publish` input a second job
publishes a release and the update feed, see
[Hosted update feed](#hosted-update-feed).

## Keyboard

The desktop uses the Terminal keymap (`crates/terminal-keymap`) with the
platform's primary modifier: Cmd on macOS, Ctrl on Windows and Linux. Ctrl on
macOS and the Windows/Super key elsewhere are never the primary modifier.
Browser-reserved chords (Ctrl/Cmd+T, +W, +Tab, ...) reach the page in the
desktop app, so the Terminal keeps those bindings instead of the Web
alternatives. The window sets `window.__JOSEPH_DESKTOP__` (platform, version,
primary modifier label, `keeps_browser_reserved_keys: true`) before the page
loads so the UI can adapt.

On macOS the menu bar has the app menu (About, desktop panel, Hide, Quit) and
the Edit menu the WebView needs for the clipboard keys. It has no Close Window
item, so Cmd+W stays the Terminal's Close Workspace. `keys::free_menu_chord`
gives a shell menu item an accelerator only when no Terminal action or chart or
editor key uses it.

## Session tokens

`session_token_set` stores a Market or Execution session token in the macOS
Keychain, Windows Credential Manager or the Linux Secret Service (GNOME
Keyring, KWallet) under the service `dev.joseph.terminal`, as
`market@<origin>` or `execution@<origin>`. Tokens are never written to disk by
the shell, are held in zeroizing buffers, have redacted `Debug` output and are
limited to 2560 bytes (the Windows Credential Manager limit). Headless Linux
sessions without a Secret Service get an "OS keychain is unavailable" error
rather than a file fallback.

## Workspace files

`workspace_import` and `workspace_export` show the native open and save
dialogs and accept the Terminal's formats exactly as
`joseph-terminal/packages/terminal-shell/src/persistence.ts` does: the V4
starter (format 0), a plain workspace document at schema v1 or v2 (format 1)
and the `joseph.workspace-export` envelope with drawings (format 2), with the
same 2 MB limit and error messages. Newer export formats are refused with the
Terminal's "update the terminal" message. Exports are written atomically.

A file opened from the tray, the panel, a launch argument or a handoff goes to
the UI's importer when the page defines `window.__JOSEPH_DESKTOP_IMPORT__`;
otherwise the shell opens it as a `#ws=` share link, which today's Terminal
already imports (layout only; drawings need the UI importer). Downloads the
page starts, such as the Terminal's own JSON export, are saved to the
Downloads folder without overwriting existing files.

## LAN handoff

The sending instance opens a TCP port and shows `ip:port` and a six-digit
code; the receiving instance enters both and gets the workspace. The code
authenticates an ephemeral X25519 exchange with a CPace-style PAKE (the
generator is derived from the code and both nonces), so an attacker on the
network gets one online guess per connection and nothing to test offline.
HKDF-SHA-256 over the transcript gives one ChaCha20-Poly1305 key per
direction; the receiver proves the key before anything is sent, and the
sender closes the offer after three failed attempts or five minutes. Payloads
are limited to 8 MiB and must be a workspace file on both ends. The panel
offers both sides; the Terminal UI can call `handoff_offer` and
`handoff_receive` itself. Discovery is manual (address and code); mDNS is not
implemented.

Transfers stay on the local network (`handoff::is_lan_address`): the sender
listens on its LAN interface address only (the source address of the default
route), never on `0.0.0.0`, and refuses to open an offer when that address is
not loopback, private (10/8, 172.16/12, 192.168/16) or link-local
(169.254/16; IPv6 `::1`, `fc00::/7`, `fe80::/10`). Connections from other
addresses are dropped unanswered, and the receiver refuses an internet
address before connecting.

## Updates

Nothing is downloaded or installed without the user:

1. Checking contacts the feed only when the user clicks Check now or turned
   on automatic checks (off by default). With *Check for updates when Joseph
   starts* on, the shell checks once at start (`update::check_at_start`; a
   trial start of a new version does not) and an offer opens the desktop
   panel showing it (`update_offered`, `joseph-desktop://update-available`).
2. The feed serves `{"manifest": base64, "signature": base64, "key_id": hex}`.
   The shell verifies the Ed25519 signature (`verify_strict`) over the exact
   manifest bytes against the keys pinned at build time
   (`JOSEPH_UPDATE_PUBLIC_KEYS`, comma-separated, so the next key can ship
   before it signs), then checks product, channel, schema version, that the
   release is not older than one already seen (replay), newer than the running
   version and not skipped, and has an `https` artifact with SHA-256 and size
   for this target (`linux-x86_64-appimage`, `macos-aarch64-dmg`,
   `windows-x86_64-msi`, ...).
3. Only then is an offer shown. Install asks again in a native dialog. The
   download must match the signed digest and size.
4. The shell keeps a copy of the running version, stages the new one under
   `<data dir>/updates/versions/<version>/` and starts it as a trial with a
   one-time token (`update::package`):

   | Installation | Kept for rollback | Trial starts | Put in place by |
   | --- | --- | --- | --- |
   | Linux AppImage | the AppImage | the staged AppImage | replacing the launched AppImage file |
   | macOS app bundle | the `.app` (`ditto`) | the `.app` copied out of the `.dmg` (`hdiutil attach -readonly`) | copying it beside the bundle and swapping it in with two renames |
   | Windows MSI | the MSI of a version that came through the updater | the app from an administrative image of the MSI (`msiexec /a`) | `msiexec /i /passive`, which runs once the old version exits |

   The new version reports a healthy start once its window has finished its
   first page load (the shell started, created its WebView and reached the
   UI; a UI server that is down is not the new version's fault, so it does
   not block the update). If it exits, crashes or does not report within 90
   seconds it is stopped, recorded as failed (never offered again) and the old
   version keeps running: that is the rollback on a failed start. On success
   the new version is put in place and the old version exits;
   `Installer::roll_back` and `package::activate` can still return to the
   previous version. A Windows version installed by hand has no kept MSI, so
   the first update after a manual install cannot be rolled back by the
   shell (reinstall the old MSI). A `.deb` install, a macOS app run from the
   disk image or translocated by Gatekeeper, and development builds are
   updated by their installer.

The update trial, rollback and the update of real packages run on every
platform: `tests/update_trial.rs` with a copy of the test binary as the
fake new version (healthy, crashing, hanging) and a local signed feed, and
`tests/package_update.rs` with the built packages in the desktop workflow.

The `desktop-release` example makes and signs manifests (an example, so the
packages do not ship it):

```sh
cargo run --locked -p joseph-terminal-desktop --example desktop-release -- keygen release.key
cargo run --locked -p joseph-terminal-desktop --example desktop-release -- manifest \
  --version 0.2.0 --notes "Fixes" \
  --artifact linux-x86_64-appimage https://example.invalid/Joseph.AppImage Joseph.AppImage > manifest.json
JOSEPH_UPDATE_SIGNING_KEY="$(cat release.key)" \
  cargo run --locked -p joseph-terminal-desktop --example desktop-release -- sign manifest.json > feed.json
cargo run --locked -p joseph-terminal-desktop --example desktop-release -- verify --public-key <base64> feed.json
```

`keygen` writes the secret seed to a new owner-only file and prints the public
key to pin.

## Local agent bridge

Off by default. When the user turns it on in the panel (and confirms the
native dialog), `agent_run` starts the locally installed `claude -p
--output-format text`, `codex exec -` or `hermes chat --query-file -
--format stream-json --source tool` (on `PATH` or an absolute path),
directly and never through a shell, with the prompt on standard input,
in an empty folder under the app data directory, with a cleared
environment. Hermes additionally takes an optional profile: the panel's
profile field becomes the global `-p NAME` flag before the subcommand,
validated against the CLI's own profile-name rule first; the profile
folder holds Hermes's sign-in, so Hermes needs no sign-in variables.
Only an explicit allowlist (`agent::AgentKind::passes_env`) passes
through:

| Variables | Passed to | Why |
| --- | --- | --- |
| `PATH`, `HOME`, `USER`, `LANG`, `LC_*`, `TMPDIR`, `XDG_*`, `SystemRoot`, `USERPROFILE`, `APPDATA` and the other `agent::PASSED_ENV` names | all three CLIs | paths, locale, home and temp folders |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` (both cases), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NODE_EXTRA_CA_CERTS`, `REQUESTS_CA_BUNDLE` | all three CLIs | reaching the provider through a proxy |
| `CLAUDE_CONFIG_DIR`; `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_OAUTH_TOKEN`; Bedrock (`CLAUDE_CODE_USE_BEDROCK`, `AWS_*` credentials, profile and region, `AWS_BEARER_TOKEN_BEDROCK`); Vertex (`CLAUDE_CODE_USE_VERTEX`, `ANTHROPIC_VERTEX_PROJECT_ID`, `CLOUD_ML_REGION`, `GOOGLE_APPLICATION_CREDENTIALS`); Foundry (`CLAUDE_CODE_USE_FOUNDRY`, `ANTHROPIC_FOUNDRY_*`) | Claude Code only | its account folder and env-var sign-ins |
| `CODEX_HOME`, `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_ORG_ID`, `OPENAI_PROJECT_ID` | Codex only | its account folder and API sign-in |

Nothing named `JOSEPH_*` or `HERMES_*` ever passes, so no Joseph
session token or Joseph credential reaches a CLI, no variable can
switch Hermes's approval guardrails off, and no CLI gets another's
sign-in. Without the sign-in variables each CLI uses its own sign-in
from the user's home folder (Hermes's from its profile folder). Runs
stop after 5 minutes and keep at most 1 MiB of output per stream. Only
the panel can call it. The chat-session runtime and the ACP approval
transport run the same CLIs under the very same environment policy —
the allowlist, `env_clear` and the `JOSEPH_*`/`HERMES_*` deny rules —
so nothing switches a CLI's approval guardrails off anywhere.

## Agent surface and approvals

The Terminal's Agent panel (the
[user manual](../USER_MANUAL.md#agent-chat-and-approvals)) runs on
fourteen commands the Terminal window may call. `agent_status` is
read-only: it projects the bridge settings — enabled, backend, Hermes
profile, binary path, timeout — and never runs the CLI, looks for the
binary or touches the session vault. The four session commands
(`agent_session_start`, `agent_session_send`, `agent_session_stop`,
`agent_session_state`) host a chat over per-turn one-shot subprocesses
with the continuity each CLI offers — Hermes continues its own named
thread, Claude Code resumes its session id, Codex resumes its thread
id through `codex exec` — and stream the parsed turn events on
`joseph-desktop://agent-event`, `…agent-turn-finished` and
`…agent-turn-failed`. The nine ACP commands (`agent_acp_status`,
`agent_acp_start`, `agent_acp_send`, `agent_acp_stop`,
`agent_acp_state`, `agent_acp_close`, `agent_acp_set_mode`,
`agent_acp_policy`, `agent_permission_respond`) drive the execution
surface with approvals.

The ACP transport is Hermes-only, the one true interactive approval
surface: `AcpHost` runs one long-lived `hermes acp` process for the
whole shell and maps chats to ACP sessions (`session/new`,
`session/load`, `session/prompt`, `session/cancel`, `session/close`,
`session/set_mode`), speaking JSON-RPC 2.0 over newline-delimited
stdio. A dangerous command becomes a `session/request_permission` ask,
which bridges to the panel as an approval card and travels back on the
wire as the decision; requests, resolutions and the info, session and
server updates ride `…agent-permission-request`,
`…agent-permission-resolved`, `…agent-acp-info`, `…agent-acp-session`
and `…agent-acp-server`. The server spawns under the bridge's exact
environment policy, and frames are read with a bound: an over-long line
is drained, dropped and logged, so a corrupt peer cannot grow the
reader — an ask dropped that way self-denies on Hermes's own timeout.

### The approvals stance

The host never second-guesses the agent's own approval gate
(`agent/confirm.rs`):

- **Default mode `smart`** (Hermes's built-in default, surfaced
  read-only through `agent_acp_policy`): a flagged command reaches the
  approval gate, and a guardian LLM reviews it first — the clearly safe
  auto-approve, while the uncertain and the genuinely dangerous arrive
  as a permission request; the panel's decision is the decision. Under
  `manual` every flagged command asks; under `off` the recoverable
  layer is bypassed — the floors still apply.
- **The floors are never bypassed.** Hardline patterns, `sudo -S`
  password piping and the user's own `approvals.deny` globs fire
  before any prompt, before the guardian and before every bypass
  (`--yolo`, `approvals.mode: off`, an unattended approve knob): a
  floored command never produces a permission request at all — it is
  blocked inside the turn. The host never offers a way around a floor.
- **Fail-closed decision rules.** No auto-approval: every request is
  surfaced, the host never answers one on the user's behalf. No answer
  is a deny: Hermes self-denies after `approvals.timeout` (default 300
  s), and the host answers `cancelled` for a request whose session it
  cannot map to a chat. An answer must carry an `optionId` the request
  offered (`allow_once`, `allow_session`, `allow_always`, `deny`,
  `deny_always`); anything else is rejected.
- **Nothing loosens the guardrails.** The host never passes `--yolo`,
  never sets `HERMES_*`/`JOSEPH_*` variables and never writes Hermes's
  config; `agent_acp_policy` only *reads* the profile's `approvals`
  settings — `$HOME/.hermes/config.yaml` for the default profile,
  `$HOME/.hermes/profiles/<name>/config.yaml` for a named one, the
  layout the `-p` flag selects — so the panel can surface them; an
  unreadable file is reported, never repaired.
- **File edits follow the ACP session mode** (`default` asks,
  `accept_edits`/`dont_ask` relax workspace edits, sensitive paths
  always ask in every mode). The panel's mode switcher is an explicit
  user action; the host never switches a mode on its own.

The agent is not trade-capable by default (a recorded product decision,
2026-12-22): execution tools need an explicit trade-scope grant and the
existing gates are never bypassed.

## Commands for the Terminal UI

The Terminal window can call these through `window.__TAURI__.core.invoke`
(the global API is on) from the configured UI origin — the agent
commands of [Agent surface and approvals](#agent-surface-and-approvals),
plus the shell commands:

| Command | Arguments | Returns |
| --- | --- | --- |
| `desktop_info` | | platform, version, primary modifier, `keeps_browser_reserved_keys` |
| `agent_status` | | the read-only bridge status: enabled, backend, Hermes profile, binary path, timeout |
| `agent_session_start` | `chatId` | the chat's state snapshot; fails now on everything the first turn would hit |
| `agent_session_send` | `chatId`, `prompt` | the send receipt — the ran turn's outcome or the prompt's queue place; turn events stream while it runs |
| `agent_session_stop` | `chatId` | whether the chat had a running turn to cancel |
| `agent_session_state` | `chatId` | the state snapshot or `null` |
| `agent_acp_status` | | the ACP server's lifecycle status |
| `agent_acp_start` | `chatId` | the ACP chat's state snapshot |
| `agent_acp_send` | `chatId`, `prompt` | the turn receipt with the stop reason and token counts; the deadline pauses while an approval card waits |
| `agent_acp_stop` | `chatId` | whether the chat had a running turn to cancel |
| `agent_acp_state` | `chatId` | the ACP state snapshot or `null` |
| `agent_acp_close` | `chatId` | whether the session closed |
| `agent_acp_set_mode` | `chatId`, `modeId` (`default`, `accept_edits`, `dont_ask`) | the chat's state in the new mode |
| `agent_acp_policy` | | the profile's read-only `approvals` settings |
| `agent_permission_respond` | `chatId`, `requestId`, `optionId` | the decision's acknowledgement; wrong chat, expired request or unoffered option is refused fail-closed |
| `session_token_get` | `kind` (`market`/`execution`), `origin` | token or `null` |
| `session_token_set` | `kind`, `origin`, `token` | |
| `session_token_clear` | `kind`, `origin` | |
| `workspace_import` | | `{format, text}` or `null` when cancelled |
| `workspace_export` | `text`, `fileName?` | saved path or `null` |
| `handoff_offer` | `text` | `{code, address}`; result in the `joseph-desktop://handoff-finished` event |
| `handoff_receive` | `address`, `code` | `{format, text}` |

The list is the Terminal window's share of the shell's command ACL:
`build.rs` generates the per-command permissions from the full command
list and `src/app.rs` grants the Terminal window only these
(`TERMINAL_COMMANDS`); turning the bridge on (`agent_enable`), the
one-shot `agent_run`, the settings, update and file-delivery commands
stay panel-only (`PANEL_COMMANDS`).

The Terminal (`joseph-terminal/apps/web`) uses them when
`window.__JOSEPH_DESKTOP__` and the Tauri API are present
(`composition/desktop-bridge.ts`); in a browser nothing changes:

- Session tokens (`composition/session-tokens.ts`): at startup the Terminal
  reads each engine's token from the OS keychain, keyed by the origin of the
  Market or Execution API URL; a stored token takes precedence over the
  build-time development token, and requests wait for that read. `save` and
  `forget` write and clear the keychain entry. The Terminal has no sign-in
  screen yet, so nothing in the UI calls them today.
- Workspace files (`features/shell/workspace-files.ts`): Import workspace
  and Export workspace use the native open and save dialogs and the
  Terminal's own importer, so drawings come through; the Terminal registers
  `window.__JOSEPH_DESKTOP_IMPORT__` for files the shell opens (tray, launch
  argument, handoff).
- Agent panel (`features/agent/`): with the desktop bridge present the
  status board reads `agent_status`, the conversation drives the four
  session commands and the execution surface the nine ACP commands,
  subscribing to the event channels above; in a browser the panel
  reports the honest desktop-required state instead.
- Links: the command "Copy workspace desktop link (joseph://)" copies
  `joseph://open?ws=<token>`, the same token as the `#ws=` share link.

## Verified on Linux

On Ubuntu 24.04 (x86_64) with WebKitGTK 2.52 installed through apt:

- `cargo test -p joseph-terminal-desktop`: unit tests of every module, plus
  integration tests of the handoff protocol over loopback TCP (right code,
  wrong code then right code, three wrong codes closing the offer, a peer
  speaking another protocol, expiry, a 2 MiB workspace), the agent bridge with
  fake `claude` and `codex` scripts (arguments, prompt on stdin, working
  folder, no secret variables reaching the child, disabled bridge, timeout),
  and updates (manifest signed with a generated key served by a local HTTP
  feed, consent, download, digest check, staging, and trial starts of fake new
  versions that report healthy, crash or hang, with the last two rolled back).
- The ignored OS keychain test against GNOME Keyring's Secret Service in a
  private D-Bus session: store, read, clear.
- Clippy with `-D warnings` on the GUI code (`--features gui`) with Rust 1.88.
- The app under Xvfb with a private D-Bus and GNOME Keyring, as the release
  binary and as the AppImage: the window loads a test page from an asset
  folder (`joseph-ui://`) and from a URL, `window.__JOSEPH_DESKTOP__` is set,
  `desktop_info` answers `linux`/`Ctrl`, `agent_run` is refused for the
  Terminal window, `session_token_set` from the page lands in the Secret
  Service (read back with `secret-tool`), a trial start reports healthy after
  the page load, and `joseph://` is registered as a URL handler.
- `cargo +1.88.0 tauri build --features gui --bundles deb,appimage` (Tauri CLI
  2.13): an 8.2 MiB `.deb` (only `/usr/bin/joseph-desktop`; depends on
  `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `libayatana-appindicator3-1`; desktop
  entry with `MimeType=x-scheme-handler/joseph`) and an 83 MiB AppImage.
- `desktop-release`: keygen (owner-only key file, refuses to overwrite),
  manifest, sign and verify; verification with another key fails.

Not exercised here: the tray menu (Xvfb has no tray host), native open, save
and confirmation dialogs, the panel window, a second launch handing a deep
link to the first instance, a handoff between two running apps (the protocol
is tested on its own), and an AppImage replacing itself from a hosted feed
(the desktop workflow updates real packages from a local feed, see below).

## Verified on macOS and Windows

By the desktop workflow on GitHub-hosted runners, run
[47620447284](https://github.com/apoman123/joseph-platform/actions/runs/47620447284)
(2026-12-06, unsigned builds): `macos-15` (Apple Silicon, macOS 15.5),
`windows-latest` (x86_64) and, with the same steps, `ubuntu-22.04` under
Xvfb.

- Shell tests: every unit test and the integration tests on all three
  platforms, including the update trial and rollback tests (a copy of the
  test binary as the fake new version: healthy, crashing, hanging; a local
  feed signed with a generated key, refused under another key, download,
  digest check, stage, healthy trial, rollback), the agent bridge (shell
  scripts on macOS, batch files on Windows) and the handoff over loopback.
- The OS keychain test against the macOS Keychain and the Windows
  Credential Manager: store, read, clear.
- Packages: `.dmg` and `.app` (ad hoc signed: `codesign --verify --deep
  --strict` passes, `Signature=adhoc`), `.msi`, `.deb` and AppImage, each
  with a build provenance attestation.
- Smoke (`tests/package_smoke.rs`): the built app (the `.app` bundle's
  executable on macOS, `joseph-desktop.exe` on Windows, the AppImage on
  Linux), started as a supervised trial on a test page from a local URL:
  `window.__JOSEPH_DESKTOP__` and `desktop_info` agree (`macos`/`Cmd`,
  `windows`/`Ctrl`, `linux`/`Ctrl`, version 0.1.0), `agent_run` is refused
  for the Terminal window ("not allowed by ACL"), a session token set from
  the page is read back and cleared through the macOS Keychain and the
  Windows Credential Manager (Linux runners have no Secret Service), and the
  trial reports healthy; then on an asset folder (`joseph-ui://`), which
  also reports healthy.
- Update (`tests/package_update.rs`): the 0.1.0 package is installed (the
  `.app` copied out of the `.dmg` into an Applications folder; the MSI with
  `msiexec /i`; the AppImage file), a 0.2.0 package built in the same job is
  offered by a local feed signed with a key generated by the test, verified,
  downloaded, checked against the signed digest and staged (the `.dmg`
  mounted read-only and the `.app` copied out; the MSI unpacked with
  `msiexec /a`). The trial of 0.2.0 reports healthy and its page reports
  version 0.2.0; it is put in place (the bundle swapped,
  `CFBundleShortVersionString` 0.2.0; `msiexec /i`, `DisplayVersion` 0.2.0;
  the AppImage file replaced) and the installed app starts and reports
  0.2.0. Rolling back puts 0.1.0 in place the same way, and it starts and
  reports 0.1.0.

Not exercised there: the tray and menu bar, native dialogs, the panel
window, OS-delivered `joseph://` links and a second launch, Gatekeeper and
SmartScreen on a downloaded package, signed and notarized builds, the
`update_install` command's own confirmation dialog (the tests drive the
same library calls it makes), and a hosted feed.

## Signing

**Decision (2026-12-06): releases are not OS code signed.** The maintainer
has no Apple Developer ID or Windows certificate and accepts the operating
systems' warnings. The packages are what the default workflow builds:
ad hoc signed on macOS, unsigned on Windows. To install one:

- **macOS:** open the `.dmg` and copy the app to Applications. On first
  start Gatekeeper refuses the quarantined app. Allow it in System Settings
  > Privacy & Security > Open Anyway (macOS 15 no longer offers right-click
  Open for this), or run
  `xattr -dr com.apple.quarantine "/Applications/Joseph Terminal.app"`.
  SideStore and similar tools sideload iOS and iPadOS apps through a
  developer certificate; they do not install macOS apps, and the ad hoc
  signature is all the desktop app needs on Apple Silicon.
- **Windows:** SmartScreen warns about the unsigned MSI ("Windows protected
  your PC"). Choose More info > Run anyway.

This decision covers only OS code signing. The updater's Ed25519 key is
separate and still needed for a hosted update feed (see
[Updates](#updates)): it is what lets the app trust a downloaded update.
Updates the app downloads itself are not marked as downloaded from the
internet the way browser downloads are, so the warnings above are expected
on the first install only; this has not yet been checked on real machines.

GitHub's runners build, test and attest the packages, but GitHub cannot
issue an Apple Developer ID or a Windows code-signing certificate. What runs
without any secret:

- **Build provenance attestations** for every package, made by
  `actions/attest-build-provenance` in the `package` job (the only job with
  `id-token: write` and `attestations: write`). They prove which workflow run
  and commit built a file: `gh attestation verify <file> -R apoman123/joseph-platform`.
  They do not replace OS code signing: Gatekeeper and SmartScreen do not read
  them.
- **Ad-hoc signing on macOS** (`signingIdentity: "-"`) for unsigned builds,
  so they run on Apple Silicon. An ad-hoc signed app downloaded through a
  browser is quarantined and Gatekeeper blocks it until the user allows it
  (see the installation steps above).

The secret-based path is unchanged: run the workflow with `sign` on once the
secrets exist. The workflow never creates secrets or variables; the
maintainer sets them (Settings > Secrets and variables > Actions, or
`gh secret set` / `gh variable set`).

### macOS: Apple Developer ID

Needs a paid Apple Developer Program membership (there is no free
Developer ID).

1. Enroll the maintainer (or an organization) in the Apple Developer Program.
2. In Certificates, Identifiers & Profiles create a **Developer ID
   Application** certificate; install it and export it with its private key
   as a `.p12` with a password.
3. Create an app-specific password for the Apple ID
   (account.apple.com > Sign-In and Security) for notarization.
4. Set the secrets: `APPLE_CERTIFICATE` (`base64 -i cert.p12`),
   `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`
   (`Developer ID Application: <Name> (<TEAMID>)`), `APPLE_ID`,
   `APPLE_PASSWORD` (the app-specific password) and `APPLE_TEAM_ID`.
5. Run `gh workflow run desktop.yml --ref main -f sign=true`. Tauri signs the
   app with the hardened runtime, notarizes it and staples the ticket.

### Windows: a certificate, or SignPath Foundation

Either buy an OV or EV code-signing certificate (since 2023 these come on a
hardware token or a cloud HSM, so a `.pfx` in a secret works only with
providers that still issue one) and set `WINDOWS_CERTIFICATE` (base64
`.pfx`) and `WINDOWS_CERTIFICATE_PASSWORD`, or use the free option for open
source:

[SignPath Foundation](https://signpath.org) signs releases of open-source
projects for free with its own certificate (the publisher shown by Windows
is "SignPath Foundation"). Joseph qualifies on license (MIT, OSI-approved)
and on building in public CI. What the maintainer would do:

1. Apply at signpath.org with the repository URL. SignPath checks that the
   project is maintained, released publicly and has no malware or
   potentially unwanted behavior. Expect to add a short code-signing policy
   to the README (who may commit, who approves releases, and that the
   binaries are built from this repository by GitHub Actions) and to use
   multi-factor authentication on GitHub and SignPath.
2. Once accepted, in the SignPath organization they set up: add the GitHub
   repository as a trusted build system, create a project with an artifact
   configuration for the MSI (signing the MSI and the `joseph-desktop.exe`
   inside it) and a `release-signing` policy with the maintainer as
   approver.
3. Set the secret `SIGNPATH_API_TOKEN` and variables for the organization id
   and project slug.
4. Add a step after the Windows build that submits the uploaded MSI
   artifact with SignPath's GitHub action
   (`signpath/github-action-submit-signing-request`, inputs
   `organization-id`, `project-slug`, `signing-policy-slug`,
   `github-artifact-id`, `wait-for-completion`, `output-artifact-directory`)
   and publishes the signed MSI. Each release signing request is approved
   by hand in SignPath. Check SignPath's current documentation for the exact
   inputs before wiring it; this repository does not include that step yet
   because it needs the accepted project first.

Until one of these is set up, Windows SmartScreen warns on the unsigned MSI
("More info" > "Run anyway").

## Hosted update feed

GitHub Release assets are the hosted feed. With the `publish` input on a
run from `main`, the `publish` job (the only job with `contents: write`):

1. downloads the packages the `package` jobs built and attested;
2. writes the manifest with `desktop-release manifest` for
   `linux-x86_64-appimage`, `macos-aarch64-dmg` and `windows-x86_64-msi`,
   with URLs of the release assets
   (`https://github.com/apoman123/joseph-platform/releases/download/desktop-v<version>/<file>`);
3. signs it with `desktop-release sign` and the `JOSEPH_UPDATE_SIGNING_KEY`
   secret, and checks that `feed.json` verifies under one of the keys in
   `JOSEPH_UPDATE_PUBLIC_KEYS` (the keys pinned in the packages);
4. creates the release `desktop-v<version>` (not marked latest, so the
   platform's `v*` releases stay latest) with the packages, `manifest.json`
   and `feed.json`, and uploads `feed.json` to the rolling `desktop-feed`
   prerelease, whose address never changes:
   `https://github.com/apoman123/joseph-platform/releases/download/desktop-feed/feed.json`.

Without the secret or the variable, or on another branch, the job ends
with a notice saying why and publishes nothing. A version that already has
a release is refused: bump `version` in `crates/terminal-desktop/Cargo.toml`
first.

One-time setup by the maintainer (the key must never be generated by CI or
an agent):

1. On an offline machine, with a checkout of the repository:

   ```sh
   cargo run --locked -p joseph-terminal-desktop --example desktop-release -- keygen release.key
   # prints public_key=<base64> and key_id=<hex>
   ```

   `release.key` is the base64 secret seed, created owner-only. Keep an
   offline backup; losing it means shipping a new pinned key in a release
   signed with the old one.
2. Set the secret and the variables:

   ```sh
   gh secret set JOSEPH_UPDATE_SIGNING_KEY -R apoman123/joseph-platform < release.key
   gh variable set JOSEPH_UPDATE_PUBLIC_KEYS -R apoman123/joseph-platform --body '<public_key>'
   gh variable set JOSEPH_UPDATE_FEED_URL -R apoman123/joseph-platform \
     --body 'https://github.com/apoman123/joseph-platform/releases/download/desktop-feed/feed.json'
   ```

   Then delete `release.key` from any online machine. To rotate, add the next
   public key to `JOSEPH_UPDATE_PUBLIC_KEYS` (comma-separated), release once,
   then switch the secret to the next key.
3. Release: `gh workflow run desktop.yml --ref main -f sign=true -f publish=true`
   (or `sign=false` for unsigned packages, with a warning). Only packages
   built with the variables set pin the key and the feed, so the first
   release with updates is the one built after step 2; earlier builds report
   "no signed update feed".

## Still open

- On macOS: the menu bar and its menu bar extra, the Cmd keymap in a real
  session, native dialogs, a second launch handing a deep link to the first
  instance, `joseph://` links opened by the OS, Gatekeeper on a downloaded
  (quarantined) package, and notarization (needs the Developer ID).
- On Windows: the tray, single instance, `joseph://` links registered by
  the installer and opened by the OS, native dialogs, SmartScreen, a signed
  MSI, and the UAC prompt of a per-machine `msiexec /i` started by the app
  for a user who is not an administrator.
- An update from the hosted feed (needs the release key); a rollback after
  the first update of a Windows version installed by hand (no kept MSI).
- `.deb` installs update through the package manager only; mDNS discovery
  for handoff; screenshot comparison of the desktop and browser Terminal at
  the same viewport.
