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
//! The layout has one version number, the last byte of [`MAGIC`]: it sits at
//! a fixed offset, is read before anything is parsed, covers the head's
//! layout as well as the manifest's fields, and is signed with the manifest.
//! A Device daemon refuses every other version, so a Tray app must keep
//! writing a layout the Devices it updates can read.

use std::io::{self, Read, Write};

use package_signing::{HeadFormat, SignatureError, SignedHead, StreamCheck, StreamError};
use protocol::Sha256Hash;
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// The key files and the trusted keys are shared with the OS package.
pub use package_signing::{
    DEV_PUBLIC_KEY, FormatError, KeyError, ReadError as PackageError, SigningKey, TrustedKeys,
    VerifyingKey, read_signing_key, read_verifying_key, write_key_pair,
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

/// How the head starts: the shared layout (`package-signing`) with this
/// kind's magic and manifest cap.
static HEAD_FORMAT: HeadFormat = HeadFormat {
    magic: &MAGIC,
    max_manifest_len: MAX_MANIFEST_LEN,
};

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

/// The signed head of a package: the package file before the payload. It
/// travels as [`SignedManifest::to_bytes`], opaque to the update protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedManifest {
    /// The manifest bytes as signed, and the signature.
    head: SignedHead,
    /// The same manifest, decoded.
    manifest: Manifest,
}

impl SignedManifest {
    /// Signs `manifest` with `key`.
    #[must_use]
    pub fn sign(manifest: Manifest, key: &SigningKey) -> Self {
        let manifest_bytes = postcard::to_stdvec(&manifest).expect("a manifest always encodes");
        Self {
            head: SignedHead::sign(&HEAD_FORMAT, manifest_bytes, key),
            manifest,
        }
    }

    /// The head as it starts the package file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.head.to_bytes()
    }

    /// Reads a head written by [`SignedManifest::to_bytes`], and nothing
    /// after it. Checks the layout only; the signature is the
    /// [`Verifier`]'s.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::decode(SignedHead::from_bytes(&HEAD_FORMAT, bytes)?)
    }

    /// Reads the head off the front of `reader`, leaving the payload.
    fn read_from(reader: &mut impl Read) -> Result<Self, PackageError> {
        Ok(Self::decode(SignedHead::read_from(&HEAD_FORMAT, reader)?)?)
    }

    fn decode(head: SignedHead) -> Result<Self, FormatError> {
        let manifest =
            postcard::from_bytes(head.manifest_bytes()).map_err(|_| FormatError::Malformed)?;
        Ok(Self { head, manifest })
    }

    /// The manifest as the head states it; trust it only after
    /// [`Verifier::begin`].
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The public key the head says signed it.
    #[must_use]
    pub fn signer(&self) -> &[u8; 32] {
        self.head.signer()
    }
}

/// A whole package: the signed head and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    signed_manifest: SignedManifest,
    payload: Vec<u8>,
}

impl Package {
    /// Packs `payload` (the Device app binary) and signs it with `key`.
    #[must_use]
    pub fn build(payload: Vec<u8>, info: AppInfo, key: &SigningKey) -> Self {
        let manifest = Manifest {
            version: info.version,
            target: info.target,
            payload_len: payload.len() as u64,
            payload_sha256: Sha256Hash(Sha256::digest(&payload).into()),
            local_protocol: info.local_protocol,
        };
        Self {
            signed_manifest: SignedManifest::sign(manifest, key),
            payload,
        }
    }

    /// Writes the package file: the head, then the payload.
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.signed_manifest.to_bytes())?;
        writer.write_all(&self.payload)
    }

    /// Reads a package file. Checks its layout only, not the signature: that
    /// is the Device daemon's [`Verifier`].
    pub fn read_from(mut reader: impl Read) -> Result<Self, PackageError> {
        let signed_manifest = SignedManifest::read_from(&mut reader)?;
        let mut payload = Vec::new();
        reader.read_to_end(&mut payload)?;
        Ok(Self {
            signed_manifest,
            payload,
        })
    }

    #[must_use]
    pub fn signed_manifest(&self) -> &SignedManifest {
        &self.signed_manifest
    }

    /// The manifest as the package states it, not checked against a key.
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        self.signed_manifest.manifest()
    }

    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Whether the payload is what the manifest states: within
    /// [`MAX_PAYLOAD_LEN`], of the stated length and with the stated hash. A
    /// Device refuses a package that fails this (as damaged or too large), so
    /// a program that sends one can find out first: it runs the same check
    /// the [`Verifier`] makes of the payload, with the same answers. Says
    /// nothing about the signature: that needs a trusted key.
    pub fn check_payload(&self) -> Result<(), VerifyError> {
        let mut check = PayloadCheck::new(self.manifest().clone())?;
        check.update(&self.payload)?;
        check.finish().map(drop)
    }
}

