// SPDX-License-Identifier: MIT
//! Signed update checks, offered only with the user's consent.
//!
//! A release publishes a [`SignedManifest`] at the update feed URL: the
//! manifest JSON as base64 bytes, an Ed25519 signature over exactly those
//! bytes, and the id of the signing key. [`UpdatePolicy::evaluate`] checks,
//! in this order, before anything is shown to the user:
//!
//! 1. the envelope names a key this build trusts ([`key_id`] of a pinned
//!    [`VerifyingKey`]), so keys can be rotated by shipping the next key in
//!    a release before signing with it;
//! 2. the signature verifies (`verify_strict`, which rejects malleable and
//!    small-order encodings) over the raw manifest bytes, so no JSON
//!    canonicalization is involved;
//! 3. the manifest is for this product and channel, at a supported schema
//!    version, not older than the last manifest accepted (a replayed old
//!    manifest cannot roll users back) and newer than the running version;
//! 4. it has an `https` artifact for this platform target, with a SHA-256
//!    digest and size.
//!
//! The result is an [`UpdateOffer`]. Nothing is downloaded until the user
//! accepts it: [`UpdateOffer::accept`] is the only way to get the
//! [`ConsentedUpdate`] that [`download_artifact`] takes, and the GUI calls
//! it only from the user's click. The downloaded bytes must match the
//! signed digest ([`verify_artifact`]). Installing and rolling back are in
//! [`install`].
//!
//! Checking itself contacts the feed, so it also happens only when the user
//! asks or has turned on automatic checks (off by default). With automatic
//! checks on, the shell checks once when it starts ([`check_at_start`]);
//! a trial start of a new version does not.

pub mod install;
pub mod package;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use url::Url;

use crate::settings::UpdateSettings;

/// The product name every manifest must carry.
pub const PRODUCT: &str = "joseph-terminal-desktop";

/// The manifest schema version this build reads.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// The largest signed manifest accepted from the feed, in bytes.
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// The largest artifact downloaded, in bytes.
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

/// Why an update manifest or artifact was rejected.
#[derive(Debug, Error)]
pub enum UpdateError {
    /// Reports a feed response that is not a signed manifest envelope.
    #[error("the update feed returned a malformed envelope: {0}")]
    Envelope(String),
    /// Reports a manifest signed by a key this build does not trust.
    #[error("the update manifest is signed by unknown key `{0}`")]
    UnknownKey(String),
    /// Reports a signature that does not verify.
    #[error("the update manifest signature is invalid")]
    BadSignature,
    /// Reports a signed manifest whose contents cannot be read.
    #[error("the update manifest is malformed: {0}")]
    Manifest(String),
    /// Reports a manifest for another product or channel.
    #[error("the update manifest is for `{product}` on `{channel}`")]
    WrongTarget {
        /// Holds the product named by the manifest.
        product: String,
        /// Holds the channel named by the manifest.
        channel: String,
    },
    /// Reports a manifest older than one already accepted (a replay).
    #[error("the update manifest is older than one already seen")]
    Replayed,
    /// Reports a manifest with no artifact for this platform.
    #[error("the update has no artifact for `{0}`")]
    NoArtifact(String),
    /// Reports an artifact URL that is not `https`.
    #[error("the update artifact URL `{0}` is not https")]
    InsecureUrl(String),
    /// Reports downloaded bytes that do not match the signed digest or size.
    #[error("the downloaded update does not match the signed digest")]
    DigestMismatch,
    /// Reports a response larger than the limit.
    #[error("the update download exceeds {0} bytes")]
    TooLarge(u64),
    /// Reports a network failure.
    #[error("the update feed could not be reached: {0}")]
    Network(String),
    /// Reports a bad public or secret key encoding.
    #[error("the key is not a base64 Ed25519 key: {0}")]
    Key(String),
}

/// The envelope served by the update feed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedManifest {
    /// Holds the manifest JSON bytes, standard base64.
    pub manifest: String,
    /// Holds the Ed25519 signature over the decoded manifest bytes, base64.
    pub signature: String,
    /// Holds the [`key_id`] of the signing key.
    pub key_id: String,
}

