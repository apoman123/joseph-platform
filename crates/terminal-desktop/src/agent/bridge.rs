// SPDX-License-Identifier: MIT
//! The one-shot bridge to a locally installed coding agent CLI.
//!
//! When the user turns it on in the desktop settings (it is off by
//! default), the shell can run a locally installed Claude Code (`claude`),
//! Codex (`codex`) or Hermes (`hermes`) CLI with a prompt from the
//! Terminal and show its answer. The bridge is deliberately narrow:
//!
//! - it runs nothing while [`AgentSettings::enabled`] is false;
//! - it starts the binary directly, never through a shell, and passes the
//!   prompt on standard input, not on the command line;
//! - the child gets a cleared environment with only an explicit allowlist
//!   ([`AgentKind::passes_env`]): the platform's paths, locale, home and
//!   temp folders ([`PASSED_ENV`]), the network settings a CLI needs behind
//!   a proxy ([`NETWORK_ENV`]), and the selected CLI's own account folder
//!   and sign-in variables ([`CLAUDE_CODE_ENV`] or [`CODEX_ENV`]), so an
//!   env-var sign-in (a long-lived token, Bedrock, Vertex, Foundry or an API
//!   key) keeps working. Hermes needs none: its account folder is the
//!   profile named by [`AgentSettings::hermes_profile`] and passed as the
//!   global `-p` flag, and that folder holds its sign-in. Nothing named
//!   `JOSEPH_*` or `HERMES_*` ever passes: no Joseph session token or
//!   credential reaches the CLI, no variable can switch Hermes's approval
//!   guardrails off, and none of the CLIs gets another's sign-in;
//! - it runs in a working folder the caller chooses (the shell uses an
//!   empty folder under its data directory), with a deadline and capped
//!   output.
//!
//! The session runtime ([`super::session`]) hosts the same CLI over
//! per-turn subprocesses with the same environment policy; this module
//! stays the one-shot path the opt-in settings dialog uses.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The platform variables passed to either agent: paths, locale, home and
/// temp folders.
pub const PASSED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "SystemRoot",
    "SYSTEMROOT",
    "WINDIR",
    "ComSpec",
    "PATHEXT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
];

/// The network variables passed to either agent: proxies and the CA
/// bundles a TLS-intercepting proxy needs. Both spellings are listed
/// because tools differ in which they read.
pub const NETWORK_ENV: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
];

/// The variables passed to Claude Code only: its account folder
/// (`CLAUDE_CONFIG_DIR`) and the variables of its env-var sign-ins (API key
/// or token, a long-lived OAuth token, Amazon Bedrock, Google Vertex AI and
/// Microsoft Foundry).
pub const CLAUDE_CODE_ENV: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "AWS_PROFILE",
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "CLAUDE_CODE_USE_VERTEX",
    "ANTHROPIC_VERTEX_PROJECT_ID",
    "ANTHROPIC_VERTEX_BASE_URL",
    "CLOUD_ML_REGION",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_RESOURCE",
    "ANTHROPIC_FOUNDRY_BASE_URL",
];

/// The variables passed to Codex only: its account folder (`CODEX_HOME`)
/// and the OpenAI API sign-in.
pub const CODEX_ENV: &[&str] = &[
    "CODEX_HOME",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT_ID",
];

/// The prefix of Joseph's own variables, which never reach an agent.
pub const JOSEPH_ENV_PREFIX: &str = "JOSEPH_";

/// The prefix of Hermes's own variables, which never reach an agent:
/// they can switch its approval guardrails off (`HERMES_YOLO_MODE`) or
/// re-point its session, and Hermes reads no sign-in from the
/// environment at all.
pub const HERMES_ENV_PREFIX: &str = "HERMES_";

/// The largest prompt accepted, in bytes.
pub const MAX_PROMPT_BYTES: usize = 256 * 1024;

/// The most output kept from each of stdout and stderr, in bytes.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Which agent CLI to run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// Anthropic's Claude Code CLI (`claude -p`).
    #[default]
    ClaudeCode,
    /// OpenAI's Codex CLI (`codex exec -`).
    Codex,
    /// Nous Research's Hermes Agent (`hermes chat --query-file - ...`).
    Hermes,
}