/// Checks one incoming package: the signature at Begin, the payload as it
/// arrives, its length and hash at End. Once it returns an error the package
/// is refused; there is no recovering a Verifier.
#[derive(Debug)]
pub struct Verifier {
    payload: PayloadCheck,
}

impl Verifier {
    /// Checks the signed head of a package. Nothing of the payload is needed
    /// yet, so a foreign package is refused before its first payload byte.
    pub fn begin(signed: &SignedManifest, trusted: &TrustedKeys) -> Result<Self, VerifyError> {
        signed.head.verify(trusted)?;
        Ok(Self {
            payload: PayloadCheck::new(signed.manifest.clone())?,
        })
    }

    /// The manifest, signature checked; length and hash are checked at
    /// [`Verifier::finish`].
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.payload.manifest
    }

    /// The next part of the payload. A payload that runs past its announced
    /// length is refused here, as soon as it does.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        self.payload.update(chunk)
    }

    /// The end of the payload: checks its length and hash, and hands back the
    /// manifest it now matches.
    pub fn finish(self) -> Result<Manifest, VerifyError> {
        self.payload.finish()
    }
}

/// The check of a payload against its manifest, shared by the Device (the
/// [`Verifier`], as the payload arrives) and the sender
/// ([`Package::check_payload`], before it sends): the announced length is
/// within [`MAX_PAYLOAD_LEN`], the payload does not run past it, and at the
/// end it has that length and hash.
#[derive(Debug)]
struct PayloadCheck {
    manifest: Manifest,
    stream: StreamCheck,
}

impl PayloadCheck {
    fn new(manifest: Manifest) -> Result<Self, VerifyError> {
        if manifest.payload_len > MAX_PAYLOAD_LEN {
            return Err(VerifyError::TooLarge {
                payload_len: manifest.payload_len,
            });
        }
        Ok(Self {
            stream: StreamCheck::new(manifest.payload_len, manifest.payload_sha256),
            manifest,
        })
    }

    fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        Ok(self.stream.update(chunk)?)
    }

    fn finish(self) -> Result<Manifest, VerifyError> {
        self.stream.finish()?;
        Ok(self.manifest)
    }
}

/// Why an App update package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    /// The Device trusts no key at all, so it takes no App update.
    #[error("this Device trusts no App update key")]
    NoTrustedKeys,
    /// Signed by a key this Device does not trust.
    #[error("the package is signed with a key this Device does not trust")]
    UntrustedKey,
    /// The signature does not match the manifest.
    #[error("the package signature does not match its manifest")]
    BadSignature,
    /// The manifest announces a payload over [`MAX_PAYLOAD_LEN`].
    #[error("the payload would be {payload_len} bytes, more than a Device app can be")]
    TooLarge { payload_len: u64 },
    /// The payload ended early (at End) or ran past its length (as it
    /// arrived).
    #[error("the payload is {received} bytes, the manifest says {expected}")]
    Length { expected: u64, received: u64 },
    #[error("the payload does not match the hash in the manifest")]
    HashMismatch,
}

impl From<SignatureError> for VerifyError {
    fn from(error: SignatureError) -> Self {
        match error {
            SignatureError::NoTrustedKeys => Self::NoTrustedKeys,
            SignatureError::UntrustedKey => Self::UntrustedKey,
            SignatureError::BadSignature => Self::BadSignature,
        }
    }
}

impl From<StreamError> for VerifyError {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Length { expected, received } => Self::Length { expected, received },
            StreamError::HashMismatch => Self::HashMismatch,
        }
    }
}
