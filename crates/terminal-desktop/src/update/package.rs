// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The platform side of an update: keeping the running version, turning a
//! verified package into a program the trial can start, and putting a
//! committed version in place.
//!
//! | Installation | Package | Trial starts | Activation |
//! | --- | --- | --- | --- |
//! | Linux AppImage | `.AppImage` | the staged AppImage | the AppImage file is replaced |
//! | macOS app bundle | `.dmg` | the `.app` copied out of the disk image | the bundle is replaced |
//! | Windows MSI | `.msi` | the program from an administrative image of the MSI | `msiexec /i` installs it |
//!
//! The running version is kept for [`Installer::roll_back`]: a copy of the
//! AppImage or the app bundle. The MSI that installed a Windows version is
//! not on disk after its installation, so on Windows only versions that
//! came through the updater (whose MSI is kept) can be rolled back to.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};

use thiserror::Error;

use super::install::{InstallError, Installed, Installer};

/// The payload file name of an AppImage version.
pub const APPIMAGE_FILE: &str = "Joseph_Terminal.AppImage";

/// The payload name of a macOS version: an app bundle folder.
pub const APP_BUNDLE_FILE: &str = "Joseph_Terminal.app";

/// The payload file name of a Windows version.
pub const MSI_FILE: &str = "Joseph_Terminal.msi";

/// The app's executable name (`mainBinaryName` in `tauri.conf.json`).
pub const MAIN_BINARY: &str = "joseph-desktop";

/// The folder next to an MSI payload that holds its administrative image.
const MSI_IMAGE_DIR: &str = "image";

/// Why a package step failed.
#[derive(Debug, Error)]
pub enum PackageError {
    /// Reports a failure of the updates folder.
    #[error(transparent)]
    Install(#[from] InstallError),
    /// Reports a file system failure.
    #[error("the update could not be put in place: {0}")]
    Io(#[from] io::Error),
    /// Reports a platform tool (`hdiutil`, `ditto`, `msiexec`) that failed.
    #[error("`{tool}` failed: {detail}")]
    Tool {
        /// Holds the tool's name.
        tool: &'static str,
        /// Holds its exit status and error output.
        detail: String,
    },
    /// Reports a package without the expected app.
    #[error("the update package has no {0}")]
    Missing(String),
    /// Reports a rollback target whose package is not kept.
    #[error("the package of version {0} is not kept; install it again to roll back")]
    NotKept(String),
}

/// How the running app was installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    /// Holds the AppImage file the desktop launches (Linux).
    AppImage(PathBuf),
    /// Holds the `.app` bundle (macOS).
    MacApp(PathBuf),
    /// Reports an installation by the Windows MSI.
    Msi,
}

/// What [`activate`] started.
#[derive(Debug)]
pub enum Activation {
    /// Reports that the version is in place.
    Done,
    /// Holds the installer process that puts the version in place (`msiexec`
    /// on Windows). It needs the running app to exit; callers that are the
    /// running app exit, tests wait for it.
    Installing(Child),
}

impl Installation {
    /// Returns the running installation: the AppImage named by `APPIMAGE` on
    /// Linux, the app bundle around the executable on macOS (not a
    /// translocated or read-only copy), the MSI installation on Windows.
    /// `None` means the app is updated by its package manager or installer.
    pub fn detect() -> Option<Installation> {
        if cfg!(target_os = "linux") {
            return std::env::var_os("APPIMAGE")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
                .map(Installation::AppImage);
        }
        if cfg!(target_os = "macos") {
            let exe = std::env::current_exe().ok()?;
            return bundle_of(&exe)
                .filter(|b| updatable_bundle(b))
                .map(Installation::MacApp);
        }
        if cfg!(windows) {
            return Some(Installation::Msi);
        }
        None
    }

    /// Returns the payload name the updates folder keeps for this kind.
    pub fn payload_file(&self) -> &'static str {
        match self {
            Installation::AppImage(_) => APPIMAGE_FILE,
            Installation::MacApp(_) => APP_BUNDLE_FILE,
            Installation::Msi => MSI_FILE,
        }
    }
}

