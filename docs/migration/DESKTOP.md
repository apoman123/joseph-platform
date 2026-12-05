# Desktop shell: build, run and verify

`crates/terminal-desktop` is the Joseph Terminal desktop app: a Tauri 2
window around the Terminal web UI, with the OS keychain, tray and background
mode, single instance, `joseph://` deep links, native workspace file dialogs,
signed updates with rollback, encrypted LAN handoff and an opt-in bridge to a
local coding agent CLI. This is stage 6 of the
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
- [Commands for the Terminal UI](#commands-for-the-terminal-ui)
- [Verified on Linux](#verified-on-linux)
- [Open for macOS, Windows and signing](#open-for-macos-windows-and-signing)

## Design

Tauri 2 uses the platform WebView (WebKitGTK on Linux, WKWebView on macOS,
WebView2 on Windows), so the app stays small and needs no bundled browser,
and its shell code is Rust like the rest of the migration. It has first-party
plugins for single instance, deep links and dialogs, and an IPC permission
system that can limit a remote origin to named commands. The crate pins the
Tauri 2.11 line (`~2.11` and matching plugins): Tauri 2.12 and later move to
gtk-rs 0.19, which needs Rust 1.92, above the workspace's 1.88.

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
| `agent` | opt-in Claude Code or Codex CLI bridge |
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

Rust 1.88 or later. Linux needs the WebKitGTK 4.1 and tray libraries:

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
(`cargo install tauri-cli --version 2.13.0 --locked`; the CLI is a separate
tool and builds the 2.11 app),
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

The manual workflow `.github/workflows/desktop.yml` builds all three on
`ubuntu-22.04`, `macos-14` and `windows-latest`, runs the shell tests on each
and uploads the packages. With the `sign` input it signs and notarizes on
macOS and signs the MSI on Windows from the secrets listed at the top of the
workflow; repository variables `JOSEPH_UPDATE_PUBLIC_KEYS` and
`JOSEPH_UPDATE_FEED_URL` pin the update keys and feed into the build.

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

## Updates

Nothing is downloaded or installed without the user:

1. Checking contacts the feed only when the user clicks Check now or turned
   on automatic checks (off by default).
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
4. On Linux AppImage the shell keeps the running AppImage, stages the new one
   under `<data dir>/updates/versions/<version>/` and starts it as a trial with
   a one-time token. The new version reports a healthy start once its window
   has finished its first page load (the shell started, created its WebView
   and reached the UI; a UI server that is down is not the new version's
   fault, so it does not block the update). If it exits, crashes or does not report within 90
   seconds it is stopped, recorded as failed (never offered again) and the old
   version keeps running: that is the rollback on a failed start. On success
   the new AppImage replaces the launched file and the old version exits;
   `Installer::roll_back` can still return to the previous version.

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
--output-format text` or `codex exec -` (on `PATH` or an absolute path),
directly and never through a shell, with the prompt on standard input, in an
empty folder under the app data directory, with a cleared environment that
keeps only paths, locale, home and temp variables: no Joseph session token, no
provider API key. The CLI uses its own sign-in from the user's home folder.
Runs stop after 5 minutes and keep at most 1 MiB of output per stream. Only
the panel can call it.

## Commands for the Terminal UI

The Terminal window can call these through `window.__TAURI__.core.invoke`
(the global API is on) from the configured UI origin:

| Command | Arguments | Returns |
| --- | --- | --- |
| `desktop_info` | | platform, version, primary modifier, `keeps_browser_reserved_keys` |
| `session_token_get` | `kind` (`market`/`execution`), `origin` | token or `null` |
| `session_token_set` | `kind`, `origin`, `token` | |
| `session_token_clear` | `kind`, `origin` | |
| `workspace_import` | | `{format, text}` or `null` when cancelled |
| `workspace_export` | `text`, `fileName?` | saved path or `null` |
| `handoff_offer` | `text` | `{code, address}`; result in the `joseph-desktop://handoff-finished` event |
| `handoff_receive` | `address`, `code` | `{format, text}` |

Wiring the Terminal UI to these (token storage, export through the dialog,
`__JOSEPH_DESKTOP_IMPORT__` with drawings) is TypeScript work not done here;
until then the shell works with the unchanged Terminal as described above.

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
is tested on its own), and a real AppImage replacing itself from a hosted
feed (the same code path is tested with fake binaries).

## Open for macOS, Windows and signing

Needs a macOS machine:

- build the `.app` and `.dmg` (`cargo tauri build --features gui --bundles app,dmg`),
  start them, check the Cmd keymap, the menu bar, the tray (menu bar extra),
  `joseph://` links and the Keychain (`cargo test -p joseph-terminal-desktop -- --ignored`);
- signing and notarization: an Apple Developer ID certificate and the
  `APPLE_*` secrets of the desktop workflow. `signingIdentity`,
  `providerShortName` and `entitlements` in `tauri.conf.json` are left `null`
  as placeholders;
- update install: a staged `.dmg` must be mounted and the `.app` replaced; the
  shell verifies and offers the update but `update_install` reports "updated by
  its installer" on macOS today.

Needs a Windows machine:

- build and install the `.msi`, check Ctrl keys, the tray, single instance,
  `joseph://` links (registered by the installer) and the Credential Manager
  (the ignored keychain test);
- signing: a code-signing certificate (`WINDOWS_CERTIFICATE*` secrets) and a
  timestamp server;
- update install: running the verified `.msi` (`msiexec /i`) and rolling back
  with the kept previous `.msi`; `update_install` reports "updated by its
  installer" today.

Needs a release key and feed:

- generate the release key with `desktop-release keygen` on an offline
  machine, keep the secret in the release secret store, set
  `JOSEPH_UPDATE_PUBLIC_KEYS` and `JOSEPH_UPDATE_FEED_URL`, and host
  `feed.json` and the artifacts over https. Builds without pinned keys report
  "no signed update feed".

Also open: the Terminal UI integration listed above, `.deb` installs updating
through the package manager only, mDNS discovery for handoff, and screenshot
comparison of the desktop and browser Terminal at the same viewport.