/// One downloadable build in a manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Holds the platform target, see [`current_target`].
    pub target: String,
    /// Holds the download URL (`https`).
    pub url: String,
    /// Holds the lowercase hex SHA-256 digest of the file.
    pub sha256: String,
    /// Holds the file size in bytes.
    pub size: u64,
}

/// The signed description of one release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    /// Holds the manifest schema version, [`MANIFEST_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Holds the product name, [`PRODUCT`].
    pub product: String,
    /// Holds the release channel, such as `stable`.
    pub channel: String,
    /// Holds the release version (semver).
    pub version: String,
    /// Holds the release time, UTC epoch milliseconds.
    pub released_at_ms: i64,
    /// Holds the release notes shown with the offer.
    #[serde(default)]
    pub notes: String,
    /// Holds the builds of this release.
    pub artifacts: Vec<Artifact>,
}

/// An update the user may choose to install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateOffer {
    /// Holds the offered version.
    pub version: String,
    /// Holds the release notes.
    pub notes: String,
    /// Holds the release time, UTC epoch milliseconds.
    pub released_at_ms: i64,
    /// Holds the artifact for this platform.
    pub artifact: Artifact,
}

/// An offer the user accepted; the only input [`download_artifact`] takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentedUpdate {
    /// Holds the accepted offer.
    offer: UpdateOffer,
}

impl UpdateOffer {
    /// Records the user's consent to install `self`. Call this only from an
    /// explicit user action (the Install button), never automatically.
    pub fn accept(self) -> ConsentedUpdate {
        ConsentedUpdate { offer: self }
    }
}

impl ConsentedUpdate {
    /// Returns the accepted offer of `self`.
    pub fn offer(&self) -> &UpdateOffer {
        &self.offer
    }
}

/// The outcome of evaluating a verified manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    /// Reports that the running version is current.
    UpToDate {
        /// Holds the latest version in the feed.
        latest: String,
    },
    /// Reports that the user previously refused or rolled back this version.
    Skipped {
        /// Holds the skipped version.
        version: String,
    },
    /// Offers an update.
    Available(UpdateOffer),
}

/// What this build trusts and runs, used to judge a manifest.
#[derive(Clone, Debug)]
pub struct UpdatePolicy {
    /// Holds the pinned signing keys.
    pub trusted_keys: Vec<VerifyingKey>,
    /// Holds the channel this installation follows.
    pub channel: String,
    /// Holds the running version.
    pub current_version: Version,
    /// Holds the platform target of this build.
    pub target: String,
    /// Holds the release time of the newest manifest accepted before, so an
    /// older one is refused.
    pub last_seen_released_at_ms: Option<i64>,
    /// Holds versions never to offer again (refused or rolled back).
    pub skipped_versions: Vec<String>,
}

/// Returns the platform target of this build, such as
/// `linux-x86_64-appimage`, `macos-aarch64-dmg` or `windows-x86_64-msi`.
pub fn current_target() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    let package = match os {
        "macos" => "dmg",
        "windows" => "msi",
        _ => "appimage",
    };
    format!("{os}-{}-{package}", std::env::consts::ARCH)
}

/// Returns the id of `key`: the first 8 bytes of its SHA-256, in hex.
pub fn key_id(key: &VerifyingKey) -> String {
    let digest = Sha256::digest(key.as_bytes());
    to_hex(&digest[..8])
}

/// Returns `bytes` as lowercase hex.
fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Reads a base64 Ed25519 public key from `text`.
///
/// # Errors
///
/// Returns [`UpdateError::Key`] when `text` is not 32 base64 bytes of a
/// valid point.
pub fn parse_public_key(text: &str) -> Result<VerifyingKey, UpdateError> {
    let bytes = BASE64
        .decode(text.trim())
        .map_err(|e| UpdateError::Key(e.to_string()))?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| UpdateError::Key("expected 32 bytes".into()))?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| UpdateError::Key(e.to_string()))
}