/// Returns the `.app` bundle holding the executable `exe`
/// (`<bundle>.app/Contents/MacOS/<exe>`), if it is in one.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    is_bundle.then(|| bundle.to_path_buf())
}

/// Returns whether `bundle` can be replaced in place: not a copy that
/// macOS translocated for a quarantined download, not on a mounted disk
/// image.
fn updatable_bundle(bundle: &Path) -> bool {
    let text = bundle.to_string_lossy();
    !text.contains("/AppTranslocation/") && !text.starts_with("/Volumes/")
}

/// Returns the executable inside the macOS app bundle `bundle`.
pub fn bundle_executable(bundle: &Path) -> PathBuf {
    bundle.join("Contents").join("MacOS").join(MAIN_BINARY)
}

/// Runs `command` for `tool` and returns its output when it exits with
/// success.
fn run(tool: &'static str, command: &mut Command) -> Result<Output, PackageError> {
    let output = command.output().map_err(|e| PackageError::Tool {
        tool,
        detail: e.to_string(),
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(PackageError::Tool {
            tool,
            detail: format!(
                "{}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        })
    }
}

/// Copies the app bundle `from` to `to` with `ditto`, which keeps the
/// bundle's symbolic links, extended attributes and code signature.
fn copy_bundle(from: &Path, to: &Path) -> Result<(), PackageError> {
    run("ditto", Command::new("ditto").arg(from).arg(to)).map(|_| ())
}

/// Returns the first entry of `dir` whose name ends in `.app`.
fn find_app(dir: &Path) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "app") {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Returns the first file named `name` under `dir`, searching depth first.
fn find_file(dir: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if let Some(found) = find_file(&path, name)? {
                return Ok(Some(found));
            }
        } else if path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Mounts the disk image `dmg` read-only, copies the app bundle in it to
/// `dest` and unmounts it (macOS).
///
/// # Errors
///
/// Returns a [`PackageError`] when the image cannot be mounted, holds no
/// app or cannot be copied.
pub fn extract_dmg_app(dmg: &Path, dest: &Path) -> Result<(), PackageError> {
    let mount = dest.with_extension("mount");
    fs::create_dir_all(&mount)?;
    run(
        "hdiutil",
        Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet"])
            .arg("-mountpoint")
            .arg(&mount)
            .arg(dmg),
    )?;
    let copied = find_app(&mount)
        .map_err(PackageError::from)
        .and_then(|app| app.ok_or_else(|| PackageError::Missing("app bundle".into())))
        .and_then(|app| copy_bundle(&app, dest));
    // Detaching is cleanup; a busy image is released at the next restart.
    let _ = run(
        "hdiutil",
        Command::new("hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&mount),
    );
    let _ = fs::remove_dir(&mount);
    copied
}

/// Adds `NAME="value"` to `command` as `msiexec` expects it: one argument
/// with only the value quoted, which the standard argument quoting cannot
/// produce on Windows.
fn msi_property(command: &mut Command, name: &str, value: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.raw_arg(format!("{name}=\"{}\"", value.display()));
    }
    #[cfg(not(windows))]
    {
        command.arg(format!("{name}={}", value.display()));
    }
}

/// Unpacks the MSI `msi` into the administrative image `image` without
/// installing it, and returns the app's executable in it (Windows).
///
/// # Errors
///
/// Returns a [`PackageError`] when `msiexec` fails or the image holds no
/// executable.
pub fn extract_msi(msi: &Path, image: &Path) -> Result<PathBuf, PackageError> {
    fs::create_dir_all(image)?;
    let mut command = Command::new("msiexec");
    command
        .arg("/a")
        .arg(msi)
        .arg("/qn")
        .arg("/l*v")
        .arg(image.with_extension("log"));
    msi_property(&mut command, "TARGETDIR", image);
    run("msiexec", &mut command)?;
    let exe = format!("{MAIN_BINARY}.exe");
    find_file(image, &exe)?.ok_or(PackageError::Missing(exe))
}

/// Keeps a copy of the running `version` of `installation` in the updates
/// folder so [`Installer::roll_back`] can return to it, and records it as
/// current when nothing is recorded yet. Does nothing for a version that
/// is already kept, or on Windows (see the module documentation).
///
/// # Errors
///
/// Returns a [`PackageError`] when the copy fails.
pub fn keep_running(
    installer: &Installer,
    installation: &Installation,
    version: &str,
) -> Result<(), PackageError> {
    installer.adopt_running(version, installation.payload_file())?;
    let Some(running) = installer.state()?.current.filter(|c| c.version == version) else {
        return Ok(());
    };
    let kept = installer.payload_path(&running)?;
    if kept.exists() {
        return Ok(());
    }
    if let Some(parent) = kept.parent() {
        fs::create_dir_all(parent)?;
    }
    match installation {
        Installation::AppImage(file) => {
            fs::copy(file, &kept)?;
        }
        Installation::MacApp(bundle) => copy_bundle(bundle, &kept)?,
        Installation::Msi => {}
    }
    Ok(())
}

/// Stages the verified package `bytes` of `version` for `installation`
/// as the trial and returns the program the trial starts. A package that
/// cannot be unpacked stages nothing.
///
/// # Errors
///
/// Returns a [`PackageError`] for storage failures or a package that cannot
/// be unpacked.
pub fn stage(
    installer: &Installer,
    installation: &Installation,
    version: &str,
    bytes: &[u8],
) -> Result<PathBuf, PackageError> {
    match installation {
        Installation::AppImage(_) => Ok(installer.stage(version, APPIMAGE_FILE, bytes)?),
        Installation::MacApp(_) => {
            let mut unpacked = Ok(());
            let bundle = installer.stage_with(version, APP_BUNDLE_FILE, |dest| {
                let dmg = dest.with_extension("dmg");
                fs::write(&dmg, bytes)?;
                unpacked = extract_dmg_app(&dmg, dest);
                let _ = fs::remove_file(&dmg);
                match &unpacked {
                    Ok(()) => Ok(()),
                    Err(error) => Err(io::Error::other(error.to_string())),
                }
            });
            unpacked?;
            Ok(bundle_executable(&bundle?))
        }
        Installation::Msi => {
            let mut program = None;
            installer.stage_with(version, MSI_FILE, |msi| {
                fs::write(msi, bytes)?;
                let image = msi.with_file_name(MSI_IMAGE_DIR);
                let exe = extract_msi(msi, &image).map_err(|e| io::Error::other(e.to_string()))?;
                program = Some(exe);
                Ok(())
            })?;
            program.ok_or_else(|| PackageError::Missing(format!("{MAIN_BINARY}.exe")))
        }
    }
}

/// Puts version `installed` (the committed trial, or the previous version
/// after [`Installer::roll_back`]) in place of `installation`.
///
/// # Errors
///
/// Returns [`PackageError::NotKept`] when the version's package is not in
/// the updates folder, or another [`PackageError`] when it cannot be put
/// in place.
pub fn activate(
    installer: &Installer,
    installation: &Installation,
    installed: &Installed,
) -> Result<Activation, PackageError> {
    let payload = installer.payload_path(installed)?;
    if !payload.exists() {
        return Err(PackageError::NotKept(installed.version.clone()));
    }
    match installation {
        Installation::AppImage(file) => {
            let next = file.with_extension("AppImage.next");
            fs::copy(&payload, &next)?;
            fs::rename(&next, file)?;
            Ok(Activation::Done)
        }
        Installation::MacApp(bundle) => {
            replace_bundle(&payload, bundle)?;
            Ok(Activation::Done)
        }
        Installation::Msi => {
            let mut command = Command::new("msiexec");
            command
                .arg("/i")
                .arg(&payload)
                .args(["/passive", "/norestart", "/l*v"])
                .arg(payload.with_extension("install.log"));
            Ok(Activation::Installing(command.spawn()?))
        }
    }
}

/// Replaces the app bundle `bundle` with a copy of `from`: the copy is made
/// beside it first, then swapped in with two renames, so a failure leaves
/// the old bundle in place.
fn replace_bundle(from: &Path, bundle: &Path) -> Result<(), PackageError> {
    let name = bundle
        .file_name()
        .ok_or_else(|| PackageError::Missing("app bundle name".into()))?
        .to_string_lossy()
        .into_owned();
    let next = bundle.with_file_name(format!(".{name}.next"));
    let old = bundle.with_file_name(format!(".{name}.old"));
    for leftover in [&next, &old] {
        if leftover.exists() {
            fs::remove_dir_all(leftover)?;
        }
    }
    copy_bundle(from, &next)?;
    fs::rename(bundle, &old)?;
    if let Err(error) = fs::rename(&next, bundle) {
        // Put the old bundle back; the error is what the caller sees.
        let _ = fs::rename(&old, bundle);
        return Err(error.into());
    }
    // The old bundle is no longer launched; removing it is cleanup.
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks finding the bundle around a macOS executable.
    #[test]
    fn finds_the_bundle_of_an_executable() {
        let exe = Path::new("/Applications/Joseph Terminal.app/Contents/MacOS/joseph-desktop");
        assert_eq!(
            bundle_of(exe),
            Some(PathBuf::from("/Applications/Joseph Terminal.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/bin/joseph-desktop")), None);
        assert_eq!(
            bundle_of(Path::new("/opt/Joseph/Contents/MacOS/joseph-desktop")),
            None
        );
        assert!(updatable_bundle(Path::new(
            "/Applications/Joseph Terminal.app"
        )));
        assert!(!updatable_bundle(Path::new(
            "/private/var/folders/x/AppTranslocation/1/d/Joseph Terminal.app"
        )));
        assert!(!updatable_bundle(Path::new(
            "/Volumes/Joseph/Joseph Terminal.app"
        )));
        assert_eq!(
            bundle_executable(Path::new("/A/J.app")),
            PathBuf::from("/A/J.app/Contents/MacOS/joseph-desktop")
        );
    }

    /// Checks that every kind keeps a payload name the updates folder takes.
    #[test]
    fn payload_names_are_safe() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installer = Installer::new(dir.path());
        for installation in [
            Installation::AppImage(dir.path().join("a")),
            Installation::MacApp(dir.path().join("b.app")),
            Installation::Msi,
        ] {
            let installed = Installed {
                version: "1.0.0".into(),
                file: installation.payload_file().into(),
            };
            assert!(installer.payload_path(&installed).is_ok());
        }
    }

    /// Checks the AppImage cycle with plain files: keep, stage, activate,
    /// roll back and activate the previous version.
    #[test]
    fn appimage_is_kept_replaced_and_rolled_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let launched = dir.path().join("Joseph.AppImage");
        fs::write(&launched, b"v1").expect("writes");
        let installation = Installation::AppImage(launched.clone());
        let installer = Installer::new(dir.path().join("updates"));
        keep_running(&installer, &installation, "0.1.0").expect("keeps");
        let program = stage(&installer, &installation, "0.2.0", b"v2").expect("stages");
        assert_eq!(fs::read(&program).expect("reads"), b"v2");
        let state = installer.commit_trial("0.2.0").expect("commits");
        let current = state.current.expect("current");
        assert!(matches!(
            activate(&installer, &installation, &current).expect("activates"),
            Activation::Done
        ));
        assert_eq!(fs::read(&launched).expect("reads"), b"v2");
        installer.roll_back().expect("rolls back");
        let previous = installer.state().expect("state").current.expect("current");
        activate(&installer, &installation, &previous).expect("activates");
        assert_eq!(fs::read(&launched).expect("reads"), b"v1");
    }

    /// Checks that a version whose package is not kept cannot be activated.
    #[test]
    fn missing_packages_are_reported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installer = Installer::new(dir.path());
        let installed = Installed {
            version: "0.1.0".into(),
            file: MSI_FILE.into(),
        };
        assert!(matches!(
            activate(&installer, &Installation::Msi, &installed),
            Err(PackageError::NotKept(v)) if v == "0.1.0"
        ));
    }
}
