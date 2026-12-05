// SPDX-License-Identifier: AGPL-3.0-only
//! `desktop-release`: makes and signs desktop update manifests (an example,
//! so packages do not ship it: `cargo run --example desktop-release -- ...`).
//!
//! ```text
//! desktop-release keygen <secret-key-file>
//! desktop-release manifest --version 0.2.0 [--channel stable]
//!     [--released-at-ms N] [--notes TEXT]
//!     --artifact <target> <url> <file> [--artifact ...]
//! desktop-release sign <manifest.json>   (key in JOSEPH_UPDATE_SIGNING_KEY
//!                                         or --key <secret-key-file>)
//! desktop-release verify --public-key <base64> <signed.json>
//! ```
//!
//! `keygen` writes the secret seed (base64) to a new file readable only by
//! its owner and prints the public key to pin in the build
//! (`JOSEPH_UPDATE_PUBLIC_KEYS`). Release CI keeps the secret in a secret
//! store and passes it through the environment.

use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use joseph_terminal_desktop::update::{
    self, Artifact, MANIFEST_SCHEMA_VERSION, PRODUCT, SignedManifest, UpdateManifest,
};
use sha2::{Digest as _, Sha256};

/// The environment variable holding the base64 signing key for `sign`.
const SIGNING_KEY_ENV: &str = "JOSEPH_UPDATE_SIGNING_KEY";

/// Prints `message` to stderr and returns the failure exit code.
fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("desktop-release: {message}");
    ExitCode::FAILURE
}

/// Runs the command line and returns the exit code.
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("keygen") => keygen(&args[1..]),
        Some("manifest") => manifest(&args[1..]),
        Some("sign") => sign(&args[1..]),
        Some("verify") => verify(&args[1..]),
        _ => Err("usage: desktop-release keygen|manifest|sign|verify ...".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => fail(message),
    }
}

/// Writes a new secret key to the file named in `args` and prints its
/// public key and key id.
fn keygen(args: &[String]) -> Result<(), String> {
    let [path] = args else {
        return Err("usage: keygen <secret-key-file>".into());
    };
    let key = update::generate_signing_key();
    let secret = update::encode_signing_key(&key);
    write_private(Path::new(path), secret.as_bytes()).map_err(|e| format!("{path}: {e}"))?;
    println!(
        "public_key={}",
        update::encode_public_key(&key.verifying_key())
    );
    println!("key_id={}", update::key_id(&key.verifying_key()));
    Ok(())
}

/// Creates `path` (refusing to overwrite) readable only by its owner and
/// writes `bytes`.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// Prints an unsigned manifest built from the flags in `args`, hashing
/// each artifact file.
fn manifest(args: &[String]) -> Result<(), String> {
    let mut version = None;
    let mut channel = "stable".to_string();
    let mut notes = String::new();
    let mut released_at_ms = None;
    let mut artifacts = Vec::new();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let mut value = || {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--version" => version = Some(value()?),
            "--channel" => channel = value()?,
            "--notes" => notes = value()?,
            "--released-at-ms" => {
                released_at_ms = Some(value()?.parse::<i64>().map_err(|e| e.to_string())?);
            }
            "--artifact" => {
                let target = value()?;
                let url = value()?;
                let file = value()?;
                let bytes = fs::read(&file).map_err(|e| format!("{file}: {e}"))?;
                let digest = Sha256::digest(&bytes);
                artifacts.push(Artifact {
                    target,
                    url,
                    sha256: digest.iter().map(|b| format!("{b:02x}")).collect(),
                    size: bytes.len() as u64,
                });
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    let version = version.ok_or("--version is required")?;
    semver::Version::parse(&version).map_err(|e| format!("--version: {e}"))?;
    let released_at_ms = match released_at_ms {
        Some(ms) => ms,
        None => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis()
            .try_into()
            .map_err(|_| "clock out of range".to_string())?,
    };
    let manifest = UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        product: PRODUCT.into(),
        channel,
        version,
        released_at_ms,
        notes,
        artifacts,
    };
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
}

/// Signs the manifest file named in `args` and prints the envelope.
fn sign(args: &[String]) -> Result<(), String> {
    let (key_text, path) = match args {
        [flag, key_file, path] if flag == "--key" => (
            zeroize::Zeroizing::new(
                fs::read_to_string(key_file).map_err(|e| format!("{key_file}: {e}"))?,
            ),
            path,
        ),
        [path] => (
            zeroize::Zeroizing::new(
                std::env::var(SIGNING_KEY_ENV)
                    .map_err(|_| format!("{SIGNING_KEY_ENV} is not set"))?,
            ),
            path,
        ),
        _ => return Err("usage: sign [--key <secret-key-file>] <manifest.json>".into()),
    };
    let key = update::parse_signing_key(&key_text).map_err(|e| e.to_string())?;
    let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let manifest: UpdateManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("{path} is not a manifest: {e}"))?;
    semver::Version::parse(&manifest.version).map_err(|e| format!("version: {e}"))?;
    let envelope = update::sign_manifest(&bytes, &key);
    let json = serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(())
}

/// Verifies the envelope named in `args` against a public key and prints
/// the manifest's version.
fn verify(args: &[String]) -> Result<(), String> {
    let [flag, public, path] = args else {
        return Err("usage: verify --public-key <base64> <signed.json>".into());
    };
    if flag != "--public-key" {
        return Err("usage: verify --public-key <base64> <signed.json>".into());
    }
    let key = update::parse_public_key(public).map_err(|e| e.to_string())?;
    let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let envelope: SignedManifest = update::parse_envelope(&bytes).map_err(|e| e.to_string())?;
    let manifest = update::verify_manifest(&envelope, &[key]).map_err(|e| e.to_string())?;
    println!(
        "verified {} {} ({})",
        manifest.product, manifest.version, manifest.channel
    );
    Ok(())
}