impl AgentKind {
    /// Returns the executable name looked up on `PATH` for `self`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Hermes => "hermes",
        }
    }

    /// Returns the variables of `self`'s own account folder and sign-in.
    /// Hermes reads no sign-in from the environment: its account folder
    /// is the profile selected with the global `-p` flag, so nothing
    /// extra passes for it.
    pub const fn sign_in_env(self) -> &'static [&'static str] {
        match self {
            AgentKind::ClaudeCode => CLAUDE_CODE_ENV,
            AgentKind::Codex => CODEX_ENV,
            AgentKind::Hermes => &[],
        }
    }

    /// Returns whether the variable named `key` reaches `self`: one of
    /// [`PASSED_ENV`], [`NETWORK_ENV`] or `self`'s [`AgentKind::sign_in_env`],
    /// and never a `JOSEPH_*` or `HERMES_*` variable.
    pub fn passes_env(self, key: &OsStr) -> bool {
        // A name that is not UTF-8 matches nothing on the list anyway.
        let blocked = key.to_str().is_none_or(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with(JOSEPH_ENV_PREFIX) || upper.starts_with(HERMES_ENV_PREFIX)
        });
        !blocked
            && PASSED_ENV
                .iter()
                .chain(NETWORK_ENV)
                .chain(self.sign_in_env())
                .any(|allowed| env_name_is(key, allowed))
    }

    /// Returns the arguments that make `self` answer one prompt read from
    /// standard input and exit. The profile flag is not part of this list:
    /// Hermes's global `-p NAME` comes before the subcommand and is
    /// inserted by [`AgentSettings::command_args`].
    pub const fn args(self) -> &'static [&'static str] {
        match self {
            AgentKind::ClaudeCode => &["-p", "--output-format", "text"],
            AgentKind::Codex => &["exec", "-"],
            AgentKind::Hermes => &[
                "chat",
                "--query-file",
                "-",
                "--format",
                "stream-json",
                "--source",
                "tool",
            ],
        }
    }
}

/// Returns whether `name` is a valid Hermes profile name: the CLI's own
/// rule (`hermes_constants.py`'s `PROFILE_ID_RE`,
/// `^[a-z0-9][a-z0-9_-]{0,63}$`). Checking it before the name is passed
/// as `-p` keeps traversal and malformed names out of the CLI's profile
/// folder lookup.
pub fn is_valid_hermes_profile(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The user's agent bridge settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    /// Holds whether the user turned the bridge on.
    pub enabled: bool,
    /// Holds which CLI to run.
    pub kind: AgentKind,
    /// Holds an absolute path to the CLI, or `None` to search `PATH`.
    pub binary: Option<PathBuf>,
    /// Holds the Hermes profile passed as the global `-p NAME` flag, or
    /// `None` to let Hermes apply its own default profile. Only the
    /// Hermes backend reads it; the name must satisfy
    /// [`is_valid_hermes_profile`].
    pub hermes_profile: Option<String>,
    /// Holds the deadline for one run, in seconds.
    pub timeout_secs: u64,
}

impl Default for AgentSettings {
    /// Returns the bridge turned off, Claude Code on `PATH`, no Hermes
    /// profile, 5 minutes.
    fn default() -> AgentSettings {
        AgentSettings {
            enabled: false,
            kind: AgentKind::ClaudeCode,
            binary: None,
            hermes_profile: None,
            timeout_secs: 300,
        }
    }
}

impl AgentSettings {
    /// Returns the global `-p NAME` profile flag pair: the two arguments
    /// Hermes's profile selects, validated against
    /// [`is_valid_hermes_profile`] before they become arguments, and empty
    /// for every other backend or no profile. [`AgentSettings::command_args`]
    /// starts from it, and the session runtime puts it before the
    /// subcommand as well, so one validation guards both paths.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::BadProfile`] when the Hermes backend has a
    /// profile name that is not a valid profile id.
    pub fn profile_flag(&self) -> Result<Vec<String>, AgentError> {
        if self.kind == AgentKind::Hermes
            && let Some(profile) = &self.hermes_profile
        {
            if !is_valid_hermes_profile(profile) {
                return Err(AgentError::BadProfile(profile.clone()));
            }
            return Ok(vec!["-p".to_string(), profile.clone()]);
        }
        Ok(Vec::new())
    }