/// Reads a base64 Ed25519 secret key (the 32-byte seed) from `text`.
///
/// # Errors
///
/// Returns [`UpdateError::Key`] when `text` is not 32 base64 bytes.
pub fn parse_signing_key(text: &str) -> Result<SigningKey, UpdateError> {
    let bytes = zeroize::Zeroizing::new(
        BASE64
            .decode(text.trim())
            .map_err(|e| UpdateError::Key(e.to_string()))?,
    );
    let seed: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| UpdateError::Key("expected 32 bytes".into()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Returns `key` as base64 for configuration files and build variables.
pub fn encode_public_key(key: &VerifyingKey) -> String {
    BASE64.encode(key.as_bytes())
}

/// Returns the seed of `key` as base64, for the release key file.
pub fn encode_signing_key(key: &SigningKey) -> zeroize::Zeroizing<String> {
    zeroize::Zeroizing::new(BASE64.encode(key.to_bytes()))
}

/// Returns a fresh signing key from the OS random source.
pub fn generate_signing_key() -> SigningKey {
    SigningKey::generate(&mut rand_core::OsRng)
}

/// Signs the manifest bytes `manifest_json` with `key` into an envelope.
pub fn sign_manifest(manifest_json: &[u8], key: &SigningKey) -> SignedManifest {
    let signature = key.sign(manifest_json);
    SignedManifest {
        manifest: BASE64.encode(manifest_json),
        signature: BASE64.encode(signature.to_bytes()),
        key_id: key_id(&key.verifying_key()),
    }
}

/// Verifies `envelope` against `trusted_keys` and returns the manifest.
///
/// # Errors
///
/// Returns [`UpdateError::UnknownKey`], [`UpdateError::BadSignature`],
/// [`UpdateError::Envelope`] or [`UpdateError::Manifest`].
pub fn verify_manifest(
    envelope: &SignedManifest,
    trusted_keys: &[VerifyingKey],
) -> Result<UpdateManifest, UpdateError> {
    let key = trusted_keys
        .iter()
        .find(|key| key_id(key) == envelope.key_id)
        .ok_or_else(|| UpdateError::UnknownKey(envelope.key_id.clone()))?;
    let bytes = BASE64
        .decode(&envelope.manifest)
        .map_err(|e| UpdateError::Envelope(e.to_string()))?;
    let signature = BASE64
        .decode(&envelope.signature)
        .map_err(|e| UpdateError::Envelope(e.to_string()))?;
    let signature = Signature::from_slice(&signature).map_err(|_| UpdateError::BadSignature)?;
    key.verify_strict(&bytes, &signature)
        .map_err(|_| UpdateError::BadSignature)?;
    serde_json::from_slice(&bytes).map_err(|e| UpdateError::Manifest(e.to_string()))
}

/// Reads a feed response body into an envelope.
///
/// # Errors
///
/// Returns [`UpdateError::TooLarge`] or [`UpdateError::Envelope`].
pub fn parse_envelope(body: &[u8]) -> Result<SignedManifest, UpdateError> {
    if body.len() > MAX_MANIFEST_BYTES {
        return Err(UpdateError::TooLarge(MAX_MANIFEST_BYTES as u64));
    }
    serde_json::from_slice(body).map_err(|e| UpdateError::Envelope(e.to_string()))
}

impl UpdatePolicy {
    /// Verifies `envelope` and decides whether to offer its release.
    ///
    /// # Errors
    ///
    /// Returns an [`UpdateError`] for any failed check listed in the module
    /// documentation; the caller shows no offer in that case.
    pub fn evaluate(&self, envelope: &SignedManifest) -> Result<CheckOutcome, UpdateError> {
        let manifest = verify_manifest(envelope, &self.trusted_keys)?;
        if manifest.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(UpdateError::Manifest(format!(
                "unsupported schema version {}",
                manifest.schema_version
            )));
        }
        if manifest.product != PRODUCT || manifest.channel != self.channel {
            return Err(UpdateError::WrongTarget {
                product: manifest.product,
                channel: manifest.channel,
            });
        }
        if self
            .last_seen_released_at_ms
            .is_some_and(|seen| manifest.released_at_ms < seen)
        {
            return Err(UpdateError::Replayed);
        }
        let version = Version::parse(&manifest.version)
            .map_err(|e| UpdateError::Manifest(format!("version: {e}")))?;
        if version <= self.current_version {
            return Ok(CheckOutcome::UpToDate {
                latest: manifest.version,
            });
        }
        if self.skipped_versions.contains(&manifest.version) {
            return Ok(CheckOutcome::Skipped {
                version: manifest.version,
            });
        }
        let artifact = manifest
            .artifacts
            .into_iter()
            .find(|a| a.target == self.target)
            .ok_or_else(|| UpdateError::NoArtifact(self.target.clone()))?;
        let url = Url::parse(&artifact.url)
            .map_err(|_| UpdateError::InsecureUrl(artifact.url.clone()))?;
        if url.scheme() != "https" {
            return Err(UpdateError::InsecureUrl(artifact.url));
        }
        if artifact.sha256.len() != 64 || !artifact.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UpdateError::Manifest(
                "artifact digest is not SHA-256 hex".into(),
            ));
        }
        if artifact.size > MAX_ARTIFACT_BYTES {
            return Err(UpdateError::TooLarge(MAX_ARTIFACT_BYTES));
        }
        Ok(CheckOutcome::Available(UpdateOffer {
            version: manifest.version,
            notes: manifest.notes,
            released_at_ms: manifest.released_at_ms,
            artifact,
        }))
    }
}

