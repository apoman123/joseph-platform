// SPDX-License-Identifier: MIT
//! The optional bridge to a locally installed coding agent CLI.
//!
//! When the user turns it on in the desktop settings (it is off by
//! default), the shell can run a locally installed Claude Code (`claude`)
//! or Codex (`codex`) CLI with a prompt from the Terminal and show its
//! answer. The bridge is deliberately narrow:
//!
//! - it runs nothing while [`AgentSettings::enabled`] is false;
//! - it starts the binary directly, never through a shell, and passes the
//!   prompt on standard input, not on the command line;
//! - the child gets a cleared environment with only the variables in
//!   [`PASSED_ENV`] (paths, locale, home and temp folders): no Joseph
//!   session token, no provider API key and nothing else the shell holds.
//!   The CLI uses its own sign-in stored under the user's home folder;
//! - it runs in a working folder the caller chooses (the shell uses an
//!   empty folder under its data directory), with a deadline and capped
//!   output.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The environment variables passed to the agent; everything else is
/// cleared.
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
}

impl AgentKind {
    /// Returns the executable name looked up on `PATH` for `self`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "claude",
            AgentKind::Codex => "codex",
        }
    }

    /// Returns the arguments that make `self` answer one prompt read from
    /// standard input and exit.
    pub const fn args(self) -> &'static [&'static str] {
        match self {
            AgentKind::ClaudeCode => &["-p", "--output-format", "text"],
            AgentKind::Codex => &["exec", "-"],
        }
    }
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
    /// Holds the deadline for one run, in seconds.
    pub timeout_secs: u64,
}

impl Default for AgentSettings {
    /// Returns the bridge turned off, Claude Code on `PATH`, 5 minutes.
    fn default() -> AgentSettings {
        AgentSettings {
            enabled: false,
            kind: AgentKind::ClaudeCode,
            binary: None,
            timeout_secs: 300,
        }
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
    /// Reports a prompt larger than [`MAX_PROMPT_BYTES`] or an empty one.
    #[error("the prompt must be 1 to {MAX_PROMPT_BYTES} bytes")]
    BadPrompt,
    /// Reports a run past its deadline; the process was stopped.
    #[error("the agent did not finish within {0:?}")]
    TimedOut(Duration),
    /// Reports a failure to start or talk to the process.
    #[error("the agent could not be run: {0}")]
    Io(#[from] io::Error),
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
    /// only the [`PASSED_ENV`] variables of `parent_env` (the shell passes
    /// its own environment, tests pass a fixed one).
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
        let mut command = Command::new(&binary);
        command
            .args(self.settings.kind.args())
            .current_dir(workdir)
            .env_clear()
            .envs(
                parent_env
                    .iter()
                    .filter(|(key, _)| PASSED_ENV.iter().any(|allowed| env_name_is(key, allowed)))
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
/// the text and whether it was cut.
fn read_capped(mut stream: impl Read) -> io::Result<(String, bool)> {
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
        assert!(
            !PASSED_ENV
                .iter()
                .any(|v| v.contains("TOKEN") || v.contains("KEY"))
        );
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
