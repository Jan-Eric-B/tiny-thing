//! The Device app package of an App update: one file that carries a new
//! Device app and a signature over what it claims to be.
//!
//! Layout, all integers little-endian:
//!
//! | Bytes | Content |
//! | --- | --- |
//! | 8 | [`MAGIC`], `TTAPP\0\0\x01`; the last byte is the [`LAYOUT_VERSION`] |
//! | 4 | length of the manifest, at most [`MAX_MANIFEST_LEN`] |
//! | n | the [`Manifest`], postcard |
//! | 32 | the Ed25519 public key that signed it |
//! | 64 | the Ed25519 signature over [`MAGIC`] followed by the manifest bytes |
//! | `payload_len` | the payload: the Device app's ELF binary, unchanged |
//!
//! Everything before the payload is the head, a [`SignedManifest`]: the
//! Tray app sends it at Begin, and the Device daemon checks its signature
//! before any payload byte arrives ([`Verifier::begin`]). The manifest
//! records the payload's length and SHA-256, so the signature covers the
//! payload too; [`Verifier::finish`] checks both at End.
//!
//! The head, the package file and the signature are the ones every kind of
//! package shares (`package-signing`); this crate adds the [`App`] kind: its
//! magic, its [`Manifest`] and its payload check ([`AppCheck`]).
//!
//! The layout has one version number, the last byte of [`MAGIC`]: it sits at
//! a fixed offset, is read before anything is parsed, covers the head's
//! layout as well as the manifest's fields, and is signed with the manifest.
//! A Device daemon refuses every other version, so a Tray app must keep
//! writing a layout the Devices it updates can read.

use package_signing::{HeadFormat, Kind, PayloadCheck, StreamCheck};
use protocol::Sha256Hash;
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// The key files, the trusted keys and the errors are shared with the OS
// package.
pub use package_signing::{
    DEV_PUBLIC_KEY, FormatError, KeyError, PayloadReadError, ReadError as PackageError,
    SignatureError, SigningKey, StreamError, TrustedKeys, VerifyingKey, read_signing_key,
    read_signing_key_from, read_verifying_key, write_key_pair,
};

/// The version of the package layout, the last byte of [`MAGIC`].
pub const LAYOUT_VERSION: u8 = 1;

/// The first bytes of every package.
pub const MAGIC: [u8; 8] = *b"TTAPP\0\0\x01";

const _: () = assert!(MAGIC[7] == LAYOUT_VERSION);

/// The largest manifest a head may announce; a real one is under 100 bytes.
pub const MAX_MANIFEST_LEN: u32 = 4 * 1024;

/// The largest payload a package may announce: 64 MiB, about five times the
/// Device app without its fonts (13 MB), and far below the app partition
/// (192 MB), which holds the current, the previous and the staged Device app.
pub const MAX_PAYLOAD_LEN: u64 = 64 * 1024 * 1024;

/// The App kind of package, for the shared head and package
/// (`package-signing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {}

impl Kind for App {
    const FORMAT: HeadFormat = HeadFormat {
        magic: &MAGIC,
        max_manifest_len: MAX_MANIFEST_LEN,
    };
    type Manifest = Manifest;
    type Check = AppCheck;

    fn check(manifest: &Manifest) -> Result<AppCheck, VerifyError> {
        AppCheck::new(manifest)
    }
}

/// The signed head of a package: the package file before the payload. It
/// travels as [`SignedManifest::to_bytes`], opaque to the update protocol.
pub type SignedManifest = package_signing::SignedManifest<App>;

/// A whole package: the signed head and the payload. Made by [`build`];
/// [`Package::check_payload`] is the payload check a Device makes.
pub type Package = package_signing::Package<App>;

/// What a package says about the Device app it carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The Device app's version, as it reports it.
    pub version: SoftwareVersion,
    /// The Rust target the payload was built for.
    pub target: String,
    pub payload_len: u64,
    pub payload_sha256: Sha256Hash,
    /// The messages this Device app speaks with the Device daemon; the daemon
    /// refuses a package that does not match its own.
    pub local_protocol: LocalProtocolVersion,
}