/// What a check of the update feed found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedCheck {
    /// Reports a build with no feed URL or no pinned keys.
    NotConfigured,
    /// Reports the outcome of a verified manifest.
    Checked(CheckOutcome),
}

/// Checks the update feed for the installation with `settings`: the feed in
/// the settings or `default_feed`, verified against the pinned `keys`, for
/// the running `current_version`, fetched with `client`.
///
/// # Errors
///
/// Returns an [`UpdateError`] when the feed cannot be read or its manifest
/// fails a check.
pub async fn check_feed(
    client: &reqwest::Client,
    settings: &UpdateSettings,
    default_feed: &str,
    keys: Vec<VerifyingKey>,
    current_version: Version,
) -> Result<FeedCheck, UpdateError> {
    let feed = settings.feed_url.as_deref().unwrap_or(default_feed);
    if feed.is_empty() || keys.is_empty() {
        return Ok(FeedCheck::NotConfigured);
    }
    let envelope = fetch_envelope(client, feed).await?;
    let policy = UpdatePolicy {
        trusted_keys: keys,
        channel: settings.channel.clone(),
        current_version,
        target: current_target(),
        last_seen_released_at_ms: settings.last_seen_released_at_ms,
        skipped_versions: settings.skipped_versions.clone(),
    };
    policy.evaluate(&envelope).map(FeedCheck::Checked)
}

/// Returns whether the shell checks for updates as it starts: the user
/// turned on [`UpdateSettings::check_automatically`] and this process is
/// not a `trial` start of a new version (which must only report its
/// health).
pub fn checks_at_start(settings: &UpdateSettings, trial: bool) -> bool {
    settings.check_automatically && !trial
}

/// Runs the start-up check: [`check_feed`] with `client`, `default_feed`,
/// `keys` and `current_version` when [`checks_at_start`] allows it for
/// `settings` and `trial`, else `None` without contacting the feed. The
/// inner result carries [`check_feed`]'s errors.
pub async fn check_at_start(
    client: &reqwest::Client,
    settings: &UpdateSettings,
    trial: bool,
    default_feed: &str,
    keys: Vec<VerifyingKey>,
    current_version: Version,
) -> Option<Result<FeedCheck, UpdateError>> {
    if !checks_at_start(settings, trial) {
        return None;
    }
    Some(check_feed(client, settings, default_feed, keys, current_version).await)
}

/// Checks that `bytes` are the artifact `artifact` describes: same size and
/// SHA-256 digest.
///
/// # Errors
///
/// Returns [`UpdateError::DigestMismatch`] otherwise.
pub fn verify_artifact(bytes: &[u8], artifact: &Artifact) -> Result<(), UpdateError> {
    let digest = to_hex(&Sha256::digest(bytes));
    let same_digest = subtle::ConstantTimeEq::ct_eq(
        digest.as_bytes(),
        artifact.sha256.to_ascii_lowercase().as_bytes(),
    );
    if bytes.len() as u64 != artifact.size || !bool::from(same_digest) {
        return Err(UpdateError::DigestMismatch);
    }
    Ok(())
}