    /// Returns the arguments for one run: the global `-p NAME` profile
    /// flag before the subcommand when the Hermes backend has a profile,
    /// then [`AgentKind::args`]. The profile name is checked against
    /// [`is_valid_hermes_profile`] before it becomes an argument, so a
    /// traversal or malformed name never reaches the CLI.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::BadProfile`] when the Hermes backend has a
    /// profile name that is not a valid profile id.
    pub fn command_args(&self) -> Result<Vec<String>, AgentError> {
        let mut args = self.profile_flag()?;
        args.extend(self.kind.args().iter().map(|arg| (*arg).to_string()));
        Ok(args)
    }
}

/// Why an agent run did not happen or did not finish.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Reports that the user has not turned the bridge on.
    #[error("the local agent bridge is turned off")]
    Disabled,
    /// Reports that the CLI was not found.
    #[error("`{0}` was not found; install it or set its path")]
    NotFound(String),
    /// Reports a configured path that is not absolute.
    #[error("the agent path must be absolute: {0}")]
    RelativePath(PathBuf),
    /// Reports a Hermes profile name the CLI would reject.
    #[error(
        "the Hermes profile name must be 1 to 64 characters of lowercase letters, digits, hyphens and underscores, starting with a letter or digit: {0}"
    )]
    BadProfile(String),
    /// Reports a prompt larger than [`MAX_PROMPT_BYTES`] or an empty one.
    #[error("the prompt must be 1 to {MAX_PROMPT_BYTES} bytes")]
    BadPrompt,
    /// Reports a run past its deadline; the process was stopped.
    #[error("the agent did not finish within {0:?}")]
    TimedOut(Duration),
    /// Reports a failure to start or talk to the process.
    #[error("the agent could not be run: {0}")]
    Io(#[from] io::Error),
    /// Reports a chat the session runtime has not started.
    #[error("the chat {0} has not been started in the session runtime")]
    NotStarted(String),
    /// Reports a chat id that cannot become a session name.
    #[error("the chat id {0} cannot be used as a session name")]
    BadChatId(String),
    /// Reports a chat working folder that is not absolute.
    #[error("the chat working folder must be absolute: {0}")]
    RelativeWorkdir(PathBuf),
    /// Reports a backend the session runtime does not host yet.
    #[error("the {0} backend has no session runtime yet")]
    SessionUnsupported(String),
}

/// The result of one finished run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentOutput {
    /// Holds the exit code, or `None` when a signal ended the process.
    pub exit_code: Option<i32>,
    /// Holds standard output, lossily decoded, capped.
    pub stdout: String,
    /// Holds standard error, lossily decoded, capped.
    pub stderr: String,
    /// Holds whether either stream was cut at [`MAX_OUTPUT_BYTES`].
    pub truncated: bool,
}

/// Returns whether the environment variable name `key` is `name`: exactly
/// on Unix, ignoring ASCII case on Windows, whose environment names are
/// case-insensitive (`Path` is the usual spelling there).
pub fn env_name_is(key: &OsStr, name: &str) -> bool {
    if cfg!(windows) {
        key.to_str().is_some_and(|k| k.eq_ignore_ascii_case(name))
    } else {
        key == name
    }
}

/// Returns the full path of `name` in the `PATH` value `path_var`, trying
/// the extensions in `PATHEXT` on Windows.
pub fn find_on_path(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    let extensions: Vec<String> = if cfg!(windows) {
        vec![".exe".into(), ".cmd".into(), ".bat".into(), String::new()]
    } else {
        vec![String::new()]
    };
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            extensions
                .iter()
                .map(move |ext| dir.join(format!("{name}{ext}")))
        })
        .find(|candidate| candidate.is_file())
}

/// Runs the agent CLI for the Terminal.
#[derive(Clone, Debug)]
pub struct AgentBridge {
    /// Holds the user's settings.
    settings: AgentSettings,
}

impl AgentBridge {
    /// Returns a bridge with `settings`.
    pub fn new(settings: AgentSettings) -> AgentBridge {
        AgentBridge { settings }
    }

    /// Returns the settings the bridge runs with. The session runtime
    /// reads them to build per-turn arguments; the shell rebuilds its
    /// bridge (and runtime) when the settings change.
    pub const fn settings(&self) -> &AgentSettings {
        &self.settings
    }