/// What the packer is told about the Device app; the rest of the
/// [`Manifest`] comes from the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub version: SoftwareVersion,
    pub target: String,
    pub local_protocol: LocalProtocolVersion,
}

/// Packs `payload` (the Device app binary) and signs it with `key`.
#[must_use]
pub fn build(payload: Vec<u8>, info: AppInfo, key: &SigningKey) -> Package {
    let manifest = Manifest {
        version: info.version,
        target: info.target,
        payload_len: payload.len() as u64,
        payload_sha256: Sha256Hash(Sha256::digest(&payload).into()),
        local_protocol: info.local_protocol,
    };
    Package::sign(manifest, payload, key)
}

/// Checks one incoming package: the signature at Begin, the payload as it
/// arrives, its length and hash at End. Once it returns an error the package
/// is refused; there is no recovering a Verifier.
#[derive(Debug)]
pub struct Verifier {
    manifest: Manifest,
    payload: AppCheck,
}

impl Verifier {
    /// Checks the signed head of a package. Nothing of the payload is needed
    /// yet, so a foreign package is refused before its first payload byte.
    pub fn begin(signed: &SignedManifest, trusted: &TrustedKeys) -> Result<Self, VerifyError> {
        let manifest = signed.verify(trusted)?.clone();
        Ok(Self {
            payload: AppCheck::new(&manifest)?,
            manifest,
        })
    }

    /// The manifest, signature checked; length and hash are checked at
    /// [`Verifier::finish`].
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The next part of the payload. A payload that runs past its announced
    /// length is refused here, as soon as it does.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        self.payload.update(chunk)
    }

    /// The end of the payload: checks its length and hash, and hands back the
    /// manifest it now matches.
    pub fn finish(self) -> Result<Manifest, VerifyError> {
        self.payload.finish()?;
        Ok(self.manifest)
    }

    /// The whole check of a package held in one piece, as a Device makes it
    /// from Begin to End: hands back its manifest when `trusted` holds its
    /// signer and the payload matches.
    pub fn verify(package: &Package, trusted: &TrustedKeys) -> Result<Manifest, VerifyError> {
        let mut verifier = Self::begin(package.signed_manifest(), trusted)?;
        verifier.update(package.payload())?;
        verifier.finish()
    }
}

/// The check of a payload against its manifest, shared by the Device (the
/// [`Verifier`], as the payload arrives) and the sender
/// ([`Package::check_payload`], before it sends): the announced length is
/// within [`MAX_PAYLOAD_LEN`], the payload does not run past it, and at the
/// end it has that length and hash.
#[derive(Debug)]
pub struct AppCheck(StreamCheck);

impl AppCheck {
    fn new(manifest: &Manifest) -> Result<Self, VerifyError> {
        if manifest.payload_len > MAX_PAYLOAD_LEN {
            return Err(VerifyError::TooLarge {
                payload_len: manifest.payload_len,
            });
        }
        Ok(Self(StreamCheck::new(
            manifest.payload_len,
            manifest.payload_sha256,
        )))
    }
}

impl PayloadCheck for AppCheck {
    type Error = VerifyError;

    fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        Ok(self.0.update(chunk)?)
    }

    fn finish(self) -> Result<(), VerifyError> {
        Ok(self.0.finish()?)
    }
}

/// Why an App update package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    /// The head's signature is not accepted.
    #[error(transparent)]
    Signature(#[from] SignatureError),
    /// The manifest announces a payload over [`MAX_PAYLOAD_LEN`].
    #[error("the payload would be {payload_len} bytes, more than a Device app can be")]
    TooLarge { payload_len: u64 },
    /// The payload ended early (at End), ran past its length (as it
    /// arrived) or has another hash.
    #[error("the payload has {0}")]
    Stream(#[from] StreamError),
}