/// Reads at most `limit` bytes of `response`'s body.
async fn read_limited(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>, UpdateError> {
    if response.content_length().is_some_and(|len| len > limit) {
        return Err(UpdateError::TooLarge(limit));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?
    {
        if body.len() as u64 + chunk.len() as u64 > limit {
            return Err(UpdateError::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Fetches the signed manifest at `feed_url` with `client`.
///
/// # Errors
///
/// Returns [`UpdateError::Network`], [`UpdateError::TooLarge`] or
/// [`UpdateError::Envelope`].
pub async fn fetch_envelope(
    client: &reqwest::Client,
    feed_url: &str,
) -> Result<SignedManifest, UpdateError> {
    let response = client
        .get(feed_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let body = read_limited(response, MAX_MANIFEST_BYTES as u64).await?;
    parse_envelope(&body)
}

/// Downloads the artifact of `update` with `client` and checks it against
/// the signed digest. Taking a [`ConsentedUpdate`] makes the user's consent
/// a precondition the compiler checks.
///
/// # Errors
///
/// Returns [`UpdateError::Network`], [`UpdateError::TooLarge`] or
/// [`UpdateError::DigestMismatch`].
pub async fn download_artifact(
    client: &reqwest::Client,
    update: &ConsentedUpdate,
) -> Result<Vec<u8>, UpdateError> {
    let artifact = &update.offer().artifact;
    let response = client
        .get(&artifact.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let bytes = read_limited(response, artifact.size.min(MAX_ARTIFACT_BYTES)).await?;
    verify_artifact(&bytes, artifact)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a deterministic test signing key from `seed`.
    fn test_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    /// Returns a manifest for `version` released at `released_at_ms` with
    /// one artifact for `target` whose digest covers `payload`.
    fn manifest(
        version: &str,
        released_at_ms: i64,
        target: &str,
        payload: &[u8],
    ) -> UpdateManifest {
        UpdateManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            product: PRODUCT.into(),
            channel: "stable".into(),
            version: version.into(),
            released_at_ms,
            notes: "Fixes".into(),
            artifacts: vec![Artifact {
                target: target.into(),
                url: "https://updates.joseph.invalid/joseph.AppImage".into(),
                sha256: to_hex(&Sha256::digest(payload)),
                size: payload.len() as u64,
            }],
        }
    }

    /// Signs `manifest` with `key` into an envelope.
    fn signed(manifest: &UpdateManifest, key: &SigningKey) -> SignedManifest {
        let bytes = serde_json::to_vec(manifest).expect("manifest serializes");
        sign_manifest(&bytes, key)
    }

    /// Returns a policy trusting `keys`, running 0.1.0 on target `linux-test`.
    fn policy(keys: &[&SigningKey]) -> UpdatePolicy {
        UpdatePolicy {
            trusted_keys: keys.iter().map(|k| k.verifying_key()).collect(),
            channel: "stable".into(),
            current_version: Version::new(0, 1, 0),
            target: "linux-test".into(),
            last_seen_released_at_ms: Some(1_000),
            skipped_versions: vec![],
        }
    }

    /// Checks that a correctly signed newer release is offered.
    #[test]
    fn offers_a_signed_newer_release() {
        let key = test_key(1);
        let envelope = signed(&manifest("0.2.0", 2_000, "linux-test", b"payload"), &key);
        let outcome = policy(&[&key]).evaluate(&envelope).expect("verifies");
        let CheckOutcome::Available(offer) = outcome else {
            panic!("expected an offer, got {outcome:?}");
        };
        assert_eq!(offer.version, "0.2.0");
        let update = offer.accept();
        verify_artifact(b"payload", &update.offer().artifact).expect("digest matches");
        assert!(matches!(
            verify_artifact(b"payloaD", &update.offer().artifact),
            Err(UpdateError::DigestMismatch)
        ));
    }

    /// Checks that a tampered manifest or signature is rejected.
    #[test]
    fn rejects_tampering() {
        let key = test_key(1);
        let mut envelope = signed(&manifest("0.2.0", 2_000, "linux-test", b"p"), &key);
        let mut evil = manifest("0.2.0", 2_000, "linux-test", b"evil");
        evil.notes = "Fixes".into();
        envelope.manifest = BASE64.encode(serde_json::to_vec(&evil).expect("serializes"));
        assert!(matches!(
            policy(&[&key]).evaluate(&envelope),
            Err(UpdateError::BadSignature)
        ));
        let mut envelope = signed(&manifest("0.2.0", 2_000, "linux-test", b"p"), &key);
        envelope.signature = BASE64.encode([0u8; 64]);
        assert!(matches!(
            policy(&[&key]).evaluate(&envelope),
            Err(UpdateError::BadSignature)
        ));
    }

    /// Checks that a manifest signed by an untrusted key, or claiming a
    /// trusted key's id, is rejected, and that a rotated key is accepted.
    #[test]
    fn only_pinned_keys_are_trusted() {
        let trusted = test_key(1);
        let attacker = test_key(2);
        let release = manifest("0.2.0", 2_000, "linux-test", b"p");
        let envelope = signed(&release, &attacker);
        assert!(matches!(
            policy(&[&trusted]).evaluate(&envelope),
            Err(UpdateError::UnknownKey(_))
        ));
        let mut forged = envelope.clone();
        forged.key_id = key_id(&trusted.verifying_key());
        assert!(matches!(
            policy(&[&trusted]).evaluate(&forged),
            Err(UpdateError::BadSignature)
        ));
        let next = test_key(3);
        let rotated = signed(&release, &next);
        assert!(matches!(
            policy(&[&trusted, &next]).evaluate(&rotated),
            Ok(CheckOutcome::Available(_))
        ));
    }

    /// Checks replay, version, skip, channel, target and URL rules.
    #[test]
    fn applies_policy_rules() {
        let key = test_key(1);
        let check = |m: &UpdateManifest| policy(&[&key]).evaluate(&signed(m, &key));
        assert!(matches!(
            check(&manifest("0.2.0", 500, "linux-test", b"p")),
            Err(UpdateError::Replayed)
        ));
        assert!(matches!(
            check(&manifest("0.1.0", 2_000, "linux-test", b"p")),
            Ok(CheckOutcome::UpToDate { .. })
        ));
        assert!(matches!(
            check(&manifest("0.2.0", 2_000, "windows-test", b"p")),
            Err(UpdateError::NoArtifact(_))
        ));
        let mut beta = manifest("0.2.0", 2_000, "linux-test", b"p");
        beta.channel = "beta".into();
        assert!(matches!(check(&beta), Err(UpdateError::WrongTarget { .. })));
        let mut plain_http = manifest("0.2.0", 2_000, "linux-test", b"p");
        plain_http.artifacts[0].url = "http://updates.joseph.invalid/x".into();
        assert!(matches!(
            check(&plain_http),
            Err(UpdateError::InsecureUrl(_))
        ));
        let mut skipping = policy(&[&key]);
        skipping.skipped_versions.push("0.2.0".into());
        assert!(matches!(
            skipping.evaluate(&signed(&manifest("0.2.0", 2_000, "linux-test", b"p"), &key)),
            Ok(CheckOutcome::Skipped { .. })
        ));
    }

    /// Checks key encoding round trips and the key id format.
    #[test]
    fn keys_round_trip_through_base64() {
        let key = generate_signing_key();
        let public = encode_public_key(&key.verifying_key());
        assert_eq!(
            parse_public_key(&public).expect("parses"),
            key.verifying_key()
        );
        let secret = encode_signing_key(&key);
        assert_eq!(
            parse_signing_key(&secret).expect("parses").to_bytes(),
            key.to_bytes()
        );
        assert_eq!(key_id(&key.verifying_key()).len(), 16);
        assert!(parse_public_key("not base64!").is_err());
        assert!(parse_envelope(b"{}").is_err());
    }

    /// Checks the target naming of this build.
    #[test]
    fn current_target_names_os_arch_and_package() {
        let target = current_target();
        assert!(target.contains(std::env::consts::ARCH));
        assert_eq!(target.split('-').count(), 3);
    }
}