    /// Returns the CLI path for `self`, looking in the `PATH` of `env` when
    /// no path is configured.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Disabled`], [`AgentError::RelativePath`] or
    /// [`AgentError::NotFound`].
    pub fn locate(&self, env: &[(OsString, OsString)]) -> Result<PathBuf, AgentError> {
        if !self.settings.enabled {
            return Err(AgentError::Disabled);
        }
        let name = self.settings.kind.binary_name();
        match &self.settings.binary {
            Some(path) if !path.is_absolute() => Err(AgentError::RelativePath(path.clone())),
            Some(path) if path.is_file() => Ok(path.clone()),
            Some(path) => Err(AgentError::NotFound(path.display().to_string())),
            None => env
                .iter()
                .find(|(key, _)| env_name_is(key, "PATH"))
                .and_then(|(_, value)| find_on_path(name, value))
                .ok_or_else(|| AgentError::NotFound(name.to_string())),
        }
    }

    /// Runs the CLI once with `prompt` in the folder `workdir`, giving it
    /// only the variables of `parent_env` that [`AgentKind::passes_env`]
    /// allows (the shell passes its own environment, tests pass a fixed
    /// one).
    ///
    /// # Errors
    ///
    /// Returns an [`AgentError`]; a nonzero exit is not an error, it is in
    /// [`AgentOutput::exit_code`].
    pub fn run(
        &self,
        prompt: &str,
        workdir: &Path,
        parent_env: &[(OsString, OsString)],
    ) -> Result<AgentOutput, AgentError> {
        if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return Err(AgentError::BadPrompt);
        }
        let binary = self.locate(parent_env)?;
        let args = self.settings.command_args()?;
        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(workdir)
            .env_clear()
            .envs(
                parent_env
                    .iter()
                    .filter(|(key, _)| self.settings.kind.passes_env(key))
                    .map(|(k, v)| (k.as_os_str(), v.as_os_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no stderr pipe"))?;
        let out_reader = std::thread::spawn(move || read_capped(stdout));
        let err_reader = std::thread::spawn(move || read_capped(stderr));
        // A CLI that exits without reading its input closes the pipe; that
        // is its choice, not a bridge failure.
        let _ = stdin.write_all(prompt.as_bytes());
        drop(stdin);

        let deadline = Duration::from_secs(self.settings.timeout_secs.max(1));
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() >= deadline {
                // Stopping is best effort; the readers end with the pipes.
                let _ = child.kill();
                let _ = child.wait();
                return Err(AgentError::TimedOut(deadline));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let (stdout, out_cut) = out_reader
            .join()
            .map_err(|_| io::Error::other("stdout reader panicked"))??;
        let (stderr, err_cut) = err_reader
            .join()
            .map_err(|_| io::Error::other("stderr reader panicked"))??;
        Ok(AgentOutput {
            exit_code: status.code(),
            stdout,
            stderr,
            truncated: out_cut || err_cut,
        })
    }
}

/// Reads `stream` to its end, keeping at most [`MAX_OUTPUT_BYTES`]; returns
/// the text and whether it was cut. The session runtime reads its stderr
/// diagnostics with it.
pub(crate) fn read_capped(mut stream: impl Read) -> io::Result<(String, bool)> {
    let mut kept = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut cut = false;
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let room = MAX_OUTPUT_BYTES.saturating_sub(kept.len());
        if n > room {
            cut = true;
        }
        kept.extend_from_slice(&buffer[..n.min(room)]);
    }
    Ok((String::from_utf8_lossy(&kept).into_owned(), cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a disabled bridge refuses to locate or run anything.
    #[test]
    fn disabled_bridge_runs_nothing() {
        let bridge = AgentBridge::new(AgentSettings::default());
        let env = vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))];
        assert!(matches!(bridge.locate(&env), Err(AgentError::Disabled)));
        let dir = std::env::temp_dir();
        assert!(matches!(
            bridge.run("hello", &dir, &env),
            Err(AgentError::Disabled)
        ));
    }

    /// Checks path rules for a configured binary.
    #[test]
    fn configured_paths_must_be_absolute_and_exist() {
        let relative = AgentBridge::new(AgentSettings {
            enabled: true,
            binary: Some(PathBuf::from("bin/claude")),
            ..AgentSettings::default()
        });
        assert!(matches!(
            relative.locate(&[]),
            Err(AgentError::RelativePath(_))
        ));
        let missing = AgentBridge::new(AgentSettings {
            enabled: true,
            binary: Some(std::env::temp_dir().join("joseph-no-such-agent")),
            ..AgentSettings::default()
        });
        assert!(matches!(missing.locate(&[]), Err(AgentError::NotFound(_))));
        let no_path = AgentBridge::new(AgentSettings {
            enabled: true,
            ..AgentSettings::default()
        });
        assert!(matches!(no_path.locate(&[]), Err(AgentError::NotFound(_))));
    }

    /// Checks the invocation of each CLI.
    #[test]
    fn each_cli_reads_the_prompt_from_stdin() {
        assert_eq!(AgentKind::ClaudeCode.binary_name(), "claude");
        assert_eq!(AgentKind::ClaudeCode.args()[0], "-p");
        assert_eq!(AgentKind::Codex.args(), &["exec", "-"]);
        assert_eq!(AgentKind::Hermes.binary_name(), "hermes");
        assert_eq!(
            AgentKind::Hermes.args(),
            &[
                "chat",
                "--query-file",
                "-",
                "--format",
                "stream-json",
                "--source",
                "tool",
            ]
        );
        assert!(
            !PASSED_ENV
                .iter()
                .chain(NETWORK_ENV)
                .any(|v| v.contains("TOKEN") || v.contains("KEY"))
        );
    }

    /// Checks the global `-p NAME` profile flag: it goes before the
    /// subcommand, only for Hermes, only when a profile is set, and a
    /// malformed name is rejected before it can reach the command line.
    #[test]
    fn hermes_profile_flag_precedes_the_subcommand() {
        let hermes = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            hermes_profile: Some("night-desk".into()),
            ..AgentSettings::default()
        };
        assert_eq!(
            hermes.command_args().expect("valid profile"),
            [
                "-p",
                "night-desk",
                "chat",
                "--query-file",
                "-",
                "--format",
                "stream-json",
                "--source",
                "tool",
            ]
        );
        // No profile: Hermes's own sticky default applies, no `-p`.
        let bare = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            ..AgentSettings::default()
        };
        assert_eq!(
            bare.command_args().expect("no profile"),
            AgentKind::Hermes.args()
        );
        // The profile is ignored by the other backends (and `-p` there is
        // Claude's own print flag, not a profile).
        for kind in [AgentKind::ClaudeCode, AgentKind::Codex] {
            let other = AgentSettings {
                enabled: true,
                kind,
                hermes_profile: Some("night-desk".into()),
                ..AgentSettings::default()
            };
            assert_eq!(other.command_args().expect("other kind"), kind.args());
        }
        // Traversal and malformed names are rejected, not passed through.
        let too_long = "x".repeat(65);
        for bad in [
            "../etc",
            "..",
            "a/b",
            "a\\b",
            "Night",
            "night desk",
            "night.desk",
            "",
            "-lead",
            too_long.as_str(),
        ] {
            let settings = AgentSettings {
                enabled: true,
                kind: AgentKind::Hermes,
                hermes_profile: Some(bad.to_string()),
                ..AgentSettings::default()
            };
            assert!(
                matches!(settings.command_args(), Err(AgentError::BadProfile(_))),
                "{bad:?} must be rejected"
            );
        }
        // Valid shapes are accepted.
        let longest = "x".repeat(64);
        for good in [
            "a",
            "0",
            "night-desk",
            "night_desk",
            "desk-2",
            longest.as_str(),
        ] {
            assert!(is_valid_hermes_profile(good), "{good:?} must be valid");
        }
    }

    /// Checks the profile flag on its own: the session runtime puts the
    /// same validated pair before the subcommand of every turn.
    #[test]
    fn profile_flag_is_the_validated_pair_only() {
        let hermes = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            hermes_profile: Some("night-desk".into()),
            ..AgentSettings::default()
        };
        assert_eq!(hermes.profile_flag().expect("valid"), ["-p", "night-desk"]);
        let bad = AgentSettings {
            kind: AgentKind::Hermes,
            hermes_profile: Some("../night-desk".into()),
            ..AgentSettings::default()
        };
        assert!(matches!(bad.profile_flag(), Err(AgentError::BadProfile(_))));
        for kind in [AgentKind::ClaudeCode, AgentKind::Codex] {
            let other = AgentSettings {
                kind,
                hermes_profile: Some("night-desk".into()),
                ..AgentSettings::default()
            };
            assert!(other.profile_flag().expect("ignored").is_empty());
        }
    }

    /// Checks the allowlist: proxies and account folders pass, each CLI
    /// gets only its own sign-in, Hermes gets no sign-in at all (its
    /// profile folder is selected with `-p`), and Joseph's and Hermes's
    /// own variables never pass.
    #[test]
    fn only_allowed_variables_reach_each_cli() {
        let claude = AgentKind::ClaudeCode;
        let codex = AgentKind::Codex;
        let hermes = AgentKind::Hermes;
        for name in ["HTTPS_PROXY", "no_proxy", "NODE_EXTRA_CA_CERTS", "HOME"] {
            assert!(claude.passes_env(OsStr::new(name)), "{name}");
            assert!(codex.passes_env(OsStr::new(name)), "{name}");
            assert!(hermes.passes_env(OsStr::new(name)), "{name}");
        }
        for name in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "AWS_BEARER_TOKEN_BEDROCK",
            "ANTHROPIC_VERTEX_PROJECT_ID",
            "ANTHROPIC_FOUNDRY_API_KEY",
        ] {
            assert!(claude.passes_env(OsStr::new(name)), "{name}");
            assert!(!codex.passes_env(OsStr::new(name)), "{name}");
            assert!(!hermes.passes_env(OsStr::new(name)), "{name}");
        }
        for name in ["CODEX_HOME", "OPENAI_API_KEY"] {
            assert!(codex.passes_env(OsStr::new(name)), "{name}");
            assert!(!claude.passes_env(OsStr::new(name)), "{name}");
            assert!(!hermes.passes_env(OsStr::new(name)), "{name}");
        }
        // Hermes sign-in lives in its profile folder, selected with `-p`:
        // no environment variable of any kind carries it.
        assert!(hermes.sign_in_env().is_empty());
        for name in [
            "HERMES_YOLO_MODE",
            "HERMES_INTERACTIVE",
            "HERMES_GATEWAY_SESSION",
            "hermes_yolo_mode",
            "JOSEPH_MARKET_TOKEN",
            "JOSEPH_EXECUTION_TOKEN",
            "joseph_vault_key",
            "GITHUB_TOKEN",
            "SSH_AUTH_SOCK",
        ] {
            assert!(!claude.passes_env(OsStr::new(name)), "{name}");
            assert!(!codex.passes_env(OsStr::new(name)), "{name}");
            assert!(!hermes.passes_env(OsStr::new(name)), "{name}");
        }
        for list in [
            PASSED_ENV,
            NETWORK_ENV,
            CLAUDE_CODE_ENV,
            CODEX_ENV,
            hermes.sign_in_env(),
        ] {
            assert!(
                list.iter().all(
                    |name| !name.starts_with(JOSEPH_ENV_PREFIX) && !name.starts_with("HERMES_")
                )
            );
        }
    }

    /// Checks that environment names match exactly on Unix and without
    /// case on Windows, where `PATH` is usually spelled `Path`.
    #[test]
    fn environment_names_follow_the_platform() {
        assert!(env_name_is(OsStr::new("PATH"), "PATH"));
        assert!(!env_name_is(OsStr::new("PATHX"), "PATH"));
        assert_eq!(env_name_is(OsStr::new("Path"), "PATH"), cfg!(windows));
    }

    /// Checks prompt limits.
    #[test]
    fn prompts_are_bounded() {
        let bridge = AgentBridge::new(AgentSettings {
            enabled: true,
            ..AgentSettings::default()
        });
        let dir = std::env::temp_dir();
        assert!(matches!(
            bridge.run("", &dir, &[]),
            Err(AgentError::BadPrompt)
        ));
        let huge = "x".repeat(MAX_PROMPT_BYTES + 1);
        assert!(matches!(
            bridge.run(&huge, &dir, &[]),
            Err(AgentError::BadPrompt)
        ));
    }
}
